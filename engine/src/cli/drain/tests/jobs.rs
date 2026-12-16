//! drain --jobs N, several runs at once, on the world of the tests beside it. The fixture's children (Played) play
//! each run when drain waits for it, in the order they started, so what has started by the time a run plays is told by
//! the Run: lines drain wrote before starting each.

use super::*;

const PR_C: &str = "https://github.com/o/r/pull/3";

/// Whether drain has started a run of slug: its spec has a Run: line.
fn started(d: &Drain, slug: &str) -> bool {
    d.header(slug).1.is_some()
}

/// outcome, once it has noted, as its run plays, which of slugs have started (started).
fn noting(
    d: &Rc<Drain>,
    slugs: &'static [&'static str],
    seen: &Rc<RefCell<Vec<Vec<bool>>>>,
    outcome: Outcome,
) -> Outcome {
    let (d, seen) = (Rc::clone(d), Rc::clone(seen));
    after(move || seen.borrow_mut().push(slugs.iter().map(|s| started(&d, s)).collect()), outcome)
}

#[test]
fn two_of_three_start_at_once_and_the_third_once_one_ends() {
    let d = Rc::new(Drain::new());
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    let seen = Rc::new(RefCell::new(vec![]));
    let abc = &["a", "b", "c"];
    let outcomes = vec![
        noting(&d, abc, &seen, approved(PR_A, &[])),
        noting(&d, abc, &seen, approved(PR_B, &[])),
        approved(PR_C, &[]),
    ];
    let r = d.drain(outcomes, &["--worktree", "-j", "2"]);
    assert_eq!(r.status, 0, "{}", r.err);
    // As a plays, a and b have started and c waits for a slot; once a ended, c took it, before b ended.
    assert_eq!(*seen.borrow(), [vec![true, true, false], vec![true, true, true]]);
    assert_eq!(d.tasks(), ["First", "Second", "Third"]);
    for (slug, n, pr) in [("a", 0, PR_A), ("b", 1, PR_B), ("c", 2, PR_C)] {
        assert_eq!(d.header(slug), (some(SPEC_IN_REVIEW), Some(d.run_id(n)), some(pr)));
    }
    assert!(r.out.ends_with("all specs cleared\n"), "{}", r.out);
}

#[test]
fn an_item_blocked_by_a_running_one_waits_for_its_end() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a"]));
    d.spec("c", &ready("Third"));
    let seen = Rc::new(RefCell::new(vec![]));
    let abc = &["a", "b", "c"];
    // a watches its pull request merge, so it ends done, which frees b in the same drain.
    let outcomes = vec![
        noting(&d, abc, &seen, approved(PR_A, &[])),
        noting(&d, abc, &seen, approved(PR_C, &[])),
        approved(PR_B, &[]),
    ];
    let r = d.drain(outcomes, &["--worktree", "--watch-pr", "-j", "2"]);
    assert_eq!(r.status, 0, "{}", r.err);
    // While a runs, b waits though a slot is free for it; c takes that slot instead, and b starts once a ended.
    assert_eq!(*seen.borrow(), [vec![true, false, true], vec![true, true, true]]);
    assert_eq!(d.tasks(), ["First", "Third", "Second"]);
    assert_eq!(d.status_pr("b"), (some(SPEC_DONE), some(PR_B)));
}

#[test]
fn a_failure_starts_nothing_new_while_the_running_one_finishes_and_is_recorded() {
    let d = Drain::new();
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    let failed = raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")));
    let r = d.drain(vec![failed, approved(PR_B, &[])], &["--worktree", "-j", "2"]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert_eq!(d.tasks(), ["First", "Second"]);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(d.run_id(0)), None));
    assert_eq!(d.header("b"), (some(SPEC_IN_REVIEW), Some(d.run_id(1)), some(PR_B)));
    assert_eq!(d.header("c"), (some(SPEC_READY), None, None));
    assert!(r.err.contains("a is ready-for-human\n"), "{}", r.err);
    // The run's own error, on its standard error, carries its slug as its output lines do.
    assert!(r.err.contains("[a] error: the Builder's pane is gone\n"), "{}", r.err);
    assert!(r.out.contains(&format!("b: ready-for-agent -> in-review  {PR_B}\n")), "{}", r.out);
    assert!(!r.out.contains("all specs cleared"), "{}", r.out);
}

#[test]
fn of_two_runs_that_stop_the_drain_the_first_recorded_gives_its_exit_status() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let failed = raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")));
    let r = d.drain(vec![ended(CHANGES_REQUESTED), failed], &["--worktree", "-j", "2"]);
    assert_eq!(r.status, EXIT_CHANGES_REQUESTED, "{}", r.err);
    assert_eq!(d.status_pr("a"), (some(SPEC_FOR_HUMAN), some(PR_A)));
    assert_eq!(d.status_pr("b"), (some(SPEC_FOR_HUMAN), None));
}

#[test]
fn a_ctrl_c_interrupts_every_run_and_drain_waits_for_each_to_save() {
    let d = Rc::new(Drain::new());
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    // The terminal's Ctrl-C reaches drain and both its children, each of which saves its run as interrupted. The
    // fixture plays one child at a time, so a's run takes it first, as its exit status tells drain, and drain's own
    // interrupt is raised while b's plays, which a child started after it would never have seen.
    let dd = Rc::clone(&d);
    let second = after(move || dd.cli.f.interrupt.raise(), raising(Stopped::Interrupted));
    let r = d.drain(vec![raising(Stopped::Interrupted), second], &["--worktree", "-j", "2"]);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    assert_eq!(d.tasks(), ["First", "Second"]);
    for (slug, n) in [("a", 0), ("b", 1)] {
        let run_id = d.run_id(n);
        // Each keeps its Run: line, by which the next drain picks the run up, and its run saved as interrupted.
        assert_eq!(d.header(slug), (some(SPEC_READY), Some(run_id.clone()), None));
        assert_eq!(d.cli.saved(&run_id).get("error").map(Value::text).as_deref(), Some("interrupted"));
    }
    assert_eq!(d.header("c"), (some(SPEC_READY), None, None));
    // Two runs to resume, which the next drain does: after each child's note, drain's names neither.
    let notes = notes(&r.err);
    assert_eq!(notes.len(), 3, "{}", r.err);
    assert!(notes[0].starts_with("[a] interrupted; ") && notes[1].starts_with("[b] interrupted; "), "{notes:?}");
    assert_eq!(notes[2], format!("interrupted; {HERDR_KEEPS}"));
}

#[test]
fn a_ctrl_c_that_interrupts_one_run_above_one_job_names_it() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    // a has finished by the time the Ctrl-C comes, so b is the only run it interrupts.
    let dd = Rc::clone(&d);
    let second = after(move || dd.cli.f.interrupt.raise(), raising(Stopped::Interrupted));
    let r = d.drain(vec![approved(PR_A, &[]), second], &["--worktree", "-j", "2"]);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(d.run_id(0)), some(PR_A)));
    let run_id = d.run_id(1);
    assert_eq!(d.header("b"), (some(SPEC_READY), Some(run_id.clone()), None));
    // The one run to resume is named, with its command, by its child's note alone.
    let key = run_id.rsplit('-').next().unwrap();
    let note = format!("[b] interrupted; {HERDR_KEEPS}; resume with: octoflow resume {key} --cwd /proj");
    assert_eq!(notes(&r.err), [note]);
}

#[test]
fn above_one_job_each_line_a_run_prints_carries_its_slug() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let r = d.drain(vec![approved(PR_A, &[]), approved(PR_B, &[])], &["--worktree", "-j", "2"]);
    assert_eq!(r.status, 0, "{}", r.err);
    let expected = format!(
        "[a] APPROVE: {PR_A}\n[b] APPROVE: {PR_B}\na: ready-for-agent -> in-review  {PR_A}\n\
         b: ready-for-agent -> in-review  {PR_B}\nall specs cleared\n"
    );
    assert_eq!(r.out, expected);
}

#[test]
fn a_dry_run_above_one_job_lists_the_first_wave() {
    let d = Drain::new();
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    let r = d.drain(vec![], &["--worktree", "-j", "2", "--dry-run"]);
    assert_eq!((r.status, r.out.as_str()), (0, "would run, in order: a, b, c\nwould start at once: a, b\n"));
    // More jobs than items: each starts at once. One job lists the order alone, as before --jobs.
    let r = d.drain(vec![], &["--worktree", "-j", "5", "--dry-run"]);
    assert_eq!(r.out, "would run, in order: a, b, c\nwould start at once: a, b, c\n");
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!(r.out, "would run, in order: a, b, c\n");
}

#[test]
fn jobs_default_to_one_and_above_one_need_a_worktree() {
    let config = ConfigDir::at("/nowhere");
    let parsed = |argv: &[&str]| crate::cli::args::parse_args(argv.iter().map(OsString::from), &config);
    let jobs = |argv: &[&str]| match parsed(argv) {
        Ok(crate::cli::Command::Drain(args)) => args.jobs,
        other => panic!("{other:?}"),
    };
    assert_eq!(jobs(&["drain"]), 1);
    assert_eq!(jobs(&["drain", "-j", "1"]), 1);
    assert_eq!(jobs(&["drain", "--jobs", "3", "--worktree"]), 3);
    let e = parsed(&["drain", "-j", "2", "--dry-run"]).unwrap_err().to_string();
    assert!(e.contains("--jobs above 1 needs --worktree"), "{e}");
    assert!(parsed(&["drain", "-j", "0", "--worktree"]).is_err());
}

#[test]
fn of_two_errors_the_first_is_returned_and_the_other_printed() {
    let failed = |e: &str| Err(Stop::Failed(OrchestratorError::new(e)));
    let cli = Cli::new();
    let ended = cli.with(|world| {
        let mut stops = Stops::default();
        stops.record(world, failed("first"));
        stops.record(world, failed("second"));
        stops.end(world)
    });
    assert!(matches!(ended, Err(Stop::Failed(e)) if e.0 == "first"));
    assert_eq!(*cli.err.borrow(), "error: second\n");
}

#[test]
fn an_error_an_interrupt_takes_the_place_of_is_printed() {
    let cli = Cli::new();
    let ended = cli.with(|world| {
        let mut stops = Stops::default();
        stops.record(world, Err(Stop::Failed(OrchestratorError::new("a header that cannot be written"))));
        stops.record(world, Err(Stop::Interrupted(None)));
        stops.end(world)
    });
    assert!(matches!(ended, Err(Stop::Interrupted(None))));
    assert_eq!(*cli.err.borrow(), "error: a header that cannot be written\n");
}
