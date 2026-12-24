//! Which worktree goes when a run or a fix round ends, on real git: the run's own does, and any other one that the run's
//! state names stays as it is.
//!
//! Not here: which worktree is the run's own (crate::run_worktree's tests); what a run's end does besides (worktree.rs,
//! watch.rs).

use super::proofs::{proving_with_roles, Unscanned};
use super::pull_request::BRANCH;
use super::tree_setup::give_origin;
use super::unpushed_commits::with_collaborators;
use super::watch::round;
use super::*;
use crate::constants::WORKTREES_DIR;
use crate::herdr::fake::Turn;
use crate::host::tests::{put, read, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::local_gate::tests::Bench;
use crate::state::{FixCause, FixEnd, QualityGate, WatchFix};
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
        self.run_with_builder(cwd, worktree, vec![], body);
    }

    /// run, its Builder's turns played by turns.
    fn run_with_builder(&self, cwd: &str, worktree: &str, turns: Vec<Turn>, body: impl FnOnce(&mut Workflow, &Told)) {
        let mut state = RunState::new(RUN_ID, TASK, cwd);
        (state.pull_request, state.worktree) = (true, Some(worktree.to_string()));
        (state.verdict, state.branch) = (Some(APPROVE.into()), Some(BRANCH.into()));
        (state.base, state.base_branch) = (self.repo.base.clone(), Some("main".into()));
        proving_with_roles(&Unscanned(&self.repo.host), &self.interrupt, state, vec![("build", turns)], |wf, told| {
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
            assert!(error.contains("move them out of it"), "{error}");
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

/// Call body with the Workflow of a run whose worktree, its path given, is made by hand, in a fix round, given too, for
/// a conflict of BRANCH with origin's main in a.txt.
fn in_a_conflict_round(body: impl FnOnce(&Project, &mut Workflow, &str, &WatchFix)) {
    in_a_conflict_round_with_builder(|_| vec![], body);
}

/// in_a_conflict_round, the Builder's turns played by those turns gives for the worktree's path.
fn in_a_conflict_round_with_builder(
    turns: impl FnOnce(&str) -> Vec<Turn>,
    body: impl FnOnce(&Project, &mut Workflow, &str, &WatchFix),
) {
    let p = Project::new();
    let tree = p.made_by_hand();
    put(&format!("{tree}/a.txt"), "mine\n");
    p.repo.host.git(&tree, &["commit", "--quiet", "--all", "-m", "the change"]).unwrap();
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    p.repo.commit(&[("a.txt", "theirs\n")], "moved");
    p.repo.git(&["push", "--quiet", "origin", "main"]);
    let head = p.repo.host.git_head(&tree).unwrap().unwrap();
    let fix = WatchFix { cause: FixCause::Conflict(vec!["a.txt".into()]), ..round(&head, None) };
    p.run_with_builder(&p.repo.path, &tree, turns(&tree), |wf, _| {
        wf.state.watch_fixes = vec![fix.clone()];
        body(&p, wf, &tree, &fix);
    });
}

/// A Builder's turn that writes text to the file at path and then round 1's report, answering its one review thread as
/// fixed.
fn writes(path: &str, text: &'static str) -> Turn {
    let path = path.to_string();
    Box::new(move |_, run, _| {
        put(&path, text);
        put(&format!("{}/watch-fix-1.md", run.dir()), FIXED);
        "done".to_string()
    })
}

const FIXED: &str = "## Thread 1\nAnswer: fixed\n\nRenamed it.\n";
const URL: &str = "https://github.com/o/r/pull/1";

/// Take the changes in the worktree at tree out of it.
fn clear(p: &Project, tree: &str) {
    p.repo.host.git(tree, &["reset", "--quiet", "--hard"]).unwrap();
    p.repo.host.git(tree, &["clean", "--quiet", "-fd"]).unwrap();
}

#[test]
fn a_conflict_round_stopped_at_markers_in_a_worktree_not_the_run_s_own_goes_on_once_the_merge_is_committed() {
    in_a_conflict_round(|p, wf, tree, fix| {
        wf.open_fix_tree(&fix.head).unwrap();
        assert!(wf.conflict_prompt(&fix.head, &[], "/report.md").unwrap().is_some());

        let stopped = failure(wf.push_fix(1, fix).map(Some));
        assert!(stopped.contains("left conflict markers in a.txt"), "{stopped}");
        assert!(stopped.contains("resolve them there, commit the merge and resume the run"), "{stopped}");

        // Resolved but not committed, the resume says what is left to do.
        put(&format!("{tree}/a.txt"), "both\n");
        let refused = failure(wf.open_fix_tree(&fix.head).map(|()| None));
        assert!(refused.contains("the merge of origin/main under way there is the round's own"), "{refused}");

        p.repo.host.git(tree, &["commit", "--quiet", "--all", "--no-edit"]).unwrap();
        wf.open_fix_tree(&fix.head).unwrap();
        assert_eq!(wf.conflict_prompt(&fix.head, &[], "/report.md").unwrap(), None);
        let pushed = wf.push_fix(1, fix).unwrap();
        assert_eq!(p.repo.host.remote_branch_commit(&p.repo.path, BRANCH).unwrap().as_ref(), Some(&pushed));
        let moved = p.repo.git(&["rev-parse", "main"]);
        assert!(p.repo.host.is_ancestor(tree, moved.trim(), &pushed).unwrap());
    });
}

#[test]
fn a_conflict_round_refused_over_changes_not_its_own_asks_to_move_them_out() {
    // A file, and a merge of something else than origin's main.
    for merge in [false, true] {
        in_a_conflict_round(|p, wf, tree, fix| {
            if merge {
                p.repo.git(&["switch", "--quiet", "-c", "side", p.repo.base()]);
                p.repo.commit(&[("side.txt", "side\n")], "side");
                p.repo.host.git(tree, &["merge", "--quiet", "--no-commit", "--no-ff", "side"]).unwrap();
            } else {
                put(&format!("{tree}/notes.txt"), "mine\n");
            }

            let refused = failure(wf.open_fix_tree(&fix.head).map(|()| None));

            assert!(refused.contains("move them out of it, and resume the run"), "{refused}");
            assert!(!refused.contains("commit it"), "{refused}");
        });
    }
}

#[test]
fn a_setup_that_cannot_be_stopped_before_a_fix_round_looks_for_changes_is_logged() {
    let p = Project::new();
    let tree = p.made_by_hand();
    put(&format!("{tree}/notes.txt"), "mine\n");
    p.run(&p.repo.path, &tree, |wf, told| {
        let record = format!("{}/job-1/group", wf.state().setup_dir());
        put(&record, "");
        std::fs::write(&record, b"\xff").unwrap();

        let refused = failure(wf.open_fix_tree(p.repo.base()).map(|()| None));

        assert!(refused.contains(&format!("worktree {tree} holds changes")), "{refused}");
        let said = format!("could not stop the setup left running in worktree {tree}: ");
        assert!(told.lines().iter().any(|line| line.starts_with(&said)), "{:?}", told.lines());
    });
}

/// A round for cause, stopped with changes in a worktree that is not the run's own, is refused; once they are moved
/// out, the resume takes its turn again and pushes what that turn wrote.
fn takes_its_turn_again_once_changes_are_moved_out(cause: &FixCause) {
    // How the round was stopped: its turn's report written; the report set aside, its retry owed; the turn under way.
    for stopped_in in ["report", "retry", "turn"] {
        let p = Project::new();
        let tree = p.made_by_hand();
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        let fixed = format!("{tree}/fixed.txt");
        p.run_with_builder(&p.repo.path, &tree, vec![writes(&fixed, "again\n")], |wf, _| {
            let fix = WatchFix { cause: cause.clone(), ..round(p.repo.base(), None) };
            (wf.state.answer_reviews, wf.state.watch_fixes) = (true, vec![fix]);
            let dir = wf.state.dir();
            put(&format!("{dir}/watch-fix-1-checks.md"), "build failed\n");
            put(&format!("{dir}/watch-fix-1-threads.md"), "## Thread 1\n");
            let report = "watch-fix-1.md".to_string();
            match stopped_in {
                "report" => put(&format!("{dir}/{report}"), FIXED),
                "retry" => {
                    put(&format!("{dir}/watch-fix-1.rejected.md"), "no answers\n");
                    (wf.state.retried, wf.state.retrying) = (vec![report.clone()], Some(report));
                }
                _ => wf.state.prompted = Some(report),
            }
            put(&fixed, "first\n");

            let refused = failure(wf.fix_round(URL, &[]).map(|()| None));
            assert!(refused.contains("move them out of it"), "{refused}");
            assert_eq!((&wf.state.prompted, &wf.state.retrying), (&None, &None));
            assert!(wf.state.retried.is_empty());
            clear(&p, &tree);
            wf.fix_round(URL, &[]).unwrap();

            let pushed = p.repo.host.remote_branch_commit(&p.repo.path, BRANCH).unwrap().unwrap();
            let there = p.repo.host.git(&p.repo.path, &["show", &format!("{pushed}:fixed.txt")]).unwrap();
            assert_eq!(there, "again\n");
            assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed)));
            let replied = matches!(cause, FixCause::Review(_));
            assert_eq!(wf.state.watch_fixes[0].replies.contains_key("T1"), replied);
        });
    }
}

#[test]
fn a_checks_round_whose_changes_were_moved_out_has_its_turn_taken_again() {
    takes_its_turn_again_once_changes_are_moved_out(&FixCause::Checks(vec!["build".into()]));
}

#[test]
fn a_review_round_whose_changes_were_moved_out_answers_only_once_its_turn_is_taken_again() {
    takes_its_turn_again_once_changes_are_moved_out(&FixCause::Review(vec!["T1".into()]));
}

#[test]
fn a_gated_round_whose_changes_were_moved_out_has_the_change_of_its_new_turn_judged() {
    // The stub gate fails every change, so the round takes both its quality rounds and the answer between them.
    let bench = Bench::pinned();
    put(&bench.dir.join("exit"), "1");
    let repo = &bench.repo;
    give_origin(repo);
    let tree = format!("{}/mine", repo.outside);
    repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &tree]);
    repo.git(&["push", "--quiet", "origin", BRANCH]);
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.pull_request, state.worktree, state.branch) = (true, Some(tree.clone()), Some(BRANCH.into()));
    (state.base, state.base_branch) = (repo.base.clone(), Some("main".into()));
    (state.quality_gate, state.max_quality_rounds) = (QualityGate::local(), 2);
    // Stopped after its second quality round, which passed, its changes not committed.
    (state.round, state.quality_round) = (1, 2);
    state.watch_fixes = vec![round(repo.base(), None)];
    let dir = state.dir();
    for (file, text) in [
        ("watch-fix-1-checks.md", "build failed\n"),
        ("watch-fix-1.md", "old\n"),
        ("quality-1-1.md", "GATE: ERROR\n\nold\n"),
        ("watch-fix-1-1.md", "old\n"),
        ("quality-1-2.md", "GATE: OK\n\nold\n"),
    ] {
        put(&format!("{dir}/{file}"), text);
    }
    put(&format!("{tree}/fixed.txt"), "first\n");
    let answer: Turn = Box::new(|_, run, _| {
        put(&format!("{}/watch-fix-1-1.md", run.dir()), "new\n");
        "done".to_string()
    });
    let script = vec![("build", vec![writes(&format!("{tree}/fixed.txt"), "again\n"), answer])];
    let settings = RunSettings { pull_request: true, max_quality_rounds: 2, ..RunSettings::default() };
    with_collaborators(repo, &state, script, |with| {
        let mut wf = Workflow::new(*with, state.clone(), settings).unwrap();
        wf.claim().unwrap();
        let refused = failure(wf.fix_round(URL, &[]).map(|()| None));
        assert!(refused.contains("move them out of it"), "{refused}");
        repo.host.git(&tree, &["clean", "--quiet", "-fd"]).unwrap();

        wf.fix_round(URL, &[]).unwrap();

        assert!(matches!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(_))));
        let gates: Vec<_> = wf.state.quality_rounds.iter().map(|r| (r.quality_round, r.gate.as_str())).collect();
        assert_eq!(gates, [(1, "ERROR"), (2, "ERROR")]);
    });

    for file in ["quality-1-1.md", "watch-fix-1-1.md", "quality-1-2.md"] {
        let text = read(&format!("{dir}/{file}"));
        assert!(!text.contains("old"), "{file}: {text}");
    }
    let judged = read(&bench.dir.join("gate-files"));
    assert!(judged.lines().any(|name| name == "fixed.txt"), "{judged}");
}

#[test]
fn a_round_whose_markers_were_discarded_merges_and_takes_its_turn_again() {
    let turns = |tree: &str| {
        // As a role may, against its prompt: the merge is taken back, its markers stay in the file.
        let (at, mut report) = (tree.to_string(), writes(&format!("{tree}/a.txt"), "<<<<<<< HEAD\nmine\n"));
        let takes_back: Turn = Box::new(move |role, run, host| {
            let reset = std::process::Command::new("git").args(["-C", &at, "reset", "--quiet"]).status().unwrap();
            assert!(reset.success());
            report(role, run, host)
        });
        vec![takes_back, writes(&format!("{tree}/a.txt"), "both\n")]
    };
    in_a_conflict_round_with_builder(turns, |p, wf, tree, _| {
        let stopped = failure(wf.fix_round(URL, &[]).map(|()| None));
        assert!(stopped.contains("discard what the round changed there and resume the run"), "{stopped}");

        clear(p, tree);
        wf.fix_round(URL, &[]).unwrap();

        let pushed = p.repo.host.remote_branch_commit(&p.repo.path, BRANCH).unwrap().unwrap();
        assert_eq!(p.repo.host.git(tree, &["show", &format!("{pushed}:a.txt")]).unwrap(), "both\n");
        assert!(p.repo.host.is_ancestor(tree, p.repo.git(&["rev-parse", "main"]).trim(), &pushed).unwrap());
    });
}

#[test]
fn a_round_stopped_at_markers_pushes_what_was_committed_with_its_turn_taken_again() {
    let p = Project::new();
    let tree = p.made_by_hand();
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    let marked = "<<<<<<< HEAD\nmine\n=======\ntheirs\n>>>>>>> main\n";
    let turns = vec![writes(&format!("{tree}/fixed.txt"), marked), writes(&format!("{tree}/more.txt"), "more\n")];
    p.run_with_builder(&p.repo.path, &tree, turns, |wf, _| {
        wf.state.watch_fixes = vec![round(p.repo.base(), None)];
        put(&format!("{}/watch-fix-1-checks.md", wf.state.dir()), "build failed\n");

        let stopped = failure(wf.fix_round(URL, &[]).map(|()| None));
        assert!(stopped.contains("resolve them there, commit that and resume the run"), "{stopped}");
        put(&format!("{tree}/fixed.txt"), "resolved\n");
        p.repo.host.git(&tree, &["add", "--all"]).unwrap();
        p.repo.host.git(&tree, &["commit", "--quiet", "-m", "resolved"]).unwrap();
        wf.fix_round(URL, &[]).unwrap();

        let pushed = p.repo.host.remote_branch_commit(&p.repo.path, BRANCH).unwrap().unwrap();
        for (file, text) in [("fixed.txt", "resolved\n"), ("more.txt", "more\n")] {
            assert_eq!(p.repo.host.git(&tree, &["show", &format!("{pushed}:{file}")]).unwrap(), text);
        }
    });
}

#[test]
fn a_merge_an_earlier_round_left_on_another_head_is_to_be_moved_out() {
    // Whether the clone has the commit pushed meanwhile, which the round answers.
    for fetched in [true, false] {
        in_a_conflict_round(|p, wf, tree, fix| {
            wf.open_fix_tree(&fix.head).unwrap();
            assert!(wf.conflict_prompt(&fix.head, &[], "/report.md").unwrap().is_some());
            let newer = if fetched {
                let tree_of = format!("{}^{{tree}}", fix.head);
                p.repo.git(&["commit-tree", "-p", &fix.head, "-m", "pushed meanwhile", &tree_of]).trim().to_string()
            } else {
                "1234567890".repeat(4)
            };
            wf.state.watch_fixes.push(WatchFix { head: newer.clone(), ..fix.clone() });

            let refused = failure(wf.open_fix_tree(&newer).map(|()| None));

            assert!(refused.contains("move them out of it, and resume the run"), "{refused}");
            assert!(!refused.contains("commit it"), "{refused}");
            assert!(p.repo.host.merging(tree).unwrap());
        });
    }
}
