//! A work dir that is not on the run's branch, and commits made there off that branch: the errors that stop a run for
//! them and say how the human takes them over, and what a fix round makes of those the human left out.

use std::collections::{BTreeMap, BTreeSet};

use super::turn::left_out_path;
use super::{Outcome, Stopped, Workflow};
use crate::error::OrchestratorError;
use crate::host::DEFAULT_TIMEOUT;
use crate::paths::file_name;
use crate::prompts::Prompt;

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
        let left_out = self.lacked_at_head(s.work_dir(), branch)?;
        let take_over = self.take_over(s.work_dir(), branch, &left_out, "the run's")?;
        Err(OrchestratorError(format!(
            "{} is on {}, not {branch}, which holds this run's change; check out {branch}{take_over} and resume",
            s.work_dir(),
            current.as_deref().unwrap_or("HEAD")
        )))
    }

    /// Check that tree, the worktree of the fix round under way, is on branch, the run's branch, which the human or a
    /// role may have switched. Errors: git's; saving fails; the tree is on another branch or detached, which the error
    /// asks the human to put right. Where commits are there that branch lacks, it also says how to take the round's
    /// over, and they are saved as ones the human was told of (WatchFix::left_out).
    pub(super) fn on_run_branch(&mut self, tree: &str, branch: &str) -> Outcome<()> {
        if self.host.checked_out_branch(tree)?.as_deref() == Some(branch) {
            return Ok(());
        }
        let left_out = self.lacked_at_head(tree, branch)?;
        let take_over = self.take_over(tree, branch, &left_out, "the fix round's")?;
        self.save_left_out(left_out)?;
        Err(Stopped::Failed(OrchestratorError(format!(
            "worktree {tree} is not on {branch}, the run's branch; check {branch} out there{take_over} and resume the \
             run"
        ))))
    }

    /// Check that fix round k left no commit of its own off branch, the run's branch, which its worktree tree is on: a
    /// role may commit on another branch and switch back, and its report then says what branch does not hold. Not one
    /// WatchFix::known_off_branch names. Errors: git's; saving fails; there are such commits, which the error says how
    /// to take over, and which are saved as ones the human was told of (WatchFix::left_out).
    pub(super) fn check_left_off_branch(&mut self, k: usize, tree: &str, branch: &str) -> Outcome<()> {
        let known = self.state.watch_fixes[k - 1].known_off_branch.clone();
        let made = self.made_off_branch(tree, branch)?;
        let mut left_out: Vec<String> = vec![];
        for tip in made.tips.difference(&known) {
            // A branch that was only looked at has commits the run's lacks too, but none made here.
            if self.lacked(tree, branch, tip)?.iter().any(|commit| made.commits.contains(commit)) {
                left_out.push(tip.clone());
            }
        }
        if left_out.is_empty() {
            return Ok(());
        }
        let take_over = self.take_over(tree, branch, &left_out, "the fix round's")?;
        self.save_left_out(left_out)?;
        Err(Stopped::Failed(OrchestratorError(format!(
            "fix round {k} made commits in worktree {tree} off {branch}, the run's branch, so they were not pushed; \
             with {branch} checked out there{take_over} and resume the run"
        ))))
    }

    /// Go on with fix round k in its worktree tree, on branch, after an error told the human of commits that branch
    /// lacked (WatchFix::left_out): nothing more where it holds them by now. Where it still lacks one, the human left
    /// it out, so what the round reported does not hold: its reports are moved aside (left_out_path), for its turns to
    /// be taken again and judged as quality rounds of their own, and the commits stop the round no more
    /// (WatchFix::known_off_branch). Dying part way leaves it all to be done again. Errors: git's; a file cannot be
    /// moved; saving fails.
    pub(super) fn settle_left_out(&mut self, k: usize, tree: &str, branch: &str) -> Outcome<()> {
        let told = self.state.watch_fixes[k - 1].left_out.clone();
        if told.is_empty() {
            return Ok(());
        }
        let mut still = BTreeSet::new();
        for tip in told {
            if !self.lacked(tree, branch, &tip)?.is_empty() {
                still.insert(tip);
            }
        }
        if !still.is_empty() {
            self.set_reports_aside(k)?;
            self.human.log(&format!(
                "fix round {k} goes on without the commits left off {branch}, {}, and its turn is taken again",
                still.iter().cloned().collect::<Vec<_>>().join(", ")
            ));
        }
        let fix = &mut self.state.watch_fixes[k - 1];
        fix.left_out.clear();
        fix.known_off_branch.extend(still);
        self.save()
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
            let aside = left_out_path(path);
            self.host.rename(path, &aside)?;
            let file = file_name(path);
            self.state.turns.moved(file, file_name(&aside));
            self.state.retried.retain(|retried| retried != file);
        }
        (self.state.prompted, self.state.retrying) = (None, None);
        let (n, q) = (self.state.round, self.state.quality_round);
        // One not judged yet is judged after the turn, as the first of the new ones.
        let judged = self.host.read(&self.state.quality_path(n, q))?.is_some();
        let fix = &mut self.state.watch_fixes[k - 1];
        fix.quality_round_before = fix.quality_round_before.max(if judged { q } else { q.saturating_sub(1) });
        Ok(())
    }

    /// What the role of fix round k hears, at the end of its prompt, of commits off the run's branch that are not part
    /// of the round (WatchFix::known_off_branch): LEFT_OUT_NOTE after a blank line; "" when there are none. Errors: the
    /// note cannot be filled in.
    pub(super) fn left_out_note(&self, k: usize) -> Result<String, OrchestratorError> {
        let known = &self.state.watch_fixes[k - 1].known_off_branch;
        if known.is_empty() {
            return Ok(String::new());
        }
        let commits = known.iter().cloned().collect::<Vec<_>>().join(", ");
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

    /// Save commits, if any, as ones the human was told the fix round under way left off the run's branch.
    fn save_left_out(&mut self, commits: Vec<String>) -> Outcome<()> {
        match self.state.watch_fixes.last_mut() {
            Some(fix) if !commits.is_empty() => fix.left_out.extend(commits),
            _ => return Ok(()),
        }
        self.save()
    }

    /// HEAD's commit in tree, which is not on branch, where branch lacks a commit of it; else none, as where there is
    /// no such branch to compare with. Errors: git's.
    fn lacked_at_head(&self, tree: &str, branch: &str) -> Result<Vec<String>, OrchestratorError> {
        if self.host.branch_commit(tree, branch)?.is_none() {
            return Ok(vec![]);
        }
        let at = self.head_commit(tree)?;
        Ok(if self.lacked(tree, branch, &at)?.is_empty() { vec![] } else { vec![at] })
    }

    /// The commits that tip, a commit, has and the local branch lacks, by full id, newest first. None where branch has
    /// what they change by other commits, as after a cherry-pick or a squash. tree is a worktree of the repository.
    /// Errors: git's.
    fn lacked(&self, tree: &str, branch: &str, tip: &str) -> Result<Vec<String>, OrchestratorError> {
        let ours = format!("refs/heads/{branch}");
        if self.host.is_ancestor(tree, tip, &ours)? {
            return Ok(vec![]);
        }
        let range = format!("{ours}...{tip}");
        let listed = self.host.git(tree, &["rev-list", "--cherry-pick", "--right-only", &range])?;
        // Squashed ones have no commit of the same change; merging them then changes nothing. A git too old to tell
        // (before 2.38), or a merge that conflicts, leaves them lacked.
        let args = ["merge-tree", "--write-tree", "--no-messages", &ours, tip];
        let merged = self.host.git_run(tree, &args, DEFAULT_TIMEOUT)?;
        if merged.status == 0 {
            let held = self.host.git(tree, &["rev-parse", "--verify", &format!("{ours}^{{tree}}")])?;
            if merged.stdout.trim() == held.trim() {
                return Ok(vec![]);
            }
        }
        Ok(listed.lines().map(str::to_string).collect())
    }

    /// What tree's own HEAD log says was committed there off branch. Errors: git's.
    fn made_off_branch(&self, tree: &str, branch: &str) -> Result<MadeOffBranch, OrchestratorError> {
        // Under the user's log.showSignature, git log would print lines of gpg's among them.
        let args =
            ["-c", "log.showSignature=false", "log", "--walk-reflogs", "--no-decorate", "--format=%H %gs", "HEAD"];
        Ok(MadeOffBranch::of(&self.host.git(tree, &args)?, branch))
    }

    /// What an error that asks the human to check branch out in tree says of commits, those there that branch lacks:
    /// how to take them over if they are whose, between commas; "" for none. Errors: git's.
    fn take_over(
        &self,
        tree: &str,
        branch: &str,
        commits: &[String],
        whose: &str,
    ) -> Result<String, OrchestratorError> {
        let how = match commits {
            [] => return Ok(String::new()),
            [at] if self.host.is_ancestor(tree, &format!("refs/heads/{branch}"), at)? => {
                format!("`git merge --ff-only {at}`")
            }
            _ => "`git cherry-pick` of each".to_string(),
        };
        let listed = commits.join(" ");
        Ok(format!(
            ", take over the commits there that {branch} lacks (`git log {branch}..{listed}`) if they are {whose}, by \
             {how},"
        ))
    }
}

/// What a worktree's HEAD log says was done off the run's branch.
#[derive(Debug, Default, PartialEq, Eq)]
struct MadeOffBranch {
    /// The commit each other branch, or a detached HEAD, was last left at.
    tips: BTreeSet<String>,
    /// Every commit made there, on whichever branch: not one that HEAD only moved to.
    commits: BTreeSet<String>,
}

impl MadeOffBranch {
    /// log, one entry a line, the newest first, each the commit HEAD was then at and what moved it there, read for
    /// branch, the run's.
    fn of(log: &str, branch: &str) -> MadeOffBranch {
        // By where HEAD was: a branch's name, or a commit id while detached.
        let mut left: BTreeMap<&str, &str> = BTreeMap::new();
        let mut commits = BTreeSet::new();
        let mut before = None;
        for line in log.lines().rev() {
            let (commit, what) = line.split_once(' ').unwrap_or((line, ""));
            if let Some((from, _)) = what.strip_prefix("checkout: moving from ").and_then(|w| w.split_once(" to ")) {
                if let Some(at) = before.filter(|_| from != branch) {
                    left.insert(from, at);
                }
            } else if !only_moves(what) {
                commits.insert(commit.to_string());
            }
            before = Some(commit);
        }
        MadeOffBranch { tips: left.into_values().map(str::to_string).collect(), commits }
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
