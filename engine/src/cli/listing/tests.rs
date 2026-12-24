//! What `list`, `list --json`, `show` and `metrics` print. A run's health is crate::runs'; a blocked run's wait is
//! listed here from a state built by hand like the one crate::workflow's blocked tests save.
//!
//! These give --cwd /proj, which the FakeHost resolves to itself. The case of show on a machine runs show_run on a
//! ProcessHost over an ssh that runs each command here, on a project in a TempDir, rather than through main, whose
//! connect would ask herdr for the machine.

use std::rc::Rc;

use super::*;
use crate::cli::fixture::Cli;
use crate::constants::{APPROVE, CHANGES_REQUESTED, EXIT_ERROR, STALE_SECONDS};
use crate::host::fake::{FakeHost, FakePr, BASE_COMMIT, HOST_EPOCH};
use crate::host::{Completed, ProcessHost};
use crate::interrupt::Interrupt;
use crate::json::{Object, ValueExt};
use crate::state::{BRANCH_PUSHED_ONLY, NOTHING_TO_PUBLISH};
use crate::test_support::{accepting, impl_, read_saved, solo, TempDir};
use crate::timestamp::iso_utc;
use crate::workflow_file::workflow_definition;

const RUN_ID: &str = "20260930-070000-c0ffee";
const PR_URL: &str = "https://github.com/o/r/pull/7";
const QUESTION: &str = "which database?";
const SHOW_ID: &str = "20260929-120000-a1b2c3";
const SHOW_DIR: &str = "/proj/.octoflow-ai/runs/20260929-120000-a1b2c3";
/// A Jenkins job a run saved before 0.72.0 removed the Jenkins quality gate; listings still show it.
const JOB: &str = "Octoflow-AI/octoflow-ai-quality";

/// The keys of a run record, in the order run_record gives them.
const RUN_RECORD_KEYS: [&str; 33] = [
    "id",
    "key",
    "task",
    "workflow",
    "steps",
    "pull_request",
    "phase",
    "round",
    "quality_round",
    "role",
    "pane",
    "agents",
    "backend",
    "health",
    "health_reason",
    "condition",
    "heartbeat_age",
    "waiting",
    "verdict",
    "verdicts",
    "verdict_words",
    "error",
    "closed",
    "branch",
    "worktree",
    "pr",
    "nothing_to_publish",
    "push_only",
    "watch",
    "watch_words",
    "turns",
    "resume_command",
    "resumable",
];

/// The default workflow's steps as a run record gives them for a run without the quality gate.
const DEFAULT_STEPS: &str = r#"[
    {"id": "spec", "role": "spec", "role_label": "Spec Collector", "loop_to": null, "quality_gated": false},
    {"id": "build", "role": "build", "role_label": "Builder", "loop_to": null, "quality_gated": false},
    {"id": "review", "role": "review", "role_label": "Reviewer", "loop_to": "build", "quality_gated": false}
]"#;

/// JSON text as a value.
fn json(text: &str) -> Value {
    serde_json::from_str::<Value>(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// The state.json of a run of phase in round 1, its owner, error and verdict null.
fn run(phase: &str) -> Value {
    let mut state = RunState::new(RUN_ID, "add a rate limiter", "/proj");
    (state.phase, state.round) = (phase.to_string(), 1);
    state.to_json()
}

/// The saved runs of state.json objects, each with its age.
fn saved_runs(runs: &[(u64, Value)]) -> Vec<SavedRun> {
    runs.iter().map(|(age, state)| read_saved(*age, state)).collect()
}

/// state with each of fields set, replacing a field it has.
fn with(state: Value, fields: &[(&str, Value)]) -> Value {
    let Value::Object(mut map) = state else { panic!("a state is an object") };
    for (key, value) in fields {
        map.insert(key.to_string(), value.clone());
    }
    Value::Object(map)
}

/// The owner record of a run on this machine, "here".
fn me() -> Value {
    json(r#"{"host": "here", "pid": 4242, "started_at": "2026-09-30T07:00:00+00:00"}"#)
}

/// A run in build owned by me().
fn mine() -> Value {
    with(run("build"), &[("owner", me())])
}

/// A BLOCKED report's wait, as the Workflow saves it.
fn block() -> Value {
    json(&format!(r#"{{"file": "build-1.md", "question": "{QUESTION}", "k": 1}}"#))
}

/// run_record of the state.json state, saved age seconds ago, on this machine "here" where every pid is alive or none
/// is.
fn typed(state: &Value, age: u64, alive: bool, target: &[&str]) -> RunRecord {
    let target: Vec<String> = target.iter().map(|s| s.to_string()).collect();
    run_record(&read_saved(age, state), ThisMachine::new("here", &move |_| alive, &|_| None), &target)
}

/// typed's record as `list --json` prints it.
fn record(state: &Value, age: u64, alive: bool, target: &[&str]) -> Object {
    let Value::Object(record) = typed(state, age, alive, target).to_json() else { panic!("a record is an object") };
    record
}

/// record's value of key.
fn key(record: &Object, key: &str) -> Value {
    record.get(key).unwrap_or_else(|| panic!("no {key}")).clone()
}

/// A world whose every pid is alive.
fn alive() -> Cli {
    let mut cli = Cli::new();
    cli.f.pid_alive = Box::new(|_| true);
    cli
}

/// The run lines print_runs prints for runs, without the task lines under them, every pid alive.
fn listed(runs: &[(u64, Value)], target: &[&str]) -> Vec<String> {
    let cli = alive();
    let target: Vec<String> = target.iter().map(|s| s.to_string()).collect();
    cli.with(|world| print_runs(world, &saved_runs(runs), &target));
    cli.lines().into_iter().step_by(2).collect()
}

// -- How list prints runs --------------------------------------------------------------------------------------------

#[test]
fn print_runs_lists_each_run_and_its_task() {
    let runs = [
        (STALE_SECONDS + 1, run("spec")),
        (40, mine()),
        (1_000_000, with(run("done"), &[("verdict", Value::from(APPROVE))])),
        (1_000_000, with(run("build"), &[("error", Value::from("interrupted"))])),
    ];
    assert_eq!(listed(&runs, &["--machine", "remote", "--cwd", "~/proj"]), [
        "20260930-070000-c0ffee  spec     round 1  stale: no heartbeat for 10m; resume: octoflow resume c0ffee --machine remote --cwd '~/proj'",
        "20260930-070000-c0ffee  build    round 1  running: pid 4242 on here, beat 40s ago",
        "20260930-070000-c0ffee  done     round 1  APPROVE",
        "20260930-070000-c0ffee  build    round 1  error: interrupted",
    ]);
    let cli = alive();
    cli.with(|world| print_runs(world, &saved_runs(&runs), &[]));
    assert_eq!(cli.lines()[1], "    add a rate limiter");
    cli.with(|world| print_runs(world, &[], &[]));
    assert_eq!(cli.take_out(), "No runs.\n");
}

#[test]
fn print_runs_puts_a_task_of_several_lines_on_one() {
    let runs = [(40, with(mine(), &[("task", Value::from("add a limiter\n\n  keep the API\r\n"))]))];
    let cli = alive();
    cli.with(|world| print_runs(world, &saved_runs(&runs), &[]));
    assert_eq!(cli.lines()[1..], ["    add a limiter keep the API"]);
}

#[test]
fn print_closed_runs() {
    let closed = "workspace closed; worktree deleted";
    let runs = [
        (STALE_SECONDS + 1, with(run("build"), &[("closed", Value::from(closed))])),
        (
            1_000_000,
            with(run("done"), &[("verdict", Value::from(APPROVE)), ("closed", Value::from("workspace closed"))]),
        ),
        (1_000_000, with(run("done"), &[("closed", Value::from("workspace already gone"))])),
        (1_000_000, with(run("build"), &[("error", Value::from("interrupted")), ("closed", Value::from(closed))])),
    ];
    assert_eq!(
        listed(&runs, &[]),
        [
            format!("20260930-070000-c0ffee  build    round 1  closed: {closed}"),
            "20260930-070000-c0ffee  done     round 1  APPROVE; closed: workspace closed".to_string(),
            "20260930-070000-c0ffee  done     round 1  closed: workspace already gone".to_string(),
            format!("20260930-070000-c0ffee  build    round 1  error: interrupted; closed: {closed}"),
        ]
    );
}

// -- A run's record --------------------------------------------------------------------------------------------------

/// A human-paced turn of step by role that has not ended.
fn open_turn(step: &str, role: &str) -> Value {
    json(&format!(
        r#"{{"step": "{step}", "role": "{role}", "round": 1, "quality_round": 0, "file": "{step}.md",
            "agent": "claude", "model": null, "session": null, "tokens": null, "human_paced": true,
            "started_at": "2026-09-30T07:00:00Z",
            "ended_at": null, "seconds": null}}"#
    ))
}

#[test]
fn every_key_is_present() {
    let state = with(mine(), &[("branch", Value::from("orchestrator/x")), ("pr_url", Value::from(PR_URL))]);
    let record = record(&state, 40, true, &[]);
    assert_eq!(record.keys().collect::<Vec<_>>(), RUN_RECORD_KEYS);
    assert_eq!(key(&record, "id"), Value::from(RUN_ID));
    assert_eq!(key(&record, "key"), Value::from("c0ffee"));
    assert_eq!(key(&record, "workflow"), Value::from("default"));
    assert_eq!(key(&record, "steps"), json(DEFAULT_STEPS));
    assert_eq!(key(&record, "pull_request"), Value::from(false));
    assert_eq!(
        [key(&record, "phase"), key(&record, "round"), key(&record, "role")],
        [Value::from("build"), Value::from(1), Value::from("build")]
    );
    assert_eq!(
        [key(&record, "health"), key(&record, "health_reason"), key(&record, "heartbeat_age")],
        [Value::from("running"), Value::from("pid 4242 on here, beat 40s ago"), Value::from(40)]
    );
    assert_eq!(key(&record, "pr"), json(&format!(r#"{{"url": "{PR_URL}", "state": null, "error": null}}"#)));
    assert_eq!(key(&record, "branch"), Value::from("orchestrator/x"));
    assert_eq!(key(&record, "turns"), json("[]"));
    assert_eq!((key(&record, "waiting"), key(&record, "resume_command")), (Value::Null, Value::Null));
    Value::Object(record).to_string();
}

#[test]
fn each_record_carries_its_runs_condition() {
    let closed = ("closed", Value::from("workspace closed"));
    let cases = [
        (with(run("build"), &[("verdict", Value::Null)]), 40, "running"),
        (run("build"), STALE_SECONDS + 1, "stale"),
        (with(run("build"), &[("error", Value::from("interrupted"))]), 1_000_000, "failed"),
        (with(run("done"), &[("verdict", Value::from(APPROVE))]), 1_000_000, "finished"),
        (with(run("build"), &[closed]), 0, "closed"),
        (json(&format!(r#"{{"format": 2, "run_id": "{RUN_ID}", "phase": "review"}}"#)), 40, "unreadable"),
    ];
    for (state, age, condition) in cases {
        assert_eq!(key(&record(&state, age, true, &[]), "condition"), Value::from(condition), "{state}");
    }
    // A run without a verdict has no words for one.
    assert_eq!(key(&record(&run("build"), 40, true, &[]), "verdict_words"), Value::Null);
}

#[test]
fn a_record_settles_to_the_same_while_only_its_heartbeat_ages() {
    let (younger, older) = (typed(&mine(), 40, true, &[]), typed(&mine(), 50, true, &[]));
    assert_ne!(younger, older);
    assert_eq!(younger.settled(), older.settled());
    let stale = typed(&mine(), STALE_SECONDS + 1, true, &[]);
    assert_ne!(older.settled(), stale.settled());
}

#[test]
fn each_step_has_its_role_label_loop_and_quality_gate() {
    // A workflow file's own labels; its review step loops to impl, whose turns the quality loop follows only while the
    // run has the gate, or once a quality turn followed them.
    let state =
        with(run("impl"), &[("workflow", Value::from("impl")), ("workflow_definition", workflow_definition(&impl_()))]);
    let steps = |fields: &[(&str, Value)]| key(&record(&with(state.clone(), fields), 40, true, &[]), "steps");
    let expected = |impl_gated: bool| {
        json(&format!(
            r#"[{{"id": "impl", "role": "impl", "role_label": "Implementer", "loop_to": null, "quality_gated": {impl_gated}}},
                {{"id": "review", "role": "review", "role_label": "Reviewer", "loop_to": "impl", "quality_gated": false}}]"#
        ))
    };
    let disabled = ("quality_gate_disabled", Value::from(true));
    let impl_turn = turn("impl", "build-1.md", Some(0), Some(10), &[]);
    let quality_turn = turn("quality", "quality-1-1.json", Some(10), Some(20), &[]);
    assert_eq!(steps(&[]), expected(false));
    assert_eq!(steps(&[("quality_job", Value::from(JOB))]), expected(true));
    assert_eq!(steps(&[disabled.clone(), ("turns", Value::Array(vec![impl_turn.clone()]))]), expected(false));
    assert_eq!(steps(&[disabled, ("turns", Value::Array(vec![impl_turn, quality_turn]))]), expected(true));
}

#[test]
fn pull_request_says_whether_the_run_opens_one() {
    for opens in [true, false] {
        let state = with(run("build"), &[("pull_request", Value::from(opens))]);
        assert_eq!(key(&record(&state, 40, true, &[]), "pull_request"), Value::from(opens));
    }
}

#[test]
fn nothing_to_publish_says_whether_the_run_found_nothing_to_publish() {
    assert_eq!(key(&record(&run("done"), 40, true, &[]), "nothing_to_publish"), Value::from(false));
    let state = with(run("done"), &[("nothing_to_publish", Value::from(true))]);
    assert_eq!(key(&record(&state, 40, true, &[]), "nothing_to_publish"), Value::from(true));
}

#[test]
fn push_only_says_how_far_a_run_is_that_ends_with_its_branch_pushed_alone() {
    assert_eq!(key(&record(&run("done"), 40, true, &[]), "push_only"), Value::Null);
    for (phase, saved) in [("publish", "asked"), ("done", "pushed")] {
        let state = with(run(phase), &[("push_only", saved.into())]);
        assert_eq!(key(&record(&state, 40, true, &[]), "push_only"), Value::from(saved));
    }
}

#[test]
fn a_watching_run_says_where_its_pull_request_is() {
    assert_eq!(key(&record(&mine(), 40, true, &[]), "watch"), Value::Null);
    let watching =
        with(run("watch"), &[("owner", me()), ("watch_pr", Value::Bool(true)), ("watch", "awaiting_merge".into())]);
    assert_eq!(key(&record(&watching, 40, true, &[]), "watch"), Value::from("awaiting_merge"));
    assert_eq!(key(&record(&watching, 40, true, &[]), "watch_words"), Value::from("waiting for the merge"));
    let asking = with(watching.clone(), &[("open_questions", Value::from(2))]);
    assert_eq!(
        key(&record(&asking, 40, true, &[]), "watch_words"),
        Value::from("waiting on your answer in 2 review threads")
    );
    let fix = json(&format!(
        r#"[{{"head": "{BASE_COMMIT}", "cause": {{"checks": ["build"]}}, "quality_round_before": 0, "ended": null}}]"#
    ));
    let fixing = with(
        run("watch"),
        &[("owner", me()), ("watch_pr", Value::Bool(true)), ("watch", "fixing".into()), ("watch_fixes", fix)],
    );
    assert_eq!(
        key(&record(&fixing, 40, true, &[]), "watch_words"),
        Value::from("fixing failing check build (round 1 of 3)")
    );
    let failed =
        with(run("watch"), &[("watch", "checks_pending".into()), ("error", "pull request failed check build".into())]);
    assert_eq!(key(&record(&failed, 1_000_000, false, &[]), "watch_words"), Value::Null);
    assert_eq!(
        listed(&[(40, watching), (40, fixing), (1_000_000, failed)], &[]),
        [
            "20260930-070000-c0ffee  watch    round 1  watching: waiting for the merge",
            "20260930-070000-c0ffee  watch    round 1  watching: fixing failing check build (round 1 of 3)",
            "20260930-070000-c0ffee  watch    round 1  error: pull request failed check build",
        ]
    );
}

#[test]
fn a_watch_that_stopped_has_no_watch_words() {
    let asking = with(
        run("watch"),
        &[
            ("owner", me()),
            ("watch_pr", Value::Bool(true)),
            ("watch", "checks_pending".into()),
            ("open_questions", 2.into()),
        ],
    );
    assert_eq!(
        key(&record(&asking, 40, true, &[]), "watch_words"),
        Value::from("waiting on your answer in 2 review threads")
    );
    let failed = with(asking.clone(), &[("error", "pull request failed check build".into())]);
    let closed = with(asking.clone(), &[("closed", "2026-09-30 by close".into())]);
    // Interrupted: its beat stale, or its owner's process gone.
    for (state, age, alive) in
        [(&failed, 1_000_000, true), (&asking, 1_000_000, true), (&asking, 120, false), (&closed, 40, true)]
    {
        let record = record(state, age, alive, &[]);
        assert_eq!(key(&record, "watch"), Value::from("checks_pending"), "kept as saved");
        assert_eq!(key(&record, "watch_words"), Value::Null, "{state}");
    }
    let stale = with(asking, &[("open_questions", 0.into())]);
    assert_eq!(key(&record(&stale, 1_000_000, true, &[]), "watch_words"), Value::Null);
}

#[test]
fn the_agents_are_those_started_with_their_names_and_kinds() {
    let agents = json(
        r#"{"spec": {"name": "spec-c0ffee", "pane": "w1:p1", "kind": "claude"},
            "build": {"name": "build-c0ffee", "pane": "w1:p2", "kind": "codex"},
            "review": {"name": "", "pane": "", "kind": "claude"}}"#,
    );
    let record = record(&with(mine(), &[("agents", agents)]), 40, true, &[]);
    assert_eq!(
        key(&record, "agents"),
        json(
            r#"[{"role": "spec", "name": "spec-c0ffee", "kind": "claude"},
                {"role": "build", "name": "build-c0ffee", "kind": "codex"}]"#
        )
    );
    assert_eq!(key(&self::record(&mine(), 40, true, &[]), "agents"), json("[]"));
}

#[test]
fn the_task_is_whole() {
    let task = "x".repeat(300);
    assert_eq!(
        key(&record(&with(run("build"), &[("task", Value::from(task.as_str()))]), 40, true, &[]), "task"),
        Value::from(task)
    );
}

#[test]
fn a_run_sent_back_by_one_of_several_verdict_steps_lists_which() {
    let given = |pairs: &[(u32, &str, &str)]| {
        let records: Vec<Value> = pairs
            .iter()
            .map(|(round, step, verdict)| {
                json(&format!(r#"{{"round": {round}, "step": "{step}", "verdict": "{verdict}"}}"#))
            })
            .collect();
        Value::Array(records)
    };
    let done = |verdict: &str, verdicts: Value| {
        with(
            run("done"),
            &[("verdict", Value::from(verdict)), ("verdicts", verdicts), ("workflow", Value::from("default"))],
        )
    };
    let outcome = |state: &Value| run_outcome(&typed(state, 1_000_000, true, &[]));
    let sent_back = given(&[(1, "review", APPROVE), (1, "accept", CHANGES_REQUESTED)]);
    let state = done(CHANGES_REQUESTED, sent_back.clone());
    assert_eq!(key(&record(&state, 1_000_000, true, &[]), "verdicts"), sent_back);
    assert_eq!(outcome(&state), "CHANGES_REQUESTED by accept");
    assert_eq!(key(&record(&state, 1_000_000, true, &[]), "verdict_words"), Value::from("CHANGES_REQUESTED by accept"));
    // Approved, judged by one verdict step only, or saved before the records: the run's verdict alone.
    assert_eq!(outcome(&done(APPROVE, given(&[(1, "review", APPROVE), (1, "accept", APPROVE)]))), "APPROVE");
    let reviewed = given(&[(1, "review", CHANGES_REQUESTED), (2, "review", CHANGES_REQUESTED)]);
    assert_eq!(outcome(&done(CHANGES_REQUESTED, reviewed)), "CHANGES_REQUESTED");
    let old = with(run("done"), &[("verdict", Value::from(CHANGES_REQUESTED))]);
    assert_eq!(key(&record(&old, 1_000_000, true, &[]), "verdicts"), json("[]"));
    assert_eq!(outcome(&old), "CHANGES_REQUESTED");
}

#[test]
fn an_unreadable_state_is_listed_with_why() {
    // Of a format this engine reads, but lacking fields: shown as far as it reads, never offered for resume.
    let state = json(&format!(r#"{{"format": 2, "run_id": "{RUN_ID}", "task": "t", "phase": "review", "round": 2}}"#));
    let listed = record(&state, STALE_SECONDS + 1, true, &[]);
    assert_eq!(listed.keys().collect::<Vec<_>>(), RUN_RECORD_KEYS);
    let shown = [key(&listed, "task"), key(&listed, "phase"), key(&listed, "round")];
    assert_eq!(shown, [Value::from("t"), Value::from("review"), Value::from(2)]);
    let problem = read_saved(0, &state).problem().unwrap().to_string();
    assert_eq!(key(&listed, "error"), Value::from(problem));
    assert_eq!((key(&listed, "waiting"), key(&listed, "resume_command")), (Value::Null, Value::Null));
    // One an earlier release saved, with format_problem's reason.
    let Value::Object(mut old) = run("review") else { unreachable!("a state is saved as an object") };
    old.shift_remove("format");
    let problem = crate::state::format_problem(&old).unwrap();
    assert_eq!(key(&record(&Value::Object(old), 1_000_000, true, &[]), "error"), Value::from(problem));
}

#[test]
fn a_run_whose_cwd_is_no_absolute_path_is_listed_and_shown_as_unreadable_with_why() {
    let state = show_state(&[("cwd", Value::from("relative/dir"))]);
    let why = format!("run state {SHOW_ID} is invalid: cwd: \"relative/dir\" is not an absolute path");
    let cli = show_host(&[state]);
    assert_eq!(cli.main(&["list", "--json", "--cwd", "/proj"]), 0);
    let listed = json(&cli.take_out());
    assert_eq!(listed["runs"][0]["error"], Value::from(why.as_str()));
    assert_eq!(listed["runs"][0]["condition"], Value::from("unreadable"));
    let (status, out) = show(&cli, "a1b2c3");
    assert_eq!(status, 0);
    assert!(out.contains(&why), "{out}");
}

#[test]
fn a_run_an_earlier_release_saved_lists_as_unreadable_with_what_to_do() {
    // Every state.json a release before crate::state::STATE_FORMAT_SINCE wrote: no format.
    let state = json(&format!(r#"{{"run_id": "{RUN_ID}", "task": "t", "phase": "review", "round": 2}}"#));
    let record = record(&state, STALE_SECONDS + 1, true, &[]);
    let hint = format!(
        "run {RUN_ID} was saved by an octoflow before {}; finish or close it with that release, or remove \
         .octoflow-ai/runs/{RUN_ID}",
        crate::state::STATE_FORMAT_SINCE
    );
    assert_eq!(key(&record, "error"), Value::from(hint.as_str()));
    // resume refuses it, so it is offered neither as a wait nor as a command.
    assert_eq!([key(&record, "waiting"), key(&record, "resume_command")], [Value::Null, Value::Null]);
    let cli = Cli::new();
    cli.save(&state, STALE_SECONDS + 1);
    assert_eq!(cli.main(&["list", "--cwd", "/proj"]), 0);
    assert_eq!(cli.take_out(), format!("{RUN_ID}  review   round 2  error: {hint}\n    t\n"));
}

#[test]
fn a_state_json_that_is_not_json_or_names_no_run_lists_by_its_directory_as_not_running() {
    let cli = Cli::new();
    {
        let files = &mut cli.f.host.state().files;
        files.insert("/proj/.octoflow-ai/runs/broken/state.json".into(), "{\"run_id\": \n".into());
        files.insert("/proj/.octoflow-ai/runs/nameless/state.json".into(), "{\"phase\": \"build\"}\n".into());
    }
    assert_eq!(cli.main(&["list", "--cwd", "/proj"]), 0);
    let out = cli.take_out();
    assert!(out.contains("error: /proj/.octoflow-ai/runs/broken/state.json is not JSON ("), "{out}");
    let nameless = "error: /proj/.octoflow-ai/runs/nameless/state.json is not a JSON object with a run_id";
    assert!(out.contains(nameless), "{out}");
    assert!(!out.contains(crate::runs::RUNNING), "{out}");
}

#[test]
fn a_workflow_this_orchestrator_cannot_load() {
    let state = with(run("build"), &[("workflow", Value::from("gone")), ("quality_round", Value::from(2))]);
    let record = record(&state, 40, true, &[]);
    assert_eq!(record.keys().collect::<Vec<_>>(), RUN_RECORD_KEYS);
    assert_eq!(
        [key(&record, "workflow"), key(&record, "steps"), key(&record, "role"), key(&record, "pane")],
        [Value::from("gone"), Value::Null, Value::Null, Value::Null]
    );
    assert_eq!(key(&record, "quality_round"), Value::Null);
    let quality = with(run("quality"), &[("workflow", Value::from("gone")), ("quality_round", Value::from(2))]);
    assert_eq!(key(&super::tests::record(&quality, 40, true, &[]), "quality_round"), Value::from(2));
}

#[test]
fn no_role_outside_the_steps() {
    for phase in ["quality", "publish", "done"] {
        assert_eq!(key(&record(&run(phase), 40, true, &[]), "role"), Value::Null, "{phase}");
    }
}

#[test]
fn quality_round_only_in_the_quality_loop_or_gated_step() {
    for (phase, expected) in [("build", Value::from(2)), ("quality", Value::from(2)), ("review", Value::Null)] {
        let state = with(run(phase), &[("quality_round", Value::from(2))]);
        assert_eq!(key(&record(&state, 40, true, &[]), "quality_round"), expected, "{phase}");
    }
}

#[test]
fn a_running_run_says_last_what_its_turn_waits_on_outside_the_run() {
    let on = "claude's usage limit, resets 17:50";
    let wait = json(&format!(r#"{{"on": "{on}", "since": "2026-09-30T07:00:10Z"}}"#));
    let turn = with(open_turn("build", "build"), &[("waiting_on", wait)]);
    let waiting = with(mine(), &[("turns", Value::Array(vec![turn.clone()]))]);
    let outcome = |state: &Value, age: u64, alive: bool| run_outcome(&typed(state, age, alive, &[]));

    let words = outcome(&waiting, 40, true);
    assert!(words.starts_with("running: ") && words.ends_with(&format!("; waiting on {on}")), "{words}");
    let blocked = with(waiting.clone(), &[("blocked", block())]);
    assert_eq!(outcome(&blocked, 40, true), format!("blocked: {QUESTION}; waiting on {on}"));

    // Nothing waits in a run nothing drives, nor in a turn that has ended.
    let stale = outcome(&waiting, 1_000_000, false);
    assert!(stale.starts_with("stale: ") && !stale.contains(on), "{stale}");
    let ended = with(turn, &[("ended_at", "2026-09-30T07:01:00Z".into())]);
    let ended = outcome(&with(mine(), &[("turns", Value::Array(vec![ended]))]), 40, true);
    assert!(!ended.contains(on), "{ended}");
}

#[test]
fn blocked_waits_for_the_answer() {
    let state = with(
        mine(),
        &[
            ("blocked", json(r#"{"file": "build-1.md", "question": "which db?", "k": 1}"#)),
            ("agents", json(r#"{"build": {"name": "build-c0ffee", "pane": "w1:p2", "kind": "claude"}}"#)),
            ("turns", Value::Array(vec![open_turn("spec", "spec")])),
        ],
    );
    let record = record(&state, 40, true, &[]);
    assert_eq!(key(&record, "waiting"), json(r#"{"reason": "blocked", "detail": "which db?"}"#));
    assert_eq!(key(&record, "pane"), Value::from("w1:p2"));
}

#[test]
fn a_blocked_question_that_is_no_string_lists_the_run_as_unreadable() {
    let state = with(mine(), &[("blocked", json(r#"{"file": "build-1.md", "question": 42, "k": 1}"#))]);
    assert_eq!(key(&record(&state, 40, true, &[]), "waiting"), Value::Null);
    let why = "run state 20260930-070000-c0ffee is invalid: blocked: invalid type: integer `42`, expected a string";
    assert_eq!(listed(&[(40, state)], &[]), [format!("20260930-070000-c0ffee  build    round 1  error: {why}")]);
}

#[test]
fn an_empty_blocked_question_lists_as_blocked_alone() {
    let state = with(mine(), &[("blocked", json(r#"{"file": "build-1.md", "question": "", "k": 1}"#))]);
    assert_eq!(listed(&[(40, state)], &[]), ["20260930-070000-c0ffee  build    round 1  blocked"]);
}

#[test]
fn an_interview_waits_while_the_human_paced_turn_is_open() {
    let waiting = |state: &Value| key(&record(state, 40, true, &[]), "waiting");
    let spec = with(run("spec"), &[("owner", me())]);
    let state = with(spec.clone(), &[("turns", Value::Array(vec![open_turn("spec", "spec")]))]);
    assert_eq!(waiting(&state), json(r#"{"reason": "interview", "detail": "spec"}"#));
    let ended = with(open_turn("spec", "spec"), &[("ended_at", Value::from("2026-09-30T07:05:00Z"))]);
    assert_eq!(waiting(&with(state, &[("turns", Value::Array(vec![ended]))])), Value::Null);
    assert_eq!(waiting(&spec), Value::Null);
    // A Builder turn is not human-paced, open or not.
    assert_eq!(waiting(&with(mine(), &[("turns", Value::Array(vec![open_turn("build", "build")]))])), Value::Null);
}

#[test]
fn a_stale_run_waits_to_be_resumed_unless_closed() {
    let record_of = |state: &Value, target: &[&str]| record(state, STALE_SECONDS + 1, true, target);
    let stale = record_of(&mine(), &["--machine", "m", "--cwd", "~/p"]);
    let command = "octoflow resume c0ffee --machine m --cwd '~/p'";
    assert_eq!(key(&stale, "waiting"), json(&format!(r#"{{"reason": "stale", "detail": "{command}"}}"#)));
    assert_eq!(key(&stale, "resume_command"), Value::from(command));
    let closed = record_of(&with(mine(), &[("closed", Value::from("workspace closed"))]), &[]);
    assert_eq!(key(&closed, "health"), Value::from("stale"));
    assert_eq!((key(&closed, "waiting"), key(&closed, "resume_command")), (Value::Null, Value::Null));
}

#[test]
fn a_run_closed_a_moment_ago_waits_on_nobody() {
    // close's write leaves the beat fresh, so the run's health still reads Running.
    let closed = ("closed", Value::from("workspace closed"));
    let blocked = with(mine(), &[("blocked", block()), closed.clone()]);
    let interview =
        with(run("spec"), &[("owner", me()), ("turns", Value::Array(vec![open_turn("spec", "spec")])), closed]);
    for state in [blocked, interview] {
        let record = record(&state, 0, true, &[]);
        assert_eq!(
            (key(&record, "health"), key(&record, "condition")),
            (Value::from("running"), Value::from("closed"))
        );
        assert_eq!(key(&record, "waiting"), Value::Null, "{state}");
    }
}

#[test]
fn a_blocked_stale_run_waits_to_be_resumed() {
    let state = with(mine(), &[("blocked", json(r#"{"file": "build-1.md", "question": "q", "k": 1}"#))]);
    assert_eq!(
        key(&record(&state, STALE_SECONDS + 1, true, &[]), "waiting").get("reason"),
        Some(&Value::from("stale"))
    );
}

#[test]
fn finished_and_failed_runs_wait_for_nothing() {
    for state in [
        with(run("done"), &[("verdict", Value::from(APPROVE))]),
        with(run("build"), &[("error", Value::from("interrupted"))]),
    ] {
        let record = record(&state, 1_000_000, true, &[]);
        assert_eq!(
            [key(&record, "health"), key(&record, "waiting"), key(&record, "resume_command")],
            [Value::Null, Value::Null, Value::Null]
        );
    }
}

#[test]
fn plain_lines_in_each_state() {
    let blocked = with(
        mine(),
        &[
            ("blocked", json(r#"{"file": "build-1.md", "question": "which db?", "k": 1}"#)),
            ("agents", json(r#"{"build": {"name": "build-c0ffee", "pane": "w1:p2", "kind": "claude"}}"#)),
        ],
    );
    let approved = with(run("done"), &[("verdict", Value::from(APPROVE))]);
    let runs = [
        (40, mine()),
        (STALE_SECONDS + 1, mine()),
        (40, blocked),
        (STALE_SECONDS + 1, with(run("build"), &[("closed", Value::from("workspace closed"))])),
        (1_000_000, with(run("build"), &[("error", Value::from("interrupted"))])),
        (1_000_000, with(approved.clone(), &[("pr_url", Value::from(PR_URL))])),
        (1_000_000, with(approved, &[("workflow", Value::from("gone"))])),
        (40, with(run("quality"), &[("owner", me()), ("quality_round", Value::from(2))])),
    ];
    let rows = run_rows(&saved_runs(&runs), ThisMachine::new("here", &|_| true, &|_| None), &[]);
    assert_eq!(
        rows.iter().map(run_line).collect::<Vec<_>>(),
        [
            "20260930-070000-c0ffee  build    round 1  running: pid 4242 on here, beat 40s ago".to_string(),
            "20260930-070000-c0ffee  build    round 1  stale: no heartbeat for 10m; resume: octoflow resume c0ffee"
                .into(),
            "20260930-070000-c0ffee  build    round 1  blocked: which db? (pane w1:p2)".into(),
            "20260930-070000-c0ffee  build    round 1  closed: workspace closed".into(),
            "20260930-070000-c0ffee  build    round 1  error: interrupted".into(),
            format!("20260930-070000-c0ffee  done     round 1  APPROVE  {PR_URL}"),
            "20260930-070000-c0ffee  done     round 1  APPROVE  [gone workflow]".into(),
            "20260930-070000-c0ffee  quality  round 1 q2  running: pid 4242 on here, beat 40s ago".into(),
        ]
    );
}

#[test]
fn show_starts_with_the_list_line() {
    let cli = alive();
    let state = with(
        run("done"),
        &[("verdict", Value::from(APPROVE)), ("cwd", Value::from("/proj")), ("pr_url", Value::from(PR_URL))],
    );
    cli.save(&state, 0);
    cli.with(|world| show_run(world, "/proj", "c0ffee", &[])).unwrap();
    assert_eq!(cli.lines()[0], format!("20260930-070000-c0ffee  done     round 1  APPROVE  {PR_URL}"));
}

#[test]
fn an_outcome_of_several_lines_is_listed_and_shown_on_one_that_ends_in_the_workflow() {
    let error = "git fetch failed: fatal: Could not read from remote repository.\r\n\nPlease make sure you have the \
                 correct access rights\n  and the repository exists.\n";
    let gone = ("workflow", Value::from("gone"));
    let failed = [("error", Value::from(error)), ("closed", Value::from("workspace closed")), gone.clone()];
    let question = json(r#"{"file": "build-1.md", "question": "which db?\n\n- a\n- b", "k": 1}"#);
    let cases = [
        (
            with(run("build"), &failed),
            "error: git fetch failed: fatal: Could not read from remote repository. Please make sure you have the \
             correct access rights and the repository exists.; closed: workspace closed  [gone workflow]",
        ),
        (with(mine(), &[("blocked", question), gone]), "blocked: which db? - a - b  [gone workflow]"),
    ];
    for (state, outcome) in cases {
        let line = format!("20260930-070000-c0ffee  build    round 1  {outcome}");
        assert_eq!(listed(&[(40, state.clone())], &[]), std::slice::from_ref(&line));
        let cli = alive();
        cli.save(&state, 40);
        cli.with(|world| show_run(world, "/proj", "c0ffee", &[])).unwrap();
        assert_eq!(cli.lines()[0], line);
    }
}

#[test]
fn pr_states_are_filled_per_run() {
    let cli = Cli::new();
    let (unusable, broken) = (format!("{PR_URL}/unusable"), format!("{PR_URL}/broken"));
    {
        let mut host = cli.f.host.state();
        let merged = json(&format!(
            r#"{{"state": "MERGED", "headRefOid": "{}", "closedAt": "2026-09-30T08:00:00Z"}}"#,
            "a".repeat(40)
        ));
        host.pull_requests.insert(PR_URL.into(), FakePr::Prints(merged));
        host.pull_requests.insert(unusable.clone(), FakePr::Fails(Completed::new(4, "", "gh: not logged in")));
        host.pull_requests.insert(broken.clone(), FakePr::Fails(Completed::new(0, "nonsense", "")));
    }
    let mut records: Vec<RunRecord> = [PR_URL, &unusable, &broken]
        .iter()
        .map(|url| typed(&with(run("done"), &[("pr_url", Value::from(*url))]), 40, true, &[]))
        .collect();
    records.push(typed(&run("done"), 40, true, &[]));
    cli.with(|world| fill_pr_states(world, "/proj", &mut records)).unwrap();
    let pr = |i: usize| records[i].pr.clone().unwrap();
    assert_eq!(pr(0), PrRecord { url: PR_URL.into(), state: Some("MERGED".into()), error: None });
    assert_eq!(pr(1).state, None);
    assert!(pr(1).error.unwrap().contains("not logged in"));
    assert_eq!(pr(2).state, None);
    assert!(pr(2).error.unwrap().contains("nonsense"));
    assert_eq!(records[3].pr, None);
    assert_eq!(cli.f.host.state().gh_calls.len(), 3);
}

#[test]
fn a_lookup_the_interrupt_failed_stops_the_listing() {
    let cli = Cli::new();
    let failing = FakePr::Fails(Completed::new(1, "", "killed"));
    cli.f.host.state().pull_requests.insert(PR_URL.into(), failing);
    let mut records = vec![typed(&with(run("done"), &[("pr_url", Value::from(PR_URL))]), 40, true, &[])];
    cli.f.interrupt.raise();
    assert!(cli.with(|world| fill_pr_states(world, "/proj", &mut records)).is_err());
    assert_eq!(records[0].pr.as_ref().unwrap().error, None);
}

// -- list --json, and list on a machine ------------------------------------------------------------------------------

/// The document `list --json` with flags prints for runs, saved in /proj, checking it is one line of output, exit
/// status 0 and no herdr call.
fn list_json(cli: &Cli, flags: &[&str], runs: &[(u64, Value)]) -> Value {
    for (age, state) in runs {
        cli.save(state, *age);
    }
    let argv: Vec<&str> = ["list", "--json", "--cwd", "/proj"].iter().chain(flags).copied().collect();
    assert_eq!(cli.main(&argv), 0);
    assert!(cli.f.herdr.state().calls.is_empty(), "herdr was called");
    let out = cli.take_out();
    assert_eq!(out.matches('\n').count(), out.lines().count());
    assert!(out.ends_with("}\n"), "{out}");
    json(&out)
}

#[test]
fn no_runs() {
    assert_eq!(list_json(&Cli::new(), &[], &[]), json(r#"{"version": 1, "runs": []}"#));
}

#[test]
fn one_record_per_run_in_order() {
    let cli = Cli::new();
    let runs = [
        (40, mine()),
        (1_000_000, with(run("done"), &[("verdict", Value::from(APPROVE)), ("run_id", Value::from("x-beef00"))])),
    ];
    let doc = list_json(&cli, &[], &runs);
    let records = doc.get("runs").and_then(Value::as_array).unwrap();
    assert_eq!(records.iter().map(|r| r.get("key").unwrap().text()).collect::<Vec<_>>(), ["c0ffee", "beef00"]);
    assert_eq!(
        records[0],
        run_record(&saved_runs(&runs)[0], ThisMachine::new("here", &crate::runs::pid_alive, &|_| None), &[]).to_json()
    );
    // Written pretty-printed.
    assert_eq!(serde_json::to_string_pretty(&doc).unwrap(), {
        cli.main(&["list", "--json", "--cwd", "/proj"]);
        cli.take_out().trim_end().to_string()
    });
}

#[test]
fn no_gh_without_pr_state() {
    let cli = Cli::new();
    let doc = list_json(&cli, &[], &[(1_000_000, with(run("done"), &[("pr_url", Value::from(PR_URL))]))]);
    assert_eq!(
        doc.get("runs").unwrap().as_array().unwrap()[0].get("pr"),
        Some(&json(&format!(r#"{{"url": "{PR_URL}", "state": null, "error": null}}"#)))
    );
    assert!(cli.f.host.state().gh_calls.is_empty());
}

#[test]
fn pr_state() {
    let cli = Cli::new();
    let open = json(&format!(r#"{{"state": "OPEN", "headRefOid": "{}", "closedAt": null}}"#, "a".repeat(40)));
    cli.f.host.state().pull_requests.insert(PR_URL.into(), FakePr::Prints(open));
    let runs = [
        (1_000_000, with(run("done"), &[("pr_url", Value::from(PR_URL))])),
        (1_000_000, with(run("done"), &[("run_id", Value::from("x-beef00"))])),
    ];
    let doc = list_json(&cli, &["--pr-state"], &runs);
    assert_eq!(cli.f.host.state().gh_calls, [vec!["pr", "view", PR_URL, "--json", "state,headRefOid,closedAt"]]);
    assert_eq!(
        doc.get("runs").unwrap().as_array().unwrap()[0].get("pr").unwrap().get("state"),
        Some(&Value::from("OPEN"))
    );
}

#[test]
fn unusable_gh_still_lists() {
    let cli = Cli::new();
    let missing = FakePr::Fails(Completed::new(127, "", "sh: 1: exec: gh: not found"));
    cli.f.host.state().pull_requests.insert(PR_URL.into(), missing);
    let doc = list_json(&cli, &["--pr-state"], &[(1_000_000, with(run("done"), &[("pr_url", Value::from(PR_URL))]))]);
    let pr = doc.get("runs").unwrap().as_array().unwrap()[0].get("pr").unwrap().clone();
    assert_eq!(pr.get("state"), Some(&Value::Null));
    assert_eq!(
        pr.get("error").unwrap().text(),
        format!(
            "gh pr view {PR_URL} --json state,headRefOid,closedAt (in /proj) failed with status 127: sh: 1: exec: gh: not found"
        )
    );
}

#[test]
fn pr_state_needs_json() {
    let argv = ["list", "--pr-state"].map(std::ffi::OsString::from);
    let e = crate::cli::parse_args(argv, &crate::env::ConfigDir::at("/nowhere")).unwrap_err();
    assert_eq!(e.exit_code(), 2);
    assert!(e.to_string().contains("--pr-state needs --json"), "{e}");
}

#[test]
fn on_a_machine() {
    // The FakeHost resolves a path to itself, so the runs are asked of ~/proj as given.
    let cli = Cli::new();
    let asked = Rc::new(std::cell::RefCell::new(vec![]));
    let states = Rc::clone(&asked);
    cli.f.host.state().run_states_with = Some(Box::new(move |cwd| {
        states.borrow_mut().push(cwd.to_string());
        Some(Ok(saved_runs(&[(STALE_SECONDS + 1, mine())])))
    }));
    assert_eq!(cli.main(&["list", "--json", "--machine", "remote", "--cwd", "~/proj"]), 0);
    assert_eq!(*asked.borrow(), ["~/proj"]);
    let doc = json(&cli.take_out());
    assert_eq!(
        doc.get("runs").unwrap().as_array().unwrap()[0].get("resume_command"),
        Some(&Value::from("octoflow resume c0ffee --machine remote --cwd '~/proj'"))
    );
    assert!(cli.f.herdr.state().calls.is_empty());
    cli.f.host.state().run_states_with = Some(Box::new(|_| Some(Ok(vec![]))));
    assert_eq!(cli.main(&["list", "--machine", "remote", "--cwd", "~/proj"]), 0);
    assert_eq!(cli.take_out(), "No runs.\n");
}

// -- show ------------------------------------------------------------------------------------------------------------

/// The task of the run show prints: longer than list's 100 characters.
fn long_task() -> String {
    "add a token-bucket rate limiter to the API client ".repeat(4)
}

/// A run of the default workflow, done with APPROVE, in workspace w1, with fields set.
fn show_state(fields: &[(&str, Value)]) -> Value {
    let mut state = RunState::new(SHOW_ID, &long_task(), "/proj");
    (state.phase, state.round, state.verdict, state.workspace_id) =
        ("done".into(), 1, Some(APPROVE.into()), "w1".into());
    let agents = json(
        r#"{"spec": {"name": "spec-a1b2c3", "pane": "w1:p1", "kind": "claude"},
            "build": {"name": "build-a1b2c3", "pane": "w1:p2", "kind": "codex"},
            "review": {"name": "review-a1b2c3", "pane": "w1:p3", "kind": "claude"}}"#,
    );
    with(with(state.to_json(), &[("agents", agents)]), fields)
}

/// A world whose /proj holds states, each saved 10^6 s ago.
fn show_host(states: &[Value]) -> Cli {
    let cli = alive();
    for state in states {
        cli.save(state, 1_000_000);
    }
    cli
}

/// Put a file of the shown run.
fn put(cli: &Cli, name: &str, text: &str) {
    cli.f.host.state().files.insert(format!("{SHOW_DIR}/{name}"), text.to_string());
}

/// main's exit status for `show ref` in /proj, and what it printed on stdout.
fn show(cli: &Cli, run_ref: &str) -> (i32, String) {
    let status = cli.main(&["show", run_ref, "--cwd", "/proj"]);
    (status, cli.take_out())
}

/// What `show a1b2c3` prints of states.
fn shown(states: &[Value]) -> String {
    let (status, out) = show(&show_host(states), "a1b2c3");
    assert_eq!(status, 0);
    out
}

/// Whether some line of out starts with label and a space.
fn has_line(out: &str, label: &str) -> bool {
    out.lines().any(|line| line.starts_with(&format!("{label} ")))
}

#[test]
fn key_and_full_id_print_the_same() {
    let cli = show_host(&[show_state(&[]), show_state(&[("run_id", Value::from("20260929-130000-ffffff"))])]);
    put(&cli, "review-1.md", "VERDICT: APPROVE\n\nfine\n");
    let by_key = show(&cli, "a1b2c3");
    assert_eq!(by_key, show(&cli, SHOW_ID));
    assert_eq!(by_key.0, 0);
    assert!(by_key.1.contains(SHOW_ID));
    assert!(!by_key.1.contains("ffffff"));
}

#[test]
fn unknown_or_ambiguous_run() {
    let cli = show_host(&[show_state(&[]), show_state(&[("run_id", Value::from("20260930-120000-a1b2c3"))])]);
    let cases = [
        ("nosuch", "no run nosuch under /proj/.octoflow-ai/runs".to_string()),
        ("a1b2c3", format!("a1b2c3 matches several runs ({SHOW_ID}, 20260930-120000-a1b2c3); give the full run id")),
    ];
    for (run_ref, message) in cases {
        assert_eq!(cli.error(&["show", run_ref, "--cwd", "/proj"]), message);
        assert_eq!(show(&cli, run_ref), (EXIT_ERROR, String::new()));
    }
}

#[test]
fn starts_with_the_list_line_and_the_whole_task() {
    let cases = [
        show_state(&[("pr_url", Value::from(PR_URL))]),
        show_state(&[
            ("phase", Value::from("build")),
            ("owner", me()),
            ("verdict", Value::Null),
            ("workflow", Value::from("nosuch")),
        ]),
        show_state(&[
            ("phase", Value::from("review")),
            ("verdict", Value::Null),
            ("error", Value::from("interrupted")),
        ]),
    ];
    for saved in cases {
        let cli = show_host(&[saved]);
        let lines: Vec<String> = show(&cli, "a1b2c3").1.lines().map(String::from).collect();
        assert_eq!(cli.main(&["list", "--cwd", "/proj"]), 0);
        assert_eq!(lines[0], cli.lines()[0]);
        assert_eq!(lines[1], format!("    {}", long_task()));
        assert!(long_task().len() > 100);
    }
}

#[test]
fn branch_pull_request_and_conflicts() {
    let published = show_state(&[
        ("branch", Value::from("orchestrator/x-a1b2c3")),
        ("base_branch", Value::from("main")),
        ("pr_url", Value::from(PR_URL)),
        ("conflicts", json(r#"["a.py", "b c.py"]"#)),
    ]);
    let out = shown(&[published]);
    assert!(out.contains(&format!(
        "\nbranch     orchestrator/x-a1b2c3\nbase       main\npr         {PR_URL}\nconflicts  a.py, b c.py\nworkspace  w1\n"
    )), "{out}");
    let out = shown(&[show_state(&[("pull_request", Value::Bool(false))])]);
    for label in ["branch", "base", "pr", "conflicts"] {
        assert!(!has_line(&out, label), "{label}: {out}");
    }
}

#[test]
fn a_run_whose_branch_was_pushed_alone_says_so_where_its_pull_request_would_be() {
    let out = shown(&[show_state(&[("pr_url", Value::Null), ("push_only", "pushed".into())])]);
    assert!(out.contains(&format!("\npr         {BRANCH_PUSHED_ONLY}\n")), "{out}");
}

#[test]
fn a_run_with_nothing_to_publish_says_so_where_its_pull_request_would_be() {
    let out = shown(&[show_state(&[("pr_url", Value::Null), ("nothing_to_publish", Value::from(true))])]);
    assert!(out.contains(&format!("\npr         {NOTHING_TO_PUBLISH}\n")), "{out}");
}

/// A run of show_state's in phase watch at stage, with its pull request and its questions standing in 2 review
/// threads, owned by me() and so running while its beat is fresh, with fields set.
fn watching_show_state(stage: &str, fields: &[(&str, Value)]) -> Value {
    let watching = show_state(&[
        ("phase", Value::from("watch")),
        ("verdict", Value::Null),
        ("owner", me()),
        ("watch_pr", Value::Bool(true)),
        ("pr_url", Value::from(PR_URL)),
        ("watch", Value::from(stage)),
        ("open_questions", Value::from(2)),
    ]);
    with(watching, fields)
}

/// What `show a1b2c3` prints of state, saved age seconds ago.
fn shown_at(state: &Value, age: u64) -> String {
    let cli = alive();
    cli.save(state, age);
    let (status, out) = show(&cli, "a1b2c3");
    assert_eq!(status, 0);
    out
}

#[test]
fn a_watched_pull_request_shows_its_stage() {
    let out = shown_at(&watching_show_state("merge_building", &[]), 40);
    assert!(out.contains("\nwatch      merge commit building\n"), "{out}");
    let out = shown_at(&watching_show_state("checks_pending", &[]), 40);
    assert!(out.contains("\nwatch      waiting on your answer in 2 review threads\n"), "{out}");
    assert!(!has_line(&shown(&[show_state(&[])]), "watch"));
}

#[test]
fn a_watch_that_stopped_shows_no_stage() {
    let failed = watching_show_state("checks_pending", &[("error", "pull request failed check build".into())]);
    let interrupted = watching_show_state("checks_pending", &[("open_questions", Value::from(0))]);
    let closed = watching_show_state("checks_pending", &[("closed", "2026-09-30 by close".into())]);
    for (state, age) in [(&failed, 1_000_000), (&failed, 40), (&interrupted, 1_000_000), (&closed, 40)] {
        let out = shown_at(state, age);
        assert!(!has_line(&out, "watch"), "{out}");
        assert!(!out.contains("waiting on your answer") && !out.contains("checks pending"), "{out}");
    }
}

#[test]
fn branch_cleanup_once_set() {
    let published = show_state(&[("branch", Value::from("orchestrator/x-a1b2c3")), ("pr_url", Value::from(PR_URL))]);
    let out = shown(&[with(published.clone(), &[("branch_cleanup", Value::from("kept: checked out in /proj"))])]);
    assert!(out.contains(&format!("pr         {PR_URL}\ncleanup    kept: checked out in /proj\n")), "{out}");
    for saved in [published.clone(), with(published, &[("branch_cleanup", Value::Null)])] {
        assert!(!has_line(&shown(&[saved]), "cleanup"));
    }
}

#[test]
fn an_error_of_several_lines_is_shown_whole_below_the_first_line() {
    let error = "/proj has uncommitted changes; commit or stash them first:\n M src/a.rs\n?? notes.txt";
    let out = shown(&[show_state(&[("phase", Value::from("build")), ("error", Value::from(error))])]);
    let section =
        "\nerror\n    /proj has uncommitted changes; commit or stash them first:\n     M src/a.rs\n    ?? notes.txt\n";
    assert!(out.contains(section), "{out}");
    // The first line has an error of one line whole already.
    for error in ["interrupted", "interrupted\n"] {
        assert!(!shown(&[show_state(&[("error", Value::from(error))])]).contains("\nerror\n"));
    }
}

#[test]
fn closed_once_set() {
    let out = shown(&[show_state(&[("closed", Value::from("workspace closed; worktree deleted; branch deleted"))])]);
    assert!(out.contains("\nworkspace  w1\nclosed     workspace closed; worktree deleted; branch deleted\n"), "{out}");
    for saved in [show_state(&[]), show_state(&[("closed", Value::Null)])] {
        assert!(!has_line(&shown(&[saved]), "closed"));
    }
}

/// A turn record of step, of round 1 unless change says otherwise, that started and ended at these
/// readings of the host's clock, None for one not known.
fn turn(step: &str, file: &str, start: Option<i64>, end: Option<i64>, fields: &[(&str, Value)]) -> Value {
    let at = |s: Option<i64>| s.map_or(Value::Null, |s| Value::from(iso_utc(HOST_EPOCH + s)));
    let record = json(&format!(
        r#"{{"step": "{step}", "role": "{step}", "round": 1, "quality_round": 0, "file": "{file}", "agent": "claude",
            "model": null, "session": null, "tokens": null, "human_paced": false}}"#
    ));
    let seconds = start.zip(end).map_or(Value::Null, |(s, e)| Value::from(e - s));
    with(with(record, &[("started_at", at(start)), ("ended_at", at(end)), ("seconds", seconds)]), fields)
}

#[test]
fn turns_once_recorded() {
    let turns = Value::Array(vec![
        turn("spec", "spec.md", Some(0), Some(4000), &[("round", Value::from(0)), ("human_paced", Value::Bool(true))]),
        turn("build", "build-1.md", Some(4000), Some(4600), &[("agent", Value::from("codex"))]),
        turn(
            "quality",
            "quality-1-1.md",
            Some(4600),
            Some(4650),
            &[("quality_round", Value::from(1)), ("agent", Value::Null)],
        ),
        turn("review", "review-1.md", None, Some(4700), &[]),
        turn("build", "build-2.md", Some(4800), None, &[("round", Value::from(2)), ("agent", Value::from("codex"))]),
    ]);
    let out = shown(&[show_state(&[("turns", turns.clone())])]);
    assert!(
        out.contains(concat!(
            "\nturns, started in UTC\n",
            "    spec     0     claude  2026-10-03 04:00:00  1h 06m   spec.md\n",
            "    build    1     codex   2026-10-03 05:06:40  10m 00s  build-1.md\n",
            "    quality  1 q1  -       2026-10-03 05:16:40  50s      quality-1-1.md\n",
            "    review   1     claude  ?                    ?        review-1.md\n",
            "    build    2     codex   2026-10-03 05:20:00  ?        build-2.md\n",
        )),
        "{out}"
    );
    for saved in [show_state(&[]), show_state(&[("turns", json("[]"))])] {
        assert!(!shown(&[saved]).lines().any(|l| l.starts_with("turns")));
    }
    // In the machine's zone, as a run id names its start (run-usability/04).
    let cli = show_host(&[show_state(&[("turns", turns)])]);
    cli.f.clock.set_zone(jiff::tz::TimeZone::fixed(jiff::tz::offset(1)));
    let out = show(&cli, "a1b2c3").1;
    assert!(
        out.contains(
            "\nturns, started in UTC+01:00\n    spec     0     claude  2026-10-03 05:00:00  1h 06m   spec.md\n"
        ),
        "{out}"
    );
    // A zone without a name is named by the offsets its starts had, not today's: October is summer time.
    cli.f.clock.set_zone(jiff::tz::TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap());
    let out = show(&cli, "a1b2c3").1;
    assert!(out.contains("\nturns, started in UTC+02:00\n    spec     0     claude  2026-10-03 06:00:00"), "{out}");
}

#[test]
fn worktree_of_a_worktree_run() {
    let worktree = "/proj/.octoflow-ai/worktrees/a1b2c3";
    let out =
        shown(&[show_state(&[("worktree", Value::from(worktree)), ("branch", Value::from("orchestrator/x-a1b2c3"))])]);
    assert!(out.contains(&format!("\nworktree   {worktree}\nbranch     orchestrator/x-a1b2c3\n")), "{out}");
    assert!(!has_line(&shown(&[show_state(&[])]), "worktree"));
}

#[test]
fn every_agent_with_its_kind_and_pane() {
    let out = shown(&[show_state(&[])]);
    assert!(
        out.contains(
            "\nagents\n    spec    claude    w1:p1\n    build   codex     w1:p2\n    review  claude    w1:p3\n"
        ),
        "{out}"
    );
}

#[test]
fn files_oldest_first() {
    let cli = show_host(&[show_state(&[])]);
    for (mtime, name) in [(1, "spec.md"), (2, "build-1.md"), (3, "review-1.md")] {
        put(&cli, name, "x");
        cli.f.host.state().mtimes.insert(format!("{SHOW_DIR}/{name}"), mtime);
    }
    let out = show(&cli, "a1b2c3").1;
    assert!(
        out.contains(&format!(
            "\nfiles\n    {SHOW_DIR}/spec.md\n    {SHOW_DIR}/build-1.md\n    {SHOW_DIR}/review-1.md\n"
        )),
        "{out}"
    );
}

#[test]
fn the_last_review_in_a_later_round() {
    let cli = show_host(&[show_state(&[
        ("phase", Value::from("build")),
        ("round", Value::from(2)),
        ("verdict", Value::from(CHANGES_REQUESTED)),
    ])]);
    put(&cli, "review-1.md", "\n**VERDICT: CHANGES_REQUESTED**\n\n## Findings\n\n1. a bug\n");
    let out = show(&cli, "a1b2c3").1;
    assert!(out.ends_with(&format!("\nlast review: {SHOW_DIR}/review-1.md\n\n\n## Findings\n\n1. a bug\n")), "{out}");
    assert!(!out.contains("VERDICT"));
}

#[test]
fn a_run_an_earlier_release_started_with_its_fix_prompt_file_lists_and_shows_whole() {
    // Its saved FIX_PROMPT names {prev_review_path}, as a prompt file could before 0.58.0 (crate::prompts'
    // EARLIER_PLACEHOLDERS).
    let fields = [
        ("prompt_overrides", json(r#"{"FIX_PROMPT": "Fix {prev_review_path}; report to {build_path}."}"#)),
        ("agents", json(r#"{"build": {"name": "build-c0ffee", "pane": "w1:p2", "kind": "claude"}}"#)),
    ];
    let stale = with(mine(), &fields);
    let record = record(&stale, STALE_SECONDS + 1, true, &[]);
    let steps = json(DEFAULT_STEPS);
    assert_eq!(
        [key(&record, "steps"), key(&record, "role"), key(&record, "pane"), key(&record, "resume_command")],
        [steps.clone(), Value::from("build"), Value::from("w1:p2"), Value::from("octoflow resume c0ffee")]
    );
    let cli = alive();
    let doc = list_json(&cli, &[], &[(STALE_SECONDS + 1, stale)]);
    let listed = &doc.get("runs").and_then(Value::as_array).unwrap()[0];
    assert_eq!((listed.get("steps"), listed.get("role")), (Some(&steps), Some(&Value::from("build"))));
    assert_eq!(cli.main(&["list", "--cwd", "/proj"]), 0);
    assert_eq!(
        cli.lines()[0],
        "20260930-070000-c0ffee  build    round 1  stale: no heartbeat for 10m; resume: octoflow resume c0ffee --cwd /proj"
    );

    let later =
        [("phase", Value::from("build")), ("round", Value::from(2)), ("verdict", Value::from(CHANGES_REQUESTED))];
    let cli = show_host(&[show_state(&[&later[..], &fields[..1]].concat())]);
    put(&cli, "review-1.md", "VERDICT: CHANGES_REQUESTED\n\n1. a bug\n");
    let out = show(&cli, "a1b2c3").1;
    assert!(out.contains("\nworkflow   default: spec -> build -> review (back to build)\n"), "{out}");
    assert!(out.ends_with(&format!("\nlast review: {SHOW_DIR}/review-1.md\n\n1. a bug\n")), "{out}");
}

#[test]
fn a_review_without_a_verdict_line_is_shown_whole() {
    let cli = show_host(&[show_state(&[("phase", Value::from("review")), ("verdict", Value::Null)])]);
    put(&cli, "review-1.md", "half a review");
    let out = show(&cli, "a1b2c3").1;
    assert!(out.ends_with(&format!("\nlast review: {SHOW_DIR}/review-1.md\nhalf a review\n")), "{out}");
}

#[test]
fn each_verdict_step_s_verdicts_and_the_last_verdict_file_written() {
    let accepting = workflow_definition(&accepting());
    let verdicts = json(
        r#"[{"round": 1, "step": "review", "verdict": "APPROVE"}, {"round": 1, "step": "accept", "verdict": "CHANGES_REQUESTED"},
            {"round": 2, "step": "review", "verdict": "CHANGES_REQUESTED"}]"#,
    );
    let saved = show_state(&[
        ("workflow", Value::from("accepting")),
        ("workflow_definition", accepting),
        ("phase", Value::from("build")),
        ("round", Value::from(3)),
        ("verdict", Value::from(CHANGES_REQUESTED)),
        ("verdicts", verdicts),
    ]);
    let cli = show_host(&[saved]);
    put(&cli, "review-1.md", "VERDICT: APPROVE\nfine\n");
    put(&cli, "accept-1.md", "VERDICT: CHANGES_REQUESTED\nnot what was asked\n");
    put(&cli, "review-2.md", "VERDICT: CHANGES_REQUESTED\na bug\n");
    let out = show(&cli, "a1b2c3").1;
    assert!(
        out.contains(concat!(
            "\nverdicts\n",
            "    round 1  review  APPROVE\n",
            "    round 1  accept  CHANGES_REQUESTED\n",
            "    round 2  review  CHANGES_REQUESTED\n",
        )),
        "{out}"
    );
    assert!(out.ends_with(&format!("\nlast review: {SHOW_DIR}/review-2.md\na bug\n")), "{out}");
    // Round 2's acceptance, had it been written, is the later file of the round.
    put(&cli, "accept-2.md", "VERDICT: APPROVE\nas asked\n");
    assert!(show(&cli, "a1b2c3").1.ends_with(&format!("\nlast review: {SHOW_DIR}/accept-2.md\nas asked\n")));
    // A run saved before there were verdicts shows none.
    assert!(!shown(&[show_state(&[])]).lines().any(|line| line == "verdicts"));
}

#[test]
fn no_last_review() {
    let solo = workflow_definition(&solo());
    let cases = [
        show_state(&[
            ("workflow", Value::from("solo")),
            ("workflow_definition", solo),
            ("verdict", Value::from("FINISHED")),
        ]),
        show_state(&[("phase", Value::from("spec")), ("round", Value::from(0)), ("verdict", Value::Null)]),
        show_state(&[("workflow", Value::from("nosuch"))]),
    ];
    for saved in &cases {
        let cli = show_host(std::slice::from_ref(saved));
        for name in ["review-1.md", "build.md", "build-1.md"] {
            put(&cli, name, "VERDICT: APPROVE\n");
        }
        let (status, out) = show(&cli, "a1b2c3");
        assert_eq!(status, 0);
        assert!(!out.contains("last review"), "{out}");
    }
    assert!(shown(&cases[2..]).contains("\nworkflow   nosuch: this orchestrator cannot load it\n"));
    assert!(shown(&cases[..1]).contains("\nworkflow   solo: build\n"));
}

/// An ssh on PATH, in dir's bin, that logs the command it is given, one line a call in dir's calls, and runs it here
/// with sh, as sshd would run it there.
fn fake_ssh(dir: &TempDir) -> ProcessHost {
    let bin = dir.join("bin");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = -o ] || exit 99\neval \"last=\\${{$#}}\"\nprintf '%s\\n' \"$last\" | tr '\\n' ' ' >> '{}'\necho >> '{}'\nexec sh -c \"$last\"\n",
        dir.join("calls"),
        dir.join("calls")
    );
    crate::host::tests::tool(&bin, "ssh", &script);
    let path = format!("{bin}:{}", std::env::var("PATH").unwrap_or_default());
    let vars = std::env::vars_os().filter(|(k, _)| k != "PATH").chain([("PATH".into(), path.into())]);
    ProcessHost::in_environment(vars, &Interrupt::new()).over_ssh("remote-host")
}

#[test]
fn on_a_machine_everything_goes_over_ssh() {
    let dir = TempDir::new();
    let proj = dir.join("proj");
    let run_dir = format!("{proj}/.octoflow-ai/runs/{SHOW_ID}");
    std::fs::create_dir_all(&run_dir).unwrap();
    let saved = show_state(&[
        ("phase", Value::from("build")),
        ("round", Value::from(2)),
        ("verdict", Value::from(CHANGES_REQUESTED)),
    ]);
    let at = |seconds| std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
    let write = |name: &str, text: &str, seconds: u64| {
        let path = format!("{run_dir}/{name}");
        std::fs::write(&path, text).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(at(seconds)).unwrap();
    };
    write("state.json", &saved.to_string(), 1_000);
    write("spec.md", "spec", 7);
    write("review-1.md", "VERDICT: CHANGES_REQUESTED\nremote findings\n", 9);
    write("build-1.md", "report", 8);
    let host = fake_ssh(&dir);
    let cli = alive();
    let target = ["--machine", "M", "--cwd", "~/proj"].map(String::from);
    cli.with(|world| {
        let mut world = *world;
        world.with.host = &host;
        show_run(&world, &proj, "a1b2c3", &target)
    })
    .unwrap();
    let out = cli.take_out();
    let review = format!("{run_dir}/review-1.md");
    assert!(out.ends_with(&format!(
        "\nfiles\n    {run_dir}/spec.md\n    {run_dir}/build-1.md\n    {review}\n\nlast review: {review}\nremote findings\n"
    )), "{out}");
    assert!(out.contains("resume: octoflow resume a1b2c3 --machine M --cwd '~/proj'"), "{out}");
    // Each command went through ssh, the reads of the reviews among them, latest round first.
    let calls = std::fs::read_to_string(dir.join("calls")).unwrap();
    let reads: Vec<&str> = calls.lines().filter(|c| c.contains("/review-")).collect();
    assert_eq!(reads.len(), 2, "{calls}");
    assert!(reads[0].contains("review-2.md") && reads[1].contains("review-1.md"), "{calls}");
    assert!(calls.lines().any(|c| c.contains("state.json")), "{calls}");
}

#[test]
fn help() {
    let config = crate::env::ConfigDir::at("/nowhere");
    for (argv, text) in [(&["--help"][..], "show"), (&["show", "--help"][..], "RUN")] {
        let e = crate::cli::parse_args(argv.iter().map(std::ffi::OsString::from), &config).unwrap_err();
        assert_eq!(e.exit_code(), 0);
        let help = e.to_string();
        assert!(help.contains(text), "{help}");
        if argv[0] == "show" {
            // Words alone: where the help wraps depends on the terminal the tests run in.
            let words = help.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(words.contains("The run id, or the six-character key at its end"), "{help}");
        }
    }
}

// -- show names the quality gate -------------------------------------------------------------------------------------

#[test]
fn show_names_the_gate() {
    let cases = [
        (vec![("quality_job", Value::from("local"))], Some("quality    local".to_string())),
        // A run a release before 0.72.0 started on a Jenkins job, which its resume will put on the local gate.
        (
            vec![("quality_job", Value::from(JOB))],
            Some(format!("quality    local once resumed (Jenkins job {JOB}, removed in 0.72.0)")),
        ),
        // A done one, whose record keeps the gate it ran with, a resume only finishing its ending.
        (
            vec![("quality_job", Value::from(JOB)), ("phase", Value::from("done"))],
            Some(format!("quality    Jenkins job {JOB} (removed in 0.72.0)")),
        ),
        (vec![("quality_gate_disabled", Value::Bool(true))], Some("quality    off (turned off by resume)".to_string())),
        (vec![], None),
    ];
    for (fields, line) in cases {
        let cli = alive();
        let mut fields = fields;
        fields.push(("cwd", Value::from("/proj")));
        cli.save(&with(run("build"), &fields), 0);
        cli.with(|world| show_run(world, "/proj", "c0ffee", &[])).unwrap();
        let quality: Vec<String> = cli.lines().into_iter().filter(|l| l.starts_with("quality ")).collect();
        assert_eq!(quality, line.into_iter().collect::<Vec<_>>());
    }
}

// -- A blocked run's wait --------------------------------------------------------------------------------------------

#[test]
fn a_running_blocked_run_shows_its_question_and_pane() {
    let blocked = with(
        mine(),
        &[
            ("blocked", block()),
            ("agents", json(r#"{"build": {"name": "build-a1b2c3", "pane": "w1:p2", "kind": "claude"}}"#)),
        ],
    );
    assert_eq!(
        listed(&[(40, blocked.clone()), (STALE_SECONDS + 1, blocked)], &[]),
        [
            format!("20260930-070000-c0ffee  build    round 1  blocked: {QUESTION} (pane w1:p2)"),
            "20260930-070000-c0ffee  build    round 1  stale: no heartbeat for 10m; resume: octoflow resume c0ffee"
                .into(),
        ]
    );
}

#[test]
fn without_a_known_pane_only_the_question() {
    let unknown = with(mine(), &[("blocked", block()), ("workflow", Value::from("nosuch"))]);
    let no_agent = with(mine(), &[("blocked", block())]);
    assert_eq!(
        listed(&[(40, unknown), (40, no_agent)], &[]),
        [
            format!("20260930-070000-c0ffee  build    round 1  blocked: {QUESTION}  [nosuch workflow]"),
            format!("20260930-070000-c0ffee  build    round 1  blocked: {QUESTION}"),
        ]
    );
}

#[test]
fn show_of_a_blocked_run() {
    let cli = alive();
    cli.save(
        &show_state(&[
            ("phase", Value::from("build")),
            ("owner", me()),
            ("verdict", Value::Null),
            ("blocked", block()),
        ]),
        40,
    );
    assert_eq!(cli.main(&["show", "a1b2c3", "--cwd", "/proj"]), 0);
    assert_eq!(cli.lines()[0], format!("{SHOW_ID}  build    round 1  blocked: {QUESTION} (pane w1:p2)"));
}

#[test]
fn the_wait_is_listed() {
    // The state a Workflow saves while the Builder's BLOCKED report waits (crate::workflow's blocked tests).
    let saved = with(
        run("build"),
        &[
            ("run_id", Value::from("20260929-120000-a1b2c3")),
            ("owner", json(r#"{"host": "box", "pid": 7, "started_at": "2026-09-29T12:00:00+00:00"}"#)),
            (
                "agents",
                json(
                    r#"{"spec": {"name": "spec-a1b2c3", "pane": "w1:p1", "kind": "claude"}, "build": {"name": "build-a1b2c3", "pane": "w1:p2", "kind": "claude"}}"#,
                ),
            ),
            ("blocked", block()),
        ],
    );
    let mut cli = alive();
    cli.f.machine_name = "box".to_string();
    cli.with(|world| print_runs(world, &saved_runs(&[(40, saved)]), &[]));
    assert_eq!(cli.lines()[0], format!("20260929-120000-a1b2c3  build    round 1  blocked: {QUESTION} (pane w1:p2)"));
}

// -- The quality phase, and the gated step of a saved definition -----------------------------------------------------

#[test]
fn list_shows_the_quality_phase() {
    let lines = listed(&[(1_000_000, with(run("quality"), &[("quality_round", Value::from(2))]))], &[]);
    assert!(lines[0].starts_with("20260930-070000-c0ffee  quality  round 1 q2  stale"), "{}", lines[0]);
}

#[test]
fn list_reads_the_gated_step_from_the_saved_definition() {
    let state = with(
        run("impl"),
        &[
            ("quality_round", Value::from(2)),
            ("workflow", Value::from("impl")),
            ("workflow_definition", workflow_definition(&impl_())),
        ],
    );
    let lines = listed(&[(1_000_000, state)], &[]);
    assert!(lines[0].starts_with("20260930-070000-c0ffee  impl     round 1 q2"), "{}", lines[0]);
}

// -- The metrics command ---------------------------------------------------------------------------------------------

#[test]
fn the_metrics_command_prints_a_line_per_run_that_is_done() {
    let proj = TempDir::new();
    let runs = proj.join(".octoflow-ai/runs");
    for (run_id, metrics) in [
        ("1-aaaaaa", Some(r#"{"run_id": "1-aaaaaa", "outcome": "APPROVE"}"#)),
        ("2-bbbbbb", None),
        ("3-cccccc", Some("{\n \"run_id\": \"3-cccccc\",\n \"outcome\": \"error\"\n}")),
    ] {
        std::fs::create_dir_all(format!("{runs}/{run_id}")).unwrap();
        if let Some(metrics) = metrics {
            std::fs::write(format!("{runs}/{run_id}/metrics.json"), metrics).unwrap();
        }
    }
    let cli = Cli::on(Rc::new(FakeHost::default()));
    cli.f.run_processes();
    let argv = ["metrics", "--cwd", &proj.path()];
    // Each printed as one line, a file the run wrote over several lines too.
    assert_eq!(cli.main(&argv), 0);
    assert_eq!(
        cli.lines(),
        [r#"{"run_id":"1-aaaaaa","outcome":"APPROVE"}"#, r#"{"run_id":"3-cccccc","outcome":"error"}"#,]
    );
    // A file that is not JSON is corrupt.
    std::fs::write(format!("{runs}/3-cccccc/metrics.json"), "{\"run_id\": ").unwrap();
    cli.take_out();
    assert_eq!(cli.main(&argv), EXIT_ERROR);
}

#[test]
fn a_stale_run_of_the_desktop_app_s_waits_with_no_command_to_resume_it() {
    let app = with(mine(), &[("backend", Value::from("acp")), ("format", Value::from(crate::state::ACP_STATE_FORMAT))]);
    let stale = record(&app, STALE_SECONDS + 1, true, &[]);
    assert_eq!(key(&stale, "waiting"), json(r#"{"reason": "stale", "detail": null}"#));
    assert_eq!(key(&stale, "resume_command"), Value::Null);
}

#[test]
fn show_names_the_issue_a_run_was_taken_from() {
    let issue = json(r#"{"number": 7, "url": "https://github.com/o/r/issues/7", "default_branch": "main"}"#);
    let out = shown(&[show_state(&[("issue", issue)])]);
    assert!(out.lines().any(|line| line == "issue      #7 https://github.com/o/r/issues/7"), "{out}");
    assert!(!has_line(&shown(&[show_state(&[])]), "issue"));
}
