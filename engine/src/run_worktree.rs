//! Which worktree a run's saved state leads to, and whether it is the run's own: to remove, the one rule by which
//! close, prune, a run's end and a fix round's end tell a worktree they may remove from one that is another run's or
//! the human's (run_worktree); and to work in (check_works_in_own). A worktree reached through a link below the
//! project, or at a place two runs share, is the run's to work in, but may hold what is not the run's, so it is not
//! removed.

use crate::constants::{STATE_FILE, WORKTREES_DIR};
use crate::error::OrchestratorError;
use crate::host::Host;
use crate::state::RunState;

/// What is at the worktree a run saved (RunState::worktree). A path here is the worktree's as Host::worktree_at gives
/// it, so it equals one Host::checked_out_branches gives, and may be spelled otherwise than the saved one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum RunWorktree {
    /// The run saved none: it works in the project's checkout.
    None,
    /// No worktree of the project's repository is there any more.
    Gone,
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

/// What is at the worktree state saved, for a run of the project at cwd, on host. cwd and the saved path may each
/// spell the project's path their own way, such as through a symbolic link; a link below the project, at the run's own
/// worktree or a directory it is in, does not make the worktree it leads to the run's. Errors: git or the shell cannot
/// tell.
pub(crate) fn run_worktree(host: &dyn Host, cwd: &str, state: &RunState) -> Result<RunWorktree, OrchestratorError> {
    let Some(saved) = state.worktree.as_deref() else { return Ok(RunWorktree::None) };
    let Some(there) = host.worktree_at(cwd, saved)? else { return Ok(RunWorktree::Gone) };
    // Only the project's path is resolved: what is below it could be a link to other worktrees.
    let own = host.physical_dir(cwd)?.map(|project| state.own_worktree(&project));
    if own.as_ref() != Some(&there) {
        let place = format!("{WORKTREES_DIR}/{}", state.key());
        // That it is kept is settled: a place that cannot be entered only leaves the link unmentioned.
        let linked = host.physical_dir(&state.own_worktree(cwd)).is_ok_and(|at| at.as_ref() == Some(&there));
        let why = if linked {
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

/// Ok when the run of state, of the project at cwd, on host, would work in no worktree but its own: the one at the
/// run's own place (RunState::own_worktree), whether or not the project or a directory below it that the place is in
/// is a symbolic link. So neither the path state saved nor the place leads to another worktree; that nothing is there
/// yet is fine. Errors: one of them does, the error naming that worktree and what the human changes for a resume to
/// give the run a worktree of its own; git or the shell cannot tell.
pub(crate) fn check_works_in_own(host: &dyn Host, cwd: &str, state: &RunState) -> Result<(), OrchestratorError> {
    let own = state.own_worktree(cwd);
    let holding = host.physical_dir(&format!("{cwd}/{WORKTREES_DIR}"))?;
    let place = holding.map(|dir| format!("{dir}/{}", state.key()));
    let is_other = |there: &String| place.as_ref() != Some(there);
    // The place itself is looked at too, as it may be a link.
    let at_place = host.worktree_at(cwd, &own)?.filter(is_other);
    let at_saved = match state.worktree.as_deref().filter(|saved| *saved != own) {
        Some(saved) => host.worktree_at(cwd, saved)?.filter(is_other),
        None => None,
    };
    let (there, why, remedy) = if let Some(there) = at_place {
        (there, format!("{own} is a symbolic link to it"), "remove that link".to_string())
    } else if let Some(there) = at_saved {
        let state_path = format!("{}/{STATE_FILE}", state.dir());
        (there, format!("that goes at {own}"), format!("set \"worktree\" to \"{own}\" in {state_path}"))
    } else {
        return Ok(());
    };
    // Git checks a branch out in one worktree only.
    let checked_out = host.checked_out_branches(cwd)?;
    let held = state.branch.as_ref().filter(|b| checked_out.get(*b).is_some_and(|trees| trees.contains(&there)));
    let switch = held.map(|branch| format!("check something other than {branch} out there, ")).unwrap_or_default();
    Err(OrchestratorError(format!(
        "run {} does not work in worktree {there}, which is not its own ({why}); {switch}{remedy} and resume the run",
        state.run_id
    )))
}

#[cfg(test)]
mod tests;
