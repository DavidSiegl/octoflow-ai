//! drain --issues through main's dispatch, as the tests above drive drain over specs (Drain): the fake host lists the
//! labelled issues (FakeState::issue_lists) and answers each run's read of its issue (FakeState::issues).

use super::*;
use crate::host::{BlockingIssue, GhError, Issue, IssueText, ListedIssue};

const LABEL: &str = "ready";
const PR_C: &str = "https://github.com/o/r/pull/3";

/// The page of issue n of o/r.
fn page(n: u64) -> String {
    format!("https://github.com/o/r/issues/{n}")
}

/// Issue n as gh issue list gives it: opened at minute minute of a day, blocked by the issues of blockers (number,
/// open), closed by the pull requests at prs.
fn listed(n: u64, minute: u32, blockers: &[(u64, bool)], prs: &[&str]) -> ListedIssue {
    ListedIssue {
        number: n,
        url: page(n),
        created_at: format!("2026-12-01T10:{minute:02}:00Z"),
        blocked_by: blockers.iter().map(|&(b, open)| BlockingIssue { url: page(b), open }).collect(),
        closing_prs: prs.iter().map(|p| p.to_string()).collect(),
    }
}

/// The task a run of issue n (issue_task) takes, its title and body by a writer.
fn task_of(n: u64) -> String {
    format!("Issue #{n}: Do {n}\n\nThe body of {n}.")
}

impl Drain {
    /// Have gh list issues for every listing from now on, and answer each one's read as open, by a writer.
    fn issues(&self, issues: Vec<ListedIssue>) {
        let mut host = self.cli.f.host.state();
        for issue in &issues {
            let text = |body: &str| IssueText { author: Some("alice".into()), body: body.into(), by_writer: true };
            let read = Issue {
                number: issue.number,
                title: format!("Do {}", issue.number),
                url: issue.url.clone(),
                open: true,
                body: text(&format!("The body of {}.", issue.number)),
                comments: vec![],
                default_branch: "main".into(),
            };
            host.issues.insert(issue.number, Ok(read));
        }
        host.issue_lists = VecDeque::from([Ok(issues)]);
    }

    /// drain --issues LABEL in /proj, given flags after it, each run ending by the next of outcomes.
    fn drain_issues(&self, outcomes: Vec<Outcome>, flags: &[&str]) -> Drained {
        let argv: Vec<&str> = ["drain", "--issues", LABEL, "--cwd", "/proj"].iter().chain(flags).copied().collect();
        self.drain_argv(outcomes, &argv)
    }

    /// A run of issue n saved in the project age seconds ago, with fields in place of its own.
    fn issue_run(&self, n: u64, run_id: &str, age: u64, fields: &[(&str, Value)]) {
        let issue = serde_json::json!({"number": n, "url": page(n), "default_branch": "main"});
        let fields: Vec<(&str, Value)> = std::iter::once(("issue", issue)).chain(fields.iter().cloned()).collect();
        self.saved_run(&format!("issue-{n}"), run_id, age, &fields);
    }

    /// Move the project's run run_id to /proj/pkg, a directory of its checkout kept apart
    /// (crate::project_dir::Project::apart).
    fn keep_apart(&self, run_id: &str) {
        let mut host = self.cli.f.host.state();
        let saved = host.files.shift_remove(&format!("/proj/{RUNS_DIR}/{run_id}/state.json")).unwrap();
        host.files.insert(format!("/proj/pkg/{RUNS_DIR}/{run_id}/state.json"), saved);
        host.nested = vec!["pkg".to_string()];
    }

    /// The issue number each run drain started recorded, in order.
    fn run_issues(&self) -> Vec<u64> {
        self.runs.borrow().iter().map(|(s, _)| s.issue.as_ref().expect("the run records its issue").number).collect()
    }
}

/// A1
#[test]
fn labelled_issues_run_oldest_first_each_as_its_spec_recording_its_issue() {
    let d = Drain::new();
    d.sweepable();
    // Listed out of order: drain goes by when each was opened.
    d.issues(vec![listed(5, 1, &[], &[]), listed(2, 3, &[], &[]), listed(9, 2, &[], &[])]);
    let r = d.drain_issues(vec![approved(PR_A, &[]), approved(PR_B, &[]), approved(PR_C, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [5, 9, 2]);
    assert_eq!(d.tasks(), [task_of(5), task_of(9), task_of(2)]);
    for (state, spec) in d.runs.borrow().iter() {
        let n = state.issue.as_ref().unwrap().number;
        // No interview: the issue is the contract step's file, and the run starts after it, as with --spec.
        assert_eq!(spec.as_ref(), Some(&SpecFile { path: page(n), text: task_of(n) }));
        assert_eq!((state.phase.as_str(), state.pull_request), ("build", true));
    }
    assert!(r.out.ends_with("no issue labelled \"ready\" is left to start\n"), "{}", r.out);
    assert!(d.swept());
    assert_eq!(d.cli.f.host.state().issue_list_calls[0], LABEL);
}

#[test]
fn each_issues_run_is_a_child_run_of_the_issue_as_its_spec_with_drains_flags() {
    let d = Drain::new();
    d.issues(vec![listed(4, 0, &[], &[])]);
    let seen = RefCell::new(vec![]);
    let child = |world: &Connected, args: &[String]| {
        seen.borrow_mut().push(args.to_vec());
        in_process_child(world, args)
    };
    let argv = ["drain", "--issues", LABEL, "--cwd", "/proj", "--agent", "codex"];
    let r = d.drain_children(vec![approved(PR_A, &[])], &argv, &child);
    assert_eq!(r.status, 0, "{}", r.err);
    let expected = [
        "run".to_string(),
        "--cwd=/proj".into(),
        "--agent=codex".into(),
        "--workflow=default".into(),
        "--issue=4".into(),
        format!("--run-id={}", d.run_id(0)),
        "--issue-as-spec".into(),
    ];
    assert_eq!(*seen.borrow(), [expected.to_vec()]);
}

/// A2
#[test]
fn an_issue_blocked_by_an_open_issue_waits_until_that_is_closed() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[(10, true), (11, false)], &[])]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, EXIT_WAITING, "{}", r.err);
    assert!(d.runs.borrow().is_empty());
    assert!(r.out.ends_with(&format!("#1 waits on:\n    {}: open\n", page(10))), "{}", r.out);
    // Its dry run would not start it either.
    let r = d.drain_issues(vec![], &["--dry-run"]);
    assert_eq!((r.status, r.out.as_str()), (0, "would run no issue\n"), "{}", r.err);

    d.issues(vec![listed(1, 0, &[(10, false), (11, false)], &[])]);
    let r = d.drain_issues(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
}

#[test]
fn an_issue_blocked_by_one_this_drain_ran_waits_while_that_stays_open() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[(1, true)], &[])]);
    let r = d.drain_issues(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, EXIT_WAITING, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
    assert!(r.out.ends_with(&format!("#2 waits on:\n    {}: open\n", page(1))), "{}", r.out);
}

/// A3
#[test]
fn an_issue_with_a_run_not_closed_or_an_open_closing_pull_request_is_skipped() {
    let d = Drain::new();
    let done = [("phase", Value::from(DONE)), ("pr_url", Value::from(PR_A))];
    // #1's run is done but not closed; #4's was closed.
    d.issue_run(1, "20261201-000000-111111", 10_000, &done);
    let closed: Vec<(&str, Value)> =
        done.iter().cloned().chain([("closed", Value::from("workspace closed"))]).collect();
    d.issue_run(4, "20261201-000000-444444", 10_000, &closed);
    // #2 has an open pull request closing it; #3 one merged into a branch that is not the default.
    d.pull_request(PR_A, "OPEN", &[]);
    d.pull_request(PR_B, "MERGED", &[]);
    d.issues(vec![
        listed(1, 0, &[], &[]),
        listed(2, 1, &[], &[PR_A]),
        listed(3, 2, &[], &[PR_B]),
        listed(4, 3, &[], &[]),
    ]);
    let r = d.drain_issues(vec![approved(PR_A, &[]), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [3, 4]);
    // gh is asked about each closing pull request once a listing.
    let r = d.drain_issues(vec![], &["--dry-run"]);
    assert_eq!((r.status, r.out.as_str()), (0, "would run no issue\n"), "{}", r.err);
}

#[test]
fn a_closing_pull_request_gh_cannot_tell_of_skips_its_issue() {
    let d = Drain::new();
    let unusable = Completed { status: 4, stdout: String::new(), stderr: "not logged in".into() };
    d.cli.f.host.state().pull_requests.insert(PR_A.into(), FakePr::Fails(unusable));
    d.issues(vec![listed(1, 0, &[], &[PR_A])]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert!(d.runs.borrow().is_empty());
    assert!(r.err.contains(&format!("cannot ask gh about {PR_A}")), "{}", r.err);
}

/// A4
#[test]
fn a_failed_run_of_an_issue_stops_this_drain_and_each_later_one_until_it_is_closed() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    let failed = raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")));
    let r = d.drain_issues(vec![failed], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
    let run_id = d.run_id(0);
    let why = format!("issue #1 ({}): run {run_id} failed: the Builder's pane is gone; resume it with", page(1));
    assert!(r.err.contains(&why), "{}", r.err);

    // A later drain, and its dry run, stop at it before starting anything.
    for flags in [&[][..], &["--dry-run"]] {
        let r = d.drain_issues(vec![], flags);
        assert_eq!(r.status, EXIT_ERROR, "{flags:?}: {}", r.err);
        assert!(r.err.contains(&why), "{}", r.err);
        assert!(r.err.contains(&format!("close or forget run {run_id}")), "{}", r.err);
        assert_eq!(d.run_issues(), [1]);
    }

    // Once it is closed, drain takes the issue again.
    let path = format!("/proj/{RUNS_DIR}/{run_id}/state.json");
    let mut state = d.cli.saved(&run_id);
    state.as_object_mut().unwrap().insert("closed".into(), Value::from("workspace closed"));
    d.cli.f.host.state().files.insert(path.clone(), state.to_string());
    let r = d.drain_issues(vec![approved(PR_A, &[]), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [1, 1, 2]);
}

#[test]
fn the_command_to_resume_a_failed_run_names_the_directory_it_is_in() {
    let d = Drain::new();
    let id = "20261201-000000-111111";
    d.issue_run(1, id, 10_000, &[("error", Value::from("it broke"))]);
    d.issues(vec![listed(1, 0, &[], &[])]);
    let r = d.drain_issues(vec![], &[]);
    assert!(r.err.contains("resume it with `octoflow resume 111111 --cwd /proj`, or"), "{}", r.err);
    d.keep_apart(id);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert!(r.err.contains("resume it with `octoflow resume 111111 --cwd /proj/pkg`, or"), "{}", r.err);
}

#[test]
fn a_forgotten_failed_run_no_longer_stops_drain() {
    let d = Drain::new();
    d.issue_run(1, "20261201-000000-111111", 10_000, &[("error", Value::from("it broke"))]);
    d.issues(vec![listed(1, 0, &[], &[])]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert!(r.err.contains("run 20261201-000000-111111 failed: it broke"), "{}", r.err);
    d.cli.f.host.state().files.retain(|path, _| !path.contains("20261201-000000-111111"));
    let r = d.drain_issues(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
}

#[test]
fn a_run_of_an_issue_that_does_not_succeed_stops_the_drain_with_its_status() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    let r = d.drain_issues(vec![ended(CHANGES_REQUESTED)], &[]);
    assert_eq!(r.status, EXIT_CHANGES_REQUESTED, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
    assert!(r
        .err
        .contains(&format!("did not succeed (exit status {EXIT_CHANGES_REQUESTED}), its pull request {PR_A}")));
    // Its run is done, not failed: a later drain skips the issue while the run is not closed.
    let r = d.drain_issues(vec![approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [1, 2]);
}

#[test]
fn one_ctrl_c_of_an_issues_run_that_saved_its_state_prints_its_childs_note_alone() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    let r = d.drain_issues(vec![raising(Stopped::Interrupted)], &[]);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    assert_eq!(d.run_issues(), [1]);
    let key = d.run_id(0).rsplit('-').next().unwrap().to_string();
    assert_eq!(notes(&r.err), [format!("interrupted; {HERDR_KEEPS}; resume with: octoflow resume {key} --cwd /proj")]);
}

/// A5
#[test]
fn draining_issues_writes_nothing_to_github() {
    let d = Drain::new();
    d.pull_request(PR_B, "MERGED", &[]);
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[PR_B]), listed(3, 2, &[(1, true)], &[])]);
    let r = d.drain_issues(vec![approved(PR_A, &[]), raising(Stopped::Failed(OrchestratorError::new("x")))], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    d.drain_issues(vec![], &["--dry-run"]);
    let host = d.cli.f.host.state();
    // Only reads: the issue lists, each run's read of its issue, and a pull request's state.
    assert!(host.issue_list_calls.len() >= 3);
    assert!(host.gh_calls.iter().all(|c| c[..2] == ["pr", "view"]), "{:?}", host.gh_calls);
    assert!(host.prs.is_empty() && host.pr_edits.is_empty() && host.replies.is_empty());
}

/// A7
#[test]
fn issues_with_a_directory_is_a_usage_error() {
    let config = ConfigDir::at("/nowhere");
    let parse = |argv: &[&str]| crate::cli::parse_args(argv.iter().map(OsString::from), &config);
    let e = parse(&["drain", "--issues", LABEL, ".scratch"]).unwrap_err();
    assert_eq!(e.exit_code(), 2);
    let said = e.to_string();
    assert!(said.contains("--issues <LABEL>") && said.contains("[DIR]"), "{said}");
    assert_eq!(parse(&["drain", "--issues", ""]).unwrap_err().exit_code(), 2);
    match parse(&["drain", "--issues", LABEL]).unwrap() {
        crate::cli::Command::Drain(args) => {
            assert_eq!(args.backlog, crate::cli::args::DrainBacklog::Issues(LABEL.into()));
        }
        other => panic!("{other:?}"),
    }
    // --issue-as-spec is drain's, for a run of an issue.
    assert_eq!(parse(&["run", "--issue-as-spec", "a task"]).unwrap_err().exit_code(), 2);
}

/// A8
#[test]
fn a_dry_run_over_a_label_no_issue_has_runs_nothing_and_writes_nothing() {
    let d = Drain::new();
    d.issues(vec![]);
    let writes = d.cli.f.host.state().writes.len();
    let r = d.drain_issues(vec![], &["--dry-run"]);
    assert_eq!((r.status, r.out.as_str()), (0, "would run no issue\n"), "{}", r.err);
    assert_eq!(d.cli.f.host.state().writes.len(), writes);
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[]), listed(3, 2, &[], &[])]);
    let r = d.drain_issues(vec![], &["--dry-run", "--jobs", "2", "--worktree"]);
    assert_eq!(r.out, "would run, in order: #1, #2, #3\nwould start at once: #1, #2\n", "{}", r.err);
    assert!(d.runs.borrow().is_empty());
}

#[test]
fn issues_that_cannot_be_listed_stop_drain_before_anything_runs() {
    let d = Drain::new();
    let unusable = GhError::Unusable(OrchestratorError::new("gh issue list failed with status 4: not logged in"));
    d.cli.f.host.state().issue_lists = VecDeque::from([Err(unusable)]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    assert!(r.err.contains("could not list the open issues labelled \"ready\": gh issue list failed"), "{}", r.err);
}

#[test]
fn a_listing_that_fails_mid_drain_goes_on_with_the_last() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    let failed = GhError::Failed(OrchestratorError::new("gh issue list: timed out"));
    let lists = {
        let mut host = d.cli.f.host.state();
        let first = host.issue_lists.pop_front().unwrap();
        VecDeque::from([first.clone(), Err(failed), first])
    };
    d.cli.f.host.state().issue_lists = lists;
    let r = d.drain_issues(vec![approved(PR_A, &[]), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [1, 2]);
    assert!(r.err.contains("timed out; going on with the last list"), "{}", r.err);
}

/// Review 525 F1: a done run of an issue that this release cannot read is not started over, though close never closed
/// it; one whose state, as far as it reads, records that close closed it is.
#[test]
fn an_issue_whose_run_cannot_be_read_is_skipped_unless_that_run_was_closed() {
    let d = Drain::new();
    for (n, run_id, closed) in [(1, "20261201-000000-111111", false), (2, "20261201-000000-222222", true)] {
        let mut saved = serde_json::from_str::<Value>(&RunState::new(run_id, "t", "/proj").to_text()).unwrap();
        let fields = saved.as_object_mut().unwrap();
        // Saved by a release whose state this one cannot read.
        fields.remove("format");
        fields.insert("phase".into(), Value::from(DONE));
        fields.insert("issue".into(), serde_json::json!({"number": n, "url": page(n), "default_branch": "main"}));
        if closed {
            fields.insert("closed".into(), Value::from("workspace closed"));
        }
        d.cli.save(&saved, HEARTBEAT_SECONDS + STALE_SECONDS);
    }
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    let r = d.drain_issues(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [2]);
    assert!(r.out.contains("#1: skipped: its run 20261201-000000-111111 is unreadable, not closed\n"), "{}", r.out);
}

#[test]
fn an_issue_with_an_open_run_in_a_directory_kept_apart_below_the_top_level_is_skipped() {
    let d = Drain::new();
    let id = "20261201-000000-111111";
    d.issue_run(1, id, 10_000, &[]);
    d.keep_apart(id);
    d.issues(vec![listed(1, 0, &[], &[])]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert!(r.out.contains(&format!("#1: skipped: its run {id} is ")), "{}", r.out);
}

/// Review 525 F2: an issue a run would refuse, no writer having written any of it, is skipped and named, rather than
/// started as a run that saves no state and so stops every later drain at it.
#[test]
fn an_issue_no_writer_wrote_is_skipped_and_named_without_a_run() {
    let d = Drain::new();
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[])]);
    {
        let mut host = d.cli.f.host.state();
        let Some(Ok(issue)) = host.issues.get_mut(&1) else { panic!("issue 1 is answered") };
        issue.body.by_writer = false;
    }
    for _ in 0..2 {
        let r = d.drain_issues(vec![], &["--dry-run"]);
        assert_eq!((r.status, r.out.as_str()), (0, "would run, in order: #2\n"), "{}", r.err);
    }
    let r = d.drain_issues(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.run_issues(), [2]);
    let why = format!("#1: skipped: issue #1 ({}) has no text by anyone with write access", page(1));
    assert!(r.out.contains(&why), "{}", r.out);
    assert!(r.out.ends_with("no issue labelled \"ready\" is left to start\n"), "{}", r.out);
}

/// Review 525 F3: what drain skipped, and why, is printed once it can start nothing.
#[test]
fn the_issues_drain_skipped_are_named_with_why_at_its_end() {
    let d = Drain::new();
    d.issue_run(1, "20261201-000000-111111", 10_000, &[("phase", Value::from(DONE)), ("pr_url", Value::from(PR_B))]);
    d.pull_request(PR_A, "OPEN", &[]);
    d.issues(vec![listed(1, 0, &[], &[]), listed(2, 1, &[], &[PR_A]), listed(3, 2, &[(9, true)], &[])]);
    let r = d.drain_issues(vec![], &[]);
    assert_eq!(r.status, EXIT_WAITING, "{}", r.err);
    let expected = format!(
        "#1: skipped: its run 20261201-000000-111111 is finished, not closed\n#2: skipped: pull request {PR_A} closes \
         it\n#3 waits on:\n    {}: open\n",
        page(9)
    );
    assert!(r.out.ends_with(&expected), "{}", r.out);
}
