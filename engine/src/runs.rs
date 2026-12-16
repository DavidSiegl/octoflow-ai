//! Where a saved run stands, as its state.json tells, judged from ThisMachine: whether a live orchestrator drives it as
//! far as its heartbeat tells (RunState::health), which `list` shows; and its one case among unreadable, closed,
//! running, stale, failed and finished (SavedRun::condition), which every command that acts on a run, and what `list`
//! shows of it, decides and words on. Whether a command must not act beside a run, as Workflow's check_alone, prune and
//! Stop all ask, is the condition's (Condition::running_why), since a run closed a moment ago has a fresh beat.

use crate::constants::{HEARTBEAT_SECONDS, STALE_SECONDS};
use crate::state::{RunState, SavedRun};
use crate::summary::format_age;

/// A run an orchestrator still drives, as far as its heartbeat tells: Health::Running's name.
pub const RUNNING: &str = "running";
/// An unfinished run nothing drives any more: Health::Stale's name.
pub const STALE: &str = "stale";

/// The health of a run that an orchestrator drives, or drove until it died (RunState::health), each with why, such as
/// "pid 4242 on laptop, beat 40s ago" or "no heartbeat for 12m". A run nothing drives has no health.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Health {
    /// Its orchestrator still drives it, as far as its heartbeat tells.
    Running(String),
    /// Its orchestrator died, or its machine was lost, before it was released.
    Stale(String),
}

impl Health {
    /// RUNNING or STALE: the word `list` and the run record show.
    pub fn name(&self) -> &'static str {
        match self {
            Health::Running(_) => RUNNING,
            Health::Stale(_) => STALE,
        }
    }

    /// Why the run has this health, in words for a human.
    pub fn why(&self) -> &str {
        match self {
            Health::Running(why) | Health::Stale(why) => why,
        }
    }
}

/// Where a saved run stands, as one case (GLOSSARY.md's Run condition), each case taking precedence over those after
/// it: Unreadable, Closed, Running, Stale, Failed, Finished. So a closed run is Closed though its heartbeat is fresh
/// from close's own write, and a done run with an error saved, which no orchestrator writes, is Finished. Whether a
/// running run waits on the human (blocked, an interview, an agent's ask) refines Running and is not a case; what a
/// command may do with each case is the command's (crate::cli::refuse_app_run, --acp, --force).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Its state.json cannot be read (SavedRun::problem): the problem, and the health of the run as far as its state
    /// reads, as another release may still drive it; None for one whose state reads as closed (RunState::closed_line),
    /// which no release drives, though close's write leaves its beat fresh.
    Unreadable { problem: String, health: Option<Health> },
    /// It was closed: what close recorded then (RunState::closed_line).
    Closed(String),
    /// Its orchestrator still drives it, as far as its heartbeat tells (Health::Running): why, and whether it is done,
    /// so that only its ending is left (Workflow::end_done_run).
    Running { why: String, ending: bool },
    /// Its orchestrator died, or its machine was lost, before it released the run (Health::Stale): why, and whether it
    /// is done, its ending cut short.
    Stale { why: String, ending: bool },
    /// It is not done, and its orchestrator released it with this error (RunState::error).
    Failed(String),
    /// It is done and released; ending_left is true when its directory lacked a file its ending writes, as far as the
    /// reader of the run looked (SavedRun::lacks_ending_file), which a resume writes again.
    Finished { ending_left: bool },
}

impl Condition {
    /// The case's name, as the run record shows it: "unreadable", "closed", RUNNING, STALE, "failed" or "finished".
    pub fn name(&self) -> &'static str {
        match self {
            Condition::Unreadable { .. } => "unreadable",
            Condition::Closed(_) => "closed",
            Condition::Running { .. } => RUNNING,
            Condition::Stale { .. } => STALE,
            Condition::Failed(_) => "failed",
            Condition::Finished { .. } => "finished",
        }
    }

    /// Why an orchestrator may drive the run now, for a command that must not act beside one: Running's why, or that of
    /// an Unreadable run's Running health, as another release may drive a run this one cannot read. None for every
    /// other case, a Closed run's above all, whose heartbeat is fresh from close's own write.
    pub fn running_why(&self) -> Option<&str> {
        match self {
            Condition::Running { why, .. } | Condition::Unreadable { health: Some(Health::Running(why)), .. } => {
                Some(why)
            }
            _ => None,
        }
    }
}

/// The machine a run's health is judged from: its name, which an owner record of an orchestrator on it holds
/// (local_host), whether a process of an id exists on it (pid_alive) and when it started (pid_started), both of which
/// a test replaces.
#[derive(Clone, Copy)]
pub struct ThisMachine<'a> {
    /// The name an owner record of a process on this machine holds as its host.
    name: &'a str,
    /// Whether a process of an id exists on this machine.
    pid_alive: &'a dyn Fn(i64) -> bool,
    /// When the process of an id on this machine started, as opaque text equal only for the same process; None when
    /// no process has the id or its start cannot be read.
    pid_started: &'a dyn Fn(i64) -> Option<String>,
}

impl<'a> ThisMachine<'a> {
    /// The machine named name, whose processes pid_alive and pid_started tell.
    pub fn new(
        name: &'a str,
        pid_alive: &'a dyn Fn(i64) -> bool,
        pid_started: &'a dyn Fn(i64) -> Option<String>,
    ) -> ThisMachine<'a> {
        ThisMachine { name, pid_alive, pid_started }
    }

    /// This machine's name, as an owner record of a process on it names its host.
    pub fn name(&self) -> &'a str {
        self.name
    }

    /// When this machine's process pid started, as pid_started tells: what an owner record keeps of it (Owner's
    /// pid_started). None when that cannot be told.
    pub fn started(&self, pid: i64) -> Option<String> {
        (self.pid_started)(pid)
    }

    /// Whether the process pid of the machine named host is known to have exited: only one of this machine's can be,
    /// as pid_alive tells. Host names can collide and pids are reused, so false proves nothing, and true only that no
    /// process of that id runs here.
    pub fn has_exited(&self, host: &str, pid: i64) -> bool {
        host == self.name && !(self.pid_alive)(pid)
    }

    /// Whether the process pid of the machine named host, which started at started (ThisMachine::started), is known
    /// to run still: only one of this machine's can be, and only while the process of that id started then, which a
    /// later process taking the pid did not. False proves nothing of another machine's process.
    pub fn still_runs(&self, host: &str, pid: i64, started: &str) -> bool {
        host == self.name && (self.pid_started)(pid).as_deref() == Some(started)
    }
}

impl RunState {
    /// The health of a run an orchestrator drives, or drove until it died: one neither done nor failed,
    /// or one saved as done whose orchestrator has not released it yet, which may still be ending it
    /// (Workflow::end_done_run). None for any other run, which nothing drives: what list shows. It does not know a
    /// closed run, fresh from close's write, so a command that acts on a run asks Condition::running_why instead.
    ///
    /// age is the seconds since the state was written, which a live owner does every HEARTBEAT_SECONDS. The owner's
    /// pid can be checked only on its own host, by machine (Owner::exited, Owner::still_runs). Host names can collide,
    /// so an exited pid counts only once a beat is late too. A live pid proves nothing alone, since pids are reused:
    /// past STALE_SECONDS a run is stale unless its owner still runs as its record's start time tells, its heartbeat
    /// late from a call that blocked or a machine that slept, as close must not take for a dead run.
    pub fn health(&self, age: u64, machine: ThisMachine) -> Option<Health> {
        let owner = self.owner.as_ref();
        let driven = if self.done() { owner.is_some() } else { self.error.as_deref().is_none_or(str::is_empty) };
        if !driven {
            return None;
        }
        if let Some(why) = owner.and_then(|o| o.exited(machine)).filter(|_| age > HEARTBEAT_SECONDS) {
            return Some(Health::Stale(why));
        }
        let beat = format_age(age as i64);
        if age > STALE_SECONDS {
            return Some(match owner.filter(|o| o.still_runs(machine)) {
                Some(o) => Health::Running(format!(
                    "no heartbeat for {beat}, but its orchestrator, pid {}, is still running here",
                    o.pid
                )),
                None => Health::Stale(format!("no heartbeat for {beat}")),
            });
        }
        if let Some(owner) = owner {
            return Some(Health::Running(format!("{owner}, beat {beat} ago")));
        }
        Some(Health::Running(format!("beat {beat} ago")))
    }
}

impl SavedRun {
    /// The health of the run as far as its state reads (SavedRun::shown), its age being the state.json's: as
    /// RunState::health. None for a state.json that is not JSON naming its own run (SavedRun::read), which nothing
    /// drives, whatever fields of it read: a copy of a run's directory is not the run its fields name. One of a format
    /// this engine does not read may be driven by another release, so its fields count.
    pub fn health(&self, machine: ThisMachine) -> Option<Health> {
        if !self.names_run {
            return None;
        }
        self.shown().health(self.age(), machine)
    }

    /// Where the run stands, its health judged from machine (SavedRun::health): Condition's case, by its precedence.
    pub fn condition(&self, machine: ThisMachine) -> Condition {
        let health = self.health(machine);
        let s = self.shown();
        if let Some(problem) = self.problem() {
            let health = health.filter(|_| s.closed_line().is_none());
            return Condition::Unreadable { problem: problem.to_string(), health };
        }
        if let Some(closed) = s.closed_line() {
            return Condition::Closed(closed.to_string());
        }
        let ending = s.done();
        match health {
            Some(Health::Running(why)) => Condition::Running { why, ending },
            Some(Health::Stale(why)) => Condition::Stale { why, ending },
            // RunState::health judges every run that is neither done nor failed.
            None if !ending => Condition::Failed(s.error.clone().unwrap_or_default()),
            None => Condition::Finished { ending_left: self.lacks_ending_file() },
        }
    }
}

/// Whether a process of that id exists on this machine, under this user or another, as kill(pid, 0) tells; false for
/// an id beyond a pid's range. An id of 0 or below is not a process's: it names a process group (0 this
/// one's, -1 every process but this one and init, -N group N), which counts as alive when kill finds a process in it.
pub fn pid_alive(pid: i64) -> bool {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;
    let Ok(pid) = i32::try_from(pid) else { return false };
    match kill(Pid::from_raw(pid), None) {
        Ok(()) => true,
        // It exists, under another user.
        Err(Errno::EPERM) => true,
        Err(_) => false,
    }
}

/// When process pid of this machine started, as crate::host::start_time tells; None for an id beyond a pid's range,
/// one no process has, and a start that cannot be read.
pub fn pid_started(pid: i64) -> Option<String> {
    crate::host::start_time(i32::try_from(pid).ok()?)
}

/// This machine's name, as socket.gethostname gives it: what an owner record's host holds, and ThisMachine's name.
/// "localhost" when the system cannot say.
pub fn local_host() -> String {
    nix::unistd::gethostname().map_or_else(|_| "localhost".to_string(), |name| name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests;
