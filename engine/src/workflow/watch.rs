//! The watch of a run that watches its pull request (docs/design.md, "Watching the pull request"): after publish, phase watch polls the
//! run's pull request until it is merged and its merge commit's checks pass, and fails the run on what would stop it
//! getting there; a failing check or a conflict with the base it first has the Builder fix, in a fix round, up to
//! RunState::max_watch_fixes times. A run that answers reviews (RunState::answer_reviews) also has the Builder answer
//! the review threads its writers and named bots (RunState::review_bots) leave unanswered, in review rounds, which
//! count toward the same limit.

use std::collections::{BTreeMap, BTreeSet};

use super::turn::{left_out_path, rejected_path, unchanged_path};
use super::{turn, Outcome, Stopped, Workflow};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;
use crate::host::{
    git_status, Check, CheckOutcome, FailedCheck, GhError, ReviewThread, WatchedPr, FAILED_LOG_LINES, PUSH_SCANS,
};
use crate::json::Object;
use crate::local_gate;
use crate::paths::file_name;
use crate::pipeline::WATCH;
use crate::prompts::Prompt;
use crate::pull_request::is_branch_of;
use crate::quality::QUALITY_OK;
use crate::run_worktree::Work;
use crate::state::{review_threads_words, FixCause, FixEnd, WatchFix, WatchStage, MAX_REPLY_TRIES};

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
    /// Open, its head commit (full id) failing as cause says, or with review threads to answer, and a fix round may
    /// answer that.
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

    /// One look at the pull request at url, into base, and what it calls for; true once it is done. For a run that
    /// answers reviews, an open pull request's unresolved review threads are read with it (read_threads). A fix round
    /// an earlier orchestrator left unfinished is taken up first (take_up_left_round): finished, or dropped as what it
    /// answered has moved on. Then judge decides: each stage it passes is saved as RunState::watch and logged, and a
    /// fix it asks for is recorded in RunState::watch_fixes and taken (fix_round), unless origin's branch has moved on
    /// (origin_is_at). Threads read count the questions the run asked that still stand (RunState::open_questions), and
    /// a change of that count that changes the stage's words (RunState::watch_words) is saved and logged too. A look gh
    /// fails is logged and taken again at the next poll; review threads gh fails to read are logged and the look judged
    /// without them, but an unfinished review round whose threads file (watch-fix-<k>-threads.md) is not written yet
    /// waits for a look that reads them.
    ///
    /// Errors: origin's URLs are no longer the run's (origin_change), checked before each look, which may fetch; the
    /// run fails as judge says, or gh cannot be used (GhError::Unusable: gh missing or logged out, a URL gh cannot be
    /// asked about); reading an unfinished review round's threads file fails; fix_round's and
    /// end_fix_round's; saving fails.
    pub(super) fn look(&mut self, url: &str, base: &str) -> Outcome<bool> {
        let looked = match self.origin_change() {
            Ok(Some(changed)) => return Err(Stopped::Failed(changed)),
            Ok(None) => self.host.watched_pr(&self.state.cwd, url),
            // As when gh fails: the project's machine may be out of reach for a while.
            Err(e) => Err(GhError::Failed(e)),
        };
        let pr = match looked {
            Ok(pr) => pr,
            Err(GhError::Unusable(e)) => {
                return Err(Stopped::Failed(OrchestratorError(format!("cannot watch {url}: {e}"))));
            }
            Err(GhError::Failed(e)) => {
                self.human.log(&format!("could not read {url}, looking again in {POLL_SECONDS} s: {e}"));
                return Ok(false);
            }
        };
        let threads = self.read_threads(&pr, url)?;
        let words_before = self.state.watch_words();
        if let Some(threads) = &threads {
            self.state.open_questions = open_questions(threads, &self.state.watch_fixes) as u32;
        }
        if self.take_up_left_round(&pr, threads.as_deref(), url)? {
            return Ok(false);
        }
        let s = &self.state;
        let threads = threads.unwrap_or_default();
        match judge(&pr, &threads, url, base, self.clocks.wall() as i64, &s.watch_fixes, s.max_watch_fixes) {
            Judged::Done => {
                self.state.watch = None;
                self.human.log(&format!("{url} is merged and its merge commit's checks passed"));
                return Ok(true);
            }
            Judged::Failed(why) => return Err(Stopped::Failed(OrchestratorError(why))),
            Judged::Wait(stage) => {
                let moved = self.state.watch != Some(stage);
                self.state.watch = Some(stage);
                let words = self.state.watch_words();
                if moved || words != words_before {
                    self.save()?;
                }
                if words != words_before {
                    self.human.log(&format!("{url}: {}", words.unwrap_or_default()));
                }
            }
            Judged::Fix { head, cause } => {
                if !self.origin_is_at(&head, url)? {
                    return Ok(false);
                }
                let quality_round_before = self.state.quality_round;
                let fix = WatchFix {
                    head,
                    cause,
                    quality_round_before,
                    ended: None,
                    pushed: None,
                    replies: BTreeMap::new(),
                    asked: BTreeMap::new(),
                    reply_failures: 0,
                    questions: BTreeSet::new(),
                    left_out: None,
                    made_before: None,
                    known_off_branch: BTreeSet::new(),
                    went_without: BTreeSet::new(),
                    unknown: Object::new(),
                };
                self.state.watch_fixes.push(fix);
                self.state.watch = Some(WatchStage::Fixing);
                self.save()?;
                self.human.log(&format!("{url}: {}", self.state.watch_words().unwrap_or_default()));
                self.fix_round(url, &threads)?;
            }
        }
        Ok(false)
    }

    /// Whether origin's branch is at head, where the pull request at url is by the look: not where someone pushed
    /// since, or the look came before GitHub took a push in. A fix round that answers head could not push then
    /// (PushTo::over), so none starts; that is logged, and the next look sees the new head. Errors: a fetch's; the run
    /// has no branch.
    fn origin_is_at(&self, head: &str, url: &str) -> Outcome<bool> {
        let Some(branch) = self.state.branch.as_deref() else {
            return Err(OrchestratorError("a fix round before the run has a branch".into()).into());
        };
        let now = self.fetch(branch)?;
        if now != head {
            self.human.log(&format!(
                "{url} is at {head}, but {REMOTE}'s {branch} at {now} already, looking again in {POLL_SECONDS} s"
            ));
        }
        Ok(now == head)
    }

    /// The unresolved review threads of the pull request at url, which pr is, for a look to judge with: none unless it
    /// is open and the run answers reviews; None when gh failed to read them, which is logged, so that the look still
    /// answers a check or a conflict while they cannot be read. Errors: gh cannot be used (GhError::Unusable).
    fn read_threads(&mut self, pr: &WatchedPr, url: &str) -> Outcome<Option<Vec<ReviewThread>>> {
        if !matches!(pr, WatchedPr::Open { .. }) || !self.state.answer_reviews {
            return Ok(Some(vec![]));
        }
        match self.host.review_threads(&self.state.cwd, url, &self.state.review_bots) {
            Ok(threads) => Ok(Some(threads)),
            Err(GhError::Unusable(e)) => Err(Stopped::Failed(OrchestratorError(format!("cannot watch {url}: {e}")))),
            Err(GhError::Failed(e)) => {
                self.human.log(&format!(
                    "could not read the review threads of {url}, looking again in {POLL_SECONDS} s: {e}"
                ));
                Ok(None)
            }
        }
    }

    /// The fix round an earlier orchestrator left unfinished, if the last of RunState::watch_fixes is one, taken up
    /// for the pull request at url, which pr is, with its review threads as the look read them (None when gh failed
    /// to read them): finished while the pull request's head is still the one it answers, or the one a review round
    /// pushed (WatchFix::pushed), but a review round whose threads file (watch-fix-<k>-threads.md) is not written yet
    /// waits for a look that reads the threads; otherwise dropped (end_fix_round). True when the look ends with it,
    /// taken or waiting; false when there is none or it was dropped. Errors: reading the threads file fails;
    /// fix_round's and end_fix_round's.
    fn take_up_left_round(&mut self, pr: &WatchedPr, threads: Option<&[ReviewThread]>, url: &str) -> Outcome<bool> {
        let Some(fix) = self.state.watch_fixes.last().filter(|fix| fix.ended.is_none()).cloned() else {
            return Ok(false);
        };
        let answers = |head: &String| *head == fix.head || fix.pushed.as_ref() == Some(head);
        if matches!(pr, WatchedPr::Open { head, .. } if answers(head)) {
            // A review round whose threads file is not written yet needs the threads; it waits for a look that
            // reads them. Once written, the round reads nothing more of them.
            let k = self.state.watch_fixes.len();
            let threads_path = format!("{}/watch-fix-{k}-threads.md", self.state.dir());
            let needs_threads = matches!(fix.cause, FixCause::Review(_))
                && fix.pushed.is_none()
                && self.host.read(&threads_path)?.is_none();
            match (threads, needs_threads) {
                (Some(threads), _) => self.fix_round(url, threads)?,
                (None, false) => self.fix_round(url, &[])?,
                (None, true) => {}
            }
            return Ok(true);
        }
        let k = self.state.watch_fixes.len();
        let said = format!("gave up fix round {k}: {url} is no longer open at {}", fix.head);
        self.end_fix_round(FixEnd::Dropped, &said)?;
        Ok(false)
    }

    /// Fix round k, the last of RunState::watch_fixes, for the pull request at url, whose unresolved review threads,
    /// read with the look, are threads: in a worktree of the run's branch at origin's (open_fix_tree), merge the base
    /// in for a conflict, then have the last editing step's role fix the failing checks or the merge's conflicts, or
    /// answer the review threads (review_turn), writing watch-fix-<k>.md; with the quality gate, judge the result
    /// as a quality round (numbered on from WatchFix::quality_round_before) and have the role answer each one it
    /// fails, writing watch-fix-<k>-<a>.md for answer a, up to max_quality_rounds analyses or until it is stuck, as
    /// in the steps; then commit what changed on top (commit_fix). All of this is done once more where a review round's
    /// report says `fixed` but the pull request's files would stay as they are (asks_again). Then scan the commits for
    /// secrets and push them, never forced, onto the head the round answers alone (PushTo::over), and end the round
    /// (end_fix_round) as FixEnd::Pushed, or FixEnd::ChangedNothing for a round that changed nothing. A review round
    /// records what it pushed (WatchFix::pushed) instead and goes on to post its replies (post_replies), which end it.
    ///
    /// Every part is taken again only if not done yet, by the files it left and the branch's state, so a resume
    /// finishes the round: a merge in progress is the round's, its turn owed until its report is written; a merge
    /// already committed is not made again; a review round that pushed only posts the replies it has not posted. A
    /// merge that conflicts in nothing takes no turn, and a checks round of a head GitHub lists no failed check of any
    /// more (one run again, say), or a review round one of whose threads threads no longer holds (resolved since),
    /// ends at once, dropped. A round that stopped for commits its role made off the run's branch, resumed without
    /// them, takes its turns again (settle_left_out).
    ///
    /// The run's base (RunState::base) moves to where the change leaves the base branch: for a conflict round, the
    /// base's commit it merges; with the gate, for a checks or review round, the merge-base of the branch and origin's
    /// base, which publish may have merged in. The gate judges the change from there.
    ///
    /// Errors: gitleaks or, with the gate, its tools cannot run here; the worktree cannot be opened; gh cannot be used
    /// for the checks or the replies (GhError::Unusable); a turn's, a quality round's or git's errors; origin's branch
    /// no longer at the round's head, nothing pushed, after which a resume drops the round (through_all_the_same); a
    /// merge that still holds conflict markers, and a secret in the round's commits, both left local, the error saying
    /// what to do before a resume; post_replies'; saving fails.
    pub(super) fn fix_round(&mut self, url: &str, threads: &[ReviewThread]) -> Outcome<()> {
        let k = self.state.watch_fixes.len();
        let fix = self.state.watch_fixes[k - 1].clone();
        if fix.pushed.is_some() {
            return self.post_replies(url);
        }
        if matches!(fix.cause, FixCause::Review(_)) && !self.state.answer_reviews {
            let said = format!("gave up fix round {k}: the run no longer answers review threads (--no-answer-reviews)");
            return self.end_fix_round(FixEnd::Dropped, &said);
        }
        // As check_start would for a run with work ahead, which it does not take for a watch.
        self.host.check_gitleaks(PUSH_SCANS)?;
        if self.state.quality_gate.is_on() {
            local_gate::preflight(self.host)?;
        }
        self.open_fix_tree(&fix.head)?;
        let Some(at) = self.take_fix_turns(url, k, threads)? else { return Ok(()) };
        if at != fix.head {
            let (wd, leaks) = (self.state.work_dir().to_string(), self.state.leaks_path(&format!("watch-fix-{k}")));
            self.push_branch(&wd, &fix.head, &leaks, Some(&fix.head))?;
        }
        if let FixCause::Review(_) = fix.cause {
            self.state.watch_fixes[k - 1].pushed = Some(at);
            self.save()?;
            return self.post_replies(url);
        }
        if at == fix.head {
            return self.end_fix_round(FixEnd::ChangedNothing, &format!("fix round {k} changed nothing"));
        }
        let said = format!("fix round {k} pushed {at} to {url}");
        self.end_fix_round(FixEnd::Pushed(at), &said)
    }

    /// Have the role take fix round k, for the pull request at url, in the round's worktree, already open, until there
    /// is a commit to push: prompt it for what the round answers (threads as fix_round's), have it take its turns
    /// (answer_round) and commit what they changed (commit_fix), once more where asks_again says so. Returns the
    /// branch's commit, the pull request's head where the round made none; None once the round is ended, dropped, as
    /// what it answers is gone: no failed check is listed any more, or a thread was resolved since. Errors: the
    /// prompts', answer_round's, commit_fix's, asks_again's and end_fix_round's.
    fn take_fix_turns(&mut self, url: &str, k: usize, threads: &[ReviewThread]) -> Outcome<Option<String>> {
        let report_path = format!("{}/watch-fix-{k}.md", self.state.dir());
        loop {
            // Read each time: asks_again changes where the round's quality rounds start.
            let fix = self.state.watch_fixes[k - 1].clone();
            let text = match &fix.cause {
                FixCause::Conflict(files) => self.conflict_prompt(&fix.head, files, &report_path)?,
                FixCause::Checks(_) => match self.checks_prompt(url, k, &fix.head, &report_path)? {
                    Some(text) => Some(text),
                    None => {
                        let said =
                            format!("fix round {k} ended: GitHub lists no failed check of {} any more", fix.head);
                        self.end_fix_round(FixEnd::Dropped, &said)?;
                        return Ok(None);
                    }
                },
                FixCause::Review(ids) => match self.review_prompt(k, &fix.head, ids, threads, &report_path)? {
                    Some(text) => Some(text),
                    None => {
                        let said = format!("fix round {k} ended: a review thread it answers is no longer unresolved");
                        self.end_fix_round(FixEnd::Dropped, &said)?;
                        return Ok(None);
                    }
                },
            };
            if let Some(text) = text {
                let text = text + &self.left_out_note(k)?;
                self.answer_round(k, &fix, &report_path, text)?;
            }
            let at = self.commit_fix(k, &fix)?;
            if !self.asks_again(k, &fix, &at, &report_path)? {
                return Ok(Some(at));
            }
        }
    }

    /// Whether the role of fix round k, fix, is to take its turn once more before anything is pushed or posted: a
    /// review round's report at report_path answers a thread `fixed`, but the files of at, the commit the round is
    /// about to push, are those of the pull request's head, whatever became of the change. The round's reports are
    /// then moved aside (unchanged_path), so that review_prompt asks for the threads again and the gate judges the
    /// round anew; the report's one retry (RunState::retried) counts as used. False once the role was asked so: what it
    /// then reports counts as written, as a change pushed before the round is rightly `fixed`. Errors: git's; a file
    /// cannot be read or moved; saving fails.
    fn asks_again(&mut self, k: usize, fix: &WatchFix, at: &str, report_path: &str) -> Outcome<bool> {
        let FixCause::Review(ids) = &fix.cause else { return Ok(false) };
        if self.asked_again(report_path)? {
            return Ok(false);
        }
        let report = self.host.read(report_path)?.unwrap_or_default();
        let given = answers(&report, ids.len()).into_iter().zip(1..);
        let fixed: Vec<usize> =
            given.filter(|(a, _)| a.as_ref().is_some_and(|a| a.word == AnswerWord::Fixed)).map(|(_, i)| i).collect();
        if fixed.is_empty()
            || (at != fix.head && !self.changed_files(self.state.work_dir(), &[&fix.head, at])?.is_empty())
        {
            return Ok(false);
        }
        let file = file_name(report_path).to_string();
        if !self.state.retried.contains(&file) {
            // Saved by set_reports_aside before the report is moved, so that no resume retries what comes next.
            self.state.retried.push(file);
        }
        self.set_reports_aside(k, unchanged_path)?;
        self.human.log(&format!(
            "[{}] {} answers {} fixed, but the pull request's files are unchanged; moved it to {}, prompting once more",
            self.fix_role()?,
            file_name(report_path),
            threads_words(&fixed),
            file_name(&unchanged_path(report_path))
        ));
        Ok(true)
    }

    /// Whether asks_again had the role of the review round whose report goes to report_path take its turn once more:
    /// the report moved aside then stays, and tells. Errors: it cannot be read.
    fn asked_again(&self, report_path: &str) -> Result<bool, OrchestratorError> {
        Ok(self.host.read(&unchanged_path(report_path))?.is_some())
    }

    /// Have the role take fix round k, for fix, on its prompt text, its report to go to report_path: a review round's
    /// turn (review_turn) or another round's (fix_turn); then, with the quality gate, the round's quality rounds
    /// (fix_quality). Errors: the turn's and the quality rounds'.
    fn answer_round(&mut self, k: usize, fix: &WatchFix, report_path: &str, text: String) -> Outcome<()> {
        match &fix.cause {
            FixCause::Review(ids) => self.review_turn(k, report_path, text, ids.len())?,
            _ => self.fix_turn(report_path, text).map(drop)?,
        }
        if self.state.quality_gate.is_on() {
            self.fix_quality(k, fix)?;
        }
        Ok(())
    }

    /// The prompt of a conflict round answering head, in the fix round's worktree, which open_fix_tree left at head or
    /// past it: the base branch merged in, conflicts left for the role, its report to go to report_path. None when the
    /// round takes no turn: the round's merge was committed already, HEAD being past head with no merge in progress,
    /// and no turn of the round wrote a report, or the merge conflicted in nothing. files are the files the look found
    /// conflicting, named when a resumed merge lists none, its files resolved and staged. Moves the run's base to the
    /// base branch's commit merged (set_base), unless resumed. Errors: git's or a fetch's; the prompt cannot be filled;
    /// saving fails.
    pub(super) fn conflict_prompt(
        &mut self,
        head: &str,
        files: &[String],
        report_path: &str,
    ) -> Outcome<Option<String>> {
        let wd = self.state.work_dir().to_string();
        let resumed = self.host.merging(&wd)?;
        if !resumed && self.host.git_head(&wd)?.as_deref() != Some(head) {
            // The round's merge, committed by an earlier orchestrator, by the human after a leak, or by the role in
            // its turn. That turn may be owed again (settle_left_out), or its result to be judged.
            let mut reported = false;
            for path in [report_path, &left_out_path(report_path)] {
                reported |= self.host.read(path)?.is_some();
            }
            return if reported {
                Ok(Some(self.conflict_text(&self.base_branch()?, files, report_path)?))
            } else {
                Ok(None)
            };
        }
        let base_branch = self.base_branch()?;
        let base = self.fetch(&base_branch)?;
        if !resumed {
            self.set_base(&base)?;
        }
        let conflicts = self.host.start_merge(&wd, &base_branch, &base)?;
        if conflicts.is_empty() && !resumed {
            return Ok(None);
        }
        let listed = if conflicts.is_empty() { files } else { &conflicts };
        Ok(Some(self.conflict_text(&base_branch, listed, report_path)?))
    }

    /// The text of a conflict round's prompt: base_branch merged in, which conflicted in files, the report to go to
    /// report_path. Errors: the prompt cannot be filled.
    fn conflict_text(
        &self,
        base_branch: &str,
        files: &[String],
        report_path: &str,
    ) -> Result<String, OrchestratorError> {
        let files = match files.join(", ") {
            f if f.is_empty() => "the files the merge conflicted in".to_string(),
            f => f,
        };
        self.prompts.fill(
            Prompt::ConflictFixPrompt,
            &[("base_branch", base_branch), ("files", &files), ("report_path", report_path)],
        )
    }

    /// The prompt of checks round k answering head, a commit of the pull request at url, its report to go to
    /// report_path: it points the role at watch-fix-<k>-checks.md, written here with head's failed checks
    /// (checks_file) unless a resumed round wrote it already. None when GitHub lists no failed check of head any more.
    /// With the gate, moves the run's base to the merge-base of the branch and origin's base branch (set_base).
    /// Errors: gh cannot be used for the checks (GhError::Unusable); git's, a fetch's or a write's; the prompt cannot
    /// be filled; saving fails.
    fn checks_prompt(&mut self, url: &str, k: usize, head: &str, report_path: &str) -> Outcome<Option<String>> {
        self.gate_base_at_merge_base()?;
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

    /// With the gate, the run's base moved to the merge-base of the fix tree's branch and origin's base branch
    /// (set_base), for a round that merges nothing in. Errors: git's or a fetch's; saving fails.
    pub(super) fn gate_base_at_merge_base(&mut self) -> Outcome<()> {
        if !self.state.quality_gate.is_on() {
            return Ok(());
        }
        let base = self.merge_base_with_origin(self.state.work_dir(), "HEAD")?;
        self.set_base(&base)
    }

    /// The merge-base of commit, as git in the directory dir reads it, and origin's base branch, fetched for it: the
    /// newest commit of that branch which commit holds. Errors: git's or a fetch's.
    pub(super) fn merge_base_with_origin(&self, dir: &str, commit: &str) -> Outcome<String> {
        let base_branch = self.base_branch()?;
        let base = self.fetch(&base_branch)?;
        Ok(self.host.git(dir, &["merge-base", commit, &base])?.trim().to_string())
    }

    /// The prompt of review round k answering head, its report to go to report_path: it points the role at
    /// watch-fix-<k>-threads.md, written here with the threads ids names, as threads gives them (threads_file),
    /// unless the round wrote it already. Once the round's report was moved aside for it (asks_again), it says that the
    /// pull request does not have the change reported. None when one of ids is not among threads, as it was resolved
    /// since. With the gate, moves the run's base as a checks round does. Errors: git's, a fetch's or a write's; the
    /// prompt cannot be filled; saving fails.
    fn review_prompt(
        &mut self,
        k: usize,
        head: &str,
        ids: &[String],
        threads: &[ReviewThread],
        report_path: &str,
    ) -> Outcome<Option<String>> {
        self.gate_base_at_merge_base()?;
        let threads_path = format!("{}/watch-fix-{k}-threads.md", self.state.dir());
        if self.host.read(&threads_path)?.is_none() {
            let asked: Option<Vec<&ReviewThread>> =
                ids.iter().map(|id| threads.iter().find(|thread| thread.id == *id)).collect();
            let Some(asked) = asked else { return Ok(None) };
            self.host.write(&threads_path, &threads_file(head, &asked), false)?;
            let newest = asked.iter().filter_map(|t| Some((t.id.clone(), t.comments.last()?.id.clone()))).collect();
            self.state.watch_fixes[k - 1].asked = newest;
            self.save()?;
        }
        let mut values = vec![("threads_path", threads_path.as_str()), ("report_path", report_path)];
        if !self.asked_again(report_path)? {
            return Ok(Some(self.prompts.fill(Prompt::ReviewFixPrompt, &values)?));
        }
        let unchanged = unchanged_path(report_path);
        values.push(("unchanged_path", &unchanged));
        Ok(Some(self.prompts.fill(Prompt::UnchangedReviewPrompt, &values)?))
    }

    /// The turn of review round k that writes its report at report_path, prompted with text, answering n threads
    /// (answers reads it). A report that leaves a thread without an answer is set aside and asked for once more
    /// (set_aside, RETRY_REVIEW_PROMPT), unless its retry was used, as asks_again uses it too; a thread still
    /// unanswered then gets Answer::fallback when the replies are posted. Errors: the turns'; the retry prompt cannot
    /// be filled; saving fails.
    fn review_turn(&mut self, k: usize, report_path: &str, text: String, n: usize) -> Outcome<()> {
        let file = file_name(report_path).to_string();
        let retry_text = |w: &Self, missing: &[usize]| {
            let threads = threads_words(missing);
            let threads_path = format!("{}/watch-fix-{k}-threads.md", w.state.dir());
            let rejected = rejected_path(report_path);
            let values = [
                ("rejected_path", rejected.as_str()),
                ("threads", &threads),
                ("threads_path", &threads_path),
                ("report_path", report_path),
            ];
            w.prompts.fill(Prompt::RetryReviewPrompt, &values)
        };
        let mut text = text;
        if self.state.retrying.as_deref() == Some(&file) {
            // A resume while the retry turn is owed: the threads it asks about are in the report set aside.
            let rejected = self.host.read(&rejected_path(report_path))?.unwrap_or_default();
            text = retry_text(self, &unanswered(&answers(&rejected, n)))?;
        }
        loop {
            let out = self.fix_turn(report_path, text)?;
            let missing = unanswered(&answers(&out, n));
            if missing.is_empty() || self.state.retried.contains(&file) {
                break;
            }
            let role = self.fix_role()?;
            self.set_aside(&role, report_path, &format!("gives no answer to {}", threads_words(&missing)))?;
            text = retry_text(self, &missing)?;
        }
        if self.state.retrying.as_deref() == Some(&file) {
            self.state.retrying = None;
            self.save()?;
        }
        Ok(())
    }

    /// Ok when gitleaks, with the rules of the run's base at base (Host::refuse_secret_in_text), finds no secret in
    /// body, the reply to review thread i (counted from 1) of fix round k, whose answers are in report_path, before it
    /// is posted to the pull request at url. Its report is written to the round's leaks file. Errors: the scan cannot
    /// run; or it finds a secret, which fails the run naming each finding's line, rule and fingerprint and telling the
    /// human to take it out of thread i's answer in report_path and resume.
    fn refuse_secret_in_reply(
        &self,
        body: &str,
        base: &str,
        url: &str,
        k: usize,
        i: usize,
        report_path: &str,
    ) -> Outcome<()> {
        let leaks_path = self.state.leaks_path(&format!("watch-fix-{k}-reply"));
        let remedy = format!(
            "The reply is thread {i}'s answer in {report_path}. Take the secret out of it there and resume the run: \
             it stays in phase {WATCH} and posts the replies not posted yet."
        );
        self.host.refuse_secret_in_text(&self.state.cwd, body, base, &leaks_path, "the reply", &remedy).map_err(|e| {
            Stopped::Failed(OrchestratorError(format!(
                "the reply to review thread {i} of fix round {k} was not posted to {url}: {e}"
            )))
        })
    }

    /// Post the replies of review round k, the last of RunState::watch_fixes, which pushed already, to the pull request
    /// at url: each thread's answer from its report (review_turn), worded by reply_body, posted to each thread with no
    /// reply recorded in WatchFix::replies yet, which records each as gh posts it, and a question among them in
    /// WatchFix::questions. Each reply is scanned for secrets first with the run's base's rules (Host::scan_text), as a
    /// fix round's commit is before its push (push_branch): a reply gitleaks finds one in is not posted, and the run
    /// fails with the round under way, the replies before it posted, for the human to take the secret out of the report
    /// and resume. Then the round ends (end_fix_round): FixEnd::Pushed with the commit it pushed, or
    /// FixEnd::Answered when it pushed nothing. A reply gh fails to post is logged, the others still tried, and leaves
    /// the round under way, for the next look to post the rest; a look that fails to post one counts toward
    /// MAX_REPLY_TRIES (WatchFix::reply_failures), at which the round ends with them unposted, so a post GitHub always
    /// refuses does not hold the watch. Errors: gh cannot be used (GhError::Unusable); the
    /// round's report is gone; the run has no base; a reply cannot be scanned, or holds a secret; saving fails.
    fn post_replies(&mut self, url: &str) -> Outcome<()> {
        let k = self.state.watch_fixes.len();
        let fix = self.state.watch_fixes[k - 1].clone();
        let (FixCause::Review(ids), Some(pushed)) = (&fix.cause, fix.pushed.clone()) else {
            unreachable!("only a review round that pushed posts replies")
        };
        let report_path = format!("{}/watch-fix-{k}.md", self.state.dir());
        let Some(report) = self.host.read(&report_path)? else {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "fix round {k} pushed, but its report {report_path}, which holds the replies to post, is gone"
            ))));
        };
        let base = self.state.base.clone();
        let base = base.ok_or_else(|| OrchestratorError("a fix round's replies before the run has a base".into()))?;
        // Its retry is over by now (review_turn), so a thread still without an answer gets the fallback.
        let answered = answers(&report, ids.len()).into_iter().map(|a| a.unwrap_or_else(Answer::fallback));
        let mut unposted = vec![];
        for ((id, answer), i) in ids.iter().zip(answered).zip(1..) {
            if fix.replies.contains_key(id) {
                continue;
            }
            let body = reply_body(&answer, &self.state.run_id, k);
            self.refuse_secret_in_reply(&body, &base, url, k, i, &report_path)?;
            match self.host.reply_to_thread(&self.state.cwd, url, id, &body) {
                Ok(reply) => {
                    let fix = &mut self.state.watch_fixes[k - 1];
                    fix.replies.insert(id.clone(), reply);
                    if answer.word == AnswerWord::Question {
                        fix.questions.insert(id.clone());
                    }
                    self.save()?;
                }
                Err(GhError::Unusable(e)) => {
                    return Err(Stopped::Failed(OrchestratorError(format!(
                        "cannot answer review thread {i} of fix round {k} on {url}: {e}"
                    ))));
                }
                Err(GhError::Failed(e)) => {
                    self.human.log(&format!("could not answer review thread {i} of fix round {k} on {url}: {e}"));
                    unposted.push(i);
                }
            }
        }
        if !unposted.is_empty() {
            self.state.watch_fixes[k - 1].reply_failures += 1;
            self.save()?;
            let tries = self.state.watch_fixes[k - 1].reply_failures;
            if tries < MAX_REPLY_TRIES {
                self.human.log(&format!(
                    "fix round {k}: trying the replies to {} again in {POLL_SECONDS} s",
                    threads_words(&unposted)
                ));
                return Ok(());
            }
            self.human.log(&format!(
                "fix round {k}: gave up the replies to {} after {tries} looks failed to post them",
                threads_words(&unposted)
            ));
        }
        // "3 review threads", or "1 of 3 review threads" where replies were given up.
        let threads = match unposted.len() {
            0 => fix.cause.words(),
            left => format!("{} of {}", ids.len() - left, fix.cause.words()),
        };
        if pushed == fix.head {
            return self.end_fix_round(FixEnd::Answered, &format!("fix round {k} answered {threads} on {url}"));
        }
        let said = format!("fix round {k} pushed {pushed} to {url} and answered {threads}");
        self.end_fix_round(FixEnd::Pushed(pushed), &said)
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
    /// next look sets again; close the agents (Agents::vacate) and leave the round's worktree (leave_worktree). One
    /// that stays, as one holding changes, may hold a resolution the human was sent to finish, and a later round's
    /// open_fix_tree meets it. The branch of a dropped round goes back to the head it answered (move_branch_back), but
    /// for a review round that pushed already, whose commit origin has. The round still counts toward max_watch_fixes.
    /// A review round that posted questions (WatchFix::questions) notifies the human of them, "Builder asks in 2 review
    /// threads of <url>", however it ends, once its end is saved. Errors: saving fails; the workflow has no editing
    /// step to name (fix_step); git cannot tell where the branch is.
    pub(super) fn end_fix_round(&mut self, end: FixEnd, said: &str) -> Outcome<()> {
        let k = self.state.watch_fixes.len();
        let dropped = end == FixEnd::Dropped && self.state.watch_fixes[k - 1].pushed.is_none();
        let head = self.state.watch_fixes[k - 1].head.clone();
        self.state.watch_fixes[k - 1].ended = Some(end);
        self.state.watch = None;
        self.save()?;
        self.human.log(said);
        // After the save, so that a resume, finding the round ended, never sends it again.
        let asked = self.state.watch_fixes[k - 1].questions.len();
        if asked > 0 {
            let url = self.state.pr_url.clone().unwrap_or_default();
            let label = self.label(&self.fix_role()?);
            self.human.notify(&format!("{label} asks in {} of {url}", review_threads_words(asked)), &self.state.task);
        }
        // The round is over, so an agent still running costs it nothing; open_fix_tree looks again before the next.
        if let Err(e) = self.agents.vacate(&mut self.state, self.human) {
            self.human.log(&format!("could not end the agents of fix round {k}: {e}"));
        }
        // No resume takes up what is left of a round saved as ended, so a save that fails is told of only after it. A
        // run another orchestrator took over is that one's to clean up.
        let left = self.save();
        if let Err(Stopped::TakenOver(_)) = left {
            return left;
        }
        let tree_gone = self.leave_worktree();
        if dropped {
            self.move_branch_back(&head, tree_gone)?;
        }
        left
    }

    /// Have the run's branch back at head, the commit a dropped fix round answered, so that a commit the round made and
    /// never pushed does not leave the branch diverged from origin's: only one the run made (is_branch_of), and only
    /// with tree_gone, the round's worktree removed, as one that stays has the branch checked out. The log names the
    /// commit the branch was at, if another, when it is moved, when git refuses to, and when it is left there. Nothing
    /// is done for a run without a branch, or whose branch is gone. Errors: git cannot tell where the branch is.
    fn move_branch_back(&self, head: &str, tree_gone: bool) -> Outcome<()> {
        let s = &self.state;
        let Some(branch) = s.branch.as_deref() else { return Ok(()) };
        let Some(at) = self.host.branch_commit(&s.cwd, branch)?.filter(|at| at != head) else { return Ok(()) };
        let said = if !is_branch_of(branch, &s.run_id) {
            format!("{branch} stays at {at}, not moved back to {head}, as the run did not make it")
        } else if tree_gone {
            match self.host.move_branch(&s.cwd, branch, head) {
                Ok(()) => format!("moved {branch} back from {at} to {head}"),
                Err(e) => format!("could not move {branch} back from {at} to {head}: {e}"),
            }
        } else {
            format!("{branch} stays at {at}, not moved back to {head}, as the worktree stays")
        };
        self.human.log(&said);
        Ok(())
    }

    /// Have a worktree of the run's branch, at origin's, for a fix round to work in, and the run's agents working
    /// there: the one at the run's own place (RunState::own_worktree), recorded as RunState::worktree from then on, so
    /// that the run's git steps, gate snapshots and agents all go there and the checkout stays the human's. One still
    /// there is taken as it is while its HEAD is head, the pull request's head the round answers, or holds it, as the
    /// round's own work an earlier orchestrator left; at any other commit, as an earlier round left it, it is reset to
    /// head. Where origin's branch was rewritten since publish or an earlier round, one that has not begun starts
    /// without what the rewrite took off, in a worktree there or made anew (holds_what_origin_took_off). The agents are
    /// closed first (Agents::vacate), since they ran wherever the run worked before, and opened again in the tree, once
    /// it is set up (set_up_tree), which a tree made here is, and one still there only if an earlier orchestrator left
    /// its setup unfinished. Errors: the run saved a worktree that is not its own, which stays untouched
    /// (own_worktree_for); Agents::vacate's; the setup's; git's; origin cannot be reached, or its URLs are no longer
    /// the run's (reaching_origin); a tree left at another commit that holds changes, which the error asks the human to
    /// discard; a tree not on the run's branch, as the human may have switched it, which the error asks them to switch
    /// back; settle_left_out's.
    pub(super) fn open_fix_tree(&mut self, head: &str) -> Outcome<()> {
        let s = &self.state;
        let cwd = s.cwd.clone();
        let branch =
            s.branch.clone().ok_or_else(|| OrchestratorError("a fix round before the run has a branch".into()))?;
        let tree = self.own_worktree_for(Work::FixRound { head })?;
        let vacated = self.agents.vacate(&mut self.state, self.human);
        // Whatever it gave: a workspace left open is not the run's to close any more.
        self.save()?;
        vacated?;
        let there = self.host.is_worktree(&cwd, &tree)?;
        // One the human made that no setup was tried in yet is taken up as theirs (set_up_tree).
        if !there || (self.state.setup_owed.is_some() && !self.state.tree_by_hand) {
            // By the base commit the pull request holds now, not RunState::base: an in-place run may have recorded a
            // commit there that was never merged, and a correction of octoflow.toml that was merged since reaches a
            // round once the pull request's branch has it.
            let pushed = self.fetch(&branch)?;
            if !there {
                self.follow_rewrite(&branch, &pushed)?;
            }
            let base = self.merge_base_with_origin(&cwd, &pushed)?;
            let brought_over = if there { self.state.brought_over.clone() } else { vec![] };
            self.owe_setup(&base, brought_over)?;
        }
        if !there {
            self.reaching_origin(|| self.host.add_branch_worktree(&cwd, &tree, &branch))?;
            self.human.log(&format!("fixing on {branch} in worktree {tree}"));
        } else {
            self.on_run_branch(&tree, &branch, head)?;
        }
        self.log_head(&tree, &branch)?;
        self.settle_left_out(&tree, &branch)?;
        if there {
            self.bring_to_head(&tree, &branch, head)?;
        }
        self.begin_fix_round(&tree, &branch)?;
        if self.state.worktree.as_deref() != Some(tree.as_str()) {
            self.state.worktree = Some(tree);
            self.save()?;
        }
        self.set_up_tree()?;
        self.prepare()
    }

    /// Whether at, the commit of the run's branch in the repository at dir, still holds what origin's branch, now at
    /// now, was rewritten to be without: a commit that was the pull request's head as publish pushed it
    /// (RunState::published_commit) or by a fix round of the run (WatchFix::pull_request_heads). False once the round
    /// under way has begun, as what the branch has then is the round's own. Errors: git's.
    fn holds_what_origin_took_off(&self, dir: &str, at: &str, now: &str) -> Outcome<bool> {
        let fixes = &self.state.watch_fixes;
        if fixes.last().is_none_or(|fix| fix.made_before.is_some()) {
            return Ok(false);
        }
        let by_rounds = fixes.iter().flat_map(WatchFix::pull_request_heads);
        let heads: BTreeSet<&str> = self.state.published_commit.as_deref().into_iter().chain(by_rounds).collect();
        for head in heads {
            // One pushed from elsewhere may never have been fetched, and is then not in at either.
            if self.host.has_commit(dir, head)?
                && self.host.is_ancestor(dir, head, at)?
                && !self.host.is_ancestor(dir, head, now)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Move branch, the run's, checked out nowhere, to now, the commit of origin's, if that was rewritten and branch
    /// still holds what it took off (holds_what_origin_took_off): a round's push would bring that back, or be refused as
    /// no fast-forward. The log names the commit branch was at, which may hold commits of the human's too. Errors:
    /// git's, as where branch is checked out after all.
    fn follow_rewrite(&self, branch: &str, now: &str) -> Outcome<()> {
        let cwd = &self.state.cwd;
        let Some(at) = self.host.branch_commit(cwd, branch)?.filter(|at| at != now) else { return Ok(()) };
        if self.holds_what_origin_took_off(cwd, &at, now)? {
            self.host.move_branch(cwd, branch, now)?;
            self.human.log(&format!("moved {branch} from {at} to {now}, as {REMOTE}'s was rewritten"));
        }
        Ok(())
    }

    /// Have tree, a fix tree on branch that was there already, at head, the pull request's head, or past it: at any other
    /// commit, as an earlier round left it, or one that holds what origin's branch was rewritten to be without
    /// (holds_what_origin_took_off), it is reset to head, and the log names the commit it was at. Errors: git's or a
    /// fetch's; one to be reset holds changes, which the error asks the human to discard.
    fn bring_to_head(&self, tree: &str, branch: &str, head: &str) -> Outcome<()> {
        let at = self.head_commit(tree)?;
        if at == head {
            return Ok(());
        }
        // Fetched first: head may be a push this clone has not seen.
        self.fetch(branch)?;
        let past_head = self.host.is_ancestor(tree, head, &at)?;
        if past_head && !self.holds_what_origin_took_off(tree, &at, head)? {
            return Ok(());
        }
        if self.host.merging(tree)? || !git_status(self.host, tree)?.trim().is_empty() {
            let why = if past_head {
                format!("which has commits that were taken off the pull request, whose head is {head}")
            } else {
                format!("which is not on {head}, the pull request's head")
            };
            return Err(Stopped::Failed(OrchestratorError(format!(
                "worktree {tree} holds changes an earlier fix round left on {at}, {why}; discard \
                 them there (git reset --hard and git clean -fd) and resume the run: it then fixes {head}"
            ))));
        }
        self.host.git(tree, &["reset", "--quiet", "--hard", head])?;
        self.human.log(&format!("reset worktree {tree} from {at} to {head}, the pull request's head"));
        Ok(())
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
        let step = self.fix_step()?;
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

    /// The last editing step, whose role takes the turns of fix rounds. Errors: the workflow has none.
    fn fix_step(&self) -> Result<crate::pipeline::Step, OrchestratorError> {
        self.pipeline.last_edit().cloned().ok_or_else(|| {
            OrchestratorError(format!("a fix round in workflow {}, which has no editing step", self.pipeline.name()))
        })
    }

    /// The role that takes the turns of fix rounds (fix_step). Errors: as fix_step's.
    fn fix_role(&self) -> Result<String, OrchestratorError> {
        Ok(self.fix_step()?.role)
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

    /// The files staged in the fix tree wd holding conflict markers that fix round fix's turn left, sorted
    /// (Host::staged_conflict_markers): judged against every commit the staged tree may take a line from, so that
    /// a marker-like line one of them brought in is not one: fix.head; the base's commit a conflict round merged
    /// (RunState::base); MERGE_HEAD, while a merge is in progress; and what each merge committed on the branch's own
    /// line since fix.head brought in, its parents but the first (first parents only, so not the base's own merges
    /// it brought in). A merge's first parent is fix.head or a commit of the round's own, whose markers are not to be
    /// trusted. However the turn merged, reset, committed or renamed, what is judged is what commit_fix would commit.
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
    /// it, for the caller to push; returns the branch's commit, fix.head when the round made none. Errors: git's; the
    /// tree no longer on the run's branch (on_run_branch); commits of the round's left off it (check_left_off_branch),
    /// what is on it committed; conflict markers the round's turn left (left_markers), for the human to resolve, the
    /// round's changes left staged.
    fn commit_fix(&mut self, k: usize, fix: &WatchFix) -> Outcome<String> {
        let wd = self.state.work_dir().to_string();
        let branch = self.state.branch.clone().unwrap_or_default();
        // The role may have broken its prompt's rules in its turn: switched branches, or merged and committed.
        self.on_run_branch(&wd, &branch, &fix.head)?;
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
                FixCause::Review(_) => format!("Answer {}", fix.cause.words()),
                cause => format!("Fix {}", cause.words()),
            };
            self.host.git(&wd, &["commit", "--quiet", "-m", &title, "-m", &body])?;
        }
        // Once what the turn left is committed, so that a branch squashed into the tree counts as taken in.
        self.check_left_off_branch(k, &wd, &branch)?;
        Ok(self.head_commit(&wd)?)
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
/// fixes, its fix rounds so far, and may take max_fixes; threads are an open pull request's unresolved review
/// threads, read for a run that answers reviews, else empty. Open and conflicting, or else with a failed check, or
/// else with threads to answer (to_answer): a fix of its head, unless a fix round already took that head on
/// (answered_before), which then waits for GitHub to show the round's push or, for a round that changed nothing,
/// fails; or unless max_fixes rounds were taken, which fails naming the files that conflict where known, the checks
/// that failed or the threads to answer, and the causes of the rounds taken. Open otherwise: waiting on its checks,
/// then on the merge. Merged: failed as a check of the merge commit failed, else waiting on them and, for
/// NO_CHECKS_GRACE_SECONDS after the merge, on the first of them; done once all passed. Closed unmerged: failed.
pub(super) fn judge(
    pr: &WatchedPr,
    threads: &[ReviewThread],
    url: &str,
    base: &str,
    now: i64,
    fixes: &[WatchFix],
    max_fixes: u32,
) -> Judged {
    match pr {
        WatchedPr::Open { head, conflicting, checks } => {
            let failed_names = || checks.iter().filter(|c| c.outcome == CheckOutcome::Failed).map(|c| c.name.clone());
            let unanswered = to_answer(threads, fixes);
            let cause = match conflicting {
                Some(files) => FixCause::Conflict(files.clone()),
                None if failed(checks).is_some() => FixCause::Checks(failed_names().collect()),
                None if !unanswered.is_empty() => FixCause::Review(unanswered.iter().map(|t| t.id.clone()).collect()),
                None if pending(checks) => return Judged::Wait(WatchStage::ChecksPending),
                None => return Judged::Wait(WatchStage::AwaitingMerge),
            };
            if let Some(judged) = answered_before(head, &cause, url, fixes) {
                return judged;
            }
            if fixes.len() < max_fixes as usize {
                return Judged::Fix { head: head.clone(), cause };
            }
            Judged::Failed(unfixed(url, base, &cause, checks, &unanswered) + &tried(fixes))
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
/// no round took head on. A dropped round answered nothing, and an answered one no check or conflict, so neither
/// counts; nor does one that changed nothing for review threads to answer, which are new since, as the ones it took
/// on would have been answered.
fn answered_before(head: &str, cause: &FixCause, url: &str, fixes: &[WatchFix]) -> Option<Judged> {
    let review = matches!(cause, FixCause::Review(_));
    let k = fixes.iter().rposition(|fix| {
        fix.head == head
            && match fix.ended {
                Some(FixEnd::Dropped | FixEnd::Answered) => false,
                Some(FixEnd::ChangedNothing) => !review,
                _ => true,
            }
    })?;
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

/// Why the run fails on the open pull request at url into base that no fix round is left for cause: it conflicts, in
/// the files the cause names when it names any; or some of checks failed; or threads, the review threads to answer,
/// wait for an answer, each named by its file and line.
fn unfixed(url: &str, base: &str, cause: &FixCause, checks: &[Check], threads: &[&ReviewThread]) -> String {
    match cause {
        FixCause::Conflict(files) => {
            let files = if files.is_empty() { String::new() } else { format!(" in {}", files.join(", ")) };
            format!("pull request {url} conflicts with {base}{files}; merge {base} into its branch and push, then resume the run")
        }
        FixCause::Checks(_) => format!("pull request {url} failed {}", failed(checks).unwrap_or_default()),
        FixCause::Review(_) => {
            let named: Vec<String> = threads.iter().map(|thread| place(thread)).collect();
            format!(
                "pull request {url} has {} to answer, on {}; resolve them there, or resume the run with a higher \
                 --max-watch-fixes, or with --no-answer-reviews",
                cause.words(),
                named.join(", ")
            )
        }
    }
}

/// How many of threads, a pull request's unresolved review threads, hold a question the run asked that the human has
/// not answered: the newest of the replies fixes posted in the thread is a question (WatchFix::questions), no heeded
/// comment (ReviewComment::heeded) follows it, and the thread is not one to answer (to_answer), as it is when a heeded
/// author commented while the round that asked worked. A comment by anyone else does not answer it, as it does not
/// make the thread one to answer either.
pub(super) fn open_questions(threads: &[ReviewThread], fixes: &[WatchFix]) -> usize {
    // Each reply the run posted -> whether it asks a question.
    let replies: BTreeMap<&str, bool> = fixes
        .iter()
        .flat_map(|fix| fix.replies.iter().map(|(thread, reply)| (reply.as_str(), fix.questions.contains(thread))))
        .collect();
    let asks = |thread: &&ReviewThread| {
        let comments = &thread.comments;
        let Some(last) = comments.iter().rposition(|c| replies.contains_key(c.id.as_str())) else { return false };
        replies[comments[last].id.as_str()] && !comments[last + 1..].iter().any(|c| c.heeded)
    };
    let waiting: BTreeSet<&str> = to_answer(threads, fixes).iter().map(|t| t.id.as_str()).collect();
    threads.iter().filter(|t| !waiting.contains(t.id.as_str())).filter(asks).count()
}

/// The review threads among threads that wait for the run's answer: those with a heeded comment
/// (ReviewComment::heeded) that no reply one of fixes posted answers. A reply (WatchFix::replies) answers the
/// comments of its thread up to the newest one its round gave the Builder (WatchFix::asked), or, where that comment is
/// not among those read, every comment before it; so a heeded comment after the reply, or one written while the
/// round worked, still waits. The comments come oldest first.
fn to_answer<'t>(threads: &'t [ReviewThread], fixes: &[WatchFix]) -> Vec<&'t ReviewThread> {
    // Each reply the run posted -> the comment its round read last in that thread, where recorded.
    let answered: BTreeMap<&str, Option<&str>> = fixes
        .iter()
        .flat_map(|fix| {
            fix.replies.iter().map(|(thread, reply)| (reply.as_str(), fix.asked.get(thread).map(String::as_str)))
        })
        .collect();
    threads.iter().filter(|thread| waits(thread, &answered)).collect()
}

/// Whether thread has a heeded comment that no reply in answered (to_answer's) answers.
fn waits(thread: &ReviewThread, answered: &BTreeMap<&str, Option<&str>>) -> bool {
    let comments = &thread.comments;
    // Indices of the heeded comments no reply has answered yet.
    let mut waiting: Vec<usize> = vec![];
    for (i, comment) in comments.iter().enumerate() {
        match answered.get(comment.id.as_str()) {
            Some(read) => {
                let upto = read.and_then(|read| comments.iter().position(|c| c.id == read)).unwrap_or(i);
                waiting.retain(|&w| w > upto);
            }
            None if comment.heeded => waiting.push(i),
            None => {}
        }
    }
    !waiting.is_empty()
}

/// Where thread comments: "src/a.rs:12", or "src/a.rs (outdated)" once its line is gone.
fn place(thread: &ReviewThread) -> String {
    match thread.line {
        Some(line) => format!("{}:{line}", thread.path),
        None => format!("{} (outdated)", thread.path),
    }
}

/// The text of watch-fix-<k>-threads.md, what a review round's Builder reads of the threads to answer on head: each,
/// numbered from 1 in the order given, with where it comments, its diff hunk, fenced longer than any run of backticks
/// it holds, and its comments, oldest first, each quoted, so that no comment's text reads as the file's own structure.
/// Only heeded comments (ReviewComment::heeded) are given: a comment by anyone else, who could not have started the
/// round, is named and its text left out, so that it cannot instruct the Builder.
fn threads_file(head: &str, threads: &[&ReviewThread]) -> String {
    let mut text = format!("# Review threads to answer on {head}\n");
    for (thread, n) in threads.iter().zip(1..) {
        text.push_str(&format!("\n## Thread {n}\n\nOn {}.\n", place(thread)));
        if !thread.diff_hunk.is_empty() {
            let fence = "`".repeat(longest_run(&thread.diff_hunk, '`').max(2) + 1);
            text.push_str(&format!("\n{fence}diff\n{}\n{fence}\n", thread.diff_hunk.trim_end()));
        }
        for comment in &thread.comments {
            let author = comment.author.as_deref().unwrap_or("a deleted account");
            if !comment.heeded {
                text.push_str(&format!("\n{author}, who cannot write to the repository, commented; left out.\n"));
                continue;
            }
            text.push_str(&format!("\n{author} wrote:\n\n"));
            for line in comment.body.trim_end().lines() {
                text.push_str(&format!("> {line}\n").replace("> \n", ">\n"));
            }
        }
    }
    text
}

/// The length of the longest run of c in text; 0 for none.
fn longest_run(text: &str, c: char) -> usize {
    text.split(|ch| ch != c).map(str::len).max().unwrap_or(0)
}

/// How a review round's Builder answered a thread, the word its report gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AnswerWord {
    /// It changed the change as the thread asked.
    Fixed,
    /// It made no change, saying why.
    Declined,
    /// It needs to know more.
    Question,
}

impl AnswerWord {
    /// The word as a report and a reply write it.
    fn word(self) -> &'static str {
        match self {
            AnswerWord::Fixed => "fixed",
            AnswerWord::Declined => "declined",
            AnswerWord::Question => "question",
        }
    }
}

/// One thread's answer in a review round's report: its word, and the reply to post, Markdown, not empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Answer {
    pub word: AnswerWord,
    pub reply: String,
}

impl Answer {
    /// The answer a thread gets when the Builder gave it none, its one retry used: a question saying so, so that no
    /// reply is posted that the Builder did not write.
    fn fallback() -> Answer {
        Answer { word: AnswerWord::Question, reply: "The Builder gave no answer.".to_string() }
    }
}

/// The answers report, a review round's watch-fix-<k>.md, gives threads 1 to n, in order: thread i's from the first
/// section headed `## Thread i` whose first line that is not blank is `Answer: fixed`, `Answer: declined` or
/// `Answer: question` (the word in any case) and that has text after it, the reply; None for a thread with no such
/// section. A section runs to the next level-2 heading outside a fenced block (CommonMark's ``` or ~~~, a backtick
/// fence's info string holding no backtick), so a reply may quote one; a report that leaves a fence open to its end
/// is read with every level-2 heading ending a section, as a fence the Builder forgot to close must not swallow the
/// threads after it.
pub(super) fn answers(report: &str, n: usize) -> Vec<Option<Answer>> {
    let mut found: Vec<Option<Answer>> = vec![None; n];
    let sections = sections(report, true).unwrap_or_else(|| sections(report, false).unwrap_or_default());
    for (number, lines) in sections {
        let Some(i) = number.filter(|i| (1..=n).contains(i)) else { continue };
        if found[i - 1].is_some() {
            continue;
        }
        let mut rest = lines.iter().skip_while(|line| line.trim().is_empty());
        let Some(first) = rest.next() else { continue };
        let word = match first.trim().strip_prefix("Answer:").map(|w| w.trim().to_ascii_lowercase()).as_deref() {
            Some("fixed") => AnswerWord::Fixed,
            Some("declined") => AnswerWord::Declined,
            Some("question") => AnswerWord::Question,
            _ => continue,
        };
        let reply = rest.copied().collect::<Vec<&str>>().join("\n").trim().to_string();
        if !reply.is_empty() {
            found[i - 1] = Some(Answer { word, reply });
        }
    }
    found
}

/// A report's level-2 sections (answers'), each the thread number its heading names, if it names one, and its lines.
/// With fences, a heading inside a fenced block is a line of its section; None when a fence is still open at the end.
fn sections(report: &str, fences: bool) -> Option<Vec<(Option<usize>, Vec<&str>)>> {
    let mut sections: Vec<(Option<usize>, Vec<&str>)> = vec![];
    // The open fence's character and length, while inside a fenced block.
    let mut fence: Option<(char, usize)> = None;
    for line in report.lines() {
        let opened = fences.then(|| fence_run(line)).flatten();
        match (fence, opened) {
            (None, Some((c, run))) => {
                let info = &line.trim_start()[run..];
                if !(c == '`' && info.contains('`')) {
                    fence = Some((c, run));
                }
            }
            (Some((c, run)), Some((d, len))) if c == d && len >= run && line.trim().chars().all(|ch| ch == c) => {
                fence = None
            }
            _ => {}
        }
        let heading = if fence.is_none() && opened.is_none() { line.strip_prefix("## ") } else { None };
        if let Some(heading) = heading {
            let number = heading.trim().strip_prefix("Thread ").and_then(|i| i.trim().parse::<usize>().ok());
            sections.push((number, vec![]));
        } else if let Some((_, lines)) = sections.last_mut() {
            lines.push(line);
        }
    }
    fence.is_none().then_some(sections)
}

/// The fence character and the length of its run that line starts with, indented or not, when that is three or more
/// backticks or tildes; None for any other line.
fn fence_run(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_start();
    let c = trimmed.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = trimmed.chars().take_while(|ch| *ch == c).count();
    (run >= 3).then_some((c, run))
}

/// The numbers, from 1, of the threads answers leaves without an answer.
fn unanswered(answers: &[Option<Answer>]) -> Vec<usize> {
    answers.iter().zip(1..).filter(|(answer, _)| answer.is_none()).map(|(_, i)| i).collect()
}

/// Threads by their numbers, as the run's log and the retry prompt name them: "thread 2", "threads 2, 3".
fn threads_words(numbers: &[usize]) -> String {
    let numbers: Vec<String> = numbers.iter().map(usize::to_string).collect();
    match numbers.len() {
        1 => format!("thread {}", numbers[0]),
        _ => format!("threads {}", numbers.join(", ")),
    }
}

/// The reply review round k of run run_id posts for answer: its text, then a line saying which run and round wrote
/// it and how it answered.
pub(super) fn reply_body(answer: &Answer, run_id: &str, k: usize) -> String {
    format!("{}\n\n---\n*octoflow run `{run_id}`, watch fix round {k}: {}.*", answer.reply, answer.word.word())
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
