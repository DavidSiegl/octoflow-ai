//! Which worktree a fix round works in and what of its work it pushes, and which worktree and branch go when a run or a
//! fix round ends, on real git: the run's own, and any other one that the run's state names stays as it is.
//!
//! Not here: a run's steps (steps_worktree.rs); which worktree is the run's own (crate::run_worktree's tests); what a
//! run's end does besides (worktree.rs, watch.rs).

use super::proofs::{playing_on, proving, Unscanned};
use super::pull_request::BRANCH;
use super::tree_setup::give_origin;
use super::watch::{asked, round};
use super::*;
use crate::constants::{PROJECT_DIR, WORKTREES_DIR};
use crate::host::tests::{put, read, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::state::{FixCause, FixEnd, WatchFix};
use crate::workflow::Workflow;

/// A project with an origin, whose git ignores .env files.
pub(super) struct Project {
    interrupt: Interrupt,
    pub(super) repo: Repo,
}

impl Project {
    pub(super) fn new() -> Project {
        let interrupt = Interrupt::new();
        let repo = Repo::with_host(&[("a.txt", "a\n"), (".gitignore", ".env\n")], ProcessHost::local(&interrupt));
        give_origin(&repo);
        Project { interrupt, repo }
    }

    /// The path of a worktree made by hand outside the project, with BRANCH, made here, checked out in it.
    fn made_by_hand(&self) -> String {
        let tree = format!("{}/mine", self.repo.outside);
        self.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &tree]);
        tree
    }

    /// Where the worktree of the run goes in the project.
    pub(super) fn own(&self) -> String {
        format!("{}/{WORKTREES_DIR}/a1b2c3", self.repo.path)
    }

    /// The project's path through a symbolic link, made here.
    fn linked(&self) -> String {
        let link = format!("{}/link", self.repo.outside);
        std::os::unix::fs::symlink(&self.repo.path, &link).unwrap();
        link
    }

    /// Call body with the Workflow of an approved run on BRANCH, started in the project under the spelling cwd, that
    /// saved worktree, and with what it told the human.
    fn run(&self, cwd: &str, worktree: &str, body: impl FnOnce(&mut Workflow, &Told)) {
        self.play(cwd, worktree, vec![], body);
    }

    /// run, with the roles' turns played by script.
    pub(super) fn play(&self, cwd: &str, worktree: &str, script: Script, body: impl FnOnce(&mut Workflow, &Told)) {
        let mut state = RunState::new(RUN_ID, TASK, cwd);
        (state.pull_request, state.worktree) = (true, Some(worktree.to_string()));
        (state.verdict, state.branch) = (Some(APPROVE.into()), Some(BRANCH.into()));
        (state.base, state.base_branch) = (self.repo.base.clone(), Some("main".into()));
        state.origin_urls = self.repo.host.origin_urls(cwd).unwrap();
        playing_on(&Unscanned(&self.repo.host), &self.interrupt, &proving(), state, script, |wf, told| {
            wf.claim().unwrap();
            body(wf, told);
        });
    }

    /// Make dir, a path in the project, a symbolic link to a directory outside it, made here.
    fn link_out(&self, dir: &str) {
        let (link, target) = (format!("{}/{dir}", self.repo.path), format!("{}/linked", self.repo.outside));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(std::path::Path::new(&link).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
    }

    /// BRANCH's commit in the project and at origin.
    pub(super) fn branch_commits(&self) -> (Option<String>, Option<String>) {
        let host = &self.repo.host;
        let local = host.branch_commit(&self.repo.path, BRANCH).unwrap();
        (local, host.remote_branch_commit(&self.repo.path, BRANCH).unwrap())
    }

    /// What is checked out at tree: the branch's full ref, or HEAD when detached.
    fn checked_out(&self, tree: &str) -> String {
        self.repo.host.git(tree, &["rev-parse", "--symbolic-full-name", "HEAD"]).unwrap().trim().to_string()
    }

    fn has_branch(&self) -> bool {
        self.repo.host.branch_commit(&self.repo.path, BRANCH).unwrap().is_some()
    }
}

pub(super) const URL: &str = "https://github.com/o/r/pull/1";

/// The log's line for the worktree at tree, kept as not the run's own.
fn kept(tree: &str) -> String {
    format!("kept worktree {tree} (not the run's own, which goes at {WORKTREES_DIR}/a1b2c3)")
}

/// End a fix round of wf's run, in the worktree the run saved, as end says; before is called with that worktree's path
/// once the round has it.
fn fix_round(wf: &mut Workflow, end: FixEnd, before: impl FnOnce(&str)) {
    let head = wf.host.git_head(wf.state.worktree.as_deref().unwrap()).unwrap();
    let head = head.unwrap_or_else(|| wf.host.branch_commit(&wf.state.cwd, BRANCH).unwrap().unwrap());
    wf.state.watch_fixes = vec![round(&head, None)];
    wf.open_fix_tree(&head).unwrap();
    before(wf.state.work_dir());
    wf.end_fix_round(end, "the round ended").unwrap();
    assert!(wf.state.watch_fixes[0].ended.is_some());
}

#[test]
fn a_published_run_keeps_a_worktree_that_is_not_its_own_with_its_ignored_files() {
    let p = Project::new();
    let tree = p.made_by_hand();
    put(&format!("{tree}/.env"), "mine\n");
    put(&format!("{tree}/b.txt"), "b\n");
    p.run(&p.repo.path, &tree, |wf, told| {
        wf.state.pr_url = Some(URL.into());
        wf.publish().unwrap();

        assert_eq!(read(&format!("{tree}/b.txt")), "b\n");
        assert_eq!(read(&format!("{tree}/.env")), "mine\n");
        assert!(p.repo.host.is_worktree(&p.repo.path, &tree).unwrap());
        assert!(told.lines().contains(&kept(&tree)), "{:?}", told.lines());
    });
}

#[test]
fn a_fix_round_s_end_keeps_the_worktree_it_worked_in_behind_a_link_with_its_ignored_files() {
    for end in [FixEnd::ChangedNothing, FixEnd::Dropped] {
        let p = Project::new();
        p.link_out(PROJECT_DIR);
        p.repo.git(&["branch", BRANCH]);
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        p.run(&p.repo.path, &p.own(), |wf, told| {
            fix_round(wf, end.clone(), |tree| {
                put(&format!("{tree}/.env"), "mine\n");
                p.repo.host.git(tree, &["commit", "--quiet", "--allow-empty", "-m", "unpushed"]).unwrap();
            });

            assert_eq!(read(&format!("{}/.env", p.own())), "mine\n");
            assert_eq!(p.checked_out(&p.own()), format!("refs/heads/{BRANCH}"));
            let lines = told.lines();
            let said = "leads there through a symbolic link, so it may not be the run's own)";
            assert!(lines.iter().any(|l| l.starts_with("kept worktree ") && l.ends_with(said)), "{lines:?}");
            // A round given up says that its commit stays on the branch.
            let (at, head) = (p.branch_commits().0.unwrap(), p.repo.base());
            let said = format!("{BRANCH} stays at {at}, not moved back to {head}, as the worktree stays");
            assert_eq!(lines.contains(&said), end == FixEnd::Dropped, "{lines:?}");
        });
    }
}

#[test]
fn a_run_s_own_worktree_goes_once_published_unless_it_has_changes() {
    for (linked, changed) in [(false, false), (true, false), (false, true)] {
        let p = Project::new();
        let cwd = if linked { p.linked() } else { p.repo.path.clone() };
        p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
        put(&format!("{}/b.txt", p.own()), "b\n");
        p.run(&cwd, &format!("{cwd}/{WORKTREES_DIR}/a1b2c3"), |wf, told| {
            if changed {
                // As a resume after the pull request was opened finds it, changed by a human since.
                wf.state.pr_url = Some("https://github.com/o/r/pull/1".into());
            }
            wf.publish().unwrap();

            assert_eq!(std::path::Path::new(&p.own()).exists(), changed, "{linked}");
            let said = if changed { "could not remove worktree" } else { "removed worktree" };
            let said = format!("{said} {}", p.own());
            assert!(told.lines().iter().any(|line| line.starts_with(&said)), "{:?}", told.lines());
        });
    }
}

#[test]
fn a_fix_round_s_own_worktree_goes_at_its_end_unless_it_has_changes() {
    for (linked, changed) in [(false, false), (true, false), (false, true)] {
        let p = Project::new();
        let cwd = if linked { p.linked() } else { p.repo.path.clone() };
        p.repo.git(&["branch", BRANCH]);
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        p.run(&cwd, &format!("{cwd}/{WORKTREES_DIR}/a1b2c3"), |wf, told| {
            fix_round(wf, FixEnd::ChangedNothing, |tree| {
                if changed {
                    put(&format!("{tree}/b.txt"), "b\n");
                }
            });

            assert_eq!(std::path::Path::new(&p.own()).exists(), changed, "{linked}");
            let said = if changed { "could not remove worktree" } else { "removed worktree" };
            let said = format!("{said} {}", p.own());
            assert!(told.lines().iter().any(|line| line.starts_with(&said)), "{:?}", told.lines());
        });
    }
}

#[test]
fn a_run_with_nothing_to_publish_leaves_a_worktree_that_is_not_its_own_and_the_branch_it_has_as_they_are() {
    // As the run finds it has nothing to publish, and as a resume of one that saved so.
    for saved in [false, true] {
        let p = Project::new();
        let tree = p.made_by_hand();
        p.run(&p.repo.path, &tree, |wf, told| {
            wf.state.nothing_to_publish = saved;
            wf.publish().unwrap();

            assert!(wf.state().nothing_to_publish);
            assert_eq!(p.checked_out(&tree), format!("refs/heads/{BRANCH}"));
            assert_eq!(wf.state().branch.as_deref(), Some(BRANCH));
            let said = format!("branch {BRANCH} kept, checked out in {tree}; {}", kept(&tree));
            assert!(told.lines().iter().any(|line| line.ends_with(&said)), "{:?}", told.lines());
        });
    }
}

#[test]
fn a_run_with_nothing_to_publish_deletes_its_branch_when_the_worktree_that_is_not_its_own_has_another() {
    // On a branch of its own, and detached.
    for switch in [&["switch", "--quiet", "-c", "mine"][..], &["switch", "--quiet", "--detach"]] {
        let p = Project::new();
        let tree = p.made_by_hand();
        p.repo.host.git(&tree, switch).unwrap();
        let before = p.checked_out(&tree);
        p.run(&p.repo.path, &tree, |wf, told| {
            // As a resume finds it, the worktree moved on since the run stopped.
            wf.state.nothing_to_publish = true;
            wf.publish().unwrap();

            assert_eq!(p.checked_out(&tree), before);
            assert_eq!((wf.state().branch.as_deref(), p.has_branch()), (None, false));
            let said = format!("branch {BRANCH} deleted; {}", kept(&tree));
            assert!(told.lines().iter().any(|line| line.ends_with(&said)), "{:?}", told.lines());
        });
    }
}

#[test]
fn a_run_with_nothing_to_publish_removes_its_own_worktree_and_branch() {
    for linked in [false, true] {
        let p = Project::new();
        let cwd = if linked { p.linked() } else { p.repo.path.clone() };
        p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
        p.run(&cwd, &format!("{cwd}/{WORKTREES_DIR}/a1b2c3"), |wf, told| {
            wf.publish().unwrap();

            assert!(!std::path::Path::new(&p.own()).exists());
            assert_eq!((wf.state().branch.as_deref(), p.has_branch()), (None, false));
            let said = format!("branch {BRANCH} deleted; removed worktree {}", p.own());
            assert!(told.lines().iter().any(|line| line.ends_with(&said)), "{:?}", told.lines());
        });
    }
}

/// End a resumed run with nothing to publish, whose saved branch is branch, at the run's base, in its own worktree, or
/// in the project's checkout when in_place says so; before is called with the work dir first. Asserts that the branch
/// stays where before left it, still the run's saved one, and that the log says it is kept for why.
fn keeps_its_branch(branch: &str, in_place: bool, before: impl Fn(&Project, &str), why: &str) {
    let p = Project::new();
    let tree = if in_place { p.repo.path.clone() } else { p.own() };
    if in_place {
        p.repo.git(&["switch", "--quiet", "-c", branch]);
    } else {
        p.repo.git(&["worktree", "add", "--quiet", "-b", branch, &tree]);
    }
    before(&p, &tree);
    let commit = || p.repo.host.branch_commit(&p.repo.path, branch).unwrap();
    let at = commit();
    p.run(&p.repo.path, &tree, |wf, told| {
        (wf.state.nothing_to_publish, wf.state.branch) = (true, Some(branch.into()));
        if in_place {
            wf.state.worktree = None;
        }

        wf.publish().unwrap();

        assert!(at.is_some());
        assert_eq!((commit(), wf.state().branch.as_deref()), (at, Some(branch)));
        let said = format!("branch {branch} kept, {why}");
        assert!(told.lines().iter().any(|line| line.contains(&said)), "{:?}", told.lines());
        // The run's end is as ever but for the branch.
        assert_eq!(p.checked_out(&p.repo.path), "refs/heads/main");
        assert!(in_place || !std::path::Path::new(&tree).exists());
    });
}

#[test]
fn a_run_with_nothing_to_publish_keeps_its_branch_with_a_commit_made_on_it_since() {
    for in_place in [false, true] {
        let commit = |p: &Project, tree: &str| {
            p.repo.host.git(tree, &["commit", "--quiet", "--allow-empty", "-m", "mine"]).unwrap();
        };
        keeps_its_branch(BRANCH, in_place, commit, "1 commit beyond the run's start");
    }
}

#[test]
fn a_run_with_nothing_to_publish_keeps_a_branch_it_did_not_make() {
    for in_place in [false, true] {
        let why = "not one the run made, whose name ends with the run's key, a1b2c3";
        keeps_its_branch("mine", in_place, |_, _| {}, why);
    }
}

#[test]
fn a_worktree_whose_setup_cannot_be_stopped_is_still_logged_as_kept() {
    let p = Project::new();
    let tree = p.made_by_hand();
    put(&format!("{tree}/b.txt"), "b\n");
    p.run(&p.repo.path, &tree, |wf, told| {
        wf.state.pr_url = Some(URL.into());
        // The record of the job's group is no text, so it cannot be read.
        let record = format!("{}/job-1/group", wf.state().setup_dir());
        put(&record, "");
        std::fs::write(&record, b"\xff").unwrap();
        wf.publish().unwrap();

        let lines = told.lines();
        assert!(lines.contains(&kept(&tree)), "{lines:?}");
        let said = format!("could not stop the setup left running in worktree {tree}: ");
        assert!(lines.iter().any(|line| line.starts_with(&said)), "{lines:?}");
        assert!(!lines.iter().any(|line| line.starts_with("could not remove")), "{lines:?}");
    });
}

/// Put wf in fix round 1 for cause, answering head, its turn's report and its checks file written, so that no role is
/// needed to take it to its end.
fn answered(wf: &mut Workflow, cause: FixCause, head: &str) {
    wf.state.watch_fixes = vec![WatchFix { cause, ..round(head, None) }];
    let dir = wf.state.dir();
    put(&format!("{dir}/watch-fix-1.md"), "Fixed.\n");
    put(&format!("{dir}/watch-fix-1-checks.md"), "build failed\n");
}

fn build() -> FixCause {
    FixCause::Checks(vec!["build".into()])
}

/// Set the run's saved worktree to tree by hand, as a refused fix round asks, and have wf go on from that state.
fn set_saved_worktree(wf: &mut Workflow, tree: &str) {
    wf.save().unwrap();
    let mut saved: serde_json::Value = serde_json::from_str(&read(&format!("{}/state.json", wf.state.dir()))).unwrap();
    saved["worktree"] = tree.into();
    wf.state = RunState::from_text(&saved.to_string()).unwrap();
}

/// What a refused fix round answering head says to do about commits of BRANCH that head lacks.
fn move_back(head: &str) -> String {
    format!(
        "if the commits on {BRANCH} that {head}, the pull request's head, lacks are not the run's own, keep them on \
         another branch and move {BRANCH} back to {head}, "
    )
}

/// A fix round of a run whose state names a worktree made by hand, which holds changes if changed says so, and no
/// commit that the pull request lacks.
fn is_refused_in_a_worktree_made_by_hand(changed: bool) {
    let p = Project::new();
    let tree = p.made_by_hand();
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    if changed {
        put(&format!("{tree}/a.txt"), "mine\n");
        put(&format!("{tree}/notes.txt"), "mine\n");
    }
    let seen = || (p.branch_commits(), p.repo.host.git(&tree, &["status", "--porcelain"]).unwrap());
    let before = seen();
    p.run(&p.repo.path, &tree, |wf, told| {
        answered(wf, build(), p.repo.base());

        let error = failure(wf.fix_round(URL, &[]).map(|()| None));

        let remedy = format!(
            "check something other than {BRANCH} out there, set \"worktree\" to \"{}\" in {}/state.json and resume",
            p.own(),
            wf.state.dir()
        );
        assert!(error.contains(&format!("does not work in worktree {tree}, which is not its own")), "{error}");
        assert!(error.contains(&remedy), "{error}");
        assert_eq!(seen(), before);
        assert_eq!(p.checked_out(&tree), format!("refs/heads/{BRANCH}"));
        assert!(wf.state.agents.is_empty());
        assert_eq!(wf.state.watch_fixes[0].ended, None);

        // As the error says.
        p.repo.host.git(&tree, &["switch", "--quiet", "--detach"]).unwrap();
        set_saved_worktree(wf, &p.own());
        wf.fix_round(URL, &[]).unwrap();

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::ChangedNothing));
        let said = format!("fixing on {BRANCH} in worktree {}", p.own());
        assert!(told.lines().contains(&said), "{:?}", told.lines());
        assert_eq!(seen(), before);
    });
}

/// A fix round for cause of a run whose state names a worktree made by hand, whose owner committed there on the run's
/// branch: refused, and once the human did what the error says, and nothing else, taken to its end from the pull
/// request's head without that commit. pushed_since says whether the head is a push that the project has not fetched.
fn leaves_out_a_commit_made_in_the_other_worktree(cause: &FixCause, pushed_since: bool) {
    let p = Project::new();
    let tree = p.made_by_hand();
    let git = |args: &[&str]| p.repo.host.git(&tree, args).unwrap();
    put(&format!("{tree}/a.txt"), "the change\n");
    git(&["commit", "--quiet", "--all", "-m", "the change"]);
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    p.repo.commit(&[("a.txt", "theirs\n")], "moved");
    p.repo.git(&["push", "--quiet", "origin", "main"]);
    let mut head = p.branch_commits().1.unwrap();
    if pushed_since {
        // From another clone, so that the project has not seen the commit.
        let clone = format!("{}/clone", p.repo.outside);
        let origin = p.repo.git(&["remote", "get-url", "origin"]);
        p.repo.git(&["clone", "--quiet", "--branch", BRANCH, origin.trim(), &clone]);
        let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "--allow-empty", "-m", "since"];
        p.repo.host.git(&clone, &commit).unwrap();
        p.repo.host.git(&clone, &["push", "--quiet", "origin", BRANCH]).unwrap();
        head = p.branch_commits().1.unwrap();
        assert!(!p.repo.host.has_commit(&tree, &head).unwrap());
    }
    put(&format!("{tree}/private.txt"), "mine\n");
    git(&["add", "private.txt"]);
    git(&["commit", "--quiet", "-m", "mine"]);
    let mine = p.branch_commits().0.unwrap();
    p.run(&p.repo.path, &tree, |wf, _| {
        answered(wf, cause.clone(), &head);
        let error = failure(wf.fix_round(URL, &[]).map(|()| None));
        let steps = format!("check something other than {BRANCH} out there, {}set \"worktree\" to", move_back(&head));
        assert!(error.contains(&steps), "{error}");
        assert_eq!(p.branch_commits(), (Some(mine.clone()), Some(head.clone())));

        // The steps the error gives, in its order.
        git(&["switch", "--quiet", "--detach"]);
        p.repo.git(&["branch", "kept", BRANCH]);
        p.repo.git(&["branch", "--quiet", "--force", BRANCH, &head]);
        set_saved_worktree(wf, &p.own());

        let conflict = matches!(cause, FixCause::Conflict(_));
        if conflict {
            // The merge is made, its conflict left, as the turn's report is written already.
            let stopped = failure(wf.fix_round(URL, &[]).map(|()| None));
            assert!(stopped.contains("left conflict markers in a.txt"), "{stopped}");
        }
        if !conflict {
            wf.open_fix_tree(&head).unwrap();
        }
        // What the turn makes there.
        put(&format!("{}/a.txt", p.own()), "fixed\n");
        wf.fix_round(URL, &[]).unwrap();

        let pushed = p.branch_commits().1.unwrap();
        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())));
        let holds = |commit: &str| p.repo.host.is_ancestor(&p.repo.path, commit, &pushed).unwrap();
        assert!(holds(&head) && !holds(&mine));
        assert_eq!(holds(p.repo.git(&["rev-parse", "main"]).trim()), conflict);
        assert_eq!(p.repo.git(&["show", "kept:private.txt"]), "mine\n");
    });
}

#[test]
fn a_checks_round_resumed_as_told_leaves_out_a_commit_made_in_the_other_worktree() {
    leaves_out_a_commit_made_in_the_other_worktree(&build(), false);
}

#[test]
fn a_conflict_round_resumed_as_told_merges_without_a_commit_made_in_the_other_worktree() {
    leaves_out_a_commit_made_in_the_other_worktree(&FixCause::Conflict(vec!["a.txt".into()]), false);
}

#[test]
fn a_round_resumed_as_told_answers_a_head_the_project_had_not_fetched() {
    leaves_out_a_commit_made_in_the_other_worktree(&build(), true);
}

#[test]
fn a_fix_round_does_not_work_in_a_clean_worktree_that_is_not_the_run_s_own() {
    is_refused_in_a_worktree_made_by_hand(false);
}

#[test]
fn a_fix_round_does_not_work_in_a_worktree_that_is_not_the_run_s_own_and_holds_changes() {
    is_refused_in_a_worktree_made_by_hand(true);
}

#[test]
fn a_fix_round_does_not_work_in_a_worktree_that_the_run_s_own_place_is_a_link_to() {
    let p = Project::new();
    let tree = p.made_by_hand();
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    p.link_out(WORKTREES_DIR);
    std::os::unix::fs::symlink(&tree, p.own()).unwrap();
    p.run(&p.repo.path, &p.own(), |wf, _| {
        answered(wf, build(), p.repo.base());
        let error = failure(wf.fix_round(URL, &[]).map(|()| None));
        let repair =
            format!("out there, remove that link, run `git worktree repair {tree}` in {} and resume", p.repo.path);
        assert!(error.contains(&repair), "{error}");

        p.repo.host.git(&tree, &["switch", "--quiet", "-c", "mine"]).unwrap();
        std::fs::remove_file(p.own()).unwrap();
        wf.fix_round(URL, &[]).unwrap();
        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::ChangedNothing));
    });
}

/// Where the role of an_off_branch_round commits.
#[derive(Clone, Copy, PartialEq)]
enum Commits {
    /// On a branch it made from the run's, which that then lacks.
    OnABranchOfTheRuns,
    /// Detached at the run's base, so that neither holds the other's commits.
    BesideTheRuns,
    /// On the run's branch, which it gave another name.
    OnTheRunsRenamed,
}

/// A fix round for cause, whose role reports T1 fixed after it committed fixed.txt off the run's branch: it stops with
/// nothing pushed and no reply posted, and once the human did what the error says, it pushes that commit's change.
fn an_off_branch_round(cause: &FixCause, commits: Commits) {
    let p = Project::new();
    p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
    let git = |args: &[&str]| p.repo.host.git(&p.own(), args).unwrap();
    put(&format!("{}/a.txt", p.own()), "the change\n");
    git(&["commit", "--quiet", "--all", "-m", "the change"]);
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    let head = p.branch_commits().1.unwrap();
    p.run(&p.repo.path, &p.own(), |wf, _| {
        answered(wf, cause.clone(), &head);
        wf.state.answer_reviews = true;
        put(&format!("{}/watch-fix-1.md", wf.state.dir()), "## Thread 1\nAnswer: fixed\n\nDone.\n");
        wf.open_fix_tree(&head).unwrap();
        match commits {
            Commits::OnABranchOfTheRuns => git(&["switch", "--quiet", "-c", "try-fix"]),
            Commits::BesideTheRuns => git(&["switch", "--quiet", "--detach", p.repo.base()]),
            Commits::OnTheRunsRenamed => git(&["branch", "-m", "try-fix"]),
        };
        put(&format!("{}/fixed.txt", p.own()), "fixed\n");
        git(&["add", "fixed.txt"]);
        git(&["commit", "--quiet", "-m", "fixed"]);
        let at = git(&["rev-parse", "HEAD"]).trim().to_string();

        let error = failure(wf.fix_round(URL, &[asked()]).map(|()| None));

        let take_over = match commits {
            Commits::BesideTheRuns => "`git cherry-pick` of each".to_string(),
            _ => format!("`git merge --ff-only {at}`"),
        };
        let renamed = commits == Commits::OnTheRunsRenamed;
        let make_again = format!("make {BRANCH}, which is gone, again by `git branch {BRANCH} {head}`, ");
        let steps = format!(
            "the run's branch; {}check {BRANCH} out there, take over the commits there that {BRANCH} lacks (`git log \
             {BRANCH}..{at}`) if they are the fix round's, by {take_over}, and resume the run",
            if renamed { &make_again } else { "" }
        );
        assert!(error.ends_with(&steps), "{error}");
        assert_eq!(p.branch_commits(), ((!renamed).then(|| head.clone()), Some(head.clone())));
        assert!(wf.state.watch_fixes[0].replies.is_empty());

        // The steps the error gives.
        if renamed {
            p.repo.git(&["branch", BRANCH, &head]);
        }
        git(&["switch", "--quiet", BRANCH]);
        assert_eq!(git(&["log", "--format=%H", &format!("{BRANCH}..{at}")]).trim(), at);
        match commits {
            Commits::BesideTheRuns => git(&["cherry-pick", &at]),
            _ => git(&["merge", "--quiet", "--ff-only", &at]),
        };
        wf.fix_round(URL, &[asked()]).unwrap();

        let pushed = p.branch_commits().1.unwrap();
        assert_eq!(p.repo.git(&["show", &format!("{pushed}:fixed.txt")]), "fixed\n");
        let fix = &wf.state.watch_fixes[0];
        assert_eq!(fix.ended, Some(FixEnd::Pushed(pushed)));
        assert_eq!(fix.replies.len(), usize::from(matches!(cause, FixCause::Review(_))));
    });
}

#[test]
fn a_checks_round_whose_role_committed_off_the_run_s_branch_pushes_its_work_once_resumed_as_told() {
    an_off_branch_round(&build(), Commits::OnABranchOfTheRuns);
    an_off_branch_round(&build(), Commits::BesideTheRuns);
    an_off_branch_round(&build(), Commits::OnTheRunsRenamed);
}

#[test]
fn a_review_round_whose_role_committed_off_the_run_s_branch_answers_fixed_only_once_its_work_is_pushed() {
    let review = FixCause::Review(vec!["T1".into()]);
    an_off_branch_round(&review, Commits::OnABranchOfTheRuns);
    an_off_branch_round(&review, Commits::BesideTheRuns);
    an_off_branch_round(&review, Commits::OnTheRunsRenamed);
}

#[test]
fn a_round_given_up_says_which_commit_it_moved_the_run_s_branch_back_from() {
    let p = Project::new();
    p.repo.git(&["branch", BRANCH]);
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    p.run(&p.repo.path, &p.own(), |wf, told| {
        fix_round(wf, FixEnd::Dropped, |tree| {
            p.repo.host.git(tree, &["commit", "--quiet", "--allow-empty", "-m", "unpushed"]).unwrap();
        });

        assert_eq!(p.branch_commits().0.as_deref(), Some(p.repo.base()));
        let from = p.repo.git(&["rev-parse", &format!("{BRANCH}@{{1}}")]);
        let said = format!("moved {BRANCH} back from {} to {}", from.trim(), p.repo.base());
        assert!(told.lines().contains(&said), "{:?}", told.lines());
    });
}

#[test]
fn a_round_given_up_moves_back_no_branch_that_the_run_did_not_make() {
    let p = Project::new();
    p.repo.git(&["branch", "mine"]);
    p.repo.git(&["switch", "--quiet", "mine"]);
    let at = p.repo.commit(&[("a.txt", "mine\n")], "mine");
    p.repo.git(&["switch", "--quiet", "main"]);
    // No worktree is there, so that git would let the branch be moved.
    p.run(&p.repo.path, &p.own(), |wf, told| {
        wf.state.branch = Some("mine".into());
        wf.state.watch_fixes = vec![round(p.repo.base(), None)];

        wf.end_fix_round(FixEnd::Dropped, "the round ended").unwrap();

        assert_eq!(p.repo.git(&["rev-parse", "mine"]).trim(), at);
        let said = format!("mine stays at {at}, not moved back to {}, as the run did not make it", p.repo.base());
        assert!(told.lines().contains(&said), "{:?}", told.lines());
    });
}

#[test]
fn a_refused_fix_round_given_up_later_leaves_the_worktree_and_the_branch_as_they_are() {
    let p = Project::new();
    let tree = p.made_by_hand();
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    p.repo.host.git(&tree, &["commit", "--quiet", "--allow-empty", "-m", "mine"]).unwrap();
    // The branch is no worktree's any more, so git would let it be moved.
    p.repo.host.git(&tree, &["switch", "--quiet", "-c", "mine"]).unwrap();
    put(&format!("{tree}/.env"), "mine\n");
    let before = p.branch_commits();
    p.run(&p.repo.path, &tree, |wf, told| {
        answered(wf, build(), p.repo.base());
        let error = failure(wf.fix_round(URL, &[]).map(|()| None));
        assert!(error.contains(&format!("; {}set \"worktree\" to", move_back(p.repo.base()))), "{error}");
        wf.end_fix_round(FixEnd::Dropped, "the round ended").unwrap();

        assert_eq!(p.branch_commits(), before);
        assert_eq!(read(&format!("{tree}/.env")), "mine\n");
        assert!(told.lines().contains(&kept(&tree)), "{:?}", told.lines());
    });
}

#[test]
fn a_fix_round_that_would_be_refused_fetches_no_head_from_an_origin_with_another_url() {
    let p = Project::new();
    let tree = p.made_by_hand();
    let git = |args: &[&str]| p.repo.host.git(&tree, args).unwrap();
    // The other repository has the head, which the project has not seen.
    let other = format!("{}/other.git", p.repo.outside);
    p.repo.git(&["clone", "--quiet", "--bare", &p.repo.path, &other]);
    let clone = format!("{}/clone", p.repo.outside);
    p.repo.git(&["clone", "--quiet", "--branch", BRANCH, &other, &clone]);
    let commit = ["-c", "user.name=t", "-c", "user.email=t@t", "commit", "--quiet", "--allow-empty", "-m", "since"];
    p.repo.host.git(&clone, &commit).unwrap();
    p.repo.host.git(&clone, &["push", "--quiet", "origin", BRANCH]).unwrap();
    let head = p.repo.host.git_head(&clone).unwrap().unwrap();
    git(&["commit", "--quiet", "--allow-empty", "-m", "mine"]);
    p.run(&p.repo.path, &tree, |wf, _| {
        answered(wf, build(), &head);
        p.repo.git(&["remote", "set-url", "origin", &other]);

        let error = failure(wf.fix_round(URL, &[]).map(|()| None));

        assert!(error.contains("are not those the run was started with"), "{error}");
        assert!(!p.repo.host.has_commit(&p.repo.path, &head).unwrap());
    });
}

/// Has the workflow's fix round, in the worktree at the path given, stop midway and go on to its end. Gives the file of
/// the project that the round then has pushed, holding "fixed".
type StoppedRound = dyn Fn(&Project, &str, &mut Workflow) -> &'static str;

/// Fix rounds stopped midway in the run's own worktree go on there when resumed: one with a change not committed, and
/// one with its merge under way, once at conflict markers and once they are resolved. link names what is a symbolic
/// link: a directory of the project's, "" for the project itself, None for nothing.
fn stopped_rounds_go_on(link: Option<&str>) {
    let changed = |p: &Project, tree: &str, wf: &mut Workflow| {
        answered(wf, build(), &p.repo.host.git_head(tree).unwrap().unwrap());
        put(&format!("{tree}/fixed.txt"), "fixed\n");
        wf.fix_round(URL, &[]).unwrap();
        "fixed.txt"
    };
    let merging = |p: &Project, tree: &str, wf: &mut Workflow| {
        p.repo.commit(&[("a.txt", "theirs\n")], "moved");
        p.repo.git(&["push", "--quiet", "origin", "main"]);
        let head = p.repo.host.git_head(tree).unwrap().unwrap();
        answered(wf, FixCause::Conflict(vec!["a.txt".into()]), &head);
        let stopped = failure(wf.fix_round(URL, &[]).map(|()| None));
        let said = "resolve them there and resume the run: it stays in phase watch and commits and pushes then";
        assert!(stopped.contains(said), "{stopped}");
        assert!(p.repo.host.merging(tree).unwrap());
        put(&format!("{tree}/a.txt"), "fixed\n");
        wf.fix_round(URL, &[]).unwrap();
        "a.txt"
    };
    let rounds: [&StoppedRound; 2] = [&changed, &merging];
    for take in rounds {
        let p = Project::new();
        let cwd = if link == Some("") { p.linked() } else { p.repo.path.clone() };
        let below = link.filter(|dir| !dir.is_empty());
        if let Some(dir) = below {
            p.link_out(dir);
        }
        let tree = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
        p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &tree]);
        put(&format!("{tree}/a.txt"), "mine\n");
        p.repo.host.git(&tree, &["commit", "--quiet", "--all", "-m", "the change"]).unwrap();
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        p.run(&cwd, &tree, |wf, told| {
            let file = take(&p, &tree, wf);

            let pushed = p.branch_commits().1.unwrap();
            assert_eq!(p.repo.git(&["show", &format!("{pushed}:{file}")]), "fixed\n");
            assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed)));
            // Behind a link below the project it stays, though the round worked in it.
            assert_eq!(std::path::Path::new(&tree).exists(), below.is_some(), "{:?}", told.lines());
        });
    }
}

#[test]
fn stopped_fix_rounds_go_on_in_the_run_s_own_worktree() {
    stopped_rounds_go_on(None);
}

#[test]
fn stopped_fix_rounds_go_on_in_a_project_reached_through_a_link() {
    stopped_rounds_go_on(Some(""));
}

#[test]
fn stopped_fix_rounds_go_on_with_the_project_s_own_directory_a_link() {
    stopped_rounds_go_on(Some(PROJECT_DIR));
}

#[test]
fn stopped_fix_rounds_go_on_with_the_worktrees_directory_a_link() {
    stopped_rounds_go_on(Some(WORKTREES_DIR));
}
