//! The run owner (GLOSSARY.md): the orchestrator, a pid on a host, that claimed a run and drives it until it
//! releases it. RunOwner is this orchestrator as one, for the Workflow, which decides when to save (its heartbeat's
//! cadence included); Owner's Display, Owner::exited and Owner::still_runs are how list, serve, close and a
//! takeover's error name an owner and tell it gone or alive (RunState::health).

use serde_json::Value;

use super::{Clocks, Outcome, Stopped};
use crate::error::OrchestratorError;
use crate::host::Host;
use crate::json::{Object, ValueExt};
use crate::runs::ThisMachine;
use crate::state::{Owner, RunState};
use crate::timestamp::iso_utc;

/// This orchestrator as a run's owner: it claims the run, saves the run's state.json only while the run is still its
/// own, and releases it. Each operation takes the run's state, whose state.json (in RunState::dir) it writes.
pub(crate) struct RunOwner<'a> {
    /// The machine the run's state.json is on.
    host: &'a dyn Host,
    /// The wall clock, for the heartbeat_at each write records.
    clocks: &'a dyn Clocks,
    /// This orchestrator as state.json's owner records it: the run is this one's while the saved owner equals it.
    ours: Owner,
}

impl<'a> RunOwner<'a> {
    /// This process, on machine, as the owner it records from now on, writing through host at clocks' times.
    pub(crate) fn new(host: &'a dyn Host, clocks: &'a dyn Clocks, machine: ThisMachine) -> RunOwner<'a> {
        let pid = std::process::id();
        let ours = Owner {
            host: machine.name().to_string(),
            pid,
            started_at: iso_utc(clocks.wall().floor() as i64),
            pid_started: machine.started(i64::from(pid)),
            unknown: Object::new(),
        };
        RunOwner { host, clocks, ours }
    }

    /// Make state this orchestrator's and write it, whoever state.json names as its owner: the caller has decided
    /// that any earlier owner is gone. Errors: the write fails.
    pub(crate) fn claim(&self, state: &mut RunState) -> Result<(), OrchestratorError> {
        state.owner = Some(self.ours.clone());
        self.write(state)
    }

    /// Write state, with a fresh heartbeat_at, unless the run was taken over since this orchestrator claimed it:
    /// state.json, as saved now, names another owner, none, or one that does not read as an owner. A state.json that
    /// is gone is written.
    ///
    /// Errors, writing nothing: Stopped::TakenOver for a run taken over, saying by whom; Stopped::Failed when
    /// state.json is not a JSON object, or its read or write fails.
    pub(crate) fn save(&self, state: &mut RunState) -> Outcome<()> {
        let path = state_path(state);
        if let Some(saved) = self.host.read(&path)? {
            let owner = match serde_json::from_str::<Value>(&saved) {
                // An owner that does not read as one is no orchestrator's this engine knows, so not this one's.
                Ok(Value::Object(mut saved)) => {
                    saved.shift_remove("owner").and_then(|o| serde_json::from_value::<Owner>(o).ok())
                }
                Ok(other) => {
                    let kind = other.kind();
                    return Err(Stopped::Failed(OrchestratorError(format!(
                        "corrupt {path}: {kind} where an object belongs"
                    ))));
                }
                Err(e) => return Err(Stopped::Failed(OrchestratorError(format!("corrupt {path}: {e}")))),
            };
            if owner.as_ref() != Some(&self.ours) {
                let who = owner.map_or("another orchestrator".to_string(), |o| o.to_string());
                return Err(Stopped::TakenOver(OrchestratorError(format!(
                    "run {} was taken over by {who}; stopping without saving",
                    state.run_id
                ))));
            }
        }
        Ok(self.write(state)?)
    }

    /// Record in state that no process drives the run now, and save it as save does; errors as save's. A run
    /// released is no longer this orchestrator's: a later save finds it taken over.
    pub(crate) fn release(&self, state: &mut RunState) -> Outcome<()> {
        state.owner = None;
        self.save(state)
    }

    /// Write the state.json of state's run again with a fresh heartbeat_at, its saved text kept as it is otherwise,
    /// after files of the released run were written: serve lists a run's files again only at its next save
    /// (crate::serve::runs::RunWatch). A change between the read and the write is overwritten, as with save.
    ///
    /// Errors, writing nothing: the run is owned again, as after another orchestrator's resume, and so that one's to
    /// save; state.json is gone, or cannot be read, parsed or written.
    pub(crate) fn save_released(&self, state: &RunState) -> Result<(), OrchestratorError> {
        let path = state_path(state);
        let text = self.host.read(&path)?.ok_or_else(|| OrchestratorError(format!("{path} is gone")))?;
        let mut saved = RunState::from_text(&text)?;
        if saved.owner.is_some() {
            return Err(OrchestratorError(format!(
                "run {} was taken over since it was released; leaving its state.json to that orchestrator",
                state.run_id
            )));
        }
        saved.heartbeat_at = Some(self.timestamp());
        self.host.write(&path, &saved.to_text(), false)
    }

    /// Write state as it is, with a fresh heartbeat_at.
    fn write(&self, state: &mut RunState) -> Result<(), OrchestratorError> {
        state.heartbeat_at = Some(self.timestamp());
        self.host.write(&state_path(state), &state.to_text(), false)
    }

    /// The wall clock's time to the second, as state.json records times.
    fn timestamp(&self) -> String {
        iso_utc(self.clocks.wall().floor() as i64)
    }
}

fn state_path(state: &RunState) -> String {
    format!("{}/state.json", state.dir())
}

/// As list, serve and a taken-over run's error name an owner: "pid 4242 on box".
impl std::fmt::Display for Owner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "pid {} on {}", self.pid, self.host)
    }
}

impl Owner {
    /// Why the run is stale by its owner alone, as health says it: "orchestrator pid N exited", when machine knows
    /// the process to have exited (ThisMachine::has_exited, which can tell only of its own processes). None when
    /// that is not known, which proves nothing: host names collide and pids are reused.
    pub fn exited(&self, machine: ThisMachine) -> Option<String> {
        machine.has_exited(&self.host, i64::from(self.pid)).then(|| format!("orchestrator pid {} exited", self.pid))
    }

    /// Whether the process this record names is known to run still: its record holds when it started (pid_started),
    /// and machine finds that process, of the same start, on its own host (ThisMachine::still_runs). False proves
    /// nothing: an older release's record, or another machine's process, is told alive only by its heartbeat.
    pub fn still_runs(&self, machine: ThisMachine) -> bool {
        self.pid_started.as_deref().is_some_and(|started| machine.still_runs(&self.host, i64::from(self.pid), started))
    }
}

#[cfg(test)]
mod tests;
