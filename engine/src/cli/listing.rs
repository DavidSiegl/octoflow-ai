//! What `list`, `list --json` and `show` print of a project's runs. Each shows a run as far as its state reads
//! (SavedRun::shown), so a state saved by an older version, or one whose workflow this orchestrator cannot load, still
//! lists.

use indexmap::IndexMap;

use super::resume_check::resumable;
use super::{resume_command, Connected};
use crate::acp::Asks;
use crate::constants::APPROVE;
use crate::error::OrchestratorError;
use crate::handoff::parse_verdict;
use crate::pipeline::{workflow_shape, Pipeline, Step, QUALITY};
use crate::runs::{Condition, Health, ThisMachine, STALE};
use crate::state::LOCAL_GATE;
use crate::state::{
    find_run, judged_by_several, run_dir, AgentRecord, Backend, PushOnly, QualityGate, RunState, SavedRun, StepVerdict,
    TurnRecord, Turns, WatchStage,
};
use crate::summary::turn_lines;
use serde::Serialize;
use serde_json::Value;

/// The version of the run records `list --json` prints, raised when a key is removed or changes its meaning; a key
/// may be added without it.
pub const RUN_RECORD_VERSION: i64 = 1;

/// A run's saved state as `list --json` prints it and serve gives it, and as the run list and `show` word it
/// (run_rows). Built by run_record. It serializes to an object with one key per field, in field order; None is null,
/// meaning the key does not apply to the run.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RunRecord {
    /// The run's id.
    pub id: String,
    /// The run's key, as resume takes it.
    pub key: String,
    /// The whole task.
    pub task: String,
    /// The workflow's name.
    pub workflow: String,
    /// The workflow's steps, in order; None when the workflow cannot be loaded.
    pub steps: Option<Vec<StepRef>>,
    /// Whether the run ends by publishing (RunState::pull_request), so has a publish stage: in a pull request, or
    /// resumed with --no-pr in its pushed branch. False for a run started with --no-pr.
    pub pull_request: bool,
    /// As saved.
    pub phase: String,
    /// As saved.
    pub round: u32,
    /// The quality round while the run is in the quality loop or its gated step, once it has one (never 0).
    pub quality_round: Option<u32>,
    /// The current step's role; None in quality, publish or done, or when the workflow cannot be loaded.
    pub role: Option<String>,
    /// role's pane; None where role is, and before the role's agent is started.
    pub pane: Option<String>,
    /// Each role's agent the run has started, in the order they were started; empty before the first.
    pub agents: Vec<AgentRef>,
    /// Where its agents run: an "acp" run's agents are read from their journals and answered through its socket
    /// (crate::acp), not through herdr.
    pub backend: Backend,
    /// RunState::health's, from the beat and the owner alone: a closed run's reads Running a moment after close's
    /// write, so whether something drives the run is driven_health's to say. Serialized as two keys, health
    /// (Health::name) and health_reason (Health::why).
    #[serde(flatten, serialize_with = "health_keys")]
    pub health: Option<Health>,
    /// Where the run stands: the name of its case (crate::runs::Condition::name), which the app groups and colours it
    /// by. Whether a running run waits on the human is waiting's and asks', not this.
    pub condition: &'static str,
    /// Whole seconds since state.json was written.
    pub heartbeat_age: u64,
    /// What the run waits on the human for, else None. run_record goes by state.json alone, so its Interview holds for
    /// as long as the human-paced turn is under way, the agent's work in it included. serve, which reads the journals
    /// (crate::serve's ProjectRuns), narrows that for an "acp" run: Interview only while asks hold an "interview"
    /// wait of the step's role, None while that agent works; coarse still while the role's journal cannot be told
    /// (missing, unreadable, of another version). A herdr run's, which has no journal, and `list --json`'s stay
    /// coarse.
    pub waiting: Option<Waiting>,
    /// What the agents of a running "acp" run ask of the human now, one entry per role whose journal says it asks
    /// something, in the order of agents; empty for every other run. None in what run_record builds, as reading
    /// journals is beyond it, and then not serialized at all: only serve sets it (crate::serve's ProjectRuns), so
    /// `list --json` prints no such key. A field of the record rather than a wrapper serve puts round it, so that
    /// comparing settled records (RunRecord::settled), which tells serve's event stream when to send a record again,
    /// tells a change of what is asked too.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asks: Option<Vec<RoleAsks>>,
    /// The run's, as saved.
    pub verdict: Option<String>,
    /// Each verdict a verdict step gave, as saved (RunState::verdicts); empty for a run saved before them.
    pub verdicts: Vec<StepVerdict>,
    /// verdict as `list` words it: a verdict other than APPROVE, of a run whose verdicts came from several verdict
    /// steps (judged_by_several), names the step that gave it last, as in "CHANGES_REQUESTED by accept"; else the
    /// verdict alone. None where verdict is, and for one saved as "".
    pub verdict_words: Option<String>,
    /// As saved; but for a state.json this engine does not read, why not (SavedRun::problem), which tells what to do
    /// with the run.
    pub error: Option<String>,
    /// As saved.
    pub closed: Option<String>,
    /// As saved.
    pub branch: Option<String>,
    /// As saved.
    pub worktree: Option<String>,
    /// The run's pull request; None without one.
    pub pr: Option<PrRecord>,
    /// Whether the run succeeded with nothing tracked changed since its base, and so opened no pull request
    /// (RunState::nothing_to_publish).
    pub nothing_to_publish: bool,
    /// How far a run is that ends with its branch pushed and no pull request, as saved (RunState::push_only); None for
    /// every other run. It stays Asked in a run that then found nothing to publish.
    pub push_only: Option<PushOnly>,
    /// Where the watch of a run watching its pull request last found it, as saved (RunState::watch); None outside it.
    pub watch: Option<WatchStage>,
    /// Where the watch of a running run is, as `show` prints it (RunState::watch_words), with a fix round's cause and
    /// number, for a list or a status line to print as it is; None where watch is, and for a run nothing drives now
    /// (Condition::running_why), as a failed, interrupted or closed watch keeps its last stage in watch.
    pub watch_words: Option<String>,
    /// The turn records as saved; empty for a run saved before them.
    pub turns: Turns,
    /// The command that resumes a stale run that is not closed; None otherwise, and for an "acp" run, which the app
    /// resumes and the CLI refuses.
    pub resume_command: Option<String>,
    /// Whether a resume would take the run up and have something left to do (crate::cli::resume_check::resumable): a
    /// stale run, one released as interrupted or with a failure, or a done one its orchestrator did not release or that
    /// lacks its summary or metrics; an "acp" run is resumed with serve's POST /resume.
    pub resumable: bool,
}

/// One step of a run record's workflow.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StepRef {
    /// The step's id, as the workflow names it and the run's phase does while it is at the step.
    pub id: String,
    /// The role that takes the step's turns.
    pub role: String,
    /// The workflow's label for the role.
    pub role_label: String,
    /// The step a CHANGES_REQUESTED sends the run back to; None for a step that gives no verdict.
    pub loop_to: Option<String>,
    /// Whether the quality loop follows, or followed, the step's turns in this run: the step is gated, and the run has
    /// the gate (from start or from resume) or has a quality turn saved, so false for a gate resume turned off before
    /// its first check.
    pub quality_gated: bool,
}

/// One agent a run has started.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AgentRef {
    /// The role the agent was started for.
    pub role: String,
    /// Its herdr name.
    pub name: String,
    /// Its harness.
    pub kind: String,
}

/// What one role's agent asks of the human now (RunRecord::asks), serialized as one object: role,
/// then Asks's keys (`message` and `message_cut` too: Asks::message says what they hold).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RoleAsks {
    /// The role whose agent asks.
    pub role: String,
    /// What it asks, never empty (Asks::is_empty).
    #[serde(flatten)]
    pub asks: Asks,
}

/// What a run waits on the human for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Waiting {
    /// Why it waits, serialized as WaitReason::name.
    pub reason: WaitReason,
    /// Blocked: the BLOCKED report's question. Interview: the role. Stale: the resume command, None for an "acp" run.
    pub detail: Option<String>,
}

/// Why a run waits on the human. When several hold, the first listed is the run's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitReason {
    /// A running run's turn waits on a BLOCKED report.
    Blocked,
    /// A running run's current step is human-paced and its last turn has not ended; for an "acp" run serve sends,
    /// narrower (RunRecord::waiting).
    Interview,
    /// A stale run that is not closed.
    Stale,
}

impl WaitReason {
    /// The reason's word, in the record's waiting.reason and in `list`'s outcome: "blocked", "interview", or STALE,
    /// the stale health's word.
    pub fn name(self) -> &'static str {
        match self {
            WaitReason::Blocked => "blocked",
            WaitReason::Interview => "interview",
            WaitReason::Stale => STALE,
        }
    }
}

impl Serialize for WaitReason {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(self.name())
    }
}

/// A run record's pull request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrRecord {
    /// The pull request's URL, as the run saved it; never empty.
    pub url: String,
    /// gh's OPEN, CLOSED or MERGED; None until fill_pr_states sets it or error.
    pub state: Option<String>,
    /// Why fill_pr_states could not look the state up; None otherwise.
    pub error: Option<String>,
}

impl RunRecord {
    /// The record as the object `list --json` prints and serve sends, its keys in field order.
    pub fn to_json(&self) -> Value {
        // Strings, numbers, booleans and records of them serialize without fail.
        serde_json::to_value(self).expect("a run record serializes")
    }

    /// The run's health while something may still drive it: health, but None for a closed run, whose beat close's
    /// write leaves fresh though nothing drives it (Condition's precedence). Running exactly where the run's
    /// Condition::running_why is Some.
    pub fn driven_health(&self) -> Option<&Health> {
        self.health.as_ref().filter(|_| self.closed.as_deref().is_none_or(str::is_empty))
    }

    /// The record as it is compared to tell whether the run changed: equal for two reads of a run that differ only
    /// in what grows on every read while nothing happens, heartbeat_age and the health's reason.
    pub fn settled(&self) -> Settled {
        let health = self.health.as_ref().map(|h| match h {
            Health::Running(_) => Health::Running(String::new()),
            Health::Stale(_) => Health::Stale(String::new()),
        });
        Settled(RunRecord { heartbeat_age: 0, health, ..self.clone() })
    }
}

/// A run record as RunRecord::settled gives it: only to compare, never shown, as its cleared fields would show a stale
/// run as freshly beating.
#[derive(Clone, Debug, PartialEq)]
pub struct Settled(RunRecord);

/// RunRecord::health as its two keys.
fn health_keys<S: serde::Serializer>(health: &Option<Health>, to: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct Keys<'h> {
        health: Option<&'static str>,
        health_reason: Option<&'h str>,
    }
    Keys { health: health.as_ref().map(Health::name), health_reason: health.as_ref().map(Health::why) }.serialize(to)
}

/// The record of run, as Host::run_states read it, shown as far as it reads (SavedRun::shown). machine is
/// RunState::health's, and target the --machine and --cwd flags resume_command repeats. Reads nothing beyond run.
pub fn run_record(run: &SavedRun, machine: ThisMachine, target: &[String]) -> RunRecord {
    let s = run.shown();
    let unreadable = run.problem();
    let pipeline = s.pipeline().ok();
    let step = pipeline.as_ref().and_then(|p| p.step(&s.phase));
    let role = step.map(|st| st.role.clone());
    let condition = run.condition(machine);
    // Not the health's: a run closed a moment ago beats fresh from close's write, but waits on nobody.
    let running = condition.running_why().is_some();
    // resume takes up only a readable, unclosed stale run, and the CLI no app-managed one (RunState::app_managed).
    let resumable_stale = matches!(condition, Condition::Stale { .. });
    let resume_command = (resumable_stale && !s.app_managed()).then(|| resume_command(&s.run_id, target));
    let last_turn = s.turns.iter().rev().find(|t| t.step == s.phase);
    let waiting = if let Some(blocked) = s.blocked.as_ref().filter(|_| running) {
        Some(Waiting { reason: WaitReason::Blocked, detail: Some(blocked.question.clone()) })
    } else if running && step.is_some_and(|st| st.human_paced) && last_turn.is_some_and(TurnRecord::under_way) {
        Some(Waiting { reason: WaitReason::Interview, detail: role.clone() })
    } else {
        resumable_stale.then(|| Waiting { reason: WaitReason::Stale, detail: resume_command.clone() })
    };
    // A workflow this orchestrator lacks has no gated step known, so only phase quality has a quality round then.
    let in_quality = pipeline.as_ref().map_or(s.phase == QUALITY, |p| s.in_quality(p));
    let pane = role.as_deref().and_then(|role| Some(s.agents.get(role)?.pane.clone()));
    let pr = s.pr_url.as_deref().filter(|url| !url.is_empty());
    RunRecord {
        id: s.run_id.clone(),
        key: s.key().to_string(),
        task: s.task.clone(),
        workflow: s.workflow.clone(),
        steps: pipeline.as_ref().map(|p| step_refs(p, s)),
        pull_request: s.pull_request,
        phase: s.phase.clone(),
        round: s.round,
        quality_round: (in_quality && s.quality_round != 0).then_some(s.quality_round),
        role,
        pane,
        agents: agent_refs(&s.agents),
        backend: s.backend,
        health: run.health(machine),
        condition: condition.name(),
        heartbeat_age: run.age(),
        waiting,
        asks: None,
        verdict: s.verdict.clone(),
        verdicts: s.verdicts.clone(),
        verdict_words: verdict_words(s.verdict.as_deref(), &s.verdicts),
        error: unreadable.map(String::from).or_else(|| s.error.clone()),
        closed: s.closed.clone(),
        branch: s.branch.clone(),
        worktree: s.worktree.clone(),
        pr: pr.map(|url| PrRecord { url: url.to_string(), state: None, error: None }),
        nothing_to_publish: s.nothing_to_publish,
        push_only: s.push_only,
        watch: s.watch,
        watch_words: s.watch_words().filter(|_| running),
        turns: s.turns.clone(),
        resume_command,
        resumable: resumable(run, machine).is_ok(),
    }
}

/// run_record's steps, of s's workflow p.
fn step_refs(p: &Pipeline, s: &RunState) -> Vec<StepRef> {
    // A workflow has one gated step at most (Pipeline::uniqueness_problem), so any quality turn checked that step.
    let gate_checks = s.quality_gate.is_on() || s.turns.iter().any(|t| t.step == QUALITY);
    let step = |st: &Step| StepRef {
        id: st.id.clone(),
        role: st.role.clone(),
        role_label: p.roles().get(&st.role).expect("Pipeline::new refuses a step whose role has no label").clone(),
        loop_to: st.loop_to.clone(),
        quality_gated: st.quality_gated && gate_checks,
    };
    p.steps().iter().map(step).collect()
}

/// run_record's agents, of a state's agents, by role.
fn agent_refs(agents: &IndexMap<String, AgentRecord>) -> Vec<AgentRef> {
    let started = agents.iter().filter(|(_, agent)| !agent.name.is_empty());
    started.map(|(role, a)| AgentRef { role: role.clone(), name: a.name.clone(), kind: a.harness.clone() }).collect()
}

/// Set pr.state of each run record with a pull request to gh's OPEN, CLOSED or MERGED, one gh pr view each, run in
/// the project directory cwd on world's host; a run whose lookup fails gets the failure's message in pr.error
/// instead. Errors: a lookup failed while world's interrupt is raised, which stops the listing.
pub fn fill_pr_states(world: &Connected, cwd: &str, records: &mut [RunRecord]) -> Result<(), OrchestratorError> {
    for pr in records.iter_mut().filter_map(|record| record.pr.as_mut()) {
        // GhError::Unusable too: each run says why its state is missing.
        match world.with.host.pull_request(cwd, &pr.url) {
            Ok(found) => pr.state = Some(found.state),
            Err(e) => {
                let e = OrchestratorError::from(e);
                if world.with.interrupt.is_raised() {
                    return Err(e);
                }
                pr.error = Some(e.0);
            }
        }
    }
    Ok(())
}

/// Each run as `list` shows it: its id, phase, round, outcome and the first 100 characters of its task put on one
/// line (one_line), from its record.
pub fn run_rows(runs: &[SavedRun], machine: ThisMachine, target: &[String]) -> Vec<[String; 5]> {
    runs.iter().map(|run| run_row(&run_record(run, machine, target))).collect()
}

/// record's row, as run_rows gives it.
fn run_row(record: &RunRecord) -> [String; 5] {
    let task: String = one_line(Some(&record.task)).unwrap_or_default().chars().take(100).collect();
    [record.id.clone(), record.phase.clone(), run_round(record), run_outcome(record), task]
}

/// A run record's outcome as `list` words it, on one line, also where a text it quotes has several: its error, verdict
/// (RunRecord::verdict_words) or, for a run something drives or drove, what driven_outcome says; then what it has
/// besides, its closing, pull request and a workflow other than the default.
pub fn run_outcome(record: &RunRecord) -> String {
    let closed = one_line(record.closed.as_deref());
    let mut outcome = if let Some(error) = one_line(record.error.as_deref()) {
        format!("error: {error}")
    } else if let Some(health) = &record.health {
        // Stale by its heartbeat, but resume refuses it, so neither its staleness nor the command is worth showing.
        if closed.is_some() {
            String::new()
        } else {
            driven_outcome(record, health)
        }
    } else {
        record.verdict_words.clone().unwrap_or_default()
    };
    if let Some(closed) = closed {
        let closed = format!("closed: {closed}");
        outcome = if outcome.is_empty() { closed } else { format!("{outcome}; {closed}") };
    }
    if let Some(pr) = &record.pr {
        outcome += &format!("  {}", pr.url);
    }
    if record.workflow != "default" {
        outcome += &format!("  [{} workflow]", record.workflow);
    }
    outcome
}

/// text as `list` quotes it, on one line: its lines trimmed and joined by a space, the blank ones dropped. None for
/// None and "": a field saved as "" reads as absent.
fn one_line(text: Option<&str>) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    let lines: Vec<&str> = text.split(['\n', '\r']).map(str::trim).filter(|line| !line.is_empty()).collect();
    Some(lines.join(" "))
}

/// The outcome of a record whose run has health, and is not closed: "blocked", with the question it is blocked on and
/// its pane when known; for one watching its pull request, "watching: " and where the watch is
/// (RunRecord::watch_words, set only for a running run); else its health and why, with the command that resumes it
/// when it has one. A running run whose turn waits on something outside the run (TurnRecord::waiting_on) says that
/// last.
fn driven_outcome(record: &RunRecord, health: &Health) -> String {
    let outcome = driven_words(record, health);
    let running = matches!(health, Health::Running(_));
    let turn = record.turns.iter().rev().find(|t| t.under_way()).filter(|_| running);
    match turn.and_then(|t| t.waiting_on.as_ref()).and_then(|wait| one_line(Some(&wait.on))) {
        Some(on) => format!("{outcome}; waiting on {on}"),
        None => outcome,
    }
}

/// driven_outcome, but for what the run's turn waits on outside the run.
fn driven_words(record: &RunRecord, health: &Health) -> String {
    if let Some(words) = &record.watch_words {
        return format!("watching: {words}");
    }
    if let Some(Waiting { reason: WaitReason::Blocked, detail }) = &record.waiting {
        let mut blocked = WaitReason::Blocked.name().to_string();
        if let Some(question) = one_line(detail.as_deref()) {
            blocked += &format!(": {question}");
        }
        if let Some(pane) = one_line(record.pane.as_deref()) {
            blocked += &format!(" (pane {pane})");
        }
        return blocked;
    }
    let mut line = format!("{}: {}", health.name(), health.why());
    if let Some(command) = &record.resume_command {
        line += &format!("; resume: {command}");
    }
    line
}

/// The verdict saved as verdict, of a run whose verdict steps gave verdicts, as RunRecord::verdict_words says.
fn verdict_words(verdict: Option<&str>, verdicts: &[StepVerdict]) -> Option<String> {
    let verdict = verdict.filter(|v| !v.is_empty())?;
    Some(match verdicts.last() {
        Some(judge) if verdict != APPROVE && judged_by_several(verdicts) => format!("{verdict} by {}", judge.step),
        _ => verdict.to_string(),
    })
}

/// A run record's round, and its quality round when it has one.
pub fn run_round(record: &RunRecord) -> String {
    let mut round = format!("round {}", record.round);
    if let Some(q) = record.quality_round {
        round += &format!(" q{q}");
    }
    round
}

/// A run's line as `list` and `show` print it.
fn run_line([run_id, phase, round, outcome, _]: &[String; 5]) -> String {
    format!("{run_id}  {phase:<7}  {round}  {outcome}")
}

/// Print each of runs, as Host::run_states gives them, on world's standard output: its line and its task under it,
/// or "No runs." without any. target is resume_command's.
pub fn print_runs(world: &Connected, runs: &[SavedRun], target: &[String]) {
    if runs.is_empty() {
        world.say("No runs.");
        return;
    }
    for row in run_rows(runs, world.with.machine, target) {
        world.say(&run_line(&row));
        world.say(&format!("    {}", row[4]));
    }
}

/// The quality gate of the run s, as show prints it: its gate, the local one its resume gives a run a release before
/// 0.72.0 started on a Jenkins job (cli::start::resumed_state), the Jenkins job a done one ran with, which keeps it, or
/// that resume turned it off; None for a run that never had one.
fn quality_gate_line(s: &RunState) -> Option<String> {
    match &s.quality_gate {
        QualityGate::Never => None,
        QualityGate::TurnedOff => Some("off (turned off by resume)".to_string()),
        QualityGate::On(job) if job == LOCAL_GATE => Some(job.clone()),
        QualityGate::On(job) if s.done() => Some(format!("Jenkins job {job} (removed in 0.72.0)")),
        QualityGate::On(job) => Some(format!("{LOCAL_GATE} once resumed (Jenkins job {job}, removed in 0.72.0)")),
    }
}

/// Print one run of the project at cwd on world's standard output, by its id or its key run_ref: its list line and
/// whole task, workflow, branch, error when it has several lines, agents, turns, verdicts, files and last review, as
/// far as its state reads (SavedRun::shown). target is resume_command's. Errors: no run or several match run_ref, and
/// what world's host gives reading the runs and the run's directory.
pub fn show_run(world: &Connected, cwd: &str, run_ref: &str, target: &[String]) -> Result<(), OrchestratorError> {
    let host = world.with.host;
    let runs = host.run_states(cwd)?;
    let run = find_run(&runs, run_ref, cwd)?;
    let record = run_record(run, world.with.machine, target);
    let s = run.shown();
    world.say(&run_line(&run_row(&record)));
    world.say(&format!("    {}", s.task));
    // The directory state.json was found in, which outlives a project moved since the run saved its cwd.
    let dir = run_dir(cwd, &record.id);
    let pipeline = s.pipeline().ok();
    world.say("");
    match &pipeline {
        Some(p) => world.say(&format!("workflow   {}: {}", s.workflow, workflow_shape(p))),
        None => world.say(&format!("workflow   {}: this orchestrator cannot load it", s.workflow)),
    }
    let fields = [
        ("worktree", s.worktree.clone()),
        ("branch", s.branch.clone()),
        ("base", s.base_branch.clone()),
        ("issue", s.issue.as_ref().map(|issue| format!("#{} {}", issue.number, issue.url))),
        ("pr", s.pull_request_words().map(String::from)),
        ("cleanup", s.branch_cleanup.clone()),
        ("quality", quality_gate_line(s)),
        ("conflicts", Some(s.conflicts.join(", "))),
        ("watch", record.watch_words.clone()),
        ("workspace", Some(s.workspace_id.clone())),
        ("closed", s.closed.clone()),
    ];
    for (label, value) in fields {
        if let Some(value) = value.filter(|v| !v.is_empty()) {
            world.say(&format!("{label:<9}  {value}"));
        }
    }
    // The first line folds an error of several lines, which may be a list, such as git status's of uncommitted files.
    let error_lines: Vec<String> = record.error.iter().flat_map(|e| e.trim().lines()).map(String::from).collect();
    if error_lines.len() > 1 {
        print_section(world, "error", error_lines);
    }
    let width = s.agents.keys().map(|role| role.chars().count()).max().unwrap_or(0);
    let agent_lines = s.agents.iter().map(|(role, a)| format!("{role:<width$}  {:<8}  {}", a.harness, a.pane));
    print_section(world, "agents", agent_lines.collect());
    let turns = &s.turns;
    let zone = world.with.clocks.zone();
    print_section(world, &format!("turns, started in {}", zone_name(&zone, turns)), turn_lines(turns, &zone));
    print_section(world, "verdicts", verdict_lines(&s.verdicts));
    print_section(world, "files", host.run_files(&dir)?.into_iter().map(|f| f.path).collect());
    let review = match &pipeline {
        Some(p) => last_review(world, &dir, p, s.round)?,
        None => None,
    };
    if let Some((path, text)) = review {
        world.say(&format!("\nlast review: {path}"));
        world.print(&text);
        if !text.ends_with('\n') {
            world.print("\n");
        }
    }
    Ok(())
}

/// Print a heading and its lines, indented, on world's standard output; nothing when there are no lines.
fn print_section(world: &Connected, title: &str, lines: Vec<String>) {
    if lines.is_empty() {
        return;
    }
    world.say(&format!("\n{title}"));
    for line in lines {
        world.say(&format!("    {line}"));
    }
}

/// zone as show's turns heading names it: its IANA name, such as Europe/Vienna; for a zone without one (a POSIX TZ
/// string, a copied /etc/localtime), the offsets from UTC it had at the starts of turns, each once in their order,
/// such as UTC+02:00 and UTC+01:00, since the offset may change between turns; "local time" when no start is known.
fn zone_name(zone: &jiff::tz::TimeZone, turns: &[TurnRecord]) -> String {
    if let Some(name) = zone.iana_name() {
        return name.to_string();
    }
    let mut offsets: Vec<String> = Vec::new();
    let starts = turns.iter().filter_map(|t| t.started_at.as_deref()?.parse::<jiff::Timestamp>().ok());
    for at in starts {
        let offset = format!("UTC{}", at.to_zoned(zone.clone()).strftime("%:z"));
        if !offsets.contains(&offset) {
            offsets.push(offset);
        }
    }
    if offsets.is_empty() {
        "local time".into()
    } else {
        offsets.join(" and ")
    }
}

/// show's line per verdict a verdict step gave, of a state's verdicts, such as "round 1  review  CHANGES_REQUESTED";
/// none for a run saved before them.
fn verdict_lines(verdicts: &[StepVerdict]) -> Vec<String> {
    let width = verdicts.iter().map(|v| v.step.chars().count()).max().unwrap_or(0);
    verdicts.iter().map(|v| format!("round {}  {:<width$}  {}", v.round, v.step, v.verdict)).collect()
}

/// The path of the last verdict file written in run_dir on world's host, up to round: of the latest round that has
/// one, the file of its last verdict step that has one; and its text without the VERDICT line. None without one, or
/// for a workflow without a verdict step. Errors: a file cannot be read.
fn last_review(
    world: &Connected,
    run_dir: &str,
    pipeline: &Pipeline,
    round: u32,
) -> Result<Option<(String, String)>, OrchestratorError> {
    let newest_first = |n| pipeline.verdict_files(run_dir, n).into_iter().rev().map(|(_, path)| path);
    for path in (1..=round).rev().flat_map(newest_first) {
        let Some(text) = world.with.host.read(&path)? else { continue };
        if parse_verdict(&text).is_none() {
            return Ok(Some((path, text)));
        }
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let first = lines.iter().position(|line| !line.trim().is_empty());
        let without: String = lines.iter().enumerate().filter(|(i, _)| Some(*i) != first).map(|(_, l)| *l).collect();
        return Ok(Some((path, without)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
