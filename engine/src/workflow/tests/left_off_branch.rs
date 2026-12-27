//! A fix round whose role commits off the run's branch and is back on it when its turn ends, or commits on that branch
//! and ends its turn with it gone, on real git: the round stops with nothing pushed or answered, and once resumed it
//! pushes the commits the human took over, or has the turn taken again without those they left out.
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
use crate::state::{Blocked, FixCause, FixEnd, LeftOut, WatchFix};
use crate::workflow::Workflow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub(super) const FIXED: &str = "## Thread 1\nAnswer: fixed\n\nDone.\n";
pub(super) const DECLINED: &str = "## Thread 1\nAnswer: declined\n\nNo.\n";

pub(super) fn review() -> FixCause {
    FixCause::Review(vec!["T1".into()])
}

fn build() -> FixCause {
    FixCause::Checks(vec!["build".into()])
}

/// git args in the directory dir; what it printed, trimmed.
pub(super) fn git(dir: &str, args: &[&str]) -> String {
    ProcessHost::local(&Interrupt::new()).git(dir, args).unwrap().trim().to_string()
}

/// Commit a file of that name in dir.
pub(super) fn commit(dir: &str, name: &str) {
    put(&format!("{dir}/{name}"), &format!("{name}\n"));
    git(dir, &["add", name]);
    git(dir, &["commit", "--quiet", "-m", name]);
}

/// Cherry-pick commits, as git takes them, in dir by another committer: picked on its own parent in the second it was
/// made in, a commit would else be made again as the very same one.
fn pick_anew(dir: &str, commits: &str) {
    git(dir, &["-c", "user.name=role", "cherry-pick", commits]);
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
pub(super) fn in_round(cause: FixCause, turns: Vec<Turn>, body: impl FnOnce(&Project, &mut Workflow, &str, &Told)) {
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
pub(super) fn go_on(wf: &mut Workflow) -> Result<(), String> {
    wf.fix_round(URL, &[asked()]).map_err(|stopped| stopped.to_string())
}

/// Assert that the round stopped with nothing at origin but head and no thread answered.
pub(super) fn assert_nothing_said(p: &Project, wf: &Workflow, head: &str) {
    assert_eq!(p.branch_commits().1.as_deref(), Some(head));
    let fix = &wf.state.watch_fixes[0];
    assert_eq!((fix.ended.clone(), fix.pushed.clone(), fix.replies.len()), (None, None, 0));
}

/// Assert that the round ended with its thread answered as DECLINED does and nothing at origin but head.
fn assert_nothing_pushed_but_answered(p: &Project, wf: &Workflow, head: &str) {
    assert_eq!(p.branch_commits().1.as_deref(), Some(head));
    assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Answered));
    assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
}

/// The files of the commit the round pushed that head lacks.
pub(super) fn pushed_files(p: &Project, wf: &Workflow, head: &str) -> Vec<String> {
    let pushed = p.branch_commits().1.unwrap();
    assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(pushed.clone())));
    git(&p.repo.path, &["diff", "--name-only", head, &pushed]).lines().map(str::to_string).collect()
}

/// WatchFix::left_out for a round that made commit and told the human of it, with the run's branch where it is now.
fn told_of(p: &Project, commit: &str) -> Option<LeftOut> {
    Some(LeftOut {
        commits: [commit.to_string()].into(),
        made: [commit.to_string()].into(),
        unnamed: BTreeMap::new(),
        alike: BTreeSet::new(),
        branch_at: p.branch_commits().0.unwrap(),
    })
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
            assert_eq!(wf.state.watch_fixes[0].left_out, None);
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

/// What the human does, but for taking the commits over, before the resume of a round that left some off the branch.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaves {
    /// Nothing: the role switched back itself.
    AsItIs,
    /// Checks the run's branch out.
    SwitchesBack,
    /// Makes the run's branch, which the role gave another name, again as the error says, and checks it out.
    MakesTheBranchAgain,
    /// Removes the round's worktree, HEAD's log with it.
    RemovesTheWorktree,
}

const LEAVES: [Leaves; 4] =
    [Leaves::AsItIs, Leaves::SwitchesBack, Leaves::MakesTheBranchAgain, Leaves::RemovesTheWorktree];

/// A review round whose first turn commits off the run's branch. The human does as leaves says and resumes: the turn is
/// taken again, second, told of the commit left out, and the threads are answered by its report.
fn takes_its_turn_again(leaves: Leaves, second: Turn, end: impl Fn(&Project, &Workflow, &str)) {
    let work = move |tree: &str| {
        if leaves == Leaves::MakesTheBranchAgain {
            git(tree, &["branch", "-m", "try-fix"]);
        } else {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        }
        commit(tree, "fixed.txt");
        if matches!(leaves, Leaves::AsItIs | Leaves::RemovesTheWorktree) {
            git(tree, &["switch", "--quiet", BRANCH]);
        }
    };
    let prompts = seen();
    in_round(review(), vec![turn(FIXED, work), recording(second, &prompts)], |p, wf, head, told| {
        let error = go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
        assert!(error.contains(&format!("`git log {BRANCH}..{at}`")), "{error}");
        assert_nothing_said(p, wf, head);

        match leaves {
            Leaves::AsItIs => {}
            Leaves::SwitchesBack => drop(git(&p.own(), &["switch", "--quiet", BRANCH])),
            Leaves::MakesTheBranchAgain => {
                assert!(error.contains(&format!("again by `git branch {BRANCH} {head}`")), "{error}");
                git(&p.repo.path, &["branch", BRANCH, head]);
                git(&p.own(), &["switch", "--quiet", BRANCH]);
            }
            Leaves::RemovesTheWorktree => drop(p.repo.git(&["worktree", "remove", "--force", &p.own()])),
        }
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
    for leaves in LEAVES {
        takes_its_turn_again(leaves, turn(DECLINED, |_| {}), |p, wf, head| {
            assert_eq!(p.branch_commits().1.as_deref(), Some(head), "{leaves:?}");
            assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Answered), "{leaves:?}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
        });
    }
}

#[test]
fn a_review_round_resumed_without_the_commits_left_out_pushes_what_the_turn_taken_again_changed() {
    for leaves in LEAVES {
        let second = turn(FIXED, |tree| put(&format!("{tree}/again.txt"), "again\n"));
        takes_its_turn_again(leaves, second, |p, wf, head| assert_eq!(pushed_files(p, wf, head), ["again.txt"]));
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
    // In a worktree the round makes itself, and in one that is there, made as an error of the run says.
    for there in [false, true] {
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            p.repo.git(&["config", "core.logAllRefUpdates", "false"]);
            p.repo.git(&["worktree", "remove", &p.own()]);
            if there {
                p.repo.git(&["worktree", "add", "--quiet", &p.own(), BRANCH]);
            }

            let error = go_on(wf).unwrap_err();

            let said = format!("made commits in worktree {} off {BRANCH}", p.own());
            assert!(error.contains(&said), "{there} {error}");
            assert_nothing_said(p, wf, head);
        });
    }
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
        wf.state.watch_fixes.clear();

        // The look finds the check failed, and opens the round.
        assert!(!wf.look(URL, "main").map_err(|stopped| stopped.to_string()).unwrap());

        assert_eq!(wf.state.watch_fixes[0].made_before, Some([earlier].into()));
        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::ChangedNothing));
    });
}

#[test]
fn a_round_in_a_worktree_it_makes_has_no_commit_from_before_it() {
    in_round(review(), vec![turn(DECLINED, |_| {})], |p, wf, _, _| {
        p.repo.git(&["worktree", "remove", "--force", &p.own()]);
        wf.state.watch_fixes[0].made_before = None;

        go_on(wf).unwrap();

        assert_eq!(wf.state.watch_fixes[0].made_before, Some(BTreeSet::new()));
    });
}

#[test]
fn the_round_s_answers_to_the_gate_are_owed_again_with_its_report_and_judged_anew() {
    // Quality round 3 judged, and not judged yet.
    for (judged, before) in [(3, 3), (2, 2)] {
        in_round(build(), vec![], |p, wf, _, _| {
            let dir = wf.state.dir();
            git(&p.own(), &["switch", "--quiet", "-c", "try-fix"]);
            commit(&p.own(), "fixed.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            for name in ["watch-fix-1", "watch-fix-1-1", "watch-fix-1-2"] {
                put(&format!("{dir}/{name}.md"), name);
            }
            (wf.state.round, wf.state.quality_round) = (1, 3);
            wf.state.watch_fixes[0].quality_round_before = 1;
            wf.state.watch_fixes[0].left_out = told_of(p, &at);
            (wf.state.prompted, wf.state.retried) = (Some("watch-fix-1-2.md".into()), vec!["watch-fix-1.md".into()]);
            for q in 1..=judged {
                put(&wf.state.quality_path(1, q), "GATE: OK\n");
            }

            wf.settle_left_out(&p.own(), BRANCH).unwrap();

            for name in ["watch-fix-1", "watch-fix-1-1", "watch-fix-1-2"] {
                assert!(!std::path::Path::new(&format!("{dir}/{name}.md")).exists(), "{name}");
                assert_eq!(read(&format!("{dir}/{name}.left-out.md")), name);
            }
            let fix = &wf.state.watch_fixes[0];
            assert_eq!((fix.quality_round_before, fix.left_out.clone()), (before, None));
            assert_eq!((&fix.went_without, fix.known_off_branch.len()), (&[at].into(), 0));
            assert_eq!((wf.state.prompted.clone(), wf.state.retried.len()), (None, 0));
        });
    }
}

/// Commit text as a.txt in dir, with that text as the message's subject.
fn change(dir: &str, text: &str) {
    put(&format!("{dir}/a.txt"), &format!("{text}\n"));
    git(dir, &["commit", "--quiet", "--all", "-m", text]);
}

/// Cherry-pick commit in dir, where it conflicts in a.txt, which is resolved to text.
fn pick_resolving(dir: &str, commit: &str, text: &str) {
    let picked = ProcessHost::local(&Interrupt::new()).git(dir, &["cherry-pick", commit]);
    assert!(picked.is_err(), "no conflict");
    put(&format!("{dir}/a.txt"), &format!("{text}\n"));
    git(dir, &["add", "a.txt"]);
    // It prints the subject, which need not be text.
    let go_on = ["-c", "core.editor=true", "cherry-pick", "--continue"];
    ProcessHost::local(&Interrupt::new()).git_verbatim(dir, &go_on).unwrap();
}

#[test]
fn commits_taken_over_with_a_conflict_resolved_are_pushed_with_the_round_s_report() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        change(tree, "one");
        change(tree, "two");
        git(tree, &["switch", "--quiet", BRANCH]);
        put(&format!("{tree}/a.txt"), "beside\n");
    };
    // Both commits, and only the first, the second being left out then.
    for both in [true, false] {
        let again = seen();
        let second = recording(turn(DECLINED, |_| {}), &again);
        in_round(review(), vec![turn(FIXED, work), second], |p, wf, head, _| {
            go_on(wf).unwrap_err();
            pick_resolving(&p.own(), "try-fix~1", "beside and one");
            if both {
                pick_resolving(&p.own(), "try-fix", "beside, one and two");
            }

            go_on(wf).unwrap();

            assert_eq!(pushed_files(p, wf, head), ["a.txt"], "{both}");
            assert_eq!(again.borrow().len(), usize::from(!both));
            let report = read(&format!("{}/watch-fix-1.md", wf.state.dir()));
            assert_eq!(report, if both { FIXED } else { DECLINED });
        });
    }
}

#[test]
fn a_round_that_ended_its_turn_on_a_branch_it_only_looked_at_keeps_its_report() {
    let work = |tree: &str| {
        put(&format!("{tree}/fixed.txt"), "fixed\n");
        git(tree, &["switch", "--quiet", "--detach", "main"]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");

        let error = go_on(wf).unwrap_err();

        let told = format!(
            "worktree {} is not on {BRANCH}, the run's branch; check {BRANCH} out there and resume the run",
            p.own()
        );
        assert_eq!(error, told);
        assert_nothing_said(p, wf, head);

        git(&p.own(), &["switch", "--quiet", BRANCH]);
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["fixed.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

/// A conflict round whose role resolves a.txt, commits the merge and then more.txt off the run's branch. Call body with
/// it as in_round does, and with the prompts of its second turn, which makes again.txt.
fn in_conflict_round(body: impl Fn(&Project, &mut Workflow, &str, &RefCell<Vec<String>>)) {
    let work = |tree: &str| {
        put(&format!("{tree}/a.txt"), "both\n");
        git(tree, &["commit", "--quiet", "--all", "-m", "merged"]);
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "more.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    let again = seen();
    let second = recording(turn("Again.\n", |tree| put(&format!("{tree}/again.txt"), "again\n")), &again);
    let cause = FixCause::Conflict(vec!["a.txt".into()]);
    in_round(cause, vec![turn("Merged.\n", work), second], |p, wf, _, _| {
        change(&p.own(), "the change");
        p.repo.git(&["push", "--quiet", "origin", BRANCH]);
        change(&p.repo.path, "theirs");
        p.repo.git(&["push", "--quiet", "origin", "main"]);
        let head = p.branch_commits().1.unwrap();
        wf.state.watch_fixes[0].head = head.clone();
        body(p, wf, &head, &again);
    });
}

#[test]
fn a_conflict_round_resumed_without_the_commits_left_out_takes_its_turn_again_on_the_merge() {
    in_conflict_round(|p, wf, head, again| {
        let error = go_on(wf).unwrap_err();
        assert!(error.contains("fix round 1 made commits in worktree"), "{error}");
        assert_nothing_said(p, wf, head);

        go_on(wf).unwrap();

        assert_eq!(again.borrow().len(), 1);
        assert_eq!(pushed_files(p, wf, head), ["a.txt", "again.txt"]);
        let main = git(&p.repo.path, &["rev-parse", "main"]);
        assert!(p.repo.host.is_ancestor(&p.repo.path, &main, &p.branch_commits().1.unwrap()).unwrap());
    });
}

#[test]
fn a_conflict_round_s_commits_taken_over_are_pushed_with_the_merge_and_no_turn_more() {
    in_conflict_round(|p, wf, head, again| {
        go_on(wf).unwrap_err();
        git(&p.own(), &["merge", "--quiet", "--ff-only", "try-fix"]);

        go_on(wf).unwrap();

        assert_eq!(again.borrow().len(), 0);
        assert_eq!(pushed_files(p, wf, head), ["a.txt", "more.txt"]);
    });
}

#[test]
fn commits_taken_over_are_judged_by_the_gate_with_the_round_s_reports_kept() {
    // The round's quality rounds are those after 1. The first is answered; the second, where judged, is not.
    for judged in [3, 2, 1] {
        in_round(build(), vec![], |p, wf, _, _| {
            let dir = wf.state.dir();
            git(&p.own(), &["switch", "--quiet", "-c", "try-fix"]);
            commit(&p.own(), "fixed.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            (wf.state.round, wf.state.quality_round) = (1, judged);
            wf.state.watch_fixes[0].quality_round_before = 1;
            let told = told_of(p, &at);
            let reports: &[&str] = if judged > 1 { &["watch-fix-1", "watch-fix-1-1"] } else { &["watch-fix-1"] };
            for name in reports {
                put(&format!("{dir}/{name}.md"), name);
            }
            for q in 1..=judged {
                put(&wf.state.quality_path(1, q), "GATE: OK\n");
            }
            git(&p.own(), &["merge", "--quiet", "--ff-only", "try-fix"]);

            // Done again too, as after an engine that died before it saved.
            for _ in 0..2 {
                wf.state.watch_fixes[0].left_out = told.clone();

                wf.settle_left_out(&p.own(), BRANCH).unwrap();

                let written = |q| std::path::Path::new(&wf.state.quality_path(1, q)).exists();
                assert_eq!([1, 2, 3].map(written), [true, judged > 1, false], "{judged}");
                assert_eq!(wf.state.watch_fixes[0].quality_round_before, 1);
                for name in reports {
                    assert_eq!(read(&format!("{dir}/{name}.md")), *name);
                }
            }
        });
    }
}

#[test]
fn a_commit_taken_over_off_a_branch_with_others_that_are_not_the_round_s_is_pushed_with_its_report() {
    let work = |from: &'static str| {
        move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", from]);
            commit(tree, "fixed.txt");
            git(tree, &["switch", "--quiet", BRANCH]);
        }
    };
    // Off a main that moved on, and off a branch committed to in the worktree before the round.
    for from in ["main", "earlier"] {
        for removed in [false, true] {
            in_round(review(), vec![turn(FIXED, work(from))], |p, wf, head, _| {
                p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");
                git(&p.own(), &["switch", "--quiet", "-c", "earlier"]);
                commit(&p.own(), "earlier.txt");
                git(&p.own(), &["switch", "--quiet", BRANCH]);
                wf.state.watch_fixes[0].made_before = None;
                go_on(wf).unwrap_err();
                git(&p.own(), &["cherry-pick", "try-fix"]);
                if removed {
                    p.repo.git(&["worktree", "remove", "--force", &p.own()]);
                }

                go_on(wf).unwrap();

                assert_eq!(pushed_files(p, wf, head), ["fixed.txt"], "{from} {removed}");
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
            });
        }
    }
}

#[test]
fn a_commit_whose_subject_or_author_is_not_in_utf_8_is_told_of_and_pushed_once_taken_over() {
    for (encoding, subject) in [("ISO-8859-1", "ge\u{e4}ndert".as_bytes()), ("UTF-8", b"no text: \xff")] {
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            put(&format!("{tree}/a.txt"), "fixed\n");
            std::fs::write(format!("{tree}/.env"), subject).unwrap();
            git(tree, &["-c", "user.name=Ren\u{e9}", "commit", "--quiet", "--all", "-F", ".env"]);
            git(tree, &["switch", "--quiet", BRANCH]);
            put(&format!("{tree}/a.txt"), "beside\n");
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            p.repo.git(&["config", "i18n.logOutputEncoding", encoding]);
            let error = go_on(wf).unwrap_err();
            assert!(error.contains("fix round 1 made commits in worktree"), "{error}");
            pick_resolving(&p.own(), "try-fix", "beside and fixed");

            go_on(wf).unwrap();

            assert_eq!(pushed_files(p, wf, head), ["a.txt"], "{encoding}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
        });
    }
}

#[test]
fn a_commit_left_out_is_asked_for_again_with_one_the_turn_taken_again_made_on_it() {
    let first = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    let second = |tree: &str| {
        git(tree, &["switch", "--quiet", "try-fix"]);
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    // Taken over then: the new commit alone, or both; the first resume in the same worktree, or with it removed.
    for (both, removed) in [(false, false), (false, true), (true, false), (true, true)] {
        let again = seen();
        let third = recording(turn(DECLINED, |_| {}), &again);
        in_round(review(), vec![turn(FIXED, first), turn(FIXED, second), third], |p, wf, head, _| {
            go_on(wf).unwrap_err();
            if removed {
                p.repo.git(&["worktree", "remove", "--force", &p.own()]);
            }
            let error = go_on(wf).unwrap_err();
            assert!(error.contains("fix round 1 made commits in worktree"), "{error}");
            assert_nothing_said(p, wf, head);
            git(&p.own(), &["cherry-pick", if both { "try-fix~2..try-fix" } else { "try-fix" }]);

            go_on(wf).unwrap();

            let case = format!("{both} {removed}");
            let want: &[&str] = if both { &["one.txt", "two.txt"] } else { &["two.txt"] };
            assert_eq!(pushed_files(p, wf, head), want, "{case}");
            assert_eq!(again.borrow().len(), usize::from(!both), "{case}");
            let report = read(&format!("{}/watch-fix-1.md", wf.state.dir()));
            assert_eq!(report, if both { FIXED } else { DECLINED }, "{case}");
        });
    }
}

#[test]
fn a_turn_taken_again_that_only_looks_at_the_commits_left_out_does_not_stop_the_round() {
    let first = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    let second = |tree: &str| {
        git(tree, &["switch", "--quiet", "try-fix"]);
        git(tree, &["switch", "--quiet", "--detach", "try-fix~1"]);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, first), turn(DECLINED, second)], |_, wf, _, _| {
        go_on(wf).unwrap_err();

        go_on(wf).unwrap();

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::Answered));
    });
}

/// How a role that is on the run's branch ends its turn elsewhere with that branch gone: the git commands it runs.
const GONE: [(&str, &[&[&str]]); 5] = [
    ("deleted, HEAD detached", &[&["switch", "--quiet", "--detach", "main"], &["branch", "--quiet", "-D", BRANCH]]),
    ("deleted, on another", &[&["switch", "--quiet", "other"], &["branch", "--quiet", "-D", BRANCH]]),
    ("renamed from another", &[&["switch", "--quiet", "other"], &["branch", "-m", BRANCH, "try-fix"]]),
    ("left by a rebase of another", &[&["rebase", "--quiet", "main", "other"], &["branch", "--quiet", "-D", BRANCH]]),
    (
        "left by a rebase of another that replays",
        &[&["rebase", "--quiet", "--force-rebase", "main", "other"], &["branch", "--quiet", "-D", BRANCH]],
    ),
];

fn run_all(tree: &str, commands: &[&[&str]]) {
    for command in commands {
        git(tree, command);
    }
}

/// The error of a round that answers head, with the run's branch gone: take_over is what it says between checking the
/// branch out and resuming.
fn gone(p: &Project, head: &str, take_over: &str) -> String {
    format!(
        "worktree {} is not on {BRANCH}, the run's branch; make {BRANCH}, which is gone, again by `git branch {BRANCH} \
         {head}`, check {BRANCH} out there{take_over} and resume the run",
        p.own()
    )
}

/// What an error says of taking over the commits up to at, which has the run's branch as an ancestor.
fn forward_to(at: &str) -> String {
    format!(
        ", take over the commits there that {BRANCH} lacks (`git log {BRANCH}..{at}`) if they are the fix round's, by \
         `git merge --ff-only {at}`,"
    )
}

/// Make the run's branch again at head and check it out, as the error of gone says.
fn make_again(p: &Project, head: &str) {
    git(&p.repo.path, &["branch", BRANCH, head]);
    git(&p.own(), &["switch", "--quiet", BRANCH]);
}

/// Rounds for a review and for a checks round, each way of GONE, whose role commits one.txt and two.txt on the run's
/// branch first: each stops naming the last commit. Call body with the round, that commit and the prompts of the
/// second turn, which changes again.txt; a panic's message has the case.
fn with_the_branch_gone(body: impl Fn(&Project, &mut Workflow, &str, &str, &RefCell<Vec<String>>)) {
    for cause in [review(), build()] {
        for (what, commands) in GONE {
            println!("{cause:?}, {what}");
            let made = Rc::new(RefCell::new(String::new()));
            let last = Rc::clone(&made);
            let work = move |tree: &str| {
                commit(tree, "one.txt");
                commit(tree, "two.txt");
                *last.borrow_mut() = git(tree, &["rev-parse", "HEAD"]);
                run_all(tree, commands);
            };
            let again = seen();
            let second = recording(turn(FIXED, |tree| put(&format!("{tree}/again.txt"), "again\n")), &again);
            in_round(cause.clone(), vec![turn(FIXED, work), second], |p, wf, head, _| {
                let error = go_on(wf).unwrap_err();

                let at = made.borrow().clone();
                assert_eq!(error, gone(p, head, &forward_to(&at)));
                assert_nothing_said(p, wf, head);
                body(p, wf, head, &at, &again);
            });
        }
    }
}

/// How many replies a round that ended posted, by its cause.
fn replies_due(wf: &Workflow) -> usize {
    usize::from(matches!(wf.state.watch_fixes[0].cause, FixCause::Review(_)))
}

#[test]
fn commits_made_on_a_run_s_branch_that_is_gone_are_pushed_once_taken_over() {
    with_the_branch_gone(|p, wf, head, at, again| {
        make_again(p, head);
        git(&p.own(), &["merge", "--quiet", "--ff-only", at]);

        go_on(wf).unwrap();

        assert_eq!(p.branch_commits().1.as_deref(), Some(at));
        assert_eq!(pushed_files(p, wf, head), ["one.txt", "two.txt"]);
        assert_eq!(wf.state.watch_fixes[0].replies.len(), replies_due(wf));
        assert_eq!(again.borrow().len(), 0);
    });
}

#[test]
fn a_round_whose_branch_is_only_made_again_takes_its_turn_again_and_answers_by_that() {
    with_the_branch_gone(|p, wf, head, at, again| {
        // Resumed with nothing done, it stops in the same way.
        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(at)));
        make_again(p, head);

        go_on(wf).unwrap();

        assert_eq!(again.borrow().len(), 1);
        assert!(again.borrow()[0].contains(at), "{}", again.borrow()[0]);
        assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED);
        assert_eq!(pushed_files(p, wf, head), ["again.txt"]);
        assert_eq!(wf.state.watch_fixes[0].replies.len(), replies_due(wf));
    });
}

#[test]
fn a_round_whose_branch_is_gone_with_no_commit_of_its_own_keeps_its_report() {
    for (cause, end) in [(review(), FixEnd::Answered), (build(), FixEnd::ChangedNothing)] {
        for (what, commands) in GONE {
            let work = move |tree: &str| run_all(tree, commands);
            // A second turn would find no one to take it.
            in_round(cause.clone(), vec![turn(DECLINED, work)], |p, wf, head, _| {
                assert_eq!(go_on(wf).unwrap_err(), gone(p, head, ""), "{what}");
                assert_eq!(wf.state.watch_fixes[0].left_out, None, "{what}");
                make_again(p, head);

                go_on(wf).unwrap();

                assert_eq!(wf.state.watch_fixes[0].ended, Some(end.clone()), "{what}");
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

#[test]
fn a_round_whose_branch_was_renamed_while_on_it_takes_its_turn_again() {
    for cause in [review(), build()] {
        let work = |tree: &str| {
            commit(tree, "one.txt");
            git(tree, &["branch", "-m", "try-fix"]);
        };
        let second = turn(FIXED, |tree| put(&format!("{tree}/again.txt"), "again\n"));
        in_round(cause, vec![turn(FIXED, work), second], |p, wf, head, _| {
            go_on(wf).unwrap_err();
            assert_nothing_said(p, wf, head);
            make_again(p, head);

            go_on(wf).unwrap();

            assert_eq!(pushed_files(p, wf, head), ["again.txt"]);
        });
    }
}

#[test]
fn a_commit_another_branch_has_amended_or_by_another_commit_is_not_told_of_beside_it() {
    type Work = fn(&str);
    let amended: Work = |tree| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        put(&format!("{tree}/one.txt"), "better\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
        git(tree, &["branch", "--quiet", "-D", BRANCH]);
    };
    let picked: Work = |tree| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix", &format!("{BRANCH}~1")]);
        git(tree, &["commit", "--quiet", "--allow-empty", "-m", "between"]);
        git(tree, &["cherry-pick", BRANCH]);
        git(tree, &["branch", "--quiet", "-D", BRANCH]);
    };
    for (what, work) in [("amended", amended), ("picked", picked)] {
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();

            let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
            assert_eq!(error, gone(p, head, &forward_to(&at)), "{what}");

            make_again(p, head);
            git(&p.own(), &["merge", "--quiet", "--ff-only", &at]);
            go_on(wf).unwrap();

            assert_eq!(pushed_files(p, wf, head), ["one.txt"], "{what}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{what}");
        });
    }
}

#[test]
fn a_commit_amended_on_another_branch_that_went_back_is_told_of() {
    let work = |tree: &str| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "better"]);
        git(tree, &["reset", "--quiet", "--hard", "main"]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        // The branch goes after the turn, so that the commit it was at can be read first.
        go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", BRANCH]);
        git(&p.repo.path, &["branch", "--quiet", "-D", BRANCH]);

        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&at)));
    });
}

#[test]
fn a_run_s_branch_gone_before_the_round_has_no_commits_of_the_round_s_where_the_run_saved_which_those_are() {
    // A run saved by a release that did not note them leaves it open whose they are.
    for noted in [true, false] {
        in_round(review(), vec![turn(DECLINED, |_| {})], |p, wf, head, _| {
            commit(&p.own(), "earlier.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            run_all(&p.own(), GONE[0].1);
            if noted {
                wf.state.watch_fixes[0].made_before = None;
            }

            let take_over = if noted { String::new() } else { forward_to(&at) };
            assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &take_over));

            make_again(p, head);
            go_on(wf).unwrap();
            assert_nothing_pushed_but_answered(p, wf, head);
        });
    }
}

#[test]
fn a_commit_the_run_s_branch_has_as_the_round_starts_is_told_of_once_that_is_gone() {
    in_round(review(), vec![turn(FIXED, |tree| run_all(tree, GONE[0].1))], |p, wf, head, _| {
        commit(&p.own(), "unpushed.txt");
        let at = git(&p.own(), &["rev-parse", "HEAD"]);
        wf.state.watch_fixes[0].made_before = None;

        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&at)));
    });
}

#[test]
fn a_round_resumed_with_its_turn_under_way_tells_of_the_commits_that_went_with_the_run_s_branch() {
    let file = "watch-fix-1.md".to_string();
    let blocked = Blocked { file: file.clone(), question: "Which?".into(), k: 1, unknown: Object::new() };
    // Its report is asked for again, its question waits for the human, and neither prompt nor report is there.
    for (retrying, blocked) in [(Some(file), None), (None, Some(blocked)), (None, None)] {
        let again = seen();
        let second = recording(turn(DECLINED, |_| {}), &again);
        in_round(review(), vec![second], |p, wf, head, _| {
            commit(&p.own(), "one.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            run_all(&p.own(), GONE[1].1);
            (wf.state.retrying, wf.state.blocked) = (retrying.clone(), blocked.clone());

            assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&at)));
            assert_nothing_said(p, wf, head);

            // The human answers the question by leaving it to the role again.
            wf.state.blocked = None;
            make_again(p, head);
            go_on(wf).unwrap();
            assert!(again.borrow()[0].contains(&at), "{}", again.borrow()[0]);
            assert_nothing_pushed_but_answered(p, wf, head);
        });
    }
}

#[test]
fn a_place_of_the_run_s_branch_outlasts_a_rebase_begun_where_its_name_detached_head() {
    // HEAD detached from the branch itself, and from another one with a commit made then.
    let detached: [&[&[&str]]; 2] = [
        &[&["switch", "--quiet", "--detach", BRANCH]],
        &[&["switch", "--quiet", "other"], &["switch", "--quiet", "--detach", BRANCH]],
    ];
    for (k, detach) in detached.into_iter().enumerate() {
        let work = move |tree: &str| {
            commit(tree, "one.txt");
            run_all(tree, detach);
            git(tree, &["reset", "--quiet", "--hard", "main"]);
            if k == 1 {
                commit(tree, "two.txt");
            }
            run_all(tree, GONE[3].1);
        };
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();

            let told = wf.state.watch_fixes[0].left_out.clone().unwrap().commits;
            let subjects: BTreeSet<String> =
                told.iter().map(|at| git(&p.own(), &["log", "-1", "--format=%s", at])).collect();
            let want: &[&str] = if k == 1 { &["one.txt", "two.txt"] } else { &["one.txt"] };
            assert_eq!(subjects, want.iter().map(|name| name.to_string()).collect(), "{k}");
            assert!(told.iter().all(|at| error.contains(at)), "{error}");

            make_again(p, head);
            go_on(wf).unwrap();
            assert_nothing_pushed_but_answered(p, wf, head);
        });
    }
}

#[test]
fn a_commit_made_on_no_branch_that_a_rebase_of_another_left_is_told_of() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "other"]);
        git(tree, &["switch", "--quiet", "--detach", BRANCH]);
        commit(tree, "one.txt");
        git(tree, &["rebase", "--quiet", "main", "other"]);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        let error = go_on(wf).unwrap_err();

        assert!(error.contains("fix round 1 made commits in worktree"), "{error}");
        assert_nothing_said(p, wf, head);
    });
}

#[test]
fn a_commit_told_of_that_the_human_amended_is_taken_over_by_what_it_was_amended_to() {
    let work = |tree: &str| {
        commit(tree, "one.txt");
        run_all(tree, GONE[1].1);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        let at = wf.state.watch_fixes[0].left_out.clone().unwrap().commits.pop_first().unwrap();
        git(&p.own(), &["switch", "--quiet", "-c", "try-fix", &at]);
        put(&format!("{}/one.txt", p.own()), "better\n");
        git(&p.own(), &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
        let better = git(&p.own(), &["rev-parse", "HEAD"]);
        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&better)));

        make_again(p, head);
        git(&p.own(), &["merge", "--quiet", "--ff-only", &better]);
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_commit_told_of_that_the_human_amended_is_not_taken_over_by_that_without_the_one_beneath_it() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "zero.txt");
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        git(&p.own(), &["switch", "--quiet", "try-fix"]);
        amend_one(&p.own());
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        pick_anew(&p.own(), "try-fix");

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
    });
}

#[test]
fn commits_that_another_branch_went_on_from_are_told_of_by_its_last_one() {
    type Work = fn(&str);
    let went_on: Work = |tree| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "two.txt");
        git(tree, &["branch", "--quiet", "-D", BRANCH]);
    };
    // The run's branch was left at a commit before the role gave it another name.
    let renamed: Work = |tree| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "other"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        commit(tree, "two.txt");
        git(tree, &["branch", "-m", "try-fix"]);
    };
    for (what, work) in [("went on", went_on), ("renamed", renamed)] {
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();

            let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
            assert_eq!(error, gone(p, head, &forward_to(&at)), "{what}");
        });
    }
}

#[test]
fn a_commit_left_out_before_is_asked_for_again_once_it_was_on_the_run_s_branch_that_is_gone() {
    let first = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    let second = |tree: &str| {
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
        run_all(tree, GONE[1].1);
    };
    in_round(review(), vec![turn(FIXED, first), turn(FIXED, second), turn(DECLINED, |_| {})], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", "try-fix"]);

        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&at)));

        make_again(p, head);
        go_on(wf).unwrap();
        assert_nothing_pushed_but_answered(p, wf, head);
    });
}

#[test]
fn a_commit_taken_over_before_is_asked_for_again_once_the_run_s_branch_that_had_it_is_gone() {
    // Taken over as it is, and by a commit of its own.
    for picked in [false, true] {
        in_round(review(), vec![], |p, wf, head, _| {
            put(&format!("{}/watch-fix-1.md", wf.state.dir()), FIXED);
            git(&p.own(), &["switch", "--quiet", "-c", "try-fix"]);
            commit(&p.own(), "one.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            wf.state.watch_fixes[0].left_out = told_of(p, &at);
            if picked {
                commit(&p.own(), "beside.txt");
                git(&p.own(), &["cherry-pick", &at]);
            } else {
                git(&p.own(), &["merge", "--quiet", "--ff-only", "try-fix"]);
            }
            wf.settle_left_out(&p.own(), BRANCH).unwrap();
            assert_eq!(wf.state.watch_fixes[0].known_off_branch, [at.clone()].into());
            let taken = git(&p.own(), &["rev-parse", "HEAD"]);
            // As a turn that answers the gate may do.
            run_all(&p.own(), GONE[1].1);

            let error = wf.on_run_branch(&p.own(), BRANCH, head).unwrap_err().to_string();

            assert_eq!(error, gone(p, head, &forward_to(&taken)), "{picked}");

            // Left out then, it is asked for with a commit made on top of it.
            make_again(p, head);
            wf.settle_left_out(&p.own(), BRANCH).unwrap();
            let fix = &wf.state.watch_fixes[0];
            assert!(fix.went_without.contains(&at) && fix.known_off_branch.is_empty(), "{picked}");
            wf.check_left_off_branch(1, &p.own(), BRANCH).unwrap();
            git(&p.own(), &["switch", "--quiet", "try-fix"]);
            commit(&p.own(), "two.txt");
            let top = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            wf.check_left_off_branch(1, &p.own(), BRANCH).unwrap_err();
            let left = wf.state.watch_fixes[0].left_out.clone().unwrap();
            assert_eq!((left.commits, left.made), ([top.clone()].into(), [at, top].into()), "{picked}");
        });
    }
}

/// Make the run's branch again and nothing else, and assert that the turn is then taken again and answers.
fn answers_by_another_turn(p: &Project, wf: &mut Workflow, head: &str) {
    assert_nothing_said(p, wf, head);
    make_again(p, head);
    go_on(wf).unwrap();
    assert_nothing_pushed_but_answered(p, wf, head);
    assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED);
}

#[test]
fn a_commit_from_before_the_round_that_the_role_put_on_the_run_s_branch_is_told_of_once_that_is_gone() {
    // Left by a checkout, and by a rebase of another branch.
    for gone_by in [GONE[0].1, GONE[3].1] {
        let work = move |tree: &str| {
            git(tree, &["merge", "--quiet", "--ff-only", "earlier"]);
            run_all(tree, gone_by);
        };
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
            git(&p.own(), &["switch", "--quiet", "-c", "earlier"]);
            commit(&p.own(), "earlier.txt");
            let at = git(&p.own(), &["rev-parse", "HEAD"]);
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            wf.state.watch_fixes[0].made_before = None;

            assert_eq!(go_on(wf).unwrap_err(), gone(p, head, &forward_to(&at)));

            answers_by_another_turn(p, wf, head);
        });
    }
}

#[test]
fn a_round_for_a_head_that_replaced_the_run_s_commit_does_not_ask_for_that() {
    in_round(build(), vec![turn("Nothing to do.\n", |_| {})], |p, wf, _, _| {
        git(&p.own(), &["switch", "--quiet", "-c", "try-fix"]);
        commit(&p.own(), "one.txt");
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        git(&p.own(), &["merge", "--quiet", "--ff-only", "try-fix"]);
        git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
        // Amended in the human's checkout.
        p.repo.git(&["switch", "--quiet", "--detach", BRANCH]);
        put(&format!("{}/one.txt", p.repo.path), "better\n");
        git(&p.repo.path, &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
        p.repo.git(&["push", "--quiet", "--force", "origin", &format!("HEAD:refs/heads/{BRANCH}")]);
        wf.state.watch_fixes[0].head = p.branch_commits().1.unwrap();
        wf.state.watch_fixes[0].made_before = None;

        go_on(wf).unwrap();

        assert_eq!(wf.state.watch_fixes[0].ended, Some(FixEnd::ChangedNothing));
    });
}

#[test]
fn commits_taken_over_with_a_conflict_resolved_do_not_stop_the_round_once_another_is_left_out() {
    in_round(build(), vec![], |p, wf, _, _| {
        let own = p.own();
        put(&format!("{}/watch-fix-1.md", wf.state.dir()), "Fixed.\n");
        git(&own, &["switch", "--quiet", "-c", "try-fix"]);
        change(&own, "one");
        change(&own, "two");
        git(&own, &["switch", "--quiet", BRANCH]);
        change(&own, "beside");
        wf.check_left_off_branch(1, &own, BRANCH).unwrap_err();
        pick_resolving(&own, "try-fix~1", "beside and one");
        pick_resolving(&own, "try-fix", "beside, one and two");
        wf.settle_left_out(&own, BRANCH).unwrap();
        wf.check_left_off_branch(1, &own, BRANCH).unwrap();

        git(&own, &["switch", "--quiet", "-c", "third"]);
        commit(&own, "three.txt");
        git(&own, &["switch", "--quiet", BRANCH]);
        wf.check_left_off_branch(1, &own, BRANCH).unwrap_err();
        wf.settle_left_out(&own, BRANCH).unwrap();

        wf.check_left_off_branch(1, &own, BRANCH).unwrap();
    });
}

#[test]
fn a_round_goes_on_whose_role_moved_on_from_a_commit_on_the_run_s_branch_after_a_rebase_of_another() {
    type Work = fn(&str);
    let amended: Work = |tree| {
        put(&format!("{tree}/one.txt"), "better\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
    };
    let undone: Work = |tree| {
        git(tree, &["reset", "--quiet", "--hard", "HEAD~1"]);
        commit(tree, "one.txt.instead");
    };
    for (what, then, file) in [("amended", amended, "one.txt"), ("undone", undone, "one.txt.instead")] {
        // Come to by a checkout first, whose entry does not say that HEAD is on the branch, and there all along.
        for looked in [true, false] {
            let work = move |tree: &str| {
                if looked {
                    git(tree, &["switch", "--quiet", "other"]);
                    git(tree, &["switch", "--quiet", BRANCH]);
                }
                commit(tree, "one.txt");
                git(tree, &["rebase", "--quiet", "main", "other"]);
                git(tree, &["switch", "--quiet", BRANCH]);
                then(tree);
            };
            in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
                go_on(wf).unwrap_or_else(|e| panic!("{what} {looked}: {e}"));

                assert_eq!(pushed_files(p, wf, head), [file], "{what} {looked}");
            });
        }
    }
}

#[test]
fn a_branch_rebased_and_returned_to_is_told_of_by_its_new_commit_alone() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["switch", "--quiet", "try-fix"]);
        git(tree, &["rebase", "--quiet", "main"]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");

        let error = go_on(wf).unwrap_err();

        let at = git(&p.own(), &["rev-parse", "try-fix"]);
        assert!(error.contains(&format!("`git log {BRANCH}..{at}`")), "{error}");
        assert_nothing_said(p, wf, head);
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        git(&p.own(), &["cherry-pick", &at]);
        go_on(wf).unwrap();
        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
    });
}

#[test]
fn a_run_s_branch_rebased_with_a_conflict_resolved_is_told_of_by_its_new_commit_alone() {
    // HEAD on the branch all along, and come to it by a checkout.
    for looked in [false, true] {
        let work = move |tree: &str| {
            if looked {
                git(tree, &["switch", "--quiet", "other"]);
                git(tree, &["switch", "--quiet", BRANCH]);
            }
            change(tree, "ours");
            assert!(ProcessHost::local(&Interrupt::new()).git(tree, &["rebase", "main"]).is_err(), "no conflict");
            put(&format!("{tree}/a.txt"), "both\n");
            git(tree, &["add", "a.txt"]);
            git(tree, &["-c", "core.editor=true", "rebase", "--continue"]);
            run_all(tree, GONE[0].1);
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            change(&p.repo.path, "theirs");

            go_on(wf).unwrap_err();

            let told = wf.state.watch_fixes[0].left_out.clone().unwrap().commits;
            let told: Vec<String> = told.iter().map(|at| git(&p.own(), &["show", &format!("{at}:a.txt")])).collect();
            assert_eq!(told, ["both"], "{looked}");
            assert_nothing_said(p, wf, head);
        });
    }
}

#[test]
fn a_commit_made_where_the_run_s_branch_s_name_detached_head_is_told_of_after_a_rebase_of_that_branch() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "other"]);
        git(tree, &["switch", "--quiet", "--detach", BRANCH]);
        commit(tree, "one.txt");
        git(tree, &["rebase", "--quiet", "main", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");

        let error = go_on(wf).unwrap_err();

        assert!(error.contains("fix round 1 made commits in worktree"), "{error}");
        assert_nothing_said(p, wf, head);
    });
}

#[test]
fn a_commit_left_out_is_not_asked_for_again_where_the_run_s_branch_made_again_goes_without_it() {
    for gone_first in [GONE[1].1, GONE[3].1] {
        let first = move |tree: &str| {
            commit(tree, "one.txt");
            run_all(tree, gone_first);
        };
        let second = |tree: &str| run_all(tree, GONE[0].1);
        in_round(review(), vec![turn(FIXED, first), turn(DECLINED, second)], |p, wf, head, _| {
            go_on(wf).unwrap_err();
            make_again(p, head);
            assert_eq!(go_on(wf).unwrap_err(), gone(p, head, ""));
            make_again(p, head);

            go_on(wf).unwrap();

            assert_nothing_pushed_but_answered(p, wf, head);
        });
    }
}

#[test]
fn a_commit_amended_to_change_nothing_is_not_taken_over_by_that() {
    // On the run's branch, which goes, and on another, with the run's kept.
    for kept in [false, true] {
        let work = move |tree: &str| {
            if kept {
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            }
            commit(tree, "one.txt");
            git(tree, &["switch", "--quiet", "--detach"]);
            git(tree, &["rm", "--quiet", "one.txt"]);
            git(tree, &["commit", "--quiet", "--amend", "--allow-empty", "-m", "nothing"]);
            if kept {
                git(tree, &["switch", "--quiet", BRANCH]);
            } else {
                git(tree, &["branch", "--quiet", "-D", BRANCH]);
            }
        };
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();
            assert!(error.contains("take over the commits there"), "{kept} {error}");

            if kept {
                go_on(wf).unwrap();
                assert_nothing_pushed_but_answered(p, wf, head);
            } else {
                answers_by_another_turn(p, wf, head);
            }
        });
    }
}

#[test]
fn a_commit_amended_to_change_nothing_is_told_of_beside_another() {
    let work = |tree: &str| {
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "--detach"]);
        git(tree, &["rm", "--quiet", "one.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "--allow-empty", "-m", "nothing"]);
        git(tree, &["switch", "--quiet", "other"]);
        commit(tree, "two.txt");
        git(tree, &["branch", "--quiet", "-D", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, _, _| {
        go_on(wf).unwrap_err();

        let told = wf.state.watch_fixes[0].left_out.clone().unwrap().commits;
        let subjects: Vec<String> = told.iter().map(|at| git(&p.own(), &["log", "-1", "--format=%s", at])).collect();
        assert!(["one.txt", "two.txt"].iter().all(|name| subjects.contains(&name.to_string())), "{subjects:?}");
    });
}

#[test]
fn a_commit_the_role_undid_before_it_left_the_run_s_branch_is_not_told_of() {
    let work = |tree: &str| {
        commit(tree, "one.txt");
        git(tree, &["reset", "--quiet", "--hard", "HEAD~1"]);
        run_all(tree, GONE[0].1);
    };
    in_round(review(), vec![turn(DECLINED, work)], |p, wf, head, _| {
        assert_eq!(go_on(wf).unwrap_err(), gone(p, head, ""));
        make_again(p, head);

        go_on(wf).unwrap();

        assert_nothing_pushed_but_answered(p, wf, head);
    });
}

/// Have the commit HEAD is at replaced by one that has "better" in one.txt.
fn amend_one(tree: &str) {
    put(&format!("{tree}/one.txt"), "better\n");
    git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
}

#[test]
fn a_commit_the_error_left_out_beside_its_amended_one_is_not_asked_for_once_that_is_taken_over() {
    // Made on another branch, and on the run's, which is then deleted.
    for gone_too in [false, true] {
        let work = move |tree: &str| {
            if gone_too {
                commit(tree, "one.txt");
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            } else {
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
                commit(tree, "one.txt");
            }
            git(tree, &["switch", "--quiet", "-c", "better"]);
            amend_one(tree);
            if gone_too {
                git(tree, &["branch", "--quiet", "-D", BRANCH]);
            } else {
                git(tree, &["switch", "--quiet", BRANCH]);
            }
        };
        // A second turn would find no one to take it.
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();
            let at = git(&p.repo.path, &["rev-parse", "better"]);
            assert!(error.contains(&forward_to(&at)), "{gone_too}: {error}");
            assert_nothing_said(p, wf, head);

            if gone_too {
                make_again(p, head);
            }
            git(&p.own(), &["merge", "--quiet", "--ff-only", &at]);
            go_on(wf).unwrap_or_else(|e| panic!("{gone_too}: {e}"));

            assert_eq!(pushed_files(p, wf, head), ["one.txt"], "{gone_too}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{gone_too}");
        });
    }
}

#[test]
fn a_commit_the_error_left_out_beside_its_amended_one_on_a_newer_base_is_not_asked_for_once_that_is_picked() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        amend_one(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");
        let error = go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", "better"]);
        assert!(error.contains(&format!("..{at}`")), "{error}");

        // The round's commit alone, not the base's.
        git(&p.own(), &["cherry-pick", &at]);
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_commit_the_error_left_out_beside_its_amended_one_is_not_asked_for_with_the_worktree_removed() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        amend_one(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        git(&p.own(), &["merge", "--quiet", "--ff-only", "better"]);
        // With it goes the log that tells which commit was amended.
        p.repo.git(&["worktree", "remove", "--force", &p.own()]);

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_commit_the_error_left_out_beside_its_cherry_pick_is_not_asked_for_once_that_is_taken_over_by_resolving() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        change(tree, "one");
        git(tree, &["switch", "--quiet", "-c", "second", "try-fix~1"]);
        commit(tree, "between.txt");
        git(tree, &["cherry-pick", "try-fix"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        change(tree, "beside");
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        let error = go_on(wf).unwrap_err();
        let at = git(&p.repo.path, &["rev-parse", "second"]);
        assert!(error.contains(&format!("..{at}`")), "{error}");

        git(&p.own(), &["cherry-pick", "second~1"]);
        pick_resolving(&p.own(), "second", "beside and one");
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["a.txt", "between.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_commit_that_the_run_s_branch_has_as_amended_is_told_of_as_it_was_and_costs_a_turn() {
    // TODO.md, "A commit that the run's branch has as amended is asked for as it was".
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
        amend_one(tree);
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
        assert!(go_on(wf).unwrap_err().contains(&format!("..{}`", git(&p.repo.path, &["rev-parse", "try-fix"]))));
        assert_nothing_said(p, wf, head);

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["one.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
        assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED);
    });
}

/// Assert that the round of work names the commit at, a revision, and that a resume without it takes the turn again.
fn is_told_of(what: &str, at: &'static str, work: impl Fn(&str) + 'static) {
    let told: Rc<RefCell<String>> = Rc::default();
    let saw = told.clone();
    let work = move |tree: &str| {
        work(tree);
        *saw.borrow_mut() = git(tree, &["rev-parse", at]);
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
        let error = go_on(wf).err().unwrap_or_else(|| panic!("{what}: did not stop"));
        assert!(error.contains(told.borrow().as_str()), "{what}: {error}");
        assert_nothing_said(p, wf, head);

        if p.branch_commits().0.is_none() {
            make_again(p, head);
        }
        go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

        assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED, "{what}");
    });
}

#[test]
fn a_commit_amended_to_what_the_head_has_already_is_told_of() {
    /// Amend the commit HEAD is at to have one.txt too.
    fn with_one(tree: &str) {
        put(&format!("{tree}/one.txt"), "one\n");
        git(tree, &["add", "one.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "with one"]);
    }
    /// Amend the commit HEAD is at, without a branch, to what the pull request's head has.
    fn back(tree: &str) {
        git(tree, &["switch", "--quiet", "--detach"]);
        git(tree, &["read-tree", "-u", "--reset", &format!("origin/{BRANCH}")]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "back"]);
    }
    is_told_of("the head amended on another branch", "try-fix", |tree| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        with_one(tree);
        back(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    });
    is_told_of("the head amended on the run's branch, now gone", "HEAD@{2}", |tree| {
        with_one(tree);
        back(tree);
        git(tree, &["branch", "--quiet", "-D", BRANCH]);
    });
    is_told_of("another commit on the head's parent", "try-fix", |tree| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", &format!("{BRANCH}~1")]);
        commit(tree, "one.txt");
        back(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    });
}

#[test]
fn a_commit_amended_on_the_run_s_branch_to_undo_the_one_before_it_is_told_of() {
    is_told_of("undone", "try-fix", |tree| {
        commit(tree, "one.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["rm", "--quiet", "one.txt", "two.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "undone"]);
    });
}

#[test]
fn a_commit_the_error_left_out_beside_one_from_before_the_round_is_told_of_where_that_is_not_taken_over() {
    // Made on another branch; on the run's, now gone; and there with the worktree removed before the resume.
    for (gone_too, removed) in [(false, false), (true, false), (true, true)] {
        let case = format!("{gone_too} {removed}");
        let work = move |tree: &str| {
            if !gone_too {
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            }
            put(&format!("{tree}/early.txt"), "early.txt\n");
            git(tree, &["add", "early.txt"]);
            git(tree, &["commit", "--quiet", "-m", "the round's own"]);
            git(tree, &["tag", "own"]);
            git(tree, &["switch", "--quiet", "earlier"]);
            commit(tree, "next.txt");
            if gone_too {
                git(tree, &["branch", "--quiet", "-D", BRANCH]);
            } else {
                git(tree, &["switch", "--quiet", BRANCH]);
                commit(tree, "beside.txt");
            }
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            git(&p.own(), &["switch", "--quiet", "-c", "earlier"]);
            commit(&p.own(), "early.txt");
            git(&p.own(), &["switch", "--quiet", BRANCH]);
            wf.state.watch_fixes[0].made_before = None;
            let error = go_on(wf).unwrap_err();
            let own = git(&p.repo.path, &["rev-parse", "own"]);
            assert!(!error.contains(&own), "{case}: {error}");

            // The round's commit there alone, as the error says.
            if gone_too {
                make_again(p, head);
            }
            git(&p.own(), &["cherry-pick", "earlier"]);
            if removed {
                p.repo.git(&["worktree", "remove", "--force", &p.own()]);
            }
            let error = go_on(wf).err().unwrap_or_else(|| panic!("{case}: did not stop"));
            assert!(error.contains("fix round 1 made commits") && error.contains(&own), "{case}: {error}");
            assert_nothing_said(p, wf, head);

            git(&p.own(), &["cherry-pick", &own]);
            go_on(wf).unwrap_or_else(|e| panic!("{case}: {e}"));

            let want: &[&str] =
                if gone_too { &["early.txt", "next.txt"] } else { &["beside.txt", "early.txt", "next.txt"] };
            assert_eq!(pushed_files(p, wf, head), want, "{case}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{case}");
        });
    }
}

#[test]
fn a_commit_amended_to_nothing_on_the_run_s_branch_is_told_of() {
    let work = |tree: &str| {
        commit(tree, "beside.txt");
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
        git(tree, &["rm", "--quiet", "one.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "--allow-empty", "-m", "nothing"]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        let error = go_on(wf).unwrap_err();

        let at = git(&p.repo.path, &["rev-parse", "try-fix"]);
        assert!(error.contains(&format!("..{at}`")), "{error}");
        assert_nothing_said(p, wf, head);
    });
}

#[test]
fn a_commit_amended_to_undo_the_one_before_it_is_not_taken_over_by_that() {
    // With the run's branch gone, or kept with a cherry-pick of the one undone.
    for kept in [false, true] {
        let work = move |tree: &str| {
            if kept {
                commit(tree, "beside.txt");
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            }
            commit(tree, "one.txt");
            commit(tree, "two.txt");
            git(tree, &["switch", "--quiet", "--detach"]);
            git(tree, &["rm", "--quiet", "one.txt", "two.txt"]);
            git(tree, &["commit", "--quiet", "--amend", "-m", "undone"]);
            if kept {
                git(tree, &["switch", "--quiet", BRANCH]);
                pick_anew(tree, "try-fix~1");
            } else {
                git(tree, &["branch", "--quiet", "-D", BRANCH]);
            }
        };
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();
            assert!(error.contains("take over the commits there"), "{kept} {error}");
            assert_nothing_said(p, wf, head);

            if !kept {
                make_again(p, head);
            }
            go_on(wf).unwrap();

            // The report spoke of what is not there.
            assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED, "{kept}");
        });
    }
}

/// Commit file as another commit of the same change as one elsewhere.
fn commit_alike(dir: &str, file: &str) {
    put(&format!("{dir}/{file}"), &format!("{file}\n"));
    git(dir, &["add", file]);
    git(dir, &["commit", "--quiet", "-m", "the round's own"]);
}

/// Play a round whose role leaves commits on try-fix by work, whose changes `next` has by commits made elsewhere, with
/// next.txt the round's one commit there. begin prepares the repository. Assert that the error names `next` alone, that
/// once next.txt alone is taken over the resume stops for try-fix, and that all is pushed once that is taken over too.
fn is_told_of_beside_one_made_elsewhere(
    what: &str,
    begin: impl Fn(&Project, &mut Workflow),
    work: impl Fn(&str) + 'static,
    files: &[&str],
) {
    let work = move |tree: &str| {
        work(tree);
        commit(tree, "next.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        commit(tree, "beside.txt");
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        begin(p, wf);
        let error = go_on(wf).unwrap_err();
        let at = |name: &str| git(&p.repo.path, &["rev-parse", name]);
        assert!(error.contains(&format!("..{}`", at("next"))), "{what}: {error}");

        git(&p.own(), &["cherry-pick", "next"]);
        let error = go_on(wf).err().unwrap_or_else(|| panic!("{what}: did not stop"));
        assert!(error.contains(&at("try-fix")), "{what}: {error}");
        assert_nothing_said(p, wf, head);

        let base = git(&p.own(), &["merge-base", "try-fix", BRANCH]);
        git(&p.own(), &["cherry-pick", &format!("{base}..try-fix")]);
        go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

        assert_eq!(pushed_files(p, wf, head), files, "{what}");
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{what}");
    });
}

#[test]
fn a_commit_the_error_left_out_beside_the_base_s_is_told_of_where_that_is_not_taken_over() {
    let moved_on = |p: &Project| p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");
    // By another committer: picked on the same parent in the second it was made in, it would be the base's very
    // commit.
    let pick = |tree: &str| drop(git(tree, &["-c", "user.name=role", "cherry-pick", "main"]));
    let files = ["beside.txt", "next.txt", "theirs.txt"];
    is_told_of_beside_one_made_elsewhere(
        "picked on an older base",
        move |p, _| drop(moved_on(p)),
        move |tree| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
            pick(tree);
            git(tree, &["switch", "--quiet", "-c", "next", "main"]);
        },
        &files,
    );
    is_told_of_beside_one_made_elsewhere(
        "picked in a worktree made anew",
        move |p, _| {
            moved_on(p);
            p.repo.git(&["worktree", "remove", "--force", &p.own()]);
        },
        move |tree| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            pick(tree);
            git(tree, &["switch", "--quiet", "-c", "next", "main"]);
        },
        &files,
    );
}

#[test]
fn commits_the_error_left_out_beside_one_of_the_base_with_all_their_changes_are_told_of() {
    is_told_of_beside_one_made_elsewhere(
        "squashed",
        |p, _| drop(p.repo.commit(&[("a1.txt", "a1.txt\n"), ("a2.txt", "a2.txt\n")], "main moved on")),
        |tree| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
            commit_alike(tree, "a1.txt");
            commit_alike(tree, "a2.txt");
            git(tree, &["switch", "--quiet", "-c", "next", "main"]);
        },
        &["a1.txt", "a2.txt", "beside.txt", "next.txt"],
    );
}

#[test]
fn a_commit_the_error_left_out_beside_one_of_another_worktree_is_told_of_where_that_is_not_taken_over() {
    is_told_of_beside_one_made_elsewhere(
        "another worktree",
        |_, _| {},
        |tree| {
            let side = format!("{tree}-side");
            git(tree, &["worktree", "add", "--quiet", "-b", "next", &side]);
            commit(&side, "early.txt");
            git(tree, &["worktree", "remove", &side]);
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            commit_alike(tree, "early.txt");
            git(tree, &["switch", "--quiet", "next"]);
        },
        &["beside.txt", "early.txt", "next.txt"],
    );
}

#[test]
fn a_commit_the_error_left_out_beside_one_from_before_a_round_that_did_not_save_those_is_told_of() {
    is_told_of_beside_one_made_elsewhere(
        "an earlier release's round",
        |p, wf| {
            git(&p.own(), &["switch", "--quiet", "-c", "next"]);
            commit(&p.own(), "early.txt");
            let fix = &mut wf.state.watch_fixes[0];
            fix.known_off_branch = [git(&p.own(), &["rev-parse", "HEAD"])].into();
            fix.made_before = Some(BTreeSet::new());
            git(&p.own(), &["switch", "--quiet", BRANCH]);
        },
        |tree| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            commit_alike(tree, "early.txt");
            git(tree, &["switch", "--quiet", "next"]);
        },
        &["beside.txt", "early.txt", "next.txt"],
    );
}

#[test]
fn a_commit_the_error_left_out_beside_a_later_one_on_a_newer_base_is_not_asked_for_once_that_is_picked() {
    // The later one amends it by another file, or squashes it with a second one.
    for squashed in [false, true] {
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", "main"]);
            commit(tree, "one.txt");
            if squashed {
                commit(tree, "two.txt");
                git(tree, &["switch", "--quiet", "-c", "better", "main"]);
                git(tree, &["merge", "--quiet", "--squash", "try-fix"]);
                git(tree, &["commit", "--quiet", "-m", "both"]);
            } else {
                git(tree, &["switch", "--quiet", "-c", "better"]);
                put(&format!("{tree}/two.txt"), "two\n");
                git(tree, &["add", "two.txt"]);
                git(tree, &["commit", "--quiet", "--amend", "-m", "both"]);
            }
            commit(tree, "three.txt");
            git(tree, &["switch", "--quiet", BRANCH]);
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            p.repo.commit(&[("theirs.txt", "theirs\n")], "main moved on");
            let error = go_on(wf).unwrap_err();
            let at = |name: &str| git(&p.repo.path, &["rev-parse", name]);
            assert!(error.contains(&format!("..{}`", at("better"))), "{squashed}: {error}");
            assert!(!error.contains(&at("try-fix")), "{squashed}: {error}");

            // The round's commits alone, not the base's.
            git(&p.own(), &["cherry-pick", "main..better"]);
            go_on(wf).unwrap_or_else(|e| panic!("{squashed}: {e}"));

            assert_eq!(pushed_files(p, wf, head), ["one.txt", "three.txt", "two.txt"], "{squashed}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{squashed}");
        });
    }
}

/// Play a round whose role leaves commits on try-fix and, with all of their work, on `better`, by work; main has moved
/// on by moved_on. Assert that the error names `better` alone. The human takes over the round's own there by the git
/// command take_over. With passed_over, a commit of try-fix whose work `better` has by one of the base's, the resume
/// must then stop for try-fix, and the human picks that. Either way the round ends in the next resume, with its report
/// and all of files.
fn takes_over_only(
    what: &str,
    moved_on: impl Fn(&Project),
    work: impl Fn(&str) + 'static,
    take_over: &[&str],
    passed_over: Option<&str>,
    files: &[&str],
) {
    let work = move |tree: &str| {
        work(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, _, _| {
        moved_on(p);
        let head = &git(&p.own(), &["rev-parse", "HEAD"]);
        wf.state.watch_fixes[0].head = head.clone();
        let error = go_on(wf).unwrap_err();
        let at = |name: &str| git(&p.repo.path, &["rev-parse", name]);
        assert!(error.contains(&format!("..{}`", at("better"))), "{what}: {error}");
        assert!(!error.contains(&at("try-fix")), "{what}: {error}");

        git(&p.own(), take_over);
        if let Some(commit) = passed_over {
            let error = go_on(wf).err().unwrap_or_else(|| panic!("{what}: did not stop"));
            assert!(error.contains(&at("try-fix")), "{what}: {error}");
            assert_nothing_said(p, wf, head);
            git(&p.own(), &["cherry-pick", commit]);
        }
        go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

        assert_eq!(pushed_files(p, wf, head), files, "{what}");
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{what}");
    });
}

/// As takes_over_only, the human picking picks.
fn takes_over_only_the_round_s(
    what: &str,
    moved_on: impl Fn(&Project),
    work: impl Fn(&str) + 'static,
    picks: &str,
    passed_over: Option<&str>,
    files: &[&str],
) {
    takes_over_only(what, moved_on, work, &["cherry-pick", picks], passed_over, files);
}

/// A file of eight lines, the third and the last as given.
fn eight_lines(third: &str, last: &str) -> String {
    format!("one\ntwo\n{third}\nfour\nfive\nsix\nseven\n{last}\n")
}

/// Amend the commit HEAD is at to have two.txt too.
fn amend_by_two(tree: &str) {
    put(&format!("{tree}/two.txt"), "two\n");
    git(tree, &["add", "two.txt"]);
    git(tree, &["commit", "--quiet", "--amend", "-m", "with two"]);
}

#[test]
fn a_commit_beneath_an_amended_one_that_the_base_has_in_a_larger_one_is_told_of() {
    let moved_on = |p: &Project| drop(p.repo.commit(&[("x.txt", "x.txt\n"), ("z.txt", "z\n")], "main moved on"));
    let start = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
        commit(tree, "x.txt");
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        amend_by_two(tree);
    };
    let files = ["one.txt", "two.txt", "x.txt"];
    takes_over_only_the_round_s(
        "rebased onto the base",
        moved_on,
        move |tree| {
            start(tree);
            git(tree, &["rebase", "--quiet", "main"]);
        },
        "main..better",
        Some("try-fix~1"),
        &files,
    );
    takes_over_only_the_round_s(
        "picked on the base",
        moved_on,
        move |tree| {
            start(tree);
            let amended = git(tree, &["rev-parse", "HEAD"]);
            git(tree, &["reset", "--quiet", "--hard", "main"]);
            git(tree, &["cherry-pick", &amended]);
        },
        "main..better",
        Some("try-fix~1"),
        &files,
    );
}

#[test]
fn a_commit_whose_change_the_base_has_in_a_file_it_renamed_is_told_of() {
    let moved_on = move |p: &Project| {
        p.repo.commit(&[("old.txt", &eight_lines("three", "eight"))], "old");
        p.repo.git(&["mv", "old.txt", "new.txt"]);
        p.repo.git(&["commit", "--quiet", "-m", "renamed"]);
        // The pull request has the rename too, by another commit than the one that changes a line.
        git(&p.own(), &["merge", "--quiet", "--no-edit", "main"]);
        git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
        p.repo.commit(&[("new.txt", &eight_lines("THREE", "eight"))], "main moved on");
    };
    let work = move |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main~2"]);
        put(&format!("{tree}/old.txt"), &eight_lines("THREE", "eight"));
        git(tree, &["commit", "--quiet", "-a", "-m", "the round's own"]);
        git(tree, &["switch", "--quiet", "-c", "better", "main"]);
        commit(tree, "next.txt");
    };
    let files = ["new.txt", "next.txt"];
    takes_over_only_the_round_s("renamed", moved_on, work, "main..better", Some("try-fix"), &files);
}

#[test]
fn a_squash_on_a_newer_base_is_all_that_is_asked_for_beside_the_commits_it_has() {
    let changed = |p: &Project| drop(p.repo.commit(&[("f.txt", "theirs\n")], "main moved on"));
    let on_a_file_of_the_base = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main"]);
        commit(tree, "one.txt");
        put(&format!("{tree}/f.txt"), &eight_lines("theirs", "ours"));
        git(tree, &["commit", "--quiet", "-a", "-m", "f"]);
        git(tree, &["switch", "--quiet", "-c", "better", "main"]);
        git(tree, &["merge", "--quiet", "--squash", "try-fix"]);
        git(tree, &["commit", "--quiet", "-m", "both"]);
        commit(tree, "three.txt");
    };
    let on_a_file_of_both = |p: &Project| {
        p.repo.commit(&[("f.txt", &eight_lines("three", "eight"))], "f");
        git(&p.own(), &["merge", "--quiet", "--no-edit", "main"]);
        git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
        p.repo.commit(&[("f.txt", &eight_lines("theirs", "eight"))], "main moved on");
    };
    let files = ["f.txt", "one.txt", "three.txt"];
    takes_over_only_the_round_s(
        "the base's file",
        on_a_file_of_both,
        on_a_file_of_the_base,
        "main..better",
        None,
        &files,
    );

    let amended_first = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        amend_one(tree);
        commit(tree, "two.txt");
        git(tree, &["reset", "--quiet", "--soft", "main"]);
        git(tree, &["commit", "--quiet", "-m", "both"]);
    };
    let files = ["one.txt", "two.txt"];
    takes_over_only_the_round_s("amended first", changed, amended_first, "main..better", None, &files);

    let another_base = |p: &Project| {
        changed(p);
        let side = format!("{}-side", p.own());
        p.repo.git(&["worktree", "add", "--quiet", "-b", "release", &side, "main~1"]);
        git(&side, &["-c", "user.name=role", "cherry-pick", "main"]);
        p.repo.git(&["worktree", "remove", &side]);
    };
    let from_another_base = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix", "release"]);
        commit(tree, "one.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", "-c", "better", "main"]);
        git(tree, &["cherry-pick", "--no-commit", "release..try-fix"]);
        git(tree, &["commit", "--quiet", "-m", "both"]);
        commit(tree, "three.txt");
    };
    let files = ["one.txt", "three.txt", "two.txt"];
    takes_over_only_the_round_s("from another base", another_base, from_another_base, "main..better", None, &files);
}

/// Play a round whose role leaves work on try-fix, and on `better` the same without a part of it, or with that only by
/// the run's branch, by work; main and the run's branch have moved on by moved_on. Assert that the error names both,
/// and that once picks alone, of `better`, are taken over the turn is taken again.
fn names_both(what: &str, moved_on: impl Fn(&Project), work: impl Fn(&str) + 'static, picks: &[&str]) {
    let work = move |tree: &str| {
        work(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, _, _| {
        moved_on(p);
        let head = &git(&p.own(), &["rev-parse", "HEAD"]);
        wf.state.watch_fixes[0].head = head.clone();
        let error = go_on(wf).unwrap_err();
        for name in ["better", "try-fix"] {
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", name])), "{what}, {name}: {error}");
        }
        assert_nothing_said(p, wf, head);

        git(&p.own(), &[&["cherry-pick"], picks].concat());
        go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

        assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED, "{what}");
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
    });
}

/// Commit in tree that file is gone, with next.txt where asked.
fn take_back(tree: &str, file: &str, with_next: bool) {
    git(tree, &["rm", "--quiet", file]);
    if with_next {
        put(&format!("{tree}/next.txt"), "next.txt\n");
        git(tree, &["add", "next.txt"]);
    }
    git(tree, &["commit", "--quiet", "-m", "taken back"]);
}

#[test]
fn a_commit_whose_work_the_base_has_and_the_role_took_back_beside_it_is_told_of() {
    names_both(
        "a file",
        |p| drop(p.repo.commit(&[("x.txt", "x.txt\n"), ("z.txt", "z\n")], "main moved on")),
        |tree| {
            git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
            commit(tree, "x.txt");
            git(tree, &["switch", "--quiet", "-c", "better", "main"]);
            take_back(tree, "x.txt", true);
        },
        &["better"],
    );
}

#[test]
fn a_line_the_base_changed_alike_and_the_role_took_back_beside_it_is_told_of() {
    let moved_on = |p: &Project| {
        p.repo.commit(&[("f.txt", &eight_lines("three", "eight"))], "f");
        git(&p.own(), &["merge", "--quiet", "--no-edit", "main"]);
        git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
        p.repo.commit(&[("f.txt", &eight_lines("THREE", "eight"))], "main moved on");
    };
    let work = |tree: &str| {
        let change = |third: &str, said: &str| {
            put(&format!("{tree}/f.txt"), &eight_lines(third, "eight"));
            git(tree, &["commit", "--quiet", "-a", "-m", said]);
        };
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
        change("THREE", "the round's own");
        git(tree, &["switch", "--quiet", "-c", "better", "main"]);
        change("three", "taken back");
        commit(tree, "next.txt");
    };
    names_both("a line", moved_on, work, &["better"]);
}

#[test]
fn a_commit_whose_work_another_branch_had_and_took_back_is_told_of() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "better"]);
        put(&format!("{tree}/one.txt"), "one.txt\n");
        put(&format!("{tree}/two.txt"), "two\n");
        git(tree, &["add", "one.txt", "two.txt"]);
        git(tree, &["commit", "--quiet", "-m", "both"]);
        take_back(tree, "one.txt", false);
        git(tree, &["switch", "--quiet", "-c", "try-fix", BRANCH]);
        commit(tree, "one.txt");
    };
    names_both("taken back", |_| {}, work, &[&format!("{BRANCH}..better")]);
}

#[test]
fn a_commit_whose_work_another_branch_took_back_and_has_again_is_not_asked_for_beside_that() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better", BRANCH]);
        commit_alike(tree, "one.txt");
        take_back(tree, "one.txt", true);
        commit_alike(tree, "one.txt");
    };
    let picks = format!("{BRANCH}..better");
    takes_over_only_the_round_s("has it again", |_| {}, work, &picks, None, &["next.txt", "one.txt"]);
}

#[test]
fn a_commit_whose_work_the_run_s_branch_had_from_the_base_and_took_back_is_told_of() {
    let work = |tree: &str| {
        git(tree, &["-c", "user.name=role", "cherry-pick", "main"]);
        git(tree, &["revert", "--no-edit", "HEAD"]);
        git(tree, &["switch", "--quiet", "-c", "try-fix", "main~1"]);
        commit(tree, "x.txt");
        git(tree, &["switch", "--quiet", "-c", "better", "main"]);
        commit(tree, "next.txt");
    };
    takes_over_only_the_round_s(
        "taken back on the run's branch",
        |p| drop(p.repo.commit(&[("x.txt", "x.txt\n"), ("z.txt", "z\n")], "main moved on")),
        work,
        "main..better",
        Some("try-fix"),
        &["next.txt", "x.txt"],
    );
}

#[test]
fn a_commit_whose_work_another_branch_has_again_by_another_worktree_s_commit_is_told_of() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        git(tree, &["switch", "--quiet", "-c", "better", BRANCH]);
        commit_alike(tree, "one.txt");
        take_back(tree, "one.txt", true);
        let side = format!("{tree}-side");
        git(tree, &["worktree", "add", "--quiet", "-b", "side", &side, "better"]);
        commit_alike(&side, "one.txt");
        git(tree, &["worktree", "remove", &side]);
        git(tree, &["merge", "--quiet", "--ff-only", "side"]);
    };
    // Without the last commit, which was not made in the round's worktree.
    let picks = format!("{BRANCH}..better~1");
    let files = ["next.txt", "one.txt"];
    takes_over_only_the_round_s("again from a side worktree", |_| {}, work, &picks, Some("try-fix"), &files);
}

#[test]
fn a_commit_amended_to_take_back_the_one_beneath_it_says_nothing_of_its_work_beside_another_place() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "one.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        git(tree, &["rm", "--quiet", "one.txt", "two.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "undone"]);
        commit(tree, "three.txt");
        // The run's branch has the one beneath by another commit, so undoing it is a change there.
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "try-fix~1");
    };
    names_both("undone", |_| {}, work, &["try-fix~1..better"]);
}

#[test]
fn a_commit_amended_to_take_back_part_of_the_one_beneath_it_says_nothing_of_its_work_beside_another_place() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        put(&format!("{tree}/one.txt"), "one.txt\n");
        git(tree, &["add", "one.txt"]);
        commit(tree, "beneath.txt");
        commit(tree, "two.txt");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        git(tree, &["rm", "--quiet", "one.txt", "two.txt"]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "undone"]);
        commit(tree, "three.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
        let error = go_on(wf).unwrap_err();
        for name in ["better", "try-fix"] {
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", name])), "{name}: {error}");
        }
        assert_nothing_said(p, wf, head);

        git(&p.own(), &["cherry-pick", &format!("{BRANCH}..better"), "try-fix"]);
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["beneath.txt", "three.txt", "two.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });

    names_both("only the amended one's place", |_| {}, work, &[&format!("{BRANCH}..better")]);

    // With what is taken back on the run's branch already: all beneath, or that alone.
    let picked = move |tree: &str| {
        work(tree);
        pick_anew(tree, "try-fix~1");
    };
    let alone = move |tree: &str| {
        work(tree);
        commit(tree, "one.txt");
    };
    names_both("alone", |_| {}, alone, &[&format!("{BRANCH}..better")]);
    names_both("picked", |_| {}, picked, &["try-fix~1..better"]);
}

#[test]
fn a_commit_amended_to_take_back_one_the_run_s_branch_has_says_nothing_of_its_work_whatever_else_is_on_its_line() {
    /// Commit files on try-fix, and on `better`, from there, have the last commit amended to only take back one.txt, as
    /// well as its own file, and three.txt committed on it.
    fn undone(tree: &str, files: &[&str]) {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        for file in files {
            commit(tree, file);
        }
        git(tree, &["switch", "--quiet", "-c", "better"]);
        git(tree, &["rm", "--quiet", "one.txt", files[files.len() - 1]]);
        git(tree, &["commit", "--quiet", "--amend", "-m", "undone"]);
        commit(tree, "three.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    }
    let beneath = |tree: &str| {
        undone(tree, &["zero.txt", "one.txt", "two.txt"]);
        pick_anew(tree, "try-fix~1");
    };
    names_both("another beneath", |_| {}, beneath, &["better~3", "better~1", "better"]);
    let between = |tree: &str| {
        undone(tree, &["one.txt", "zero.txt", "two.txt"]);
        pick_anew(tree, "try-fix~2");
    };
    names_both("another between", |_| {}, between, &["try-fix~2..better"]);
    let forwarded = |tree: &str| {
        undone(tree, &["one.txt", "two.txt"]);
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix~1"]);
    };
    names_both("the very commit", |_| {}, forwarded, &["try-fix~1..better"]);
}

/// Commit in tree that file has text.
fn commit_text(tree: &str, file: &str, text: &str) {
    put(&format!("{tree}/{file}"), text);
    git(tree, &["add", file]);
    git(tree, &["commit", "--quiet", "-m", text.trim()]);
}

/// From where tree is, commit beneath and then two.txt on try-fix, and on `better`, from there, have the last commit
/// amended by change, which leaves tree as that one is to be. Leaves tree on `better`.
fn amended_beside(tree: &str, beneath: impl Fn(&str), change: impl Fn(&str)) {
    git(tree, &["switch", "--quiet", "-c", "try-fix"]);
    beneath(tree);
    commit(tree, "two.txt");
    git(tree, &["switch", "--quiet", "-c", "better"]);
    change(tree);
    git(tree, &["add", "--all"]);
    git(tree, &["commit", "--quiet", "--amend", "-m", "amended"]);
}

/// Have beside.txt in tree in place of two.txt.
fn swap_two(tree: &str) {
    git(tree, &["rm", "--quiet", "two.txt"]);
    put(&format!("{tree}/beside.txt"), "beside.txt\n");
}

#[test]
fn a_commit_whose_amended_one_the_run_s_branch_has_already_is_told_of_whatever_else_is_on_that_one_s_line() {
    let one = |tree: &str| commit(tree, "one.txt");
    let picked = move |tree: &str| {
        amended_beside(tree, one, swap_two);
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "better");
    };
    names_both("picked", |_| {}, picked, &["better~1"]);
}

#[test]
fn a_commit_whose_amended_one_the_run_s_branch_has_already_is_told_of_also_with_another_made_on_that() {
    let went_on = |tree: &str| {
        amended_beside(tree, |tree| commit(tree, "one.txt"), swap_two);
        commit(tree, "three.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "better~1");
    };
    names_both("went on", |_| {}, went_on, &["better~2", "better"]);
}

#[test]
fn a_commit_whose_amended_one_s_change_the_run_s_branch_has_by_a_commit_of_its_own_is_told_of() {
    let alike = |tree: &str| {
        amended_beside(tree, |tree| commit(tree, "one.txt"), swap_two);
        git(tree, &["switch", "--quiet", BRANCH]);
        commit(tree, "beside.txt");
    };
    names_both("alike", |_| {}, alike, &["better~1"]);
}

#[test]
fn a_commit_amended_to_drop_or_rename_its_file_is_told_of_beside_the_amended_one() {
    let one = |tree: &str| commit(tree, "one.txt");
    let picks = [&format!("{BRANCH}..better")[..]];
    names_both("dropped for another", |_| {}, move |tree| amended_beside(tree, one, swap_two), &picks);
    let rename = |tree: &str| drop(git(tree, &["mv", "two.txt", "moved.txt"]));
    names_both("renamed", |_| {}, move |tree| amended_beside(tree, one, rename), &picks);
}

#[test]
fn a_commit_amended_to_drop_its_file_and_a_part_of_the_one_beneath_is_told_of_beside_the_amended_one() {
    let part = |tree: &str| {
        amended_beside(
            tree,
            |tree| commit_text(tree, "one.txt", "a\nb\n"),
            |tree| {
                git(tree, &["rm", "--quiet", "two.txt"]);
                put(&format!("{tree}/one.txt"), "a\n");
            },
        );
        commit(tree, "three.txt");
    };
    names_both("in part", |_| {}, part, &[&format!("{BRANCH}..better")]);
}

#[test]
fn a_commit_amended_to_set_its_file_back_to_what_it_was_earlier_on_the_line_is_told_of() {
    // First made by the round, or by the base that the round merged.
    for merged in [false, true] {
        let moved_on = |p: &Project| drop(p.repo.commit(&[("base.txt", "first\n")], "main moved on"));
        let work = move |tree: &str| {
            if merged {
                git(tree, &["merge", "--quiet", "--no-edit", "main"]);
            }
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            if !merged {
                commit_text(tree, "base.txt", "first\n");
            }
            commit_text(tree, "base.txt", "second\n");
            commit_text(tree, "base.txt", "third\n");
            git(tree, &["switch", "--quiet", "-c", "better"]);
            put(&format!("{tree}/base.txt"), "first\n");
            git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "back"]);
            commit(tree, "three.txt");
        };
        names_both(&format!("{merged}"), moved_on, work, &[&format!("{BRANCH}..better")]);
    }
}

/// Have the run's branch and main each change a.txt, the first one's change pushed.
fn a_changed_on_both(p: &Project) {
    change(&p.repo.path, "theirs");
    change(&p.own(), "ours");
    git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
}

/// Merge main into the branch tree is on, where both changed a.txt, resolved to "both", and commit work on that:
/// zero.txt, a.txt as "more" and two.txt on try-fix, and on `better` the last amended to only take a.txt back to
/// "both", with three.txt on it.
fn taken_back_on_a_merge(tree: &str) {
    assert!(ProcessHost::local(&Interrupt::new()).git(tree, &["merge", "--quiet", "main"]).is_err(), "no conflict");
    commit_text(tree, "a.txt", "both\n");
    amended_beside(
        tree,
        |tree| {
            commit(tree, "zero.txt");
            commit_text(tree, "a.txt", "more\n");
        },
        |tree| {
            git(tree, &["rm", "--quiet", "two.txt"]);
            put(&format!("{tree}/a.txt"), "both\n");
        },
    );
    commit(tree, "three.txt");
}

#[test]
fn a_commit_amended_to_take_back_the_one_beneath_it_on_a_merge_with_a_conflict_is_told_of() {
    names_both("on a merge", a_changed_on_both, taken_back_on_a_merge, &[&format!("{BRANCH}..better")]);
}

#[test]
fn a_commit_amended_to_take_back_the_one_beneath_it_on_a_merge_is_told_of_where_the_run_s_branch_has_that() {
    let picked = |tree: &str| {
        taken_back_on_a_merge(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "try-fix~1");
    };
    names_both("picked on a merge", a_changed_on_both, picked, &["better~3", "better~1", "better"]);
}

#[test]
fn a_commit_amended_to_take_back_a_change_of_the_base_s_file_on_a_merge_is_told_of() {
    let moved_on = |p: &Project| drop(p.repo.commit(&[("base.txt", "base\n")], "main moved on"));
    let work = |tree: &str| {
        git(tree, &["merge", "--quiet", "--no-edit", "main"]);
        amended_beside(
            tree,
            |tree| {
                commit(tree, "zero.txt");
                commit_text(tree, "base.txt", "more\n");
            },
            |tree| {
                git(tree, &["rm", "--quiet", "two.txt"]);
                put(&format!("{tree}/base.txt"), "base\n");
            },
        );
        commit(tree, "three.txt");
    };
    names_both("the base's file", moved_on, work, &[&format!("{BRANCH}..better")]);
}

#[test]
fn a_commit_whose_amended_one_the_run_s_branch_had_and_took_back_is_told_of_until_it_is_taken_over() {
    let first = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit_text(tree, "one.txt", "v1\n");
    };
    is_told_of("amended on the run's branch", "try-fix", move |tree| {
        first(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
        amend_one(tree);
        revert_last(tree);
    });
    let on_better = move |tree: &str| {
        first(tree);
        git(tree, &["switch", "--quiet", "-c", "better"]);
        amend_one(tree);
    };
    is_told_of("forwarded to the amended one", "try-fix", move |tree| {
        on_better(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["merge", "--quiet", "--ff-only", "better"]);
        revert_last(tree);
    });
    is_told_of("with a pick of the amended one", "try-fix", move |tree| {
        on_better(tree);
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "better");
        revert_last(tree);
    });
    let went_on = move |tree: &str| {
        on_better(tree);
        commit(tree, "three.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
        git(tree, &["merge", "--quiet", "--ff-only", "better~1"]);
        revert_last(tree);
    };
    names_both("another made on the amended one", |_| {}, went_on, &["better"]);
}

/// Commit beneath, where asked, and then one.txt on try-fix, started at from, and on `better`, from there, amend that
/// last one. Then have the run's branch pick the amended one and revert that. Leaves tree on the run's branch.
fn amended_taken_back(tree: &str, from: &str, beneath: Option<&str>) {
    git(tree, &["switch", "--quiet", "-c", "try-fix", from]);
    if let Some(file) = beneath {
        commit(tree, file);
    }
    commit_text(tree, "one.txt", "v1\n");
    git(tree, &["switch", "--quiet", "-c", "better"]);
    amend_one(tree);
    git(tree, &["switch", "--quiet", BRANCH]);
    pick_anew(tree, "better");
    git(tree, &["revert", "--no-edit", "HEAD"]);
}

/// Commit base.txt on main.
fn main_moves_on(p: &Project) {
    p.repo.commit(&[("base.txt", "base\n")], "main moved on");
}

#[test]
fn a_commit_whose_amended_one_the_run_s_branch_took_back_is_told_of_also_where_that_lacks_one_beneath() {
    // What the human takes over is all that the run's branch lacks beneath the amended one: a commit of the round's, or
    // the base's.
    for (what, from, beneath, take_over) in [
        ("one of the round's", BRANCH, Some("zero.txt"), &["cherry-pick", "try-fix~1"][..]),
        ("one of the base's", "main", None, &["merge", "--quiet", "--no-edit", "main"]),
    ] {
        let work = move |tree: &str| {
            amended_taken_back(tree, from, beneath);
            // The amended one is on no branch then.
            git(tree, &["switch", "--quiet", "better"]);
            git(tree, &["reset", "--quiet", "--hard", "try-fix"]);
            git(tree, &["switch", "--quiet", BRANCH]);
        };
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
            main_moves_on(p);
            let error = go_on(wf).unwrap_err();
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", "try-fix"])), "{what}: {error}");
            assert_nothing_said(p, wf, head);

            git(&p.own(), take_over);
            go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

            assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED, "{what}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
        });
    }
}

#[test]
fn a_commit_is_told_of_at_once_beside_its_amended_one_that_the_run_s_branch_took_back() {
    let round_s = |tree: &str| amended_taken_back(tree, BRANCH, Some("zero.txt"));
    names_both("one of the round's beneath", |_| {}, round_s, &["better~1"]);
    let base_s = |tree: &str| {
        amended_taken_back(tree, "main", None);
        git(tree, &["switch", "--quiet", "better"]);
        commit(tree, "three.txt");
    };
    names_both("one of the base's beneath", main_moves_on, base_s, &["better"]);
}

#[test]
fn a_commit_whose_amended_one_went_with_the_run_s_branch_that_had_taken_it_back_is_told_of_until_it_is_taken_over() {
    /// Commit one.txt on try-fix, with zero.txt beneath where asked, and have the run's branch get what that is amended
    /// to, by the amend itself or by a pick, revert it and commit three.txt. Then leave it, and delete it. What it was
    /// left at.
    fn amended_and_gone(tree: &str, beneath: bool, on_run: bool) -> String {
        if on_run {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            if beneath {
                commit(tree, "zero.txt");
            }
            commit_text(tree, "one.txt", "v1\n");
            git(tree, &["switch", "--quiet", BRANCH]);
            git(tree, &["merge", "--quiet", "--ff-only", "try-fix"]);
            amend_one(tree);
            git(tree, &["revert", "--no-edit", "HEAD"]);
        } else {
            amended_taken_back(tree, BRANCH, beneath.then_some("zero.txt"));
            git(tree, &["switch", "--quiet", "better"]);
            git(tree, &["reset", "--quiet", "--hard", "try-fix"]);
            git(tree, &["switch", "--quiet", BRANCH]);
        }
        commit(tree, "three.txt");
        let at = git(tree, &["rev-parse", "HEAD"]);
        run_all(tree, &[&["switch", "--quiet", "try-fix"], &["branch", "--quiet", "-D", BRANCH]]);
        at
    }
    for (beneath, on_run) in [(false, false), (false, true), (true, false), (true, true)] {
        let what = format!("one beneath: {beneath}, amended on the run's branch: {on_run}");
        is_left_out_made_again(&what, "try-fix", move |tree| amended_and_gone(tree, beneath, on_run));
    }
}

/// A review round whose role does work, which has the run's branch gone and returns what that was left at: the error
/// names that and at, a ref. The human then makes the run's branch again with all it had, by itself or by a pick of
/// each commit, and leaves at out: the turn is taken again.
fn is_left_out_made_again(what: &str, at: &str, work: impl Fn(&str) -> String + Clone + 'static) {
    for whole in [true, false] {
        let what = format!("{what}, made again whole: {whole}");
        let left_at: Rc<RefCell<String>> = Rc::default();
        let (saw, work) = (left_at.clone(), work.clone());
        let first = turn(FIXED, move |tree| *saw.borrow_mut() = work(tree));
        in_round(review(), vec![first, turn(DECLINED, |_| {})], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();
            let left_at = left_at.borrow().clone();
            for named in [&git(&p.repo.path, &["rev-parse", at]), &left_at] {
                assert!(error.contains(named), "{what}: {error}");
            }
            assert_nothing_said(p, wf, head);

            make_again(p, if whole { &left_at } else { head });
            if !whole {
                pick_anew(&p.own(), &format!("{head}..{left_at}"));
            }
            go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

            assert_eq!(read(&format!("{}/watch-fix-1.left-out.md", wf.state.dir())), FIXED, "{what}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
        });
    }
}

/// On the run's branch, commit a.txt of eight lines, and on try-fix its third one changed. Have the run's branch get
/// that amended by the arguments amend, there or, where picked, by a pick from another branch, which goes back. Then do
/// after there, leave it and delete it. What it was left at.
fn amended_then(tree: &str, picked: bool, amend: &[&str], after: impl Fn(&str)) -> String {
    commit_text(tree, "a.txt", &eight_lines("three", "eight"));
    git(tree, &["switch", "--quiet", "-c", "try-fix"]);
    commit_text(tree, "a.txt", &eight_lines("THREE", "eight"));
    if picked {
        git(tree, &["switch", "--quiet", "-c", "better"]);
    } else {
        run_all(tree, &[&["switch", "--quiet", BRANCH], &["merge", "--quiet", "--ff-only", "try-fix"]]);
    }
    put(&format!("{tree}/a.txt"), &eight_lines("THREE better", "eight"));
    git(tree, &[&["commit", "--quiet", "--all", "--amend"], amend].concat());
    if picked {
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "better");
        run_all(tree, &[&["switch", "--quiet", "better"], &["reset", "--quiet", "--hard", "try-fix"]]);
        git(tree, &["switch", "--quiet", BRANCH]);
    }
    after(tree);
    let at = git(tree, &["rev-parse", "HEAD"]);
    run_all(tree, &[&["switch", "--quiet", "try-fix"], &["branch", "--quiet", "-D", BRANCH]]);
    at
}

/// Take back the commit HEAD is at.
fn revert_last(tree: &str) {
    git(tree, &["revert", "--no-edit", "HEAD"]);
}

#[test]
fn a_commit_whose_amended_one_the_run_s_branch_that_is_gone_changed_again_is_told_of_until_it_is_taken_over() {
    let next_line = |tree: &str| {
        revert_last(tree);
        commit_text(tree, "a.txt", &eight_lines("three", "eight").replace("four", "FOUR other"));
    };
    let same_line = |tree: &str| commit_text(tree, "a.txt", &eight_lines("other", "eight"));
    let deleted = |tree: &str| run_all(tree, &[&["rm", "--quiet", "a.txt"], &["commit", "--quiet", "-m", "gone"]]);
    let ways = [
        ("taken back, the next line changed", next_line as fn(&str)),
        ("the same line changed", same_line),
        ("the file deleted", deleted),
    ];
    for (what, after) in ways {
        for picked in [false, true] {
            let work = move |tree: &str| amended_then(tree, picked, &["-m", "better"], after);
            is_left_out_made_again(&format!("{what}, picked: {picked}"), "try-fix", work);
        }
    }
}

#[test]
fn a_commit_whose_amended_one_kept_its_subject_and_was_taken_back_is_told_of_until_it_is_taken_over() {
    for picked in [false, true] {
        let work = move |tree: &str| amended_then(tree, picked, &["--no-edit"], revert_last);
        is_left_out_made_again(&format!("picked: {picked}"), "try-fix", work);
    }
    // The other way round: the run's branch had the first one, and the amended one is left out.
    is_left_out_made_again("the first one taken back", "better", |tree| {
        commit_text(tree, "one.txt", "v1\n");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        put(&format!("{tree}/one.txt"), "v2\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        revert_last(tree);
        commit(tree, "three.txt");
        let at = git(tree, &["rev-parse", "HEAD"]);
        run_all(tree, &[&["switch", "--quiet", "better"], &["branch", "--quiet", "-D", BRANCH]]);
        at
    });
}

#[test]
fn a_pick_with_a_conflict_resolved_does_not_tell_of_which_of_two_with_the_same_subject_it_is() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        put(&format!("{tree}/a.txt"), "one\n");
        commit(tree, "one.txt");
        git(tree, &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(tree, &["switch", "--quiet", "-c", "better"]);
        // It drops a file, so that both are named.
        git(tree, &["rm", "--quiet", "one.txt"]);
        put(&format!("{tree}/a.txt"), "better\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        change(tree, "beside");
    };
    // Resolved to its own text, the pick leaves nothing of `better` to merge.
    for (text, both) in [("beside, better", true), ("beside, better", false), ("better", false)] {
        in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, _, _| {
            let error = go_on(wf).unwrap_err();
            for named in ["try-fix", "better"] {
                assert!(error.contains(&git(&p.repo.path, &["rev-parse", named])), "{text}, {both}: {error}");
            }
            pick_resolving(&p.own(), "better", text);
            if both {
                pick_resolving(&p.own(), "try-fix", "beside, one and better");
            }

            go_on(wf).unwrap_or_else(|e| panic!("{text}, {both}: {e}"));

            let report = read(&format!("{}/watch-fix-1.md", wf.state.dir()));
            assert_eq!(report, DECLINED, "{text}, {both}");
        });
    }
}

#[test]
fn a_pick_with_a_conflict_resolved_of_one_the_run_s_branch_had_is_not_that_of_another_with_its_subject() {
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "zero.txt");
        commit(tree, "one.txt");
        put(&format!("{tree}/a.txt"), "one\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(tree, &["switch", "--quiet", "-c", "better"]);
        git(tree, &["rm", "--quiet", "one.txt"]);
        put(&format!("{tree}/a.txt"), "better\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(tree, &["switch", "--quiet", BRANCH]);
        pick_anew(tree, "better");
        revert_last(tree);
        change(tree, "beside");
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, _, _| {
        let error = go_on(wf).unwrap_err();
        for named in ["try-fix", "better"] {
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", named])), "{error}");
        }
        pick_anew(&p.own(), "better~1");
        pick_resolving(&p.own(), "better", "better");

        go_on(wf).unwrap();

        // one.txt, which try-fix alone has, was left out.
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
    });
}

#[test]
fn a_second_pick_of_the_amended_one_that_went_with_the_run_s_branch_is_not_the_first_one_s() {
    for picked in [false, true] {
        for whole in [true, false] {
            let what = format!("picked: {picked}, made again whole: {whole}");
            let work = move |tree: &str| {
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
                put(&format!("{tree}/a.txt"), "one\n");
                git(tree, &["add", "a.txt"]);
                commit(tree, "one.txt");
                if picked {
                    git(tree, &["switch", "--quiet", "-c", "better"]);
                } else {
                    run_all(tree, &[&["switch", "--quiet", BRANCH], &["merge", "--quiet", "--ff-only", "try-fix"]]);
                }
                git(tree, &["rm", "--quiet", "one.txt"]);
                put(&format!("{tree}/a.txt"), "better\n");
                run_all(tree, &[&["commit", "--quiet", "--all", "--amend", "--no-edit"], &["tag", "amended"]]);
                if picked {
                    git(tree, &["switch", "--quiet", BRANCH]);
                    pick_anew(tree, "better");
                }
                revert_last(tree);
                change(tree, "beside");
                git(tree, &["tag", "left-at"]);
                run_all(tree, &[&["switch", "--quiet", "try-fix"], &["branch", "--quiet", "-D", BRANCH]]);
            };
            in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
                go_on(wf).unwrap_err();
                make_again(p, if whole { "left-at" } else { head });
                if !whole {
                    pick_anew(&p.own(), &format!("{head}..left-at"));
                }
                pick_resolving(&p.own(), "amended", "beside, better");

                go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

                // one.txt, which try-fix alone has, was left out.
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

#[test]
fn a_commit_amended_to_drop_a_file_is_not_taken_for_the_first_one_where_its_place_went_unnamed() {
    for gone in [true, false] {
        for whole in [true, false] {
            let what = format!("the run's branch gone: {gone}, whole: {whole}");
            let work = move |tree: &str| {
                git(tree, &["switch", "--quiet", "-c", "try-fix"]);
                put(&format!("{tree}/two.txt"), "two\n");
                git(tree, &["add", "two.txt"]);
                commit(tree, "one.txt");
                if gone {
                    run_all(tree, &[&["switch", "--quiet", BRANCH], &["merge", "--quiet", "--ff-only", "try-fix"]]);
                } else {
                    git(tree, &["switch", "--quiet", "-c", "better"]);
                }
                git(tree, &["rm", "--quiet", "two.txt"]);
                run_all(tree, &[&["commit", "--quiet", "--amend", "--no-edit"], &["tag", "amended"]]);
                if gone {
                    run_all(tree, &[&["switch", "--quiet", "try-fix"], &["branch", "--quiet", "-D", BRANCH]]);
                } else {
                    git(tree, &["switch", "--quiet", BRANCH]);
                }
            };
            in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
                let error = go_on(wf).unwrap_err();
                assert!(!error.contains(&git(&p.repo.path, &["rev-parse", "amended"])), "{what}: {error}");
                if gone {
                    make_again(p, head);
                }
                if whole {
                    git(&p.own(), &["merge", "--quiet", "--ff-only", "amended"]);
                } else {
                    pick_anew(&p.own(), "amended");
                }

                go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

                assert_eq!(pushed_files(p, wf, head), ["one.txt"], "{what}");
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

/// Commit a.txt on try-fix and, otherwise, on `second`, each in conflict with what the run's branch then gets.
fn two_places(tree: &str) {
    for (branch, text) in [("try-fix", "one"), ("second", "two")] {
        git(tree, &["switch", "--quiet", "-c", branch, BRANCH]);
        change(tree, text);
    }
    git(tree, &["switch", "--quiet", BRANCH]);
    change(tree, "beside");
}

#[test]
fn two_places_taken_over_one_at_a_time_with_conflicts_resolved_are_pushed_with_the_round_s_report() {
    in_round(review(), vec![turn(FIXED, two_places)], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        // The first try is given up. The second is amended, and the run told the human again before `second`.
        pick_resolving(&p.own(), "try-fix", "a try");
        git(&p.own(), &["reset", "--quiet", "--hard", "HEAD~1"]);
        pick_resolving(&p.own(), "try-fix", "another try");
        put(&format!("{}/a.txt", p.own()), "beside and one\n");
        git(&p.own(), &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        git(&p.own(), &["switch", "--quiet", "--detach", "second"]);
        go_on(wf).unwrap_err();
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        pick_resolving(&p.own(), "second", "beside, one and two");

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["a.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_place_taken_over_with_a_conflict_resolved_is_not_asked_for_with_what_the_turn_taken_again_made() {
    let second = turn(DECLINED, |tree| {
        git(tree, &["switch", "--quiet", "second"]);
        commit(tree, "more.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    });
    // A third turn would find no one to take it.
    in_round(review(), vec![turn(FIXED, two_places), second], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        pick_resolving(&p.own(), "try-fix", "beside and one");
        go_on(wf).unwrap_err();
        pick_resolving(&p.own(), "second~1", "beside, one and two");
        pick_anew(&p.own(), "second");

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["a.txt", "more.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
    });
}

#[test]
fn a_commit_amended_beside_a_branch_is_told_of_whatever_its_subject_once_that_branch_is_rebased() {
    for amend in [&["-m", "better"][..], &["--no-edit"]] {
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            commit_text(tree, "one.txt", "v1\n");
            git(tree, &["switch", "--quiet", BRANCH]);
            git(tree, &["checkout", "--quiet", "--detach", "try-fix"]);
            put(&format!("{tree}/one.txt"), "v2\n");
            git(tree, &[&["commit", "--quiet", "--all", "--amend"], amend].concat());
            git(tree, &["tag", "amended"]);
            git(tree, &["rebase", "--quiet", "main", "try-fix"]);
            git(tree, &["switch", "--quiet", BRANCH]);
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            main_moves_on(p);
            let error = go_on(wf).unwrap_err();
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", "amended"])), "{amend:?}: {error}");
            assert_nothing_said(p, wf, head);
        });
    }
}

/// Commit zero.txt and then a fix in a.txt, which the pull request's head has, on try-fix, and on `better` have that
/// one amended by change_to, which leaves tree as it is to be. Leaves tree on `better`.
fn fix_amended(tree: &str, change_to: impl Fn(&str)) {
    git(tree, &["switch", "--quiet", "-c", "try-fix"]);
    commit(tree, "zero.txt");
    change(tree, "fixed");
    git(tree, &["switch", "--quiet", "-c", "better"]);
    change_to(tree);
    git(tree, &["add", "--all"]);
    git(tree, &["commit", "--quiet", "--amend", "-m", "amended"]);
}

#[test]
fn a_commit_amended_to_rename_or_delete_a_file_of_the_head_s_is_told_of_beside_the_amended_one() {
    let picks = [&format!("{BRANCH}..better")[..]];
    let rename = |tree: &str| {
        git(tree, &["checkout", "--quiet", "HEAD~1", "--", "a.txt"]);
        git(tree, &["mv", "a.txt", "moved.txt"]);
    };
    names_both("the head's renamed", |_| {}, move |tree| fix_amended(tree, rename), &picks);
    let went_on = move |tree: &str| {
        fix_amended(tree, rename);
        commit(tree, "three.txt");
    };
    names_both("the head's renamed, and another made on that", |_| {}, went_on, &picks);
    let delete = |tree: &str| {
        git(tree, &["rm", "--quiet", "a.txt"]);
        put(&format!("{tree}/beside.txt"), "beside.txt\n");
    };
    names_both("the head's deleted", |_| {}, move |tree| fix_amended(tree, delete), &picks);
}

/// Stage in tree a submodule at s, at the commit whose id is digit throughout, which is nowhere.
fn put_submodule(tree: &str, digit: &str) {
    std::fs::create_dir_all(format!("{tree}/s")).unwrap();
    let entry = format!("160000,{},s", digit.repeat(40));
    git(tree, &["update-index", "--add", "--cacheinfo", &entry]);
}

/// Stage in tree a `.gitmodules` that has git ignore what changes in the submodule at s.
fn ignore_submodule(tree: &str) {
    put(&format!("{tree}/.gitmodules"), "[submodule \"s\"]\n\tpath = s\n\turl = ../s\n\tignore = all\n");
    git(tree, &["add", ".gitmodules"]);
}

#[test]
fn a_commit_amended_to_drop_what_it_did_to_a_submodule_that_git_is_to_ignore_is_told_of() {
    // The setting is on the run's branch as the round starts, or comes with the round's own line.
    for before in [true, false] {
        let moved_on = move |p: &Project| {
            put_submodule(&p.own(), "1");
            if before {
                ignore_submodule(&p.own());
            }
            git(&p.own(), &["commit", "--quiet", "-m", "a submodule"]);
            git(&p.own(), &["push", "--quiet", "origin", BRANCH]);
        };
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            if !before {
                ignore_submodule(tree);
                git(tree, &["commit", "--quiet", "-m", "ignored"]);
            }
            put_submodule(tree, "2");
            commit_text(tree, "a.txt", "fixed\n");
            git(tree, &["switch", "--quiet", "-c", "better"]);
            put_submodule(tree, "1");
            put(&format!("{tree}/a.txt"), "fixed otherwise\n");
            git(tree, &["add", "a.txt"]);
            git(tree, &["commit", "--quiet", "--amend", "-m", "amended"]);
        };
        names_both(&format!("ignored before: {before}"), moved_on, work, &[&format!("{BRANCH}..better")]);
    }
}

#[test]
fn a_merge_amended_to_resolve_its_conflict_better_is_all_that_is_asked_for() {
    let moved_on = |p: &Project| {
        a_changed_on_both(p);
        p.repo.commit(&[("base.txt", "base\n")], "main moved on");
    };
    let work = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        assert!(ProcessHost::local(&Interrupt::new()).git(tree, &["merge", "--quiet", "main"]).is_err(), "no conflict");
        commit_text(tree, "a.txt", "both\n");
        git(tree, &["switch", "--quiet", "-c", "better"]);
        put(&format!("{tree}/a.txt"), "both, better\n");
        git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "better"]);
    };
    let merge = ["merge", "--quiet", "--ff-only", "better"];
    takes_over_only("a merge", moved_on, work, &merge, None, &["a.txt", "base.txt"]);
}

#[test]
fn a_commit_amended_that_deletes_a_file_as_before_is_not_asked_for_beside_the_amended_one() {
    // A file made beneath it, or one the pull request's head has.
    for (file, files) in [("one.txt", &["two.txt"][..]), ("change.txt", &["change.txt", "one.txt", "two.txt"])] {
        let work = move |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            commit(tree, "one.txt");
            git(tree, &["rm", "--quiet", file]);
            commit_text(tree, "two.txt", "v1\n");
            git(tree, &["switch", "--quiet", "-c", "better"]);
            put(&format!("{tree}/two.txt"), "v2\n");
            git(tree, &["commit", "--quiet", "--all", "--amend", "-m", "v2"]);
        };
        takes_over_only_the_round_s(file, |_| {}, work, &format!("{BRANCH}..better"), None, files);
    }
}

#[test]
fn of_two_commits_and_a_squash_of_them_either_is_enough() {
    // Each branch has all of the other's work, so the error may name either.
    for (named, other) in [("try-fix", "better"), ("better", "try-fix")] {
        let work = |tree: &str| {
            git(tree, &["switch", "--quiet", "-c", "try-fix"]);
            commit(tree, "one.txt");
            commit(tree, "two.txt");
            git(tree, &["switch", "--quiet", "-c", "better", BRANCH]);
            git(tree, &["merge", "--quiet", "--squash", "try-fix"]);
            git(tree, &["commit", "--quiet", "-m", "both"]);
            git(tree, &["switch", "--quiet", BRANCH]);
        };
        in_round(review(), vec![turn(FIXED, work)], |p, wf, head, _| {
            let error = go_on(wf).unwrap_err();
            let at = |name: &str| git(&p.repo.path, &["rev-parse", name]);
            assert_ne!(error.contains(&at(named)), error.contains(&at(other)), "{error}");

            // The human takes over the one of this case, whichever the error names.
            git(&p.own(), &["cherry-pick", &format!("{BRANCH}..{named}")]);
            go_on(wf).unwrap_or_else(|e| panic!("{named}: {e}"));

            assert_eq!(pushed_files(p, wf, head), ["one.txt", "two.txt"], "{named}");
            assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED, "{named}");
        });
    }
}

/// Commits one.txt and two.txt as one, tagged first, on try-fix in tree.
fn commit_two_files(tree: &str) {
    git(tree, &["switch", "--quiet", "-c", "try-fix"]);
    put(&format!("{tree}/two.txt"), "two\n");
    git(tree, &["add", "two.txt"]);
    commit(tree, "one.txt");
    git(tree, &["tag", "first"]);
}

/// Amends the last commit in dir to one without two.txt, with its author, date and subject.
fn drop_two(dir: &str) {
    run_all(dir, &[&["rm", "--quiet", "two.txt"], &["commit", "--quiet", "--amend", "--no-edit"]]);
}

#[test]
fn a_commit_amended_where_the_round_s_log_does_not_tell_is_not_taken_for_the_first_one() {
    // How `better` gets the amended commit, with three.txt on top.
    let elsewhere = |tree: &str| {
        let other = format!("{tree}-elsewhere");
        git(tree, &["worktree", "add", "--quiet", "-b", "better", &other]);
        drop_two(&other);
        git(tree, &["worktree", "remove", &other]);
        git(tree, &["switch", "--quiet", "better"]);
        commit(tree, "three.txt");
    };
    let never_there = |tree: &str| {
        let other = format!("{tree}-elsewhere");
        git(tree, &["worktree", "add", "--quiet", "-b", "better", &other]);
        drop_two(&other);
        commit(&other, "three.txt");
        git(tree, &["worktree", "remove", &other]);
    };
    let filtered = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "better"]);
        commit(tree, "three.txt");
        let without = "git rm --quiet --cached --ignore-unmatch two.txt";
        git(tree, &["filter-branch", "--force", "--index-filter", without, "first~1..better"]);
    };
    type Work = fn(&str);
    let ways: [(&str, Work); 3] =
        [("another worktree", elsewhere), ("never switched to", never_there), ("filter-branch", filtered)];
    for (way, amend) in ways {
        for gone in [false, true] {
            let what = format!("{way}, the run's branch gone: {gone}");
            let work = move |tree: &str| {
                commit_two_files(tree);
                amend(tree);
                git(tree, &["switch", "--quiet", "try-fix"]);
                if gone {
                    git(tree, &["branch", "--quiet", "-D", BRANCH]);
                } else {
                    git(tree, &["switch", "--quiet", BRANCH]);
                }
            };
            in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
                let error = go_on(wf).unwrap_err();
                assert!(error.contains(&git(&p.repo.path, &["rev-parse", "first"])), "{what}: {error}");
                if gone {
                    make_again(p, head);
                }
                git(&p.own(), &["merge", "--quiet", "--ff-only", "better"]);

                go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

                assert_eq!(pushed_files(p, wf, head), ["one.txt", "three.txt"], "{what}");
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

#[test]
fn a_commit_amended_from_one_of_the_base_is_not_taken_over_by_that_one() {
    for second in [true, false] {
        for merged in [true, false] {
            let what = format!("another place made from the base: {second}, merged: {merged}");
            let work = move |tree: &str| {
                if second {
                    git(tree, &["switch", "--quiet", "-c", "second", "main"]);
                    commit(tree, "more.txt");
                }
                git(tree, &["switch", "--quiet", "-c", "try-fix", "main"]);
                put(&format!("{tree}/fix.txt"), "fix\n");
                git(tree, &["add", "fix.txt"]);
                run_all(tree, &[&["commit", "--quiet", "--amend", "--no-edit"], &["switch", "--quiet", BRANCH]]);
            };
            in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, _, _| {
                git(&p.repo.path, &["switch", "--quiet", "main"]);
                p.repo.commit(&[("m.txt", "m\n")], "main moved on");
                let error = go_on(wf).unwrap_err();
                assert!(error.contains(&git(&p.repo.path, &["rev-parse", "try-fix"])), "{what}: {error}");
                let from = if second { "second" } else { "main" };
                if merged {
                    git(&p.own(), &["merge", "--quiet", "--no-edit", from]);
                } else {
                    pick_anew(&p.own(), &format!("{BRANCH}..{from}"));
                }

                go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

                // fix.txt, which try-fix alone has, was left out.
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

#[test]
fn a_commit_the_human_amended_between_two_errors_is_not_taken_for_the_first_one() {
    let work = |tree: &str| {
        change(tree, "beside");
        git(tree, &["switch", "--quiet", "-c", "try-fix", "HEAD~1"]);
        put(&format!("{tree}/a.txt"), "one\n");
        git(tree, &["add", "a.txt"]);
        commit(tree, "one.txt");
    };
    in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        git(&p.own(), &["switch", "--quiet", "-c", "better"]);
        git(&p.own(), &["rm", "--quiet", "one.txt"]);
        put(&format!("{}/a.txt", p.own()), "better\n");
        git(&p.own(), &["commit", "--quiet", "--all", "--amend", "--no-edit"]);
        let error = go_on(wf).unwrap_err();
        for at in ["try-fix", "better"] {
            assert!(error.contains(&git(&p.repo.path, &["rev-parse", at])), "{at}: {error}");
        }
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        pick_resolving(&p.own(), "better", "beside, better");

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["a.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
    });
}

#[test]
fn a_try_at_a_pick_in_another_worktree_does_not_make_the_next_one_doubtful() {
    in_round(review(), vec![turn(FIXED, two_places)], |p, wf, head, _| {
        go_on(wf).unwrap_err();
        // The human leaves the run's branch free, and tries a pick on it elsewhere.
        git(&p.own(), &["switch", "--quiet", "--detach", "second"]);
        let other = format!("{}-elsewhere", p.own());
        git(&p.own(), &["worktree", "add", "--quiet", &other, BRANCH]);
        pick_resolving(&other, "try-fix", "a try");
        git(&other, &["reset", "--quiet", "--hard", "HEAD~1"]);
        git(&p.own(), &["worktree", "remove", &other]);
        go_on(wf).unwrap_err();
        git(&p.own(), &["switch", "--quiet", BRANCH]);
        pick_resolving(&p.own(), "try-fix", "beside and one");
        pick_resolving(&p.own(), "second", "beside, one and two");

        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["a.txt"]);
        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), FIXED);
    });
}

#[test]
fn a_commit_the_human_made_off_the_run_s_branch_by_its_name_is_not_taken_for_the_first_one() {
    for amended in [true, false] {
        for gone in [false, true] {
            let what = format!("amended: {amended}, the run's branch gone: {gone}");
            let work = move |tree: &str| {
                if amended {
                    git(tree, &["checkout", "--quiet", "--detach", BRANCH]);
                } else {
                    git(tree, &["switch", "--quiet", "-c", "try-fix"]);
                }
                put(&format!("{tree}/two.txt"), "two\n");
                git(tree, &["add", "two.txt"]);
                commit(tree, "one.txt");
                git(tree, &["tag", "first"]);
                if gone {
                    git(tree, &["branch", "--quiet", "-D", BRANCH]);
                }
            };
            in_round(review(), vec![turn(FIXED, work), turn(DECLINED, |_| {})], |p, wf, head, _| {
                go_on(wf).unwrap_err();
                if gone {
                    git(&p.repo.path, &["branch", BRANCH, head]);
                }
                if amended {
                    drop_two(&p.own());
                } else {
                    run_all(
                        &p.own(),
                        &[
                            &["checkout", "--quiet", "--detach", BRANCH],
                            &["cherry-pick", "--no-commit", "first"],
                            &["rm", "--quiet", "--force", "two.txt"],
                            &["commit", "--quiet", "-C", "first"],
                        ],
                    );
                }
                git(&p.own(), &["tag", "second"]);
                let error = go_on(wf).unwrap_err();
                // The first one has all the work of one made anew.
                let named = git(&p.repo.path, &["rev-parse", if amended { "second" } else { "first" }]);
                assert!(error.contains(&named), "{what}: {error}");
                git(&p.own(), &["switch", "--quiet", BRANCH]);
                git(&p.own(), &["merge", "--quiet", "--ff-only", "second"]);

                go_on(wf).unwrap_or_else(|e| panic!("{what}: {e}"));

                assert_eq!(pushed_files(p, wf, head), ["one.txt"], "{what}");
                assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED, "{what}");
            });
        }
    }
}

#[test]
fn commits_are_told_of_where_git_cannot_list_what_it_has_and_a_conflict_resolved_is_then_doubtful() {
    in_round(review(), vec![turn(FIXED, two_places), turn(DECLINED, |_| {})], |p, wf, _, _| {
        let repo = &p.repo.path;
        let gone = git(repo, &["commit-tree", "-m", "gone", "HEAD^{tree}"]);
        let broken = git(repo, &["commit-tree", "-m", "broken", "-p", &gone, "HEAD^{tree}"]);
        git(repo, &["update-ref", "refs/heads/broken", &broken]);
        std::fs::remove_file(format!("{repo}/.git/objects/{}/{}", &gone[..2], &gone[2..])).unwrap();
        let error = go_on(wf).unwrap_err();
        // Git's own error would have their ids too.
        assert!(error.contains("take over the commits there"), "{error}");
        for at in ["try-fix", "second"] {
            assert!(error.contains(&git(repo, &["rev-parse", at])), "{at}: {error}");
        }
        git(repo, &["update-ref", "-d", "refs/heads/broken"]);
        pick_resolving(&p.own(), "try-fix", "beside and one");
        pick_resolving(&p.own(), "second", "beside, one and two");

        go_on(wf).unwrap();

        assert_eq!(read(&format!("{}/watch-fix-1.md", wf.state.dir())), DECLINED);
    });
}
