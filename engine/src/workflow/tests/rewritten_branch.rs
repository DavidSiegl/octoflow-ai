//! A fix round whose pull request's branch was rewritten on origin meanwhile, on real git: its push is refused, a
//! resume drops the round, and the next one works from origin's head; as does the run's first round, where the branch
//! was rewritten since publish. And a publish resumed before its pull request was open, whose branch was rewritten.
//!
//! Not here: the round's own push refused for a secret below its head (published_history.rs); a dropped round's
//! worktree and branch where origin's was not rewritten (run_end_worktree.rs, watch.rs).

use super::left_off_branch::{commit, git};
use super::proofs::Unscanned;
use super::published_history::{building_by, new_run, project, run_scanned_by, Ended};
use super::pull_request::BRANCH;
use super::run_end_worktree::{Project, URL};
use super::watch::round;
use super::*;
use crate::host::tests::{put, Repo};
use crate::state::{FixEnd, PushOnly, WatchFix};
use crate::workflow::Workflow;
use std::cell::RefCell;

/// run_scanned_by Unscanned, where a pull request can be opened. No test here is about what a scan finds, and gitleaks'
/// starts would take most of its time.
fn run(repo: &Repo, state: RunState, script: Script, failing: &str) -> Ended {
    run_where(repo, state, script, failing, true)
}

/// run, where a pull request can be opened only if opens.
fn run_where(repo: &Repo, state: RunState, script: Script, failing: &str, opens: bool) -> Ended {
    run_scanned_by(&Unscanned(&repo.host), repo, state, script, failing, opens)
}

/// How origin's branch is rewritten.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rewrite {
    /// Its last commit replaced by another.
    Diverged,
    /// Reset to the commit before its last one.
    ToAnAncestor,
}

/// Another clone of the origin of the project at cwd, beside it at theirs, with branch checked out: what is pushed from
/// there the project has not seen. Returns its path.
fn their_clone(cwd: &str, branch: &str) -> String {
    let origin = git(cwd, &["remote", "get-url", "origin"]);
    let theirs = origin.replace("origin.git", "theirs");
    git(cwd, &["clone", "--quiet", "--branch", branch, &origin, &theirs]);
    git(&theirs, &["config", "user.name", "t"]);
    git(&theirs, &["config", "user.email", "t@t"]);
    theirs
}

/// Rewrite branch of the origin of the project at cwd, from their_clone, taking its last commit off; returns its
/// commit after that.
fn rewrite_branch(cwd: &str, branch: &str, how: Rewrite) -> String {
    let theirs = their_clone(cwd, branch);
    git(&theirs, &["reset", "--quiet", "--hard", "HEAD~1"]);
    if how == Rewrite::Diverged {
        commit(&theirs, "instead.txt");
    }
    git(&theirs, &["push", "--quiet", "--force", "origin", branch]);
    git(&theirs, &["rev-parse", "HEAD"])
}

/// rewrite_branch of BRANCH, taking taken.txt off.
fn rewrite(p: &Project, how: Rewrite) -> String {
    rewrite_branch(&p.repo.path, BRANCH, how)
}

/// The turn of fix round k that writes fixed.txt.
fn fixing(k: usize) -> Turn {
    Box::new(move |_, state, _| {
        put(&format!("{}/fixed.txt", state.own_worktree(&state.cwd)), "fixed\n");
        put(&format!("{}/watch-fix-{k}.md", state.dir()), "Fixed.\n");
        "done".to_string()
    })
}

/// Call body with the project and the Workflow of a run on branch in fix round 1, begun in its own worktree at the pull
/// request's head, which that commit is, kept.txt's and taken.txt's commits on it; round 2's turn is fixing.
fn in_round_1(branch: &str, body: impl FnOnce(&Project, &mut Workflow, &str, &Told)) {
    in_round_1_played_by(vec![fixing(2)], branch, body);
}

/// in_round_1, with the turns from there on played by turns.
fn in_round_1_played_by(turns: Vec<Turn>, branch: &str, body: impl FnOnce(&Project, &mut Workflow, &str, &Told)) {
    let p = Project::new();
    p.repo.git(&["worktree", "add", "--quiet", "-b", branch, &p.own()]);
    commit(&p.own(), "kept.txt");
    commit(&p.own(), "taken.txt");
    // The fake GitHub has the pull request at origin's BRANCH.
    p.repo.git(&["push", "--quiet", "origin", &format!("{branch}:{BRANCH}")]);
    p.repo.git(&["push", "--quiet", "origin", branch]);
    let head = p.branch_commits().1.unwrap();
    p.play(&p.repo.path, &p.own(), vec![("build", turns)], |wf, told| {
        wf.state.branch = Some(branch.into());
        wf.state.watch_fixes = vec![round(&head, None)];
        // Written already, so that no round asks GitHub for them.
        for k in [1, 2] {
            put(&format!("{}/watch-fix-{k}-checks.md", wf.state.dir()), "build failed\n");
        }
        wf.open_fix_tree(&head).unwrap();
        body(&p, wf, &head, told);
    });
}

/// The run's next look at its pull request.
fn look(wf: &mut Workflow) -> Result<bool, String> {
    wf.look(URL, "main").map_err(|stopped| stopped.to_string())
}

/// Commit human.txt on branch, which no worktree has checked out; returns the commit.
fn human_commits(p: &Project, branch: &str) -> String {
    let tree = format!("{}/human", p.repo.outside);
    p.repo.git(&["worktree", "add", "--quiet", &tree, branch]);
    commit(&tree, "human.txt");
    p.repo.git(&["worktree", "remove", &tree]);
    git(&p.repo.path, &["rev-parse", branch])
}

/// The files round 2 pushed on top of from.
fn pushed_on(p: &Project, wf: &Workflow, from: &str) -> Vec<String> {
    let pushed =
        git(&p.repo.path, &["ls-remote", "origin", &format!("refs/heads/{}", wf.state.branch.as_ref().unwrap())]);
    let pushed = pushed.split_whitespace().next().unwrap();
    assert_eq!(wf.state.watch_fixes[1].ended, Some(FixEnd::Pushed(pushed.into())));
    files_on(&p.repo.path, from, pushed)
}

/// The files of the commits that pushed, a commit on top of from, has beyond it, in the repository at cwd.
fn files_on(cwd: &str, from: &str, pushed: &str) -> Vec<String> {
    git(cwd, &["merge-base", "--is-ancestor", from, pushed]);
    let listed = git(cwd, &["log", "--format=", "--name-only", &format!("{from}..{pushed}")]);
    listed.lines().map(String::from).collect()
}

/// The log's line for the run's branch moved to origin's rewritten one.
fn moved(branch: &str, at: &str, to: &str) -> String {
    format!("moved {branch} from {at} to {to}, as origin's was rewritten")
}

/// The round after a dropped one whose pull request's branch was rewritten as how says works from what it was
/// rewritten to.
fn works_from_the_rewritten_branch(how: Rewrite) {
    in_round_1(BRANCH, |p, wf, head, told| {
        commit(&p.own(), "round.txt");
        let made = git(&p.own(), &["rev-parse", "HEAD"]);
        let rewritten = rewrite(p, how);

        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Dropped));
        assert_eq!(pushed_on(p, wf, &rewritten), ["fixed.txt"]);
        let lines = told.lines();
        assert!(lines.contains(&format!("moved {BRANCH} back from {made} to {head}")), "{lines:?}");
        assert!(lines.contains(&moved(BRANCH, head, &rewritten)), "{lines:?}");
    });
}

#[test]
fn after_a_dropped_round_the_next_one_works_from_a_branch_origin_has_other_commits_on() {
    works_from_the_rewritten_branch(Rewrite::Diverged);
}

#[test]
fn after_a_dropped_round_the_next_one_works_from_a_branch_origin_has_reset() {
    works_from_the_rewritten_branch(Rewrite::ToAnAncestor);
}

#[test]
fn a_human_s_commit_on_a_branch_that_was_rewritten_is_named_as_the_next_round_leaves_it_out() {
    for how in [Rewrite::Diverged, Rewrite::ToAnAncestor] {
        in_round_1(BRANCH, |p, wf, _, told| {
            wf.end_fix_round(FixEnd::Dropped, "the round ended").unwrap();
            let theirs = human_commits(p, BRANCH);
            let rewritten = rewrite(p, how);

            assert_eq!(look(wf), Ok(false), "{how:?}: {:?}", told.lines());

            assert_eq!(pushed_on(p, wf, &rewritten), ["fixed.txt"], "{how:?}");
            assert!(told.lines().contains(&moved(BRANCH, &theirs, &rewritten)), "{how:?}: {:?}", told.lines());
        });
    }
}

#[test]
fn a_human_s_commit_on_a_branch_that_was_not_rewritten_stays_in_the_next_round() {
    in_round_1(BRANCH, |p, wf, head, told| {
        wf.end_fix_round(FixEnd::Dropped, "the round ended").unwrap();
        human_commits(p, BRANCH);

        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        assert_eq!(pushed_on(p, wf, head), ["fixed.txt", "human.txt"]);
        assert!(!told.lines().iter().any(|line| line.starts_with("moved ")), "{:?}", told.lines());
    });
}

#[test]
fn a_dropped_round_s_commit_on_a_branch_the_run_did_not_make_is_named_as_the_next_round_leaves_it_out() {
    for how in [Rewrite::Diverged, Rewrite::ToAnAncestor] {
        in_round_1("mine", |p, wf, head, told| {
            commit(&p.own(), "round.txt");
            let made = git(&p.own(), &["rev-parse", "HEAD"]);
            let rewritten = rewrite(p, how);
            let theirs = format!("{}/theirs", p.repo.outside);
            git(&theirs, &["push", "--quiet", "--force", "origin", "HEAD:refs/heads/mine"]);

            assert_eq!(look(wf), Ok(false), "{how:?}: {:?}", told.lines());

            assert_eq!(pushed_on(p, wf, &rewritten), ["fixed.txt"], "{how:?}");
            let lines = told.lines();
            let stays = format!("mine stays at {made}, not moved back to {head}, as the run did not make it");
            assert!(lines.contains(&stays), "{how:?}: {lines:?}");
            assert!(lines.contains(&moved("mine", &made, &rewritten)), "{how:?}: {lines:?}");
        });
    }
}

#[test]
fn a_commit_an_earlier_round_pushed_that_was_taken_off_is_not_brought_back() {
    // A review round dropped before it posted its replies, and a round that ended with its push.
    for dropped in [true, false] {
        in_round_1(BRANCH, |p, wf, _, told| {
            commit(&p.own(), "round.txt");
            p.repo.git(&["push", "--quiet", "origin", BRANCH]);
            let pushed = p.branch_commits().1.unwrap();
            if dropped {
                wf.state.watch_fixes[0].pushed = Some(pushed.clone());
            } else {
                wf.end_fix_round(FixEnd::Pushed(pushed.clone()), "the round ended").unwrap();
            }
            let rewritten = rewrite(p, Rewrite::Diverged);

            assert_eq!(look(wf), Ok(false), "{dropped}: {:?}", told.lines());

            assert_eq!(wf.state.watch_fixes[0].ended == Some(FixEnd::Dropped), dropped);
            assert_eq!(pushed_on(p, wf, &rewritten), ["fixed.txt"], "{dropped}");
            assert!(told.lines().contains(&moved(BRANCH, &pushed, &rewritten)), "{dropped}: {:?}", told.lines());
        });
    }
}

#[test]
fn a_dropped_round_s_worktree_that_stayed_is_reset_to_the_rewritten_branch_once_its_changes_are_gone() {
    for how in [Rewrite::Diverged, Rewrite::ToAnAncestor] {
        in_round_1(BRANCH, |p, wf, _, told| {
            commit(&p.own(), "round.txt");
            let made = git(&p.own(), &["rev-parse", "HEAD"]);
            put(&format!("{}/notes.txt", p.own()), "mine\n");
            let rewritten = rewrite(p, how);

            let e = look(wf).unwrap_err();

            assert!(e.contains(&format!("holds changes an earlier fix round left on {made}, which ")), "{how:?}: {e}");
            assert_eq!(git(&p.own(), &["rev-parse", "HEAD"]), made, "{how:?}");
            // As the error says.
            git(&p.own(), &["reset", "--quiet", "--hard"]);
            git(&p.own(), &["clean", "--quiet", "-fd"]);
            assert_eq!(look(wf), Ok(false), "{how:?}: {:?}", told.lines());

            assert_eq!(pushed_on(p, wf, &rewritten), ["fixed.txt"], "{how:?}");
            let said = format!("reset worktree {} from {made} to {rewritten}, the pull request's head", p.own());
            assert!(told.lines().contains(&said), "{how:?}: {:?}", told.lines());
        });
    }
}

#[test]
fn a_round_that_has_begun_keeps_what_it_took_in_of_the_commits_taken_off() {
    for tree_stays in [true, false] {
        in_round_1(BRANCH, |p, wf, head, told| {
            wf.end_fix_round(FixEnd::Dropped, "the round ended").unwrap();
            let rewritten = rewrite(p, Rewrite::Diverged);
            wf.state.watch_fixes.push(WatchFix { made_before: None, ..round(&rewritten, None) });
            wf.open_fix_tree(&rewritten).unwrap();
            git(&p.own(), &["merge", "--quiet", "--no-edit", head]);
            let merged = git(&p.own(), &["rev-parse", "HEAD"]);
            if !tree_stays {
                p.repo.git(&["worktree", "remove", &p.own()]);
            }

            wf.open_fix_tree(&rewritten).unwrap();

            assert_eq!(git(&p.own(), &["rev-parse", "HEAD"]), merged, "{tree_stays}: {:?}", told.lines());
        });
    }
}

/// A run that published taken.txt's commit and then stopped at its watch's first look: its project, its state, its
/// branch and that commit.
fn published() -> (Repo, RunState, String, String) {
    let repo = project(false);
    let script = building_by(|cwd| put(&format!("{cwd}/taken.txt"), "taken\n"));
    let ended = run(&repo, RunState { watch_pr: true, ..new_run(&repo, false) }, script, "");
    assert_eq!((ended.state.phase.as_str(), ended.state.watch_fixes.len()), ("watch", 0), "{:?}", ended.told);
    let branch = ended.state.branch.clone().unwrap();
    let commit = git(&repo.path, &["rev-parse", &branch]);
    (repo, ended.state, branch, commit)
}

/// The first round of a run whose branch was rewritten as how says since the run published it works from what it was
/// rewritten to.
fn first_round_works_from_the_rewritten_branch(how: Rewrite) {
    let (repo, state, branch, commit) = published();
    assert_eq!(state.published_commit.as_ref(), Some(&commit));
    let rewritten = rewrite_branch(&repo.path, &branch, how);

    let ended = run(&repo, state, vec![("build", vec![fixing(1)])], &rewritten);

    let pushed = git(&repo.path, &["ls-remote", "origin", &format!("refs/heads/{branch}")]);
    let pushed = pushed.split_whitespace().next().unwrap();
    assert_eq!(ended.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.into())), "{:?}", ended.told);
    assert_eq!(files_on(&repo.path, &rewritten, pushed), ["fixed.txt"]);
    assert!(ended.told.contains(&moved(&branch, &commit, &rewritten)), "{:?}", ended.told);
}

#[test]
fn the_first_round_works_from_a_branch_origin_has_other_commits_on_since_the_run_published_it() {
    first_round_works_from_the_rewritten_branch(Rewrite::Diverged);
}

#[test]
fn the_first_round_works_from_a_branch_origin_has_reset_since_the_run_published_it() {
    first_round_works_from_the_rewritten_branch(Rewrite::ToAnAncestor);
}

#[test]
fn the_first_round_leaves_out_a_commit_that_was_taken_off_though_the_one_on_top_was_amended_here() {
    let repo = project(false);
    let script = building_by(|cwd| {
        commit(cwd, "kept.txt");
        commit(cwd, "taken.txt");
        put(&format!("{cwd}/tip.txt"), "tip\n");
    });
    let state = run(&repo, RunState { watch_pr: true, ..new_run(&repo, false) }, script, "").state;
    let branch = state.branch.clone().unwrap();
    let kept = git(&repo.path, &["rev-parse", &format!("{branch}~2")]);
    assert_eq!(files_on(&repo.path, &kept, &branch), ["tip.txt", "taken.txt"]);
    reset_origin(&repo.path, &branch, &kept);
    let amended =
        git(&repo.path, &["commit-tree", "-p", &format!("{branch}~1"), "-m", "tip", &format!("{branch}^{{tree}}")]);
    git(&repo.path, &["update-ref", &format!("refs/heads/{branch}"), &amended]);

    let ended = run(&repo, state, vec![("build", vec![fixing(1)])], &kept);

    let pushed = at_origin(&repo.path, &branch);
    assert_eq!(ended.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())), "{:?}", ended.told);
    assert_eq!(files_on(&repo.path, &kept, &pushed), ["fixed.txt"]);
    assert!(ended.told.contains(&moved(&branch, &amended, &kept)), "{:?}", ended.told);
}

/// Call body in in_round_1 once round 1 pushed what work committed in its worktree, origin's branch was then reset to
/// the head it answered, and its last commit amended on the run's branch alone. Round 2 is recorded at that head,
/// where a conflict or a review thread can call for one, and not begun: the next look takes it. body is given that head
/// and the amended commit.
fn after_a_round_reset_and_amended(
    work: impl FnOnce(&Project),
    body: impl FnOnce(&Project, &mut Workflow, &str, &str, &Told),
) {
    in_round_1(BRANCH, |p, wf, head, told| {
        work(p);
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        let pushed = p.branch_commits().1.unwrap();
        git(&p.own(), &["commit", "--quiet", "--amend", "-m", "reworded"]);
        wf.end_fix_round(FixEnd::Pushed(pushed), "the round ended").unwrap();
        reset_origin(&p.repo.path, BRANCH, head);
        let amended = p.branch_commits().0.unwrap();
        wf.state.watch_fixes.push(WatchFix { made_before: None, ..round(head, None) });
        body(p, wf, head, &amended, told);
    });
}

fn two_commits(p: &Project) {
    commit(&p.own(), "below.txt");
    commit(&p.own(), "last.txt");
}

#[test]
fn a_round_leaves_out_the_first_commit_of_an_earlier_one_that_was_taken_off_though_the_last_was_amended_here() {
    after_a_round_reset_and_amended(two_commits, |p, wf, head, amended, told| {
        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        assert_eq!(pushed_on(p, wf, head), ["fixed.txt"]);
        assert!(told.lines().contains(&moved(BRANCH, amended, head)), "{:?}", told.lines());
    });
}

#[test]
fn a_worktree_that_has_the_first_commit_of_an_earlier_round_is_reset_though_the_last_was_amended_there() {
    after_a_round_reset_and_amended(two_commits, |p, wf, head, amended, told| {
        p.repo.git(&["worktree", "add", "--quiet", &p.own(), BRANCH]);

        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        assert_eq!(pushed_on(p, wf, head), ["fixed.txt"]);
        let said = format!("reset worktree {} from {amended} to {head}, the pull request's head", p.own());
        assert!(told.lines().contains(&said), "{:?}", told.lines());
    });
}

#[test]
fn a_round_keeps_the_base_s_commits_an_earlier_one_merged_though_that_merge_was_taken_off_and_amended_here() {
    let merging = |p: &Project| {
        base_moves(&p.repo.path, "base1.txt");
        p.repo.git(&["fetch", "--quiet", "origin"]);
        git(&p.own(), &["merge", "--quiet", "--no-edit", "origin/main"]);
    };
    after_a_round_reset_and_amended(merging, |p, wf, head, amended, told| {
        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        let mut pushed = pushed_on(p, wf, head);
        pushed.sort();
        assert_eq!(pushed, ["base1.txt", "fixed.txt"]);
        git(&p.repo.path, &["merge-base", "--is-ancestor", amended, BRANCH]);
        assert!(!told.lines().iter().any(|line| line.starts_with("moved ")), "{:?}", told.lines());
    });
}

#[test]
fn a_round_keeps_the_base_s_commits_the_run_started_from_though_origin_s_branch_was_reset_to_below_them() {
    let repo = project(false);
    let below = git(&repo.path, &["rev-parse", "main"]);
    commit(&repo.path, "started_from.txt");
    repo.git(&["push", "--quiet", "origin", "main"]);
    let script = building_by(|cwd| put(&format!("{cwd}/tip.txt"), "tip\n"));
    let state = run(&repo, RunState { watch_pr: true, ..new_run(&repo, false) }, script, "").state;
    let branch = state.branch.clone().unwrap();
    reset_origin(&repo.path, &branch, &below);
    let amended = git(&repo.path, &["commit-tree", "-p", "main", "-m", "tip", &format!("{branch}^{{tree}}")]);
    git(&repo.path, &["update-ref", &format!("refs/heads/{branch}"), &amended]);

    let ended = run(&repo, state, vec![("build", vec![fixing(1)])], &below);

    let pushed = at_origin(&repo.path, &branch);
    assert_eq!(ended.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())), "{:?}", ended.told);
    assert_eq!(files_on(&repo.path, &amended, &pushed), ["fixed.txt"]);
}

#[test]
fn a_run_saved_without_the_commit_it_published_goes_on_from_its_own_branch() {
    let (repo, state, branch, commit) = published();
    let state = RunState { published_commit: None, ..state };

    let ended = run(&repo, state, vec![("build", vec![fixing(1)])], &commit);

    let Some(FixEnd::Pushed(pushed)) = &ended.state.watch_fixes[0].ended else { panic!("{:?}", ended.told) };
    assert_eq!(files_on(&repo.path, &commit, pushed), ["fixed.txt"]);
    assert_eq!(git(&repo.path, &["rev-parse", &branch]), *pushed);
}

/// Push a commit on top of branch of the origin of the project at cwd, from their_clone; returns it.
fn someone_pushes(cwd: &str, branch: &str) -> String {
    let theirs = their_clone(cwd, branch);
    commit(&theirs, "theirs.txt");
    git(&theirs, &["push", "--quiet", "origin", branch]);
    git(&theirs, &["rev-parse", "HEAD"])
}

/// A round during which change changes origin's BRANCH pushes nothing, and a resume goes on from there. change is given
/// the project's path, and returns the branch's commit after that.
fn round_during_which_origin_s_branch_changes(change: fn(&str) -> String) {
    let left_at = Rc::new(RefCell::new(String::new()));
    let changed_to = Rc::clone(&left_at);
    let round_1: Turn = Box::new(move |_, state, _| {
        *changed_to.borrow_mut() = change(&state.cwd);
        put(&format!("{}/first.txt", state.work_dir()), "first\n");
        put(&format!("{}/watch-fix-1.md", state.dir()), "Fixed.\n");
        "done".to_string()
    });
    in_round_1_played_by(vec![round_1, fixing(2)], BRANCH, |p, wf, head, told| {
        let e = wf.fix_round(URL, &[]).unwrap_err().to_string();

        let now = left_at.borrow().clone();
        let said =
            format!("origin's {BRANCH} is no longer at {head}, the commit the fix round answers: it is at {now}. ");
        assert!(e.contains(&said) && e.contains(&format!("`git branch <name> {BRANCH}`")), "{e}");
        let (made, at_origin) = p.branch_commits();
        assert_eq!(at_origin.as_ref(), Some(&now));
        assert_eq!(wf.state.watch_fixes[0].ended, None);

        assert_eq!(look(wf), Ok(false), "{:?}", told.lines());

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Dropped));
        let lines = told.lines();
        assert!(lines.contains(&format!("moved {BRANCH} back from {} to {head}", made.unwrap())), "{lines:?}");
        assert_eq!(pushed_on(p, wf, &now), ["fixed.txt"]);
    });
}

#[test]
fn a_round_during_which_origin_s_branch_was_reset_pushes_nothing_and_a_resume_goes_on_from_there() {
    round_during_which_origin_s_branch_changes(|cwd| rewrite_branch(cwd, BRANCH, Rewrite::ToAnAncestor));
}

#[test]
fn a_round_during_which_origin_s_branch_was_amended_pushes_nothing_and_a_resume_goes_on_from_there() {
    round_during_which_origin_s_branch_changes(|cwd| rewrite_branch(cwd, BRANCH, Rewrite::Diverged));
}

#[test]
fn a_round_during_which_origin_s_branch_was_pushed_to_pushes_nothing_and_a_resume_goes_on_from_there() {
    round_during_which_origin_s_branch_changes(|cwd| someone_pushes(cwd, BRANCH));
}

#[test]
fn a_round_during_which_origin_s_branch_was_deleted_does_not_make_it_again() {
    let deleting: Turn = Box::new(|name, state, prompt| {
        git(&state.cwd, &["push", "--quiet", "origin", "--delete", BRANCH]);
        fixing(1)(name, state, prompt)
    });
    in_round_1_played_by(vec![deleting], BRANCH, |p, wf, head, _| {
        let e = wf.fix_round(URL, &[]).unwrap_err().to_string();

        assert!(
            e.contains(&format!(
                "origin's {BRANCH} is no longer at {head}, the commit the fix round answers: it is gone. "
            )),
            "{e}"
        );
        assert_eq!(p.branch_commits().1, None);
    });
}

#[test]
fn no_round_starts_for_a_head_that_origin_s_branch_has_moved_on_from() {
    type Change = fn(&str, &str) -> String;
    let changes: [Change; 2] = [someone_pushes, |cwd, branch| rewrite_branch(cwd, branch, Rewrite::ToAnAncestor)];
    for change in changes {
        let (repo, state, branch, commit) = published();
        let now = change(&repo.path, &branch);

        // As GitHub says while the push has not reached the pull request; a turn would fail the run, none being played.
        let ended = run(&repo, state, vec![], &commit);

        assert_eq!(ended.state.watch_fixes, [], "{:?}", ended.told);
        let said = format!("{URL} is at {commit}, but origin's {branch} at {now} already, looking again in 60 s");
        assert!(ended.told.contains(&said), "{:?}", ended.told);
        assert_eq!(git(&repo.path, &["rev-parse", &branch]), commit);
    }
}

/// Have the project at cwd push to its origin and to a mirror made here, whose branch is at commit; returns the
/// mirror's path.
fn mirrored(cwd: &str, branch: &str, commit: &str) -> String {
    let origin = git(cwd, &["remote", "get-url", "origin"]);
    let mirror = origin.replace("origin.git", "mirror.git");
    git(cwd, &["clone", "--quiet", "--bare", &origin, &mirror]);
    git(&mirror, &["update-ref", &format!("refs/heads/{branch}"), commit]);
    for url in [&origin, &mirror] {
        git(cwd, &["remote", "set-url", "--add", "--push", "origin", url]);
    }
    mirror
}

/// The log's start for a push that git failed and origin took.
fn not_everywhere(branch: &str, commit: &str) -> String {
    format!(
        "pushed {branch}: origin has it at {commit}, though git failed; another push URL of origin's may not have it"
    )
}

#[test]
fn a_round_s_push_goes_through_where_a_mirror_is_behind() {
    in_round_1_played_by(vec![fixing(1)], BRANCH, |p, wf, head, told| {
        let behind = git(&p.repo.path, &["rev-parse", &format!("{head}~1")]);
        let mirror = mirrored(&p.repo.path, BRANCH, &behind);
        wf.state.origin_urls = p.repo.host.origin_urls(&p.repo.path).unwrap();

        wf.fix_round(URL, &[]).unwrap();

        let pushed = p.branch_commits().1.unwrap();
        assert_eq!(files_on(&p.repo.path, head, &pushed), ["fixed.txt"]);
        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())));
        assert_eq!(git(&mirror, &["rev-parse", BRANCH]), behind);
        let lines = told.lines();
        assert!(lines.iter().any(|line| line.starts_with(&not_everywhere(BRANCH, &pushed))), "{lines:?}");
    });
}

#[test]
fn a_round_s_push_is_refused_where_origin_s_branch_was_reset_though_a_mirror_takes_it() {
    in_round_1_played_by(vec![fixing(1)], BRANCH, |p, wf, head, _| {
        mirrored(&p.repo.path, BRANCH, head);
        wf.state.origin_urls = p.repo.host.origin_urls(&p.repo.path).unwrap();
        let now = rewrite(p, Rewrite::ToAnAncestor);

        let e = wf.fix_round(URL, &[]).unwrap_err().to_string();

        assert!(
            e.contains(&format!("is no longer at {head}, the commit the fix round answers: it is at {now}. ")),
            "{e}"
        );
        assert_eq!((p.branch_commits().1, &wf.state.watch_fixes[0].ended), (Some(now), &None));
    });
}

/// A run that pushed taken.txt's commit and then failed to open its pull request: as published gives one.
fn pushed_alone() -> (Repo, RunState, String, String) {
    let repo = project(false);
    let script = building_by(|cwd| put(&format!("{cwd}/taken.txt"), "taken\n"));
    let ended = run_where(&repo, new_run(&repo, false), script, "", false);
    let branch = ended.state.branch.clone().unwrap();
    let commit = git(&repo.path, &["rev-parse", &branch]);
    let state = ended.state;
    assert_eq!(
        (state.phase.as_str(), &state.pr_url, &state.published_commit),
        ("publish", &None, &Some(commit.clone()))
    );
    (repo, state, branch, commit)
}

/// Where branch of the origin of the project at cwd is; empty for nowhere.
fn at_origin(cwd: &str, branch: &str) -> String {
    let listed = git(cwd, &["ls-remote", "origin", &format!("refs/heads/{branch}")]);
    listed.split_whitespace().next().unwrap_or_default().to_string()
}

/// The command of e, an error that tells the human what to do, that begins with start: the directory e names for it,
/// and git's arguments, from "`git <arguments>` in <directory>, ".
fn command_of<'a>(e: &'a str, start: &'a str) -> (&'a str, Vec<&'a str>) {
    let (_, from) = e.split_once(&format!("`{start} ")).unwrap_or_else(|| panic!("no {start}: {e}"));
    let (rest, after) = from.split_once("` in ").unwrap();
    let (cwd, _) = after.split_once(", ").unwrap();
    (cwd, start.split(' ').skip(1).chain(rest.split(' ')).collect())
}

/// Run command_of e and start.
fn follow(e: &str, start: &str) {
    let (cwd, args) = command_of(e, start);
    git(cwd, &args);
}

/// Assert that the run ended with its pull request open.
fn assert_opened(ended: &Ended) {
    assert_eq!(
        (ended.outcome.clone(), ended.state.pr_url.as_deref()),
        (verdict(APPROVE), Some(URL)),
        "{:?}",
        ended.told
    );
}

/// A publish resumed after origin's branch was rewritten as how says pushes nothing until the human settles it with a
/// command its error names: for origin's commits if by_origins, else for the run's.
fn publish_resumed_after_a_rewrite(how: Rewrite, by_origins: bool) {
    let (repo, state, branch, commit) = pushed_alone();
    let now = rewrite_branch(&repo.path, &branch, how);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    let said =
        format!("origin's {branch} is no longer at {commit}, the commit the run pushed there before: it is at {now}. ");
    assert!(e.contains(&said) && e.contains(&format!("`git reset --hard {now}`")), "{e}");
    assert_eq!((ended.state.phase.as_str(), &ended.state.pr_url), ("publish", &None));
    assert_eq!(at_origin(&repo.path, &branch), now);

    follow(&e, if by_origins { "git reset" } else { "git push" });
    let ended = run(&repo, ended.state, vec![], "");
    let left_at = if by_origins { &now } else { &commit };
    assert_eq!(at_origin(&repo.path, &branch), *left_at, "{:?}", ended.told);
    // A reset to where the run began leaves it nothing to open a pull request for.
    if by_origins && how == Rewrite::ToAnAncestor {
        assert!(ended.state.nothing_to_publish, "{:?}", ended.told);
    } else {
        assert_opened(&ended);
    }
}

#[test]
fn a_publish_resumed_after_origin_s_branch_got_other_commits_pushes_nothing_until_the_human_takes_those() {
    publish_resumed_after_a_rewrite(Rewrite::Diverged, true);
}

#[test]
fn a_publish_resumed_after_origin_s_branch_got_other_commits_pushes_nothing_until_the_human_pushes_the_run_s() {
    publish_resumed_after_a_rewrite(Rewrite::Diverged, false);
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_reset_pushes_nothing_until_the_human_resets_the_run_s_too() {
    publish_resumed_after_a_rewrite(Rewrite::ToAnAncestor, true);
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_reset_pushes_nothing_until_the_human_pushes_the_run_s() {
    publish_resumed_after_a_rewrite(Rewrite::ToAnAncestor, false);
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_deleted_does_not_make_it_again() {
    let (repo, state, branch, commit) = pushed_alone();
    git(&repo.path, &["push", "--quiet", "origin", "--delete", &branch]);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    assert!(e.contains(&format!("origin's {branch} is gone; the run pushed it at {commit} before. ")), "{e}");
    assert!(e.contains("To leave it deleted, close the run."), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), "");
    follow(&e, "git push");
    assert_opened(&run(&repo, ended.state, vec![], ""));
    assert_eq!(at_origin(&repo.path, &branch), commit);
}

/// The push that the error of a refused publish names is refused in turn once origin's branch, as change left it
/// before the error, got another commit after it, which stays there; a resume then says where the branch is.
fn push_named_is_refused_once_origin_s_branch_moved(change: fn(&str, &str)) {
    let (repo, state, branch, commit) = pushed_alone();
    change(&repo.path, &branch);
    let ended = run(&repo, state, vec![], "");
    let e = failure(ended.outcome);
    let theirs = git(&repo.path, &["commit-tree", "-p", "main", "-m", "theirs", "main^{tree}"]);
    reset_origin(&repo.path, &branch, &theirs);

    let (cwd, args) = command_of(&e, "git push");
    let refused = repo.host.git(cwd, &args).unwrap_err().to_string();

    assert!(refused.contains("stale info"), "{refused}");
    assert_eq!(at_origin(&repo.path, &branch), theirs);
    // As the error says.
    let e = failure(run(&repo, ended.state, vec![], "").outcome);
    let said = format!(
        "origin's {branch} is no longer at {commit}, the commit the run pushed there before: it is at {theirs}. "
    );
    assert!(e.contains(&said), "{e}");
}

#[test]
fn the_push_a_refused_publish_names_leaves_a_commit_that_origin_s_branch_got_after_a_reset() {
    push_named_is_refused_once_origin_s_branch_moved(|cwd, branch| {
        rewrite_branch(cwd, branch, Rewrite::ToAnAncestor);
    });
}

#[test]
fn the_push_a_refused_publish_names_leaves_a_branch_that_was_made_again_after_it_was_deleted() {
    push_named_is_refused_once_origin_s_branch_moved(|cwd, branch| {
        git(cwd, &["push", "--quiet", "origin", "--delete", branch]);
    });
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_deleted_makes_it_again_without_what_it_had() {
    let (repo, state, branch, commit) = pushed_alone();
    git(&repo.path, &["push", "--quiet", "origin", "--delete", &branch]);
    git(&repo.path, &["commit", "--quiet", "--amend", "-m", "reworded"]);

    let ended = run(&repo, state, vec![], "");

    assert_opened(&ended);
    let at = at_origin(&repo.path, &branch);
    assert_eq!((at == commit, at), (false, git(&repo.path, &["rev-parse", &branch])));
}

/// Reset branch of the origin of the project at cwd to commit.
fn reset_origin(cwd: &str, branch: &str, commit: &str) {
    git(cwd, &["push", "--quiet", "--force", "origin", &format!("{commit}:refs/heads/{branch}")]);
}

/// Push a commit that adds file to the base branch of the origin of the project at cwd.
fn base_moves(cwd: &str, file: &str) {
    let theirs = git(cwd, &["remote", "get-url", "origin"]).replace("origin.git", file);
    let origin = git(cwd, &["remote", "get-url", "origin"]);
    git(cwd, &["clone", "--quiet", "--branch", "main", &origin, &theirs]);
    git(&theirs, &["config", "user.name", "t"]);
    git(&theirs, &["config", "user.email", "t@t"]);
    commit(&theirs, file);
    git(&theirs, &["push", "--quiet", "origin", "main"]);
}

/// A publish resumed with its last commit replaced does not bring back the one below, which was taken off origin's
/// branch, until the human settles it with a command its error names: for origin's commits if by_origins, else for the
/// run's.
fn publish_resumed_with_its_last_commit_replaced(by_origins: bool) {
    let (repo, state, branch, below) = pushed_alone();
    let base = git(&repo.path, &["rev-parse", &format!("{below}~1")]);
    commit(&repo.path, "more.txt");
    let state = run_where(&repo, state, vec![], "", false).state;
    assert_ne!(state.published_commit.as_ref(), Some(&below));
    reset_origin(&repo.path, &branch, &base);
    git(&repo.path, &["commit", "--quiet", "--amend", "-m", "reworded"]);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    assert!(e.contains(&format!("it is at {base}. The run's own still has commits that were taken off")), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), base);

    follow(&e, if by_origins { "git reset" } else { "git push" });
    let ended = run(&repo, ended.state, vec![], "");
    if by_origins {
        assert!(ended.state.nothing_to_publish, "{:?}", ended.told);
        assert_eq!(at_origin(&repo.path, &branch), base);
    } else {
        assert_opened(&ended);
        assert_eq!(files_on(&repo.path, &below, &at_origin(&repo.path, &branch)), ["more.txt"]);
    }
}

#[test]
fn a_publish_resumed_with_its_last_commit_replaced_stays_without_the_one_below_once_the_human_takes_origin_s() {
    publish_resumed_with_its_last_commit_replaced(true);
}

#[test]
fn a_publish_resumed_with_its_last_commit_replaced_brings_back_the_one_below_only_once_the_human_pushes_it() {
    publish_resumed_with_its_last_commit_replaced(false);
}

/// A publish resumed after someone pushed on top goes on, though the base moves, once the human settles it with a
/// command its error names: for origin's commits if by_origins, else for the run's.
fn publish_resumed_after_someone_pushed_on_top(by_origins: bool) {
    let (repo, state, branch, commit) = pushed_alone();
    let theirs = someone_pushes(&repo.path, &branch);
    base_moves(&repo.path, "base1.txt");

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    assert!(e.contains(&format!("it is at {theirs}. The run's own is not on top of that. ")), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), theirs);

    follow(&e, if by_origins { "git reset" } else { "git push" });
    // The second push is over the first's merge.
    let ended = run_where(&repo, ended.state, vec![], "", false);
    assert!(failure(ended.outcome).contains("did not answer"), "{:?}", ended.told);
    base_moves(&repo.path, "base2.txt");
    assert_opened(&run(&repo, ended.state, vec![], ""));
    let mut files = files_on(&repo.path, &commit, &at_origin(&repo.path, &branch));
    files.sort();
    let base = ["base1.txt", "base2.txt"];
    assert_eq!(files, if by_origins { [&base[..], &["theirs.txt"]].concat() } else { base.to_vec() });
}

#[test]
fn a_publish_resumed_after_someone_pushed_on_top_goes_on_from_their_commit_though_the_base_moves() {
    publish_resumed_after_someone_pushed_on_top(true);
}

#[test]
fn a_publish_resumed_after_someone_pushed_on_top_goes_on_without_their_commit_though_the_base_moves() {
    publish_resumed_after_someone_pushed_on_top(false);
}

#[test]
fn a_publish_resumed_after_a_reset_takes_the_base_s_commits_it_had_merged_for_no_ones_taken_off() {
    let (repo, state, branch, commit) = pushed_alone();
    base_moves(&repo.path, "base1.txt");
    let state = run_where(&repo, state, vec![], "", false).state;
    assert_ne!(state.published_commit.as_ref(), Some(&commit));
    reset_origin(&repo.path, &branch, &commit);
    git(&repo.path, &["reset", "--quiet", "--hard", &commit]);
    git(&repo.path, &["merge", "--quiet", "--no-ff", "-m", "mine", "origin/main"]);

    assert_opened(&run(&repo, state, vec![], ""));

    assert_eq!(files_on(&repo.path, &commit, &at_origin(&repo.path, &branch)), ["base1.txt"]);
}

/// A publish resumed with its commit amended on the run's branch alone says how to publish it. merged: whether that
/// commit is a merge of the moved base, on which the amended one and it both have two parents.
fn publish_resumed_with_its_commit_amended(merged: bool) {
    let (repo, mut state, branch, _) = pushed_alone();
    if merged {
        base_moves(&repo.path, "base1.txt");
        state = run_where(&repo, state, vec![], "", false).state;
    }
    let pushed = at_origin(&repo.path, &branch);
    git(&repo.path, &["commit", "--quiet", "--amend", "-m", "reworded"]);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    let said = format!("is at {pushed}, as the run pushed it before. The run's own is not on top of that. ");
    assert!(e.contains(&said), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), pushed);
    follow(&e, "git push");
    assert_opened(&run(&repo, ended.state, vec![], ""));
    assert_eq!(at_origin(&repo.path, &branch), git(&repo.path, &["rev-parse", &branch]));
}

#[test]
fn a_publish_resumed_with_its_commit_amended_on_the_run_s_branch_alone_says_how_to_publish_it() {
    publish_resumed_with_its_commit_amended(false);
}

#[test]
fn a_publish_resumed_with_its_merge_of_the_base_amended_on_the_run_s_branch_alone_says_how_to_publish_it() {
    publish_resumed_with_its_commit_amended(true);
}

/// A publish resumed with a merge of two commits amended goes on after the command of its error that begins with way,
/// "git reset" or "git push". reset: whether origin's branch was reset to below both commits.
fn publish_resumed_with_a_merge_of_two_commits_amended(reset: bool, way: &str) {
    let (repo, state, branch, below) = pushed_alone();
    repo.git(&["switch", "--quiet", "-c", "side"]);
    commit(&repo.path, "side.txt");
    repo.git(&["switch", "--quiet", &branch]);
    commit(&repo.path, "more.txt");
    git(&repo.path, &["merge", "--quiet", "--no-edit", "side"]);
    let state = run_where(&repo, state, vec![], "", false).state;
    let merge = at_origin(&repo.path, &branch);
    assert_eq!((state.published_commit.as_ref(), &merge), (Some(&merge), &git(&repo.path, &["rev-parse", "HEAD"])));
    if reset {
        reset_origin(&repo.path, &branch, &below);
    }
    git(&repo.path, &["commit", "--quiet", "--amend", "-m", "reworded"]);
    let amended = git(&repo.path, &["rev-parse", "HEAD"]);
    let left = if reset { &below } else { &merge };

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    assert!(e.contains("The run's own "), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), *left);
    follow(&e, way);
    assert_opened(&run(&repo, ended.state, vec![], ""));
    let want = if way == "git reset" { left } else { &amended };
    assert_eq!(at_origin(&repo.path, &branch), *want);
}

#[test]
fn a_publish_resumed_with_a_merge_of_two_commits_amended_goes_on_after_the_reset_its_error_names() {
    publish_resumed_with_a_merge_of_two_commits_amended(false, "git reset");
}

#[test]
fn a_publish_resumed_with_a_merge_of_two_commits_amended_goes_on_after_the_push_its_error_names() {
    publish_resumed_with_a_merge_of_two_commits_amended(false, "git push");
}

#[test]
fn a_publish_resumed_with_a_merge_amended_where_origin_s_branch_was_reset_goes_on_after_the_reset_its_error_names() {
    publish_resumed_with_a_merge_of_two_commits_amended(true, "git reset");
}

#[test]
fn a_publish_resumed_with_a_merge_amended_where_origin_s_branch_was_reset_goes_on_after_the_push_its_error_names() {
    publish_resumed_with_a_merge_of_two_commits_amended(true, "git push");
}

/// Delete the base branch of the origin of the project at cwd, which a push may not do to the branch its HEAD names.
fn delete_base(cwd: &str) {
    let origin = git(cwd, &["remote", "get-url", "origin"]);
    git(&origin, &["update-ref", "-d", "refs/heads/main"]);
}

#[test]
fn a_publish_resumed_with_no_pr_goes_on_from_a_commit_on_top_though_the_base_branch_is_gone() {
    let (repo, state, branch, _) = pushed_alone();
    let theirs = someone_pushes(&repo.path, &branch);
    delete_base(&repo.path);
    git(&repo.path, &["pull", "--quiet", "--ff-only", "origin", &branch]);
    commit(&repo.path, "more.txt");

    let ended = run(&repo, RunState { push_only: Some(PushOnly::Asked), ..state }, vec![], "");

    assert_eq!((ended.outcome, ended.state.push_only), (verdict(APPROVE), Some(PushOnly::Pushed)), "{:?}", ended.told);
    assert_eq!(files_on(&repo.path, &theirs, &at_origin(&repo.path, &branch)), ["more.txt"]);
}

#[test]
fn a_publish_resumed_with_no_pr_after_a_reset_says_where_the_branch_is_though_the_base_branch_is_gone() {
    let (repo, state, branch, below) = pushed_alone();
    commit(&repo.path, "more.txt");
    let state = run_where(&repo, state, vec![], "", false).state;
    let pushed = at_origin(&repo.path, &branch);
    for way in ["git reset", "git push"] {
        reset_origin(&repo.path, &branch, &below);
        git(&repo.path, &["switch", "--quiet", "-C", &branch, &pushed]);
        delete_base(&repo.path);

        let ended = run(&repo, RunState { push_only: Some(PushOnly::Asked), ..state.clone() }, vec![], "");

        let e = failure(ended.outcome);
        let said = format!("is no longer at {pushed}, the commit the run pushed there before: it is at {below}. ");
        assert!(e.contains(&said), "{way}: {e}");
        assert_eq!(at_origin(&repo.path, &branch), below, "{way}");
        follow(&e, way);
        let ended = run(&repo, ended.state, vec![], "");
        assert_eq!(ended.state.push_only, Some(PushOnly::Pushed), "{way}: {:?}", ended.told);
        assert_eq!(at_origin(&repo.path, &branch), if way == "git reset" { &*below } else { &*pushed }, "{way}");
    }
}

#[test]
fn a_publish_whose_worktree_has_other_urls_stops_for_them_though_origin_has_its_commit() {
    let repo = project(false);
    let script = building_by(|cwd| put(&format!("{cwd}/taken.txt"), "taken\n"));
    let state = run_where(&repo, new_run(&repo, true), script, "", false).state;
    let (tree, branch) = (state.worktree.clone().unwrap(), state.branch.clone().unwrap());
    assert_eq!(state.published_commit, Some(at_origin(&repo.path, &branch)));
    let other = format!("{}/other.git", repo.outside);
    repo.git(&["config", "extensions.worktreeConfig", "true"]);
    git(&tree, &["config", "--worktree", "remote.origin.pushurl", &other]);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    assert!(e.contains(&other) && e.contains(&tree), "{e}");
    assert_eq!((ended.state.phase.as_str(), ended.state.pr_url), ("publish", None));
    assert!(!ended.told.iter().any(|line| line.contains("though git failed")), "{:?}", ended.told);
}

#[test]
fn a_publish_resumed_where_the_clone_lost_the_commit_it_pushed_goes_on() {
    let (repo, state, branch, commit) = pushed_alone();
    reset_origin(&repo.path, &branch, &format!("{commit}~1"));
    git(&repo.path, &["commit", "--quiet", "--amend", "-m", "reworded"]);
    git(&repo.path, &["reflog", "expire", "--expire=now", "--all"]);
    git(&repo.path, &["gc", "--quiet", "--prune=now"]);
    assert!(!repo.host.has_commit(&repo.path, &commit).unwrap());

    assert_opened(&run(&repo, state, vec![], ""));

    assert_eq!(at_origin(&repo.path, &branch), git(&repo.path, &["rev-parse", &branch]));
}

/// Have the project at cwd push to its origin and then to a URL that refuses the connection, which git reports as it
/// does an origin that cannot be reached.
fn with_a_push_url_down(cwd: &str) {
    let origin = git(cwd, &["remote", "get-url", "origin"]);
    for url in [origin.as_str(), "git://127.0.0.1:1/down.git"] {
        git(cwd, &["remote", "set-url", "--add", "--push", "origin", url]);
    }
}

#[test]
fn a_first_push_that_git_fails_once_origin_has_it_counts_so_that_a_resume_does_not_bring_it_back() {
    let repo = project(false);
    with_a_push_url_down(&repo.path);
    let script = building_by(|cwd| put(&format!("{cwd}/taken.txt"), "taken\n"));

    let ended = run_where(&repo, new_run(&repo, false), script, "", false);

    let branch = ended.state.branch.clone().unwrap();
    let commit = git(&repo.path, &["rev-parse", &branch]);
    assert_eq!(
        (at_origin(&repo.path, &branch), &ended.state.published_commit),
        (commit.clone(), &Some(commit.clone()))
    );
    let said = not_everywhere(&branch, &commit);
    assert!(ended.told.iter().any(|line| line.starts_with(&said)), "{:?}", ended.told);

    let now = rewrite_branch(&repo.path, &branch, Rewrite::ToAnAncestor);
    let e = failure(run(&repo, ended.state, vec![], "").outcome);
    assert!(e.contains(&format!("it is at {now}. The run's own still has commits that were taken off")), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), now);
}

#[test]
fn a_round_s_push_goes_through_where_another_push_url_is_down() {
    in_round_1_played_by(vec![fixing(1)], BRANCH, |p, wf, head, told| {
        with_a_push_url_down(&p.repo.path);
        wf.state.origin_urls = p.repo.host.origin_urls(&p.repo.path).unwrap();

        wf.fix_round(URL, &[]).unwrap();

        let pushed = p.branch_commits().1.unwrap();
        assert_eq!(files_on(&p.repo.path, head, &pushed), ["fixed.txt"]);
        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())));
        let lines = told.lines();
        assert!(lines.iter().any(|line| line.starts_with(&not_everywhere(BRANCH, &pushed))), "{lines:?}");
    });
}

/// Have the project at cwd run the shell command before it pushes, once.
fn before_pushing(cwd: &str, command: &str) {
    let hook = format!("{cwd}/.git/hooks/pre-push");
    put(&hook, &format!("#!/bin/sh\nrm '{hook}'\n{command}\n"));
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

#[test]
fn a_resumed_publish_whose_branch_is_reset_just_before_its_push_is_refused_and_says_to_resume() {
    let (repo, state, branch, commit) = pushed_alone();
    let base = git(&repo.path, &["rev-parse", &format!("{commit}~1")]);
    self::commit(&repo.path, "more.txt");
    let origin = git(&repo.path, &["remote", "get-url", "origin"]);
    let reset = format!("env -u GIT_DIR git -C '{origin}' update-ref refs/heads/{branch} {base}");
    before_pushing(&repo.path, &reset);

    let ended = run(&repo, state, vec![], "");

    let e = failure(ended.outcome);
    let said = format!("is no longer at {commit}, the commit to push over: it is at {base}. Resume the run: ");
    assert!(e.contains(&said), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), base);
    // As the error says.
    let e = failure(run(&repo, ended.state, vec![], "").outcome);
    assert!(e.contains(&format!("it is at {base}. The run's own still has commits that were taken off")), "{e}");
}

#[test]
fn a_push_a_mirror_refuses_counts_by_the_commit_pushed_though_the_branch_moved_meanwhile() {
    let (repo, mut state, branch, commit) = pushed_alone();
    mirrored(&repo.path, &branch, &git(&repo.path, &["rev-parse", &format!("{commit}~1")]));
    state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    self::commit(&repo.path, "more.txt");
    let pushed = git(&repo.path, &["rev-parse", "HEAD"]);
    let later = git(&repo.path, &["commit-tree", "-p", "HEAD", "-m", "later", "HEAD^{tree}"]);
    before_pushing(&repo.path, &format!("git update-ref refs/heads/{branch} {later}"));

    let ended = run(&repo, state, vec![], "");

    assert_opened(&ended);
    assert_eq!((at_origin(&repo.path, &branch), ended.state.published_commit), (pushed.clone(), Some(pushed.clone())));
    let said = format!("{branch} moved to {later} during the push, which published {pushed}: ");
    assert!(ended.told.iter().any(|line| line.starts_with(&said)), "{:?}", ended.told);
}

/// A publish resumed with origin's branch untouched pushes what is new and opens the pull request. more: whether the
/// run's branch got another commit since; behind: whether a mirror of origin's lost the branch's.
fn publish_resumed_with_origin_s_branch_untouched(more: bool, behind: bool) {
    let (repo, mut state, branch, commit) = pushed_alone();
    if behind {
        mirrored(&repo.path, &branch, &git(&repo.path, &["rev-parse", &format!("{commit}~1")]));
        state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    }
    if more {
        self::commit(&repo.path, "more.txt");
    }

    let ended = run(&repo, state, vec![], "");

    assert_opened(&ended);
    let at = at_origin(&repo.path, &branch);
    assert_eq!((at == commit, Some(&at)), (!more, ended.state.published_commit.as_ref()));
    assert_eq!(files_on(&repo.path, &commit, &at), if more { vec!["more.txt"] } else { vec![] });
    let told = ended.told.iter().any(|line| line.starts_with(&not_everywhere(&branch, &at)));
    assert_eq!(told, behind, "{:?}", ended.told);
}

#[test]
fn a_publish_resumed_with_origin_s_branch_untouched_and_nothing_new_opens_the_pull_request() {
    publish_resumed_with_origin_s_branch_untouched(false, false);
}

#[test]
fn a_publish_resumed_with_origin_s_branch_untouched_pushes_what_is_new_and_opens_the_pull_request() {
    publish_resumed_with_origin_s_branch_untouched(true, false);
}

#[test]
fn a_publish_resumed_with_origin_s_branch_untouched_pushes_what_is_new_though_a_mirror_is_behind() {
    publish_resumed_with_origin_s_branch_untouched(true, true);
}
