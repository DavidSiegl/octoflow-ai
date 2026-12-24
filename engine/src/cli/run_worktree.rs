//! Which worktree a run's saved state leads to, and whether it is the run's own: the one rule by which close and prune
//! tell a worktree they may remove from one that is another run's or the human's.

use crate::constants::WORKTREES_DIR;
use crate::error::OrchestratorError;
use crate::host::Host;
use crate::state::RunState;

/// What is at the worktree a run saved (RunState::worktree). A path here is the worktree's as Host::worktree_at gives
/// it, so it equals one Host::checked_out_branches gives, and may be spelled otherwise than the saved one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RunWorktree {
    /// The run saved none: it works in the project's checkout.
    None,
    /// No worktree of the project's repository is there any more, nor where the run's own goes.
    Gone,
    /// A worktree is at this path, where the run's own goes, but git does not have it registered there, as after the
    /// project was moved: git cannot tell what is in it until `git worktree repair`.
    Unregistered(String),
    /// The run's own, at this path: where a --worktree run puts it (RunState::own_worktree), and no other run of the
    /// project would.
    Own(String),
    /// A worktree of the project's repository that cannot be told to be the run's own, such as another run's or one
    /// made by hand: what is in it is not the run's to discard.
    Other {
        /// Where it is.
        path: String,
        /// Why it is not taken for the run's own, to follow its path in brackets.
        why: String,
    },
}

/// What is at the worktree state saved, or when nothing is there any more, as after the project was moved, where the
/// run's own goes now, for a run of the project at cwd, on host. cwd and the saved path may each
/// spell the project's path their own way, such as through a symbolic link; a link below the project, at the run's own
/// worktree or a directory it is in, does not make the worktree it leads to the run's. Errors: git or the shell cannot
/// tell.
pub(super) fn run_worktree(host: &dyn Host, cwd: &str, state: &RunState) -> Result<RunWorktree, OrchestratorError> {
    let Some(saved) = state.worktree.as_deref() else { return Ok(RunWorktree::None) };
    let own_place = state.own_worktree(cwd);
    let there = match host.worktree_at(cwd, saved)? {
        Some(there) => there,
        None => match host.worktree_at(cwd, &own_place)? {
            Some(there) => there,
            None if host.exists(&format!("{own_place}/.git"))? => return Ok(RunWorktree::Unregistered(own_place)),
            None => return Ok(RunWorktree::Gone),
        },
    };
    // Only the project's path is resolved: what is below it could be a link to other worktrees.
    let own = host.physical_dir(cwd)?.map(|project| state.own_worktree(&project));
    if own.as_ref() != Some(&there) {
        let place = format!("{WORKTREES_DIR}/{}", state.key());
        let why = if host.physical_dir(&own_place)?.as_ref() == Some(&there) {
            format!("{place} leads there through a symbolic link, so it may not be the run's own")
        } else {
            format!("not the run's own, which goes at {place}")
        };
        return Ok(RunWorktree::Other { path: there, why });
    }
    if let Some(run) = host.other_runs_with_key(cwd, &state.run_id)?.first() {
        let why = format!("run {run} has the same key, so it may be that run's");
        return Ok(RunWorktree::Other { path: there, why });
    }
    Ok(RunWorktree::Own(there))
}

#[cfg(test)]
mod tests;
