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

/// What an entry of HEAD's log that the run writes itself says before the full ref of the branch HEAD is on. Not as git
/// words a checkout, which `git switch -` goes by.
const STILL_ON: &str = "checkout: still on ";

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
        let error = self.left_off_error(k, tree, branch, &holds, &left.commits)?;
        self.save_left_out(left)?;
        Err(Stopped::Failed(error))
    }

    /// The error that tells the human how to take over commits, which fix round k left in tree off branch, the run's,
    /// at the commit holds. Errors: git's.
    fn left_off_error(
        &self,
        k: usize,
        tree: &str,
        branch: &str,
        holds: &str,
        commits: &BTreeSet<String>,
    ) -> Result<OrchestratorError, OrchestratorError> {
        let take_over = self.take_over(tree, branch, holds, commits, "the fix round's")?;
        Ok(OrchestratorError(format!(
            "fix round {k} made commits in worktree {tree} off {branch}, the run's branch, so they were not pushed; \
             with {branch} checked out there{take_over} and resume the run"
        )))
    }

    /// Go on with the fix round under way in its worktree tree, on branch, made anew or not, after an error told the
    /// human of commits left off branch (WatchFix::left_out); nothing where none did. Where branch holds all that the
    /// error named by now (not_taken_over), and what it left unnamed too (check_unnamed), the round's report stands,
    /// and with the gate the change is judged with them: again, where the last quality round has no answer yet, or else
    /// by the next one. Where it lacks some that the error named, the human left those out, so what the round reported
    /// does not hold: its reports are moved aside (left_out_path), for its turns to be taken again and judged as
    /// quality rounds of their own. Either way the commits by themselves stop the round no more
    /// (WatchFix::known_off_branch, WatchFix::went_without), unless a checkout or a rebase left the run's branch with
    /// them and it is gone (left_off). Dying part way leaves it all to be done again. Errors: git's; a file cannot be
    /// moved; saving fails; check_unnamed's.
    pub(super) fn settle_left_out(&mut self, tree: &str, branch: &str) -> Outcome<()> {
        let Some(told) = self.state.watch_fixes.last().and_then(|fix| fix.left_out.clone()) else { return Ok(()) };
        let k = self.state.watch_fixes.len();
        let still = self.not_taken_over(tree, branch, &told, &told.commits)?;
        if still.is_empty() {
            self.check_unnamed(k, tree, branch, &told)?;
            let (n, q) = (self.state.round, self.last_judged(k)?);
            let a = q - self.state.watch_fixes[k - 1].quality_round_before;
            // One answered already would get no second turn if it failed again. So also when this is done again after
            // the file was moved, which leaves the round before it, answered, as the last.
            if a > 0 && self.host.read(&format!("{}/watch-fix-{k}-{a}.md", self.state.dir()))?.is_none() {
                self.move_aside(&self.state.quality_path(n, q), left_out_path)?;
            }
        } else {
            self.set_reports_aside(k, left_out_path)?;
            // The turn taken again has a retry of its own.
            self.state.retried.retain(|retried| *retried != format!("watch-fix-{k}.md"));
            self.human.log(&format!(
                "fix round {k} goes on without the commits left off {branch}, {}, and its turn is taken again",
                still.join(", ")
            ));
        }
        // One taken over earlier may be left out now too, where it went with the run's branch.
        let taken_before = self.covered(tree, branch, &self.state.watch_fixes[k - 1].known_off_branch, &told)?;
        let fix = &mut self.state.watch_fixes[k - 1];
        fix.left_out = None;
        if !still.is_empty() {
            fix.known_off_branch.clear();
            fix.went_without.extend(taken_before);
            fix.went_without.extend(told.made);
        } else {
            fix.known_off_branch.extend(told.unnamed.into_keys());
        }
        fix.known_off_branch.extend(told.commits.into_iter().filter(|tip| !still.contains(tip)));
        self.save()
    }

    /// Check that branch, the run's, has what told's error left unnamed (LeftOut::unnamed), where it has all that the
    /// error named: the works saved for each place (has_work), of which the human may have passed some over as none of
    /// the round's. Where git cannot tell, as where they resolved a conflict, the place's commits count
    /// (not_taken_over). Errors: git's; saving fails; a place whose works branch lacks, which the error says how to
    /// take over as check_left_off_branch does, and which is then what the human was told of.
    fn check_unnamed(&mut self, k: usize, tree: &str, branch: &str, told: &LeftOut) -> Outcome<()> {
        let places = told.unnamed.keys().cloned().collect();
        let still = self.not_taken_over(tree, branch, told, &places)?;
        let mut missed = BTreeSet::new();
        for (at, works) in &told.unnamed {
            for work in works {
                let there = self.has_work(tree, &format!("refs/heads/{branch}"), work)?;
                if !there.unwrap_or(!still.contains(at)) {
                    missed.insert(at.clone());
                }
            }
        }
        if missed.is_empty() {
            return Ok(());
        }
        let holds = self.head_commit(tree)?;
        let made = &told.made - &self.held_by_none(tree, &told.made, &missed)?;
        let alike = self.alike(tree, branch, &made)?;
        let (unnamed, branch_at) = (BTreeMap::new(), holds.clone());
        let left = LeftOut { commits: missed.clone(), made, unnamed, alike, branch_at };
        if let Some(fix) = self.state.watch_fixes.last_mut() {
            fix.known_off_branch.extend(told.commits.iter().cloned());
            fix.known_off_branch.extend(&places - &missed);
            fix.left_out = Some(left);
        }
        // Before what may fail for a commit this clone has no more, which the next resume then counts as left out.
        self.save()?;
        Err(Stopped::Failed(self.left_off_error(k, tree, branch, &holds, &missed)?))
    }

    /// known, last commits that the human took over before told, with each commit made in tree that they hold and that
    /// branch, the run's, did not have when told was. Errors: git's.
    fn covered(
        &self,
        tree: &str,
        branch: &str,
        known: &BTreeSet<String>,
        told: &LeftOut,
    ) -> Result<BTreeSet<String>, OrchestratorError> {
        if known.is_empty() {
            return Ok(BTreeSet::new());
        }
        let made = self.made_off_branch(tree, branch)?.commits;
        let lacked = self.held_by_none(tree, &made, &[told.branch_at.clone()].into())?;
        let beyond = self.held_by_none(tree, &lacked, known)?;
        Ok(known | &(&lacked - &beyond))
    }

    /// Those of tips, last commits told's error was about, with a commit of told.made that branch still lacks
    /// (has_all). It has them also where it has what the tip was amended to in tree, if that stands for it
    /// (stands_for): the commits beneath that one too (lacked), and its change in the files (has_work), as the history
    /// may have it taken back or changed again, where the human made branch again with what it had before it was gone.
    /// Where git cannot tell, the tip is lacked: that costs a turn, and the other way a report would stand without its
    /// work. Errors: git's.
    fn not_taken_over(
        &self,
        tree: &str,
        branch: &str,
        told: &LeftOut,
        tips: &BTreeSet<String>,
    ) -> Result<Vec<String>, OrchestratorError> {
        let ours = format!("refs/heads/{branch}");
        let log = self.made_off_branch(tree, branch)?;
        let mut still = vec![];
        for tip in tips {
            if self.has_all(tree, &ours, told, tip)? {
                continue;
            }
            let amended = log.amended_to(tip);
            if amended == tip
                || !self.stands_for(tree, &told.branch_at, amended, tip)?
                || !self.lacked(tree, &ours, amended)?.is_empty()
                || self.has_work(tree, &ours, amended)? != Some(true)
            {
                still.push(tip.clone());
            }
        }
        Ok(still)
    }

    /// Whether ours, the full ref of the run's branch, lacks none of told.made that tip has. It has one also where a
    /// commit made on it since told's error has the same author, date and subject, as `git cherry-pick` keeps them: a
    /// conflict resolved makes it another change. Not one of told.alike, of which these say nothing. A tip this clone
    /// no longer has counts as lacked. Errors: git's.
    fn has_all(&self, tree: &str, ours: &str, told: &LeftOut, tip: &str) -> Result<bool, OrchestratorError> {
        if !self.host.has_commit(tree, tip)? {
            return Ok(false);
        }
        let lacked = self.lacked_of(&told.made, tree, ours, tip)?;
        // Without a commit named, git log would list HEAD's.
        if lacked.is_empty() {
            return Ok(true);
        }
        let ids: Vec<&str> = lacked.iter().map(String::as_str).collect();
        let since = self.authored(tree, &[&format!("{}..{ours}", told.branch_at)])?;
        let lacked = self.authored(tree, &[&["--no-walk"], &ids[..]].concat())?;
        Ok(lacked.iter().all(|(commit, by)| !told.alike.contains(commit) && since.values().any(|its| its == by)))
    }

    /// What LeftOut::alike is to hold as the human is told, or told again, of what the fix round under way left off
    /// branch, the run's: what it held, and those of commits, one at least, and of what they were told of before, that
    /// share their author, date and subject with a commit of another change (same_change): another of them, or any that
    /// git still has by a ref or a log of any worktree. Once they were told, what branch has or had is no such other
    /// one, as their own picks are there, tried or kept. One that this clone no longer has is passed over. All of them
    /// where git cannot list what it has, as with an object missing beneath a branch: the human is to be told of the
    /// commits all the same, and a doubt costs a turn. Errors: git's, but for that listing.
    fn alike(
        &self,
        tree: &str,
        branch: &str,
        commits: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, OrchestratorError> {
        let told = self.state.watch_fixes.last().and_then(|fix| fix.left_out.as_ref());
        let commits = told.map_or_else(|| commits.clone(), |told| commits | &told.made);
        let ids: Vec<&str> = commits.iter().map(String::as_str).collect();
        let Ok(listed) = self.authored(tree, &[&["--ignore-missing", "--all", "--reflog"], &ids[..]].concat()) else {
            return Ok(told.map_or_else(|| commits.clone(), |told| &commits | &told.alike));
        };
        let mut by_author = BTreeMap::<&[u8], BTreeSet<String>>::new();
        for (commit, by) in &listed {
            by_author.entry(by).or_default().insert(commit.clone());
        }
        let (mut alike, run_branch_had) = match told {
            Some(told) => (told.alike.clone(), self.run_branch_was_at(tree, branch)?),
            None => (BTreeSet::new(), BTreeSet::new()),
        };
        for same in by_author.values().filter(|same| same.len() > 1 && !same.is_disjoint(&commits)) {
            let known = self.held_by_none(tree, same, &run_branch_had)?;
            for commit in same & &commits {
                let others = known.iter().filter(|other| **other != commit);
                let compared = others.map(|other| self.same_change(tree, &commit, other));
                if compared.collect::<Result<Vec<bool>, _>>()?.contains(&false) {
                    alike.insert(commit);
                }
            }
        }
        Ok(alike)
    }

    /// Each commit that branch, the run's, is at or was at, by its own log; none where it is gone, and its log with it.
    /// Not by tree's HEAD log, where a checkout of its name may have detached HEAD: what was committed then never was
    /// on it. Errors: git's.
    fn run_branch_was_at(&self, tree: &str, branch: &str) -> Result<BTreeSet<String>, OrchestratorError> {
        let Some(now) = self.host.branch_commit(tree, branch)? else { return Ok(BTreeSet::new()) };
        let ours = format!("refs/heads/{branch}");
        let args = [&LOG[..], &["--walk-reflogs", "--format=%H", &ours, "--"]].concat();
        // Git may be set to keep no log.
        Ok(self.host.git(tree, &args)?.lines().map(str::to_string).chain([now]).collect())
    }

    /// Whether the commits one and other make the same change, as after a cherry-pick without a conflict. Not where git
    /// does not compare them: a merge, or one beneath the other. Errors: git's.
    fn same_change(&self, tree: &str, one: &str, other: &str) -> Result<bool, OrchestratorError> {
        let range = format!("{one}...{other}");
        // Of the range, these two alone.
        let parents = [format!("{one}^@"), format!("{other}^@")];
        let args = ["rev-list", "--cherry-mark", &range, "--not", &parents[0], &parents[1]];
        Ok(self.host.git(tree, &args)?.lines().any(|line| line.strip_prefix('=') == Some(one)))
    }

    /// Each commit that `git log` lists in tree for commits, its arguments, by full id -> its author, author's date and
    /// subject, as one line: in UTF-8, or as the commit has them where they are no text of the encoding it names.
    /// Errors: git's.
    fn authored(&self, tree: &str, commits: &[&str]) -> Result<BTreeMap<String, Vec<u8>>, OrchestratorError> {
        let args = [&LOG[..], &["--format=%H %an%x09%ae%x09%at%x09%s"], commits, &["--"]].concat();
        let listed = self.host.git_verbatim(tree, &args)?;
        let lines = listed.split(|&byte| byte == b'\n').filter_map(|line| {
            let end = line.iter().position(|&byte| byte == b' ')?;
            Some((String::from_utf8_lossy(&line[..end]).into_owned(), line[end + 1..].to_vec()))
        });
        Ok(lines.collect())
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

    /// Move the run's file at path to where aside puts it, with its record among the turns, unsaved. Errors: it cannot
    /// be moved.
    fn move_aside(&mut self, path: &str, aside: fn(&str) -> String) -> Result<(), OrchestratorError> {
        let aside = aside(path);
        self.host.rename(path, &aside)?;
        self.state.turns.moved(file_name(path), file_name(&aside));
        Ok(())
    }

    /// Move each report the turns of fix round k wrote to where aside puts it, so that the turns are owed again, and
    /// have the next be judged as new quality rounds. The round's own report, watch-fix-<k>.md, goes last, once the
    /// rest is saved: wherever this dies, it is still there or the round is ready for the turn. Errors: a file cannot
    /// be read or moved; saving fails.
    pub(super) fn set_reports_aside(&mut self, k: usize, aside: fn(&str) -> String) -> Outcome<()> {
        let dir = self.state.dir();
        let mut written = vec![];
        let mut path = format!("{dir}/watch-fix-{k}.md");
        while self.host.read(&path)?.is_some() {
            written.push(path);
            path = format!("{dir}/watch-fix-{k}-{}.md", written.len());
        }
        // The last first, so that dying in between leaves the others to be found by the same count.
        for path in written.iter().skip(1).rev() {
            self.move_aside(path, aside)?;
        }
        (self.state.prompted, self.state.retrying) = (None, None);
        self.state.watch_fixes[k - 1].quality_round_before = self.last_judged(k)?;
        self.save()?;
        if let Some(report) = written.first() {
            self.move_aside(report, aside)?;
        }
        self.save()
    }

    /// What the role of fix round k hears, at the end of its prompt, of commits off the run's branch that do not stop
    /// the round (WatchFix::made_before, WatchFix::known_off_branch, WatchFix::went_without): LEFT_OUT_NOTE after a
    /// blank line; "" when there are none. Errors: the note cannot be filled in.
    pub(super) fn left_out_note(&self, k: usize) -> Result<String, OrchestratorError> {
        let fix = &self.state.watch_fixes[k - 1];
        let mut commits = &fix.known_off_branch | &fix.went_without;
        commits.extend(fix.made_before.iter().flatten().cloned());
        if commits.is_empty() {
            return Ok(String::new());
        }
        let commits = commits.into_iter().collect::<Vec<String>>().join(", ");
        Ok(format!("\n\n{}", self.prompts.fill(Prompt::LeftOutNote, &[("commits", &commits)])?))
    }

    /// Have the fix round under way begin in tree, its worktree, on branch, the run's, at the commit its first turn is
    /// to work on: save which commits were made there before it (WatchFix::made_before), and have HEAD's log say that
    /// HEAD is on branch now. Nothing where it began already. Errors: git's; saving fails.
    pub(super) fn begin_fix_round(&mut self, tree: &str, branch: &str) -> Outcome<()> {
        if self.state.watch_fixes.last().is_none_or(|fix| fix.made_before.is_some()) {
            return Ok(());
        }
        let made = self.made_off_branch(tree, branch)?.commits;
        let before = self.held_by_none(tree, &made, &[self.head_commit(tree)?].into())?;
        self.log_still_on(tree, branch)?;
        if let Some(fix) = self.state.watch_fixes.last_mut() {
            fix.made_before = Some(before);
        }
        self.save()
    }

    /// Save left as what the human was told the fix round under way left off the run's branch, with what they were told
    /// before and the round has not settled. Errors: saving fails.
    fn save_left_out(&mut self, left: LeftOut) -> Outcome<()> {
        let Some(fix) = self.state.watch_fixes.last_mut() else { return Ok(()) };
        match &mut fix.left_out {
            Some(told) => {
                told.commits.extend(left.commits);
                told.made.extend(left.made);
                told.unnamed.extend(left.unnamed);
                told.alike.extend(left.alike);
            }
            None => fix.left_out = Some(left),
        }
        self.save()
    }

    /// What the fix round under way left off branch, the run's, which is at the commit holds, or is to be made there
    /// where it is gone: each other branch, or a detached HEAD, that has a commit made in tree, the round's worktree,
    /// which branch lacks, but those whose work another one named has (drop_held). A branch that was only looked at has
    /// commits branch lacks too, but none made there. Not what WatchFix::known_off_branch names or holds, and what
    /// WatchFix::went_without names only with a commit that is new since, whose work may rest on it. Every commit made
    /// in tree counts but those of WatchFix::made_before: one too many costs the round a turn, one too few leaves its
    /// report speaking of work that is nowhere.
    ///
    /// Where branch is gone, also where a checkout or a rebase left it, for the commits made in tree that it had there,
    /// whatever those three fields name: branch had none of made_before as the round began, so what it had of those
    /// was put there by the round. Not where branch was renamed while on it, which goes on under its new name, nor for
    /// commits made in another worktree, which this one's log does not have.
    ///
    /// None where nothing is left, and before the round began (begin_fix_round). Errors: git's.
    fn left_off(&self, tree: &str, branch: &str, holds: &str) -> Result<Option<LeftOut>, OrchestratorError> {
        let Some(fix) = self.state.watch_fixes.last() else { return Ok(None) };
        let Some(made_before) = &fix.made_before else { return Ok(None) };
        let (known, without) = (&fix.known_off_branch, &fix.went_without);
        let log = self.made_off_branch(tree, branch)?;
        // The log of a worktree made anew does not have those the round went without.
        let made_there = &log.commits | without;
        let by_the_round = &(&log.commits - made_before) | without;
        let mut left = LeftOut {
            commits: BTreeSet::new(),
            made: BTreeSet::new(),
            unnamed: BTreeMap::new(),
            alike: BTreeSet::new(),
            branch_at: holds.to_string(),
        };
        for tip in self.tips(tree, &log)?.difference(known) {
            let lacked = self.lacked_of(&by_the_round, tree, holds, tip)?.into_iter().collect();
            let made = self.held_by_none(tree, &lacked, known)?;
            if !made.is_subset(without) {
                left.commits.insert(tip.clone());
                left.made.extend(made);
            }
        }
        if self.host.branch_commit(tree, branch)?.is_none() {
            for at in &log.run_branch_left_at {
                let made = self.lacked_of(&made_there, tree, holds, at)?;
                if !made.is_empty() {
                    left.commits.insert(at.clone());
                    left.made.extend(made);
                }
            }
        }
        if left.commits.is_empty() {
            return Ok(None);
        }
        self.drop_held(tree, &log, &made_there, &mut left)?;
        // Of all that was made there: what the run's branch has now may go with it before the human is told again.
        left.alike = self.alike(tree, branch, &made_there)?;
        Ok(Some(left))
    }

    /// Where a branch other than the run's, or a detached HEAD, was left in tree by log, its HEAD log, with where HEAD
    /// is now, which it has not left yet; and each place of MadeOffBranch::replayed that the rebase did not replay, or
    /// that has an amended commit whose replay may be of the one it replaced, as the two are alike. Errors: git's.
    fn tips(&self, tree: &str, log: &MadeOffBranch) -> Result<BTreeSet<String>, OrchestratorError> {
        let mut tips = &log.tips | &[self.head_commit(tree)?].into();
        for (at, onto) in &log.replayed {
            let ids = self.lacked_of(&log.commits, tree, onto, at)?;
            // Without a commit named, git log would list HEAD's.
            if ids.is_empty() {
                continue;
            }
            // Where an amend kept the author, date and subject, a replay may be of the commit that was replaced.
            let replaced: Vec<&String> =
                log.amended.iter().filter(|(_, by)| ids.contains(*by)).map(|(at, _)| at).collect();
            let named: Vec<&str> = ids.iter().chain(replaced.iter().copied()).map(String::as_str).collect();
            let authored = self.authored(tree, &[&["--no-walk"], &named[..]].concat())?;
            let replays: BTreeSet<Vec<u8>> = self.authored(tree, &[&format!("{at}..{onto}")])?.into_values().collect();
            let replayed = |commit: &String| {
                let by = authored.get(commit);
                by.is_some_and(|by| replays.contains(by)) && !replaced.iter().any(|at| authored.get(*at) == by)
            };
            if !ids.iter().all(replayed) {
                tips.insert(at.clone());
            }
        }
        Ok(tips)
    }

    /// Take from left.commits each whose work another of them has (works_in), so that taking over the others is enough.
    /// Of two that have each other's, the one the run's branch was left at goes, as another branch may still be there.
    /// left.unnamed gets them with those works, and left.made keeps their commits. Errors: git's.
    fn drop_held(
        &self,
        tree: &str,
        log: &MadeOffBranch,
        made_there: &BTreeSet<String>,
        left: &mut LeftOut,
    ) -> Result<(), OrchestratorError> {
        let mut places: Vec<String> = left.commits.iter().cloned().collect();
        places.sort_by_key(|at| !log.run_branch_left_at.contains(at));
        for at in places {
            let others: Vec<String> = left.commits.iter().filter(|other| **other != at).cloned().collect();
            for other in others {
                if let Some(by) = self.works_in(tree, log, made_there, &left.branch_at, &other, &at)? {
                    left.commits.remove(&at);
                    left.unnamed.insert(at, by);
                    break;
                }
            }
        }
        Ok(())
    }

    /// The works for whose sake at, a commit, need not be named beside other, another: each commit of made_there that
    /// at has and other lacks, or, where other has not its work (has_work), what it was amended to, if that stands for
    /// it (stands_for, with the commit the run's branch is at, holds). None where other has neither. Errors:
    /// git's.
    fn works_in(
        &self,
        tree: &str,
        log: &MadeOffBranch,
        made_there: &BTreeSet<String>,
        holds: &str,
        other: &str,
        at: &str,
    ) -> Result<Option<BTreeSet<String>>, OrchestratorError> {
        let own = self.host.git(tree, &["rev-list", &format!("{other}..{at}")])?;
        let mut works = BTreeSet::new();
        for commit in own.lines().filter(|commit| made_there.contains(*commit)) {
            let amended = log.amended_to(commit);
            let work = if self.has_work(tree, other, commit)? == Some(true) {
                commit
            } else if self.stands_for(tree, holds, amended, commit)?
                && self.has_work(tree, other, amended)? == Some(true)
            {
                amended
            } else {
                return Ok(None);
            };
            works.insert(work.to_string());
        }
        Ok(Some(works))
    }

    /// Whether amended, a commit that commit was amended to, stands for commit's work: whether each file that commit
    /// changed is in amended as commit left it, or in a state that it was in at no commit beneath amended, back to the
    /// pull request's head, that included. It then has the role's last version of each, whatever that left out. One
    /// dropped, renamed, or set back to what it was earlier on that line is work of commit's that amended does not
    /// have. The files tell this where the changes would not: other work of amended's, or of a commit beneath it, says
    /// nothing of commit's.
    ///
    /// Nor does it stand where the run's branch, at the commit holds as the human is told, had amended already: its
    /// change in the files, by whichever commit (has_work; a conflict there says that it had not), or the commit or a
    /// pick of it in the history, also where taken back since (lacked), and whatever that branch lacks beneath it. They
    /// then have nothing to take over by it, so the branch having it does not say that they did (TODO.md, "A commit
    /// that the run's branch has as amended is asked for as it was"). Errors: git's.
    fn stands_for(&self, tree: &str, holds: &str, amended: &str, commit: &str) -> Result<bool, OrchestratorError> {
        let had = self.has_work(tree, holds, amended)? == Some(true)
            || !self.lacked(tree, holds, amended)?.iter().any(|at| at == amended);
        if had {
            return Ok(false);
        }
        let Some(fix) = self.state.watch_fixes.last() else { return Ok(false) };
        let changed = self.changed_files(tree, &["--root", "--diff-merges=first-parent", commit])?;
        let gone = self.changed_files(tree, &["--diff-filter=D", commit, amended])?;
        if !changed.is_disjoint(&gone) {
            return Ok(false);
        }
        let changed_again = &changed & &self.changed_files(tree, &[commit, amended])?;
        // With what the line began from, which is not the pull request's head where the role started from another one.
        let line = self.host.git(tree, &["rev-list", "--boundary", amended, &format!("^{}", fix.head)])?;
        let beneath = line.lines().map(|at| at.trim_start_matches('-')).filter(|at| *at != amended);
        for at in beneath.chain([fix.head.as_str()]) {
            if !changed_again.is_subset(&self.changed_files(tree, &[at, amended])?) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The paths of the files that `git diff-tree` tells of in tree for args, its options and commits: one commit, for
    /// what it changed, or two, for what they have differently. A renamed file is there by both its names, and a
    /// submodule whatever `.gitmodules`, which the role may have written, says to ignore. Errors: git's.
    pub(super) fn changed_files(&self, tree: &str, args: &[&str]) -> Result<BTreeSet<Vec<u8>>, OrchestratorError> {
        let options = ["--no-commit-id", "-r", "-z", "--name-only", "--no-renames", "--ignore-submodules=none"];
        let listed = self.host.git_verbatim(tree, &[&["diff-tree"], &options[..], args].concat())?;
        Ok(listed.split(|&byte| byte == 0).filter(|path| !path.is_empty()).map(<[u8]>::to_vec).collect())
    }

    /// Whether the files of at, a commit or a full ref, have the change of work, a commit, as at was left and by
    /// whichever commits: made on top of at, it changes nothing. None where git cannot tell: at a conflict, as where at
    /// has the same lines changed again; where this clone has work no more; or before git 2.40. Errors: git's.
    fn has_work(&self, tree: &str, at: &str, work: &str) -> Result<Option<bool>, OrchestratorError> {
        let files = self.host.git(tree, &["rev-parse", "--verify", &format!("{at}^{{tree}}")])?;
        let args = ["merge-tree", "--write-tree", "--no-messages", &format!("--merge-base={work}^"), at, work];
        let merged = self.host.git_run(tree, &args, DEFAULT_TIMEOUT)?;
        Ok((merged.status == 0).then(|| merged.stdout.trim() == files.trim()))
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

    /// Those of commits that none of tips, as far as this clone still has them, is or has as an ancestor. Errors:
    /// git's.
    fn held_by_none(
        &self,
        tree: &str,
        commits: &BTreeSet<String>,
        tips: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, OrchestratorError> {
        let mut unheld = commits.clone();
        for tip in tips {
            if !self.host.has_commit(tree, tip)? {
                continue;
            }
            for commit in unheld.clone() {
                if self.host.is_ancestor(tree, &commit, tip)? {
                    unheld.remove(&commit);
                }
            }
        }
        Ok(unheld)
    }

    /// Have git log what HEAD does in tree, a worktree on branch, from now on, where it does not: under
    /// core.logAllRefUpdates=false it writes no log of its own accord, but goes on with one there is. made_off_branch
    /// tells nothing without it. Errors: git's.
    pub(super) fn log_head(&self, tree: &str, branch: &str) -> Result<(), OrchestratorError> {
        if self.host.git_run(tree, &["reflog", "exists", "HEAD"], DEFAULT_TIMEOUT)?.status == 0 {
            return Ok(());
        }
        self.log_still_on(tree, branch)
    }

    /// Have HEAD's log say that HEAD is on branch in tree, where it is (Move::StillOn), also where git is set to keep
    /// no log. Errors: git's.
    fn log_still_on(&self, tree: &str, branch: &str) -> Result<(), OrchestratorError> {
        // Points HEAD where it points already, which logs an entry and moves nothing, also while a merge is in progress.
        let at = format!("refs/heads/{branch}");
        let said = format!("{STILL_ON}{at}");
        let args = ["-c", "core.logAllRefUpdates=true", "symbolic-ref", "-m", &said, "HEAD", &at];
        self.host.git(tree, &args).map(drop)
    }

    /// The commits that tip, a commit, has and ours, a commit or a full ref, lacks, by full id, newest first. None
    /// where ours has what they change by other commits, as after a cherry-pick or a squash. tree is a worktree of the
    /// repository. Errors: git's.
    fn lacked(&self, tree: &str, ours: &str, tip: &str) -> Result<Vec<String>, OrchestratorError> {
        if self.host.is_ancestor(tree, tip, ours)? {
            return Ok(vec![]);
        }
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
        let range = format!("{ours}...{tip}");
        let listed = self.host.git(tree, &["rev-list", "--cherry-pick", "--right-only", &range])?;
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
    /// Each commit that a branch other than the run's, or a detached HEAD, was or may have been left at.
    tips: BTreeSet<String>,
    /// Every commit made there, on whichever branch: not one that HEAD only moved to.
    commits: BTreeSet<String>,
    /// Each commit the run's branch was or may have been left at since the log last told where it is: none where it was
    /// not left, or was renamed while on it; else one, unless a rebase left HEAD at another after a checkout of the
    /// branch's name, which may have detached HEAD.
    run_branch_left_at: Vec<String>,
    /// Each commit that a rebase left HEAD at after a checkout of a branch's name, and the one that a rebase returned
    /// to that branch with: the first is the branch's from before, replayed, or one of a HEAD detached by the branch's
    /// name.
    replayed: BTreeSet<(String, String)>,
    /// Each commit amended there -> the one that replaced it.
    amended: BTreeMap<String, String>,
}

impl MadeOffBranch {
    /// log, one entry a line, the newest first, each the commit HEAD was then at and what moved it there, read for
    /// branch, the run's.
    fn of(log: &str, branch: &str) -> MadeOffBranch {
        let (mut commits, mut amended) = (BTreeSet::new(), BTreeMap::new());
        let mut head = Whereabouts::on(branch);
        let mut before = None;
        for line in log.lines().rev() {
            let (commit, what) = line.split_once(' ').unwrap_or((line, ""));
            if let Some(moved) = Move::of(what) {
                head.go(&moved, before, commit);
            } else if !only_moves(what) {
                commits.insert(commit.to_string());
                if let Some(at) = before.filter(|at| what.starts_with("commit (amend): ") && *at != commit) {
                    amended.insert(at.to_string(), commit.to_string());
                }
            }
            before = Some(commit);
        }
        let run = head.places.remove(branch).unwrap_or_default();
        // Where it may have been a detached HEAD's place, it is one of those too.
        let tips = head.places.into_values().flat_map(|place| [place.told, place.maybe]).chain([run.maybe]).flatten();
        let tips = tips.chain(head.detached).map(str::to_string).collect();
        let run_branch_left_at = [run.told, run.maybe].into_iter().flatten().map(str::to_string).collect();
        let replayed = head.replayed.into_iter().map(|(at, onto)| (at.to_string(), onto.to_string())).collect();
        MadeOffBranch { tips, commits, run_branch_left_at, replayed, amended }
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

/// Where a branch was left, as far as HEAD's log tells.
#[derive(Default)]
struct Place<'a> {
    /// The commit it was at when the log last told.
    told: Option<&'a str>,
    /// The commit a rebase left HEAD at since, after a checkout of its name: the branch's, unless that detached HEAD.
    maybe: Option<&'a str>,
}

/// Where HEAD is, and where it left which branch, while its log is read from the oldest entry on.
struct Whereabouts<'a> {
    /// The branch HEAD is on, or what it was detached by: a checkout's entry names both alike.
    on: &'a str,
    /// Whether HEAD is on the branch on for sure.
    attached: bool,
    /// By a branch's name, or a commit id for a HEAD detached there.
    places: BTreeMap<&'a str, Place<'a>>,
    /// Each Place::maybe that turned out not to be its branch's.
    detached: BTreeSet<&'a str>,
    /// As MadeOffBranch::replayed.
    replayed: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> Whereabouts<'a> {
    /// HEAD on branch, with nothing left yet.
    fn on(branch: &'a str) -> Whereabouts<'a> {
        let (places, detached, replayed) = Default::default();
        Whereabouts { on: branch, attached: true, places, detached, replayed }
    }

    /// Take moved into account, which took HEAD from the commit before, None for the log's first entry, to commit.
    fn go(&mut self, moved: &Move<'a>, before: Option<&'a str>, commit: &'a str) {
        match *moved {
            Move::Checkout { from, to } => {
                self.leave(from, before);
                self.arrive(to, commit);
            }
            Move::RebaseStart { to } => {
                if self.attached {
                    self.leave(self.on, before);
                } else {
                    self.places.entry(self.on).or_default().maybe = before;
                }
                self.arrive(to.unwrap_or(commit), commit);
            }
            Move::RebaseEnd { to } => {
                let maybe = self.places.remove(to).and_then(|place| place.maybe);
                self.replayed.extend(maybe.map(|at| (at, commit)));
                (self.on, self.attached) = (to, true);
            }
            Move::StillOn { branch } => {
                self.places.remove(branch);
                (self.on, self.attached) = (branch, true);
            }
            Move::Rename { from, to } => {
                // It goes on under its new name, and is left by that.
                self.places.remove(from);
                (self.on, self.attached) = (to, true);
            }
        }
    }

    /// name, a branch or a detached HEAD, was left at the commit at; None where the log does not go back that far.
    fn leave(&mut self, name: &'a str, at: Option<&'a str>) {
        if let Some(at) = at {
            self.places.entry(name).or_default();
            self.tell(name, at);
        }
    }

    /// HEAD goes to name, at the commit at: onto that branch, or detached by its name. Either way the branch is there.
    fn arrive(&mut self, name: &'a str, at: &'a str) {
        self.tell(name, at);
        (self.on, self.attached) = (name, false);
    }

    /// The branch name, where a place of it is known, is at the commit at.
    fn tell(&mut self, name: &'a str, at: &'a str) {
        if let Some(place) = self.places.get_mut(name) {
            self.detached.extend(place.maybe.take().filter(|maybe| *maybe != at));
            place.told = Some(at);
        }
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
    /// HEAD is on branch, as the run itself had the log say (Workflow::log_still_on).
    StillOn { branch: &'a str },
    /// The branch checked out, from, was given the name to.
    Rename { from: &'a str, to: &'a str },
}

impl<'a> Move<'a> {
    /// what, an entry's text, read; None for one that leaves HEAD where it is, or detached as it was.
    fn of(what: &'a str) -> Option<Move<'a>> {
        if let Some(at) = what.strip_prefix(STILL_ON) {
            return Some(Move::StillOn { branch: at.strip_prefix("refs/heads/")? });
        }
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
