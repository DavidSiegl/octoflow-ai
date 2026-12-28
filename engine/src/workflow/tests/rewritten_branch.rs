//! A fix round whose pull request's branch was rewritten on origin meanwhile, on real git: its push is refused, a
//! resume drops the round, and the next one works from origin's head; as does the run's first round, where the branch
//! was rewritten since publish. And a publish resumed before its pull request was open, whose branch was rewritten.
//!
//! Not here: the round's own push refused for a secret below its head (published_history.rs); a dropped round's
//! worktree and branch where origin's was not rewritten (run_end_worktree.rs, watch.rs).

use super::left_off_branch::{commit, git};
use super::published_history::{building_by, new_run, project, run, run_where, Ended};
use super::pull_request::BRANCH;
use super::run_end_worktree::{Project, URL};
use super::watch::round;
use super::*;
use crate::host::tests::{put, Repo};
use crate::state::{FixEnd, WatchFix};
use crate::workflow::Workflow;
use std::cell::RefCell;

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

#[test]
fn the_first_round_works_from_a_branch_rewritten_since_the_run_published_it() {
    for how in [Rewrite::Diverged, Rewrite::ToAnAncestor] {
        let (repo, state, branch, commit) = published();
        assert_eq!(state.published_commit.as_ref(), Some(&commit));
        let rewritten = rewrite_branch(&repo.path, &branch, how);

        let ended = run(&repo, state, vec![("build", vec![fixing(1)])], &rewritten);

        let pushed = git(&repo.path, &["ls-remote", "origin", &format!("refs/heads/{branch}")]);
        let pushed = pushed.split_whitespace().next().unwrap();
        assert_eq!(ended.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.into())), "{how:?}: {:?}", ended.told);
        assert_eq!(files_on(&repo.path, &rewritten, pushed), ["fixed.txt"], "{how:?}");
        assert!(ended.told.contains(&moved(&branch, &commit, &rewritten)), "{how:?}: {:?}", ended.told);
    }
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

#[test]
fn a_round_during_which_origin_s_branch_changed_pushes_nothing_and_a_resume_goes_on_from_there() {
    // Each changes BRANCH at the origin of the project at the path given, and returns its commit after that.
    type Change = fn(&str) -> String;
    let changes: [(&str, Change); 3] = [
        ("reset", |cwd| rewrite_branch(cwd, BRANCH, Rewrite::ToAnAncestor)),
        ("amended", |cwd| rewrite_branch(cwd, BRANCH, Rewrite::Diverged)),
        ("pushed to", |cwd| someone_pushes(cwd, BRANCH)),
    ];
    for (case, change) in changes {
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
            assert!(e.contains(&said) && e.contains(&format!("`git branch <name> {BRANCH}`")), "{case}: {e}");
            let (made, at_origin) = p.branch_commits();
            assert_eq!(at_origin.as_ref(), Some(&now), "{case}");
            assert_eq!(wf.state.watch_fixes[0].ended, None, "{case}");

            assert_eq!(look(wf), Ok(false), "{case}: {:?}", told.lines());

            assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Dropped), "{case}");
            let lines = told.lines();
            assert!(
                lines.contains(&format!("moved {BRANCH} back from {} to {head}", made.unwrap())),
                "{case}: {lines:?}"
            );
            assert_eq!(pushed_on(p, wf, &now), ["fixed.txt"], "{case}");
        });
    }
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

/// The log's start for a push that origin took and a mirror did not.
fn not_everywhere(branch: &str, commit: &str) -> String {
    format!("pushed {branch}: origin has it at {commit}, but not every push URL of origin's took it")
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

/// Assert that the run ended with its pull request open.
fn assert_opened(ended: &Ended) {
    assert_eq!(
        (ended.outcome.clone(), ended.state.pr_url.as_deref()),
        (verdict(APPROVE), Some(URL)),
        "{:?}",
        ended.told
    );
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_rewritten_pushes_nothing_until_the_human_settles_it() {
    for how in [Rewrite::Diverged, Rewrite::ToAnAncestor] {
        for by_origins in [true, false] {
            let case = format!("{how:?}, by origin's: {by_origins}");
            let (repo, state, branch, commit) = pushed_alone();
            let now = rewrite_branch(&repo.path, &branch, how);

            let ended = run(&repo, state, vec![], "");

            let e = failure(ended.outcome);
            let said = format!(
                "origin's {branch} is no longer at {commit}, the commit the run pushed there before: it is at {now}. "
            );
            assert!(e.contains(&said) && e.contains(&format!("`git reset --hard {now}`")), "{case}: {e}");
            assert_eq!((ended.state.phase.as_str(), &ended.state.pr_url), ("publish", &None), "{case}");
            assert_eq!(at_origin(&repo.path, &branch), now, "{case}");

            // As the error says, either way.
            if by_origins {
                git(&repo.path, &["fetch", "--quiet", "origin", &branch]);
                git(&repo.path, &["reset", "--quiet", "--hard", &now]);
            } else {
                git(&repo.path, &["push", "--quiet", "--force", "origin", &format!("{commit}:refs/heads/{branch}")]);
            }
            let ended = run(&repo, ended.state, vec![], "");
            let left_at = if by_origins { &now } else { &commit };
            assert_eq!(at_origin(&repo.path, &branch), *left_at, "{case}: {:?}", ended.told);
            // A reset to where the run began leaves it nothing to open a pull request for.
            if by_origins && how == Rewrite::ToAnAncestor {
                assert!(ended.state.nothing_to_publish, "{case}: {:?}", ended.told);
            } else {
                assert_opened(&ended);
            }
        }
    }
}

#[test]
fn a_publish_resumed_after_origin_s_branch_was_deleted_does_not_make_it_again() {
    let (repo, state, branch, commit) = pushed_alone();
    git(&repo.path, &["push", "--quiet", "origin", "--delete", &branch]);

    let e = failure(run(&repo, state, vec![], "").outcome);

    assert!(e.contains(&format!("at {commit}, the commit the run pushed there before: it is gone. ")), "{e}");
    assert_eq!(at_origin(&repo.path, &branch), "");
}

#[test]
fn a_publish_resumed_with_origin_s_branch_untouched_pushes_what_is_new_and_opens_the_pull_request() {
    // more: whether the run's branch got another commit since; behind: whether a mirror of origin's lost the branch's.
    for (more, behind) in [(false, false), (true, false), (true, true)] {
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
}
