//! A review round whose report says `fixed` but which would leave the pull request's files as they are: its role is
//! asked once more before anything is pushed or posted, and what it then reports is posted as written.
//!
//! Not here: commits left off the run's branch, which stop the round first (left_off_branch.rs).

use super::left_off_branch::{
    assert_nothing_said, commit, git, go_on, in_round, pushed_files, review, DECLINED, FIXED as FIXED_FIRST,
};
use super::pull_request::BRANCH;
use super::watch::{answered, answering, asked, merged, mid_fix, open, open_at, review_turn, thread, FIXED, PUBLISHED};
use super::*;
use crate::host::tests::{put, read};
use crate::host::{CheckOutcome, ReviewThread};
use crate::state::{FixCause, FixEnd};
use crate::workflow::Workflow;
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};

/// The second report of the tests' rounds.
const FIXED_NOW: &str = "## Thread 1\nAnswer: fixed\n\nMade it this time.\n";

/// The turn of fix round 1 that does work in the round's worktree and writes report, its prompt kept in prompts.
fn turn(report: &'static str, prompts: &Rc<RefCell<Vec<String>>>, work: impl Fn(&str) + 'static) -> Turn {
    let turn: Turn = Box::new(move |_, state, _| {
        work(state.work_dir());
        put(&format!("{}/watch-fix-1.md", state.dir()), report);
        "done".to_string()
    });
    recording(turn, prompts)
}

/// The turn that makes the change and says so.
fn makes_the_change(prompts: &Rc<RefCell<Vec<String>>>) -> Turn {
    turn(FIXED_NOW, prompts, |tree| put(&format!("{tree}/fixed.txt"), "fixed\n"))
}

/// Assert that the round pushed fixed.txt and answered by its second report, for which prompts, all it was sent, asked
/// once, the first one moved aside.
fn assert_asked_once_more(wf: &Workflow, prompts: &Rc<RefCell<Vec<String>>>) {
    let report = format!("{}/watch-fix-1.md", wf.state.dir());
    assert_eq!(read(&report), FIXED_NOW);
    assert_eq!(wf.state.watch_fixes[0].replies, BTreeMap::from([("T1".into(), "Made it this time.".into())]));
    let aside = report.replace(".md", ".unchanged.md");
    assert_eq!(read(&aside), FIXED_FIRST);
    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    assert!(prompts[1].contains(&format!("Your report, moved to {aside}, answers")), "{prompts:?}");
}

#[test]
fn a_round_whose_rebased_branch_was_reset_at_the_resume_is_asked_once_more() {
    let prompts = seen();
    let rebases = |tree: &str| {
        commit(tree, "fixed.txt");
        git(tree, &["rebase", "--quiet", "other"]);
    };
    in_round(review(), vec![turn(FIXED_FIRST, &prompts, rebases), makes_the_change(&prompts)], |p, wf, head, _| {
        git(&p.repo.path, &["switch", "--quiet", "other"]);
        commit(&p.repo.path, "newer.txt");

        let refused = go_on(wf).unwrap_err();
        assert!(refused.contains("non-fast-forward") && !refused.contains("is no longer at"), "{refused}");
        assert_nothing_said(p, wf, head);
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["fixed.txt"]);
        assert_asked_once_more(wf, &prompts);
    });
}

#[test]
fn a_round_whose_branch_its_role_put_back_at_the_head_is_asked_once_more() {
    let moved_back: &'static [&[&str]] =
        &[&["switch", "--quiet", "--detach", "other"], &["branch", "--force", BRANCH, "HEAD@{2}"]];
    let made_again: &'static [&[&str]] = &[
        &["switch", "--quiet", "--detach", "other"],
        &["branch", "--quiet", "-D", BRANCH],
        &["branch", BRANCH, "HEAD@{2}"],
    ];
    for commands in [moved_back, made_again] {
        let prompts = seen();
        let work = move |tree: &str| {
            commit(tree, "fixed.txt");
            for command in commands {
                git(tree, command);
            }
        };
        in_round(review(), vec![turn(FIXED_FIRST, &prompts, work), makes_the_change(&prompts)], |p, wf, head, _| {
            let elsewhere = go_on(wf).unwrap_err();
            assert!(elsewhere.contains(&format!("is not on {BRANCH}, the run's branch")), "{elsewhere}");
            assert_nothing_said(p, wf, head);
            assert_eq!(p.branch_commits().0.as_deref(), Some(head));

            git(&p.own(), &["switch", "--quiet", BRANCH]);
            go_on(wf).unwrap();

            assert_eq!(pushed_files(p, wf, head), ["fixed.txt"]);
            assert_asked_once_more(wf, &prompts);
        });
    }
}

#[test]
fn a_round_whose_commits_undo_each_other_is_asked_once_more() {
    let prompts = seen();
    let undoes = |tree: &str| {
        commit(tree, "fixed.txt");
        git(tree, &["revert", "--no-edit", "HEAD"]);
    };
    in_round(review(), vec![turn(FIXED_FIRST, &prompts, undoes), makes_the_change(&prompts)], |p, wf, head, _| {
        go_on(wf).unwrap();

        assert_eq!(pushed_files(p, wf, head), ["fixed.txt"]);
        assert_asked_once_more(wf, &prompts);
    });
}

#[test]
fn a_round_that_pushes_a_change_or_says_fixed_of_none_takes_no_second_turn() {
    for (report, changes) in [(FIXED_NOW, true), (DECLINED, false)] {
        let prompts = seen();
        let work = move |tree: &str| {
            if changes {
                put(&format!("{tree}/fixed.txt"), "fixed\n");
            }
        };
        in_round(review(), vec![turn(report, &prompts, work)], |_, wf, _, _| {
            go_on(wf).unwrap();

            assert_eq!(prompts.borrow().len(), 1);
            assert_eq!(wf.state.watch_fixes[0].replies.len(), 1);
            assert_eq!(matches!(wf.state.watch_fixes[0].ended, Some(FixEnd::Pushed(_))), changes);
        });
    }
}

#[test]
fn a_turn_taken_again_after_the_second_one_s_commits_were_left_out_has_a_retry() {
    let prompts = seen();
    let elsewhere = |tree: &str| {
        git(tree, &["switch", "--quiet", "-c", "try-fix"]);
        commit(tree, "fixed.txt");
        git(tree, &["switch", "--quiet", BRANCH]);
    };
    let turns = vec![
        turn(FIXED_FIRST, &prompts, |_| ()),
        turn(FIXED_NOW, &prompts, elsewhere),
        turn("I looked.\n", &prompts, |_| ()),
        turn(DECLINED, &prompts, |_| ()),
    ];
    in_round(review(), turns, |p, wf, head, _| {
        let left_off = go_on(wf).unwrap_err();
        assert!(left_off.contains("made commits"), "{left_off}");
        assert_nothing_said(p, wf, head);

        go_on(wf).unwrap();

        let prompts = prompts.borrow();
        assert_eq!(prompts.len(), 4, "{prompts:?}");
        assert!(prompts[3].contains("gives no answer to thread 1 of"), "{prompts:?}");
        assert_eq!(wf.state.watch_fixes[0].replies, BTreeMap::from([("T1".into(), "No.".into())]));
    });
}

/// A run interrupted in a review round of threads T1 and, with two, T2, whose looks find the pull request at PUBLISHED
/// and then merged; its Builder, prompted for the round's report, has not written it. With asked_again, its first
/// report was moved aside.
fn interrupted(two: bool, asked_again: bool) -> Fixture {
    let mut ids = vec!["T1".to_string()];
    let (mut before, mut after): (Vec<ReviewThread>, Vec<ReviewThread>) = (vec![asked()], vec![answered()]);
    if two {
        ids.push("T2".into());
        before.push(thread("T2", &[("c2", "owner")], true));
        after.push(thread("T2", &[("c2", "owner"), ("reply-2", "owner")], true));
    }
    let looks = vec![Ok(open(CheckOutcome::Passed)), Ok(merged(0, Some(CheckOutcome::Passed)))];
    let mut f = mid_fix(FixCause::Review(ids), looks, true);
    f.state.answer_reviews = true;
    f.host.state().review_threads = VecDeque::from([Ok(before), Ok(after)]);
    if asked_again {
        f.put(&format!("{}/watch-fix-1.unchanged.md", f.state.dir()), FIXED_FIRST);
        f.state.retried = vec!["watch-fix-1.md".into()];
    }
    f
}

/// The turn that writes report as fix round 1's and changes nothing.
fn only_reports(f: &Fixture, report: &'static str) -> Turn {
    writes(
        {
            let dir = f.state.dir();
            move |_| format!("{dir}/watch-fix-1.md")
        },
        report,
        "done",
    )
}

/// The replies f's run posted, each by its first line.
fn posted(f: &Fixture) -> Vec<String> {
    f.host.state().replies.iter().map(|reply| reply.body.lines().next().unwrap().to_string()).collect()
}

#[test]
fn a_second_report_of_fixed_without_a_change_is_posted_as_written() {
    let f = interrupted(false, false);
    f.play("build", vec![only_reports(&f, FIXED_FIRST), only_reports(&f, FIXED_NOW)]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    assert_eq!(posted(&f), ["Made it this time."]);
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], "answered");
    let said =
        "[build] watch-fix-1.md answers thread 1 fixed, but the pull request's files are unchanged; moved it to \
                watch-fix-1.unchanged.md, prompting once more";
    assert!(f.told.lines().contains(&said.to_string()), "{:?}", f.told.lines());
}

#[test]
fn a_resume_during_or_after_the_second_turn_asks_no_third_time() {
    let during = interrupted(false, true);
    let prompts = seen();
    during.play("build", vec![recording(only_reports(&during, FIXED_NOW), &prompts)]);
    assert_eq!(during.workflow(during.as_saved()).run(), verdict(APPROVE));
    assert!(prompts.borrow()[0].contains("watch-fix-1.unchanged.md"), "{:?}", prompts.borrow());
    assert_eq!(posted(&during), ["Made it this time."]);

    // No turn is played: one would fail the run.
    let after = interrupted(false, true);
    after.put(&format!("{}/watch-fix-1.md", after.state.dir()), FIXED_NOW);
    assert_eq!(after.workflow(after.as_saved()).run(), verdict(APPROVE));
    assert_eq!(posted(&after), ["Made it this time."]);
}

#[test]
fn a_second_report_that_leaves_a_thread_out_is_not_asked_for_again() {
    let f = interrupted(true, false);
    let both = "## Thread 1\nAnswer: fixed\n\nDone.\n\n## Thread 2\nAnswer: declined\n\nNo.\n";
    f.play("build", vec![only_reports(&f, both), only_reports(&f, FIXED_NOW)]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(posted(&f), ["Made it this time.", "The Builder gave no answer."]);
}

#[test]
fn a_resume_of_a_round_that_posted_a_part_of_its_replies_posts_the_rest_without_a_turn() {
    // As a release that did not ask once more saved it: pushed at the head, nothing changed.
    let mut f = interrupted(true, false);
    f.state.watch_fixes[0].pushed = Some(PUBLISHED.into());
    f.state.watch_fixes[0].replies = BTreeMap::from([("T1".into(), "reply-0".into())]);
    let both = "## Thread 1\nAnswer: fixed\n\nDone.\n\n## Thread 2\nAnswer: fixed\n\nToo.\n";
    f.put(&format!("{}/watch-fix-1.md", f.state.dir()), both);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(posted(&f), ["Too."]);
}

#[test]
fn with_the_gate_the_second_turn_is_judged_anew() {
    use CheckOutcome::Passed;
    let looks = vec![Ok(open(Passed)), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))];
    let f = answering(looks, vec![vec![asked()], vec![answered()]]).gated();
    // The run's own gate; the first turn's, answered without a change; then the second turn's, passed.
    f.judging(vec![green(), red(), green(), green()]);
    let dir = f.state.dir();
    let to = {
        let dir = dir.clone();
        move |_: &RunState| format!("{dir}/watch-fix-1-1.md")
    };
    let second = review_turn(&f, 1, FIXED_NOW, true);
    f.play("build", vec![only_reports(&f, FIXED_FIRST), writes(to, "It should stand.", "done"), second]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));

    assert_eq!(posted(&f), ["Made it this time."]);
    let saved = f.saved();
    assert_eq!((&saved["quality_round"], &saved["watch_fixes"][0]["quality_round_before"]), (&4.into(), &3.into()));
    let files = &f.host.state().files;
    assert!(files.contains_key(&format!("{dir}/watch-fix-1-1.unchanged.md")));
    assert!(!files.contains_key(&format!("{dir}/watch-fix-1-1.md")));
    assert_eq!(text(&saved, "phase"), Some("done".into()));
}
