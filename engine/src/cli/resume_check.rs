//! Whether resume would take up a saved run (resume_gate), and whether it would find anything left to do there
//! (resumable): what resume checks first, and what list and serve ask of a run before offering its resume.

use super::refuse_app_run;
use crate::error::OrchestratorError;
use crate::pipeline::Pipeline;
use crate::runs::{Condition, ThisMachine};
use crate::state::{RunState, SavedRun};

/// run's saved state and its workflow, as resume takes the run up before its flags apply, with its health judged
/// from machine (RunState::health); acp is resume's --acp and force its --force.
///
/// Errors: its state cannot be read (SavedRun::problem), or its saved workflow or prompts; it is the desktop app's and
/// acp is false (refuse_app_run), or its agents run in herdr and acp is true; it was closed; or it looks alive and
/// force is false.
pub(crate) fn resume_gate<'r>(
    run: &'r SavedRun,
    acp: bool,
    force: bool,
    machine: ThisMachine,
) -> Result<(&'r RunState, Pipeline), OrchestratorError> {
    let state = run.state()?;
    refuse_app_run(state, "resume", acp)?;
    // The resume's agents are the ones --acp picks, so they must be the run's backend's even where none starts: a done
    // run's ending counts its tokens through them (Workflow::count_tokens), past the check Agents::open makes.
    if acp && !state.app_managed() {
        return Err(OrchestratorError(format!(
            "run {} runs its agents in herdr, not over ACP; resume it without --acp",
            state.run_id
        )));
    }
    let condition = run.condition(machine);
    // Not even with --force: close may have deleted its worktree and branch.
    if let Condition::Closed(_) = condition {
        return Err(OrchestratorError(format!("run {} was closed; start a new run", state.run_id)));
    }
    let pipeline = state.pipeline()?;
    if let (Condition::Running { why, .. }, false) = (condition, force) {
        return Err(OrchestratorError(format!(
            "run {} looks alive ({why}); pass --force to take it over",
            state.run_id
        )));
    }
    Ok((state, pipeline))
}

/// Ok when a resume of run, without --force, would take it up (resume_gate, with the --acp its backend needs) and
/// find something left to do: any run but a Finished one with no ending left (Condition::Finished), whose ending
/// Workflow::run would only find whole. machine is resume_gate's.
///
/// Errors: why not, resume_gate's or that the run is finished.
pub fn resumable(run: &SavedRun, machine: ThisMachine) -> Result<(), OrchestratorError> {
    let acp = run.shown().app_managed();
    let (state, _) = resume_gate(run, acp, false, machine)?;
    if run.condition(machine) == (Condition::Finished { ending_left: false }) {
        return Err(OrchestratorError(format!("run {} is finished; nothing is left to resume", state.run_id)));
    }
    Ok(())
}
