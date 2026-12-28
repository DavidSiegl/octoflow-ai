//! The agent backend: where a run's role agents run and how the run reaches them, behind one interface, so that the
//! workflow, `close` and serve name roles and runs, never a backend's own terms. [`Agents`] is what a run's
//! orchestrator drives its agents through; [`RunPlaces`] is what anything else does to a run's agents from its saved
//! state; the human is told through crate::human. herdr is the one backend so far: every `crate::herdr::Herdr` is an `Agents`, and
//! every `crate::herdr::Workspaces` a `RunPlaces` (crate::herdr::agents).
//!
//! A backend keeps what it needs in the run's state (RunState), in fields only it writes; for herdr those are
//! `herdr_server`, `workspace_id`, `root_pane`, and each AgentRecord's `name` and `pane`. Two readers outside the
//! backend remain: list and show print `workspace_id` and `pane` (crate::cli::listing), and serve reaches a run's
//! agents through `herdr_server`, its AgentConsole being herdr's own (crate::serve::runs).
//!
//! Every method's AgentError is Failed when the backend cannot be reached or fails, unless its comment says when it
//! is Refused.

use std::fmt;

use crate::error::OrchestratorError;
use crate::harness::{Usage, UsageLimit};
use crate::host::Host;
use crate::human::Human;
use crate::state::{AgentRecord, Backend, RunState, UnofferedModel};

/// Why a backend did not do what it was asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentError {
    /// The backend answered and refused, as herdr does with an error code of its own (an agent or session it does not
    /// have, say), so that another request, such as a fresh session in place of a resumed one, may still succeed.
    Refused(OrchestratorError),
    /// The backend could not be asked, or what was asked could not be put to it.
    Failed(OrchestratorError),
}

impl fmt::Display for AgentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AgentError::Refused(e) | AgentError::Failed(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for AgentError {}

impl From<AgentError> for OrchestratorError {
    fn from(e: AgentError) -> OrchestratorError {
        match e {
            AgentError::Refused(e) | AgentError::Failed(e) => e,
        }
    }
}

impl From<OrchestratorError> for AgentError {
    fn from(e: OrchestratorError) -> AgentError {
        AgentError::Failed(e)
    }
}

/// What a role's agent is doing, as its backend sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    /// Working on a prompt.
    Working,
    /// Waiting on the human: a question, a permission, a dialog.
    Blocked,
    /// Doing nothing: done with its last prompt, or not yet given one.
    Idle,
    /// Something else the backend reports, which counts neither as working nor as idle.
    Unknown,
}

/// Why a run waits on the human's message to a role's agent that is idle in its turn (Agents::await_human).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// The human-paced step's agent asks the human its questions.
    Interview,
    /// The agent wrote a BLOCKED report, and waits for the human's answer.
    Blocked,
    /// The agent went idle without writing its handoff file, for STALL_SECONDS, or while it reports a wait on
    /// something outside the run (workflow::turn::waiting_path).
    Idle,
}

impl Waiting {
    /// Its name in an ACP run's journal (`waiting`'s `why`).
    pub fn name(self) -> &'static str {
        match self {
            Waiting::Interview => "interview",
            Waiting::Blocked => "blocked",
            Waiting::Idle => "idle",
        }
    }
}

/// A role's agent that is running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    /// What it was doing when the backend was asked.
    pub activity: Activity,
    /// The id of the harness's session it runs in; None while the backend does not know it.
    pub session: Option<String>,
}

/// How a role's agent stands to a usage limit (Agents::usage_limit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitStanding {
    /// No limit holds it: it stopped at none, or has worked since the last one.
    Clear,
    /// Not known yet: its harness may still be recording the limit it just stopped at; or it was prompted after one and
    /// has not got to work since; or it is not idle, and its backend cannot tell whether it has. The first lasts
    /// seconds, with the agent idle; the second as long as the agent neither works nor stops, into its next turn if its
    /// last one ended at the limit; the third until the agent stops, whether or not a limit ever held it.
    Unsettled,
    /// It stopped at this limit answering its last prompt.
    Reached(UsageLimit),
}

/// How a role's agent is to start (Agents::start).
#[derive(Clone, Copy, Debug)]
pub struct AgentLaunch<'l> {
    /// The role's label, as the human sees it.
    pub label: &'l str,
    /// The harness it runs in, one of crate::harness::HARNESS_NAMES.
    pub harness: &'l str,
    /// The run's --permission-mode, in Claude Code's names; None (or empty) for the harness's own default.
    pub permission_mode: Option<&'l str>,
    /// The model; None (or empty) for the harness's own.
    pub model: Option<&'l str>,
    /// The harness's session to resume; None (or empty) for a new one.
    pub session: Option<&'l str>,
    /// A directory outside its working directory that it may write to; None for none.
    pub extra_dir: Option<&'l str>,
}

/// How a role's agent came out of Agents::start. It may still exit at once, which Agents::find tells.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    /// Whether it is asking the human something before it takes a prompt, such as Claude Code whether to trust a
    /// folder it has not run in (Agents::wait_ready).
    pub asking: bool,
    /// What of the launch it started without, each as a sentence about its harness for the log: a permission mode the
    /// harness has no equivalent of, a model it cannot be given.
    pub unpassed: Vec<String>,
    /// What the harness's session said of the launch's model.
    pub model_said: LaunchedModel,
}

/// What a harness's session said of the model an agent was launched on (Started::model_said).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchedModel {
    /// It runs on the launch's model, or the launch named none.
    Given,
    /// It did not offer the launch's model, and the agent runs on another.
    Unoffered(UnofferedModel),
    /// It names no models, as the answer to a reopened session may not, so which one the agent runs on is not known.
    Unknown,
}

/// A run's agents as the orchestrator that drives the run reaches them: their place, starting them, prompting them,
/// and watching them. Every method takes the run's state and the role, never a backend's own names, and changes only
/// the backend's fields of the state (see the module); saving the state is the caller's.
pub trait Agents: RunPlaces {
    /// Record in a new run, with its first state, where its agents will run (herdr: the server it reaches); a resume
    /// leaves that to Agents::open.
    fn bind(&self, run: &mut RunState);

    /// Have a place for the run's agents: the one run saved, when it is still there and this backend can reach it,
    /// else a new one, every agent's place in the old one forgotten, and run records where the place is (herdr: the
    /// run's workspace and its server). Tells human which, in a log line. Returns whether run changed, to be saved.
    /// Errors: run's agents run in another backend (RunState::backend); the backend cannot tell whether the saved place
    /// is there, or cannot open a new one.
    fn open(&self, run: &mut RunState, human: &dyn Human) -> Result<bool, AgentError>;

    /// RunPlaces::end for the orchestrator, once the run is over: a failure is only logged to human, in the
    /// backend's words, since it leaves clutter and nothing the run needs.
    fn close(&self, run: &RunState, human: &dyn Human);

    /// Close the place of a run that is failing, when it has one still, as close does, unless this orchestrator itself
    /// runs in it, as a resume typed in the run's herdr workspace does: closing it would end the orchestrator before it
    /// said why the run failed. Returns the place left open for that, in the backend's words ("herdr workspace w1"),
    /// which human is told in a log line too; None otherwise.
    fn close_unless_inside(&self, run: &RunState, human: &dyn Human) -> Option<String>;

    /// End the run's agents where they run, for the run to go on in another place or in none: close their place, as
    /// close does, unless this orchestrator itself runs in it. Then the place stays open, which human is told in a log
    /// line, only the agents in it end, and run forgets it, so that open has a new one and no later close ends the
    /// orchestrator. run may have changed whatever is returned, and is the caller's to save.
    ///
    /// Errors: an agent of a place left open, now or by an earlier call, still runs, as one that itself runs this
    /// orchestrator does: the run must start no turn, which that agent would be given in the old place, until it has
    /// exited. The backend cannot tell whether an agent runs, or whether the orchestrator is in the run's place; run is
    /// then unchanged in the latter case. A place that could not be closed is only logged, as close's.
    fn vacate(&self, run: &mut RunState, human: &dyn Human) -> Result<(), AgentError>;

    /// The record of the role's next agent, which the caller fills in and saves before Agents::start starts it: in
    /// harness, and placed where it will run (herdr: its name and pane, the role's old pane if it survives, else a new
    /// one laid out by order; ACP: nowhere, its role's journal opened, so that the saved record never lists an agent
    /// whose conversation the app cannot read). order is the run's roles in the order the human sees them, role among
    /// them. Errors: no place for it is left; the backend fails.
    fn next_record(
        &self,
        run: &RunState,
        role: &str,
        order: &[String],
        harness: &str,
    ) -> Result<AgentRecord, AgentError>;

    /// Start the role's agent, whose record (Agents::next_record's) run already holds, as launch says. Returns once it
    /// has started, before any prompt. Errors: Refused when the backend will not start it as asked, as with a session
    /// it cannot resume.
    fn start(&self, run: &RunState, role: &str, launch: &AgentLaunch) -> Result<Started, AgentError>;

    /// Wait at most seconds for the role's agent to stop waiting on the human (Started::asking, Activity::Blocked), as
    /// the human answers; true once it has, or has exited, false when the time runs out first.
    fn wait_ready(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError>;

    /// The role's agent as it runs now; None when it has exited, or the role has none.
    fn find(&self, run: &RunState, role: &str) -> Result<Option<Seen>, AgentError>;

    /// How the role's agent, whose activity find has just given, stands to its usage limit now. host is where the
    /// harness keeps its session log. ACP: Claude's and Codex's limits; a log that cannot be read is logged, and leaves
    /// the limit's reset unknown; an agent whose error proves to be no usage limit after all is found exited from then
    /// on, as after any other error (find). herdr: Claude's limits, by its session log alone, which is read only while
    /// the agent is idle; without one that can be read, the agent is Clear, and nothing is logged. Errors: the
    /// backend fails.
    fn usage_limit(
        &self,
        run: &RunState,
        host: &dyn Host,
        role: &str,
        activity: Activity,
    ) -> Result<LimitStanding, AgentError>;

    /// Send the role's agent text as a prompt, without waiting for it to be taken; false when the backend finds that it
    /// has exited. Errors: Failed for text the backend cannot send (herdr: one that starts like a long option).
    fn prompt(&self, run: &RunState, role: &str, text: &str) -> Result<bool, AgentError>;

    /// Wait at most seconds for the role's agent to take the prompt just sent; false when the time runs out, or it
    /// has exited, first.
    fn wait_taken(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError>;

    /// Bring the role's agent before the human (herdr: focus its pane).
    fn show(&self, run: &RunState, role: &str) -> Result<(), AgentError>;

    /// Let the human's message reach the role's agent, which is idle in its turn while the run waits on the human for
    /// the reason why, until the agent's next prompt (ACP: the socket's `message` sends it as that prompt; herdr:
    /// nothing to do, the human types into its pane). Called on every look at an agent that still waits; a backend
    /// does it once until the next prompt.
    fn await_human(&self, run: &RunState, role: &str, why: Waiting);

    /// End what await_human let, as the role's turn is over: the run no longer waits on the human's message to the
    /// role's agent, until the next await_human (ACP: journaled `wait_ended`, and the socket's `message` refused;
    /// herdr: nothing to do). Nothing happens when the run does not wait on it.
    fn end_human_wait(&self, run: &RunState, role: &str);

    /// Where the human finds the role's agent, as a message names it (herdr: `pane w1:p2`).
    fn whereabouts(&self, run: &RunState, role: &str) -> String;

    /// Let what the agents are still doing end and be recorded, once the run's turns are over, before their tokens
    /// are counted; the agents run on. ACP: an agent's usage is recorded only when it answers a prompt, which can come
    /// after the turn's file, so each prompt still pending is given a bounded time to be answered, then cancelled and
    /// given that time again; once the run's Ctrl-C is raised, cancelled at once and given a shorter time. herdr:
    /// nothing to do, the harnesses' session logs hold the usage.
    fn settle(&self, run: &RunState);

    /// Cancel what the agents are doing, once the run stops short of done, at a Ctrl-C or a failure (after its last
    /// turn too, as in publishing), before its release; the agents run on, for the run's end to kill or keep. ACP: each
    /// prompt still pending is cancelled at once, and the agents get the short time a settle at a Ctrl-C gives them to
    /// answer, so that the usage the answer carries is recorded. herdr: nothing to do, as for settle.
    fn cancel(&self, run: &RunState);

    /// The token usage the run recorded for session, a non-empty session id of harness kind, oldest first, read
    /// through host: herdr's from the harness's session log (Host::session_log), ACP's from the usage its agents
    /// answered prompts with. None where none is recorded: in herdr, a kind that is no harness or whose log the engine
    /// reads no usage from (Harness::logs_usage), or no such log; an ACP session no answer of carried a usage. A
    /// herdr session log that holds no usage gives an empty list, whose turns count zero tokens rather than unknown
    /// (crate::summary::turn_tokens). ACP reads one record for every harness and ignores kind. Errors: the record
    /// cannot be read.
    fn session_usage(
        &self,
        run: &RunState,
        host: &dyn Host,
        kind: &str,
        session: &str,
    ) -> Result<Option<Vec<Usage>>, OrchestratorError>;

    /// How many of the seconds from `from` to `to` (seconds since the epoch) the role's agent waited for the human's
    /// answer to a permission it asked for: None where the backend records no such waits (herdr), 0 for a role it has
    /// no record of. ACP: as crate::acp::waited_seconds measures them. Errors: the record of the waits cannot be read.
    fn waited_seconds(&self, run: &RunState, role: &str, from: i64, to: i64) -> Result<Option<i64>, OrchestratorError>;
}

/// A run's agents as anything but its orchestrator reaches them, from the run's saved state: close, and serve's.
pub trait RunPlaces {
    /// The run's place, as a message names it (herdr: `workspace w1`), when it is still there; None when the run never
    /// had one, or it is gone.
    fn place(&self, run: &RunState) -> Result<Option<String>, AgentError>;

    /// Close the run's place, with any agent still in it; nothing to do when the run never had one.
    fn end(&self, run: &RunState) -> Result<(), AgentError>;
}

/// The places of runs of either backend: each run's told and closed by the backend it saved (RunState::backend), so
/// that neither is asked about the other's runs.
pub struct EitherBackend<'a> {
    /// A herdr run's (crate::herdr).
    pub herdr: &'a dyn RunPlaces,
    /// An ACP run's (crate::acp::LeftoverGroups, once its orchestrator is gone).
    pub acp: &'a dyn RunPlaces,
}

impl EitherBackend<'_> {
    /// The places of run's backend.
    fn of(&self, run: &RunState) -> &dyn RunPlaces {
        match run.backend {
            Backend::Herdr => self.herdr,
            Backend::Acp => self.acp,
        }
    }
}

impl RunPlaces for EitherBackend<'_> {
    fn place(&self, run: &RunState) -> Result<Option<String>, AgentError> {
        self.of(run).place(run)
    }

    fn end(&self, run: &RunState) -> Result<(), AgentError> {
        self.of(run).end(run)
    }
}
