//! A fix round whose role commits off the run's branch and is back on it when its turn ends, on real git: the round
//! stops with nothing pushed or answered, and once resumed it pushes the commits the human took over, or has the turn
//! taken again without those they left out.
//!
//! Not here: a round whose role ends its turn on the other branch and whose commits the human takes over
//! (run_end_worktree.rs); a worktree's HEAD log read (crate::workflow::off_branch's tests).

use super::pull_request::BRANCH;
use super::run_end_worktree::{Project, URL};
use super::watch::{asked, round};
use super::*;
use crate::host::tests::{put, read};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::state::{FixCause, FixEnd, WatchFix};
use crate::workflow::Workflow;

const FIXED: &str = "## Thread 1\nAnswer: fixed\n\nDone.\n";
const DECLINED: &str = "## Thread 1\nAnswer: declined\n\nNo.\n";

fn review() -> FixCause {
    FixCause::Review(vec!["T1".into()])
}

fn build() -> FixCause {
    FixCause::Checks(vec!["build".into()])
}

/// git args in the directory dir; what it printed, trimmed.
fn git(dir: &str, args: &[&str]) -> String {
    ProcessHost::local(&Interrupt::new()).git(dir, args).unwrap().trim().to_string()
}

/// Commit a file of that name in dir.
fn commit(dir: &str, name: &str) {
    put(&format!("{dir}/{name}"), &format!("{name}\n"));
    git(dir, &["add", name]);
    git(dir, &["commit", "--quiet", "-m", name]);
}

/// The turn of fix round 1 that does work in the round's worktree and then writes report.
fn turn(report: &'static str, work: impl Fn(&str) + 'static) -> Turn {
    Box::new(move |_, state, _| {
        work(state.work_dir());
        put(&format!("{}/watch-fix-1.md", state.dir()), report);
        "done".to_string()
    })
}

/// Call body with the project, the Workflow of a run in fix round 1 for cause, in its own worktree of BRANCH, whose
/// pushed commit the round answers, that commit, and what the run told the human; the Builder's turns are turns.
fn in_round(cause: FixCause, turns: Vec<Turn>, body: impl FnOnce(&Project, &mut Workflow, &str, &Told)) {
    let p = Project::new();
    p.repo.git(&["branch", "other"]);
    p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
    commit(&p.own(), "change.txt");
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    let head = p.branch_commits().1.unwrap();
    p.play(&p.repo.path, &p.own(), vec![("build", turns)], |wf, told| {
        wf.state.watch_fixes = vec![WatchFix { cause, ..round(&head, None) }];
        wf.state.answer_reviews = true;
        put(&format!("{}/watch-fix-1-checks.md", wf.state.dir()), "build failed\n");
        body(&p, wf, &head, told);
    });
}

/// Take the round on to its end or failure.
fn go_on(wf: &mut Workflow) -> Result<(), String> {
    wf.fix_round(URL, &[asked()]).map_err(|stopped| stopped.to_string())
}

/// Assert that the round stopped with nothing at origin but head and no thread answered.
fn assert_nothing_said(p: &Project, wf: &Workflow, head: &str) {
    assert_eq!(p.branch_commits().1.as_deref(), Some(head));
    let fix = &wf.state.watch_fixes[0];
    assert_eq!((fix.ended.clone(), fix.pushed.clone(), fix.replies.len()), (None, None, 0));
}

/// The files of the commit the round pushed that head lacks.
fn pushed_files(p: &Project, wf: &Workflow, head: &str) -> Vec<String> {
    let pushed = p.branch_commits().1.unwrap();
    assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())));
    git(&p.repo.path, &["diff", "--name-only", head, &pushed]).lines().map(str::to_string).collect()
}

/// Rounds whose role commits fixed.txt on a branch started at from and switches back, with a file more changed on the
/// run's branch when also_there says so: they stop, and push it once the human did what the error says.
fn pushes_what_was_taken_over(from: &'static str, also_there: bool) {
    for cause in [review(), build()] {
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", from]);
            commit(tree, "fixed.txt");
            git(tree, &["switch", "--quiet", BRANCH]);
            if also_there {
                put(&format!("{tree}/more.txt"), "more\n");
            }
        };
        in_round(cause.clone(), vec![turn(FIXED, work)], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();

            let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
            let fast_forward = from == BRANCH && !also_there;
            let how =
                if fast_forward { format!("`git merge --ff-only {at}`") } else { "`git cherry-pick` of each".into() };
            let told = format!(
                "fix round 1 made commits in worktree {tree} off {BRANCH}, the run's branch, so they were not pushed; \
                 with {BRANCH} checked out there, take over the commits there that {BRANCH} lacks (`git log \
                 {BRANCH}..{at}`) if they are the fix round's, by {how}, and resume the run",
                tree = p.own()
            );
            assert_eq!(error, told);
            assert_nothing_said(p, wf, head);

            if fast_forward {
                git(&p.own(), &["merge", "--quiet", "--ff-only", &at]);
            } else {
                git(&p.own(), &["cherry-pick", &at]);
            }
            go_on(wf).unwrap();

            let want: &[&str] = if also_there { &["fixed.txt", "more.txt"] } else { &["fixed.txt"] };
            assert_eq!(pushed_files(p, wf, head), want);
            assert_eq!(wf.state.watch_fixes[0].replies.len(), usize::from(cause == review()));
            assert!(wf.state.watch_fixes[0].left_out.is_empty());
        });
    }
}

#[test]
fn commits_left_on_a_branch_of_the_run_s_are_pushed_once_taken_over() {
    pushes_what_was_taken_over(BRANCH, false);
}

#[test]
fn commits_left_beside_the_run_s_branch_are_pushed_once_taken_over() {
    pushes_what_was_taken_over("other", false);
}

#[test]
fn commits_left_off_a_branch_with_changes_of_its_own_are_pushed_once_taken_over() {
    pushes_what_was_taken_over(BRANCH, true);
}

/// A review round whose first turn commits off the run's branch, which it ends on when it switches back. The human
/// checks the run's branch out, if need be, and resumes: the turn is taken again, second, told of the commit left
/// out, and the threads are answered by its report.
fn takes_its_turn_again(back: bool, second: Turn, end: impl Fn(&Project, &Workflow, &str)) {
    let work = move |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "fixed.txt");
        if back {
            git(tree, &["switch", "--quiet", BRANCH]);
        }
    };
    let prompts = seen();
    in_round(review(), vec![turn(FIXED, work), recording(second, &prompts)], |p, wf, head, told| {
        let error = go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
        assert!(error.contains(&format!("`git log {BRANCH}..{at}`")), "{error}");
        assert_nothing_said(p, wf, head);

        git(&p.own(), &["switch", "--quiet", BRANCH]);
        go_on(wf).unwrap();

        assert_eq!(prompts.borrow().len(), 1);
        assert!(prompts.borrow()[0].contains(&at), "{}", prompts.borrow()[0]);
        assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED);
        let said =
            format!("fix round 1 goes on without the commits left off {BRANCH}, {at}, and its turn is taken again");
        assert!(told.lines().contains(&said), "{:?}", told.lines());
        assert_eq!(wf.state.watch_fixes[0].replies.len(), 1);
        end(p, wf, head);
    });
}

#[test]
fn a_review_round_resumed_without_the_commits_left_out_answers_by_a_turn_taken_again() {
    for back in [true, false] {
        takes_its_turn_again(back, turn(DECLINED, |_| {}), |p, wf, head| {
            assert_eq!(p.branch_commits().1.as_deref(), Some(head), "{back}");
            assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Answered), "{back}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
        });
    }
}

#[test]
fn a_review_round_resumed_without_the_commits_left_out_pushes_what_the_turn_taken_again_changed() {
    for back in [true, false] {
        let second = turn(FIXED, |tree| put(&format!("{tree}/again.txt"), "again\n"));
        takes_its_turn_again(back, second, |p, wf, head| assert_eq!(pushed_files(p, wf, head), ["again.txt"]));
    }
}

#[test]
fn a_turn_taken_again_that_commits_off_the_branch_stops_the_round_again() {
    let off = |name: &'static str| {
        move |tree: &str| {
            git(tree, &["switch", "--quiet", "-C", name]);
            commit(tree, &format!("{name}.txt"));
            git(tree, &["switch", "--quiet", BRANCH]);
        }
    };
    in_round(review(), vec![turn(FIXED, off("one")), turn(FIXED, off("two"))], |p, wf, head, _| {
        for name in ["one", "two"] {
            let error = go_on(wf).unwrap_err();
            let at = git(&p.repo.path, &["rev-parse", name]);
            assert!(error.contains(&format!("`git log {BRANCH}..{at}`")), "{error}");
            assert_nothing_said(p, wf, head);
        }
    });
}

#[test]
fn a_round_stops_for_a_commit_left_off_the_branch_in_a_clone_whose_git_keeps_no_logs() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "fixed.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        p.repo.git(&["config", "core.logAllRefUpdates", "false"]);
        // The round makes the worktree itself.
        p.repo.git(&["worktree", "remove", &p.own()]);

        let error = go_on(wf).unwrap_err();

        assert!(error.contains(&format!("made commits in worktree {} off {BRANCH}", p.own())), "{error}");
        assert_nothing_said(p, wf, head);
    });
}

#[test]
fn a_round_goes_on_whose_role_looked_at_another_branch_or_has_its_commits_on_the_run_s_too() {
    type Work = fn(&str);
    let looked: Work = |tree| {
        git(tree, &["switch", "--quiet", "elsewhere"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        put(&format!("{tree}/one.txt"), "one.txt\n");
        put(&format!("{tree}/two.txt"), "two.txt\n");
    };
    fn two_commits(tree: &str) {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    }
    let merged: Work = |tree| {
        two_commits(tree);
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
    };
    let picked: Work = |tree| {
        two_commits(tree);
        // On another commit, so that the picked ones are not the same.
        git(tree, &["commit", "--quiet", "--allow-empty", "-m", "between"]);
        git(tree, &["cherry-pick", &format!("{BRANCH}~1..try-fix")]);
    };
    let squashed: Work = |tree| {
        two_commits(tree);
        git(tree, &["merge", "--quiet", "--squash", "try-fix"]);
    };
    for (what, work) in [("looked", looked), ("merged", merged), ("picked", picked), ("squashed", squashed)] {
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            p.repo.git(&["branch", "elsewhere"]);
            p.repo.git(&["switch", "--quiet", "elsewhere"]);
            commit(&p.repo.path, "theirs.txt");
            p.repo.git(&["switch", "--quiet", "main"]);

            go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

            assert_eq!(pushed_files(p, wf, head), ["one.txt", "two.txt"], "{what}");
        });
    }
}

#[test]
fn a_commit_made_off_the_branch_before_the_round_is_not_the_round_s() {
    in_round(build(), vec![turn("Nothing to do.\n", |_| {})], |p, wf, _, _| {
        git(&p.own(), &["switch", "--quiet", "-c", "earlier"]);
        commit(&p.own(), "earlier.txt");
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        let earlier = git(&p.repo.path, &["rev-parse", "earlier"]);
        let before = wf.off_branch_before(&p.own(), BRANCH).unwrap();
        assert_eq!(before.iter().collect::<Vec<_>>(), [&earlier]);
        wf.state.watch_fixes[0].known_off_branch = before;

        go_on(wf).unwrap();

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::ChangedNothing));
    });
}

#[test]
fn a_worktree_not_made_yet_has_no_commit_from_before_the_round() {
    in_round(build(), vec![], |p, wf, _, _| {
        assert!(wf.off_branch_before(&format!("{}/none", p.repo.outside), BRANCH).unwrap().is_empty());
    });
}

#[test]
fn the_round_s_answers_to_the_gate_are_owed_again_with_its_report_and_judged_anew() {
    // Quality round 3 judged, and not judged yet.
    for (judged, before) in [(true, 3), (false, 2)] {
        in_round(build(), vec![], |p, wf, _, _| {
            let dir = wf.state.dir();
            git(&p.own(), &["switch", "--quiet", "-c", "try-fix"]);
            commit(&p.own(), "fixed.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            for name in ["watch-fix-1", "watch-fix-1-1", "watch-fix-1-2"] {
                put(&format!("{dir}/{name}.md"), name);
            }
            wf.state.quality_round = 3;
            wf.state.watch_fixes[0].quality_round_before = 1;
            wf.state.watch_fixes[0].left_out = [at.clone()].into();
            (wf.state.prompted, wf.state.retried) = (Some("watch-fix-1-2.md".into()), vec!["watch-fix-1.md".into()]);
            if judged {
                put(&wf.state.quality_path(1, 3), "GATE: OK\n");
            }

            wf.settle_left_out(1, &p.own(), BRANCH).unwrap();

            for name in ["watch-fix-1", "watch-fix-1-1", "watch-fix-1-2"] {
                assert!(!std::path::Path::new(&format!("{dir}/{name}.md")).exists(), "{name}");
                assert_eq!(read(&format!("{dir}/{name}.left-out.md")), name);
            }
            let fix = &wf.state.watch_fixes[0];
            assert_eq!((fix.quality_round_before, fix.left_out.len()), (before, 0));
            assert_eq!(fix.known_off_branch, [at].into());
            assert_eq!((wf.state.prompted.clone(), wf.state.retried.len()), (None, 0));
        });
    }
}
