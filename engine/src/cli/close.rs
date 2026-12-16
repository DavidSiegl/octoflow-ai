//! Cleaning up after a run nothing drives any more: the `close` command, for one run or every run of a project.

use super::sweep::{Step, Sweep, Sweeper, Swept};
use super::{record_in_state, refuse_app_run, Connected};
use std::time::{Duration, Instant};

use serde::de::Error as _;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;

use crate::agents::RunPlaces;
use crate::constants::{EXIT_ERROR, RUNS_DIR};
use crate::error::OrchestratorError;
use crate::host::{git_status, Host, RunScope};
use crate::runs::Condition;
use crate::state::{refs_prefix, Backend, RunState, SavedRun};

/// One run close_all looked at, and what became of it.
pub type RunClosed = Swept<Outcome>;

/// What became of one run of close_all.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Closed, or with a dry run to be closed.
    Closed {
        /// What closing recorded as the run's closed (Plan::summary), or with a dry run what it would do
        /// (Plan::preview).
        done: String,
        /// What went, or would go, with the run's discarded worktree: its uncommitted changes, one line of git status
        /// each; empty when the worktree is kept, clean or gone, or the run has none.
        discarded: Vec<String>,
    },
    /// Closed before, by close or since the sweep began: what close recorded then.
    AlreadyClosed(String),
    /// Not closed, and why: Decision::Refused's reason, the run is gone, or it changed since the preview of a
    /// Sweep::Given (close_all); a running run that was stopped to be closed says it was.
    Skipped(String),
    /// Its close failed; what it did before the failure stays done.
    Failed {
        /// Why it failed.
        error: String,
        /// The uncommitted changes that went with the run's worktree before the failure, one line of git status each;
        /// empty when the worktree is still there, or the run had none to lose.
        discarded: Vec<String>,
    },
}

/// A RunClosed as serve's POST /close answers it (RunServer's doc comment): {"run", "outcome", "detail",
/// "discarded"}, outcome "closed", "already closed", "skipped" or "failed", detail the Outcome's text, discarded empty
/// for an outcome that has none.
impl Serialize for RunClosed {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let (outcome, detail, discarded): (&str, &str, &[String]) = match &self.outcome {
            Outcome::Closed { done, discarded } => ("closed", done, discarded),
            Outcome::AlreadyClosed(closed) => ("already closed", closed, &[]),
            Outcome::Skipped(why) => ("skipped", why, &[]),
            Outcome::Failed { error, discarded } => ("failed", error, discarded),
        };
        let mut run = to.serialize_struct("RunClosed", 4)?;
        run.serialize_field("run", &self.run_id)?;
        run.serialize_field("outcome", outcome)?;
        run.serialize_field("detail", detail)?;
        run.serialize_field("discarded", discarded)?;
        run.end()
    }
}

/// A RunClosed read back from its serialized form, or from an item of a POST /close body, which gives a run of its
/// dry run back without its outcome: a missing outcome is "closed". discarded must be there, and is dropped for an
/// outcome that has none. Errors: a field is missing or not a string (discarded: a list of them), or outcome is none
/// of the four.
impl<'de> Deserialize<'de> for RunClosed {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            run: String,
            outcome: Option<String>,
            detail: String,
            discarded: Vec<String>,
        }
        let Wire { run, outcome, detail, discarded } = Wire::deserialize(from)?;
        let outcome = match outcome.as_deref().unwrap_or("closed") {
            "closed" => Outcome::Closed { done: detail, discarded },
            "already closed" => Outcome::AlreadyClosed(detail),
            "skipped" => Outcome::Skipped(detail),
            "failed" => Outcome::Failed { error: detail, discarded },
            other => return Err(D::Error::custom(format!("no outcome {other:?}"))),
        };
        Ok(RunClosed { run_id: run, outcome })
    }
}

/// What a dry run said closing a run would do and discard: its Plan::preview and Plan::discarded.
type Preview<'p> = (&'p str, &'p [String]);

/// What close does to one run, decided just before it is done (decide), so that a dry run says what closing would do.
enum Decision<'r> {
    /// The run is closed already: its id, and what close recorded then (RunState::closed_line).
    AlreadyClosed { run_id: &'r str, closed: &'r str },
    /// The run must not be closed now, and why, naming it: its state cannot be read (SavedRun::problem), it is the
    /// desktop app's and the Sweeper's acp is false (refuse_app_run), or it is still running or done but still ending (RunState::health, as a done run still ending may be deleting its refs itself,
    /// Workflow::clean_up_locks).
    Refused(OrchestratorError),
    /// The run is to be closed as the plan says.
    Close(Plan<'r>),
}

/// What closing a run would do to it, each step's object as it stood when decided.
struct Plan<'r> {
    /// The run's state as read.
    state: &'r RunState,
    /// Where the run's agents' place is closed.
    places: &'r dyn RunPlaces,
    /// True when the run is the desktop app's and still running: it is stopped through its socket first (stop_run),
    /// and the rest of the plan is what closing it will do once it is released as interrupted. Only a dry run carries
    /// such a plan out; a close stops the run and decides again (close_run, sweep_run).
    stop: bool,
    /// The run's place to close, as a message names it (RunPlaces::place); None when the run never had one or it is
    /// gone.
    place: Option<String>,
    /// What becomes of the run's worktree.
    worktree: WorktreeFate<'r>,
    /// True when the run's local refs (crate::state::refs_prefix) are to be deleted: it locked files, so it has or had
    /// refs, which a close that failed part way may have deleted already, or it has refs nonetheless, as its rounds'
    /// snapshots, which its end in done keeps, or a lock that failed after making its ref.
    refs: bool,
}

/// What close does to a run's worktree.
enum WorktreeFate<'r> {
    /// Nothing: the run has none (an in-place run, whose checkout is the human's), or a finished run's went with its
    /// pull request, or, holding nothing, when the run found nothing to publish.
    None,
    /// A finished run's worktree, at this path, holds a --no-pr run's change, or what a run with nothing to publish
    /// wrote in ignored files (RunState::nothing_to_publish), or git refused to remove it, so it stays.
    Kept(&'r str),
    /// A failed or stale run's worktree, at path, goes, and so may its branch.
    Discarded {
        path: &'r str,
        /// What goes with the worktree, one line of git status each, none for a clean one; None when the worktree is
        /// already gone.
        changes: Option<Vec<String>>,
        /// The run's branch and what becomes of it; None when the run has none or it is already gone. Looked at even
        /// with the worktree gone, as a close that failed at the branch must find it again.
        branch: Option<(&'r str, BranchFate)>,
    },
}

/// What close does to a discarded worktree's branch.
enum BranchFate {
    /// It is deleted: it holds no commit beyond the run's base, and the Builder never commits, so it has nothing to lose.
    Deleted,
    /// It stays, and why: it has commits beyond the base, or the run has no base to tell.
    Kept(String),
}

/// The `close` command in the project at cwd, run from world: close_run of the run run_ref names, or without one
/// close_all, each with dry_run changing nothing. Returns the exit status: EXIT_ERROR when a run of close_all failed,
/// else 0. Errors: as close_run's, or close_all's.
pub fn close_command(
    world: &Connected,
    cwd: &str,
    run_ref: Option<&str>,
    dry_run: bool,
) -> Result<i32, OrchestratorError> {
    let sweeper = Sweeper::of(world);
    match run_ref {
        Some(run_ref) => close_run(&sweeper, world.places, cwd, run_ref, dry_run).map(|_| 0),
        None => {
            let sweep = if dry_run { Sweep::DryRun } else { Sweep::Every };
            let runs = close_all(&sweeper, world.places, cwd, sweep)?;
            Ok(if runs.iter().any(|run| matches!(run.outcome, Outcome::Failed { .. })) { EXIT_ERROR } else { 0 })
        }
    }
}

/// Clean up after the run of the project at cwd that run_ref names, by its id or key, among those world's scope
/// reads, on world's host and in its agents' place (places), record what was done as the run's closed in its
/// state.json, so that resume refuses it, and return that. Says each step through world. With dry_run, change nothing:
/// say what would be discarded with the worktree and a line naming each thing closing would close, delete or keep
/// (Plan::preview), and return that line.
///
/// Every run loses its agents' place and its local refs (crate::state::refs_prefix), which hold the files its steps
/// locked and its rounds' snapshots and which nothing else deletes once it is closed. A failed or stale --worktree run also loses its worktree,
/// changes and all (listed first), and its branch if that holds no commit beyond the run's base. A finished run's
/// worktree, where it is still there, is a --no-pr run's change, a run's ignored files or one git refused to remove
/// (WorktreeFate::Kept), and an in-place run's checkout and branch are the human's to sort out, so both stay. Each step
/// skips what is already gone, so a close that failed part way can be run again; closed is recorded only once every
/// step has succeeded. A run already closed is left as it is, and its closed returned.
///
/// Errors: no run or several match run_ref (Sweeper::find); the run is Decision::Refused; its agents' backend or git
/// cannot tell what is there; a step fails; or the state.json changed since it was read.
pub fn close_run(
    world: &Sweeper,
    places: &dyn RunPlaces,
    cwd: &str,
    run_ref: &str,
    dry_run: bool,
) -> Result<String, OrchestratorError> {
    let run = world.find(cwd, run_ref)?;
    match decide(world, places, cwd, &run)? {
        Decision::AlreadyClosed { run_id, closed } => {
            world.say(&format!("run {run_id} is already closed: {closed}"));
            Ok(closed.to_string())
        }
        Decision::Refused(e) => Err(e),
        Decision::Close(plan) if plan.stop && !dry_run => {
            stop_run(world, cwd, plan.state)?;
            // Released now, so not stopped again.
            close_run(world, places, cwd, run_ref, dry_run)
        }
        Decision::Close(plan) => plan.close(world, cwd, dry_run),
    }
}

/// Close the runs of the project at cwd that sweep names as close_run does, or with Sweep::DryRun say what closing
/// each would do, then say a count of the runs closed (or to close), skipped and already closed, and failed if any;
/// a Sweeper::sweep, so each run is read again just before it is closed, and a raised Interrupt starts no further run
/// (the run being closed then finishes or fails as close_run would, and a second sweep finishes it).
///
/// A Sweep::Given names the runs an earlier DryRun of the project gave as Outcome::Closed, its other entries passed
/// over; each is closed only while closing it would still do just what the dry run said, discarding the same changes,
/// so that what goes is what was shown, and a run that changed since is skipped, saying what closing it would now do.
/// The changes are compared line by line of git status (crate::host::GIT_STATUS_ARGS), so a file listed may have
/// changed further, and ignored files, which git status does not list, go with the worktree unshown.
///
/// A Decision::Refused run is skipped with a line saying why, as is one that started running, or was removed, since
/// the sweep began; one already closed is only counted. A run whose close fails, or whose state.json cannot be read
/// at its turn or is not a JSON object naming its run, is Outcome::Failed with a line giving the error, and the rest
/// are still closed; one whose format or fields do not read (SavedRun::problem) is skipped as Decision::Refused.
///
/// Returns each run looked at, in order. Errors: as Sweeper::sweep's.
pub fn close_all(
    world: &Sweeper,
    places: &dyn RunPlaces,
    cwd: &str,
    sweep: Sweep<RunClosed>,
) -> Result<Vec<RunClosed>, OrchestratorError> {
    world.sweep(cwd, sweep, &Closing { world, places, cwd })
}

/// close_all's step: close's decision and action for one run, and its wording.
struct Closing<'c> {
    /// What the sweep talks to: the project's host, its scope, and where the run's lines are printed.
    world: &'c Sweeper<'c>,
    /// How each run's agents are reached from its saved state, to close their workspace.
    places: &'c dyn RunPlaces,
    /// The project's directory.
    cwd: &'c str,
}

impl Step for Closing<'_> {
    type Given = RunClosed;
    type Outcome = Outcome;

    fn given_id(given: &RunClosed) -> Option<&str> {
        matches!(given.outcome, Outcome::Closed { .. }).then_some(given.run_id.as_str())
    }

    fn act(&self, run: &SavedRun, given: Option<&RunClosed>, dry_run: bool) -> Outcome {
        let previewed = given.and_then(|run| match &run.outcome {
            Outcome::Closed { done, discarded } => Some((done.as_str(), &discarded[..])),
            _ => None,
        });
        sweep_run(self.world, self.places, self.cwd, run, dry_run, previewed)
            .unwrap_or_else(|e| Outcome::Failed { error: e.to_string(), discarded: vec![] })
    }

    fn gone(&self, run_id: &str) -> Outcome {
        gone(self.world, self.cwd, run_id)
    }

    fn unreadable(&self, _run_id: &str, error: OrchestratorError) -> Outcome {
        Outcome::Failed { error: error.to_string(), discarded: vec![] }
    }

    fn line(&self, run_id: &str, outcome: &Outcome) -> Option<String> {
        match outcome {
            Outcome::Skipped(why) => Some(format!("skipped: {why}")),
            Outcome::Failed { error, .. } => Some(format!("could not close run {run_id}: {error}")),
            Outcome::Closed { .. } | Outcome::AlreadyClosed(_) => None,
        }
    }

    fn count_line(&self, swept: &[RunClosed], dry_run: bool) -> String {
        let count = |of: fn(&Outcome) -> bool| swept.iter().filter(|r| of(&r.outcome)).count();
        let closed = count(|o| matches!(o, Outcome::Closed { .. }));
        let skipped = count(|o| matches!(o, Outcome::Skipped(_)));
        let already = count(|o| matches!(o, Outcome::AlreadyClosed(_)));
        let failed = count(|o| matches!(o, Outcome::Failed { .. }));
        let verb = if dry_run { "to close" } else { "closed" };
        let failures = if failed > 0 { format!(", {failed} failed") } else { String::new() };
        format!("{closed} {verb}, {skipped} skipped, {already} already closed{failures}")
    }
}

/// How long await_release waits for a run told to stop to be released: its orchestrator answers every pending
/// permission, cancels its agents' prompts, ends them and saves, which takes a few seconds.
const STOP_WAIT: Duration = Duration::from_secs(60);

/// Stop the desktop app's running run of state, of the project at cwd: tell it to (tell_stop), then wait for it to be
/// released (await_release). Errors: as theirs.
fn stop_run(world: &Sweeper, cwd: &str, state: &RunState) -> Result<(), OrchestratorError> {
    let told = Instant::now();
    tell_stop(world, state)?;
    await_release(world, cwd, &state.run_id, told)
}

/// One run stop_running stopped, or with a dry run would stop. Serialized, it is an item of serve's POST /stop answer
/// (RunServer's doc comment): {"run", "error"}.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunStopped {
    /// The run's id.
    #[serde(rename = "run")]
    pub run_id: String,
    /// Why it could not be stopped, as tell_stop or await_release says; None once it is released, and with a dry run.
    #[serde(rename = "error")]
    pub failure: Option<String>,
}

/// Stop every desktop app run (RunState::app_managed) of the project at cwd that world's scope reads as RUNNING, as
/// the app's "Stop all" does, or with only Some, that run alone if it is one of them, as the app's Stop of one run
/// does; with dry_run, only say which. Each is told to stop in turn (tell_stop), then each is
/// waited for until it is released as interrupted (await_release), for at most STOP_WAIT from when it was told, so
/// that the waits overlap rather than add up, and a run told late, after others' sockets were slow to answer, still
/// gets all of it. A run of herdr's is left running: its human stops it in its pane. Returns the runs, in run id
/// order, each with its failure, if any: one run that fails does not keep the others from stopping. Errors: the
/// project's runs cannot be read.
pub fn stop_running(
    world: &Sweeper,
    cwd: &str,
    only: Option<&str>,
    dry_run: bool,
) -> Result<Vec<RunStopped>, OrchestratorError> {
    let runs = world.scope.states(world.host, cwd)?;
    let mut running: Vec<&RunState> = runs
        .iter()
        .filter(|run| run.condition(world.machine).running_why().is_some())
        .filter_map(|run| run.state().ok().filter(|state| state.app_managed()))
        .filter(|state| only.is_none_or(|run_id| state.run_id == run_id))
        .collect();
    running.sort_by(|a, b| a.run_id.cmp(&b.run_id));
    let stopped = |state: &RunState, failure: Option<String>| RunStopped { run_id: state.run_id.clone(), failure };
    if dry_run {
        return Ok(running.into_iter().map(|state| stopped(state, None)).collect());
    }
    let told: Vec<_> = running
        .into_iter()
        .map(|state| {
            let at = Instant::now();
            (state, tell_stop(world, state).map(|()| at))
        })
        .collect();
    Ok(told
        .into_iter()
        .map(|(state, told)| {
            let released = told.and_then(|at| await_release(world, cwd, &state.run_id, at));
            stopped(state, released.err().map(|e| e.to_string()))
        })
        .collect())
}

/// Send `stop` to the socket of the desktop app's run of state (crate::acp::ask), and say so through world: its
/// orchestrator answers every pending permission `cancelled`, cancels its agents' prompts, and stops the run as a
/// Ctrl-C does (crate::acp's Commands::stop). Errors: the socket cannot be reached or refuses.
fn tell_stop(world: &Sweeper, state: &RunState) -> Result<(), OrchestratorError> {
    let run_id = &state.run_id;
    crate::acp::ask(&state.dir(), &json!({"stop": {}}))
        .map_err(|e| OrchestratorError(format!("cannot stop run {run_id}: {e}")))?;
    world.say(&format!("stopping run {run_id}"));
    Ok(())
}

/// Wait until the run run_id of the project at cwd, told to stop at told, is no longer RUNNING, read again by world's
/// scope, for at most STOP_WAIT from told. It is then released as interrupted, unless it was done (Workflow::run).
/// Errors: the run cannot be read again, or is gone; it is still running after STOP_WAIT, or when world's interrupt
/// is raised.
fn await_release(world: &Sweeper, cwd: &str, run_id: &str, told: Instant) -> Result<(), OrchestratorError> {
    loop {
        let run = world
            .scope
            .state(world.host, cwd, run_id)?
            .ok_or_else(|| OrchestratorError(format!("run {run_id} is gone since it was told to stop")))?;
        if run.condition(world.machine).running_why().is_none() {
            return Ok(());
        }
        if world.interrupt.is_raised() {
            return Err(OrchestratorError(format!("run {run_id} was told to stop; interrupted before it released")));
        }
        if told.elapsed() >= STOP_WAIT {
            return Err(OrchestratorError(format!(
                "run {run_id} was told to stop, but is still running after {} s",
                told.elapsed().as_secs()
            )));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The outcome of the run run_id of the project at cwd that is gone at its turn of a sweep, or that world's scope
/// leaves out: skipped, saying which.
fn gone(world: &Sweeper, cwd: &str, run_id: &str) -> Outcome {
    let gone = format!("its state.json was removed from {cwd}/{RUNS_DIR} since the sweep began");
    Outcome::Skipped(match world.scope {
        RunScope::Every => format!("run {run_id} is gone: {gone}"),
        RunScope::Inside => format!("run {run_id} is not shown: {gone}, or it leads out of there"),
    })
}

/// Close run, of the project at cwd, as close_all's sweep hands it (Sweeper::sweep), or with dry_run say what closing
/// it would do. With previewed, the done and discarded a dry run gave, a run whose plan no longer has that same done
/// and discarded is skipped (close_all says how closely they are compared). A close that fails is Outcome::Failed.
/// Errors: its agents' backend or git cannot tell what is there; a run stopped to be closed cannot be stopped or read
/// again (stop_then_sweep).
fn sweep_run(
    world: &Sweeper,
    places: &dyn RunPlaces,
    cwd: &str,
    run: &SavedRun,
    dry_run: bool,
    previewed: Option<Preview>,
) -> Result<Outcome, OrchestratorError> {
    let run_id = &run.shown().run_id;
    Ok(match decide(world, places, cwd, run)? {
        Decision::AlreadyClosed { closed, .. } => Outcome::AlreadyClosed(closed.to_string()),
        Decision::Refused(why) => Outcome::Skipped(why.to_string()),
        Decision::Close(plan) => {
            if previewed.is_some_and(|(done, discarded)| plan.preview() != done || plan.discarded() != discarded) {
                return Ok(Outcome::Skipped(format!(
                    "run {run_id} changed since the preview: closing it would now {}",
                    plan.preview()
                )));
            }
            if plan.stop && !dry_run {
                return stop_then_sweep(world, places, cwd, &plan, previewed.is_some());
            }
            match plan.close(world, cwd, dry_run) {
                Ok(done) => Outcome::Closed { done, discarded: plan.discarded().to_vec() },
                Err(e) => Outcome::Failed { error: e.to_string(), discarded: plan.discarded_by_now(world.host, cwd) },
            }
        }
    })
}

/// Stop the running run of plan, of the project at cwd, then read it again and close it as sweep_run does, decided
/// again once it is released; with previewed, what closing it discards then must be what the preview showed, or it is
/// skipped. Errors: as stop_run's and sweep_run's, and the run cannot be read again.
fn stop_then_sweep(
    world: &Sweeper,
    places: &dyn RunPlaces,
    cwd: &str,
    plan: &Plan,
    previewed: bool,
) -> Result<Outcome, OrchestratorError> {
    let run_id = &plan.state.run_id;
    let once_stopped = previewed.then(|| (plan.preview_once_stopped(), plan.discarded().to_vec()));
    stop_run(world, cwd, plan.state)?;
    let previewed = once_stopped.as_ref().map(|(done, discarded)| (done.as_str(), &discarded[..]));
    let outcome = match world.scope.state(world.host, cwd, run_id)? {
        Some(run) => sweep_run(world, places, cwd, &run, false, previewed)?,
        None => gone(world, cwd, run_id),
    };
    Ok(match outcome {
        Outcome::Skipped(why) => Outcome::Skipped(format!("run {run_id} was stopped, but not closed: {why}")),
        closed => closed,
    })
}

/// What closing run, of the project at cwd, would do now, as world's host and the run's agents' backend find it;
/// changes nothing. Errors: the backend or git cannot tell what is there.
fn decide<'r>(
    world: &Sweeper,
    places: &'r dyn RunPlaces,
    cwd: &str,
    run: &'r SavedRun,
) -> Result<Decision<'r>, OrchestratorError> {
    let host = world.host;
    let state = match run.state() {
        Ok(state) => state,
        Err(e) => return Ok(Decision::Refused(e)),
    };
    if let Some(closed) = state.closed_line() {
        return Ok(Decision::AlreadyClosed { run_id: &state.run_id, closed });
    }
    if let Err(e) = refuse_app_run(state, "close", world.acp) {
        return Ok(Decision::Refused(e));
    }
    // refuse_app_run passed an app-managed run already, which alone can be stopped from here. A run to stop is planned
    // as it will be once released: interrupted, and so failed unless done.
    let (stop, failed) = match run.condition(world.machine) {
        Condition::Running { ending, .. } if state.app_managed() => (true, !ending),
        Condition::Running { why, .. } => {
            return Ok(Decision::Refused(OrchestratorError(format!(
                "run {} is still running ({why}); stop it before closing it",
                state.run_id
            ))));
        }
        // Its orchestrator died mid-run, its work as unfinished as a failed run's. A done run stale while ending
        // finished its change.
        Condition::Stale { ending, .. } => (false, !ending),
        Condition::Failed(_) => (false, true),
        Condition::Finished { .. } => (false, false),
        Condition::Unreadable { .. } | Condition::Closed(_) => unreachable!("refused or closed above"),
    };
    // A stopped run's orchestrator ends its agents itself.
    let place = if stop { None } else { places.place(state)? };
    let worktree = match state.worktree.as_deref().filter(|w| !w.is_empty()) {
        Some(path) if failed => {
            let changes = match host.is_worktree(cwd, path)? {
                true => Some(git_status(host, path)?.lines().map(String::from).collect()),
                false => None,
            };
            WorktreeFate::Discarded { path, changes, branch: branch_fate(host, cwd, state)? }
        }
        Some(path) if host.is_worktree(cwd, path)? => WorktreeFate::Kept(path),
        _ => WorktreeFate::None,
    };
    // A run that locked nothing, in a cwd that is no git repository with a commit, such as a --no-pr run's, has no
    // refs, round snapshots included, and no git command runs for them.
    let refs = !state.locked.is_empty() || {
        let prefix = refs_prefix(&state.run_id);
        let unreadable =
            |e: OrchestratorError| OrchestratorError(format!("could not read the refs under {prefix}: {e}"));
        host.git_head(cwd)?.is_some() && !host.refs(cwd, &prefix).map_err(unreadable)?.is_empty()
    };
    Ok(Decision::Close(Plan { state, places, stop, place, worktree, refs }))
}

/// The branch in cwd of the failed run of state and what close does to it; None when it has none or it is gone.
fn branch_fate<'r>(
    host: &dyn Host,
    cwd: &str,
    state: &'r RunState,
) -> Result<Option<(&'r str, BranchFate)>, OrchestratorError> {
    let Some(branch) = state.branch.as_deref().filter(|b| !b.is_empty()) else { return Ok(None) };
    if host.branch_commit(cwd, branch)?.is_none() {
        return Ok(None);
    }
    let fate = match state.base.as_deref() {
        None => BranchFate::Kept("the run has no base to compare it with".to_string()),
        Some(base) => match host.commits_beyond(cwd, base, branch)? {
            0 => BranchFate::Deleted,
            n => BranchFate::Kept(format!("{n} commit{} beyond base", if n == 1 { "" } else { "s" })),
        },
    };
    Ok(Some((branch, fate)))
}

impl Plan<'_> {
    /// What closing records as the run's closed, the steps in order, such as "workspace closed; worktree deleted;
    /// branch deleted; refs deleted"; a desktop app's run's first step is "leftover agents ended" or "no agent left".
    fn summary(&self) -> String {
        let place = match (self.state.backend, self.place.is_some()) {
            (Backend::Herdr, true) => "workspace closed",
            (Backend::Herdr, false) => "workspace already gone",
            (Backend::Acp, true) => "leftover agents ended",
            (Backend::Acp, false) => "no agent left",
        };
        let mut done = vec![place.to_string()];
        match &self.worktree {
            WorktreeFate::None => {}
            WorktreeFate::Kept(path) => done.push(format!("worktree kept: {path}")),
            WorktreeFate::Discarded { changes, branch, .. } => {
                done.push(if changes.is_some() { "worktree deleted" } else { "worktree already gone" }.to_string());
                match branch {
                    Some((_, BranchFate::Deleted)) => done.push("branch deleted".to_string()),
                    Some((_, BranchFate::Kept(why))) => done.push(format!("branch kept: {why}")),
                    None => {}
                }
            }
        }
        if self.refs {
            done.push("refs deleted".to_string());
        }
        done.join("; ")
    }

    /// What closing would do, for a dry run: each step with what it acts on, such as "close workspace w1; delete
    /// worktree /proj/.octoflow-ai/worktrees/a1b2c3; delete branch orchestrator/a1b2c3; delete the refs under
    /// refs/orchestrator/a1b2c3/". summary is what closing records instead, once it is done.
    fn preview(&self) -> String {
        match self.stop {
            true => format!("stop it; {}", self.preview_once_stopped()),
            false => self.preview_once_stopped(),
        }
    }

    /// preview, but for the run's stop (Plan::stop): what closing it would do once it is released, as the plan
    /// decided again then previews it, when nothing else changed meanwhile.
    fn preview_once_stopped(&self) -> String {
        let mut steps = vec![];
        if let Some(place) = &self.place {
            steps.push(format!("close {place}"));
        }
        match &self.worktree {
            WorktreeFate::None => {}
            WorktreeFate::Kept(path) => steps.push(format!("keep worktree {path}")),
            WorktreeFate::Discarded { path, changes, branch } => {
                if changes.is_some() {
                    steps.push(format!("delete worktree {path}"));
                }
                match branch {
                    Some((branch, BranchFate::Deleted)) => steps.push(format!("delete branch {branch}")),
                    Some((branch, BranchFate::Kept(why))) => steps.push(format!("keep branch {branch}: {why}")),
                    None => {}
                }
            }
        }
        if self.refs {
            steps.push(format!("delete the refs under {}", refs_prefix(&self.state.run_id)));
        }
        if steps.is_empty() {
            steps.push("record it as closed; nothing else is left".to_string());
        }
        steps.join("; ")
    }

    /// Carry out the plan on the run of the project at cwd, or with dry_run only say what it would do, as close_run
    /// says; return its summary, or with dry_run its preview. Errors: as close_run's for a step or the record.
    fn close(&self, world: &Sweeper, cwd: &str, dry_run: bool) -> Result<String, OrchestratorError> {
        let (host, run_id) = (world.host, &self.state.run_id);
        if dry_run {
            let preview = self.preview();
            self.say_changes(world, "would discard");
            world.say(&format!("would close run {run_id}: {preview}"));
            return Ok(preview);
        }
        debug_assert!(!self.stop, "run {run_id} is closed only once stopped and decided again");
        let closed = self.summary();
        if let Some(place) = &self.place {
            self.places.end(self.state)?;
            world.say(&format!("closed {place}"));
        }
        if let WorktreeFate::Discarded { path, changes, branch } = &self.worktree {
            if changes.is_some() {
                self.say_changes(world, "discarding");
                host.remove_worktree(cwd, path, true)?;
                world.say(&format!("deleted worktree {path}"));
            }
            match branch {
                Some((branch, BranchFate::Deleted)) => {
                    host.delete_branch(cwd, branch)?;
                    world.say(&format!("deleted branch {branch}"));
                }
                Some((branch, BranchFate::Kept(why))) => world.say(&format!("kept branch {branch}: {why}")),
                None => {}
            }
        }
        if self.refs {
            let prefix = refs_prefix(run_id);
            let deleted = host
                .delete_refs(cwd, &prefix)
                .map_err(|e| OrchestratorError(format!("could not delete the refs under {prefix}: {e}")))?;
            if deleted {
                world.say(&format!("deleted the refs under {prefix}"));
            }
        }
        record_in_state(host, cwd, self.state, |s| s.closed = Some(closed.clone()), "the run was closed")?;
        world.say(&format!("closed run {run_id}: {closed}"));
        Ok(closed)
    }

    /// What goes with a discarded worktree: its uncommitted changes, one line of git status each; empty when the
    /// worktree is kept, clean or already gone, or the run has none.
    fn discarded(&self) -> &[String] {
        match &self.worktree {
            WorktreeFate::Discarded { changes: Some(changes), .. } => changes,
            _ => &[],
        }
    }

    /// What went with a discarded worktree by now, as discarded says, for a close that failed part way: empty while
    /// the worktree is still one.
    fn discarded_by_now(&self, host: &dyn Host, cwd: &str) -> Vec<String> {
        let WorktreeFate::Discarded { path, changes: Some(changes), .. } = &self.worktree else { return vec![] };
        // When git cannot tell, the changes are given as gone: a warning of a loss that did not happen costs less
        // than silence about one that did.
        match host.is_worktree(cwd, path) {
            Ok(true) => vec![],
            Ok(false) | Err(_) => changes.clone(),
        }
    }

    /// Say what goes with a discarded worktree, if anything does, under a line "<doing> in <worktree>:".
    fn say_changes(&self, world: &Sweeper, doing: &str) {
        if let (WorktreeFate::Discarded { path, .. }, [_, ..]) = (&self.worktree, self.discarded()) {
            world.say(&format!("{doing} in {path}:"));
            for line in self.discarded() {
                world.say(&format!("    {line}"));
            }
        }
    }
}

#[cfg(test)]
mod tests;
