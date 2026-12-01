//! The watch of a run that watches its pull request (docs/design.md, "Watching the pull request"): after publish, phase watch polls the
//! run's pull request until it is merged and its merge commit's checks pass, and fails the run on what would stop it
//! getting there; a failing check or a conflict with the base it first has the Builder fix, in a fix round, up to
//! RunState::max_watch_fixes times.

use std::collections::BTreeSet;

use super::{turn, Outcome, Stopped, Workflow};
use crate::constants::{REMOTE, WORKTREES_DIR};
use crate::error::OrchestratorError;
use crate::host::{git_status, Check, CheckOutcome, FailedCheck, GhError, Scanned, WatchedPr, FAILED_LOG_LINES};
use crate::json::Object;
use crate::local_gate;
use crate::pipeline::WATCH;
use crate::prompts::Prompt;
use crate::quality::QUALITY_OK;
use crate::state::{FixCause, FixEnd, WatchFix, WatchStage};

/// Seconds between two looks at the pull request.
pub(super) const POLL_SECONDS: u64 = 60;

/// Seconds after the merge that a merge commit with no check reported on it is waited on: after that it is taken to
/// have none, as in a repository that builds only pull requests.
pub(super) const NO_CHECKS_GRACE_SECONDS: i64 = 600;

/// What one look at the watched pull request says of the run.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// Still on its way: look again.
    Wait(WatchStage),
    /// Merged, and its merge commit's checks passed or none came within NO_CHECKS_GRACE_SECONDS.
    Done,
    /// It will not get there without the human: why, for the run's error.
    Failed(String),
    /// Open, its head commit (full id) failing as cause says, and a fix round may answer that.
    Fix { head: String, cause: FixCause },
}

impl<'a> Workflow<'a> {
    /// Watch the run's pull request, at pr_url, in phase watch, looking every POLL_SECONDS (look) until judge finds it
    /// done or failed, the heartbeat kept between looks.
    ///
    /// Errors: look's; Interrupted at a Ctrl-C during a poll; saving fails.
    pub(super) fn watch(&mut self) -> Outcome<()> {
        let url = self.state.pr_url.clone().unwrap_or_default();
        if self.state.phase != WATCH {
            self.state.phase = WATCH.to_string();
            self.save()?;
            self.human.log(&format!("watching {url} until it is merged and its merge commit's checks pass"));
        }
        let base = self.state.base_branch.clone().unwrap_or_else(|| "its base branch".to_string());
        while !self.look(&url, &base)? {
            self.pause(POLL_SECONDS)?;
            self.heartbeat()?;
        }
        Ok(())
    }

    /// One look at the pull request at url, into base, and what it calls for; true once it is done. A fix round an
    /// earlier orchestrator left unpushed is finished first while the pull request's head is still the one it
    /// answers, and otherwise dropped (end_fix_round), as what it answered has moved on. Then judge decides: each
    /// stage it passes is saved as RunState::watch and logged, and a fix it asks for is recorded in
    /// RunState::watch_fixes and taken (fix_round). A look gh fails is logged and taken again at the next poll.
    ///
    /// Errors: the run fails as judge says, or gh cannot be used (GhError::Unusable: gh missing or logged out, a URL
    /// gh cannot be asked about); fix_round's and end_fix_round's; saving fails.
    fn look(&mut self, url: &str, base: &str) -> Outcome<bool> {
        let pr = match self.host.watched_pr(&self.state.cwd, url) {
            Ok(pr) => pr,
            Err(GhError::Unusable(e)) => {
                return Err(Stopped::Failed(OrchestratorError(format!("cannot watch {url}: {e}"))));
            }
            Err(GhError::Failed(e)) => {
                self.human.log(&format!("could not read {url}, looking again in {POLL_SECONDS} s: {e}"));
                return Ok(false);
            }
        };
        if let Some(fix) = self.state.watch_fixes.last().filter(|fix| fix.ended.is_none()).cloned() {
            if matches!(&pr, WatchedPr::Open { head, .. } if *head == fix.head) {
                self.fix_round(url)?;
                return Ok(false);
            }
            let k = self.state.watch_fixes.len();
            let said = format!("gave up fix round {k}: {url} is no longer open at {}", fix.head);
            self.end_fix_round(FixEnd::Dropped, &said)?;
        }
        let s = &self.state;
        match judge(&pr, url, base, self.clocks.wall() as i64, &s.watch_fixes, s.max_watch_fixes) {
            Judged::Done => {
                self.state.watch = None;
                self.human.log(&format!("{url} is merged and its merge commit's checks passed"));
                return Ok(true);
            }
            Judged::Failed(why) => return Err(Stopped::Failed(OrchestratorError(why))),
            Judged::Wait(stage) if self.state.watch != Some(stage) => {
                self.state.watch = Some(stage);
                self.save()?;
                self.human.log(&format!("{url}: {}", stage.words()));
            }
            Judged::Wait(_) => {}
            Judged::Fix { head, cause } => {
                let quality_round_before = self.state.quality_round;
                let fix = WatchFix { head, cause, quality_round_before, ended: None, unknown: Object::new() };
                self.state.watch_fixes.push(fix);
                self.state.watch = Some(WatchStage::Fixing);
                self.save()?;
                self.human.log(&format!("{url}: {}", self.state.watch_words().unwrap_or_default()));
                self.fix_round(url)?;
            }
        }
        Ok(false)
    }

    /// Fix round k, the last of RunState::watch_fixes, for the pull request at url: in a worktree of the run's branch
    /// at origin's (open_fix_tree), merge the base in for a conflict, then have the last editing step's role fix the
    /// failing checks or the merge's conflicts, writing watch-fix-<k>.md; with the quality gate, judge the result
    /// as a quality round (numbered on from WatchFix::quality_round_before) and have the role answer each one it
    /// fails, writing watch-fix-<k>-<a>.md for answer a, up to max_quality_rounds analyses or until it is stuck, as
    /// in the steps; then commit what changed on top, scan it for secrets and push it, never forced, and end the
    /// round (end_fix_round) as FixEnd::Pushed, or FixEnd::ChangedNothing for a round that changed nothing.
    ///
    /// Every part is taken again only if not done yet, by the files it left and the branch's state, so a resume
    /// finishes the round: a merge in progress is the round's, its turn owed until its report is written; a merge
    /// already committed is not made again. A merge that conflicts in nothing takes no turn, and a checks round of
    /// a head GitHub lists no failed check of any more (one run again, say) ends at once, dropped.
    ///
    /// The run's base (RunState::base) moves to where the change leaves the base branch: for a conflict round, the
    /// base's commit it merges; with the gate, for a checks round, the merge-base of the branch and origin's base,
    /// which publish may have merged in. The gate judges the change from there.
    ///
    /// Errors: gitleaks or, with the gate, its tools cannot run here; the worktree cannot be opened; gh cannot be used
    /// for the checks (GhError::Unusable); a turn's, a quality round's or git's errors; a merge that still holds
    /// conflict markers, and a secret in the round's commits, both left local, the error saying what to do before a
    /// resume; saving fails.
    fn fix_round(&mut self, url: &str) -> Outcome<()> {
        let k = self.state.watch_fixes.len();
        let fix = self.state.watch_fixes[k - 1].clone();
        // As check_start would for a run with work ahead, which it does not take for a watch.
        self.host.check_gitleaks(Scanned::Unpublished)?;
        if self.state.quality_gate.is_on() {
            local_gate::preflight(self.host)?;
        }
        self.open_fix_tree(&fix.head)?;
        let report_path = format!("{}/watch-fix-{k}.md", self.state.dir());
        let text = match &fix.cause {
            FixCause::Conflict(files) => self.conflict_prompt(&fix.head, files, &report_path)?,
            FixCause::Checks(_) => match self.checks_prompt(url, k, &fix.head, &report_path)? {
                Some(text) => Some(text),
                None => {
                    let said = format!("fix round {k} ended: GitHub lists no failed check of {} any more", fix.head);
                    return self.end_fix_round(FixEnd::Dropped, &said);
                }
            },
        };
        if let Some(text) = text {
            self.fix_turn(&report_path, text)?;
            if self.state.quality_gate.is_on() {
                self.fix_quality(k, &fix)?;
            }
        }
        let pushed = self.push_fix(k, &fix)?;
        if pushed == fix.head {
            return self.end_fix_round(FixEnd::ChangedNothing, &format!("fix round {k} changed nothing"));
        }
        let said = format!("fix round {k} pushed {pushed} to {url}");
        self.end_fix_round(FixEnd::Pushed(pushed), &said)
    }

    /// The prompt of a conflict round answering head, in the fix round's worktree, which open_fix_tree left at head or
    /// past it: the base branch merged in, conflicts left for the role, its report to go to report_path. None when the
    /// round takes no turn: HEAD is past head with no merge in progress, as the round's merge was committed already, or
    /// the merge conflicted in nothing. files are the files the look found conflicting, named when a resumed merge
    /// lists none, its files resolved and staged. Moves the run's base to the base branch's commit merged (set_base),
    /// unless resumed. Errors: git's or a fetch's; the prompt cannot be filled; saving fails.
    fn conflict_prompt(&mut self, head: &str, files: &[String], report_path: &str) -> Outcome<Option<String>> {
        let wd = self.state.work_dir().to_string();
        let resumed = self.host.merging(&wd)?;
        if !resumed && self.host.git_head(&wd)?.as_deref() != Some(head) {
            // The round's merge, committed by an earlier orchestrator, by the human after a leak, or by the role in
            // its turn.
            return Ok(None);
        }
        let base_branch = self.base_branch()?;
        let upstream = self.reaching_origin(|| self.host.fetch(&wd, &base_branch))?;
        if !resumed {
            let base = self.host.git(&wd, &["rev-parse", "--verify", &format!("{upstream}^{{commit}}")])?;
            self.set_base(base.trim())?;
        }
        let conflicts = self.host.start_merge(&wd, &upstream)?;
        if conflicts.is_empty() && !resumed {
            return Ok(None);
        }
        let listed = if conflicts.is_empty() { files } else { &conflicts };
        let files = match listed.join(", ") {
            f if f.is_empty() => "the files the merge conflicted in".to_string(),
            f => f,
        };
        let values = [("base_branch", base_branch.as_str()), ("files", &files), ("report_path", report_path)];
        Ok(Some(self.prompts.fill(Prompt::ConflictFixPrompt, &values)?))
    }

    /// The prompt of checks round k answering head, a commit of the pull request at url, its report to go to
    /// report_path: it points the role at watch-fix-<k>-checks.md, written here with head's failed checks
    /// (checks_file) unless a resumed round wrote it already. None when GitHub lists no failed check of head any more.
    /// With the gate, moves the run's base to the merge-base of the branch and origin's base branch (set_base).
    /// Errors: gh cannot be used for the checks (GhError::Unusable); git's, a fetch's or a write's; the prompt cannot
    /// be filled; saving fails.
    fn checks_prompt(&mut self, url: &str, k: usize, head: &str, report_path: &str) -> Outcome<Option<String>> {
        let wd = self.state.work_dir().to_string();
        if self.state.quality_gate.is_on() {
            let base_branch = self.base_branch()?;
            let upstream = self.reaching_origin(|| self.host.fetch(&wd, &base_branch))?;
            let base = self.host.git(&wd, &["merge-base", "HEAD", &upstream])?;
            self.set_base(base.trim())?;
        }
        let checks_path = format!("{}/watch-fix-{k}-checks.md", self.state.dir());
        if self.host.read(&checks_path)?.is_none() {
            let failed = self.failed_checks(url, head)?;
            if failed.is_empty() {
                return Ok(None);
            }
            self.host.write(&checks_path, &checks_file(head, &failed), false)?;
        }
        let values = [("checks_path", checks_path.as_str()), ("report_path", report_path)];
        Ok(Some(self.prompts.fill(Prompt::CiFixPrompt, &values)?))
    }

    /// RunState::base set to base, the commit the quality gate judges the change from, saved when it changed.
    fn set_base(&mut self, base: &str) -> Outcome<()> {
        if self.state.base.as_deref() != Some(base) {
            self.state.base = Some(base.to_string());
            self.save()?;
        }
        Ok(())
    }

    /// End the last fix round as end says (WatchFix::ended), record and log it as said, and leave the stage, which the
    /// next look sets again; close the agents and remove the round's worktree. A worktree git will not remove, as one
    /// holding changes, is logged and left, never forced: it may hold a resolution the human was sent to finish, and a
    /// later round's open_fix_tree meets it. A round dropped whose worktree is gone moves the run's branch back to the
    /// head it answered, so a commit it made and never pushed does not leave the branch diverged from origin's; a move
    /// git refuses is logged. The round still counts toward max_watch_fixes. Errors: saving fails.
    fn end_fix_round(&mut self, end: FixEnd, said: &str) -> Outcome<()> {
        let dropped = end == FixEnd::Dropped;
        let k = self.state.watch_fixes.len();
        let head = self.state.watch_fixes[k - 1].head.clone();
        self.state.watch_fixes[k - 1].ended = Some(end);
        self.state.watch = None;
        self.save()?;
        self.human.log(said);
        self.agents.close(&self.state, self.human);
        let s = &self.state;
        let mut tree_gone = true;
        if let Some(tree) = s.worktree.as_deref() {
            let removed = self.host.is_worktree(&s.cwd, tree).and_then(|there| {
                if there {
                    self.host.remove_worktree(&s.cwd, tree, false).map(|()| true)
                } else {
                    Ok(false)
                }
            });
            match removed {
                Ok(true) => self.human.log(&format!("removed worktree {tree}")),
                Ok(false) => {}
                Err(e) => {
                    self.human.log(&format!("could not remove worktree {tree}: {e}"));
                    tree_gone = false;
                }
            }
        }
        if let (true, true, Some(branch)) = (dropped, tree_gone, s.branch.as_deref()) {
            if let Err(e) = self.host.git(&s.cwd, &["branch", "--quiet", "--force", branch, &head]) {
                self.human.log(&format!("could not move {branch} back to {head}: {e}"));
            }
        }
        Ok(())
    }

    /// Have a worktree of the run's branch, at origin's, for a fix round to work in, and the run's agents working
    /// there: the run's own worktree path, or for a run in the project's checkout WORKTREES_DIR/<its key>, recorded as
    /// RunState::worktree from then on, so that the run's git steps, gate snapshots and agents all go there and the
    /// checkout stays the human's. One still there is taken as it is while its HEAD is head, the pull request's head
    /// the round answers, or holds it, as the round's own work an earlier orchestrator left; at any other commit, as
    /// an earlier round left it, it is reset to head. The agents are closed first, since they ran wherever the run
    /// worked before, and opened again in the tree. Errors: git's; origin cannot be reached; a tree left at another
    /// commit that holds changes, which the error asks the human to discard; a tree not on the run's branch, as the
    /// human may have switched it, which the error asks them to switch back.
    fn open_fix_tree(&mut self, head: &str) -> Outcome<()> {
        let s = &self.state;
        let cwd = s.cwd.clone();
        let tree = s.worktree.clone().unwrap_or_else(|| format!("{cwd}/{WORKTREES_DIR}/{}", s.key()));
        let branch =
            s.branch.clone().ok_or_else(|| OrchestratorError("a fix round before the run has a branch".into()))?;
        self.agents.close(&self.state, self.human);
        if !self.host.is_worktree(&cwd, &tree)? {
            self.reaching_origin(|| self.host.add_branch_worktree(&cwd, &tree, &branch))?;
            self.human.log(&format!("fixing on {branch} in worktree {tree}"));
        } else {
            self.on_run_branch(&tree, &branch)?;
            if let Some(at) = self.host.git_head(&tree)?.filter(|at| at != head) {
                // Fetched first: head may be a push this clone has not seen.
                self.reaching_origin(|| self.host.fetch(&tree, &branch))?;
                if !self.host.is_ancestor(&tree, head, &at)? {
                    if self.host.merging(&tree)? || !git_status(self.host, &tree)?.trim().is_empty() {
                        return Err(Stopped::Failed(OrchestratorError(format!(
                            "worktree {tree} holds changes an earlier fix round left on {at}, which is not on {head}, \
                             the pull request's head; discard them there (git reset --hard and git clean -fd) and \
                             resume the run: it then fixes {head}"
                        ))));
                    }
                    self.host.git(&tree, &["reset", "--quiet", "--hard", head])?;
                    self.human.log(&format!("reset worktree {tree} from {at} to {head}, the pull request's head"));
                }
            }
        }
        if self.state.worktree.as_deref() != Some(tree.as_str()) {
            self.state.worktree = Some(tree);
            self.save()?;
        }
        self.prepare()
    }

    /// The failing checks of head, the pull request at url's, as Host::failed_checks gives them, asked again after
    /// POLL_SECONDS while gh fails. Errors: GhError::Unusable; Interrupted at a Ctrl-C between two asks.
    fn failed_checks(&mut self, url: &str, head: &str) -> Outcome<Vec<FailedCheck>> {
        loop {
            match self.host.failed_checks(self.state.work_dir(), url, head) {
                Ok(failed) => return Ok(failed),
                Err(GhError::Unusable(e)) => {
                    return Err(Stopped::Failed(OrchestratorError(format!("cannot ask for the checks of {url}: {e}"))));
                }
                Err(GhError::Failed(e)) => {
                    self.human
                        .log(&format!("could not read the checks of {url}, asking again in {POLL_SECONDS} s: {e}"));
                }
            }
            self.pause(POLL_SECONDS)?;
            self.heartbeat()?;
        }
    }

    /// The turn of the last editing step's role in a fix round that writes path, prompted with text.
    fn fix_turn(&mut self, path: &str, text: String) -> Outcome<String> {
        let step = self.pipeline.last_edit().cloned().ok_or_else(|| {
            OrchestratorError(format!("a fix round in workflow {}, which has no editing step", self.pipeline.name()))
        })?;
        let t = turn::Turn {
            role: step.role.clone(),
            path: path.to_string(),
            text,
            fresh_text: None,
            timeout: self.view().turn_timeout(&step),
            watch_stalls: true,
            announce: turn::Announce::Nothing,
            judged: turn::Judged::AsWritten,
        };
        self.turn(t)
    }

    /// The quality rounds of fix round k, fix: each judges the fix tree as quality round quality_round_before + a + 1
    /// of the run's last round, and one the gate fails is answered by a fix turn writing watch-fix-<k>-<a>.md, until
    /// one passes, max_quality_rounds analyses were taken, or one fails on just what the one before failed on.
    fn fix_quality(&mut self, k: usize, fix: &WatchFix) -> Outcome<()> {
        let n = self.state.round;
        let dir = self.state.dir();
        for a in 1.. {
            let q = fix.quality_round_before + a;
            if self.state.quality_round != q {
                self.state.quality_round = q;
                self.save()?;
            }
            let gate = self.quality(n, q)?;
            if gate == QUALITY_OK || a >= self.state.max_quality_rounds || (a > 1 && self.view().stuck(n, q)?) {
                break;
            }
            let (quality_path, report_path) = (self.state.quality_path(n, q), format!("{dir}/watch-fix-{k}-{a}.md"));
            let values = [("quality_path", quality_path.as_str()), ("report_path", &report_path)];
            let text = self.prompts.fill(Prompt::QualityFixPrompt, &values)?;
            self.fix_turn(&report_path, text)?;
        }
        Ok(())
    }

    /// Check that the worktree tree is on branch, the run's branch, which the human or a role may have switched.
    /// Errors: git's; the tree is on another branch or detached, which the error asks the human to put right.
    fn on_run_branch(&self, tree: &str, branch: &str) -> Outcome<()> {
        if self.host.checked_out_branch(tree)?.as_deref() != Some(branch) {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "worktree {tree} is not on {branch}, the run's branch; check {branch} out there and resume the run"
            ))));
        }
        Ok(())
    }

    /// The files staged in the fix tree wd holding conflict markers that fix round fix's turn left, sorted
    /// (Host::staged_conflict_markers): judged against every commit the staged tree may take a line from, so that
    /// a marker-like line one of them brought in is not one: fix.head; the base's commit a conflict round merged
    /// (RunState::base); MERGE_HEAD, while a merge is in progress; and what each merge committed on the branch's own
    /// line since fix.head brought in, its parents but the first (first parents only, so not the base's own merges
    /// it brought in). A merge's first parent is fix.head or a commit of the round's own, whose markers are not to be
    /// trusted. However the turn merged, reset, committed or renamed, what is judged is what push_fix would commit
    /// and push.
    /// Errors: git's.
    fn left_markers(&self, wd: &str, fix: &WatchFix) -> Outcome<Vec<String>> {
        let mut sides = BTreeSet::from([fix.head.clone()]);
        sides.extend(self.state.base.clone());
        if self.host.merging(wd)? {
            sides.insert("MERGE_HEAD".to_string());
        }
        let range = format!("{}..HEAD", fix.head);
        // Each line: a merge commit, then its parents, the first one the branch's.
        let merges = self.host.git(wd, &["rev-list", "--first-parent", "--merges", "--parents", &range])?;
        sides.extend(merges.lines().flat_map(|line| line.split_whitespace().skip(2).map(str::to_string)));
        let sides: Vec<&str> = sides.iter().map(String::as_str).collect();
        Ok(self.host.staged_conflict_markers(wd, &sides)?)
    }

    /// Commit what fix round k, fix, changed in the fix tree on top of its branch, a merge in progress concluded with
    /// it, and push the branch, scanned for secrets first as publish does (rewrite_on_leak); returns the branch's
    /// commit, fix.head when nothing changed. Errors: git's; the tree no longer on the run's branch (on_run_branch);
    /// conflict markers the round's turn left (left_markers), for the human to resolve, the round's changes left
    /// staged; a secret found, which leaves the commit unpushed.
    fn push_fix(&mut self, k: usize, fix: &WatchFix) -> Outcome<String> {
        let wd = self.state.work_dir().to_string();
        let branch = self.state.branch.clone().unwrap_or_default();
        // The role may have broken its prompt's rules in its turn: switched branches, or merged and committed.
        self.on_run_branch(&wd, &branch)?;
        let merging = self.host.merging(&wd)?;
        // Staged first, so that what is judged is what is committed, renamed and new files included.
        self.host.git(&wd, &["add", "--all"])?;
        let marked = self.left_markers(&wd, fix)?;
        if !marked.is_empty() {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "fix round {k} left conflict markers in {} in {wd}; resolve them there and resume the run: it stays \
                 in phase {WATCH} and commits and pushes then. If those lines are meant, as in a test fixture, commit \
                 and push them there yourself and resume the run with --no-watch-pr, which ends it done",
                marked.join(", ")
            ))));
        }
        if merging || !git_status(self.host, &wd)?.trim().is_empty() {
            let body = format!("Fix round {k} of run {}.", self.state.run_id);
            let title = match &fix.cause {
                FixCause::Conflict(_) if merging => format!("Merge {REMOTE}/{} into {branch}", self.base_branch()?),
                cause => format!("Fix {}", cause.words()),
            };
            self.host.git(&wd, &["commit", "--quiet", "-m", &title, "-m", &body])?;
        }
        let head = self.host.git_head(&wd)?.unwrap_or_default();
        if head != fix.head {
            let leaks = self.state.leaks_path(&format!("watch-fix-{k}"));
            self.rewrite_on_leak(&fix.head, |host, base, branch| host.push_branch(&wd, branch, base, &leaks))?;
        }
        Ok(head)
    }
}

/// The text of watch-fix-<k>-checks.md, what a fix round's Builder reads of head's failing checks: each check's name,
/// URL, its CI's description and a GitHub Actions job's failed log, as GitHub gave them.
fn checks_file(head: &str, failed: &[FailedCheck]) -> String {
    let mut text = format!("# Failed checks of {head}\n");
    for check in failed {
        text.push_str(&format!("\n## {}\n\n", check.name));
        text.push_str(&format!("URL: {}\n", check.url.as_deref().unwrap_or("(none given)")));
        if let Some(said) = &check.description {
            text.push_str(&format!("CI said: {said}\n"));
        }
        match &check.log {
            Some(log) => text.push_str(&format!(
                "\nThe end of its failed steps' log, at most {FAILED_LOG_LINES} lines:\n\n````\n{log}\n````\n"
            )),
            None => text.push_str("\nNot a GitHub Actions job, so GitHub has no log of it; its URL may have one.\n"),
        }
    }
    text
}

/// What pr, the pull request at url into base, says of a run watching it, now (seconds since the epoch), that has taken
/// fixes, its fix rounds so far, and may take max_fixes. Open and conflicting, or else with a failed check: a fix of
/// its head, unless a fix round already took that head on (one dropped did not), which then waits for GitHub to show
/// the round's push or, for a round that changed nothing, fails; or unless max_fixes rounds were taken, which fails
/// naming the files that conflict where known, or the checks that failed, and the causes of the rounds taken. Open
/// otherwise: waiting on its checks, then on the merge. Merged: failed as a check of the merge commit failed, else
/// waiting on them and, for NO_CHECKS_GRACE_SECONDS after the merge, on the first of them; done once all passed. Closed
/// unmerged: failed.
pub(super) fn judge(pr: &WatchedPr, url: &str, base: &str, now: i64, fixes: &[WatchFix], max_fixes: u32) -> Judged {
    match pr {
        WatchedPr::Open { head, conflicting, checks } => {
            let failed_names = || checks.iter().filter(|c| c.outcome == CheckOutcome::Failed).map(|c| c.name.clone());
            let cause = match conflicting {
                Some(files) => FixCause::Conflict(files.clone()),
                None if failed(checks).is_some() => FixCause::Checks(failed_names().collect()),
                None if pending(checks) => return Judged::Wait(WatchStage::ChecksPending),
                None => return Judged::Wait(WatchStage::AwaitingMerge),
            };
            if let Some(judged) = answered_before(head, &cause, url, fixes) {
                return judged;
            }
            if fixes.len() < max_fixes as usize {
                return Judged::Fix { head: head.clone(), cause };
            }
            Judged::Failed(unfixed(url, base, conflicting.as_deref(), checks) + &tried(fixes))
        }
        WatchedPr::Merged { commit, merged_at, checks } => match failed(checks) {
            Some(failed) => Judged::Failed(format!(
                "pull request {url} is merged, but its merge commit {commit} failed {failed}; the change is on {base}, \
                 and nothing was reverted"
            )),
            None if pending(checks) => Judged::Wait(WatchStage::MergeBuilding),
            None if checks.is_empty() && now - merged_at < NO_CHECKS_GRACE_SECONDS => {
                Judged::Wait(WatchStage::MergeBuilding)
            }
            None => Judged::Done,
        },
        WatchedPr::Closed => Judged::Failed(format!("pull request {url} was closed without being merged")),
    }
}

/// What the watch does about head, failing with cause on the pull request at url, when one of fixes, the fix rounds
/// so far, already took head on: waits for GitHub to show its push, or fails the run when it changed nothing. None when
/// no round took head on; a dropped round answered nothing, so it does not count.
fn answered_before(head: &str, cause: &FixCause, url: &str, fixes: &[WatchFix]) -> Option<Judged> {
    let k = fixes.iter().rposition(|fix| fix.head == head && fix.ended != Some(FixEnd::Dropped))?;
    if fixes[k].ended != Some(FixEnd::ChangedNothing) {
        return Some(Judged::Wait(WatchStage::ChecksPending));
    }
    Some(Judged::Failed(format!(
        "pull request {url} still has {}: fix round {}, for {}, changed nothing; fix it by hand and push, then resume \
         the run",
        cause.words(),
        k + 1,
        fixes[k].cause.words()
    )))
}

/// Why the run fails on the open pull request at url into base that no fix round is left for: it conflicts, in the
/// files conflicting names when it names any, or else some of checks failed.
fn unfixed(url: &str, base: &str, conflicting: Option<&[String]>, checks: &[Check]) -> String {
    match conflicting {
        Some(files) => {
            let files = if files.is_empty() { String::new() } else { format!(" in {}", files.join(", ")) };
            format!("pull request {url} conflicts with {base}{files}; merge {base} into its branch and push, then resume the run")
        }
        None => format!("pull request {url} failed {}", failed(checks).unwrap_or_default()),
    }
}

/// The failed ones among checks, worded as "check NAME (URL)" or "checks NAME (URL), NAME", the URL left out where
/// there is none; None when none failed.
fn failed(checks: &[Check]) -> Option<String> {
    let failed: Vec<String> = checks
        .iter()
        .filter(|check| check.outcome == CheckOutcome::Failed)
        .map(|check| match &check.url {
            Some(url) => format!("{} ({url})", check.name),
            None => check.name.clone(),
        })
        .collect();
    match failed.len() {
        0 => None,
        1 => Some(format!("check {}", failed[0])),
        _ => Some(format!("checks {}", failed.join(", "))),
    }
}

/// The fix rounds taken, as a failure adds them: "; the fix round taken was for failing check build", "; the 2 fix
/// rounds taken were for 1. failing check build, 2. a conflict with the base"; empty for none.
fn tried(fixes: &[WatchFix]) -> String {
    match fixes {
        [] => String::new(),
        [fix] => format!("; the fix round taken was for {}", fix.cause.words()),
        _ => {
            let causes: Vec<String> =
                fixes.iter().zip(1..).map(|(fix, k)| format!("{k}. {}", fix.cause.words())).collect();
            format!("; the {} fix rounds taken were for {}", fixes.len(), causes.join(", "))
        }
    }
}

/// Whether one of checks is still running.
fn pending(checks: &[Check]) -> bool {
    checks.iter().any(|check| check.outcome == CheckOutcome::Pending)
}
