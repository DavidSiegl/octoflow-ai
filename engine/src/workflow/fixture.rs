//! What the Workflow tests run on, as Fixture::new, saved_run and Fixture::resume build it: a FakeHost, a FakeHerdr
//! playing the roles' scripts as the run's agents (FakeAgents), a FakeClock, the human as Told, and the turn helpers.

mod fake;

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;

use super::{Clocks, Collaborators, Human, RunSettings, Workflow};
pub(crate) use fake::FakeAgents;

use crate::agents::{Agents, LaunchedModel};
use crate::constants::DEFAULT_HARNESS;
use crate::herdr::fake::{FakeHerdr, Turn};
use crate::host::fake::{FakeClock, FakeHost, BASE_COMMIT};
use crate::host::{Exec, Host, ProcessHost};
use crate::http::Http;
use crate::interrupt::Interrupt;
use crate::json::object;
use crate::json::Object;
use crate::package_index::PackageIndexes;
use crate::pypi::fake::FakePyPI;
use crate::runs::{pid_alive, ThisMachine};
use crate::state::{AgentRecord, QualityGate, RunState, TurnRecord};
use serde_json::Value;

/// The id of the run every test starts unless it says otherwise.
pub(crate) const RUN_ID: &str = "20260929-120000-a1b2c3";
pub(crate) const TASK: &str = "add a rate limiter";

/// A FakeClock as a Workflow's time: its monotonic and wall clocks both read the fake's time.
impl Clocks for FakeClock {
    fn sleep(&self, seconds: f64) {
        FakeClock::sleep(self, seconds);
    }

    fn monotonic(&self) -> f64 {
        self.now()
    }

    fn wall(&self) -> f64 {
        self.now()
    }

    fn zone(&self) -> jiff::tz::TimeZone {
        FakeClock::zone(self)
    }
}

/// The human as the tests see them: every notification and log line, in order.
#[derive(Default)]
pub(crate) struct Told {
    /// (title, body) of each notification.
    pub notes: RefCell<Vec<(String, String)>>,
    pub log: RefCell<Vec<String>>,
}

impl Told {
    /// The notifications' titles, in the order they were sent.
    pub fn titles(&self) -> Vec<String> {
        self.notes.borrow().iter().map(|(title, _)| title.clone()).collect()
    }

    pub fn lines(&self) -> Vec<String> {
        self.log.borrow().clone()
    }
}

impl Human for Told {
    fn notify(&self, title: &str, body: &str) {
        self.notes.borrow_mut().push((title.to_string(), body.to_string()));
    }

    fn log(&self, line: &str) {
        self.log.borrow_mut().push(line.to_string());
    }
}

/// A Workflow's fakes, kept by the test while the Workflow borrows them, to script and read before, during and after
/// its run.
pub(crate) struct Fixture {
    pub host: Rc<FakeHost>,
    pub herdr: Rc<FakeHerdr>,
    /// The Workflow's agents: herdr's, but for the calls a test replaces.
    pub agents: FakeAgents,
    pub clock: Rc<FakeClock>,
    pub told: Told,
    pub interrupt: Interrupt,
    /// Whether a process of an id exists on the Workflow's machine: crate::runs::pid_alive unless a test sets its own
    /// before making the Workflow.
    pub pid_alive: Box<dyn Fn(i64) -> bool>,
    /// When the process of an id on the Workflow's machine started (ThisMachine::started): never told unless a test
    /// sets its own, so that the owner records the Workflow writes hold no start, as an older release's, and only
    /// their heartbeat tells them alive, whatever the test process's own pid does.
    pub pid_started: Box<dyn Fn(i64) -> Option<String>>,
    /// The name of the Workflow's machine (Collaborators::machine), which its owner record names: "here".
    pub machine_name: String,
    /// The state the Workflow starts from.
    pub state: RunState,
    /// The local gate gated plays on the host: what each of its runs does, and what it was asked.
    pub gate: Rc<RefCell<FakeGate>>,
    /// The PyPI behind the Workflow's indexes, with no project unless a test adds them.
    pub pypi: Arc<FakePyPI>,
    /// The indexes the Workflow is given: pypi, and a crates.io that knows no crate.
    indexes: PackageIndexes,
}

/// The default run's new state.
pub(crate) fn new_state() -> RunState {
    RunState::new(RUN_ID, TASK, "/proj")
}

/// A new run's state of pipeline, as main makes it for the workflow: in the workflow's first step.
pub(crate) fn new_run(pipeline: &crate::pipeline::Pipeline) -> RunState {
    let mut state = new_state();
    state.phase = pipeline.steps()[0].id.clone();
    state.workflow = pipeline.name().to_string();
    state
}

impl Fixture {
    /// A new run on a default FakeHost, the roles played by script.
    pub fn new(script: Vec<(&str, Vec<Turn>)>) -> Fixture {
        Fixture::on(Rc::new(FakeHost::default()), new_state(), script)
    }

    /// The run state describes on host, the roles played by script. The host's
    /// clock becomes the fixture's unless it has one.
    pub fn on(host: Rc<FakeHost>, state: RunState, script: Vec<(&str, Vec<Turn>)>) -> Fixture {
        let herdr = Rc::new(FakeHerdr::new(Rc::clone(&host), state.clone(), script));
        let interrupt = Interrupt::new();
        herdr.state().interrupt = Some(interrupt.clone());
        let clock = Rc::new(FakeClock::default());
        if host.state().clock.is_none() {
            host.state().clock = Some(Rc::clone(&clock));
        }
        let pypi = FakePyPI::from_json(Object::new());
        let indexes = PackageIndexes::with_pypi(Arc::clone(&pypi) as Arc<dyn Http>);
        Fixture {
            host,
            agents: FakeAgents::new(Rc::clone(&herdr)),
            herdr,
            clock,
            told: Told::default(),
            interrupt,
            pid_alive: Box::new(pid_alive),
            pid_started: Box::new(|_| None),
            machine_name: "here".to_string(),
            state,
            gate: Rc::default(),
            pypi,
            indexes,
        }
    }

    /// Have the host's commands but git run for real (FakeState::processes), stopped by the fixture's interrupt.
    pub fn run_processes(&self) {
        self.host.state().processes = Some(ProcessHost::local(&self.interrupt));
    }

    /// The fixture with its state's quality gate on: the local gate (crate::local_gate), its commands played by the
    /// host as gate says, ahead of any run_command the host had, which answers the rest.
    pub fn gated(mut self) -> Fixture {
        self.state.quality_gate = QualityGate::local();
        let earlier = self.host.state().run_command.take();
        self.host.state().run_command = Some(plays(Rc::clone(&self.gate), self.interrupt.clone(), earlier));
        self
    }

    /// Have the local gate's next runs judge as outcomes say, in order, and green ones after them.
    pub fn judging(&self, outcomes: Vec<Outcome>) {
        self.gate.borrow_mut().runs = outcomes.into_iter().map(GateRun::Judges).collect();
    }

    /// The fixture whose Workflow asks this PyPI instead.
    pub fn with_pypi(mut self, pypi: Arc<FakePyPI>) -> Fixture {
        self.indexes = PackageIndexes::with_pypi(Arc::clone(&pypi) as Arc<dyn Http>);
        self.pypi = pypi;
        self
    }

    /// resume: the saved run state describes, in workspace w1 whose panes its agents had, those of the roles alive
    /// still running, each of sessions' roles in its session, and each of files' paths written.
    pub fn resume(
        host: Rc<FakeHost>,
        mut state: RunState,
        script: Vec<(&str, Vec<Turn>)>,
        alive: &[&str],
        sessions: &[(&str, &str)],
    ) -> Fixture {
        for (role, session) in sessions {
            state.agents.get_mut(*role).expect("a saved agent").session = Some(session.to_string());
        }
        let f = Fixture::on(host, state, script);
        {
            let mut h = f.herdr.state();
            h.workspaces.insert("w1".to_string());
            let panes: Vec<String> = f.state.agents.values().map(|a| a.pane.clone()).collect();
            h.live_panes.extend(panes);
            h.live_panes.insert("w1:p1".to_string());
            h.panes = 3;
            for role in alive {
                h.statuses.insert(format!("{role}-a1b2c3"), "working".to_string());
                let pane = f.state.agents.get(*role).map(|a| a.pane.clone()).unwrap_or_default();
                h.agent_panes.insert(format!("{role}-a1b2c3"), pane);
            }
        }
        f
    }

    /// A Workflow of the fixture's state on its fakes. Panics on what Workflow::new refuses, which try_workflow gives.
    pub fn workflow(&self, settings: RunSettings) -> Workflow<'_> {
        self.try_workflow(settings).expect("Workflow::new takes the settings")
    }

    pub fn try_workflow(&self, settings: RunSettings) -> Result<Workflow<'_>, crate::error::OrchestratorError> {
        Workflow::new(self.collaborators(), self.state.clone(), settings)
    }

    /// The fixture's fakes as a Workflow is given them.
    pub fn collaborators(&self) -> Collaborators<'_> {
        Collaborators {
            host: &*self.host as &dyn Host,
            agents: &self.agents,
            clocks: &*self.clock,
            human: &self.told,
            interrupt: &self.interrupt,
            machine: ThisMachine::new(&self.machine_name, &*self.pid_alive, &*self.pid_started),
            indexes: &self.indexes,
        }
    }

    /// Have the role's harness session say of the model its agent is launched on what says gives for the launch's model
    /// (Started::model_said), in place of the herdr's Given; a launch naming no model stays Given, as every backend
    /// has it. It replaces the fixture's Agents::start (FakeAgents::replace_start), so a later call, for any role,
    /// supersedes it: every other role's session says Given again.
    pub fn model_said(&self, role: &'static str, says: impl Fn(&str) -> LaunchedModel + 'static) {
        let herdr = Rc::clone(&self.herdr);
        self.agents.replace_start(move |run, r, launch| {
            let mut started = herdr.start(run, r, launch)?;
            if let Some(model) = launch.model.filter(|m| r == role && !m.is_empty()) {
                started.model_said = says(model);
            }
            Ok(started)
        });
    }

    /// Add turns to those the role's agent plays, after the ones it has: for a turn that needs the fixture's own
    /// fakes, which the script is written before.
    pub fn play(&self, role: &str, turns: Vec<Turn>) {
        self.herdr.state().script.entry(role.to_string()).or_default().extend(turns);
    }

    /// The settings a resume of the fixture's state runs with: the defaults, the pull request and the turn timeout as
    /// the state saved them, as cli::run_workflow gives a resumed run the choices it was started with.
    pub fn as_saved(&self) -> RunSettings {
        let s = &self.state;
        RunSettings { pull_request: s.pull_request, turn_timeout: s.turn_timeout, ..RunSettings::default() }
    }

    /// Put text at path straight into FakeHost.files: no write is recorded, and the
    /// file has no mtime of its own, so mtime() gives the time it is asked.
    pub fn put(&self, path: &str, text: &str) {
        self.host.state().files.insert(path.to_string(), text.to_string());
    }

    /// The run's state.json as the host holds it now.
    pub fn saved(&self) -> Object {
        let text = self.host.state().files.get(&format!("{}/state.json", self.state.dir())).cloned();
        match serde_json::from_str::<Value>(&text.expect("the run has a state.json")) {
            Ok(serde_json::Value::Object(saved)) => saved,
            other => panic!("state.json is no object: {other:?}"),
        }
    }
}

// -- The turns the tests script ----------------------------------------------------------------------------------

/// A turn that writes text to the path path_of gives for the run's state, then shows status.
pub(crate) fn writes(path_of: impl Fn(&RunState) -> String + 'static, text: &str, status: &str) -> Turn {
    let (text, status) = (text.to_string(), status.to_string());
    Box::new(move |_, state, host| {
        host.write(&path_of(state), &text, false).expect("the fake host writes");
        status.clone()
    })
}

/// A turn that writes nothing and settles.
pub(crate) fn idle() -> Turn {
    Box::new(|_, _, _| "done".to_string())
}

/// A turn that shows status and writes nothing.
pub(crate) fn showing(status: &str) -> Turn {
    let status = status.to_string();
    Box::new(move |_, _, _| status.clone())
}

pub(crate) const SPEC: &str = "# Add a token-bucket rate limiter\n\n## Goal\nlimit requests";

/// The Spec Collector's turn: the spec, titled "Add a token-bucket rate limiter".
pub(crate) fn spec_turn() -> Turn {
    writes(|s| s.spec_path(), SPEC, "done")
}

/// The Builder's turn of round n: it changes /proj/limiter.py and reports.
pub(crate) fn build_turn(n: u32) -> Turn {
    Box::new(move |_, state, host| {
        host.write("/proj/limiter.py", &format!("version {n}"), false).expect("the fake host writes");
        host.write(&state.build_path(n), &format!("report {n}"), false).expect("the fake host writes");
        "done".to_string()
    })
}

/// The Reviewer's turn of round n, with verdict.
pub(crate) fn review_turn(n: u32, verdict: &str) -> Turn {
    writes(move |s| s.review_path(n), &format!("**VERDICT: {verdict}**\n1. finding"), "done")
}

/// The Builder's one turn of test_support's solo workflow: it changes /proj/limiter.py and reports.
pub(crate) fn solo_turn() -> Turn {
    Box::new(|_, state, host| {
        host.write("/proj/limiter.py", "version 1", false).expect("the fake host writes");
        host.write(&format!("{}/build.md", state.dir()), "solo report", false).expect("the fake host writes");
        "done".to_string()
    })
}

/// A review of round n that starts with no VERDICT line.
pub(crate) fn malformed_review(n: u32, text: &str) -> Turn {
    writes(move |s| s.review_path(n), text, "done")
}

/// turn, recording each prompt it is given in seen.
pub(crate) fn recording(mut turn: Turn, seen: &Rc<RefCell<Vec<String>>>) -> Turn {
    let seen = Rc::clone(seen);
    Box::new(move |prompt, state, host| {
        seen.borrow_mut().push(prompt.to_string());
        turn(prompt, state, host)
    })
}

/// A list the recording turns fill.
pub(crate) fn seen() -> Rc<RefCell<Vec<String>>> {
    Rc::new(RefCell::new(vec![]))
}

/// The retry prompt for the verdict file at path.
pub(crate) fn retry_prompt(path: &str) -> String {
    let rejected = format!("{}.rejected.md", path.strip_suffix(".md").unwrap_or(path));
    let value = |name: &str| match name {
        "path" => Some(path.to_string()),
        "rejected_path" => Some(rejected.clone()),
        "approve" => Some(crate::constants::APPROVE.to_string()),
        "changes" => Some(crate::constants::CHANGES_REQUESTED.to_string()),
        _ => None,
    };
    crate::prompts::template::fill(crate::prompts::RETRY_VERDICT_PROMPT, &value).expect("the built-in prompt fills in")
}

/// The prompt that tells a resumed agent to go on writing path.
pub(crate) fn continue_prompt(path: &str) -> String {
    let value = |name: &str| (name == "path").then(|| path.to_string());
    crate::prompts::template::fill(crate::prompts::CONTINUE_PROMPT, &value).expect("the built-in prompt fills in")
}

/// A Claude Code session log: for each (host clock reading, input, output) an answer of the model, written as
/// Claude Code writes it, one line per content block, each with the whole answer's usage.
pub(crate) fn claude_log(answers: &[(i64, i64, i64)]) -> String {
    let mut lines = vec![format!(
        r#"{{"type": "user", "timestamp": "{}", "message": {{"role": "user"}}}}"#,
        at(0).replace("+00:00", "Z")
    )];
    for (k, (seconds, tokens_in, tokens_out)) in answers.iter().enumerate() {
        let usage = format!(
            r#"{{"input_tokens": {tokens_in}, "output_tokens": {tokens_out}, "cache_read_input_tokens": 7, "cache_creation_input_tokens": 1}}"#
        );
        let time = at(*seconds).replace("+00:00", ".250Z");
        for _ in 0..2 {
            lines.push(format!(
                r#"{{"type": "assistant", "timestamp": "{time}", "message": {{"id": "msg_{k}", "usage": {usage}}}}}"#
            ));
        }
    }
    lines.join("\n") + "\n"
}

/// turn, its agent working for seconds of the host's time before it plays turn: the host's clock moves on without
/// the workflow sleeping. Panics on a host without a clock, which Fixture::on gives every host.
pub(crate) fn taking(seconds: u32, mut turn: Turn) -> Turn {
    Box::new(move |prompt, state, host| {
        let clock = host.state().clock.clone().expect("a host with a clock");
        clock.advance(f64::from(seconds));
        turn(prompt, state, host)
    })
}

/// turn, after which the human presses Ctrl-C, interrupting its prompt (FakeHerdrState::interrupt).
pub(crate) fn then_interrupted(interrupt: &Interrupt, mut turn: Turn) -> Turn {
    let interrupt = interrupt.clone();
    Box::new(move |prompt, state, host| {
        let status = turn(prompt, state, host);
        interrupt.raise();
        status
    })
}

/// A turn whose agent works on and writes nothing, until the test writes its file.
pub(crate) fn working() -> Turn {
    showing("working")
}

/// The time on a FakeHost whose clock reads seconds, as a turn record has it.
pub(crate) fn at(seconds: i64) -> String {
    crate::timestamp::iso_utc(crate::host::fake::HOST_EPOCH + seconds)
}

/// The turn record of a step that started and ended at these host clock readings (None: not known): equal to a record
/// that holds each of its fields, whatever session and tokens that has unless with gives them.
#[derive(Clone, Debug)]
pub(crate) struct Record(Object);

/// record of a turn of round 1 and quality round 0, by step's own role, in claude with no model, not human-paced.
pub(crate) fn record(step: &str, file: &str, start: Option<i64>, end: Option<i64>) -> Record {
    let time = |t: Option<i64>| t.map_or(Value::Null, |t| Value::from(at(t)));
    let seconds = match (start, end) {
        (Some(start), Some(end)) => Value::from(end - start),
        _ => Value::Null,
    };
    Record(object([
        ("step", Value::from(step)),
        ("role", Value::from(step)),
        ("round", Value::from(1)),
        ("quality_round", Value::from(0)),
        ("file", Value::from(file)),
        ("agent", Value::from("claude")),
        ("model", Value::Null),
        ("unoffered_model", Value::Null),
        ("human_paced", Value::Bool(false)),
        ("started_at", time(start)),
        ("ended_at", time(end)),
        ("seconds", seconds),
    ]))
}

impl Record {
    /// The record with field key holding value instead, or as well.
    pub fn with(mut self, key: &str, value: impl Into<Value>) -> Record {
        self.0.insert(key.to_string(), value.into());
        self
    }

    /// The record as a saved run holds it: its fields, and a null session and tokens unless with gave them.
    pub fn map(&self) -> TurnRecord {
        let mut fields = object([("session", Value::Null), ("tokens", Value::Null)]);
        fields.extend(self.0.clone());
        serde_json::from_value(Value::Object(fields)).expect("a record of every field a turn record has")
    }
}

impl PartialEq<Object> for Record {
    fn eq(&self, other: &Object) -> bool {
        self.0.iter().all(|(key, value)| other.get(key) == Some(value))
    }
}

impl PartialEq<TurnRecord> for Record {
    fn eq(&self, other: &TurnRecord) -> bool {
        let Ok(Value::Object(fields)) = serde_json::to_value(other) else { return false };
        *self == fields
    }
}

/// What every prompt of a step that can block ends with, for the turn whose handoff file is at path.
pub(crate) fn note(path: &str) -> String {
    let fill = |template, known: &dyn Fn(&str) -> Option<String>| {
        crate::prompts::template::fill(template, known).expect("the built-in note fills in")
    };
    let blocked = fill(crate::prompts::BLOCKED_NOTE, &|_| None);
    let waiting_path = super::turn::waiting_path(path);
    let waiting = fill(crate::prompts::WAITING_NOTE, &|name| (name == "waiting_path").then(|| waiting_path.clone()));
    format!("\n\n{blocked}\n\n{waiting}")
}

/// What every prompt of the quality-gated step ends with in a gated run at the default turn timeout, for the turn
/// whose handoff file is at path: QUALITY_FOLLOWS_NOTE, then note(path).
pub(crate) fn gated_note(path: &str) -> String {
    let timeout = crate::constants::DEFAULT_TURN_TIMEOUT.to_string();
    let follows = crate::prompts::template::fill(crate::prompts::QUALITY_FOLLOWS_NOTE, &|name| {
        (name == "timeout").then(|| timeout.clone())
    })
    .expect("the built-in note fills in");
    format!("\n\n{follows}{}", note(path))
}

/// A RunState saved by an earlier orchestrator in phase and round rnd, in workspace w1 whose root pane is w1:p1, with
/// agents for roles. Its base is BASE_COMMIT past the spec phase.
pub(crate) fn saved_run(phase: &str, rnd: u32, roles: &[&str]) -> RunState {
    let mut state = new_state();
    state.phase = phase.to_string();
    state.round = rnd;
    state.workspace_id = "w1".to_string();
    state.root_pane = "w1:p1".to_string();
    state.base = (phase != "spec").then(|| BASE_COMMIT.to_string());
    for role in roles {
        let pane = match *role {
            "spec" => "w1:p1",
            "build" => "w1:p2",
            _ => "w1:p3",
        };
        state.agents.insert(role.to_string(), AgentRecord::new(&format!("{role}-a1b2c3"), pane, DEFAULT_HARNESS));
    }
    state
}

// -- The quality gate's ------------------------------------------------------------------------------------------

/// What one judging run of the fake local gate leaves.
#[derive(Clone, Debug)]
pub(crate) struct Outcome {
    /// The quality.md it writes.
    pub quality: String,
    /// The quality.json it writes with quality.md.
    pub quality_json: String,
    /// The gate's exit status: 0 for a passing gate, 1 for a failing one.
    pub exit: i32,
    /// How many probes still see it running.
    pub polls: u32,
}

impl Outcome {
    /// A run whose quality.md says gate and the numbered findings, with a quality.json that says the same
    /// (report_json), exiting as the gate does for such a verdict.
    pub fn gate(gate: &str, findings: &[&str]) -> Outcome {
        let numbered: Vec<String> = findings.iter().enumerate().map(|(k, f)| format!("{}. {f}", k + 1)).collect();
        let numbered = if numbered.is_empty() { "None.".to_string() } else { numbered.join("\n") };
        let quality =
            format!("GATE: {gate}\n\n`gate` judged the working tree.\n\n## Issues on changed lines\n\n{numbered}\n");
        Outcome { quality_json: report_json(&quality), quality, exit: i32::from(gate != "OK"), polls: 2 }
    }
}

/// A quality.json that says what quality, a quality file, says as the engine reads it (parse_gate, gate_failures):
/// its gate, its failed conditions, and a finding that fails it per fingerprint, a failing test's too, with only the
/// fields the engine reads.
pub(crate) fn report_json(quality: &str) -> String {
    let failures = crate::quality::gate_failures(quality);
    let findings: Vec<Value> = failures
        .fingerprints
        .iter()
        .flat_map(|(check, found)| {
            found.iter().map(move |f| serde_json::json!({"check": check, "fails": true, "fingerprint": f}))
        })
        .collect();
    let report = serde_json::json!({
        "schema_version": 1, "gate": crate::quality::parse_gate(quality), "failed_conditions": failures.conditions,
        "findings": findings, "failing_tests": null,
    });
    report.to_string()
}

/// "octoflow-gate <version>", the release BUILT_IN_PIN names, as a quality file's header names the release that judged
/// a base without ci/gate.pin.
pub(crate) fn built_in_gate() -> String {
    let (version, _) = crate::local_gate::parse_pin(crate::local_gate::BUILT_IN_PIN).expect("BUILT_IN_PIN is a pin");
    format!("octoflow-gate {version}")
}

/// A build whose gate fails on an unused import.
pub(crate) fn red() -> Outcome {
    Outcome::gate("ERROR", &["`limiter.py:3` error ruff F401: `os` imported but unused"])
}

/// A build whose gate fails on something else than red's: outcome(**RED2).
pub(crate) fn red2() -> Outcome {
    Outcome::gate("ERROR", &["`limiter.py:9` error mypy arg-type: Argument 1 has incompatible type"])
}

/// A build whose gate passes: outcome().
pub(crate) fn green() -> Outcome {
    Outcome::gate("OK", &[])
}

/// The Builder's answer to quality-<n>-<q>.md: it changes /proj/limiter.py and reports.
pub(crate) fn fix_turn(n: u32, q: u32) -> Turn {
    Box::new(move |_, state, host| {
        host.write("/proj/limiter.py", &format!("version {n}.{q}"), false).expect("the fake host writes");
        host.write(&state.quality_build_path(n, q), &format!("report {n} q{q}"), false).expect("the fake host writes");
        "done".to_string()
    })
}

/// A run saved in quality round q of round 1 of the default workflow, with the local gate.
pub(crate) fn quality_state(q: u32) -> RunState {
    let mut state = saved_run("quality", 1, &["spec", "build"]);
    state.quality_gate = QualityGate::local();
    state.quality_round = q;
    state
}

/// Fixture::new with the quality gate, its runs judging as outcomes say, in order, and then green ones.
pub(crate) fn gated_building(script: Vec<(&str, Vec<Turn>)>, outcomes: Vec<Outcome>) -> Fixture {
    let f = Fixture::new(script).gated();
    f.judging(outcomes);
    f
}

/// What one run of the fake local gate does: judge, writing an Outcome's quality.md and quality.json and exiting
/// with its exit status, once as many probes as the Outcome's polls have seen it running; not judge,
/// exiting 2 at once with this on standard error; or run on until it is stopped.
pub(crate) enum GateRun {
    Judges(Outcome),
    CannotJudge(&'static str),
    Hangs,
}

/// The fake local gate: what its runs do, and what it was asked, in order.
#[derive(Default)]
pub(crate) struct FakeGate {
    /// What the next runs do, in order; a run started with none left judges green().
    pub runs: VecDeque<GateRun>,
    /// The arguments of each job started, after LAUNCH's own: the round's directory, version, sha256, URL and base.
    pub jobs: Vec<Vec<String>>,
    /// How many times a job was stopped.
    pub stops: usize,
    /// The run's state.json as saved when each job that judged or could not judge left its files, in order (None:
    /// none saved yet): what a resume finds after the engine was killed before it read them.
    pub saved_at_end: Vec<Option<String>>,
    /// The job running, if one is: its directory, what it does, and how many more probes see it running (None: all).
    running: Option<(String, GateRun, Option<u32>)>,
}

impl FakeGate {
    /// Start a job of the next run in directory job[0], job being its arguments after LAUNCH's own; a run that ends at
    /// once leaves its files on host now.
    fn start(&mut self, host: &FakeHost, job: &[&str]) {
        let out = job[0].to_string();
        self.jobs.push(job.iter().map(|a| a.to_string()).collect());
        let run = self.runs.pop_front().unwrap_or(GateRun::Judges(green()));
        let probes = match &run {
            GateRun::Judges(outcome) => Some(outcome.polls),
            GateRun::CannotJudge(_) => Some(0),
            GateRun::Hangs => None,
        };
        if probes == Some(0) {
            self.end(host, &out, run);
        } else {
            self.running = Some((out, run, probes));
        }
    }

    /// Whether a job is still running, as one probe sees it; the job that ends at this probe leaves its files on host.
    fn probe(&mut self, host: &FakeHost) -> bool {
        let running = match &mut self.running {
            None => false,
            Some((_, _, None)) => true,
            Some((_, _, Some(left))) => {
                *left -= 1;
                *left > 0
            }
        };
        if !running {
            if let Some((out, run, _)) = self.running.take() {
                self.end(host, &out, run);
            }
        }
        running
    }

    /// End the job of directory out as run says, noting the run's state.json as saved then.
    fn end(&mut self, host: &FakeHost, out: &str, run: GateRun) {
        let saved = host.state().files.iter().find(|(path, _)| path.ends_with("/state.json")).map(|(_, t)| t.clone());
        self.saved_at_end.push(saved);
        leave_files(host, out, run);
    }
}

/// Leave on host the files the job of directory out writes once run ends: the job's, so no write of the engine's.
fn leave_files(host: &FakeHost, out: &str, run: GateRun) {
    let write = |name: &str, text: &str| host.state().files.insert(format!("{out}/{name}"), text.to_string());
    match run {
        GateRun::Judges(outcome) => {
            write("quality.md", &outcome.quality);
            write("quality.json", &outcome.quality_json);
            write("exit", &format!("{}\n", outcome.exit));
        }
        GateRun::CannotJudge(said) => {
            write("gate.err", said);
            write("exit", "2\n");
        }
        GateRun::Hangs => unreachable!("a hanging job does not end"),
    }
}

/// Remove host's files at paths and under them, as `rm -rf -- paths` does.
fn remove_tree(host: &FakeHost, paths: &[&str]) {
    let mut state = host.state();
    let under = |file: &str| paths.iter().any(|p| file == *p || file.starts_with(&format!("{p}/")));
    let gone: Vec<String> = state.files.keys().filter(|file| under(file)).map(String::from).collect();
    for file in gone {
        state.files.shift_remove(&file);
    }
}

/// A run_command playing the local gate's commands as gate says: the preflight passes, and each job started plays
/// gate's next run. Commands that are not the gate's go to earlier, if given.
fn plays(
    gate: Rc<RefCell<FakeGate>>,
    interrupt: Interrupt,
    mut earlier: Option<crate::host::fake::RunCommand>,
) -> crate::host::fake::RunCommand {
    Box::new(move |host, argv| {
        let exits = |code: i32, stdout: &str| {
            let command = argv.join(" ");
            Some(Ok(Exec { command, status: code, stdout: stdout.as_bytes().to_vec(), stderr: Vec::new() }))
        };
        match argv {
            // The preflight, and the round's directory made.
            ["sh", "-c", script] if script.contains("mkdir -p") => exits(0, ""),
            // Each round's first start makes job-1.
            ["sh", "-c", script, "_", _out] if script.contains("job-$k") => exits(0, "1\n"),
            ["rm", "-rf", "--", paths @ ..] => {
                remove_tree(host, paths);
                exits(0, "")
            }
            ["sh", "-c", _, "_", _log, "sh", "-c", _, _name, job @ ..] => {
                gate.borrow_mut().start(host, job);
                exits(0, "4242\n")
            }
            ["sh", "-c", script, "_", "4242"] if script.starts_with("kill -0") => {
                let running = gate.borrow_mut().probe(host);
                exits(i32::from(!running), "")
            }
            ["sh", "-c", _, "_", "4242", _name, "tracked" | "left"] => {
                assert!(!interrupt.is_raised(), "a stop started with a Ctrl-C pending, which ProcessHost refuses");
                let mut gate = gate.borrow_mut();
                gate.stops += 1;
                gate.running = None;
                exits(0, "")
            }
            _ => earlier.as_mut().and_then(|earlier| earlier(host, argv)),
        }
    })
}

impl Fixture {
    /// A resume of state with the gate on, and round 1's build report written.
    pub fn resume_gated(
        host: Rc<FakeHost>,
        state: RunState,
        script: Vec<(&str, Vec<Turn>)>,
        alive: &[&str],
    ) -> Fixture {
        host.state().files.insert(state.build_path(1), "report 1".to_string());
        Fixture::resume(host, state, script, alive, &[]).gated()
    }

    /// The text of the run's quality-<n>-<q>.md. Panics when it is not written.
    pub fn quality_file(&self, n: u32, q: u32) -> String {
        let path = self.state.quality_path(n, q);
        self.host.state().files.get(&path).cloned().unwrap_or_else(|| panic!("no {path}"))
    }

    /// The settings a resume with the gate runs with: as_saved's, with the saved limit of quality rounds.
    pub fn as_saved_gated(&self) -> RunSettings {
        RunSettings { max_quality_rounds: self.state.max_quality_rounds, ..self.as_saved() }
    }
}

/// template, one of crate::prompts' prompts, filled in with values by name.
pub(crate) fn filled(template: &str, values: &[(&str, &str)]) -> String {
    let value = |name: &str| values.iter().find(|(n, _)| *n == name).map(|(_, v)| v.to_string());
    crate::prompts::template::fill(template, &value).expect("the prompt fills in")
}

/// The QUALITY_FIX_PROMPT the Builder of state's run hears for quality round q of round n.
pub(crate) fn quality_fix(state: &RunState, n: u32, q: u32) -> String {
    let (quality_path, report_path) = (state.quality_path(n, q), state.quality_build_path(n, q));
    filled(crate::prompts::QUALITY_FIX_PROMPT, &[("quality_path", &quality_path), ("report_path", &report_path)])
}

/// note, one of the quality notes the verdict step hears, of the quality file at quality_path.
pub(crate) fn quality_note(note: &str, quality_path: &str) -> String {
    filled(note, &[("quality_path", quality_path)])
}
