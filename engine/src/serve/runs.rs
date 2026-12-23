//! What serve gives of a project's runs: the run records `list --json` prints, each run's files and their text, and
//! the events that tell a stream's client what changed; the runs it starts and resumes, detached, their agents over
//! ACP; and the agents of its runs in herdr, read and typed into through herdr, in the herdr server their run saved.
//! Every path a client names is checked before anything is read, and an agent is named only by its run and role, never
//! by its herdr name.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use super::attachments;
use super::changes::{saved_rounds, Diff, RunChange, Source};
use super::pr_states::PrStates;
use super::start::{RunRequest, StartWait, Started};
use super::{Reached, SweepConnect, SweepReached};
use crate::acp;
use crate::acp::LeftoverGroups;
use crate::agents::{EitherBackend, RunPlaces, Waiting};
use crate::cli::close::{close_all, stop_running, RunClosed, RunStopped};
use crate::cli::forget::{forget_all, RunForgotten};
use crate::cli::listing::{run_record, RoleAsks, RunRecord, Settled, WaitReason};
use crate::cli::resume_check::resumable;
use crate::cli::sweep::{Sweep, Sweeper};
use crate::cli::START_LOG;
use crate::error::OrchestratorError;
use crate::herdr::{AgentAddress, AgentConsole, HerdrError};
use crate::host::{spawn_detached, Detached};
use crate::host::{Host, RunFile, RunFileText, RunScope};
use crate::interrupt::Interrupt;
use crate::json::{object, Object};
use crate::local_gate::SetUpFile;
use crate::paths::file_name;
use crate::runs::{local_host, pid_alive, pid_started, Condition, Health, ThisMachine};
use crate::serve::FINISHED_RUN_WRITES;
use crate::state::{run_dir, Backend, RunState, SavedRun};
use serde_json::Value;

/// Why serve did not give what a client asked of a run: the variants say which.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunReadError {
    /// A run id or file name that is not one plain name in the run directory (plain_name), or that names
    /// state.json; nothing was read. serve answers it with 403.
    Refused(String),
    /// There is no such run, or no agent of the role in it, or the agent has exited. serve answers it with 404.
    Missing(String),
    /// What was asked cannot be had of the run, or the project, as it is: its journal is from another version of
    /// octoflow, or it is not a run the project resumes (ProjectRuns::resume). serve answers it with 409.
    Conflict(String),
    /// The project could not be read, or herdr failed.
    Failed(OrchestratorError),
}

impl fmt::Display for RunReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RunReadError::Refused(why) | RunReadError::Missing(why) | RunReadError::Conflict(why) => f.write_str(why),
            RunReadError::Failed(e) => e.fmt(f),
        }
    }
}

impl From<OrchestratorError> for RunReadError {
    fn from(e: OrchestratorError) -> RunReadError {
        RunReadError::Failed(e)
    }
}

/// name, if it names an entry of a directory itself (crate::paths::plain_name). Errors: RunReadError::Refused
/// otherwise, with paths::plain_name's message.
pub fn plain_name(name: &str) -> Result<&str, RunReadError> {
    crate::paths::plain_name(name).map_err(|e| RunReadError::Refused(e.0))
}

/// What a client types into a run's agent (ProjectRuns::type_into).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgentInput {
    /// Text to submit, as a prompt is.
    Text(String),
    /// Keys to press, in order, as herdr names them (AgentConsole::send_keys).
    Keys(Vec<String>),
}

/// One project's runs, their files and their agents, as serve's endpoints give them.
pub struct ProjectRuns {
    /// Reaches the project; its commands are stopped when the server stops.
    host: Arc<dyn Host + Send + Sync>,
    /// Reaches the project's herdr runs' agents, each in the herdr server its run saved.
    console: Arc<dyn AgentConsole>,
    /// What each of its sweeps reaches it by (Reached::sweep).
    sweep: Arc<SweepConnect>,
    /// The project's absolute directory, where a run serve starts starts.
    cwd: String,
    /// Whether cwd is kept apart from its checkout's project (Reached::apart).
    apart: bool,
    /// The --cwd flag as the client gave it (target_args), for the records' resume commands.
    target: Vec<String>,
    /// Whether a process of an id runs on this machine, as RunState::health asks it: crate::runs::pid_alive, but in
    /// tests.
    pid_alive: Arc<dyn Fn(i64) -> bool + Send + Sync>,
    /// Held through each forget sweep, so that this serve's sweeps of the project run one after the other: a run that
    /// two of its requests list at once (a double submit) is forgotten by the first, and the second finds it gone.
    /// Another process's sweep is refused instead (crate::cli::forget::forget_all's lock).
    forgetting: Mutex<()>,
    /// Held through each resume, from its check that the run is resumable until the run is taken up or the wait for
    /// it ends, so that a second resume of the run (two windows, a click again) finds it taken up and is refused. By
    /// run id, each resume whose wait ended with the run neither taken up nor the resume exited (a 202), which may yet
    /// take the run up: a resume of the run is refused until it has done one or the other. An entry goes only when a
    /// resume of its run finds it done, so one whose run is not resumed again stays until serve ends.
    resuming: Mutex<HashMap<String, StillStarting>>,
    /// By run id, what ProjectRuns::asks last read of a running "acp" run, while every journal of it read; an entry
    /// goes when a call finds the run not running, so a run forgotten while running keeps its entry until serve ends.
    asks_read: Mutex<HashMap<String, AsksRead>>,
    /// By run id and source, the change ProjectRuns::changes last gave of the run, whose files change_diff diffs: the
    /// files the app lists, without the work dir snapshotted again for each one. An entry stays until serve ends.
    changes_read: Mutex<HashMap<(String, Source), RunChange>>,
    /// The project's pull requests' states, as pr_states last looked them up.
    pr_states: PrStates,
}

/// A resume ProjectRuns::resume started whose wait ended before it took the run up or exited.
struct StillStarting {
    /// The resume's process.
    process: Detached,
    /// The run's state.json before the resume started; a state.json other than this one means it took the run up.
    before: Option<String>,
}

/// What ProjectRuns::asks read of a run, and the journals it read it from.
struct AsksRead {
    /// By path, in the order the run's files listed them, the mtime and size of each of its agents' journals then:
    /// while a listing gives the same, no journal was appended to, so told still holds.
    journals: Vec<(String, i64, u64)>,
    told: Told,
}

/// What a run's journals tell of what its agents ask (ProjectRuns::asks).
#[derive(Clone, Default)]
struct Told {
    /// What the run's agents asked, as RunRecord::asks.
    asks: Vec<RoleAsks>,
    /// The roles, of the run's agents, whose journal is missing, could not be read or is from another version of
    /// octoflow: what they ask is unknown, not nothing. Empty for a run asks reads no journals of.
    untold: Vec<String>,
}

impl ProjectRuns {
    /// The project reached; target is as the field says.
    pub fn new(reached: Reached, target: Vec<String>) -> ProjectRuns {
        let Reached { host, dir, apart, console, sweep } = reached;
        let pid_alive = Arc::new(pid_alive);
        ProjectRuns {
            host,
            console,
            sweep,
            cwd: dir,
            apart,
            target,
            pid_alive,
            forgetting: Mutex::new(()),
            resuming: Mutex::default(),
            asks_read: Mutex::default(),
            changes_read: Mutex::default(),
            pr_states: PrStates::default(),
        }
    }

    /// As new, a run's owner on this machine taken to be alive by pid_alive instead.
    #[cfg(test)]
    pub(crate) fn with_pid_alive(self, pid_alive: impl Fn(i64) -> bool + Send + Sync + 'static) -> ProjectRuns {
        ProjectRuns { pid_alive: Arc::new(pid_alive), ..self }
    }

    /// Set the project up for the local quality gate, as crate::local_gate::set_up does without a pin.
    pub fn set_up_gate(&self) -> Result<Vec<SetUpFile>, OrchestratorError> {
        crate::local_gate::set_up(&*self.host, &self.cwd, None)
    }

    /// Why the project's machine cannot run the local quality gate, in the words a gated run there fails with; None
    /// when it can (crate::local_gate::machine_problem, which makes the gate's cache directory). Errors: that cannot
    /// be found out.
    pub fn gate_problem(&self) -> Result<Option<String>, OrchestratorError> {
        crate::local_gate::machine_problem(&*self.host)
    }

    /// Close the project's runs that sweep names, as crate::cli::close::close_all does, of those records shows
    /// (RunScope::Inside), and give each run's outcome; the lines close prints are dropped, as the outcomes hold what
    /// they say. A run still running, the desktop app's (crate::state::Backend::Acp) too, is skipped, not stopped; a
    /// desktop app's run's leftover agents, not herdr, are its place (crate::acp::LeftoverGroups). A raised stopping
    /// starts no further run. Errors: as close_all's.
    pub fn close_all(
        &self,
        sweep: Sweep<RunClosed>,
        stopping: &Interrupt,
    ) -> Result<Vec<RunClosed>, OrchestratorError> {
        self.sweeping(stopping, |sweeper, herdr| {
            let places = EitherBackend { herdr, acp: &LeftoverGroups };
            close_all(sweeper, &places, &self.cwd, sweep)
        })
    }

    /// Stop each of the project's desktop app runs (crate::state::Backend::Acp) still running, of those records shows
    /// (RunScope::Inside), or with only Some, that run alone, through its socket, and wait for each to be released as
    /// interrupted, as crate::cli::close::stop_running does; with dry_run, only say which runs it would stop. Gives
    /// each run, in run id order, with why it could not be stopped, if it could not: [] for an only that is no longer
    /// running, as it ended before it was told.
    ///
    /// Errors: Refused for an only that is not a plain name; Missing for no such run; Conflict for an only whose state
    /// cannot be read, or that runs in herdr, which its human stops in its pane; Failed for runs that cannot be read.
    pub fn stop(
        &self,
        only: Option<&str>,
        dry_run: bool,
        stopping: &Interrupt,
    ) -> Result<Vec<RunStopped>, RunReadError> {
        if let Some(run_id) = only {
            plain_name(run_id)?;
            app_run(&self.saved_runs()?, run_id, "stop it in its pane")?;
        }
        Ok(self.sweeping(stopping, |sweeper, _| stop_running(sweeper, &self.cwd, only, dry_run))?)
    }

    /// What f gives, given what close and forget talk to in this project for serve, and the project's herdr runs'
    /// places: the runs records shows, the app's runs among them, their lines dropped, under an Interrupt of the
    /// sweep's own that stopping's raise, at the server's stop, raises (Reached::sweep says why).
    fn sweeping<T>(&self, stopping: &Interrupt, f: impl FnOnce(&Sweeper, &dyn RunPlaces) -> T) -> T {
        let own = stopping.child();
        let SweepReached { host, places } = (self.sweep)(&own);
        let here = local_host();
        let sweeper = Sweeper {
            host: &*host,
            interrupt: &own,
            machine: ThisMachine::new(&here, &*self.pid_alive, &pid_started),
            stdout: &|_| {},
            scope: RunScope::Inside,
            acp: true,
        };
        f(&sweeper, &*places)
    }

    /// Forget the project's closed runs that sweep names, as crate::cli::forget::forget_all does, of those records
    /// shows (RunScope::Inside), and give each run's outcome; the lines forget prints are dropped, as the outcomes hold
    /// what they say. A sweep waits for one of the project's already under way here to end, and is refused while
    /// another process's runs (forget_all's lock). A raised stopping starts no further run. Errors: as forget_all's.
    pub fn forget_all(
        &self,
        sweep: Sweep<String>,
        stopping: &Interrupt,
    ) -> Result<Vec<RunForgotten>, OrchestratorError> {
        // A sweep that panicked left nothing half-done that the next could trip on: each run is read at its turn.
        let _one_at_a_time = self.forgetting.lock().unwrap_or_else(PoisonError::into_inner);
        self.sweeping(stopping, |sweeper, _| forget_all(sweeper, &self.cwd, sweep))
    }

    /// Whether the project is kept apart from its checkout's, as Reached::apart says.
    pub fn apart(&self) -> bool {
        self.apart
    }

    /// The project's absolute directory, as find_project gives it.
    pub fn cwd(&self) -> &str {
        &self.cwd
    }

    /// Each run's record, as `list --json` prints them (run_record, this machine being the one serve runs on) with
    /// what its agents ask (RunRecord::asks, which ProjectRuns::asks gives), of the runs whose state.json stays inside
    /// their run directory, and that inside the runs directory (Host::run_states_inside): another is no run to serve.
    /// Errors: the runs cannot be read.
    pub fn records(&self) -> Result<Vec<RunRecord>, OrchestratorError> {
        let here = local_host();
        let machine = ThisMachine::new(&here, &*self.pid_alive, &pid_started);
        Ok(self.saved_runs()?.iter().map(|run| self.record(run, machine)).collect())
    }

    /// By run id, the state of each run's pull request, of the runs records reads that have one, as PrStates::look_up
    /// gives them at now, in seconds since the epoch. Errors: the runs cannot be read.
    pub fn pr_states(&self, now: f64) -> Result<Object, OrchestratorError> {
        let here = local_host();
        let machine = ThisMachine::new(&here, &*self.pid_alive, &pid_started);
        let records: Vec<RunRecord> =
            self.saved_runs()?.iter().map(|run| run_record(run, machine, &self.target)).collect();
        let prs = records.iter().filter_map(|r| Some((r.id.as_str(), r.pr.as_ref()?.url.as_str())));
        Ok(self.pr_states.look_up(&*self.host, &self.cwd, prs, now))
    }

    /// The runs records reads, as saved. Errors: as records.
    fn saved_runs(&self) -> Result<Vec<SavedRun>, OrchestratorError> {
        self.host.run_states_inside(&self.cwd)
    }

    /// run's record, as records gives it, judged from machine, this one, with an "acp" run's waiting narrowed by its
    /// asks as RunRecord::waiting says.
    fn record(&self, run: &SavedRun, machine: ThisMachine) -> RunRecord {
        let mut record = run_record(run, machine, &self.target);
        let Told { asks, untold } = self.asks(&record);
        let role = record.role.as_ref();
        let interviewing = asks
            .iter()
            .any(|asked| Some(&asked.role) == role && asked.asks.waiting.as_deref() == Some(Waiting::Interview.name()));
        // A step role whose journal cannot be told keeps the coarse Interview: its agent may well be asking.
        let unknown = role.is_some_and(|role| untold.contains(role));
        if record.backend == Backend::Acp && !interviewing && !unknown {
            record.waiting = record.waiting.filter(|w| w.reason != WaitReason::Interview);
        }
        record.asks = Some(asks);
        record
    }

    /// What the agents of record's run ask of the human now, as their journals say (crate::acp::asks), for an "acp" run
    /// whose driven health (RunRecord::driven_health) is Running; [] for any other, a closed one's above all, whose
    /// journals, if it has them, no agent waits on. A role whose journal is missing, cannot be read or is from another
    /// version of octoflow gets no entry in asks, as does one that asks nothing, but is untold: a run's record is still
    /// listed when one of its journals cannot be told, which the agent's conversation reports itself. The journals are
    /// read again only once one of them changed since the last call for the run (asks_read), as an event stream asks
    /// once a second for each run, and a journal grows with every update its agent sends.
    fn asks(&self, record: &RunRecord) -> Told {
        let read = || self.asks_read.lock().unwrap_or_else(PoisonError::into_inner);
        if record.backend != Backend::Acp || !matches!(record.driven_health(), Some(Health::Running(_))) {
            read().remove(&record.id);
            return Told::default();
        }
        let journals: Vec<String> = record.agents.iter().map(|agent| acp::journal_name(&agent.role)).collect();
        // None when the run's files cannot be listed: the journals are then read, and nothing is kept.
        let stamps = self.dir(&record.id).ok().and_then(|dir| self.host.run_files_inside(&dir).ok()).map(|files| {
            let journal = |f: &&RunFile| journals.iter().any(|name| name == file_name(&f.path));
            files.iter().filter(journal).map(|f| (f.path.clone(), f.mtime, f.size)).collect::<Vec<_>>()
        });
        if let (Some(stamps), Some(seen)) = (&stamps, read().get(&record.id)) {
            if seen.journals == *stamps {
                return seen.told.clone();
            }
        }
        let mut told = Told::default();
        // True when a journal could not be read: what was read is then not kept, so that the next call reads it
        // again, as a waiting agent appends nothing to its journal that would make it.
        let mut unread = false;
        for role in record.agents.iter().map(|agent| &agent.role) {
            let role_asks = match self.read(&record.id, &acp::journal_name(role), None) {
                Ok(Some(text)) => acp::asks(&text).ok(),
                Ok(None) => None,
                Err(_) => {
                    unread = true;
                    None
                }
            };
            match role_asks {
                Some(asks) if asks.is_empty() => {}
                Some(asks) => told.asks.push(RoleAsks { role: role.clone(), asks }),
                None => told.untold.push(role.clone()),
            }
        }
        match stamps.filter(|_| !unread) {
            Some(journals) => read().insert(record.id.clone(), AsksRead { journals, told: told.clone() }),
            None => read().remove(&record.id),
        };
        told
    }

    /// The run's files, oldest first, as a JSON list of {"name", "mtime", "size"}, mtime in seconds since the epoch and
    /// size in bytes: a file written again within the second it was listed in can keep its mtime but not, as a rule,
    /// its size, so the two together tell the app when to read it again. [] for a run without a directory. Only the
    /// files read would give are listed: none that leads out of the run directory through a symbolic link, and none of
    /// a run whose directory leads out of the runs directory (Host::run_files_inside). Errors: Refused for a run id that
    /// is not a plain name, Failed when the directory cannot be listed.
    pub fn files(&self, run_id: &str) -> Result<Value, RunReadError> {
        let files = self.host.run_files_inside(&self.dir(run_id)?)?;
        let entry = |f: &RunFile| {
            let fields = [
                ("name", Value::from(file_name(&f.path))),
                ("mtime", Value::from(f.mtime)),
                ("size", Value::from(f.size)),
            ];
            Value::Object(object(fields))
        };
        Ok(Value::Array(files.iter().map(entry).collect()))
    }

    /// The text of the run's file name, each byte that is not UTF-8 replaced, as the app only shows it, a journal a
    /// crash cut inside a character among them (crate::acp::replay passes over the cut line): all of it for lines None,
    /// else only its last lines lines (Host::read_inside), less any part of a character its cut left at the start; None
    /// when there is no such file. A symbolic link is followed only as far as it stays inside the run directory, and
    /// the run directory only as far as it stays inside the runs directory (Host::read_inside). Errors: Refused, having
    /// read nothing, for state.json, a run id or name that is not a plain name (the run id checked first), or a file
    /// that leads out; Failed when the file cannot be read.
    pub fn read(&self, run_id: &str, name: &str, lines: Option<u32>) -> Result<Option<String>, RunReadError> {
        if name == "state.json" {
            return Err(RunReadError::Refused("state.json is not a handoff file".to_string()));
        }
        match self.host.read_inside(&self.dir(run_id)?, plain_name(name)?, lines)? {
            RunFileText::Text(bytes) => {
                // A line-bounded read whose last line alone passes TAIL_MAX_BYTES may start inside a character
                // (Host::read_inside): its continuation bytes there, at most 3, are dropped rather than shown as one
                // replacement character.
                let split =
                    if lines.is_some() { bytes.iter().take(3).take_while(|&&b| b & 0xC0 == 0x80).count() } else { 0 };
                Ok(Some(String::from_utf8_lossy(&bytes[split..]).into_owned()))
            }
            RunFileText::Missing => Ok(None),
            RunFileText::Outside => Err(RunReadError::Refused(format!(
                "{name:?} leads out of run {run_id}'s directory, or the directory out of the runs directory"
            ))),
        }
    }

    /// The last lines of what the run's agent of role, a run in herdr, shows, at most lines of them
    /// (AgentConsole::read); "" for an agent herdr does not know that may still be starting (RunAgent::starting).
    /// Errors: agent's, Missing for an agent that has exited, Failed when herdr fails otherwise, as when it is not
    /// installed (herdr_failure).
    pub fn agent_text(&self, run_id: &str, role: &str, lines: u32) -> Result<String, RunReadError> {
        let agent = self.agent(run_id, role)?;
        match self.console.read(&agent.address, lines) {
            Err(e) if agent.not_created(&e) => Ok(String::new()),
            read => read.map_err(|e| herdr_failure(role, e)),
        }
    }

    /// Type input into the run's agent of role, without waiting for it to be taken. Errors: as agent_text's, and
    /// Conflict for an agent herdr does not know that may still be starting (RunAgent::starting).
    pub fn type_into(&self, run_id: &str, role: &str, input: &AgentInput) -> Result<(), RunReadError> {
        let agent = self.agent(run_id, role)?;
        let typed = match input {
            AgentInput::Text(text) => self.console.submit(&agent.address, text),
            AgentInput::Keys(keys) => {
                let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
                self.console.send_keys(&agent.address, &keys)
            }
        };
        typed.map_err(|e| match agent.not_created(&e) {
            true => RunReadError::Conflict(format!("the {role} agent has not started yet")),
            false => herdr_failure(role, e),
        })
    }

    /// The current session of the run's agent of role over ACP, as its journal holds it (crate::acp::replay), from
    /// the event after after: {"session_start", "events", "answerable"}, answerable being whether the run's
    /// orchestrator listens on its socket (crate::acp::SOCKET_RECORD), which answers and messages go to. Errors: as
    /// read's; Missing for no such run, or a role with no journal, as every role of a run in herdr; Conflict for a
    /// journal from another version of octoflow.
    pub fn conversation(&self, run_id: &str, role: &str, after: u64) -> Result<Object, RunReadError> {
        let Some(text) = self.read(run_id, &acp::journal_name(role), None)? else {
            return Err(RunReadError::Missing(format!("run {run_id} has no conversation of a {role} agent")));
        };
        let replay = acp::replay(&text, after).map_err(|version| {
            let version = version.map_or_else(|| "none".to_string(), |v| v.to_string());
            RunReadError::Conflict(format!(
                "run {run_id} is from another version of octoflow: its {role} agent's journal is version {version}, \
                 and this one reads {}",
                acp::PROTOCOL
            ))
        })?;
        let answerable = self.read(run_id, acp::SOCKET_RECORD, None)?.is_some();
        Ok(object([
            ("session_start", replay.session_start.map_or(Value::Null, Value::from)),
            ("events", Value::Array(replay.events)),
            ("answerable", Value::from(answerable)),
        ]))
    }

    /// The change of the run source names, as its Changes tab shows it (RunChange::of), now, as /changes answers it
    /// (RunChange::to_json), with the run's saved rounds. Writes git objects and nothing else. Errors: as agent's for
    /// the run; Missing for a round the run has no snapshot of, naming it; Failed when git fails, or for a base that is
    /// not a commit id.
    pub fn changes(&self, run_id: &str, source: Source) -> Result<Value, RunReadError> {
        let (change, rounds) = self.read_change(run_id, source)?;
        Ok(change.to_json(&rounds))
    }

    /// The change changes answers with, and the run's saved rounds; kept as the change change_diff diffs for run_id
    /// and source. Errors: as changes'.
    fn read_change(&self, run_id: &str, source: Source) -> Result<(RunChange, Vec<u32>), RunReadError> {
        let run = self.saved_run(run_id)?;
        let state = self.state_of(run_id, &run)?;
        let rounds = saved_rounds(&*self.host, &self.cwd, state)?;
        if let Source::Round(k) = source {
            if !rounds.contains(&k) {
                return Err(RunReadError::Missing(format!("run {run_id} has no round {k} saved")));
            }
        }
        let change = RunChange::of(&*self.host, &self.cwd, state, source)?;
        let mut read = self.changes_read.lock().unwrap_or_else(PoisonError::into_inner);
        read.insert((run_id.to_string(), source), change.clone());
        Ok((change, rounds))
    }

    /// The diff of the file at path in the change changes last gave for run_id and source, so the diff is of the
    /// files the list shows; of the change now when changes has not been asked for the run and source since serve
    /// started. Errors: as changes'; Refused, having read no file, for a path that change does not list.
    pub fn change_diff(&self, run_id: &str, source: Source, path: &str) -> Result<Diff, RunReadError> {
        plain_name(run_id)?;
        let key = (run_id.to_string(), source);
        let read = self.changes_read.lock().unwrap_or_else(PoisonError::into_inner).get(&key).cloned();
        let change = match read {
            Some(change) => change,
            None => self.read_change(run_id, source)?.0,
        };
        let refused = || RunReadError::Refused(format!("{path:?} is not a file run {run_id}'s change lists"));
        let file = change.file(path).ok_or_else(refused)?;
        change.diff(&*self.host, &self.cwd, file)?.ok_or_else(refused)
    }

    /// Save bytes as an attachment of the run, which its agent of role is to get with a message
    /// (crate::serve::attachments::save, which names it after name), and give the absolute path it was saved at.
    /// Errors: as agent's, but that an agent that has exited is no error; Conflict for a run that is not
    /// Condition::Running, closed or stale, whose agents cannot get a message; Failed when the file cannot be saved.
    pub fn attach(&self, run_id: &str, role: &str, name: &str, bytes: &[u8]) -> Result<String, RunReadError> {
        if !self.agent(run_id, role)?.running {
            return Err(RunReadError::Conflict(format!("run {run_id} is not running, so its agents get no message")));
        }
        Ok(attachments::save(&self.dir(run_id)?, name, bytes)?)
    }

    /// The directory of the run, which a run over ACP records its socket in (crate::acp::ask). Errors: Refused for a
    /// run id that is not a plain name.
    pub fn acp_dir(&self, run_id: &str) -> Result<String, RunReadError> {
        self.dir(run_id)
    }

    /// The run's agent of role as its state.json saves it, with whether it may still be starting. Errors: Refused
    /// for a run id that is not a plain name; Missing for no such run, one whose state.json leads out as records
    /// leaves it out, or no started agent of that role in it; Failed when state.json cannot be read, is not JSON, or
    /// is not a state this engine reads (SavedRun::problem).
    fn agent(&self, run_id: &str, role: &str) -> Result<RunAgent, RunReadError> {
        let run = self.saved_run(run_id)?;
        let state = self.state_of(run_id, &run)?;
        let Some(record) = state.agents.get(role).filter(|a| !a.name.is_empty()) else {
            return Err(RunReadError::Missing(format!("run {run_id} has no {role} agent")));
        };
        let here = local_host();
        let running =
            matches!(run.condition(ThisMachine::new(&here, &*self.pid_alive, &pid_started)), Condition::Running { .. });
        Ok(RunAgent {
            address: AgentAddress { name: record.name.clone(), server: state.herdr_server.clone() },
            running,
            starting: record.unprompted.is_some() && running,
        })
    }

    /// Start the run request asks for, as run_id, by program, the orchestrator's binary, detached, its agents over ACP
    /// (`--acp`, crate::acp), and wait (StartWait::until) for it to save its state.json or for its command to exit
    /// without one. Once the run is started a look that fails, at its state.json or at it, is no answer: the wait goes
    /// on, so that the client still gets the id of a run that is running. Gives how the wait ended. Errors: Refused
    /// for a run id that is not a plain name; for the rest, start_detached's.
    pub fn start(
        &self,
        request: &RunRequest,
        program: &str,
        run_id: &str,
        wait: StartWait,
        stopping: &Interrupt,
    ) -> Result<Started, RunReadError> {
        let dir = self.dir(run_id)?;
        let saved = || self.host.read(&format!("{dir}/state.json")).is_ok_and(|text| text.is_some());
        let target = ["--cwd".to_string(), self.cwd.clone(), "--acp".to_string()];
        let (started, _) = self.start_detached(&request.argv(program, run_id, &target), &dir, wait, stopping, saved)?;
        Ok(started)
    }

    /// Resume run_id, a desktop app's run (RunState::app_managed) that a resume would take up and find something
    /// left to do in (crate::cli::resume_check::resumable), the way start starts a detached run: its leftover agents
    /// ended first (crate::acp::end_leftovers), then `program resume --cwd DIR --acp -- RUN_ID` started detached, and
    /// waited for (StartWait::until) until it saves the run's state.json anew, which it does once it has taken the run
    /// up, or exits without. Each agent then continues its saved session (crate::acp's AcpAgents::start). Gives how the
    /// wait ended, Listed meaning taken up. This serve's resumes of the project run one after the other, so a second
    /// resume of a run finds it taken up, and is refused; and a resume of a run is refused while one whose wait ended
    /// Unlisted has neither taken it up nor exited, as ending that one's agents as leftovers would end its resume.
    ///
    /// Errors: Refused for a run id that is not a plain name; Missing for no such run; Conflict for a run that is not
    /// the app's, whose state cannot be read, not resumable, or still being resumed, saying why; Failed for runs or a
    /// state.json that cannot be read, leftover agents that cannot be ended, and start_detached's.
    pub fn resume(
        &self,
        program: &str,
        run_id: &str,
        wait: StartWait,
        stopping: &Interrupt,
    ) -> Result<Started, RunReadError> {
        let dir = self.dir(run_id)?;
        // A resume that panicked left nothing half-done: the next reads the run anew.
        let mut still_starting = self.resuming.lock().unwrap_or_else(PoisonError::into_inner);
        let in_herdr = "resume it with its command";
        let mut runs = self.saved_runs()?;
        app_run(&runs, run_id, in_herdr)?;
        let state = format!("{dir}/state.json");
        if let Some(earlier) = still_starting.get(run_id) {
            let now = self.host.read(&state)?;
            let taken_up = now.is_some() && now != earlier.before;
            if !taken_up && !earlier.process.exited() {
                let why = format!(
                    "run {run_id} is still being resumed: an earlier resume, process {}, has not taken it up yet; its \
                     log, {dir}/{START_LOG}, shows how far it got, and the run can be resumed again once it has exited",
                    earlier.process.pid
                );
                return Err(RunReadError::Conflict(why));
            }
            still_starting.remove(run_id);
            // It may have taken the run up since runs were read, and resumable must see that it did.
            runs = self.saved_runs()?;
        }
        let run = app_run(&runs, run_id, in_herdr)?;
        let here = local_host();
        resumable(run, ThisMachine::new(&here, &*self.pid_alive, &pid_started))
            .map_err(|e| RunReadError::Conflict(e.0))?;
        let before = self.host.read(&state)?;
        acp::end_leftovers(&dir)?;
        let argv: Vec<String> = [program, "resume", "--cwd", &self.cwd, "--acp", "--", run_id].map(String::from).into();
        let saved_anew = || self.host.read(&state).is_ok_and(|text| text.is_some() && text != before);
        let (started, process) = self.start_detached(&argv, &dir, wait, stopping, saved_anew)?;
        if started == Started::Unlisted {
            still_starting.insert(run_id.to_string(), StillStarting { process, before });
        }
        Ok(started)
    }

    /// Start argv detached (spawn_detached), in the project's directory, its output appended to the run directory
    /// dir's START_LOG, and wait (StartWait::until) for saved to hold or for it to exit: Listed once saved holds,
    /// Exited with its log's last lines when it exits before. Gives that, and the process started. Errors: Failed when
    /// dir cannot be made or the process cannot be started.
    fn start_detached(
        &self,
        argv: &[String],
        dir: &str,
        wait: StartWait,
        stopping: &Interrupt,
        saved: impl Fn() -> bool,
    ) -> Result<(Started, Detached), RunReadError> {
        let log = format!("{dir}/{START_LOG}");
        std::fs::create_dir_all(dir).map_err(|e| OrchestratorError(format!("cannot make {dir}: {e}")))?;
        let run = spawn_detached(argv, &self.cwd, &log)?;
        let started = wait.until(stopping, || {
            if saved() {
                return Some(Started::Listed);
            }
            if !run.exited() {
                return None;
            }
            // It may have saved just before it exited, as a run that fails after its claim does.
            Some(if saved() { Started::Listed } else { Started::Exited(log_tail(&log)) })
        });
        Ok((started, run))
    }

    /// The run's state.json as saved, of a run records lists. Errors: Refused for a run id that is not a plain name;
    /// Missing for no such run, or one whose state.json leads out as records leaves it out; Failed when it cannot be
    /// read.
    fn saved_run(&self, run_id: &str) -> Result<SavedRun, RunReadError> {
        self.dir(run_id)?;
        match self.host.run_state_inside(&self.cwd, run_id)? {
            Some(run) => Ok(run),
            None => Err(RunReadError::Missing(format!("no run {run_id}"))),
        }
    }

    /// run's state, run being the run of run_id's SavedRun. Errors: Failed, naming its state.json, for a state.json
    /// that is not JSON or not a state this engine reads (SavedRun::problem).
    fn state_of<'r>(&self, run_id: &str, run: &'r SavedRun) -> Result<&'r RunState, RunReadError> {
        let path = format!("{}/state.json", self.dir(run_id)?);
        // A problem with the file's text names the file already; one with its fields names only the run.
        Ok(run.state().map_err(|e| match e.0.starts_with(&path) {
            true => e,
            false => OrchestratorError(format!("{path}: {e}")),
        })?)
    }

    fn dir(&self, run_id: &str) -> Result<String, RunReadError> {
        Ok(run_dir(&self.cwd, plain_name(run_id)?))
    }
}

/// The run of runs whose id is run_id, for serve to act on as one of the desktop app's runs; in_herdr is what the
/// refusal of a herdr run tells its human to do instead, such as "stop it in its pane".
///
/// Errors: Missing for no such run; Conflict saying why for a run whose state.json reads only in part
/// (SavedRun::problem), whose fields, its backend among them, may be defaults rather than what the run is; Conflict
/// for a run whose agents run in herdr.
fn app_run<'r>(runs: &'r [SavedRun], run_id: &str, in_herdr: &str) -> Result<&'r SavedRun, RunReadError> {
    let Some(run) = runs.iter().find(|run| run.shown().run_id == run_id) else {
        return Err(RunReadError::Missing(format!("no run {run_id}")));
    };
    let state = run.state().map_err(|e| RunReadError::Conflict(e.0))?;
    if !state.app_managed() {
        return Err(RunReadError::Conflict(format!("run {run_id} runs in herdr; {in_herdr}")));
    }
    Ok(run)
}

/// What Started::Exited says of a detached run that exited before it saved its state.json: the last
/// START_ERROR_LINES lines of its log, at log.
fn log_tail(log: &str) -> String {
    match std::fs::read_to_string(log) {
        Ok(text) => {
            let lines: Vec<&str> = text.lines().collect();
            let from = lines.len().saturating_sub(START_ERROR_LINES as usize);
            format!("its log ends:\n{}", lines[from..].join("\n"))
        }
        Err(e) => format!("its log {log} cannot be read: {e}"),
    }
}

/// The most lines of its log that a run which exited before it saved its state.json gives as its error.
const START_ERROR_LINES: u32 = 20;

/// The RunReadError of herdr's failure e on role's agent: Missing when the agent has exited; Failed saying that the
/// run is the CLI's to follow when herdr cannot be reached (not run, or no server running), since the app no longer
/// needs herdr and may run where there is none; else Failed with herdr's own error.
fn herdr_failure(role: &str, e: HerdrError) -> RunReadError {
    let unreached = match &e {
        HerdrError::Herdr { code, .. } if code == "agent_not_found" => {
            return RunReadError::Missing(format!("the {role} agent has exited"))
        }
        HerdrError::Herdr { code, .. } => code == "server_not_running",
        HerdrError::Unreached(_) => true,
        HerdrError::Failed(_) => false,
    };
    let e = OrchestratorError::from(e);
    if !unreached {
        return RunReadError::Failed(e);
    }
    RunReadError::Failed(OrchestratorError(format!(
        "cannot reach herdr, which this run's {role} agent runs in: {}; follow the run and resume it from octoflow's \
         command line",
        e.0
    )))
}

/// A run's agent of a role, as ProjectRuns::agent finds it in the run's state.json.
struct RunAgent {
    /// Its herdr name and its run's herdr server.
    address: AgentAddress,
    /// Whether its run is Condition::Running: its orchestrator drives it, as far as its heartbeat tells.
    running: bool,
    /// True when herdr may not have created the agent yet: its record says it has taken no prompt from the run
    /// (AgentRecord::unprompted) and the run is Condition::Running, so neither closed nor stale. Workflow::start saves
    /// an agent's record before herdr creates the agent, so in that window herdr's agent_not_found means "not yet",
    /// not "exited" (not_created): a read of its text gives "" rather than 404, which the app takes for an agent that
    /// has exited, and input to it is refused without saying it has exited.
    ///
    /// Two windows are accepted for this rule (todo 175): an agent that exits before its first prompt while its
    /// orchestrator lives counts until the orchestrator restarts it or stops; and since Running is judged from the
    /// run's heartbeat (RunState::health), one whose orchestrator died counts until that heartbeat is late, at most
    /// STALE_SECONDS after the state was last written.
    starting: bool,
}

impl RunAgent {
    /// Whether e, herdr's failure on this agent, says only that herdr has not created it yet (starting).
    fn not_created(&self, e: &HerdrError) -> bool {
        self.starting && matches!(e, HerdrError::Herdr { code, .. } if code == "agent_not_found")
    }
}

/// One event of a stream, as RunWatch::poll gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    /// "record", "files" or "problem", as RunWatch::poll describes them.
    pub kind: &'static str,
    /// What it tells, a JSON object.
    pub payload: Value,
}

impl Event {
    fn new(kind: &'static str, pairs: [(&str, Value); 2]) -> Event {
        Event { kind, payload: Value::Object(object(pairs)) }
    }

    /// The event as one Server-Sent Event of its kind, its payload in its data field as one line of compact JSON.
    pub fn sse(&self) -> String {
        format!("event: {}\ndata: {}\n\n", self.kind, self.payload)
    }
}

/// What one event stream has told its client about a project's runs, and the events that bring it up to date.
pub struct RunWatch<'p> {
    /// The project whose runs the stream tells of.
    project: &'p ProjectRuns,
    /// By run id, what the stream last told of the run.
    sent: BTreeMap<String, Sent>,
    /// The error the last problem event reported; None when there was none, or it cleared.
    problem: Option<String>,
    /// True once a poll has read the project, and so has told of every run it lists.
    listed: bool,
}

/// What an event stream last told of one run.
struct Sent {
    /// The run's record, settled (RunRecord::settled).
    key: Settled,
    /// The run's files, as last listed.
    files: Value,
    /// True means the run is finished and files is taken to be all it has under its record key, so they are not listed
    /// again until the record changes or state.json is written again; always false for a running run. RunWatch::poll
    /// says when a list settles.
    files_settled: bool,
    /// The heartbeat_at of the state.json the record was read from; each save by the run's orchestrator sets it, so
    /// another one means state.json was written again since. None when it had none.
    saved_at: Option<String>,
}

impl<'p> RunWatch<'p> {
    /// A watch of project that has sent nothing yet.
    pub fn new(project: &'p ProjectRuns) -> RunWatch<'p> {
        RunWatch { project, sent: BTreeMap::new(), problem: None, listed: false }
    }

    /// The events since the last poll, in order:
    ///
    /// - record, {"run", "record"}: the run's run_record, for a run that appeared, whose record changed other than
    ///   in what grows on every read (RunRecord::settled), or whose orchestrator saved its state.json again
    ///   (heartbeat_at: at least every constants::HEARTBEAT_SECONDS while it runs, and once more after a finished
    ///   run's late files), as the client ages the run itself from when it got the record; record is null for a run
    ///   whose state.json is gone, these last, by run id.
    /// - files, {"run", "files"}: the run's files, as ProjectRuns::files lists them, when they changed; after the
    ///   run's record event, if it has one.
    /// - problem, {"error"}: the project could not be read, and why; error is null once it can be again. First.
    /// - listed, {}: after the events of the first poll that read the project, which told of every run it lists, so
    ///   that a client that held runs from an earlier stream can drop those it was not told of. Last, once.
    ///
    /// The first poll sends every run's record and files. A running run's files are listed on every poll. A finished,
    /// failed or closed run's are listed until its state.json is FINISHED_RUN_WRITES old (the record's heartbeat_age)
    /// and two polls in a row with the same record list the same files; then again only when its record changes or its
    /// orchestrator saves its state.json again (heartbeat_at), as nothing else drives it. The wait is for the files the
    /// engine writes after the save that finishes the run, which FINISHED_RUN_WRITES names; one written later still is
    /// told of only at the next such save, so the engine saves again after writing a run's files late: a failed run's
    /// release after its summary.md, and a resume that finishes a done run's files after them
    /// (Workflow::save_after_files). A poll that fails sends only its problem, and changes nothing else of what the
    /// watch holds.
    pub fn poll(&mut self) -> Vec<Event> {
        match self.changes() {
            Ok(events) => {
                let listed = !std::mem::replace(&mut self.listed, true);
                let listed = listed.then(|| Event { kind: "listed", payload: Value::Object(Object::new()) });
                self.problem_events(None).into_iter().chain(events).chain(listed).collect()
            }
            Err(e) => self.problem_events(Some(e.to_string())),
        }
    }

    fn changes(&mut self) -> Result<Vec<Event>, RunReadError> {
        let mut events = vec![];
        let mut sent = BTreeMap::new();
        let here = local_host();
        let machine = ThisMachine::new(&here, &*self.project.pid_alive, &pid_started);
        for run in self.project.saved_runs()? {
            let record = self.project.record(&run, machine);
            let saved_at = run.shown().heartbeat_at.clone();
            // The run's id, its directory's name (SavedRun::read).
            let run_id = record.id.clone();
            let id = Value::from(run_id.as_str());
            let key = record.settled();
            let old = self.sent.get(&run_id);
            let same_record = old.is_some_and(|old| old.key == key);
            let finished = record.driven_health().is_none();
            let written = record.heartbeat_age >= FINISHED_RUN_WRITES.as_secs();
            let (files, files_settled) = match old {
                Some(old) if same_record && old.saved_at == saved_at && finished && old.files_settled => {
                    (old.files.clone(), true)
                }
                _ => {
                    let files = self.project.files(&run_id)?;
                    let settled = finished && written && same_record && old.is_some_and(|old| old.files == files);
                    (files, settled)
                }
            };
            let saved_again = old.is_some_and(|old| old.saved_at != saved_at);
            if !same_record || saved_again {
                events.push(Event::new("record", [("run", id.clone()), ("record", record.to_json())]));
            }
            if old.is_none_or(|old| old.files != files) {
                events.push(Event::new("files", [("run", id), ("files", files.clone())]));
            }
            sent.insert(run_id, Sent { key, files, files_settled, saved_at });
        }
        for gone in self.sent.keys().filter(|id| !sent.contains_key(*id)) {
            events.push(Event::new("record", [("run", Value::from(gone.as_str())), ("record", Value::Null)]));
        }
        self.sent = sent;
        Ok(events)
    }

    fn problem_events(&mut self, error: Option<String>) -> Vec<Event> {
        if error == self.problem {
            return vec![];
        }
        self.problem.clone_from(&error);
        vec![Event { kind: "problem", payload: Value::Object(object([("error", Value::from(error))])) }]
    }
}

#[cfg(test)]
mod tests;
