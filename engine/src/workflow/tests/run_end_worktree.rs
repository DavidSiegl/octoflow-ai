//! Which worktree goes when a run or a fix round ends, on real git: the run's own does, and any other one that the run's
//! state names stays as it is.
//!
//! Not here: which worktree is the run's own (crate::run_worktree's tests); what a run's end does besides (worktree.rs,
//! watch.rs).

use super::proofs::{proving_on, Unscanned};
use super::pull_request::BRANCH;
use super::tree_setup::give_origin;
use super::watch::round;
use super::*;
use crate::constants::WORKTREES_DIR;
use crate::host::tests::{put, read, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::state::FixEnd;
use crate::workflow::Workflow;

/// A project with an origin, whose git ignores .env files.
struct Project {
    interrupt: Interrupt,
    repo: Repo,
}

impl Project {
    fn new() -> Project {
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
    fn own(&self) -> String {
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
        let mut state = RunState::new(RUN_ID, TASK, cwd);
        (state.pull_request, state.worktree) = (true, Some(worktree.to_string()));
        (state.verdict, state.branch) = (Some(APPROVE.into()), Some(BRANCH.into()));
        (state.base, state.base_branch) = (self.repo.base.clone(), Some("main".into()));
        proving_on(&Unscanned(&self.repo.host), &self.interrupt, state, |wf, told| {
            wf.claim().unwrap();
            body(wf, told);
        });
    }

    /// What is checked out at tree: the branch's full ref, or HEAD when detached.
    fn checked_out(&self, tree: &str) -> String {
        self.repo.host.git(tree, &["rev-parse", "--symbolic-full-name", "HEAD"]).unwrap().trim().to_string()
    }

    fn has_branch(&self) -> bool {
        self.repo.host.branch_commit(&self.repo.path, BRANCH).unwrap().is_some()
    }
}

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
        wf.publish().unwrap();

        assert!(wf.state().pr_url.is_some());
        assert_eq!(read(&format!("{tree}/.env")), "mine\n");
        assert!(p.repo.host.is_worktree(&p.repo.path, &tree).unwrap());
        assert!(told.lines().contains(&kept(&tree)), "{:?}", told.lines());
    });
}

#[test]
fn a_fix_round_s_end_keeps_a_worktree_that_is_not_the_run_s_own_with_its_ignored_files() {
    for end in [FixEnd::ChangedNothing, FixEnd::Dropped] {
        let p = Project::new();
        let tree = p.made_by_hand();
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        put(&format!("{tree}/.env"), "mine\n");
        p.run(&p.repo.path, &tree, |wf, told| {
            fix_round(wf, end, |_| {});

            assert_eq!(read(&format!("{tree}/.env")), "mine\n");
            assert_eq!(p.checked_out(&tree), format!("refs/heads/{BRANCH}"));
            assert!(told.lines().contains(&kept(&tree)), "{:?}", told.lines());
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
    let p = Project::new();
    let tree = p.made_by_hand();
    p.run(&p.repo.path, &tree, |wf, told| {
        wf.publish().unwrap();

        assert!(wf.state().nothing_to_publish);
        assert_eq!(p.checked_out(&tree), format!("refs/heads/{BRANCH}"));
        assert_eq!(wf.state().branch.as_deref(), Some(BRANCH));
        let said = format!("branch {BRANCH} kept, checked out in {tree}; {}", kept(&tree));
        assert!(told.lines().iter().any(|line| line.ends_with(&said)), "{:?}", told.lines());
    });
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

#[test]
fn a_fix_round_does_not_open_a_kept_worktree_that_is_not_the_run_s_own_and_holds_changes() {
    // A file git does not track yet, and a change to one it does.
    for (file, text) in [("notes.txt", "mine\n"), ("a.txt", "mine\n")] {
        let p = Project::new();
        let tree = p.made_by_hand();
        put(&format!("{tree}/b.txt"), "b\n");
        p.run(&p.repo.path, &tree, |wf, _| {
            wf.publish().unwrap();
            let head = p.repo.host.git_head(&tree).unwrap().unwrap();
            put(&format!("{tree}/{file}"), text);

            let error = failure(wf.open_fix_tree(&head).map(|()| None));

            assert!(error.contains(&format!("worktree {tree} holds changes")), "{error}");
            assert!(error.contains("not the run's own"), "{error}");
            assert_eq!(read(&format!("{tree}/{file}")), text);
            assert_eq!(p.repo.host.git_head(&tree).unwrap().as_ref(), Some(&head));
            assert_eq!(p.repo.host.remote_branch_commit(&p.repo.path, BRANCH).unwrap(), Some(head.clone()));

            // Once it is gone, the round works there.
            p.repo.host.git(&tree, &["reset", "--quiet", "--hard"]).unwrap();
            p.repo.host.git(&tree, &["clean", "--quiet", "-fd"]).unwrap();
            wf.open_fix_tree(&head).unwrap();
            assert_eq!(wf.state().work_dir(), tree);
        });
    }
}

#[test]
fn a_fix_round_opens_the_run_s_own_worktree_with_the_changes_in_it() {
    let p = Project::new();
    p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    put(&format!("{}/b.txt", p.own()), "b\n");
    p.run(&p.repo.path, &p.own(), |wf, _| {
        wf.open_fix_tree(p.repo.base()).unwrap();
        assert_eq!(read(&format!("{}/b.txt", p.own())), "b\n");
    });
}

#[test]
fn a_round_given_up_moves_the_run_s_branch_back_unless_the_kept_worktree_has_it() {
    for moved_on in [true, false] {
        let p = Project::new();
        let tree = p.made_by_hand();
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        p.run(&p.repo.path, &tree, |wf, told| {
            fix_round(wf, FixEnd::Dropped, |tree| {
                p.repo.host.git(tree, &["commit", "--quiet", "--allow-empty", "-m", "unpushed"]).unwrap();
                if moved_on {
                    p.repo.host.git(tree, &["switch", "--quiet", "-c", "mine"]).unwrap();
                }
            });

            let unpushed = p.repo.host.git_head(&tree).unwrap();
            assert_ne!(unpushed, p.repo.base);
            let at = p.repo.host.branch_commit(&p.repo.path, BRANCH).unwrap();
            assert_eq!(at, if moved_on { p.repo.base.clone() } else { unpushed });
            let said = format!("could not move {BRANCH} back to {}: checked out in {tree}", p.repo.base());
            assert_eq!(told.lines().contains(&said), !moved_on, "{:?}", told.lines());
        });
    }
}

#[test]
fn a_worktree_whose_setup_cannot_be_stopped_is_still_logged_as_kept() {
    let p = Project::new();
    let tree = p.made_by_hand();
    put(&format!("{tree}/b.txt"), "b\n");
    p.run(&p.repo.path, &tree, |wf, told| {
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
