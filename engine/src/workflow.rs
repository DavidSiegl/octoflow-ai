//! The phase machine: [`Workflow`] drives one run through the steps of its workflow, its role agents run by an agent
//! backend (crate::agents), and is the same code for a new run and a resumed one.
//!
//! How it is given what it talks to (decided by design-it-twice): borrowed [`Collaborators`], the
//! real ones from the CLI and the fakes from the tests, which keep the fakes and read them afterwards; the state it
//! owns, read back through [`Workflow::state`]. An environment trait the Workflow is generic over, and a sans-IO
//! machine a driver feeds, were weighed and not taken: the first needs a type per variant of a fake and forwards
//! everything, the second fits none of the tests, which script fakes rather than feed a machine events.

use std::collections::{BTreeSet, HashSet};
use std::fmt;
use std::rc::Rc;

use crate::agents::{AgentError, Agents};
use crate::constants::{
    largest, APPROVE, CHANGES_REQUESTED, DEFAULT_HARNESS, DEFAULT_MAX_QUALITY_ROUNDS, DEFAULT_MAX_ROUNDS,
    DEFAULT_TURN_TIMEOUT, FINISHED, GITLEAKS_TIMEOUT, HEARTBEAT_SECONDS, METRICS_FILE, NETWORK_TIMEOUT, PROJECT_DIR,
    QUALITY_GATE_FAILED, REMOTE, STALE_SECONDS, SUMMARY_FILE,
};
use crate::error::OrchestratorError;
use crate::git_names::is_branch_name;
use crate::handoff::parse_verdict;
use crate::harness::{AgentSettings, Usage};
use crate::host::{
    git_status, holds_nothing, shlex_quote, tracking_ref, Host, LeaksFound, Published, PushError, PushTo, Scanned,
    GATE_SCANS, PUSH_SCANS,
};
use crate::host_job::{self, StartError};
use crate::human::Human;
use crate::interrupt::Interrupt;
use crate::json::ValueExt;
use crate::local_gate;
use crate::origin_urls::url_shown;
use crate::package_index::PackageIndexes;
use crate::paths::file_name;
use crate::pipeline::{past_the_steps, Pipeline, Step, DONE, PUBLISH, QUALITY, WATCH};
use crate::project_dir::{checkout_runs, CheckoutRun};
use crate::prompts::Prompts;
use crate::proofs::PROOF_TIMEOUT;
use crate::pull_request::{
    branch_name, commit_note, commit_title, is_branch_of, pr_body, provenance, spec_title, uncut_pr_body, GateEvidence,
    QualityFile,
};
use crate::quality::parse_gate;
use crate::run_branch::{branch_fate, BranchFate};
use crate::run_commands::RunCommands;
use crate::run_worktree::{refused_worktree, run_worktree, RunWorktree, Work};
use crate::runs::ThisMachine;
use crate::spec_file::SpecFile;
use crate::state::{AgentStart, PushOnly, RunState, WatchFix};
use crate::summary::{run_metrics, run_summary, turn_tokens};
use crate::workflow_file::{run_pipeline, workflow_definition};
use step_prompt::RunView;

mod gate_switch;
mod locks;
mod off_branch;
mod origin;
mod owner;
mod proof_runs;
mod quality_rounds;
mod round_refs;
mod step_prompt;
mod system;
mod tree_setup;
mod turn;
mod watch;

pub use gate_switch::{check_gate_mid_run, turn_quality_gate_off, turn_quality_gate_on};
pub(crate) use origin::reaching_origin;
pub use system::{machine_zone, DesktopNotify, LocalHuman, NotifyCommand, SystemClocks};

#[cfg(test)]
pub(crate) mod fixture;
#[cfg(test)]
mod tests;

/// The longest one blocking call the orchestrator makes between two heartbeats may take, in seconds: a command that
/// reaches the network, a secret scan, any other command Host runs, a herdr command (an agent's start or wait among
/// them), a proof with the grace its host gives it, and a slow step of the orchestrator's checks. What a job on the
/// host may take (crate::host_job) is not among them, as QUALITY_TIMEOUT for the local gate's and SETUP_TIMEOUT for
/// each job of a worktree's setup: a job is polled with the heartbeat kept (Workflow::await_job). A new limit on a call
/// made between beats belongs here. It lives here, with the heartbeat, rather than in crate::constants beside
/// STALE_SECONDS, because it reads the limits of host, herdr, proofs and checks, which import crate::constants.
const LONGEST_UNBEATEN_CALL: u64 = largest(&[
    NETWORK_TIMEOUT,
    GITLEAKS_TIMEOUT,
    crate::host::DEFAULT_TIMEOUT,
    crate::herdr::LONGEST_CALL_SECONDS,
    crate::proofs::PROOF_TIMEOUT + crate::proofs::PROOF_GRACE,
    crate::checks::SLOW_STEP_MARGIN,
]);
const _: () = assert!(
    STALE_SECONDS > HEARTBEAT_SECONDS + LONGEST_UNBEATEN_CALL,
    "STALE_SECONDS must exceed HEARTBEAT_SECONDS plus the longest call made between two beats"
);

/// The time a Workflow keeps: given to it, so that the tests run one on a clock that sleeps at once.
pub trait Clocks {
    /// Wait that many seconds. A fake's time passes only here.
    fn sleep(&self, seconds: f64);
    /// Seconds on a clock that only goes forward, for deadlines and stalls.
    fn monotonic(&self) -> f64;
    /// Seconds since the epoch, for the times state.json records.
    fn wall(&self) -> f64;
    /// The zone this machine shows its local times in, such as show's turn starts.
    fn zone(&self) -> jiff::tz::TimeZone;
}

/// What a Workflow talks to, each borrowed for as long as it runs.
#[derive(Clone, Copy)]
pub struct Collaborators<'a> {
    /// The machine the agents run on: the project's files and git, gh and gitleaks.
    pub host: &'a dyn Host,
    /// Where the role agents run, and how the run reaches them.
    pub agents: &'a dyn Agents,
    /// The time the run keeps: its deadlines, pauses and the times state.json records.
    pub clocks: &'a dyn Clocks,
    /// Who is told what needs them, and everything the run does.
    pub human: &'a dyn Human,
    /// The Ctrl-C: once raised, the run stops at its next pause, or at the failure of what was running when it was
    /// raised, as interrupted.
    pub interrupt: &'a Interrupt,
    /// The machine the run is driven from, which its owner record names, and from which the checkout's other runs
    /// are judged (RunState::health).
    pub machine: ThisMachine<'a>,
    /// The indexes the quality rounds' new-dependencies check asks about each package the change adds
    /// (crate::checks); a run without the quality gate never asks them.
    pub indexes: &'a PackageIndexes,
}

/// How a run is to go: each setting but spec and commands saved in the state, so that a resume starts from them.
#[derive(Clone, Debug, PartialEq)]
pub struct RunSettings {
    /// How many rounds the verdict steps' loops take at most, together: a verdict other than APPROVE in a round
    /// before round max_rounds sends the run back to its step's loop target in the next round. From round max_rounds
    /// on, a verdict step that is not human-paced sends the run on to the next human-paced verdict step, or past the
    /// last verdict step when there is none, whatever the verdict; a human-paced one's request for changes raises
    /// max_rounds by one, as saved, and sends the run back as in an earlier round (Workflow::after_rejection).
    pub max_rounds: u32,
    /// Seconds a turn of a step that is not human-paced may take; 0 for no limit.
    pub turn_timeout: u64,
    pub agents: AgentSettings,
    /// Whether the run ends in a pull request: the editing steps work on a branch of their own, which is committed,
    /// pushed and opened as a pull request against the branch the run started on, checked out again afterwards.
    pub pull_request: bool,
    /// Analyses per round, with the quality gate.
    pub max_quality_rounds: u32,
    /// The run's workflow; None for the one the state names.
    pub pipeline: Option<Pipeline>,
    /// The spec given with run --spec, for a new run whose state starts at the step after the contract step
    /// (Pipeline::seeded_start): written as the contract step's file before the run's first state.json, where a
    /// resume, which is given none, finds it. None for every other run.
    pub spec: Option<SpecFile>,
    /// How the run's hints word a command for the human to type about a run of its project; not saved, since a
    /// resume may be typed with other flags than the run's start.
    pub commands: RunCommands,
}

impl Default for RunSettings {
    fn default() -> RunSettings {
        RunSettings {
            max_rounds: DEFAULT_MAX_ROUNDS,
            turn_timeout: DEFAULT_TURN_TIMEOUT,
            agents: AgentSettings::default(),
            pull_request: true,
            max_quality_rounds: DEFAULT_MAX_QUALITY_ROUNDS,
            pipeline: None,
            spec: None,
            commands: RunCommands::default(),
        }
    }
}

/// Why a run stopped before it was done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// It failed; state.json records why, and that no orchestrator drives it now.
    Failed(OrchestratorError),
    /// Another orchestrator took the run over, so this one stopped without saving anything more.
    TakenOver(OrchestratorError),
    /// The human's Ctrl-C (Interrupt); state.json records "interrupted".
    Interrupted,
}

impl fmt::Display for Stopped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Stopped::Failed(e) | Stopped::TakenOver(e) => write!(f, "{e}"),
            Stopped::Interrupted => f.write_str("interrupted"),
        }
    }
}

impl From<OrchestratorError> for Stopped {
    fn from(e: OrchestratorError) -> Stopped {
        Stopped::Failed(e)
    }
}

impl From<AgentError> for Stopped {
    fn from(e: AgentError) -> Stopped {
        Stopped::Failed(e.into())
    }
}

/// What the Workflow's steps return: their result, or why the run stops.
type Outcome<T> = Result<T, Stopped>;

/// How a role's agent came to be ready for a turn, which decides what it is prompted with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// Still running from before, and prompted by the run since it started.
    Alive,
    /// Started as the AgentStart says and not yet prompted: by this orchestrator, or by one that stopped before the
    /// agent took its first prompt.
    Started(AgentStart),
}

/// Drives one run through the steps of its workflow, its role agents run by Collaborators::agents.
///
/// A role's turn ends when it writes its handoff file, not when its backend reports it settled: an agent can end a turn
/// while a background task it started is still running and resume when the task completes, as Claude Code does, so
/// idle or done can come mid-work.
///
/// The same code starts a new run and resumes an interrupted one. A new run is a resume from the first step with no
/// workspace; every step first looks for what an earlier orchestrator, or a role working while none was watching,
/// already did.
///
/// With pull_request, the editing steps work on a new branch, and the finished change is committed, pushed and
/// opened as a pull request against the branch the run started on, which is checked out again afterwards. The
/// workspace is then closed. A run that fails keeps its workspace and branch, to see what happened, but for a
/// workspace no agent was launched in, which it closes (close_unused_place).
///
/// With the quality gate (RunState::quality_gate), each turn of the quality-gated step is followed by a quality
/// round (phase quality) that has the gate judge a snapshot of the change; a gate that does not pass goes back to that step,
/// up to max_quality_rounds analyses per round, before the next step.
pub struct Workflow<'a> {
    host: &'a dyn Host,
    agents: &'a dyn Agents,
    clocks: &'a dyn Clocks,
    human: &'a dyn Human,
    interrupt: &'a Interrupt,
    /// Collaborators::machine.
    machine: ThisMachine<'a>,
    /// Collaborators::indexes.
    indexes: &'a PackageIndexes,
    state: RunState,
    /// The run's workflow, shared so that a step borrowed from it outlives no borrow of the Workflow.
    pipeline: Rc<Pipeline>,
    /// Every prompt the workflow sends that its definition does not word: the follow-ups and notes.
    prompts: Prompts,
    /// RunSettings::spec.
    spec: Option<SpecFile>,
    /// RunSettings::commands.
    commands: RunCommands,
    /// This orchestrator as the run's owner, through which every write of state.json goes.
    owner: owner::RunOwner<'a>,
    /// When state.json was last written by claim or save, or a failed heartbeat last tried to, on the monotonic
    /// clock; 0 before.
    last_write: f64,
    /// What a role's agent started without (Started::unpassed), as (role, sentence), that the log has said once.
    told_unpassed: HashSet<(String, String)>,
    /// Seconds one proof may run before GNU timeout stops it (Workflow::run_proof): PROOF_TIMEOUT.
    proof_timeout: u64,
}

impl<'a> Workflow<'a> {
    /// A Workflow for the run state describes, with settings saved into it; settings.pipeline, else the workflow the
    /// state names (and its saved definition), is the run's.
    ///
    /// Errors: the state's prompt overrides or saved workflow cannot be read, the run has the quality gate
    /// (RunState::quality_gate) and its workflow no quality-gated step, or the run is to end in a pull request and its
    /// workflow has no editing step.
    pub fn new(
        with: Collaborators<'a>,
        mut state: RunState,
        settings: RunSettings,
    ) -> Result<Workflow<'a>, OrchestratorError> {
        let prompts = state.prompts()?;
        let pipeline = match settings.pipeline {
            Some(p) => p,
            None => run_pipeline(&state.workflow, state.workflow_definition.as_ref(), &prompts)?,
        };
        if state.quality_gate.is_on() && pipeline.gated().is_none() {
            return Err(OrchestratorError(format!(
                "workflow {} has no quality-gated step, so the quality gate does not apply",
                pipeline.name()
            )));
        }
        // Publishing commits on the run's branch, which only the first editing step creates.
        if settings.pull_request && pipeline.first_edit().is_none() {
            return Err(OrchestratorError(format!(
                "workflow {} has no editing step, so it cannot end in a pull request; pass --no-pr",
                pipeline.name()
            )));
        }
        state.workflow = pipeline.name().to_string();
        // A done run's record keeps what it ran with (cli::start's resumable_state), which a resuming engine's
        // built-in need not be.
        if state.phase != DONE {
            state.workflow_definition = Some(workflow_definition(&pipeline));
        }
        state.max_rounds = settings.max_rounds;
        state.turn_timeout = settings.turn_timeout;
        let agents = settings.agents;
        state.permission_mode = agents.permission_mode;
        state.models = agents.models;
        state.next_harnesses = pipeline
            .roles()
            .keys()
            .map(|role| {
                (role.clone(), agents.harnesses.get(role).cloned().unwrap_or_else(|| DEFAULT_HARNESS.to_string()))
            })
            .collect();
        state.pull_request = settings.pull_request;
        state.max_quality_rounds = settings.max_quality_rounds;
        let owner = owner::RunOwner::new(with.host, with.clocks, with.machine);
        Ok(Workflow {
            host: with.host,
            agents: with.agents,
            clocks: with.clocks,
            human: with.human,
            interrupt: with.interrupt,
            machine: with.machine,
            indexes: with.indexes,
            state,
            pipeline: Rc::new(pipeline),
            prompts,
            spec: settings.spec,
            commands: settings.commands,
            owner,
            last_write: 0.0,
            told_unpassed: HashSet::new(),
            proof_timeout: PROOF_TIMEOUT,
        })
    }

    /// The run's state as it stands.
    pub fn state(&self) -> &RunState {
        &self.state
    }

    /// The run as it stands, to read prompts and records from.
    fn view(&self) -> RunView<'_> {
        RunView { state: &self.state, pipeline: &self.pipeline, prompts: &self.prompts, host: self.host }
    }

    /// Run every phase not yet done and return the final verdict: the run's (RunState::verdict), for a workflow
    /// without a verdict step FINISHED, or QUALITY_GATE_FAILED when its quality gate still failed. A run already done
    /// returns its saved verdict, after finishing what of its ending an orchestrator that stopped there left undone
    /// (ending_left): one it had not released yet is taken over (claim) and ended again up to and with the release,
    /// the notice and the closing; one whose ending is whole is left as it is, not even saved.
    ///
    /// Errors: why the run stopped (Stopped); for a failure or an interrupt before the run was done, after recording
    /// it in state.json and writing summary.md, as far as saving still works. An interrupt once the run is done stops
    /// what is left of its ending, and the run stays done.
    pub fn run(&mut self) -> Result<Option<String>, Stopped> {
        if self.state.phase == DONE {
            let finished = match self.ending_left() {
                Ok(None) => Ok(()),
                Ok(Some(left)) if left.release => self.claim().and_then(|()| self.end_done_run(left)),
                Ok(Some(left)) => self.end_done_run(left),
                Err(e) => Err(e.into()),
            };
            return self.ended(finished);
        }
        self.check_phase()?;
        match self.walk_to_the_end() {
            Ok(()) => {}
            // Its agents are not cancelled: the run is another orchestrator's now, and so are the files their answers
            // would be recorded in (todo 117). They are left for the run's end to kill.
            Err(Stopped::TakenOver(e)) => return Err(Stopped::TakenOver(e)),
            Err(stop) => {
                // A failure that met the Ctrl-C is the command the interrupt stopped.
                let failed = match stop {
                    Stopped::Failed(e) if !self.interrupt.is_raised() => Some(e),
                    _ => None,
                };
                // Cancelled before the release, so that the run reads as released only once its agents' answers are
                // recorded.
                self.agents.cancel(&self.state);
                let Some(e) = failed else {
                    // Caught, so that the commands that record the stop run.
                    self.interrupt.catch();
                    self.release("interrupted");
                    return Err(Stopped::Interrupted);
                };
                self.close_unused_place();
                self.release(&e.0);
                return Err(Stopped::Failed(e));
            }
        }
        self.state.phase = DONE.to_string();
        // Saved first: the run is done whatever its ending meets.
        let finished = self.save().and_then(|()| self.end_done_run(Ending::WHOLE));
        self.ended(finished)
    }

    /// run's result for a run whose ending stopped as finished says: its verdict, or why the ending stopped, a failure
    /// that met the Ctrl-C counting as the Ctrl-C.
    fn ended(&self, finished: Outcome<()>) -> Result<Option<String>, Stopped> {
        match finished {
            Err(Stopped::Failed(_)) if self.interrupt.is_raised() => Err(Stopped::Interrupted),
            ended => ended.map(|()| self.state.verdict.clone()),
        }
    }

    /// What of the ending (end_done_run) of this run, saved as done, an orchestrator that stopped after saving it so
    /// left undone; None when nothing is.
    ///
    /// A run still owned was stopped before its release: all of the ending is taken again, but for tokens already
    /// counted, whose session logs may be gone since. A released run lacks at most a file whose write failed and was
    /// only logged, or one an older engine, which released the run before writing the files, had not written yet:
    /// that file is written, and the human is not told again. Errors: a file's presence cannot be read.
    fn ending_left(&self) -> Result<Option<Ending>, OrchestratorError> {
        let s = &self.state;
        if s.owner.is_some() {
            let count_tokens = s.turns.iter().any(|t| t.harness.is_some() && !t.tokens.is_set());
            return Ok(Some(Ending { count_tokens, ..Ending::WHOLE }));
        }
        let missing = |name: &str| self.host.exists(&format!("{}/{name}", s.dir())).map(|there| !there);
        let (write_summary, write_metrics) = (missing(SUMMARY_FILE)?, missing(METRICS_FILE)?);
        Ok((write_summary || write_metrics).then_some(Ending {
            count_tokens: false,
            write_summary,
            write_metrics,
            release: false,
        }))
    }

    /// What follows the last phase, for a run saved as done, as far as left says: its tokens counted once its agents
    /// settle (Agents::settle), its summary and metrics written, and then, for a run this orchestrator owns, the run
    /// released, the human told, and the workspace of a published run closed; for a run no process owns, state.json
    /// saved again, as no release follows to have serve list the files written (save_after_files), even past the
    /// Ctrl-C. What only costs a file or a notice is logged when it fails, but nothing else goes on past the Ctrl-C.
    ///
    /// The files are written before the release, so that a run released is one whose files were written: a resume
    /// (ending_left) tells an ending cut short by the owner alone. The notice and the closing
    /// leave no trace, so they come once, after the release: an orchestrator that stopped between the release and
    /// the notice costs the human the notice, and leaves a published run's workspace open until `octoflow close`
    /// closes it, which is accepted over telling them twice of every run ended whole.
    fn end_done_run(&mut self, left: Ending) -> Outcome<()> {
        if left.count_tokens {
            self.agents.settle(&self.state);
            self.count_tokens();
            self.check_interrupt()?;
        }
        let written = (|| {
            if left.write_summary {
                self.write_summary();
                self.check_interrupt()?;
            }
            if left.write_metrics {
                self.write_metrics();
                self.check_interrupt()?;
            }
            Ok(())
        })();
        if !left.release {
            // Saved even past the Ctrl-C: a file written and not saved after would never be listed, as the next
            // resume finds nothing left (ending_left) and so saves nothing.
            self.interrupt.finally(|| self.save_after_files());
            return written;
        }
        written?;
        self.owner.release(&mut self.state)?;
        let s = &self.state;
        if let (Some(worktree), false) = (&s.worktree, s.pull_request) {
            self.human.log(&format!("the change is in worktree {worktree}"));
        }
        let title =
            s.verdict.as_ref().map_or("Run finished without a verdict".to_string(), |v| format!("Run finished: {v}"));
        let body = s.pr_url.as_deref().filter(|url| !url.is_empty()).unwrap_or(&s.task);
        self.human.notify(&title, body);
        self.check_interrupt()?;
        if self.state.pull_request {
            self.agents.close(&self.state, self.human);
        }
        self.check_interrupt()
    }

    /// Everything of run between checking the phase and the end: what a failure in it releases the run for.
    fn walk_to_the_end(&mut self) -> Outcome<()> {
        self.claim()?;
        self.check_start()?;
        // Publishing and watching need no agent, so a resume there opens no workspace only to close it.
        if !past_the_steps(&self.state.phase) {
            self.prepare()?;
        }
        self.walk()?;
        if self.pipeline.verdict_steps().next().is_none() {
            let passed = self.gate_passed(self.state.round)?;
            self.state.verdict = Some(if passed { FINISHED } else { QUALITY_GATE_FAILED }.to_string());
        }
        // Not again once watching: publish would switch the project's checkout back to the base branch, which the
        // human may have moved on from since.
        if self.state.pull_request && self.state.phase != WATCH {
            self.publish()?;
        }
        if self.state.watch_pr && self.state.pr_url.as_deref().is_some_and(|url| !url.is_empty()) {
            self.watch()?;
        }
        self.clean_up_locks();
        self.check_interrupt()
    }

    fn check_phase(&self) -> Result<(), OrchestratorError> {
        let (s, p) = (&self.state, &self.pipeline);
        let known = p.steps().iter().any(|st| st.id == s.phase)
            || past_the_steps(&s.phase)
            || (s.phase == QUALITY && p.gated().is_some());
        if known {
            return Ok(());
        }
        Err(OrchestratorError(format!(
            "run {} is in phase {}, which workflow {} has no step for",
            s.run_id,
            s.phase,
            p.name()
        )))
    }

    /// Fail before the next turn if the run could not finish.
    fn check_start(&mut self) -> Outcome<()> {
        // A watch reads the pull request alone: it needs neither the working tree nor the tools the steps did.
        if self.state.phase == WATCH {
            return self.hold_origin();
        }
        self.check_alone()?;
        self.hold_origin()?;
        if self.state.worktree.is_some() && !self.done_with_worktree() {
            self.state.worktree = Some(self.own_worktree_for(Work::Steps)?);
        }
        // Round 0: the run has not reached its first editing step, so it has no base or branch yet.
        if self.state.round == 0 {
            return self.check_before_interview();
        }
        if self.state.worktree.is_some() {
            self.check_worktree()?;
        }
        self.check_branch()?;
        self.take_owed_base()?;
        // gitleaks and the gate's tools may have gone since the run last started.
        self.check_gitleaks()?;
        if self.gate_ahead() {
            local_gate::preflight(self.host)?;
        }
        // Last, since it may take minutes. A run past its steps starts no role in this worktree.
        if self.state.worktree.is_some() && !past_the_steps(&self.state.phase) {
            self.set_up_tree()?;
        }
        Ok(())
    }

    /// Hold a run that is still to reach origin to origin's URLs (RunState::origin_urls): take the ones of now for the
    /// run's while no agent was launched that could have changed them, so that a start refused for origin's URL can be
    /// made again with another, or when the run has none saved; else check that they are still the run's. Whatever
    /// reaches origin later checks them again (reaching_origin, Host::push_branch). A project without a commit or an
    /// origin is left to the checks that refuse it. Errors: they are others (OriginUrls::changed_to); git's; saving
    /// fails.
    fn hold_origin(&mut self) -> Outcome<()> {
        let s = &self.state;
        let makes_worktree = s.worktree.is_some() && s.round == 0;
        let reaches_origin = self.will_push() || s.watch_pr || makes_worktree;
        if !reaches_origin || self.host.git_head(&s.cwd)?.is_none() {
            return Ok(());
        }
        let launched = !s.agents.is_empty() || !s.turns.is_empty();
        if launched && s.origin_urls.is_some() {
            return Ok(self.require_origin()?);
        }
        self.state.origin_urls = self.host.origin_urls(&s.cwd)?;
        // Before the first agent, the run is saved again in any case.
        if launched {
            self.save()?;
        }
        Ok(())
    }

    /// The error that origin's URLs in the project's checkout are no longer the run's (OriginUrls::changed_to); None
    /// while they are, and for a run that has none saved. Errors: git's.
    fn origin_change(&self) -> Result<Option<OrchestratorError>, OrchestratorError> {
        let cwd = &self.state.cwd;
        let Some(saved) = &self.state.origin_urls else { return Ok(None) };
        Ok(saved.changed_to(self.host.origin_urls(cwd)?.as_ref(), cwd))
    }

    /// Fail if origin's URLs are no longer the run's, as origin_change says. Errors: git's too.
    fn require_origin(&self) -> Result<(), OrchestratorError> {
        self.origin_change()?.map_or(Ok(()), Err)
    }

    /// Open the run's worktree, if it has one, and fail if the run could not push what it makes, run its quality
    /// gate or open its pull request, before the Spec Collector's first turn; then set the worktree up, last, since
    /// that alone may take minutes.
    fn check_before_interview(&mut self) -> Outcome<()> {
        if self.state.worktree.is_some() {
            self.open_worktree()?;
        }
        self.check_gitleaks()?;
        if self.state.quality_gate.is_on() {
            self.check_gate()?;
        }
        if self.state.pull_request && self.state.worktree.is_none() {
            self.check_repo()?;
        }
        self.note_head_before_turns()?;
        self.set_up_tree()
    }

    /// Take where HEAD is as RunState::head_before_turns, unless the run has had a turn or has it already. Not saved
    /// here: the run is saved again before it starts any agent, or as it fails. Errors: git's.
    fn note_head_before_turns(&mut self) -> Result<(), OrchestratorError> {
        if self.state.head_before_turns.is_none() && self.state.turns.is_empty() {
            self.state.head_before_turns = self.host.git_head(self.state.work_dir())?;
        }
        Ok(())
    }

    /// Fail before the interview if the quality gate could not judge the run's change: cwd has no commit, a run in it
    /// has changes the snapshots would take, or the host fails local_gate::preflight. gitleaks, which scans every
    /// snapshot first, is checked by check_before_interview.
    fn check_gate(&self) -> Result<(), OrchestratorError> {
        let cwd = &self.state.cwd;
        if self.host.git_head(cwd)?.is_none() {
            return Err(OrchestratorError(format!(
                "the quality gate needs a git repository, and {cwd} is not one with a commit"
            )));
        }
        // check_repo checks both for a pull-request run, and a worktree run's worktree starts out clean.
        if !self.state.pull_request {
            // A snapshot takes every change in the tree, so the tree must start with none.
            self.require_clean()?;
        }
        local_gate::preflight(self.host)
    }

    /// Before the interview, check out origin's base branch, detached, in the run's worktree, which is then owed the
    /// setup that base asks for (owe_setup).
    ///
    /// The base branch is the one checked out in the project. The checkout itself is left as it is, so it need not be
    /// clean or up to date, and the human can go on working in it.
    fn open_worktree(&mut self) -> Outcome<()> {
        let (cwd, worktree) = (self.state.cwd.clone(), self.state.worktree.clone().unwrap_or_default());
        if self.host.git_head(&cwd)?.is_none() {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "{cwd} is not a git repository with a commit, which --worktree needs"
            ))));
        }
        let Some(branch) = self.host.checked_out_branch(&cwd)? else {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "{cwd} is on a detached HEAD; --worktree bases the run on the checked-out branch, so check one out"
            ))));
        };
        if !self.host.has_origin(&cwd)? {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "--worktree starts the run from {REMOTE}'s branch, and {cwd} has no {REMOTE}"
            ))));
        }
        self.check_origin_on_github()?;
        if let Some(base) = self.base_to_take(&branch)? {
            // The worktree is made from origin's base, so the base can be recorded before it.
            self.state.base_branch = Some(base);
        }
        let run_id = self.state.run_id.clone();
        // A resume before the first editing step: the run's worktree holds nothing it needs to keep.
        if self.host.is_worktree(&cwd, &worktree)? {
            self.human.log(&format!("run {run_id} resumes in worktree {worktree}"));
            return Ok(());
        }
        let base_branch = self.base_branch()?;
        let base = self.fetch(&base_branch)?;
        self.owe_setup(&base, vec![])?;
        let added = self.host.add_worktree(&cwd, &worktree, &base);
        // Also for a tree made anew by a resume, which has none of what the run's turns did in the one that is gone.
        // git may fail with the tree made, as by its post-checkout hook or a Ctrl-C while that runs, and a resume then
        // goes on in that tree. After a try that made none, the tree that was away may be back, with the commit
        // recorded for it.
        let interrupt = self.interrupt;
        interrupt.finally(|| {
            if added.is_ok() || self.host.is_worktree(&cwd, &worktree)? {
                self.state.head_before_turns = Some(base);
                self.save()?;
            }
            Outcome::Ok(())
        })?;
        added?;
        self.human.log(&format!("run {run_id} in worktree {worktree}, at {REMOTE}/{base_branch}"));
        Ok(())
    }

    /// The path of the run's own worktree (RunState::own_worktree), whether or not it is made yet, for the run to do
    /// work there, and in no other. Errors: the run is refused another one, which stays untouched (refused_worktree);
    /// its agents are then closed, as one that was started there would go on there after a resume, or where this
    /// orchestrator runs in their place, the error has the human close it; and where the human is to make the run's own,
    /// that is noted for the resume (RunState::tree_by_hand), saved as the run fails. git's or a fetch's.
    fn own_worktree_for(&mut self, work: Work) -> Outcome<String> {
        let s = &self.state;
        if let Some(refusal) = refused_worktree(self.host, &s.cwd, s, work, |branch| self.fetch(branch))? {
            let left_open = self.agents.close_unless_inside(s, self.human);
            self.state.tree_by_hand |= refusal.tree_by_hand;
            let Some(place) = left_open else { return Err(refusal.error.into()) };
            return Err(Stopped::Failed(OrchestratorError(format!(
                "{refusal}, from outside {place}: close that first, as the run's agents in it may still work in the \
                 other worktree"
            ))));
        }
        Ok(s.own_worktree(&s.cwd))
    }

    /// Whether the run has no work left in the worktree its steps used: they are over, and origin has the change
    /// (RunState::published) or the run has none (RunState::nothing_to_publish).
    fn done_with_worktree(&self) -> bool {
        past_the_steps(&self.state.phase) && (self.state.published() || self.state.nothing_to_publish)
    }

    /// Fail if the run's worktree, which holds its change, is gone, unless the run is done with it.
    fn check_worktree(&self) -> Result<(), OrchestratorError> {
        let s = &self.state;
        let worktree = s.worktree.as_deref().unwrap_or_default();
        if self.done_with_worktree() || self.host.is_worktree(&s.cwd, worktree)? {
            return Ok(());
        }
        Err(OrchestratorError(format!(
            "the worktree of run {}, {worktree}, is gone or no longer a git worktree, and with it the run's change; \
             the run cannot go on",
            s.run_id
        )))
    }

    /// The runs in this run's checkout other than this one, those of a directory kept apart included, as
    /// checkout_runs gives them. Errors: as checkout_runs'.
    fn other_runs(&self) -> Result<Vec<CheckoutRun>, OrchestratorError> {
        let mut runs = checkout_runs(self.host, &self.state.cwd)?;
        runs.retain(|run| run.saved.shown().run_id != self.state.run_id);
        Ok(runs)
    }

    /// Fail if another run in this checkout is live: the two would share one working tree.
    ///
    /// A worktree run shares no working tree, neither with another worktree run nor with the run in the checkout, and a
    /// run in phase watch holds none.
    /// After claim, so of two runs that start together each sees the other's state.json and both stop, rather than
    /// both going on.
    fn check_alone(&self) -> Result<(), OrchestratorError> {
        let s = &self.state;
        if s.worktree.is_some() {
            return Ok(());
        }
        for run in self.other_runs()? {
            // As far as it reads: a run another release drives shares the checkout too.
            let other = run.saved.shown();
            if other.worktree.is_some() || other.phase == WATCH {
                continue;
            }
            if let Some(why) = run.saved.condition(self.machine).running_why() {
                return Err(OrchestratorError(format!(
                    "run {} is running in {} ({why}); one run at a time per checkout: wait for it, stop it, or \
                     use another clone",
                    other.run_id, other.cwd
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn claim(&mut self) -> Outcome<()> {
        let cwd = self.state.cwd.clone();
        self.ignore_project_dir(&cwd)?;
        if let Some(spec) = &self.spec {
            self.seed_spec(spec)?;
        }
        self.state.error = None;
        self.owner.claim(&mut self.state)?;
        self.last_write = self.clocks.monotonic();
        Ok(())
    }

    /// Make git ignore everything under the PROJECT_DIR of the working tree at tree, by a .gitignore of
    /// `*` there, unless it has a .gitignore already. Keeps run files out of `git status`, so the Reviewer sees only
    /// the Builder's changes and the commit holds nothing else.
    fn ignore_project_dir(&self, tree: &str) -> Result<(), OrchestratorError> {
        let ignore = format!("{tree}/{PROJECT_DIR}/.gitignore");
        if self.host.read(&ignore)?.is_none() {
            self.host.write(&ignore, "*\n", false)?;
        }
        Ok(())
    }

    /// Write spec, given with run --spec (RunSettings::spec), as the contract step's file.
    ///
    /// After .gitignore, which keeps it out of the clean-tree check, and before the first state.json, which starts
    /// the run after the contract step: a resume of that run must find the file. Errors: the workflow has no contract
    /// step, which Pipeline::seeded_start refuses first; the write fails.
    fn seed_spec(&self, spec: &SpecFile) -> Result<(), OrchestratorError> {
        let Some(contract) = self.pipeline.contract() else {
            return Err(OrchestratorError(format!(
                "workflow {} has no contract step to write the --spec file as",
                self.pipeline.name()
            )));
        };
        let path = contract.path(&self.state.dir(), 0, 0);
        self.host.write(&path, &spec.text, false)?;
        let skipped = if contract.human_paced { "interview" } else { "turn" };
        self.human.log(&format!(
            "[{}] {} is a copy of {}; skipping the {}'s {skipped}",
            contract.role,
            file_name(&path),
            spec.path,
            self.label(&contract.role)
        ));
        Ok(())
    }

    /// Close the place of a run that just failed, if it launched no agent: it shows nothing of what happened, and a
    /// resume opens another. Not one this orchestrator runs in (Agents::close_unless_inside). Before the release,
    /// once a save has shown the run to be this orchestrator's still: another that resumes it keeps its place, and may
    /// have agents there. A save that fails leaves the place for `close`, and the release after it logs why.
    fn close_unused_place(&mut self) {
        if self.state.agents.is_empty() && self.save().is_ok() {
            self.agents.close_unless_inside(&self.state, self.human);
        }
    }

    /// Record why the run stopped, and that no process drives it now, as far as saving still works.
    fn release(&mut self, error: &str) {
        self.state.error = Some(error.to_string());
        let saved = self.owner.release(&mut self.state);
        if let Err(e) = &saved {
            self.human.log(&format!("could not record the failure in state.json: {e}"));
            if let Stopped::TakenOver(_) = e {
                // The run is another orchestrator's now, and so is its summary.
                return;
            }
        }
        self.write_summary();
        // Only after a save that worked: state.json holds an older text otherwise.
        if saved.is_ok() {
            self.save_after_files();
        }
    }

    /// Save state.json again after writing files of a run no process owns, so that serve lists them
    /// (RunOwner::save_released): it stops listing a finished or failed run's files once they settle.
    ///
    /// It is state.json's text that is saved again, not self.state: a done run's record keeps what it ran with, which
    /// Workflow::new's settings need not match, and what a close changed since is kept. A failure, a run taken up again
    /// by another orchestrator's resume included, costs only the listing, and is logged.
    fn save_after_files(&self) {
        if let Err(e) = self.owner.save_released(&self.state) {
            self.human.log(&format!("could not save state.json after writing the run's files: {e}"));
        }
    }

    /// Write summary.md for a run that just ended; a failure costs only the summary, so it is only logged.
    fn write_summary(&self) {
        let written = self.round_results().and_then(|rounds| {
            let s = &self.state;
            let summary = run_summary(s, &self.pipeline, &rounds, self.host.now()?);
            self.host.write(&format!("{}/{SUMMARY_FILE}", s.dir()), &summary, false)
        });
        if let Err(e) = written {
            self.human.log(&format!("could not write {SUMMARY_FILE}: {e}"));
        }
    }

    /// Write metrics.json for a run that is done; as for the summary, a failure is only logged.
    fn write_metrics(&self) {
        let s = &self.state;
        let written = self.host.now().and_then(|now| {
            // One line: `metrics` of a release before crate::state::STATE_FORMAT_SINCE reads the project's metrics.json
            // files joined, a line at a time, so a file over several lines breaks it for every run in the project.
            self.host.write(&format!("{}/{METRICS_FILE}", s.dir()), &(run_metrics(s, now).to_string() + "\n"), false)
        });
        if let Err(e) = written {
            self.human.log(&format!("could not write {METRICS_FILE}: {e}"));
        }
    }

    /// Give each agent turn the tokens its harness recorded for it (turn_tokens), "unknown" where it recorded none
    /// the orchestrator can read (session_usage). A record that cannot be read costs only its turns' counts.
    fn count_tokens(&mut self) {
        let mut usage = std::collections::HashMap::new();
        let mut tokens = vec![];
        for t in self.state.turns.iter() {
            let Some(kind) = t.harness.clone() else {
                tokens.push(t.tokens.clone());
                continue;
            };
            let key = (kind, t.session.clone().unwrap_or_default());
            if !usage.contains_key(&key) {
                let counted = self.session_usage(&key.0, &key.1).unwrap_or_else(|e| {
                    self.human.log(&format!("could not read the token usage of {} session {}: {e}", key.0, key.1));
                    None
                });
                usage.insert(key.clone(), counted);
            }
            tokens.push(turn_tokens(t, usage[&key].as_deref()));
        }
        self.state.turns.set_tokens(tokens);
    }

    /// The token usage recorded for session, of harness kind, oldest first, as Agents::session_usage reads it; None
    /// also for an empty session. Errors: Agents::session_usage's.
    fn session_usage(&self, kind: &str, session: &str) -> Result<Option<Vec<Usage>>, OrchestratorError> {
        if session.is_empty() {
            return Ok(None);
        }
        self.agents.session_usage(&self.state, self.host, kind, session)
    }

    /// Per round, its quality gates and the verdict of each verdict step that judged it, as its handoff files say.
    fn round_results(&self) -> Result<Vec<String>, OrchestratorError> {
        let s = &self.state;
        let mut lines = vec![];
        for n in 1..=s.round {
            let mut parts = vec![];
            let gates = self.round_gates(n)?;
            if !gates.is_empty() {
                parts.push(format!("quality gate {}", gates.join(", ")));
            }
            for (step, text) in self.round_reviews(n)? {
                parts.push(format!("{} {}", step.id, parse_verdict(&text).unwrap_or("?")));
            }
            let parts = if parts.is_empty() { "no verdict".to_string() } else { parts.join("; ") };
            lines.push(format!("Round {n}: {parts}"));
        }
        Ok(lines)
    }

    /// The gate of each of round n's quality rounds, in order, as their quality files say: "?" for a file that names
    /// none, and none from the first quality round that has no file on. Empty for a run that never had the quality
    /// gate. Errors when a quality file cannot be read.
    fn round_gates(&self, n: u32) -> Result<Vec<&'static str>, OrchestratorError> {
        let s = &self.state;
        let mut gates = vec![];
        while s.quality_gate.ever_on() {
            let Some(text) = self.host.read(&s.quality_path(n, gates.len() as u32 + 1))? else { break };
            gates.push(parse_gate(&text).unwrap_or("?"));
        }
        Ok(gates)
    }

    /// Fail before the interview if the change could not become a pull request.
    fn check_repo(&mut self) -> Result<(), OrchestratorError> {
        let cwd = self.state.cwd.clone();
        if self.host.git_head(&cwd)?.is_none() {
            return Err(OrchestratorError(format!("{cwd} is not a git repository with a commit; pass --no-pr")));
        }
        let Some(branch) = self.host.checked_out_branch(&cwd)? else {
            return Err(OrchestratorError(format!(
                "{cwd} is on a detached HEAD; check out the branch the pull request targets"
            )));
        };
        self.check_origin_on_github()?;
        let taken = self.base_to_take(&branch)?;
        self.require_clean()?;
        let fell_back = taken.as_ref().is_some_and(|base| *base != branch);
        if let Some(base) = taken.as_deref().filter(|_| fell_back) {
            self.check_out_in_place_of(base, &branch)?;
        }
        if let Some(base) = taken {
            self.state.base_branch = Some(base);
        }
        // So the Spec Collector reads current code. A resume already on the run's own branch leaves it to
        // switch_to_branch.
        let base_branch = self.base_branch()?;
        if branch == base_branch || fell_back {
            self.reaching_origin(|| self.host.fast_forward(&cwd, &base_branch))?;
        }
        Ok(())
    }

    /// Bring base_branch, which the project's checkout is on, up to origin's, and return the commit HEAD is then at,
    /// which holds the one fetched: the commit the run's own work starts from. Errors: as Host::fast_forward's, after
    /// the retries; the branch was moved meanwhile to a commit that does not hold the one fetched, which names both;
    /// git's.
    fn updated_base(&self, base_branch: &str) -> Result<String, OrchestratorError> {
        let cwd = &self.state.cwd;
        let fetched = self.reaching_origin(|| self.host.fast_forward(cwd, base_branch))?;
        let start = self.head_commit(cwd)?;
        if !self.host.is_ancestor(cwd, &fetched, &start)? {
            return Err(OrchestratorError(format!(
                "{cwd} is at {start}, which does not hold {fetched}, the commit of {REMOTE}/{base_branch} that \
                 {base_branch} was just brought up to: something else moved it meanwhile. See that nothing else works \
                 in that checkout, and resume the run, which brings {base_branch} up to {REMOTE}'s again"
            )));
        }
        Ok(start)
    }

    /// Fail before the interview if gh finds no GitHub repository at origin, as it is to open the run's pull request
    /// there (Host::github_repository); a run that opens none is not checked. Errors also when the project has no
    /// origin, and when gh cannot tell, which a short outage of GitHub is waited out for first. The refusal
    /// shows origin's URL by url_shown, since the run saves its error.
    fn check_origin_on_github(&self) -> Result<(), OrchestratorError> {
        if !self.state.opens_pull_request() {
            return Ok(());
        }
        let url = self.host.git(&self.state.cwd, &["remote", "get-url", REMOTE])?;
        let url = url.trim();
        let repository =
            self.reaching_origin(|| self.host.github_repository(url).map_err(Into::into)).map_err(|e| {
                OrchestratorError(format!(
                    "could not check that {REMOTE} is on GitHub, where the run is to open its pull request (--no-pr \
                     opens none): {e}"
                ))
            })?;
        match repository {
            Some(_) => Ok(()),
            None => Err(OrchestratorError(format!(
                "gh finds no GitHub repository at {REMOTE}, {}, to open the run's pull request in; pass --no-pr, or \
                 point {REMOTE} at a GitHub repository that gh is logged in to see",
                url_shown(url)
            ))),
        }
    }

    /// Check base out in the project's checkout in place of gone, the branch checked out, which origin deleted: the
    /// local base branch, made from origin's when there is none. gone stays, as the human's.
    ///
    /// Errors: the fetch fails, or git refuses the switch, as for a base checked out in another worktree; saying
    /// what to do.
    fn check_out_in_place_of(&self, base: &str, gone: &str) -> Result<(), OrchestratorError> {
        let cwd = &self.state.cwd;
        let switch = || -> Result<(), OrchestratorError> {
            if self.host.branch_commit(cwd, base)?.is_none() {
                self.fetch(base)?;
                self.host.git(cwd, &["branch", "--quiet", "--track", base, &tracking_ref(base)])?;
            }
            self.host.git(cwd, &["switch", "--quiet", base]).map(drop)
        };
        switch().map_err(|e| {
            OrchestratorError(format!(
                "could not check out {base}, {REMOTE}'s default branch, in {cwd} in place of {gone}, which is gone \
                 from {REMOTE}: {e}; check out the branch the pull request should target, or start the run in a \
                 worktree of its own"
            ))
        })
    }

    /// The base branch the run is to record for branch, the one checked out in the project: branch itself, or
    /// origin's default branch when origin deleted branch (base_on_origin); None when the run has one recorded, which
    /// it keeps: a run resumed after it switched to its own branch still targets the first one. The caller records
    /// it once the checkout or worktree is set up from it, so that a run failing before then takes its base afresh
    /// when resumed.
    ///
    /// Errors: branch is the branch of another run of the project that is not closed, or of a
    /// closed one whose branch origin does not have (asked of origin: a merged pull request's branch is often
    /// deleted, so the run's pr_url does not tell). An in-place run that fails leaves the checkout on its branch for
    /// resume, and close leaves it there too (cli::close's WorktreeFate), while that branch reaches origin only when
    /// the run publishes; taken as a base, it could not be fetched, or would get a pull request against another run's
    /// work. A closed run's branch that origin has was published, and is taken; once this run records it, prune
    /// leaves it, and that closed run, alone while this run is not closed (cli::prune::prune_branches), as deleting it
    /// would close this run's pull request; this run's own sweep, before it records it, spares it as the branch checked
    /// out (cli::prune::sweep_branches). The error says to check out that run's base, after the run ends when it is
    /// running; for a run not closed, also to close it once done: by the command CheckoutRun::commands words, or from
    /// the desktop app for one of its runs. Errors also when origin cannot be asked, naming the closed run whose branch
    /// it was asked about. Errors, after those checks, as base_on_origin's.
    fn base_to_take(&self, branch: &str) -> Result<Option<String>, OrchestratorError> {
        let s = &self.state;
        if s.base_branch.is_some() {
            return Ok(None);
        }
        for run in self.other_runs()? {
            let other = run.saved.shown();
            if other.branch.as_deref() != Some(branch) {
                continue;
            }
            let id = &other.run_id;
            let base = match other.base_branch.as_deref() {
                Some(b) => format!("its base branch, {b}"),
                None => "the branch it started from".to_string(),
            };
            let advice = if other.is_closed() {
                let on_origin =
                    self.reaching_origin(|| self.host.remote_branch_commit(&s.cwd, branch)).map_err(|e| {
                        OrchestratorError(format!(
                            "could not ask origin whether it has {branch}, closed run {id}'s branch: {e}"
                        ))
                    })?;
                if on_origin.is_some() {
                    continue;
                }
                format!("which origin does not have; check out {base}")
            } else {
                match run.saved.condition(self.machine).running_why() {
                    Some(why) => {
                        format!("which is running ({why}); wait for it to end, then check out {base}")
                    }
                    _ if other.app_managed() => format!(
                        "which is not closed; check out {base}, and close that run from the desktop app once you are \
                         done with it"
                    ),
                    _ => format!(
                        "which is not closed; check out {base}, and close that run with `{}` once you are done with it",
                        run.commands(&self.commands).on_run("close", id)
                    ),
                }
            };
            return Err(OrchestratorError(format!("{} is on {branch}, the branch of run {id}, {advice}", s.cwd)));
        }
        self.base_on_origin(branch).map(Some)
    }

    /// The base a run takes for branch, the branch checked out, as origin has it now: branch itself when origin has
    /// it; else, when branch's upstream is origin's branch of its name, so it was pushed and origin deleted it (its pull
    /// request merged, most often), origin's default branch, logged as the run's base.
    ///
    /// Errors: origin cannot be asked whether it has branch; branch is not on origin and was never pushed (its local
    /// commits may be what the human means to build on, so no other base is taken for it); origin's default branch
    /// cannot be found; or the base would have a name git lets no user give a branch (is_branch_name), which a remote
    /// may hold all the same: RunState::base_branch does not read with one. Each names the branch and says what to do.
    fn base_on_origin(&self, branch: &str) -> Result<String, OrchestratorError> {
        let cwd = &self.state.cwd;
        let target = "check out the branch the pull request should target";
        let named_as_branch = |base: String| {
            if is_branch_name(&base) {
                return Ok(base);
            }
            Err(OrchestratorError(format!(
                "{REMOTE}'s branch {base:?} cannot be the pull request's base, as git lets no branch be made with that \
                 name; {target}"
            )))
        };
        let on_origin = self
            .reaching_origin(|| self.host.remote_branch_commit(cwd, branch))
            .map_err(|e| OrchestratorError(format!("could not ask {REMOTE} whether it has {branch}: {e}")))?;
        if on_origin.is_some() {
            return named_as_branch(branch.to_string());
        }
        if self.host.origin_upstream(cwd, branch)?.as_deref() != Some(branch) {
            return Err(OrchestratorError(format!(
                "{branch} is not on {REMOTE}, so it cannot be the pull request's base; push it, or {target}"
            )));
        }
        let default = self.reaching_origin(|| self.host.origin_default_branch(cwd)).map_err(|e| {
            OrchestratorError(format!(
                "{branch} is gone from {REMOTE}, and {REMOTE}'s default branch could not be found to base the run \
                 on instead: {e}; {target}"
            ))
        })?;
        let default = named_as_branch(default)?;
        self.human.log(&format!(
            "{branch} is gone from {REMOTE} (its pull request merged?); the run is based on {default}, {REMOTE}'s \
             default branch"
        ));
        Ok(default)
    }

    /// Whether publish is still to push the run's branch: the run ends by publishing, has not yet, and has not found it
    /// has nothing to publish.
    fn will_push(&self) -> bool {
        let s = &self.state;
        s.pull_request && !s.nothing_to_publish && !s.published()
    }

    /// Whether the run has the quality gate and may yet judge a snapshot with it: it is not publishing, after its
    /// last turn.
    fn gate_ahead(&self) -> bool {
        self.state.quality_gate.is_on() && !past_the_steps(&self.state.phase)
    }

    /// Fail if the rest of the run needs gitleaks and it cannot run here (Host::check_gitleaks): a run that will push
    /// scans what it pushes, and one whose gate is ahead each snapshot; one that does both is told of its pushes,
    /// which it asked for with its pull request.
    fn check_gitleaks(&self) -> Result<(), OrchestratorError> {
        if self.will_push() {
            self.host.check_gitleaks(PUSH_SCANS)
        } else if self.gate_ahead() {
            self.host.check_gitleaks(GATE_SCANS)
        } else {
            Ok(())
        }
    }

    /// Fail if the working tree has uncommitted changes: the commit takes every change in it, so it must hold only
    /// the Builder's. The error says what to do with them, which differs once a run that is not to push has been
    /// started: what is committed after that is judged as its change (base_where_started).
    fn require_clean(&self) -> Result<(), OrchestratorError> {
        let work_dir = self.state.work_dir();
        let dirty = git_status(self.host, work_dir)?;
        if !dirty.trim().is_empty() {
            let advice = if !self.state.pull_request && self.state.head_before_turns.is_some() {
                "stash them first, which keeps them out of the run's change; what is committed now is judged as part \
                 of it"
            } else {
                "commit or stash them first"
            };
            return Err(OrchestratorError(format!(
                "{work_dir} has uncommitted changes; {advice}:\n{}",
                dirty.trim_end()
            )));
        }
        Ok(())
    }

    /// reach, a call of the host's that reaches origin from the project's checkout, tried again through a short outage
    /// of origin, as origin::reaching_origin tries it; before each try, origin's URLs are checked to be the run's.
    /// Errors: they are not (require_origin); else as origin::reaching_origin's.
    fn reaching_origin<T>(
        &self,
        mut reach: impl FnMut() -> Result<T, OrchestratorError>,
    ) -> Result<T, OrchestratorError> {
        origin::reaching_origin(self.clocks, self.human, self.interrupt, || {
            self.require_origin()?;
            reach()
        })
    }

    /// Host::fetch of origin's branch for the run, tried again through a short outage of origin: the
    /// commit it is at, which the run's worktree, if it has one, has as the checkout does. Errors: as Host::fetch's,
    /// after the retries.
    fn fetch(&self, branch: &str) -> Result<String, OrchestratorError> {
        // Never in the worktree: git resolves a relative origin URL, such as ../origin.git, against the directory it
        // runs in, and the human wrote it for the checkout.
        self.reaching_origin(|| self.host.fetch(&self.state.cwd, branch))
    }

    /// The branch the pull request targets, recorded before the interview. Errors: none is recorded.
    fn base_branch(&self) -> Result<String, OrchestratorError> {
        self.state.base_branch.clone().ok_or_else(|| OrchestratorError("the run has no base branch yet".into()))
    }

    /// Have a place for the run's agents, the one from before when it is still there (Agents::open).
    fn prepare(&mut self) -> Outcome<()> {
        if self.agents.open(&mut self.state, self.human)? {
            self.save()?;
        }
        Ok(())
    }

    /// The quality-gated step, whose quality round phase quality is. Errors: the workflow has none, which check_phase
    /// rules out for that phase.
    fn gated_step(&self) -> Result<Step, OrchestratorError> {
        self.pipeline.gated().cloned().ok_or_else(|| {
            OrchestratorError(format!(
                "a quality round in workflow {}, which has no quality-gated step",
                self.pipeline.name()
            ))
        })
    }

    /// The step of the current phase. Errors: the workflow has none, which check_phase rules out.
    fn current_step(&self) -> Result<Step, OrchestratorError> {
        let phase = &self.state.phase;
        self.pipeline
            .step(phase)
            .cloned()
            .ok_or_else(|| OrchestratorError(format!("workflow {} has no step {phase}", self.pipeline.name())))
    }

    /// Take the turn of the current step and of each one after it, looping back as the verdict says.
    fn walk(&mut self) -> Outcome<()> {
        if past_the_steps(&self.state.phase) {
            return Ok(());
        }
        if self.state.round == 0 {
            let step = self.current_step()?;
            if step.edits {
                // A run whose first step edits.
                self.goto(&step, 0)?;
            }
        }
        let pipeline = Rc::clone(&self.pipeline);
        loop {
            let n = self.state.round;
            let done_with = if self.state.phase == QUALITY {
                let gated = self.gated_step()?;
                self.judge_quality(&gated, n)?.then_some(gated.id)
            } else {
                let step = self.current_step()?;
                self.take_turn(&step, n)?
            };
            let Some(done_with) = done_with else { continue };
            match pipeline.after(&done_with) {
                None => return Ok(()),
                Some(following) => self.goto(following, n)?,
            }
        }
    }

    /// The step's turn in round n: the id of the step the run goes on after, the step's own or, for a verdict that
    /// ends the last round early, the last verdict step's; None when the run goes on elsewhere, saved already.
    ///
    /// A round runs the verdict steps in order, and ends at the first that does not approve (after_rejection).
    fn take_turn(&mut self, step: &Step, n: u32) -> Outcome<Option<String>> {
        let pipeline = Rc::clone(&self.pipeline);
        let proves = pipeline.proves(step);
        if proves {
            self.rerun_proofs(step, n)?;
        }
        let out = self.step_turn(step, n)?;
        if step.edits {
            // Before the quality round, so the gate judges the locked files; the snapshot after, so it holds them too.
            self.hold_locks(step, n)?;
            self.save_round(n);
        }
        // Only the round's first report is spared the gate: from quality round 1 on, the round's quality files are the
        // gate's record of it, and the report the next step reads is numbered by quality_round (Step::last_path).
        let gate_on = self.state.quality_gate.is_on();
        let unjudgeable =
            step.quality_gated && gate_on && self.state.quality_round == 0 && self.view().tracked_unchanged()?;
        if unjudgeable {
            self.human.log(&format!(
                "[quality] round {n}: the run changed nothing git tracks, so there is nothing to judge; skipping the \
                 quality step"
            ));
        } else if step.quality_gated && (gate_on || self.state.quality_round > 0) {
            // The report goes to the next quality round. A round whose gate resume turned off since its last quality
            // round never analyses it, and the next step reads the report all the same (Step::last_path).
            self.state.quality_round += 1;
            if gate_on {
                self.state.phase = QUALITY.to_string();
                self.save()?;
                return Ok(None);
            }
        }
        let Some(loop_to) = &step.loop_to else { return Ok(Some(step.id.clone())) };
        // turn accepts no verdict file without one.
        let verdict = parse_verdict(&out).unwrap_or_default();
        self.state.record_verdict(n, &step.id, verdict);
        // An approval is the run's only once the round's last verdict step gives it: until then a saved state keeps
        // the verdict of the round before.
        let last_verdict_step = pipeline.verdict_steps().next_back().map(|last| last.id.clone());
        if verdict != APPROVE || last_verdict_step.as_deref() == Some(step.id.as_str()) {
            self.state.verdict = Some(verdict.to_string());
        }
        self.human.log(&format!("[{}] round {n}: {verdict}", step.role));
        if verdict == CHANGES_REQUESTED && proves && pipeline.proof_command().is_some() {
            self.judge_proofs(step, n, &out)?;
        }
        if verdict == APPROVE {
            return Ok(Some(step.id.clone()));
        }
        self.after_rejection(step, loop_to, n, last_verdict_step)
    }

    /// Where a verdict step's rejection in round n sends the run, as take_turn gives it: loop_to is the step's loop
    /// target and last_verdict_step the pipeline's last verdict step's id.
    ///
    /// In a round before max_rounds the run goes back to loop_to, in the next round. In round max_rounds it goes on
    /// past last_verdict_step (returned), so a later verdict step never judges a change an earlier one rejected,
    /// except that the human is always asked: the run goes on to the next human-paced verdict step instead, and a
    /// human-paced step's own rejection takes one round more, raising max_rounds (RunSettings::max_rounds). Errors:
    /// loop_to names no step; goto's.
    fn after_rejection(
        &mut self,
        step: &Step,
        loop_to: &str,
        n: u32,
        last_verdict_step: Option<String>,
    ) -> Outcome<Option<String>> {
        let pipeline = Rc::clone(&self.pipeline);
        if n >= self.state.max_rounds && !step.human_paced {
            let human = pipeline.verdict_steps().skip_while(|s| s.id != step.id).skip(1).find(|s| s.human_paced);
            let Some(human) = human else { return Ok(last_verdict_step) };
            self.goto(human, n)?;
            return Ok(None);
        }
        self.state.max_rounds = self.state.max_rounds.max(n + 1);
        self.state.quality_round = 0;
        let target = pipeline.step(loop_to).ok_or_else(|| OrchestratorError(format!("no step {loop_to}")))?;
        self.goto(target, n + 1)?;
        Ok(None)
    }

    /// Make step the current one, in round n, and save that; the first editing step starts round 1.
    fn goto(&mut self, step: &Step, mut n: u32) -> Outcome<()> {
        if n == 0 && step.edits {
            // Here, before the first editing step and after the base branch was fast-forwarded: every later step,
            // resumed or not, diffs against this base, even if the human commits the Builder's work meanwhile.
            let start = match self.state.pull_request {
                true => Some(self.switch_to_branch()?),
                false => self.host.git_head(self.state.work_dir())?,
            };
            self.state.base = start.as_deref().map(|start| self.base_of_work_from(start)).transpose()?;
            self.state.start_commit = start;
            n = 1;
        }
        self.state.phase = step.id.clone();
        self.state.round = n;
        self.save()
    }

    /// What a run whose own work starts from the commit start is judged against (RunState::base): start itself, or with
    /// the gate, for a run that is to push, the newest commit of origin's base branch start holds, and for one that is
    /// not, the commit it was first started at (base_where_started). The commits between the two are judged as part of
    /// the change, and the human is told of them. Errors: git's or a fetch's; base_where_started's.
    fn base_of_work_from(&self, start: &str) -> Outcome<String> {
        if !self.state.quality_gate.is_on() {
            return Ok(start.to_string());
        }
        if !self.state.pull_request {
            return Ok(self.base_where_started(start)?);
        }
        let base = self.merge_base_with_origin(self.state.work_dir(), start)?;
        if base != start {
            self.human.log(&format!(
                "the run starts from commits {REMOTE}'s base branch lacks: they are judged and published with its \
                 change, and the quality gate reads its settings from {base}, which {REMOTE} has"
            ));
        }
        Ok(base)
    }

    /// base_of_work_from for a gated run that is not to push: where HEAD was when the run was first started
    /// (RunState::head_before_turns), or start in a run saved without that. Errors: git's; HEAD no longer holds that
    /// commit, so that a diff against it would show its changes undone, which says what to do before a resume.
    fn base_where_started(&self, start: &str) -> Result<String, OrchestratorError> {
        let Some(base) = self.state.head_before_turns.as_deref().filter(|before| *before != start) else {
            return Ok(start.to_string());
        };
        let work_dir = self.state.work_dir();
        // HEAD rather than start, which a run past round 0 keeps whatever the human does about the error.
        if !self.host.is_ancestor(work_dir, base, "HEAD")? {
            return Err(OrchestratorError(format!(
                "HEAD in {work_dir} no longer holds {base}, the commit the run was started at, which its change is \
                 judged from; run `git merge {base}` there, or check out a commit that holds it, and resume"
            )));
        }
        self.human.log(&format!(
            "commits were made since the run was started: they are judged as part of its change, and the quality gate \
             reads its settings from {base}, where the run was started"
        ));
        Ok(base.to_string())
    }

    /// Take the base the run is owed (RunState::base_owed), if any, and save it. Where the run's work started from a
    /// commit that does not hold that base, which HEAD has come to hold since, the base is where its work starts from
    /// now on: what the base alone changed is not the run's. Errors: base_of_work_from's and git's, which leave it to
    /// the next resume, with the base as it was; saving fails.
    fn take_owed_base(&mut self) -> Outcome<()> {
        if !self.state.base_owed {
            return Ok(());
        }
        if let Some(start) = self.state.work_start() {
            let base = self.base_of_work_from(start)?;
            if base != start && !self.host.is_ancestor(self.state.work_dir(), &base, start)? {
                self.state.start_commit = Some(base.clone());
            }
            self.state.base = Some(base);
        }
        self.state.base_owed = false;
        self.save()
    }

    /// The step's turn in round n: its handoff file, once written.
    fn step_turn(&mut self, step: &Step, n: u32) -> Outcome<String> {
        let (text, fresh_text) = self.view().step_prompt(step, n)?;
        let turn = turn::Turn {
            role: step.role.clone(),
            path: self.view().own_path(step, n),
            text,
            fresh_text,
            timeout: self.view().turn_timeout(step),
            // Paced by the human, an idle agent is normal: it is waiting for the human's reply.
            watch_stalls: !step.human_paced,
            announce: if step.human_paced { turn::Announce::Interview } else { turn::Announce::Nothing },
            judged: if step.loop_to.is_some() {
                turn::Judged::Verdict
            } else if step.can_block() {
                turn::Judged::Blocking
            } else {
                turn::Judged::AsWritten
            },
        };
        self.turn(turn)
    }

    /// The commit HEAD is at in the directory dir. Errors: git's; dir has none.
    fn head_commit(&self, dir: &str) -> Result<String, OrchestratorError> {
        self.host
            .git_head(dir)?
            .ok_or_else(|| OrchestratorError(format!("{dir} is not a git repository with a commit")))
    }

    /// Before the first editing step: create the run's branch from the base branch, brought up to origin's, unless an
    /// earlier orchestrator of the run did and the checkout is on it. Returns the commit the branch was made at. A
    /// worktree this moves to a later base is set up again, as that base asks (set_up_tree); one whose setup fails
    /// there is on the branch already, and a resume sets it up before any agent.
    ///
    /// Errors: there is a branch of that name which the run did not make, or which it did and HEAD is not on; there is
    /// none, and HEAD is not on the base branch, or in a worktree not detached; there are uncommitted changes; the base
    /// cannot be brought up to origin's, or is moved off it meanwhile (updated_base); git's; saving fails.
    fn switch_to_branch(&mut self) -> Outcome<String> {
        let pipeline = Rc::clone(&self.pipeline);
        let spec = self.last_text(pipeline.contract(), 0)?;
        let title = spec_title(&spec).filter(|t| !t.is_empty()).unwrap_or_else(|| self.state.task.clone());
        let branch = branch_name(&title, &self.state.run_id);
        let (cwd, work_dir) = (self.state.cwd.clone(), self.state.work_dir().to_string());
        let current = self.host.checked_out_branch(&work_dir)?;
        if self.host.branch_commit(&cwd, &branch)?.is_some() {
            return self.go_on_from_branch(&branch, current.as_deref());
        }
        // Checked again: the human may have touched the tree during the interview.
        self.require_clean()?;
        // Again, because the interview can take hours: the branch starts from origin's latest base.
        let base_branch = self.base_branch()?;
        let start = if self.state.worktree.is_some() {
            if let Some(current) = current {
                return Err(Stopped::Failed(OrchestratorError(format!(
                    "{work_dir} is on {current}, not on the detached HEAD the run made it with; run `git switch \
                     --detach` there and resume"
                ))));
            }
            // From origin's base itself: the worktree's detached HEAD is where it was before the interview, and
            // the project's own base branch is the human's.
            let base = self.fetch(&base_branch)?;
            if !self.host.is_ancestor(&work_dir, &base, "HEAD")? {
                // The base moved on, so what the tree was set up for may be out of date.
                self.owe_setup(&base, vec![])?;
            }
            base
        } else {
            if current.as_ref() != Some(&base_branch) {
                return Err(Stopped::Failed(OrchestratorError(format!(
                    "{cwd} is on {}, not {base_branch}, which the pull request targets; check out {base_branch} and \
                     resume",
                    current.as_deref().unwrap_or("HEAD")
                ))));
            }
            self.updated_base(&base_branch)?
        };
        // Saved before the switch, so that a resume knows the branch for the run's own.
        (self.state.branch, self.state.start_commit) = (Some(branch.clone()), Some(start.clone()));
        self.save()?;
        self.host.git(&work_dir, &["switch", "-c", &branch, &start])?;
        if self.state.worktree.is_some() {
            self.set_up_tree()?;
        }
        self.human.log(&format!("building on branch {branch}"));
        Ok(start)
    }

    /// Go on from branch, the run's branch by its name, which exists already: only if the run made it itself and its
    /// work dir is on it. current is the branch checked out there, None for a HEAD on no branch. Returns the commit the
    /// run's work starts from, which is HEAD's in a run saved without its start commit.
    ///
    /// Errors: the run did not make the branch, or HEAD is not on it, each saying what to do before a resume; git's.
    fn go_on_from_branch(&self, branch: &str, current: Option<&str>) -> Outcome<String> {
        let work_dir = self.state.work_dir();
        if self.state.branch.as_deref() != Some(branch) {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "there is a branch {branch} already, which this run did not make: it makes that branch itself, \
                 from the latest {}; look at what is on it, switch {work_dir} off it, delete or rename it, and \
                 resume",
                self.base_branch()?
            ))));
        }
        // An earlier orchestrator stopped between the switch and saving the next phase.
        if current != Some(branch) {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "{work_dir} is on {}, not {branch}, which this run made for its change; check out {branch} there \
                 and resume",
                current.unwrap_or("HEAD")
            ))));
        }
        self.human.log(&format!("building on branch {branch}"));
        match self.state.start_commit.clone() {
            Some(start) => Ok(start),
            None => Ok(self.head_commit(work_dir)?),
        }
    }

    /// Commit the change, merge the latest base into it, push its branch and open a pull request for it. With
    /// RunState::push_only, commit and push alone: the base is merged for the pull request's sake.
    ///
    /// A run that succeeded (RunState::succeeded) without changing anything git tracks, as when its work is only in
    /// ignored files, has nothing to publish: it opens no pull request and leaves its branch
    /// (drop_unpublished_branch). One that did not succeed fails for it, keeping its branch.
    ///
    /// Each step first checks whether an earlier orchestrator already took it, so a resume in this phase finishes the
    /// job instead of committing, merging or opening a second pull request.
    fn publish(&mut self) -> Outcome<()> {
        let pipeline = Rc::clone(&self.pipeline);
        self.state.phase = PUBLISH.to_string();
        self.save()?;
        if self.state.nothing_to_publish {
            return self.drop_unpublished_branch();
        }
        if !self.state.published() {
            let wd = self.state.work_dir().to_string();
            let branch = self.state.branch.clone();
            let branch = branch.ok_or_else(|| OrchestratorError("a publish before the run has a branch".into()))?;
            // commit_note and pr_body word the verdict; only a hand-edited state.json reaches here without one.
            if self.state.verdict.is_none() {
                return Err(OrchestratorError("a publish before the run has a verdict".into()).into());
            }
            // Again: the human may have switched branches during a turn.
            self.check_branch()?;
            // An earlier orchestrator stopped mid-merge: committing now would commit the conflict markers.
            if self.host.abort_merge(&wd)? {
                self.human.log(&format!("aborted the merge an earlier orchestrator left in {wd}"));
            }
            if self.found_nothing_to_publish(&branch)? {
                return self.drop_unpublished_branch();
            }
            let spec = self.last_text(pipeline.contract(), 0)?;
            let title = self.change_title(&spec);
            let quality = self.gate_evidence(self.state.round)?;
            self.commit_change(&wd, &title, &quality)?;
            let base = self.state.base.clone();
            let base = base.ok_or_else(|| OrchestratorError("a publish before the run has a base".into()))?;
            let into = if self.state.opens_pull_request() { Some(self.base_branch()?) } else { None };
            self.push_to_publish(&wd, &branch, &base, into.as_deref())?;
            if let Some(base_branch) = into {
                self.open_pull_request(&branch, &base, &base_branch, &title, &spec, &quality)?;
            } else {
                self.state.push_only = Some(PushOnly::Pushed);
                self.save()?;
                self.human.log(&format!("pushed {branch}, without a pull request, as --no-pr asked"));
            }
        }
        Ok(self.leave_work_dir()?)
    }

    /// Push branch, the run's, whose change is committed in wd, for publish, and save the commit pushed as
    /// RunState::published_commit. With into, the branch a pull request is to go into, that branch as origin has it now
    /// is merged first (merge_moved_base); where it conflicts, branch is pushed without it. base is the run's base
    /// commit.
    ///
    /// Errors, nothing pushed: origin cannot be reached, or its URLs are not the run's; a secret in the commits beyond
    /// base, or a scan that cannot judge; origin's branch is where a push over it is refused (commit_to_publish_over);
    /// the merge fails without a conflict. Errors after which origin, or one of its push URLs, may have the commit all
    /// the same, with published_commit not saved: git's push fails (push_branch), or saving does.
    fn push_to_publish(&mut self, wd: &str, branch: &str, base: &str, into: Option<&str>) -> Outcome<()> {
        let leaks = self.state.leaks_path("publish");
        let published = self.published()?;
        let built = self.commit_of(wd, branch)?;
        // Scanned before the merge too, so that rewriting the run's commits never has to undo a merge.
        self.rewrite_on_leak(base, |host, base, _| {
            host.refuse_leaks(wd, &built, base, Scanned::Unpublished(&published), &leaks)
        })?;
        // Before the merge, so that a refusal leaves the run's branch as the human knows it.
        let over = self.commit_to_publish_over(wd, branch, &built)?;
        if let Some(base_branch) = into {
            self.merge_moved_base(wd, branch, base_branch)?;
        }
        self.state.published_commit = Some(self.push_branch(wd, base, &leaks, over.as_deref())?);
        // Before the pull request is asked for, which can take long: a resume from there goes by it.
        self.save()
    }

    /// Open the pull request of branch, pushed already, into base_branch, titled title, a draft for a run that did not
    /// succeed or conflicts with its base, and save its URL; its body is pr_body's, of the contract spec, the last
    /// round's report and reviews, and quality. Title and body are first scanned for secrets with the rules of base,
    /// the run's base commit. Tells the human of the pull request, and of a conflict. Errors: a handoff file cannot be
    /// read; the title and body cannot be scanned, or hold a secret (refuse_secret_in_pull_request); gh does not open
    /// it; saving fails.
    fn open_pull_request(
        &mut self,
        branch: &str,
        base: &str,
        base_branch: &str,
        title: &str,
        spec: &str,
        quality: &GateEvidence,
    ) -> Outcome<()> {
        let n = self.state.round;
        let report = self.last_text(self.pipeline.last_edit(), n)?;
        let reviews: Vec<(String, String)> =
            self.round_reviews(n)?.into_iter().map(|(step, text)| (step.name(n, 0), text)).collect();
        let s = &self.state;
        let body = pr_body(s, spec, &report, &reviews, quality);
        let uncut = uncut_pr_body(s, spec, &report, &reviews, quality);
        self.refuse_secret_in_pull_request(branch, base, title, &uncut, spec, quality)?;
        if let Some(issue) = s.issue.as_ref().filter(|issue| issue.default_branch != base_branch) {
            self.human.log(&format!(
                "the pull request goes into {base_branch}, not {}, its repository's default branch, so merging it \
                 will not close issue #{}",
                issue.default_branch, issue.number
            ));
        }
        let draft = !s.succeeded() || !s.conflicts.is_empty();
        let url = self.host.create_pr(s.work_dir(), base_branch, branch, title, &body, draft)?;
        self.state.pr_url = Some(url.clone());
        self.save()?;
        self.human.log(&format!("opened {url}"));
        if !self.state.conflicts.is_empty() {
            self.human.notify(&format!("Pull request conflicts with {base_branch}"), &url);
        }
        Ok(())
    }

    /// Ok when gitleaks, with the rules of the run's base commit base (Host::refuse_secret_in_text), finds no secret in
    /// title and body, those of the pull request about to be opened for branch from the contract spec, quality and the
    /// last round's other handoff files; body is uncut (uncut_pr_body). Both are scanned as one text, title its first
    /// line. Errors: the scan cannot run; or it finds a secret, the error naming the files the text comes from, for the
    /// human to take it out there and resume, which opens the pull request of the branch already pushed.
    fn refuse_secret_in_pull_request(
        &self,
        branch: &str,
        base: &str,
        title: &str,
        body: &str,
        spec: &str,
        quality: &GateEvidence,
    ) -> Outcome<()> {
        let (s, dir, n) = (&self.state, self.state.dir(), self.state.round);
        let steps = [(self.pipeline.contract(), 0), (self.pipeline.last_edit(), n)];
        let mut sources: Vec<String> =
            steps.iter().filter_map(|(step, n)| Some((*step)?.last_path(&dir, *n, s.quality_round))).collect();
        sources.extend(self.pipeline.verdict_files(&dir, n).into_iter().map(|(_, path)| path));
        sources.extend(quality.last.as_ref().map(|last| s.quality_path(last.round, last.quality_round)));
        let mut written = vec![];
        for path in sources {
            if self.host.read(&path)?.is_some() {
                written.push(path);
            }
        }
        // As change_title takes the title.
        if spec_title(spec).is_none_or(|t| t.is_empty()) {
            written.push(format!("the task in {dir}/state.json"));
        }
        let remedy = format!(
            "Line 1 is the title, which the pushed commit's message has too: revoke a secret found there. The text \
             comes from {}. Take the secret out of it there and resume the run: it stays in phase {PUBLISH} and opens \
             the pull request.",
            written.join(", ")
        );
        let text = format!("{title}\n\n{body}");
        let leaks_path = s.leaks_path("pull-request");
        let refused = self.host.refuse_secret_in_text(
            s.work_dir(),
            &text,
            base,
            &leaks_path,
            "its title and description",
            &remedy,
        );
        refused.map_err(|e| {
            Stopped::Failed(OrchestratorError(format!("{branch} is pushed, but its pull request was not opened: {e}")))
        })
    }

    /// Merge origin's base_branch, as it is now, into the run's branch in wd, since the base may have moved on while the
    /// run built and reviewed (Host::merge_upstream): what conflicted is saved as RunState::conflicts, empty for a
    /// clean merge, and logged as making the pull request a draft; the commit merged in, when a merge commit was made,
    /// as RunState::merged_base, which otherwise keeps what an earlier publish saved. A conflicting merge leaves the
    /// branch as it was. Errors: origin cannot be reached, after its retries; the merge fails without a conflict; saving fails.
    fn merge_moved_base(&mut self, wd: &str, branch: &str, base_branch: &str) -> Outcome<()> {
        let upstream = self.fetch(base_branch)?;
        let merge = self.host.merge_upstream(wd, base_branch, &upstream)?;
        self.state.conflicts = merge.conflicts;
        if merge.merged.is_some() {
            self.state.merged_base = merge.merged;
        }
        self.save()?;
        if !self.state.conflicts.is_empty() {
            self.human.log(&format!(
                "{branch} conflicts with {REMOTE}/{base_branch} in {}; the pull request will be a draft",
                self.state.conflicts.join(", ")
            ));
        }
        Ok(())
    }

    /// Whether the run, on branch, changed nothing git tracks (tracked_unchanged) and so has nothing to publish; saved
    /// as RunState::nothing_to_publish when it does. Errors: the run changed nothing and did not succeed
    /// (RunState::succeeded), so its failure is the Builder's; saving fails.
    fn found_nothing_to_publish(&mut self, branch: &str) -> Outcome<bool> {
        if !self.view().tracked_unchanged()? {
            return Ok(false);
        }
        if !self.state.succeeded() {
            return Err(Stopped::Failed(OrchestratorError(format!(
                "the Builder changed no files; there is nothing to commit on {branch}"
            ))));
        }
        self.state.nothing_to_publish = true;
        self.save()?;
        Ok(true)
    }

    /// The title of the run's commit and pull request, cut as commit_title cuts it: spec's title, else the first line
    /// of the task, else the run id.
    fn change_title(&self, spec: &str) -> String {
        let s = &self.state;
        let first_line = s.task.trim().lines().next().unwrap_or_default().to_string();
        let title = spec_title(spec).filter(|t| !t.is_empty()).unwrap_or(first_line);
        commit_title(if title.is_empty() { &s.run_id } else { &title })
    }

    /// Commit every change in the work dir wd, if it has any, as the run's one commit: title, commit_note, and the
    /// provenance trailers, quality among them. None is no error: an earlier orchestrator already committed it.
    fn commit_change(&self, wd: &str, title: &str, quality: &GateEvidence) -> Result<(), OrchestratorError> {
        if git_status(self.host, wd)?.trim().is_empty() {
            return Ok(());
        }
        self.host.git(wd, &["add", "--all"])?;
        let s = &self.state;
        let trailers: Vec<String> = provenance(s, quality)
            .into_iter()
            .flat_map(|(key, said)| ["--trailer".to_string(), format!("{key}: {said}")])
            .collect();
        let note = commit_note(s);
        let mut args = vec!["commit", "--quiet", "-m", title, "-m", &note];
        args.extend(trailers.iter().map(String::as_str));
        self.host.git(wd, &args).map(drop)
    }

    /// For a run with nothing to publish (RunState::nothing_to_publish): take its work dir off its branch and delete
    /// the branch, unless branch_fate keeps it, as for commits made on it since; it is then still the run's saved one.
    /// Say what became of both. The project's checkout goes back to the base branch, as leave_work_dir has it. The
    /// run's own worktree (run_worktree) is removed, without force, when it holds nothing but the engine's files
    /// (host::holds_nothing); one that holds a file, if only an ignored one, is kept, detached, since removing it would
    /// delete what the run wrote there, and so is one git refuses to remove (a locked one, one with a submodule), its
    /// refusal logged. A worktree that is not the run's own is left as it is. Each step is safe to take again, for a
    /// resume that finds an earlier orchestrator stopped in it.
    fn drop_unpublished_branch(&mut self) -> Outcome<()> {
        let s = &self.state;
        let Some(branch) = s.branch.clone() else { return Ok(()) };
        let mut worktree_fate = String::new();
        match run_worktree(self.host, &s.cwd, s)? {
            RunWorktree::None => {
                let base_branch = self.base_branch()?;
                self.host.git(&s.cwd, &["switch", "--quiet", &base_branch])?;
            }
            // Its directory gone, git still counts the branch as checked out there, and refuses to delete it.
            RunWorktree::Gone => self.host.prune_worktrees(&s.cwd)?,
            RunWorktree::Own(worktree) => worktree_fate = format!("; {}", self.leave_own_unpublished(&worktree)?),
            RunWorktree::Other { path, why } => worktree_fate = format!("; kept worktree {path} ({why})"),
        }
        let branch_fate = match branch_fate(self.host, &s.cwd, s, None)? {
            Some((_, BranchFate::Kept(why))) => format!("branch {branch} kept, {why}"),
            fate => {
                if fate.is_some() {
                    self.host.delete_branch(&s.cwd, &branch)?;
                }
                self.state.branch = None;
                self.save()?;
                format!("branch {branch} deleted")
            }
        };
        self.human.log(&format!(
            "the run changed nothing git tracks, so there was nothing to publish: no pull request, and \
             {branch_fate}{worktree_fate}"
        ));
        Ok(())
    }

    /// Remove the run's own worktree at path or detach it, as drop_unpublished_branch has it, and say which in words
    /// for its line in the log. Errors: git's, but for a refusal to remove it.
    fn leave_own_unpublished(&self, path: &str) -> Result<String, OrchestratorError> {
        let kept = if holds_nothing(self.host, path)? {
            match self.host.try_remove_worktree(&self.state.cwd, path)? {
                None => return Ok(format!("removed worktree {path}")),
                Some(refusal) => format!("worktree {path} kept, detached, as git would not remove it: {refusal}"),
            }
        } else {
            format!("what the run wrote is in worktree {path}")
        };
        self.host.git(path, &["switch", "--quiet", "--detach"])?;
        Ok(kept)
    }

    /// What origin has now, for a scan of the run's branch and its push (Host::published), asked again through a short
    /// outage of origin (reaching_origin). Tells the human where more may be scanned than origin lacks
    /// (Published::not_fetched). Errors: origin still cannot be asked, or its URLs are not the run's; the run
    /// has no branch, or no URLs of origin's (hold_origin).
    fn published(&self) -> Result<Published, OrchestratorError> {
        let s = &self.state;
        let (Some(branch), Some(origin)) = (&s.branch, &s.origin_urls) else {
            return Err(OrchestratorError(format!("a push before the run has a branch and {REMOTE}'s URLs")));
        };
        let published = self
            .reaching_origin(|| self.host.published(&s.cwd, &format!("refs/heads/{branch}"), origin))
            .map_err(|e| OrchestratorError(format!("nothing was pushed: {e}")))?;
        if let Some(e) = &published.not_fetched {
            self.human.log(&format!(
                "scanning more than the push would publish, so a secret found may be on {REMOTE} already: could not \
                 fetch the branches of {REMOTE}'s that this clone does not follow: {e}"
            ));
        }
        Ok(published)
    }

    /// The full id of the commit branch is at in the repository at wd. Errors: there is no such branch.
    fn commit_of(&self, wd: &str, branch: &str) -> Result<String, OrchestratorError> {
        Ok(self.host.git(wd, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])?.trim().to_string())
    }

    /// The commit publish must push branch, the run's, over from wd (PushTo::over): the one origin's branch is at now,
    /// where an earlier orchestrator pushed it before (RunState::published_commit). None at the first push, and where
    /// origin's branch is gone and nothing it had is to come back. built is the commit branch is at, scanned for
    /// secrets as a push needs: the error may tell the human to push it.
    ///
    /// Errors: built still has a commit that was published and is not on origin's any more, which a push would bring
    /// back, or it is not on top of origin's, either said with what the human can do; origin cannot be asked, or git
    /// fails. Of a published commit this clone no longer has, nothing can be told to be coming back.
    fn commit_to_publish_over(&self, wd: &str, branch: &str, built: &str) -> Result<Option<String>, OrchestratorError> {
        let Some(before) = self.state.published_commit.as_deref() else { return Ok(None) };
        let host = self.host;
        let now = match self.reaching_origin(|| host.remote_branch_commit(&self.state.cwd, branch))? {
            Some(now) if !host.has_commit(wd, &now)? => Some(self.fetch(branch)?),
            now => now,
        };
        let brings_back = self.holds_what_was_taken_off(wd, built, now.as_deref())?;
        let on_top = match &now {
            Some(now) => host.is_ancestor(wd, now, built)?,
            None => true,
        };
        if on_top && !brings_back {
            return Ok(now);
        }
        Err(self.not_published_over(wd, branch, built, before, now.as_deref(), brings_back))
    }

    /// Whether ours, a commit of the repository at dir that the run's branch is at, has a commit that was published and
    /// that origin's branch, now at now, None for gone, has not: one in the history of what publish pushed
    /// (RunState::published_commit), or of what the pull request had as its head by a fix round
    /// (WatchFix::pull_request_heads). One that origin's base branch has does not count: the run started from it or
    /// merged it in, and it is public there. That branch is asked for only where it matters, and where it is gone, each
    /// counts. Of a head this clone does not have, nothing can be told. Errors: git's, or a fetch's.
    fn holds_what_was_taken_off(&self, dir: &str, ours: &str, now: Option<&str>) -> Result<bool, OrchestratorError> {
        let by_rounds = self.state.watch_fixes.iter().flat_map(WatchFix::pull_request_heads);
        let heads: BTreeSet<&str> = self.state.published_commit.as_deref().into_iter().chain(by_rounds).collect();
        let mut published = vec![];
        for head in heads {
            // Nothing below where origin's branch is was taken off. One pushed from elsewhere may never have been fetched,
            // and git would fail on it.
            if now != Some(head) && self.host.has_commit(dir, head)? {
                published.push(head);
            }
        }
        if published.is_empty() {
            return Ok(false);
        }
        let shares_beyond = |public: &[&str]| -> Result<bool, OrchestratorError> {
            let count = |not: &[&str]| {
                self.host.git(dir, &[&["rev-list", "--count"], published.as_slice(), &["--not"], not].concat())
            };
            // Fewer are left without those ours has too.
            Ok(count(public)? != count(&[public, &[ours]].concat())?)
        };
        let public: Vec<&str> = now.into_iter().collect();
        if !shares_beyond(&public)? {
            return Ok(false);
        }
        let Some(base_branch) = self.state.base_branch.as_deref() else { return Ok(true) };
        if self.reaching_origin(|| self.host.remote_branch_commit(&self.state.cwd, base_branch))?.is_none() {
            return Ok(true);
        }
        let base = self.fetch(base_branch)?;
        shares_beyond(&[public.as_slice(), &[base.as_str()]].concat())
    }

    /// The error of a publish that commit_to_publish_over refuses, with its arguments and what it found: where origin's
    /// branch is, and the ways on. After either command it names, origin's branch and the run's are at one commit, so
    /// a resume does not refuse again. git refuses the push where origin's branch is no longer where the error says.
    fn not_published_over(
        &self,
        wd: &str,
        branch: &str,
        built: &str,
        before: &str,
        now: Option<&str>,
        brings_back: bool,
    ) -> OrchestratorError {
        let is_now = match now {
            None => format!("is gone; the run pushed it at {before} before"),
            Some(now) if now == before => format!("is at {now}, as the run pushed it before"),
            Some(now) => format!("is no longer at {before}, the commit the run pushed there before: it is at {now}"),
        };
        let why = if brings_back { "still has commits that were taken off there" } else { "is not on top of that" };
        let as_origins = match now {
            Some(now) => format!(
                "To go on from what {REMOTE} has, run `git reset --hard {now}` in {wd}, which leaves out what only the \
                 run's branch has, and resume the run."
            ),
            None => "To leave it deleted, close the run.".to_string(),
        };
        OrchestratorError(format!(
            "nothing was pushed: {REMOTE}'s {branch} {is_now}. The run's own {why}. {as_origins} To publish all the \
             run's branch has all the same, run `git push {} {REMOTE} {}` in {}, which leaves out what only {REMOTE}'s \
             has, and resume the run. If git refuses that as stale, {REMOTE}'s has changed since: resume the run to see \
             where it is.",
            // An empty commit after the colon has git hold the branch to being gone.
            shlex_quote(&format!("--force-with-lease=refs/heads/{branch}:{}", now.unwrap_or_default())),
            shlex_quote(&format!("{built}:refs/heads/{branch}")),
            self.state.cwd
        ))
    }

    /// Push the run's branch from wd, the run's work directory or a fix round's worktree, once the scan of its commits
    /// beyond base finds no secret (Host::push_branch), and have it track origin's branch; returns the commit pushed,
    /// the one the branch is at once origin was asked what it has. leaks_path is where the scan's report goes. over is
    /// the commit at which origin's branch must still be (PushTo::over): for a fix round the one it answers, for
    /// publish commit_to_publish_over's. A branch that is at another commit after the push is logged, since what it got
    /// meanwhile is not on origin. A failure to track, or to read that commit, is only logged too: origin has the
    /// branch by then; and so is a push that failed where origin has the commit all the same (despite_failed_push).
    /// Errors: as rewrite_on_leak and published, nothing pushed; origin's URLs are not the run's; the push fails, the
    /// error saying where origin's branch is and what to do where that is not at over any more.
    fn push_branch(
        &self,
        wd: &str,
        base: &str,
        leaks_path: &str,
        over: Option<&str>,
    ) -> Result<String, OrchestratorError> {
        let published = self.published()?;
        self.rewrite_on_leak(base, |host, base, branch| {
            let commit = self.commit_of(wd, branch)?;
            let to = PushTo { commit: &commit, branch, over };
            match host.push_branch(wd, &self.state.cwd, to, base, leaks_path, &published) {
                Err(PushError::ByGit(e)) => self.despite_failed_push(to, e)?,
                pushed => pushed?,
            }
            if let Err(e) = host.track_origin_branch(wd, branch) {
                self.human.log(&format!("pushed {branch}, but could not set its upstream to {REMOTE}'s branch: {e}"));
            }
            match host.branch_commit(wd, branch) {
                Ok(Some(local)) if local != commit => self.human.log(&format!(
                    "{branch} moved to {local} during the push, which published {commit}: what it got since is only local"
                )),
                Ok(_) => {}
                Err(e) => self.human.log(&format!("pushed {branch}, but could not read its commit after that: {e}")),
            }
            Ok(commit)
        })
    }

    /// Whether the push to went through although git failed it with e: Ok where origin, asked once where it is fetched
    /// from, has its branch at the commit pushed, which is logged. So it can be where another push URL of origin's
    /// failed, a mirror that is down or whose branch is not at to.over, which git holds each URL to, and where the
    /// connection broke once origin had the commit. A push URL that did not take it is left as it is.
    ///
    /// Errors: e; followed, where origin's branch is not at to.over any more, by where it is and what a resume does.
    fn despite_failed_push(&self, to: PushTo<'_>, e: OrchestratorError) -> Result<(), OrchestratorError> {
        let PushTo { commit, branch, over } = to;
        // Not through reaching_origin: where origin cannot be reached, asking again would only hold the error up.
        let asked = self.require_origin().and_then(|()| self.host.remote_branch_commit(&self.state.cwd, branch));
        let Ok(now) = asked else { return Err(e) };
        if now.as_deref() == Some(commit) {
            self.human.log(&format!(
                "pushed {branch}: {REMOTE} has it at {commit}, though git failed; another push URL of {REMOTE}'s may \
                 not have it, and is left as it is: {e}"
            ));
            return Ok(());
        }
        let Some(over) = over.filter(|over| now.as_deref() != Some(*over)) else { return Err(e) };
        let is_now = now.map_or("gone".to_string(), |now| format!("at {now}"));
        let then = if self.state.phase == PUBLISH {
            format!(
                "{REMOTE}'s {branch} is no longer at {over}, the commit to push over: it is {is_now}. Resume the run: \
                 it goes by where the branch is then, or says what to do."
            )
        } else {
            format!(
                "{REMOTE}'s {branch} is no longer at {over}, the commit the fix round answers: it is {is_now}. {}",
                self.what_a_resume_drops(over, branch)
            )
        };
        Err(OrchestratorError(format!("{e}\n{then}")))
    }

    /// What a resume does to the fix round that answers head once the pull request is not open there any more
    /// (take_up_left_round, end_fix_round), and how to keep what the round committed on branch, for the human.
    fn what_a_resume_drops(&self, head: &str, branch: &str) -> String {
        let s = &self.state;
        let branch_fate_told = if is_branch_of(branch, &s.run_id) {
            format!(
                "and, once its worktree is removed, moves {branch} back to {head}, without what the round committed. \
                 To keep that, first give it"
            )
        } else {
            format!(
                "and leaves {branch}, which the run did not make, where it is, with what the round committed. A later \
                 fix round may still move it; to keep what it has, first give that"
            )
        };
        format!(
            "Unless the pull request is open at {head} again, resuming the run drops the fix round {branch_fate_told} \
             a branch of its own, with `git branch <name> {}` in {}.",
            shlex_quote(branch),
            s.work_dir()
        )
    }

    /// What push(host, base, branch) gives, a scan of the run's branch, or its push, of the commits it has beyond base:
    /// at publish the run's base, in a fix round of the watch the head the round started from. A secret found becomes
    /// the error that ends the run, still in its phase: the commit holding the secret is already on the local branch,
    /// so fixing the working tree is not enough, and the error says how to rewrite it before a resume (after_a_leak).
    fn rewrite_on_leak<T>(
        &self,
        base: &str,
        push: impl FnOnce(&dyn Host, &str, &str) -> Result<T, PushError>,
    ) -> Result<T, OrchestratorError> {
        let s = &self.state;
        let Some(branch) = &s.branch else {
            return Err(OrchestratorError(format!("a push in phase {} before the run has a branch", s.phase)));
        };
        match push(self.host, base, branch) {
            Ok(done) => Ok(done),
            Err(PushError::Failed(e) | PushError::ByGit(e)) => Err(e),
            Err(PushError::Leaks(leaks)) => Err(OrchestratorError(self.after_a_leak(&leaks, base, branch))),
        }
    }

    /// The error of a run whose branch holds leaks: what was found, and what to do before a resume. For a commit above
    /// base that is a rewrite of the run's own commits, for a fix round an amend of its one. A commit base reaches is
    /// in none of those, so a rewrite of them leaves it: the run's commits have to go on another one, or it to origin.
    /// For a fix round it means that the pull request's branch no longer has base, whatever else was found: a resume
    /// drops such a round (take_up_left_round), so nothing done to its commit gets that pushed. What becomes of branch
    /// then is end_fix_round's.
    fn after_a_leak(&self, leaks: &LeaksFound, base: &str, branch: &str) -> String {
        let (s, wd) = (&self.state, self.state.work_dir());
        // One that git cannot place is told of as the run's own, as most are, rather than lose what was found.
        let is_below = |commit: &&str| self.host.is_ancestor(wd, commit, base).unwrap_or(false);
        let commits: BTreeSet<&str> = leaks.leaks.iter().map(|leak| leak.commit.as_str()).collect();
        let (below, own): (Vec<&str>, Vec<&str>) = commits.into_iter().partition(is_below);
        let quoted = shlex_quote(branch);
        let mut told = leaks.to_string();
        if s.phase == WATCH && !below.is_empty() {
            told += &format!(
                "\nThe fix round started on {base}, whose history has {}, and no branch or tag of {REMOTE}'s that the \
                 scan knew of has that any more: the pull request's branch was rewritten or deleted since. Revoke the \
                 secret. {}",
                below.join(", "),
                self.what_a_resume_drops(base, branch)
            );
            return told;
        }
        if !own.is_empty() {
            // A fix round makes one commit on base, for a conflict a merge, which a reset would undo, so that the
            // resume would merge again onto the staged resolution; amending it keeps the merge.
            told += &if s.phase == WATCH {
                format!(
                    "\nThat commit is on {branch} in {wd} and not on {REMOTE}. Remove the secret from the files there, \
                     amend the fix round's commit with `git commit --amend --all --no-edit`, and resume the run: it \
                     stays in phase {WATCH} and pushes again."
                )
            } else {
                format!(
                    "\nThose commits are on {branch} in {wd} and not on {REMOTE}. Rewrite them without the secret, for \
                     example with `git reset --soft {base}` there, remove it from the files, and resume the run: it \
                     stays in phase {} and commits again.",
                    s.phase
                )
            };
        }
        if !below.is_empty() {
            told += &format!(
                "\nThe run's own commits are made on top of {}, so rewriting them does not take the secret out of it, \
                 and no branch or tag of {REMOTE}'s that the scan knew of has it. Revoke the secret. Then either put \
                 the run's commits on a commit of {REMOTE}'s without it, with `git rebase --onto <commit> {base} \
                 {quoted}` in {wd}, or push it to a branch of {REMOTE}'s yourself, and resume the run: it stays in \
                 phase {} and pushes again.",
                below.join(", "),
                s.phase
            );
        }
        told
    }

    /// Once origin has the change (RunState::published): check the base branch out again, or leave the run's worktree
    /// (leave_worktree).
    ///
    /// The base branch leaves the checkout where the human had it, so the next run branches from there too. publish has
    /// committed every change in the worktree, so git refuses to remove it only if someone changed it since. The run's
    /// branch stays either way.
    fn leave_work_dir(&self) -> Result<(), OrchestratorError> {
        let s = &self.state;
        if s.worktree.is_none() {
            let base_branch = self.base_branch()?;
            return self.host.git(&s.cwd, &["switch", "--quiet", &base_branch]).map(drop);
        }
        self.leave_worktree();
        Ok(())
    }

    /// Be done with the worktree the run saved, if it is still there: stop a setup job left running in it, and remove
    /// it if it is the run's own (run_worktree), without force, which git refuses for one with untracked or modified
    /// files. What became of it is logged; a failure is only logged too, and leaves it there. Whether none stays.
    fn leave_worktree(&self) -> bool {
        let s = &self.state;
        let removed = match run_worktree(self.host, &s.cwd, s) {
            Ok(RunWorktree::None | RunWorktree::Gone) => return true,
            Ok(RunWorktree::Other { path, why }) => {
                self.human.log(&format!("kept worktree {path} ({why})"));
                if let Err(e) = host_job::stop_left(self.host, &s.setup_dir()) {
                    self.human.log(&format!("could not stop the setup left running in worktree {path}: {e}"));
                }
                return false;
            }
            // The setup first: one a dead orchestrator left there would go on writing.
            Ok(RunWorktree::Own(path)) => host_job::stop_left(self.host, &s.setup_dir())
                .and_then(|_| self.host.remove_worktree(&s.cwd, &path, false))
                .map(|()| path),
            Err(e) => Err(e),
        };
        match &removed {
            Ok(path) => self.human.log(&format!("removed worktree {path}")),
            Err(e) => {
                let worktree = s.worktree.as_deref().unwrap_or_default();
                self.human.log(&format!("could not remove worktree {worktree}: {e}"));
            }
        }
        removed.is_ok()
    }

    /// The step's last file of round n, or "" for no step or no file.
    fn last_text(&self, step: Option<&Step>, n: u32) -> Result<String, OrchestratorError> {
        let Some(step) = step else { return Ok(String::new()) };
        let s = &self.state;
        Ok(self.host.read(&step.last_path(&s.dir(), n, s.quality_round))?.unwrap_or_default())
    }

    /// Each verdict step that judged round n, with the text of its file of the round, in step order; empty for a
    /// workflow without a verdict step. Errors: a file cannot be read.
    fn round_reviews(&self, n: u32) -> Result<Vec<(&Step, String)>, OrchestratorError> {
        let mut reviews = vec![];
        let dir = self.state.dir();
        for (step, path) in self.pipeline.verdict_files(&dir, n) {
            if let Some(text) = self.host.read(&path)? {
                reviews.push((step, text));
            }
        }
        Ok(reviews)
    }

    /// What the quality gate said of round n's change, the run's final one: round n's last quality file, or for an
    /// unjudged change (unjudged) the run's last one from any round.
    fn gate_evidence(&self, n: u32) -> Result<GateEvidence, OrchestratorError> {
        let s = &self.state;
        let view = self.view();
        let last = view.last_quality(n)?;
        let unjudged = view.unjudged(last.as_ref());
        if last.is_some() || !unjudged {
            let last = last.map(|(quality_round, text)| QualityFile { round: n, quality_round, text });
            return Ok(GateEvidence { last, unjudged });
        }
        // Round n has none, and quality_round no longer says how far an earlier round got: its quality files are
        // numbered from 1 without gaps, so its last is the one before the first missing.
        for m in (1..n).rev() {
            let mut found = None;
            let mut q = 1;
            while let Some(text) = self.host.read(&s.quality_path(m, q))? {
                found = Some(QualityFile { round: m, quality_round: q, text });
                q += 1;
            }
            if found.is_some() {
                return Ok(GateEvidence { last: found, unjudged: true });
            }
        }
        Ok(GateEvidence { last: None, unjudged: true })
    }

    /// Write state.json, unless another orchestrator has taken the run over since this one claimed it, as
    /// RunOwner::save does.
    fn save(&mut self) -> Outcome<()> {
        self.owner.save(&mut self.state)?;
        self.last_write = self.clocks.monotonic();
        Ok(())
    }

    /// Keep state.json fresh while a turn runs, so the run does not look stale: save it once HEARTBEAT_SECONDS have
    /// passed since the last write. Also where a wait meets the Ctrl-C.
    fn heartbeat(&mut self) -> Outcome<()> {
        self.check_interrupt()?;
        if self.clocks.monotonic() - self.last_write < HEARTBEAT_SECONDS as f64 {
            return Ok(());
        }
        match self.save() {
            // A save the Ctrl-C failed is the Ctrl-C.
            Err(Stopped::Failed(e)) if !self.interrupt.is_raised() => {
                // A run looks stale only after several missed beats, so one failure costs nothing; the next try comes
                // a full interval later rather than on every poll.
                self.human.log(&format!("heartbeat failed: {e}"));
                self.last_write = self.clocks.monotonic();
                Ok(())
            }
            other => other,
        }
    }

    /// The job a start gave. Errors: the start's; that the job may run on is logged too, since at a Ctrl-C the run ends
    /// as interrupted, without the error that says it.
    fn started<T>(&self, start: Result<T, StartError>) -> Outcome<T> {
        start.map_err(|e| {
            if let StartError::MayRunOn { unstopped, .. } = &e {
                self.human.log(unstopped);
            }
            OrchestratorError::from(e).into()
        })
    }

    /// What the job named what, running on the host, came to: ask's answer, asked every `every` seconds until it gives
    /// one, the heartbeat kept meanwhile. None when deadline, a monotonic time, passed first. A wait that ends without
    /// an answer has the job stopped by stop, whose failure is only logged.
    ///
    /// Errors: ask's, at once; saving fails; a takeover or the Ctrl-C.
    fn await_job<T>(
        &mut self,
        what: &str,
        (every, deadline): (u64, f64),
        ask: impl Fn(&dyn Host) -> Result<Option<T>, OrchestratorError>,
        stop: impl Fn(&dyn Host) -> Result<(), OrchestratorError>,
    ) -> Outcome<Option<T>> {
        let host = self.host;
        let waited = loop {
            match ask(host) {
                Ok(None) => {}
                Ok(answer) => return Ok(answer),
                Err(e) => break Err(e.into()),
            }
            if self.clocks.monotonic() >= deadline {
                break Ok(None);
            }
            if let Err(stop) = self.heartbeat().and_then(|()| self.pause(every)) {
                break Err(stop);
            }
        };
        // Run as a finally block, so that a Ctrl-C still pending lets the stop start.
        if let Err(e) = self.interrupt.finally(|| stop(host)) {
            self.human.log(&format!("could not stop {what}: {e}"));
        }
        waited
    }

    /// Sleep that many seconds, unless the human has asked the run to stop, before or meanwhile.
    fn pause(&self, seconds: u64) -> Outcome<()> {
        self.check_interrupt()?;
        self.clocks.sleep(seconds as f64);
        self.check_interrupt()
    }

    fn check_interrupt(&self) -> Outcome<()> {
        if self.interrupt.is_raised() {
            return Err(Stopped::Interrupted);
        }
        Ok(())
    }
}

/// Which of the steps of a done run's ending Workflow::end_done_run takes: all of them for a run that has just
/// finished its last phase (WHOLE), those a stop after it was saved as done left undone for a resumed one
/// (Workflow::ending_left).
struct Ending {
    /// Give each agent turn its tokens (Workflow::count_tokens).
    count_tokens: bool,
    /// Write summary.md.
    write_summary: bool,
    /// Write metrics.json.
    write_metrics: bool,
    /// Release the run this orchestrator owns, then tell the human the run finished and close a published run's
    /// workspace.
    release: bool,
}

impl Ending {
    const WHOLE: Ending = Ending { count_tokens: true, write_summary: true, write_metrics: true, release: true };
}
