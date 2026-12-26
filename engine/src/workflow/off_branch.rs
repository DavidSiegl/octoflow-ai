//! A work dir that is not on the run's branch, and commits made there that the branch does not hold: the errors that
//! stop a run for them and say how the human takes them over, and what a fix round makes of those the human left out.

use std::collections::{BTreeMap, BTreeSet};

use super::turn::left_out_path;
use super::{Outcome, Stopped, Workflow};
use crate::error::OrchestratorError;
use crate::host::{shlex_quote, DEFAULT_TIMEOUT};
use crate::paths::file_name;
use crate::prompts::Prompt;
use crate::state::LeftOut;

/// `git log`, printing what its format says and nothing else, whatever the user's settings: no lines of gpg's
/// (log.showSignature), and in UTF-8 (i18n.logOutputEncoding).
const LOG: [&str; 6] = ["-c", "log.showSignature=false", "-c", "i18n.logOutputEncoding=UTF-8", "log", "--no-decorate"];

impl Workflow<'_> {
    /// Fail if HEAD is not the run's branch, which holds the Builder's uncommitted change until publishing; a run
    /// with nothing to publish, whose branch publish is leaving, is not checked. Where commits are there that the
    /// branch lacks, the error also says how to take them over.
    ///
    /// Otherwise the commit lands on whatever the human checked out, and the run's branch is pushed without it.
    pub(super) fn check_branch(&self) -> Result<(), OrchestratorError> {
        let s = &self.state;
        let branch = match &s.branch {
            Some(b) if self.will_push() => b,
            _ => return Ok(()),
        };
        let current = self.host.checked_out_branch(s.work_dir())?;
        if current.as_ref() == Some(branch) {
            return Ok(());
        }
        let mut take_over = String::new();
        // Without the branch there is nothing to compare with.
        if let Some(holds) = self.host.branch_commit(s.work_dir(), branch)? {
            let at = self.head_commit(s.work_dir())?;
            if !self.lacked(s.work_dir(), &holds, &at)?.is_empty() {
                take_over = self.take_over(s.work_dir(), branch, &holds, &[at].into(), "the run's")?;
            }
        }
        Err(OrchestratorError(format!(
            "{} is on {}, not {branch}, which holds this run's change; check out {branch}{take_over} and resume",
            s.work_dir(),
            current.as_deref().unwrap_or("HEAD")
        )))
    }

    /// Check that tree, the worktree of the fix round under way, which answers head, is on branch, the run's branch,
    /// which the human or a role may have switched. Errors: git's or a fetch's; saving fails; the tree is on another
    /// branch or detached, which the error asks the human to put right, first making branch again at head if it is
    /// gone, as when it was deleted or renamed. Where the round left commits off branch (left_off), it also says how to
    /// take them over, and they are saved as ones the human was told of (WatchFix::left_out).
    pub(super) fn on_run_branch(&mut self, tree: &str, branch: &str, head: &str) -> Outcome<()> {
        if self.host.checked_out_branch(tree)?.as_deref() == Some(branch) {
            return Ok(());
        }
        let (holds, make_again) = match self.host.branch_commit(tree, branch)? {
            Some(commit) => (commit, String::new()),
            None => {
                // It may be a push that this clone has not seen.
                if !self.host.has_commit(tree, head)? {
                    self.fetch(branch)?;
                }
                let command = format!("git branch {} {head}", shlex_quote(branch));
                (head.to_string(), format!("make {branch}, which is gone, again by `{command}`, "))
            }
        };
        let mut take_over = String::new();
        if let Some(left) = self.left_off(tree, branch, &holds)? {
            take_over = self.take_over(tree, branch, &holds, &left.commits, "the fix round's")?;
            self.save_left_out(left)?;
        }
        Err(Stopped::Failed(OrchestratorError(format!(
            "worktree {tree} is not on {branch}, the run's branch; {make_again}check {branch} out there{take_over} and \
             resume the run"
        ))))
    }

    /// Check that fix round k left no commit of its own off branch, the run's branch, which its worktree tree is on: a
    /// role may commit on another branch and switch back, and its report then says what branch does not hold. Errors:
    /// git's; saving fails; there are such commits (left_off), which the error says how to take over, and which are
    /// saved as ones the human was told of (WatchFix::left_out).
    pub(super) fn check_left_off_branch(&mut self, k: usize, tree: &str, branch: &str) -> Outcome<()> {
        let Some(holds) = self.host.branch_commit(tree, branch)? else { return Ok(()) };
        let Some(left) = self.left_off(tree, branch, &holds)? else { return Ok(()) };
        let take_over = self.take_over(tree, branch, &holds, &left.commits, "the fix round's")?;
        self.save_left_out(left)?;
        Err(Stopped::Failed(OrchestratorError(format!(
            "fix round {k} made commits in worktree {tree} off {branch}, the run's branch, so they were not pushed; \
             with {branch} checked out there{take_over} and resume the run"
        ))))
    }

    /// Go on with the fix round under way in its worktree tree, on branch, made anew or not, after an error told the
    /// human of commits left off branch (WatchFix::left_out); nothing where none did. Where branch holds all of them by
    /// now (not_taken_over), the round's report stands, and with the gate the change is judged with them: again, where
    /// the last quality round has no answer yet, or else by the next one. Otherwise the human left some out, so what
    /// the round reported does not hold: its reports are moved aside (left_out_path), for its turns to be taken again
    /// and judged as quality rounds of their own. Either way the commits by themselves stop the round no more
    /// (WatchFix::known_off_branch, WatchFix::went_without). Dying part way leaves it all to be done again. Errors:
    /// git's; a file cannot be moved; saving fails.
    pub(super) fn settle_left_out(&mut self, tree: &str, branch: &str) -> Outcome<()> {
        let Some(told) = self.state.watch_fixes.last().and_then(|fix| fix.left_out.clone()) else { return Ok(()) };
        let k = self.state.watch_fixes.len();
        let still = self.not_taken_over(tree, branch, &told)?;
        if still.is_empty() {
            let (n, q) = (self.state.round, self.last_judged(k)?);
            let a = q - self.state.watch_fixes[k - 1].quality_round_before;
            // One answered already would get no second turn if it failed again. So also when this is done again after
            // the file was moved, which leaves the round before it, answered, as the last.
            if a > 0 && self.host.read(&format!("{}/watch-fix-{k}-{a}.md", self.state.dir()))?.is_none() {
                self.set_aside_left_out(&self.state.quality_path(n, q))?;
            }
        } else {
            self.set_reports_aside(k)?;
            self.human.log(&format!(
                "fix round {k} goes on without the commits left off {branch}, {}, and its turn is taken again",
                still.join(", ")
            ));
        }
        let fix = &mut self.state.watch_fixes[k - 1];
        fix.left_out = None;
        if !still.is_empty() {
            // One taken over earlier may have gone with the run's branch, and be left out now.
            fix.known_off_branch.retain(|tip| !told.made.contains(tip));
            fix.went_without.extend(told.made);
        }
        fix.known_off_branch.extend(told.commits.into_iter().filter(|tip| !still.contains(tip)));
        self.save()
    }

    /// Those of told.commits with a commit of told.made that branch still lacks. It has one also where a commit made on
    /// it since the human was told has the same author, date and subject, as `git cherry-pick` keeps them: a conflict
    /// resolved makes it another change. One of told.commits this clone no longer has counts as lacked. Errors: git's.
    fn not_taken_over(&self, tree: &str, branch: &str, told: &LeftOut) -> Result<Vec<String>, OrchestratorError> {
        let since = self.authored(tree, &[&format!("{}..refs/heads/{branch}", told.branch_at)])?;
        let mut still = vec![];
        for tip in &told.commits {
            let taken = self.host.has_commit(tree, tip)? && {
                let lacked = self.lacked(tree, &format!("refs/heads/{branch}"), tip)?;
                let ids: Vec<&str> = lacked.iter().filter(|c| told.made.contains(*c)).map(String::as_str).collect();
                // Without a commit named, git log would list HEAD's.
                ids.is_empty() || self.authored(tree, &[&["--no-walk"], &ids[..]].concat())?.is_subset(&since)
            };
            if !taken {
                still.push(tip.clone());
            }
        }
        Ok(still)
    }

    /// The author, author's date and subject, as one line, of each commit that `git log` lists in tree for commits, its
    /// arguments: in UTF-8, or as the commit has them where they are no text of the encoding it names. Errors: git's.
    fn authored(&self, tree: &str, commits: &[&str]) -> Result<BTreeSet<Vec<u8>>, OrchestratorError> {
        let args = [&LOG[..], &["--format=%an%x09%ae%x09%at%x09%s"], commits, &["--"]].concat();
        let listed = self.host.git_verbatim(tree, &args)?;
        Ok(listed.split(|&byte| byte == b'\n').filter(|line| !line.is_empty()).map(<[u8]>::to_vec).collect())
    }

    /// The last quality round of fix round k whose quality file is written; WatchFix::quality_round_before when none
    /// is. Errors: a file cannot be read.
    fn last_judged(&self, k: usize) -> Result<u32, OrchestratorError> {
        let mut q = self.state.watch_fixes[k - 1].quality_round_before;
        while self.host.read(&self.state.quality_path(self.state.round, q + 1))?.is_some() {
            q += 1;
        }
        Ok(q)
    }

    /// Move the run's file at path aside (left_out_path), with its record among the turns, unsaved. Errors: it cannot be
    /// moved.
    fn set_aside_left_out(&mut self, path: &str) -> Result<(), OrchestratorError> {
        let aside = left_out_path(path);
        self.host.rename(path, &aside)?;
        self.state.turns.moved(file_name(path), file_name(&aside));
        Ok(())
    }

    /// Move each report the turns of fix round k wrote aside, unsaved, so that the turns are owed again, and have the
    /// next be judged as new quality rounds. Errors: a file cannot be read or moved.
    fn set_reports_aside(&mut self, k: usize) -> Result<(), OrchestratorError> {
        let dir = self.state.dir();
        let mut written = vec![];
        let mut path = format!("{dir}/watch-fix-{k}.md");
        while self.host.read(&path)?.is_some() {
            written.push(path);
            path = format!("{dir}/watch-fix-{k}-{}.md", written.len());
        }
        // The last first, so that dying in between leaves the others to be found by the same count.
        for path in written.iter().rev() {
            self.set_aside_left_out(path)?;
            self.state.retried.retain(|retried| retried != file_name(path));
        }
        (self.state.prompted, self.state.retrying) = (None, None);
        self.state.watch_fixes[k - 1].quality_round_before = self.last_judged(k)?;
        Ok(())
    }

    /// What the role of fix round k hears, at the end of its prompt, of commits off the run's branch that do not stop
    /// the round (WatchFix::known_off_branch, WatchFix::went_without): LEFT_OUT_NOTE after a blank line; "" when there
    /// are none. Errors: the note cannot be filled in.
    pub(super) fn left_out_note(&self, k: usize) -> Result<String, OrchestratorError> {
        let fix = &self.state.watch_fixes[k - 1];
        let commits: Vec<String> = fix.known_off_branch.union(&fix.went_without).cloned().collect();
        if commits.is_empty() {
            return Ok(String::new());
        }
        let commits = commits.join(", ");
        Ok(format!("\n\n{}", self.prompts.fill(Prompt::LeftOutNote, &[("commits", &commits)])?))
    }

    /// The last commit made on each branch other than branch, or on none, in tree, the worktree a new fix round is to
    /// work in: those are not the round's (WatchFix::known_off_branch). None where no worktree is there yet. Errors:
    /// git's.
    pub(super) fn off_branch_before(&self, tree: &str, branch: &str) -> Result<BTreeSet<String>, OrchestratorError> {
        if !self.host.is_worktree(&self.state.cwd, tree)? {
            return Ok(BTreeSet::new());
        }
        Ok(self.made_off_branch(tree, branch)?.tips)
    }

    /// Save left as what the human was told the fix round under way left off the run's branch, with what they were told
    /// before and the round has not settled. Errors: saving fails.
    fn save_left_out(&mut self, left: LeftOut) -> Outcome<()> {
        let Some(fix) = self.state.watch_fixes.last_mut() else { return Ok(()) };
        match &mut fix.left_out {
            Some(told) => {
                told.commits.extend(left.commits);
                told.made.extend(left.made);
            }
            None => fix.left_out = Some(left),
        }
        self.save()
    }

    /// What the fix round under way left off branch, the run's, which is at the commit holds, or is to be made there
    /// where it is gone: each other branch, or a detached HEAD, that has a commit made in tree, the round's worktree,
    /// which branch lacks. A branch that was only looked at has commits branch lacks too, but none made there. Not what
    /// WatchFix::known_off_branch names or holds, and what WatchFix::went_without names only with a commit that is new
    /// since, whose work may rest on it. Where branch is gone, also what went with it (add_gone_with), whatever those
    /// two fields name, as branch had it: but not before the round's turn began, as it is an earlier round's then. None
    /// where nothing is left. Errors: git's; a file cannot be read.
    fn left_off(&self, tree: &str, branch: &str, holds: &str) -> Result<Option<LeftOut>, OrchestratorError> {
        let Some(fix) = self.state.watch_fixes.last() else { return Ok(None) };
        let (known, without) = (&fix.known_off_branch, &fix.went_without);
        let log = self.made_off_branch(tree, branch)?;
        // Where HEAD is now, the log has not left yet.
        let tips = &log.tips | &[self.head_commit(tree)?].into();
        let mut left = LeftOut { commits: BTreeSet::new(), made: BTreeSet::new(), branch_at: holds.to_string() };
        // The log of a worktree made anew does not have those the round went without.
        let by_the_round: BTreeSet<String> = log.commits.union(without).cloned().collect();
        for tip in tips.difference(known) {
            let mut made = vec![];
            for commit in self.lacked_of(&by_the_round, tree, holds, tip)? {
                if !self.held_by_any(tree, &commit, known)? {
                    made.push(commit);
                }
            }
            if made.iter().any(|commit| !without.contains(commit)) {
                left.commits.insert(tip.clone());
                left.made.extend(made);
            }
        }
        if self.host.branch_commit(tree, branch)?.is_none() && self.turn_begun()? {
            self.add_gone_with(tree, &log, &by_the_round, &mut left)?;
        }
        Ok((!left.commits.is_empty()).then_some(left))
    }

    /// Add to left what went with the run's branch, which is gone from tree and which log is read for: the commits of
    /// by_the_round it was left with that left.branch_at lacks, and the last of them as one to take over, unless one of
    /// left.commits has their changes, or those of the commit it was amended to. Errors: git's.
    fn add_gone_with(
        &self,
        tree: &str,
        log: &MadeOffBranch,
        by_the_round: &BTreeSet<String>,
        left: &mut LeftOut,
    ) -> Result<(), OrchestratorError> {
        let Some(at) = &log.run_branch_left_at else { return Ok(()) };
        let made = self.lacked_of(by_the_round, tree, &left.branch_at, at)?;
        let mut held = made.is_empty();
        for tip in &left.commits {
            for commit in [at, log.amended_to(at)] {
                held = held || self.lacked_of(by_the_round, tree, tip, commit)?.is_empty();
            }
        }
        if !held {
            left.commits.insert(at.clone());
        }
        left.made.extend(made);
        Ok(())
    }

    /// Whether the role was prompted for the first turn of the fix round under way, which its report outlasts. Errors:
    /// the report cannot be read.
    fn turn_begun(&self) -> Result<bool, OrchestratorError> {
        let report = format!("watch-fix-{}.md", self.state.watch_fixes.len());
        Ok(self.state.prompted.as_ref() == Some(&report)
            || self.host.read(&format!("{}/{report}", self.state.dir()))?.is_some())
    }

    /// Those of commits among what tip has and ours lacks (lacked). Errors: git's.
    fn lacked_of(
        &self,
        commits: &BTreeSet<String>,
        tree: &str,
        ours: &str,
        tip: &str,
    ) -> Result<Vec<String>, OrchestratorError> {
        let mut lacked = self.lacked(tree, ours, tip)?;
        lacked.retain(|commit| commits.contains(commit));
        Ok(lacked)
    }

    /// Whether one of tips, those this clone still has, is commit or has it as an ancestor. Errors: git's.
    fn held_by_any(&self, tree: &str, commit: &str, tips: &BTreeSet<String>) -> Result<bool, OrchestratorError> {
        for tip in tips {
            if self.host.has_commit(tree, tip)? && self.host.is_ancestor(tree, commit, tip)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Have git log what HEAD does in tree, a worktree on branch, from now on, where it does not: under
    /// core.logAllRefUpdates=false it writes no log of its own accord, but goes on with one there is. made_off_branch
    /// tells nothing without it. Errors: git's.
    pub(super) fn log_head(&self, tree: &str, branch: &str) -> Result<(), OrchestratorError> {
        if self.host.git_run(tree, &["reflog", "exists", "HEAD"], DEFAULT_TIMEOUT)?.status == 0 {
            return Ok(());
        }
        // Points HEAD where it points already, which logs an entry and moves nothing, also while a merge is in progress.
        let at = format!("refs/heads/{branch}");
        let args =
            ["-c", "core.logAllRefUpdates=true", "symbolic-ref", "-m", "checkout: the log starts here", "HEAD", &at];
        self.host.git(tree, &args).map(drop)
    }

    /// The commits that tip, a commit, has and ours, a commit or a full ref, lacks, by full id, newest first. None where
    /// ours has what they change by other commits, as after a cherry-pick or a squash. tree is a worktree of the
    /// repository. Errors: git's.
    fn lacked(&self, tree: &str, ours: &str, tip: &str) -> Result<Vec<String>, OrchestratorError> {
        if self.host.is_ancestor(tree, tip, ours)? {
            return Ok(vec![]);
        }
        let range = format!("{ours}...{tip}");
        let listed = self.host.git(tree, &["rev-list", "--cherry-pick", "--right-only", &range])?;
        // Squashed ones have no commit of the same change; merging them then changes nothing. A git too old to tell
        // (before 2.38), or a merge that conflicts, leaves them lacked.
        let args = ["merge-tree", "--write-tree", "--no-messages", ours, tip];
        let merged = self.host.git_run(tree, &args, DEFAULT_TIMEOUT)?;
        if merged.status == 0 {
            let held = self.host.git(tree, &["rev-parse", "--verify", &format!("{ours}^{{tree}}")])?;
            if merged.stdout.trim() == held.trim() {
                return Ok(vec![]);
            }
        }
        Ok(listed.lines().map(str::to_string).collect())
    }

    /// What tree's own HEAD log says of what was committed there, read for branch, the run's. Errors: git's.
    fn made_off_branch(&self, tree: &str, branch: &str) -> Result<MadeOffBranch, OrchestratorError> {
        let args = [&LOG[..], &["--walk-reflogs", "--format=%H %gs", "HEAD"]].concat();
        // An entry may quote a commit's subject, which need not be text; what tells the entries apart is.
        let log = self.host.git_verbatim(tree, &args)?;
        Ok(MadeOffBranch::of(&String::from_utf8_lossy(&log), branch))
    }

    /// What an error that asks the human to check branch, at the commit holds, out in tree says of commits, those there
    /// that branch lacks: how to take them over if they are whose, between commas; "" for none. Errors: git's.
    fn take_over(
        &self,
        tree: &str,
        branch: &str,
        holds: &str,
        commits: &BTreeSet<String>,
        whose: &str,
    ) -> Result<String, OrchestratorError> {
        let commits: Vec<&str> = commits.iter().map(String::as_str).collect();
        let how = match commits[..] {
            [] => return Ok(String::new()),
            [at] if self.host.is_ancestor(tree, holds, at)? => {
                format!("`git merge --ff-only {at}`")
            }
            _ => "`git cherry-pick` of each".to_string(),
        };
        let listed = commits.join(" ");
        Ok(format!(
            ", take over the commits there that {branch} lacks (`git log {}..{listed}`) if they are {whose}, by \
             {how},",
            shlex_quote(branch)
        ))
    }
}

/// What a worktree's HEAD log says was done off the run's branch, and where that branch was left.
#[derive(Debug, Default, PartialEq, Eq)]
struct MadeOffBranch {
    /// The commit each other branch, or a detached HEAD, was last left at.
    tips: BTreeSet<String>,
    /// Every commit made there, on whichever branch: not one that HEAD only moved to.
    commits: BTreeSet<String>,
    /// The commit the run's branch was last left at for another or a detached HEAD, which it may have moved from since;
    /// None if it never was, or was given another name while checked out, whose place tips then has.
    run_branch_left_at: Option<String>,
    /// Each commit amended there -> the one that replaced it.
    amended: BTreeMap<String, String>,
}

impl MadeOffBranch {
    /// log, one entry a line, the newest first, each the commit HEAD was then at and what moved it there, read for
    /// branch, the run's.
    fn of(log: &str, branch: &str) -> MadeOffBranch {
        // By where HEAD was: a branch's name, or a commit id while detached.
        let mut left: BTreeMap<&str, &str> = BTreeMap::new();
        let (mut commits, mut amended) = (BTreeSet::new(), BTreeMap::new());
        let mut before = None;
        // Where HEAD is, as far as the entries tell: a checkout's names the branch or commit it was asked for.
        let mut on = branch;
        for line in log.lines().rev() {
            let (commit, what) = line.split_once(' ').unwrap_or((line, ""));
            match Move::of(what) {
                Some(Move::Checkout { from, to }) => {
                    left.extend(before.map(|at| (from, at)));
                    on = to;
                }
                Some(Move::RebaseStart { to }) => {
                    left.extend(before.map(|at| (on, at)));
                    on = to.unwrap_or(commit);
                }
                Some(Move::RebaseEnd { to }) => {
                    left.remove(to);
                    on = to;
                }
                Some(Move::Rename { from, to }) => {
                    // It goes on under its new name, and is left by that.
                    left.remove(from);
                    on = to;
                }
                None if only_moves(what) => {}
                None => {
                    commits.insert(commit.to_string());
                    if let Some(at) = before.filter(|at| what.starts_with("commit (amend): ") && *at != commit) {
                        amended.insert(at.to_string(), commit.to_string());
                    }
                }
            }
            before = Some(commit);
        }
        let run_branch_left_at = left.remove(branch).map(str::to_string);
        let tips = left.into_values().map(str::to_string).collect();
        MadeOffBranch { tips, commits, run_branch_left_at, amended }
    }

    /// The last of the commits that commit was amended to, one after the other; commit itself if it was not. One of
    /// them where they lead back to an earlier one.
    fn amended_to<'a>(&'a self, commit: &'a str) -> &'a str {
        let mut last = commit;
        for _ in 0..self.amended.len() {
            last = self.amended.get(last).map_or(last, String::as_str);
        }
        last
    }
}

/// What a HEAD log entry says of HEAD going from one branch, or none, to another.
enum Move<'a> {
    /// A checkout, from and to a branch's name or a commit, to as it was asked for.
    Checkout { from: &'a str, to: &'a str },
    /// A rebase left where HEAD was, whose name it does not say: for the branch to, or for no branch.
    RebaseStart { to: Option<&'a str> },
    /// A rebase, finished or aborted, is back on the branch to.
    RebaseEnd { to: &'a str },
    /// The branch checked out, from, was given the name to.
    Rename { from: &'a str, to: &'a str },
}

impl<'a> Move<'a> {
    /// what, an entry's text, read; None for one that leaves HEAD where it is, or detached as it was.
    fn of(what: &'a str) -> Option<Move<'a>> {
        let (action, how) = what.split_once(": ")?;
        if action == "checkout" {
            let (from, to) = how.strip_prefix("moving from ")?.split_once(" to ")?;
            return Some(Move::Checkout { from, to });
        }
        if action == "Branch" {
            let (from, to) = how.strip_prefix("renamed refs/heads/")?.split_once(" to refs/heads/")?;
            return Some(Move::Rename { from, to });
        }
        // A pull that rebases writes its own command before the step: "pull --rebase origin main (start)".
        if action.ends_with(" (start)") {
            return Some(Move::RebaseStart { to: None });
        }
        if action == "rebase" {
            return Some(Move::RebaseStart { to: Some(how.strip_prefix("checkout ")?) });
        }
        let ended = action.ends_with(" (finish)") || action.ends_with(" (abort)");
        let to = how.strip_prefix("returning to refs/heads/").filter(|_| ended)?;
        Some(Move::RebaseEnd { to })
    }
}

/// Whether what, a HEAD log entry's text, says that HEAD moved to a commit there was already. An entry it does not know
/// counts as a commit made, so that work is rather asked about than passed over.
fn only_moves(what: &str) -> bool {
    let moves = [
        "checkout:",
        "reset:",
        "clone:",
        "Branch: renamed",
        "rebase: checkout",
        "rebase (start)",
        "rebase (finish)",
        "rebase (abort)",
    ];
    let forwarded = what.ends_with(": Fast-forward") && !what.starts_with("commit");
    what.is_empty() || forwarded || moves.iter().any(|m| what.starts_with(m))
}

#[cfg(test)]
mod tests;
