//! Which worktree a run's saved state leads to, and whether it is the run's own: the one rule by which close and prune
//! tell a worktree they may remove from one that is another run's or the human's.

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::state::RunState;

/// What is at the worktree a run saved (RunState::worktree). A path here is the worktree's as git lists it, without
/// symbolic links, so it equals the one Host::checked_out_branches gives, and may be spelled otherwise than the saved
/// one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RunWorktree {
    /// The run saved none: it works in the project's checkout.
    None,
    /// No worktree of the project's repository is there any more.
    Gone,
    /// The run's own, at this path: where a --worktree run puts it (RunState::own_worktree).
    Own(String),
    /// Another worktree of the project's repository, at this path, such as another run's or one made by hand: what is
    /// in it is not the run's to discard.
    Other(String),
}

/// What is at the worktree state saved, for a run of the project at cwd, on host. cwd and the saved path may each
/// spell the project's path their own way, such as through a symbolic link; a link in the place of the run's own
/// worktree itself does not make the worktree it leads to the run's. Errors: git or the shell cannot tell.
pub(super) fn run_worktree(host: &dyn Host, cwd: &str, state: &RunState) -> Result<RunWorktree, OrchestratorError> {
    let Some(saved) = state.worktree.as_deref() else { return Ok(RunWorktree::None) };
    let Some(there) = host.worktree_at(cwd, saved)? else { return Ok(RunWorktree::Gone) };
    let own = state.own_worktree(cwd);
    // Only the directory it is in is resolved, not its own name, which could be a link to another worktree.
    let (dir, name) = own.rsplit_once('/').unwrap_or_default();
    let is_own = host.physical_dir(dir)?.is_some_and(|dir| format!("{dir}/{name}") == there);
    Ok(if is_own { RunWorktree::Own(there) } else { RunWorktree::Other(there) })
}

#[cfg(test)]
mod tests;
