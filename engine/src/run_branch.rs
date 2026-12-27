//! What becomes of the branch a run saved once the run is done with it: the one rule by which close and the end of a run
//! with nothing to publish tell a branch that may be deleted from one that is not the run's, or that holds commits.

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::pull_request::is_branch_of;
use crate::state::RunState;

/// What becomes of a run's saved branch (RunState::branch).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum BranchFate {
    /// The caller is to delete it: the run made it, and it holds no commit beyond where the run's work starts
    /// (RunState::work_start), so nothing is lost with it.
    Deleted,
    /// It stays, and why: the run did not make it, or a second run of the project may have; git would not delete it, as
    /// a worktree that stays holds it (Host::checked_out_branches), or one that is gone does by git's records
    /// (Host::gone_worktree_holding); it has commits beyond where the run's work starts; or the run has no base to tell.
    Kept(String),
}

/// The branch in cwd, the project's directory on host, that the run of state saved, and what becomes of it; None when
/// it saved none or the branch is gone. discarded is the worktree the caller removes before the branch, by its path as
/// RunWorktree gives it, or None when it removes none. Changes nothing. Errors: git or the shell cannot tell.
pub(crate) fn branch_fate<'r>(
    host: &dyn Host,
    cwd: &str,
    state: &'r RunState,
    discarded: Option<&str>,
) -> Result<Option<(&'r str, BranchFate)>, OrchestratorError> {
    let Some(branch) = state.branch.as_deref() else { return Ok(None) };
    if host.branch_commit(cwd, branch)?.is_none() {
        return Ok(None);
    }
    let kept = |why: String| Ok(Some((branch, BranchFate::Kept(why))));
    if !is_branch_of(branch, &state.run_id) {
        return kept(format!("not one the run made, whose name ends with the run's key, {}", state.key()));
    }
    let checked_out = host.checked_out_branches(cwd)?;
    let mut holders = checked_out.get(branch).into_iter().flatten();
    if let Some(at) = holders.find(|at| Some(at.as_str()) != discarded) {
        return kept(format!("checked out in {at}"));
    }
    if let Some(run) = host.other_runs_with_key(cwd, &state.run_id)?.first() {
        return kept(format!("run {run} has the same key, so it may be that run's"));
    }
    let Some(start) = state.work_start() else {
        return kept("the run has no base to compare it with".to_string());
    };
    match host.commits_beyond(cwd, start, branch)? {
        0 => {}
        n => return kept(format!("{n} commit{} beyond the run's start", if n == 1 { "" } else { "s" })),
    }
    // The human may only have moved that worktree, so git is not made to forget it.
    if let Some(at) = host.gone_worktree_holding(cwd, branch)? {
        return kept(format!("git has it checked out in {at}, which is gone"));
    }
    Ok(Some((branch, BranchFate::Deleted)))
}
