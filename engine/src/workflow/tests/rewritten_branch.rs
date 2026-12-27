//! A fix round whose pull request's branch was rewritten on origin meanwhile, on real git: a resume drops the round, and
//! the next one works from origin's head.
//!
//! Not here: the round's own push refused for a secret below its head (published_history.rs); a dropped round's
//! worktree and branch where origin's was not rewritten (run_end_worktree.rs, watch.rs).

use super::left_off_branch::{commit, git};
use super::pull_request::BRANCH;
use super::run_end_worktree::{Project, URL};
use super::watch::round;
use super::*;
use crate::host::tests::put;
use crate::state::{FixEnd, WatchFix};
use crate::workflow::Workflow;

/// How origin's branch is rewritten.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Rewrite {
    /// Its last commit replaced by another.
    Diverged,
    /// Reset to the commit before its last one.
    ToAnAncestor,
}

/// Rewrite origin's branch from another clone, so that the project has not seen it, taking taken.txt off; returns
/// its commit after that.
fn rewrite(p: &Project, how: Rewrite) -> String {
    let theirs = format!("{}/theirs", p.repo.outside);
    let origin = git(&p.repo.path, &["remote", "get-url", "origin"]);
    git(&p.repo.path, &["clone", "--quiet", "--branch", BRANCH, &origin, &theirs]);
    git(&theirs, &["reset", "--quiet", "--hard", "HEAD~1"]);
    if how == Rewrite::Diverged {
        git(&theirs, &["config", "user.name", "t"]);
        git(&theirs, &["config", "user.email", "t@t"]);
        commit(&theirs, "instead.txt");
    }
    git(&theirs, &["push", "--quiet", "--force", "origin", BRANCH]);
    git(&theirs, &["rev-parse", "HEAD"])
}

/// The turn of fix round k that writes fixed.txt.
fn fixing(k: usize) -> Turn {
    Box::new(move |_, state, _| {
        put(&format!("{}/fixed.txt", state.work_dir()), "fixed\n");
        put(&format!("{}/watch-fix-{k}.md", state.dir()), "Fixed.\n");
        "done".to_string()
    })
}

/// Call body with the project and the Workflow of a run on branch in fix round 1, begun in its own worktree at the pull
/// request's head, which that commit is, kept.txt's and taken.txt's commits on it; round 2's turn is fixing.
fn in_round_1(branch: &str, body: impl FnOnce(&Project, &mut Workflow, &str, &Told)) {
    let p = Project::new();
    p.repo.git(&["worktree", "add", "--quiet", "-b", branch, &p.own()]);
    commit(&p.own(), "kept.txt");
    commit(&p.own(), "taken.txt");
    // The fake GitHub has the pull request at origin's BRANCH.
    p.repo.git(&["push", "--quiet", "origin", &format!("{branch}:{BRANCH}")]);
    p.repo.git(&["push", "--quiet", "origin", branch]);
    let head = p.branch_commits().1.unwrap();
    p.play(&p.repo.path, &p.own(), vec![("build", vec![fixing(2)])], |wf, told| {
        wf.state.branch = Some(branch.into());
        wf.state.watch_fixes = vec![round(&head, None)];
        // Written already, so that the round does not ask GitHub for them.
        put(&format!("{}/watch-fix-2-checks.md", wf.state.dir()), "build failed\n");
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
    assert!(p.repo.host.is_ancestor(&p.repo.path, from, pushed).unwrap());
    git(&p.repo.path, &["log", "--format=", "--name-only", &format!("{from}..{pushed}")])
        .lines()
        .map(String::from)
        .collect()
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
