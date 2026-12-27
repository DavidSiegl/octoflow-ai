//! The state a run starts from: resumable_state (finding the run is crate::state's), resume --force against another
//! run of the checkout, the saved definitions and prompts that stop a resume, and a resume's quality round limits;
//! new_state; and resumed_state. The harness flags' resumable_state cases are in crate::workflow's harnesses tests,
//! beside the Workflow halves of the same cases.

use std::rc::Rc;

use super::*;
use crate::cli::args::{parse_args, Command};
use crate::cli::resume_check;
use crate::constants::{APPROVE, HEARTBEAT_SECONDS};
use crate::env::ConfigDir;
use crate::herdr::HerdrServer;
use crate::host::fake::FakeHost;
use crate::host::{GhError, Host, Issue, IssueText};
use crate::json::object;
use crate::json::Object;
use crate::state::Backend;
use crate::state::LOCAL_GATE;
use crate::test_support::{herdr_server, owner, quick, read_saved, resumable, solo, TempDir};
use crate::workflow::fixture::{quality_state, review_turn, saved_run, Fixture};
use crate::workflow_file::{workflow_definition, workflow_toml};
use serde_json::Value;

/// The Jenkins quality job a run saved by a release before 0.72.0 can name.
const JENKINS_JOB: &str = "Octoflow-AI/octoflow-ai-quality";

/// resume's arguments in argv, after `resume`.
fn resume_args(argv: &[&str]) -> ResumeArgs {
    let argv = ["resume"].iter().chain(argv).map(std::ffi::OsString::from);
    match parse_args(argv, &ConfigDir::at("/nowhere")) {
        Ok(Command::Resume(args)) => args,
        other => panic!("not a resume: {other:?}"),
    }
}

/// run's arguments in argv, after `run`, with the configuration directory config.
fn run_args(argv: &[&str], config: &ConfigDir) -> RunArgs {
    let argv = ["run"].iter().chain(argv).map(std::ffi::OsString::from);
    match parse_args(argv, config) {
        Ok(Command::Run(args)) => args,
        other => panic!("not a run: {other:?}"),
    }
}

/// state's state.json, with the fields of more put in.
fn saved_with(state: &RunState, more: &[(&str, Value)]) -> Object {
    let Value::Object(mut saved) = state.to_json() else { unreachable!("a state is saved as an object") };
    for (key, value) in more {
        saved.insert(key.to_string(), value.clone());
    }
    saved
}

/// map as JSON text, in its order.
fn dumps(map: &IndexMap<String, String>) -> String {
    serde_json::to_string(map).unwrap()
}

fn error(result: Result<RunState, OrchestratorError>) -> String {
    match result {
        Ok(state) => panic!("resumed: {}", state.run_id),
        Err(e) => e.0,
    }
}

// -- resumable_state -----------------------------------------------------------------------------------------------

/// The saved run of resumable_state's cases: in round 2 of build, with settings of its own, and the fields of more.
fn saved_settings(more: &[(&str, Value)]) -> Object {
    let mut state = saved_run("build", 2, &["spec", "build"]);
    state.max_rounds = 3;
    state.turn_timeout = 600;
    state.permission_mode = Some("auto".into());
    state.models = [("build".to_string(), "sonnet".to_string())].into_iter().collect();
    saved_with(&state, more)
}

#[test]
fn resume_turns_the_watch_on_and_off() {
    let state = resumable(&["--watch-pr"], &saved_settings(&[("pull_request", Value::Bool(true))])).unwrap();
    assert!(state.watch_pr);
    let watching =
        [("pull_request", Value::Bool(true)), ("watch_pr", Value::Bool(true)), ("watch", "awaiting_merge".into())];
    let state = resumable(&[], &saved_settings(&watching)).unwrap();
    assert_eq!((state.watch_pr, state.watch), (true, Some(crate::state::WatchStage::AwaitingMerge)));
    let state = resumable(&["--no-watch-pr"], &saved_settings(&watching)).unwrap();
    assert_eq!((state.watch_pr, state.watch), (false, None));
    let e = resumable(&["--watch-pr"], &saved_settings(&[])).unwrap_err();
    assert_eq!(e.0, "run 20260929-120000-a1b2c3 is a --no-pr run, so it has no pull request to watch");
}

#[test]
fn resume_no_pr_has_the_run_push_its_branch_alone() {
    let watching = [
        ("pull_request", Value::Bool(true)),
        ("watch_pr", Value::Bool(true)),
        ("answer_reviews", Value::Bool(true)),
        ("conflicts", serde_json::json!(["calc.py"])),
    ];
    let state = resumable(&["--no-pr"], &saved_settings(&watching)).unwrap();
    assert_eq!((state.pull_request, state.push_only), (true, Some(PushOnly::Asked)));
    // The pull request it was to watch, and to open as a draft over the conflict, will not be.
    assert_eq!((state.watch_pr, state.answer_reviews, state.conflicts.len()), (false, false, 0));
    // Kept by a resume without it, and by one after the push.
    for saved in ["asked", "pushed"] {
        let more = [("pull_request", Value::Bool(true)), ("push_only", saved.into())];
        for argv in [&[][..], &["--no-pr"]] {
            let state = resumable(argv, &saved_settings(&more)).unwrap();
            assert_eq!(serde_json::to_value(state.push_only).unwrap(), Value::from(saved), "{argv:?}");
        }
        let e = resumable(&["--watch-pr"], &saved_settings(&more)).unwrap_err();
        assert_eq!(e.0, "run 20260929-120000-a1b2c3 is a --no-pr run, so it has no pull request to watch");
    }
}

#[test]
fn resume_no_pr_is_refused_for_a_run_without_a_branch_to_push_or_with_its_pull_request_open() {
    let e = resumable(&["--no-pr"], &saved_settings(&[])).unwrap_err();
    assert!(e.0.starts_with("run 20260929-120000-a1b2c3 was started with --no-pr"), "{e}");
    let url = "https://github.com/o/r/pull/7";
    let opened = [("pull_request", Value::Bool(true)), ("pr_url", url.into())];
    let e = resumable(&["--no-pr"], &saved_settings(&opened)).unwrap_err();
    assert_eq!(e.0, format!("run 20260929-120000-a1b2c3 has already opened {url}, so --no-pr does not apply"));
}

#[test]
fn resume_sets_the_fix_limit_of_a_watching_run_alone() {
    let watching = [("pull_request", Value::Bool(true)), ("watch_pr", Value::Bool(true))];
    assert_eq!(resumable(&[], &saved_settings(&watching)).unwrap().max_watch_fixes, 3);
    assert_eq!(resumable(&["--max-watch-fixes", "1"], &saved_settings(&watching)).unwrap().max_watch_fixes, 1);
    let more = [("pull_request", Value::Bool(true))];
    let state = resumable(&["--watch-pr", "--max-watch-fixes", "0"], &saved_settings(&more)).unwrap();
    assert_eq!((state.watch_pr, state.max_watch_fixes), (true, 0));
    let e = resumable(&["--max-watch-fixes", "1"], &saved_settings(&more)).unwrap_err();
    assert_eq!(
        e.0,
        "run 20260929-120000-a1b2c3 does not watch its pull request, so --max-watch-fixes does not apply; add --watch-pr"
    );
}

#[test]
fn resume_keeps_the_saved_review_bots_unless_review_bot_is_given() {
    let saved = [
        ("pull_request", Value::Bool(true)),
        ("watch_pr", Value::Bool(true)),
        ("answer_reviews", Value::Bool(true)),
        ("review_bots", serde_json::json!(["copilot-pull-request-reviewer"])),
    ];
    assert_eq!(resumable(&[], &saved_settings(&saved)).unwrap().review_bots, ["copilot-pull-request-reviewer"]);
    let state = resumable(&["--review-bot", "a", "--review-bot", "b"], &saved_settings(&saved)).unwrap();
    assert_eq!(state.review_bots, ["a", "b"]);
    // Kept while the run stops answering, for a resume that turns it on again.
    let state = resumable(&["--no-answer-reviews"], &saved_settings(&saved)).unwrap();
    assert_eq!((state.answer_reviews, state.review_bots.len()), (false, 1));
}

#[test]
fn resume_turns_answering_reviews_on_and_off() {
    let watching = [("pull_request", Value::Bool(true)), ("watch_pr", Value::Bool(true))];
    assert!(!resumable(&[], &saved_settings(&watching)).unwrap().answer_reviews);
    let state = resumable(&["--answer-reviews"], &saved_settings(&watching)).unwrap();
    assert!(state.answer_reviews);
    let answering =
        [("pull_request", Value::Bool(true)), ("watch_pr", Value::Bool(true)), ("answer_reviews", Value::Bool(true))];
    assert!(resumable(&[], &saved_settings(&answering)).unwrap().answer_reviews);
    assert!(!resumable(&["--no-answer-reviews"], &saved_settings(&answering)).unwrap().answer_reviews);
    // A run that stops watching stops answering.
    let state = resumable(&["--no-watch-pr"], &saved_settings(&answering)).unwrap();
    assert_eq!((state.watch_pr, state.answer_reviews), (false, false));
    let more = [("pull_request", Value::Bool(true))];
    let state = resumable(&["--watch-pr", "--answer-reviews"], &saved_settings(&more)).unwrap();
    assert_eq!((state.watch_pr, state.answer_reviews), (true, true));
    let e = resumable(&["--answer-reviews"], &saved_settings(&more)).unwrap_err();
    assert_eq!(
        e.0,
        "run 20260929-120000-a1b2c3 does not watch its pull request, so --answer-reviews does not apply; add --watch-pr"
    );
}

#[test]
fn a_failed_watch_is_resumable() {
    let mut state = saved_run("watch", 1, &["spec", "build", "review"]);
    (state.pull_request, state.watch_pr, state.pr_url) = (true, true, Some("https://github.com/o/r/pull/7".into()));
    state.error = Some("pull request https://github.com/o/r/pull/7 failed check build".into());
    let state = resumable(&[], &saved_with(&state, &[])).unwrap();
    assert_eq!(state.phase, "watch");
}

#[test]
fn saved_settings_are_kept() {
    let state = resumable(&[], &saved_settings(&[])).unwrap();
    assert_eq!((state.max_rounds, state.turn_timeout, state.permission_mode.as_deref()), (3, 600, Some("auto")));
    assert_eq!(dumps(&state.models), r#"{"build":"sonnet"}"#);
}

#[test]
fn flags_override_saved_settings() {
    let flags = ["--max-rounds", "5", "--timeout", "60", "--permission-mode", "acceptEdits", "--review-model", "opus"];
    let state = resumable(&flags, &saved_settings(&[])).unwrap();
    assert_eq!((state.max_rounds, state.turn_timeout, state.permission_mode.as_deref()), (5, 60, Some("acceptEdits")));
    assert_eq!(dumps(&state.models), r#"{"build":"sonnet","review":"opus"}"#);
}

#[test]
fn a_resume_timeout_of_0_or_less_is_saved_as_0() {
    for given in ["0", "-5"] {
        let state = resumable(&["--timeout", given], &saved_settings(&[])).unwrap();
        assert_eq!(state.turn_timeout, 0, "--timeout {given}");
    }
}

#[test]
fn a_run_an_earlier_release_saved_is_refused_with_what_to_do() {
    let mut saved = saved_settings(&[]);
    saved.shift_remove("format");
    let e = error(resumable(&[], &saved));
    assert_eq!(
        e,
        format!(
            "run 20260929-120000-a1b2c3 was saved by an octoflow before {}; finish or close it with that release, or \
             remove .octoflow-ai/runs/20260929-120000-a1b2c3",
            crate::state::STATE_FORMAT_SINCE
        )
    );
}

#[test]
fn max_rounds_below_the_saved_round() {
    let e = error(resumable(&["--max-rounds", "1"], &saved_settings(&[])));
    assert_eq!(e, "run 20260929-120000-a1b2c3 is already in round 2; --max-rounds 1 is too low");
}

#[test]
fn live_run_needs_force() {
    let me = [("host", Value::from("here")), ("pid", Value::from(42)), ("started_at", Value::from("x"))];
    let saved = Value::Object(saved_settings(&[("owner", Value::Object(object(me)))]));
    let alive = |_: i64| true;
    let e = resumable_state(
        &[read_saved(30, &saved)],
        &resume_args(&["a1b2c3"]),
        "/proj",
        ThisMachine::new("here", &alive, &|_| None),
    )
    .unwrap_err();
    assert_eq!(
        e.0,
        "run 20260929-120000-a1b2c3 looks alive (pid 42 on here, beat 30s ago); pass --force to take it over"
    );
    let forced = resumable_state(
        &[read_saved(30, &saved)],
        &resume_args(&["a1b2c3", "--force"]),
        "/proj",
        ThisMachine::new("here", &alive, &|_| None),
    );
    assert_eq!(forced.unwrap().0.run_id, "20260929-120000-a1b2c3");
}

#[test]
fn a_done_run_still_ending_needs_force() {
    let me = [("host", Value::from("here")), ("pid", Value::from(42)), ("started_at", Value::from("x"))];
    let done = [("phase", Value::from("done")), ("owner", Value::Object(object(me)))];
    let saved = Value::Object(saved_settings(&done));
    let alive = |_: i64| true;
    let e = resumable_state(
        &[read_saved(30, &saved)],
        &resume_args(&["a1b2c3"]),
        "/proj",
        ThisMachine::new("here", &alive, &|_| None),
    )
    .unwrap_err();
    assert_eq!(
        e.0,
        "run 20260929-120000-a1b2c3 looks alive (pid 42 on here, beat 30s ago); pass --force to take it over"
    );
    // Once its orchestrator is gone, it is resumed so that its ending is finished.
    let dead = |_: i64| false;
    let late = HEARTBEAT_SECONDS + 1;
    assert!(resumable_state(
        &[read_saved(late, &saved)],
        &resume_args(&["a1b2c3"]),
        "/proj",
        ThisMachine::new("here", &dead, &|_| None)
    )
    .is_ok());
}

#[test]
fn a_done_run_keeps_the_settings_it_ran_with() {
    let done = saved_settings(&[("phase", Value::from("done")), ("machine", Value::from("box"))]);
    let flags = ["--max-rounds", "9", "--review-model", "opus", "--machine", "remote", "--cwd", "~/p"];
    let state = resumable(&flags, &done).unwrap();
    let as_saved = RunState::from_saved(&done).unwrap();
    assert_eq!(
        (state.max_rounds, &state.models, &state.machine),
        (as_saved.max_rounds, &as_saved.models, &as_saved.machine)
    );
}

#[test]
fn machine_of_the_resume_is_saved() {
    let state = resumable(&["--machine", "remote", "--cwd", "~/p"], &saved_settings(&[])).unwrap();
    assert_eq!(state.machine.as_deref(), Some("remote"));
    // And without --machine none, whatever the run was started with.
    let state = resumable(&[], &saved_settings(&[("machine", Value::from("box"))])).unwrap();
    assert_eq!(state.machine, None);
}

#[test]
fn a_closed_run_is_not_resumed_even_with_force() {
    let saved = saved_settings(&[("closed", Value::from("2026-10-01T00:00:00+00:00"))]);
    assert_eq!(error(resumable(&["--force"], &saved)), "run 20260929-120000-a1b2c3 was closed; start a new run");
}

#[test]
fn a_run_whose_closed_is_empty_is_resumed() {
    // close never writes "", and RunState::is_closed reads it as not closed, as list and drain do.
    let state = resumable(&[], &saved_settings(&[("closed", Value::from(""))])).unwrap();
    assert_eq!(state.closed.as_deref(), Some(""));
}

// -- resume --force against another run of the checkout ------------------------------------------------------------

/// resume --force of run a1b2c3 on host, which looks alive: saved 30 s ago by a live pid on this machine ("here", the
/// Fixture's). The fixture of
/// the state resumable_state gives, its pid_alive taking every pid for alive.
fn force_resume(host: Rc<FakeHost>) -> Fixture {
    let mut saved = saved_run("review", 1, &["spec", "build", "review"]);
    saved.owner = Some(owner("here", 4242));
    host.state().files.insert(format!("{}/state.json", saved.dir()), saved.to_text());
    host.state().ages.insert(saved.run_id.clone(), 30);
    let runs = host.run_states("/proj").unwrap();
    let (state, _) = resumable_state(
        &runs,
        &resume_args(&["a1b2c3", "--force"]),
        "/proj",
        ThisMachine::new("here", &|_| true, &|_| None),
    )
    .expect("--force resumes a run that looks alive");
    let mut f = Fixture::resume(host, state, vec![("review", vec![review_turn(1, APPROVE)])], &[], &[]);
    f.pid_alive = Box::new(|_| true);
    f
}

#[test]
fn force_takes_over_the_run_itself() {
    let f = force_resume(Rc::new(FakeHost::default()));
    assert_eq!(f.workflow(f.as_saved()).run(), Ok(Some(APPROVE.to_string())));
}

#[test]
fn force_does_not_override_another_live_run() {
    // The checkout's other run, saved 16 s ago by a live orchestrator of this machine ("here", the Fixture's).
    let other_id = "20261009-220151-537935";
    let host = Rc::new(FakeHost::default());
    let mut other = RunState::new(other_id, "another task", "/proj");
    other.phase = "build".into();
    other.round = 1;
    other.owner = Some(owner("here", 3_354_482));
    let other_path = format!("{}/state.json", other.dir());
    host.state().files.insert(other_path.clone(), other.to_text());
    host.state().ages.insert(other_id.to_string(), 16);
    let f = force_resume(host);
    let e = f.workflow(f.as_saved()).run().unwrap_err();
    let expected = format!(
        "run {other_id} is running in /proj (pid 3354482 on here, beat 16s ago); one run at a time per checkout: \
         wait for it, stop it, or use another clone"
    );
    assert_eq!(e.to_string(), expected);
    let saved = f.saved();
    assert_eq!((saved.get("error"), saved.get("owner")), (Some(&Value::from(expected)), Some(&Value::Null)));
    assert!(f.herdr.state().calls.is_empty());
    assert_eq!(f.host.state().files.get(&other_path), Some(&other.to_text()));
}

// -- What a resume cannot read ---------------------------------------------------------------------------------------

#[test]
fn a_saved_definition_with_an_unreadable_template_stops_the_resume() {
    let Value::Object(mut definition) = workflow_definition(&quick()) else { unreachable!("a definition is a table") };
    let Some(Value::Array(steps)) = definition.get_mut("steps") else { unreachable!("a definition has steps") };
    let Some(Value::Object(first)) = steps.get_mut(0) else { unreachable!("quick has a first step") };
    first.insert("prompt".into(), Value::from("{task:d}"));
    let more = [("workflow", Value::from("quick")), ("workflow_definition", Value::Object(definition))];
    let e = error(resumable(&[], &saved_with(&saved_run("build", 1, &[]), &more)));
    assert!(e.contains("saved with the run is invalid: step 1 (build): prompt: placeholder {task:d} at line 1, column 1 has a format spec"), "{e}");
}

#[test]
fn a_corrupt_saved_definition_is_an_error() {
    let definition = Value::Object(object([("steps", Value::Array(vec![]))]));
    let more = [("workflow", Value::from("quick")), ("workflow_definition", definition)];
    let e = error(resumable(&[], &saved_with(&saved_run("build", 1, &[]), &more)));
    assert!(e.contains("the definition of workflow quick saved with the run is invalid: it has no [[steps]]"), "{e}");
}

#[test]
fn a_state_that_replaces_an_unknown_prompt() {
    let overrides = Value::Object(object([("LATER_NOTE", Value::from("x"))]));
    let e = error(resumable(&[], &saved_with(&saved_run("build", 1, &[]), &[("prompt_overrides", overrides)])));
    assert!(
        e.contains("run state 20260929-120000-a1b2c3 replaces prompt LATER_NOTE, which this orchestrator lacks"),
        "{e}"
    );
}

// -- A resume's quality round limit ----------------------------------------------------------------------------------

/// The state.json of a run in phase, round rnd and quality round q, with the quality gate.
fn gated_run(phase: &str, rnd: u32, q: u32) -> Object {
    let mut state = saved_run(phase, rnd, &["spec", "build"]);
    state.quality_gate = QualityGate::local();
    state.quality_round = q;
    saved_with(&state, &[])
}

#[test]
fn resume_limit_against_the_saved_quality_round() {
    let quality = saved_with(&quality_state(2), &[]);
    let e = error(resumable(&["--max-quality-rounds", "1"], &quality));
    assert!(e.ends_with("already in quality round 2 of its quality phase; --max-quality-rounds 1 is too low"), "{e}");
    assert_eq!(resumable(&["--max-quality-rounds", "2"], &quality).unwrap().max_quality_rounds, 2);

    let build = gated_run("build", 1, 2);
    let e = error(resumable(&["--max-quality-rounds", "2"], &build));
    assert!(e.contains("already in quality round 2 of its build phase"), "{e}");
    assert_eq!(resumable(&["--max-quality-rounds", "3"], &build).unwrap().max_quality_rounds, 3);
    // Round q = 0 has had no quality round yet.
    resumable(&["--max-quality-rounds", "1"], &gated_run("build", 2, 0)).unwrap();
    // Without the flag, the saved limit is checked the same way.
    let mut past = gated_run("build", 1, 3);
    past.insert("max_quality_rounds".into(), Value::from(3));
    assert!(error(resumable(&[], &past)).ends_with("--max-quality-rounds 3 is too low"));
}

#[test]
fn resume_limit_needs_the_gate() {
    let saved = saved_with(&saved_run("build", 1, &[]), &[]);
    assert!(error(resumable(&["--max-quality-rounds", "2"], &saved)).contains("has no quality gate"));
    // The gate this resume turns on is enough.
    let state = resumable(&["--quality-gate", LOCAL_GATE, "--max-quality-rounds", "2"], &saved).unwrap();
    assert_eq!(state.max_quality_rounds, 2);
}

// -- new_state ---------------------------------------------------------------------------------------------------

/// A Connected of f's fakes and the configuration directory config.
fn connected<'a>(f: &'a Fixture, config: &'a ConfigDir) -> Connected<'a> {
    Connected {
        with: f.collaborators(),
        places: &*f.herdr,
        config,
        stdout: &|_| {},
        stderr: &|_| {},
        workflow: &crate::cli::run_workflow,
        // None is started: new_state's tests start no run.
        child_runs: Box::leak(Box::new(crate::cli::ProcessChildren::new())),
        acp: false,
    }
}

#[test]
fn a_new_run_takes_the_defaults_and_the_flags() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let (state, pipeline) = new_state(&run_args(&["--", "a task"], &config), "/proj", None, &world).unwrap();
    assert_eq!((state.task.as_str(), state.cwd.as_str(), state.phase.as_str()), ("a task", "/proj", "spec"));
    assert_eq!((state.workflow.as_str(), pipeline.name()), ("default", "default"));
    assert_eq!((state.max_rounds, state.turn_timeout, state.max_quality_rounds), (3, 1800, 3));
    assert!(state.refs_by_id);
    assert_eq!(
        (state.pull_request, &state.worktree, &state.quality_gate, &state.machine),
        (true, &None, &QualityGate::Never, &None)
    );
    assert!(state.models.is_empty() && state.next_harnesses.is_empty() && state.prompt_overrides.is_empty());
    assert!(!state.watch_pr);
    let id = &state.run_id;
    assert!(id.len() == 22 && id.as_bytes()[8] == b'-' && id.as_bytes()[15] == b'-', "{id}");
    assert!(id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'), "{id}");

    let flags = [
        "--max-rounds",
        "5",
        "--timeout",
        "60",
        "--permission-mode",
        "plan",
        "--model",
        "m",
        "--build-model",
        "b",
        "--role-model",
        "review=r",
        "--agent",
        "codex",
        "--role-agent",
        "spec=agy",
        "--no-pr",
        "--worktree",
        "--quality-gate",
        LOCAL_GATE,
        "--max-quality-rounds",
        "2",
        "--machine",
        "box",
        "--cwd",
        "/p",
        "--",
        "a task",
    ];
    let (state, _) = new_state(&run_args(&flags, &config), "/proj", None, &world).unwrap();
    assert_eq!((state.max_rounds, state.turn_timeout, state.max_quality_rounds), (5, 60, 2));
    assert_eq!((state.permission_mode.as_deref(), state.machine.as_deref()), (Some("plan"), Some("box")));
    assert_eq!(dumps(&state.models), r#"{"spec":"m","build":"b","review":"r"}"#);
    assert_eq!(dumps(&state.next_harnesses), r#"{"spec":"agy","build":"codex","review":"codex"}"#);
    assert_eq!((state.pull_request, &state.quality_gate), (false, &QualityGate::local()));
    assert_eq!(state.worktree, Some(format!("/proj/.octoflow-ai/worktrees/{}", state.key())));
    let (state, _) = new_state(&run_args(&["--watch-pr", "t"], &config), "/proj", None, &world).unwrap();
    assert!(state.watch_pr && state.pull_request);
    assert_eq!(state.max_watch_fixes, 3);
    let flags = ["--watch-pr", "--max-watch-fixes", "1", "t"];
    assert_eq!(new_state(&run_args(&flags, &config), "/proj", None, &world).unwrap().0.max_watch_fixes, 1);
    // A timeout of 0 is no limit, and a negative one is taken as 0.
    for given in ["0", "-5"] {
        let (state, _) = new_state(&run_args(&["--timeout", given, "t"], &config), "/proj", None, &world).unwrap();
        assert_eq!(state.turn_timeout, 0, "--timeout {given}");
    }
}

#[test]
fn a_new_run_takes_the_run_id_given_unless_its_directory_is_there() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let id = "20261103-142233-a1b2c3";
    let (state, _) = new_state(&run_args(&["--run-id", id, "t"], &config), "/proj", None, &world).unwrap();
    assert_eq!(state.run_id, id);
    // A directory with any file in it, a state.json or not, is a run's.
    f.host.state().files.insert(format!("/proj/.octoflow-ai/runs/{id}/log.md"), String::new());
    let e = new_state(&run_args(&["--run-id", id, "t"], &config), "/proj", None, &world).unwrap_err();
    assert_eq!(e.0, format!("/proj/.octoflow-ai/runs/{id} exists already; a new run needs an id of its own"));
    // One serve made for the run it starts, with the start's log alone, is not.
    f.host.state().files.shift_remove(&format!("/proj/.octoflow-ai/runs/{id}/log.md"));
    f.host.state().files.insert(format!("/proj/.octoflow-ai/runs/{id}/{START_LOG}"), String::new());
    let (state, _) = new_state(&run_args(&["--run-id", id, "t"], &config), "/proj", None, &world).unwrap();
    assert_eq!(state.run_id, id);
    f.host.state().files.insert(format!("/proj/.octoflow-ai/runs/{id}/state.json"), String::new());
    let e = new_state(&run_args(&["--run-id", id, "t"], &config), "/proj", None, &world).unwrap_err();
    assert!(e.0.ends_with("exists already; a new run needs an id of its own"), "{}", e.0);
    // Another project's run of that id is no matter.
    let (state, _) = new_state(&run_args(&["--run-id", id, "t"], &config), "/other", None, &world).unwrap();
    assert_eq!(state.run_id, id);
}

#[test]
fn a_new_run_from_a_spec_starts_after_its_contract_step_and_takes_its_title() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let spec = crate::spec_file::SpecFile { path: "/s.md".into(), text: "# Add subtract\n\nbody\n".into() };
    let (state, _) = new_state(&run_args(&["--spec", "/s.md"], &config), "/proj", Some(&spec), &world).unwrap();
    assert_eq!((state.task.as_str(), state.phase.as_str()), ("Add subtract", "build"));
    // A task given is kept.
    let (state, _) = new_state(&run_args(&["--spec", "/s.md", "mine"], &config), "/proj", Some(&spec), &world).unwrap();
    assert_eq!(state.task, "mine");
}

#[test]
fn a_new_run_of_a_workflow_file_or_a_named_one() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    std::fs::create_dir_all(d.join("workflows")).unwrap();
    std::fs::write(d.join("workflows/quick.toml"), workflow_toml(&quick())).unwrap();
    std::fs::write(d.join("solo.toml"), workflow_toml(&solo())).unwrap();
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let (state, pipeline) =
        new_state(&run_args(&["--workflow", "quick", "t"], &config), "/proj", None, &world).unwrap();
    assert_eq!((state.workflow.as_str(), state.phase.as_str(), pipeline.name()), ("quick", "build", "quick"));
    let file = d.join("solo.toml");
    let (state, _) = new_state(&run_args(&["--workflow-file", &file, "t"], &config), "/proj", None, &world).unwrap();
    assert_eq!(state.workflow, "solo");
    // Roles the workflow lacks.
    let flags = ["--workflow-file", &file, "--role-model", "review=x", "t"];
    let e = new_state(&run_args(&flags, &config), "/proj", None, &world).unwrap_err();
    assert_eq!(e.0, "--role-model names role review, which the workflow does not have; its roles are build");
    let flags = ["--workflow-file", &file, "--role-agent", "spec=pi", "t"];
    let e = new_state(&run_args(&flags, &config), "/proj", None, &world).unwrap_err();
    assert!(e.0.starts_with("--role-agent names role spec"), "{e}");
}

#[test]
fn a_workflow_s_watch_pr_is_the_run_s_unless_a_flag_says_otherwise() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let file = d.join("watching.toml");
    std::fs::write(&file, format!("watch_pr = true\n{}", workflow_toml(&quick()))).unwrap();
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let watches = |flags: &[&str]| {
        let flags: Vec<&str> = ["--workflow-file", file.as_str()].iter().chain(flags).copied().collect();
        new_state(&run_args(&flags, &config), "/proj", None, &world).map(|(state, _)| state.watch_pr)
    };
    assert!(watches(&["t"]).unwrap());
    assert!(!watches(&["--no-watch-pr", "t"]).unwrap());
    // A --no-pr run has no pull request to watch.
    assert!(!watches(&["--no-pr", "t"]).unwrap());
    assert!(watches(&["--max-watch-fixes", "1", "t"]).unwrap());
    let e = watches(&["--no-pr", "--max-watch-fixes", "1", "t"]).unwrap_err();
    assert_eq!(
        e.0,
        "--max-watch-fixes applies only to a run that watches its pull request, and a --no-pr run opens none"
    );
    let e = new_state(&run_args(&["--max-watch-fixes", "1", "t"], &config), "/proj", None, &world).unwrap_err();
    assert!(e.0.contains("give --watch-pr, or a workflow with watch_pr = true"), "{e}");
}

#[test]
fn a_workflow_s_answer_reviews_is_the_run_s_unless_a_flag_says_otherwise() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let (both, alone) = (d.join("answering.toml"), d.join("alone.toml"));
    std::fs::write(&both, format!("watch_pr = true\nanswer_reviews = true\n{}", workflow_toml(&quick()))).unwrap();
    std::fs::write(&alone, format!("answer_reviews = true\n{}", workflow_toml(&quick()))).unwrap();
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let answers = |file: &str, flags: &[&str]| {
        let flags: Vec<&str> = ["--workflow-file", file].iter().chain(flags).copied().collect();
        new_state(&run_args(&flags, &config), "/proj", None, &world).map(|(state, _)| state.answer_reviews)
    };
    assert!(answers(&both, &["t"]).unwrap());
    assert!(!answers(&both, &["--no-answer-reviews", "t"]).unwrap());
    // Only a run that watches answers: the workflow's key alone does not make it watch.
    assert!(!answers(&both, &["--no-watch-pr", "t"]).unwrap());
    assert!(!answers(&alone, &["t"]).unwrap());
    assert!(answers(&alone, &["--watch-pr", "t"]).unwrap());
    let e = answers(&alone, &["--answer-reviews", "t"]).unwrap_err();
    assert_eq!(
        e.0,
        "--answer-reviews applies only to a run that watches its pull request: give --watch-pr, or a workflow with \
         watch_pr = true"
    );
    let e = answers(&both, &["--no-pr", "--answer-reviews", "t"]).unwrap_err();
    assert!(e.0.ends_with(", and a --no-pr run opens none"), "{e}");
    // Without either, no run answers.
    let (state, _) = new_state(&run_args(&["--watch-pr", "t"], &config), "/proj", None, &world).unwrap();
    assert!(!state.answer_reviews);
}

#[test]
fn review_bot_flags_replace_the_workflow_s_review_bots() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let naming = d.join("naming.toml");
    let key = "review_bots = [\"copilot-pull-request-reviewer\", \"coderabbitai\"]";
    std::fs::write(&naming, format!("watch_pr = true\nanswer_reviews = true\n{key}\n{}", workflow_toml(&quick())))
        .unwrap();
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    let bots = |flags: &[&str]| {
        let (state, _) = new_state(&run_args(flags, &config), "/proj", None, &world).unwrap();
        state.review_bots
    };
    assert_eq!(bots(&["--workflow-file", &naming, "t"]), ["copilot-pull-request-reviewer", "coderabbitai"]);
    let flagged = ["--workflow-file", &naming, "--review-bot", "sourcery-ai", "--review-bot", "x[bot]", "t"];
    assert_eq!(bots(&flagged), ["sourcery-ai", "x[bot]"]);
    assert!(bots(&["--watch-pr", "--answer-reviews", "t"]).is_empty());
    assert_eq!(bots(&["--watch-pr", "--answer-reviews", "--review-bot", "a", "t"]), ["a"]);
}

// -- resumed_state -------------------------------------------------------------------------------------------------

#[test]
fn a_resume_finds_its_run_on_the_host_and_switches_its_gate() {
    let host = Rc::new(FakeHost::default());
    let mut saved = saved_run("build", 1, &["spec", "build"]);
    saved.quality_gate = QualityGate::local();
    host.state().files.insert(format!("{}/state.json", saved.dir()), saved.to_text());
    host.state().ages.insert(saved.run_id.clone(), 10_000);
    let f = Fixture::on(host, saved, vec![]);
    let config = ConfigDir::at("/nowhere");
    let world = connected(&f, &config);
    let (state, pipeline) = resumed_state(&resume_args(&["a1b2c3"]), "/proj", &world).unwrap();
    assert_eq!((&state.quality_gate, pipeline.name()), (&QualityGate::local(), "default"));
    let (state, _) = resumed_state(&resume_args(&["a1b2c3", "--no-quality-gate"]), "/proj", &world).unwrap();
    assert_eq!(state.quality_gate, QualityGate::TurnedOff);
    let e = resumed_state(&resume_args(&["b0b0b0"]), "/proj", &world).unwrap_err();
    assert_eq!(e.0, "no run b0b0b0 under /proj/.octoflow-ai/runs");
}

#[test]
fn a_run_of_the_jenkins_gate_resumes_on_the_local_gate() {
    // A quality build in flight, as a release before 0.72.0 saved it: a Jenkins job of any name, `local` too, as a
    // release before 0.63.0 took it.
    let ci = object([("ref", Value::from("orchestrator-ci/a1b2c3-1-q1")), ("sha", Value::from("snap1"))]);
    for job in [JENKINS_JOB, LOCAL_GATE] {
        let host = Rc::new(FakeHost::default());
        let state = quality_state(1);
        let saved = saved_with(&state, &[("quality_job", Value::from(job)), ("ci", Value::Object(ci.clone()))]);
        host.state().files.insert(format!("{}/state.json", state.dir()), Value::Object(saved).to_string());
        host.state().ages.insert(state.run_id.clone(), 10_000);
        let f = Fixture::on(host, state, vec![]).gated();
        let config = ConfigDir::at("/nowhere");
        let world = connected(&f, &config);
        let (resumed, _) = resumed_state(&resume_args(&["a1b2c3"]), "/proj", &world).unwrap();
        assert_eq!((&resumed.quality_gate, resumed.ci.is_empty()), (&QualityGate::local(), true), "{job}");
        assert_eq!((resumed.phase.as_str(), resumed.quality_round), ("quality", 1), "{job}");
        let warning = format!(
            "run 20260929-120000-a1b2c3: the Jenkins quality gate was removed in 0.72.0, so the local gate replaces \
             job {job}"
        );
        assert_eq!(f.told.lines(), [warning], "{job}");
    }
}

#[test]
fn a_run_of_the_jenkins_gate_past_round_0_needs_the_local_gates_preflight() {
    // Such a run passed only the Jenkins gate's checks; round 0's are the Workflow's, before the interview.
    let host = Rc::new(FakeHost::default());
    host.state().gitleaks_missing = true;
    let state = quality_state(1);
    let saved = saved_with(&state, &[("quality_job", Value::from(JENKINS_JOB))]);
    host.state().files.insert(format!("{}/state.json", state.dir()), Value::Object(saved).to_string());
    host.state().ages.insert(state.run_id.clone(), 10_000);
    let f = Fixture::on(host, state, vec![]);
    let config = ConfigDir::at("/nowhere");
    let world = connected(&f, &config);
    let e = resumed_state(&resume_args(&["a1b2c3"]), "/proj", &world).unwrap_err();
    assert!(e.0.contains("the quality gate scans each snapshot for secrets"), "{e}");
    // A run whose gate goes off needs none of it.
    let (resumed, _) = resumed_state(&resume_args(&["a1b2c3", "--no-quality-gate"]), "/proj", &world).unwrap();
    assert_eq!(resumed.quality_gate, QualityGate::TurnedOff);
}

/// The herdr server whose session is session, its socket path unset.
fn session(session: &str) -> HerdrServer {
    herdr_server(None, Some(session))
}

#[test]
fn a_run_saves_the_herdr_server_it_starts_in_and_a_resume_keeps_it() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    let world = connected(&f, &config);
    f.herdr.state().server = Some(session("work"));
    let (state, _) = new_state(&run_args(&["t"], &config), "/proj", None, &world).unwrap();
    assert_eq!(state.herdr_server, Some(session("work")));
    // A herdr forwarding to a machine reaches none of this machine's.
    f.herdr.state().server = None;
    let on_box = run_args(&["--machine", "box", "--cwd", "/p", "t"], &config);
    let (state, _) = new_state(&on_box, "/proj", None, &world).unwrap();
    assert_eq!(state.herdr_server, None);

    // A resume keeps the server the run saved: its workspace is there, and Agents::open replaces the server
    // only when it opens a new workspace.
    let host = Rc::new(FakeHost::default());
    let mut saved = saved_run("build", 1, &["spec", "build"]);
    saved.herdr_server = Some(session("old"));
    host.state().files.insert(format!("{}/state.json", saved.dir()), saved.to_text());
    host.state().ages.insert(saved.run_id.clone(), 10_000);
    let f = Fixture::on(host, saved, vec![]);
    let world = connected(&f, &config);
    f.herdr.state().server = Some(session("new"));
    let (state, _) = resumed_state(&resume_args(&["a1b2c3"]), "/proj", &world).unwrap();
    assert_eq!(state.herdr_server, Some(session("old")));
}

#[test]
fn a_run_is_resumable_exactly_when_resume_takes_it_and_has_something_left_to_do() {
    let me = || {
        let owner = [("host", Value::from("here")), ("pid", Value::from(42)), ("started_at", Value::from("x"))];
        Value::Object(object(owner))
    };
    let acp = [("backend", Value::from("acp")), ("format", Value::from(crate::state::ACP_STATE_FORMAT))];
    let late = HEARTBEAT_SECONDS + 1;
    let done_released = || saved_settings(&[("phase", Value::from("done")), ("verdict", Value::from(APPROVE))]);
    // Each: what it is, its state.json, its age, whether its owner's pid is alive, whether its directory lacks a file
    // the ending writes, whether it is resumable.
    let cases = [
        ("stale", saved_settings(&[("owner", me())]), late, false, false, true),
        ("interrupted", saved_settings(&[("error", Value::from("interrupted"))]), late, false, false, true),
        (
            "failed",
            saved_settings(&[("error", Value::from("[build] claude failed: not logged in"))]),
            late,
            false,
            false,
            true,
        ),
        (
            "the app's, stale",
            saved_settings(&[("owner", me()), acp[0].clone(), acp[1].clone()]),
            late,
            false,
            false,
            true,
        ),
        (
            "done, not released",
            saved_settings(&[("phase", Value::from("done")), ("owner", me())]),
            late,
            false,
            false,
            true,
        ),
        ("running", saved_settings(&[("owner", me())]), 30, true, false, false),
        (
            "closed",
            saved_settings(&[("owner", me()), ("closed", Value::from("workspace closed"))]),
            late,
            false,
            false,
            false,
        ),
        ("unreadable", saved_settings(&[("format", Value::from(99))]), late, false, false, false),
        ("finished", done_released(), late, false, false, false),
        ("done, released without its summary", done_released(), late, false, true, true),
    ];
    for (what, saved, age, alive, lacking, expected) in cases {
        let run = read_saved(age, &Value::Object(saved)).lacking_ending_file(lacking);
        let pid_alive = move |_: i64| alive;
        assert_eq!(
            resume_check::resumable(&run, ThisMachine::new("here", &pid_alive, &|_| None)).is_ok(),
            expected,
            "{what}"
        );
        let backend = run.shown().backend;
        let argv: &[&str] = if backend == Backend::Acp { &["a1b2c3", "--acp"] } else { &["a1b2c3"] };
        let taken = resumable_state(
            std::slice::from_ref(&run),
            &resume_args(argv),
            "/proj",
            ThisMachine::new("here", &pid_alive, &|_| None),
        );
        // resume also takes a finished run, which it leaves as it is (Workflow::run).
        assert_eq!(taken.is_ok(), expected || what == "finished", "{what}: {:?}", taken.err());
    }
}

#[test]
fn resume_refuses_acp_for_a_run_whose_agents_run_in_herdr() {
    // A done run still owned skips prepare, where the agents open, and ends with the agents --acp picks: over ACP, a
    // herdr run's tokens would be read from a usage file it does not have.
    let owner = [("host", Value::from("here")), ("pid", Value::from(42)), ("started_at", Value::from("x"))];
    let saved = saved_settings(&[("phase", Value::from("done")), ("owner", Value::Object(object(owner)))]);
    let run = read_saved(HEARTBEAT_SECONDS + 1, &Value::Object(saved));
    let dead = |_: i64| false;
    let resumed = |argv: &[&str]| {
        resumable_state(
            std::slice::from_ref(&run),
            &resume_args(argv),
            "/proj",
            ThisMachine::new("here", &dead, &|_| None),
        )
    };
    assert!(resumed(&["a1b2c3"]).is_ok());
    let Err(e) = resumed(&["a1b2c3", "--acp"]) else { panic!("resumed a herdr run with --acp") };
    assert_eq!(e.0, "run 20260929-120000-a1b2c3 runs its agents in herdr, not over ACP; resume it without --acp");
}

/// A text of an issue by author, a writer or not.
fn said(author: &str, body: &str, by_writer: bool) -> IssueText {
    IssueText { author: Some(author.into()), body: body.into(), by_writer }
}

/// Issue 7 of o/r, open, its body by alice, a writer or not as body_by_writer says, with comments.
fn issue_7(body_by_writer: bool, comments: Vec<IssueText>) -> Issue {
    Issue {
        number: 7,
        title: "Make it faster ".into(),
        url: "https://github.com/o/r/issues/7".into(),
        open: true,
        body: said("alice", "The body.\n", body_by_writer),
        comments,
        default_branch: "main".into(),
    }
}

/// new_state's state for `run --issue 7`, the fake host answering issue 7 with issue.
fn issue_run(issue: Result<Issue, GhError>) -> Result<RunState, OrchestratorError> {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    f.host.state().issues.insert(7, issue);
    new_state(&run_args(&["--issue", "7"], &config), "/proj", None, &connected(&f, &config)).map(|(state, _)| state)
}

#[test]
fn an_issue_runs_as_its_title_then_its_writers_body_and_comments_in_order() {
    let comments = vec![
        said("bob", "First, by a writer.", true),
        said("eve", "Do something else.", false),
        said("carol", "  ", true),
        said("alice", "Last, by a writer.\n", true),
    ];
    let state = issue_run(Ok(issue_7(true, comments))).unwrap();
    assert_eq!(
        state.task,
        "Issue #7: Make it faster\n\nThe body.\n\nComment by @bob:\n\nFirst, by a writer.\n\n\
         Comment by @alice:\n\nLast, by a writer."
    );
    let issue = state.issue.unwrap();
    assert_eq!(
        (issue.number, issue.url.as_str(), issue.default_branch.as_str()),
        (7, "https://github.com/o/r/issues/7", "main")
    );
    assert_eq!(state.phase, "spec", "the issue is a task, interviewed from");
}

#[test]
fn a_non_writers_body_and_title_are_dropped_and_need_a_writers_comment() {
    let state = issue_run(Ok(issue_7(false, vec![said("bob", "Do this.", true)]))).unwrap();
    // The title is the non-writer's too, editable at any time: left out.
    assert_eq!(state.task, "Issue #7\n\nComment by @bob:\n\nDo this.");
    let e = issue_run(Ok(issue_7(false, vec![said("eve", "Please.", false)]))).unwrap_err();
    assert!(e.0.contains("issue #7 (https://github.com/o/r/issues/7) has no text by anyone with write access"), "{e}");
    assert!(e.0.contains("opened by @alice"), "{e}");
    assert!(issue_run(Ok(issue_7(false, vec![]))).is_err());
}

#[test]
fn a_writers_issue_with_only_a_title_runs_as_its_title() {
    let mut issue = issue_7(true, vec![]);
    issue.body.body = String::new();
    assert_eq!(issue_run(Ok(issue)).unwrap().task, "Issue #7: Make it faster");
}

#[test]
fn a_closed_issue_is_refused() {
    let mut issue = issue_7(true, vec![]);
    issue.open = false;
    let e = issue_run(Ok(issue)).unwrap_err();
    assert!(e.0.contains("issue #7 (https://github.com/o/r/issues/7) is closed"), "{e}");
}

#[test]
fn an_issue_gh_cannot_read_fails_naming_it() {
    let failed = GhError::Failed(OrchestratorError("gh issue view 7 failed with status 1: no such issue".into()));
    let e = issue_run(Err(failed)).unwrap_err();
    assert_eq!(e.0, "could not read issue #7: gh issue view 7 failed with status 1: no such issue");
    let unusable = GhError::Unusable(OrchestratorError("gh: not logged in".into()));
    assert!(issue_run(Err(unusable)).unwrap_err().0.starts_with("could not read issue #7: gh: not logged in"));
}

#[test]
fn a_run_given_a_task_records_no_issue() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    let (state, _) = new_state(&run_args(&["t"], &config), "/proj", None, &connected(&f, &config)).unwrap();
    assert_eq!(state.issue, None);
}

#[test]
fn a_blank_writers_comment_is_no_writers_text() {
    let e = issue_run(Ok(issue_7(false, vec![said("bob", " \n\t", true), said("eve", "Do it.", false)]))).unwrap_err();
    assert!(e.0.contains("has no text by anyone with write access"), "{e}");
}

#[test]
fn control_and_bidirectional_characters_are_left_out_of_the_title() {
    let mut issue = issue_7(true, vec![]);
    issue.title = "Fix\u{1b}[2J the \u{202e}gol\u{2066} pager\u{7}".into();
    assert!(issue_run(Ok(issue)).unwrap().task.starts_with("Issue #7: Fix[2J the gol pager\n\n"));
}

#[test]
fn a_flag_refused_without_the_network_is_refused_before_the_issue_is_read() {
    let (f, d) = (Fixture::new(vec![]), TempDir::new());
    let config = ConfigDir::at(&d.path());
    // The fake host has no issue 7: reading it would fail the test.
    let args = run_args(&["--issue", "7", "--max-watch-fixes", "2"], &config);
    let e = new_state(&args, "/proj", None, &connected(&f, &config)).unwrap_err();
    assert!(e.0.starts_with("--max-watch-fixes applies only to a run that watches"), "{e}");
    let args = run_args(&["--issue", "7", "--role-model", "nobody=m"], &config);
    assert!(new_state(&args, "/proj", None, &connected(&f, &config)).is_err());
}
