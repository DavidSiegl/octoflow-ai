//! Which worktree a run's saved state leads to, and whether it is the run's own: to remove, the one rule by which
//! close, prune, a run's end and a fix round's end tell a worktree they may remove from one that is another run's or
//! the human's (run_worktree); and to work in (refused_worktree). A worktree reached through a link below the
//! project, or at a place two runs share, is the run's to work in, but may hold what is not the run's, so it is not
//! removed.

use crate::constants::{STATE_FILE, WORKTREES_DIR};
use crate::error::OrchestratorError;
use crate::host::{shlex_quote, Host};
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

/// What a run is about to do in its worktree, and so what it goes on from there.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Work<'a> {
    /// Its steps, or publishing what they made, on from where its work starts (RunState::work_start). Round 0 makes the
    /// worktree if there is none; from round 1 on it holds the run's change, and nothing makes it again.
    Steps,
    /// A fix round answering head, the full commit id of the pull request's head, which makes the worktree there if
    /// there is none.
    FixRound { head: &'a str },
}

/// Why a run does not work where its saved state leads, as the human is told it, with what they do about it.
#[derive(Clone, Debug)]
pub(crate) struct Refusal {
    pub(crate) error: OrchestratorError,
    /// Whether the error has the human make the run's own worktree, which nothing has set up then.
    pub(crate) tree_by_hand: bool,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.error.fmt(f)
    }
}

/// Why the run of state, of the project at cwd, on host, must not do work: it would do it in a worktree that is not its
/// own. None when it would work at the run's own place (RunState::own_worktree), whether or not the project or a
/// directory below it that the place is in is a symbolic link: neither the path state saved nor the place leads to
/// another worktree; that nothing is there yet is fine. The refusal names that worktree and what the human does, in
/// order, for a resume to go on with work in a worktree of the run's own; for that the run's branch is fetched if this
/// clone lacks the commit work goes on from, by fetch, the way the run fetches a branch of origin's into this clone.
/// Errors: fetch's; git or the shell cannot tell.
pub(crate) fn refused_worktree(
    host: &dyn Host,
    cwd: &str,
    state: &RunState,
    work: Work,
    fetch: impl Fn(&str) -> Result<String, OrchestratorError>,
) -> Result<Option<Refusal>, OrchestratorError> {
    let own = state.own_worktree(cwd);
    let holding = host.physical_dir(&format!("{cwd}/{WORKTREES_DIR}"))?;
    let place = holding.map(|dir| format!("{dir}/{}", state.key()));
    let is_other = |there: &String| place.as_ref() != Some(there);
    // The place itself is looked at too, as it may be a link.
    let at_place = host.worktree_at(cwd, &own)?;
    let own_there = at_place.as_ref().is_some_and(|there| !is_other(there));
    let at_saved = match state.worktree.as_deref().filter(|saved| *saved != own) {
        Some(saved) => host.worktree_at(cwd, saved)?.filter(is_other),
        None => None,
    };
    let (there, why, remedy) = if let Some(there) = at_place.filter(is_other) {
        // Git has a worktree that was moved without it, a link left in its place, registered at that place still, and
        // makes no other there while it does.
        let remedy = format!("remove that link, run `git worktree repair {}` in {cwd}", shlex_quote(&there));
        (there, format!("{own} is a symbolic link to it"), remedy)
    } else if let Some(there) = at_saved {
        let state_path = format!("{}/{STATE_FILE}", state.dir());
        (there, format!("that goes at {own}"), format!("set \"worktree\" to \"{own}\" in {state_path}"))
    } else {
        return Ok(None);
    };
    let from = match work {
        Work::FixRound { head } => Some((head, "the pull request's head")),
        // A run stopped as it made its branch has no base yet, which work_start asks for.
        Work::Steps => {
            state.start_commit.as_deref().or(state.work_start()).map(|start| (start, "where the run's work starts"))
        }
    };
    let branch = match state.branch.as_deref() {
        Some(branch) if host.branch_commit(cwd, branch)?.is_some() => Some(branch),
        _ => None,
    };
    let mut steps = match branch {
        Some(branch) => branch_steps(host, cwd, branch, &there, from, fetch)?,
        None => vec![],
    };
    steps.push(remedy);
    let mut tree_by_hand = false;
    if let (Work::Steps, false) = (work, own_there) {
        let checkout = match (branch, from) {
            (Some(branch), _) => Some(shlex_quote(branch)),
            (None, Some((start, _))) if state.round > 0 => Some(format!("--detach {start}")),
            // Round 0 makes it.
            _ => None,
        };
        if let Some(checkout) = checkout {
            tree_by_hand = true;
            steps.push(format!(
                "make the run's own worktree by `git worktree add {} {checkout}` in {cwd}, bring over what in {there} \
                 is the run's change",
                shlex_quote(&own)
            ));
        }
    }
    let error = OrchestratorError(format!(
        "run {} does not work in worktree {there}, which is not its own ({why}); {} and resume the run",
        state.run_id,
        steps.join(", ")
    ));
    Ok(Some(Refusal { error, tree_by_hand }))
}

/// What the human does first about branch, the run's local one, when the run is refused the worktree there, as steps of
/// refused_worktree's error, in order: check something else out there where it has branch checked out, and keep commits
/// that are not the run's off branch, where it has any beyond from, the commit the run goes on from and what that is.
/// Empty when there is nothing to do. fetch and the errors are as refused_worktree's.
fn branch_steps(
    host: &dyn Host,
    cwd: &str,
    branch: &str,
    there: &str,
    from: Option<(&str, &str)>,
    fetch: impl Fn(&str) -> Result<String, OrchestratorError>,
) -> Result<Vec<String>, OrchestratorError> {
    let mut steps = vec![];
    // Git checks a branch out in one worktree only, and moves none that is checked out.
    if host.checked_out_branches(cwd)?.get(branch).is_some_and(|trees| trees.iter().any(|tree| tree == there)) {
        steps.push(format!("check something other than {branch} out there"));
    }
    // The run would take a commit made there for its own, and push it.
    if let Some((commit, what)) = from {
        if holds_more_than(host, cwd, branch, commit, fetch)? {
            steps.push(format!(
                "if the commits on {branch} that {commit}, {what}, lacks are not the run's own, keep them on another \
                 branch and move {branch} back to {commit}"
            ));
        }
    }
    Ok(steps)
}

/// Whether the local branch has a commit that head, a full commit id, does not hold; false when there is no local
/// branch. The branch is fetched first, by fetch as refused_worktree is given it, if the clone at cwd lacks head; a
/// head it still lacks, as one replaced at origin since, counts as holding none of the branch. Errors: git's, and the
/// fetch's.
fn holds_more_than(
    host: &dyn Host,
    cwd: &str,
    branch: &str,
    head: &str,
    fetch: impl Fn(&str) -> Result<String, OrchestratorError>,
) -> Result<bool, OrchestratorError> {
    let Some(at) = host.branch_commit(cwd, branch)? else { return Ok(false) };
    if !host.has_commit(cwd, head)? {
        fetch(branch)?;
        if !host.has_commit(cwd, head)? {
            return Ok(true);
        }
    }
    Ok(!host.is_ancestor(cwd, &at, head)?)
}

#[cfg(test)]
mod tests;
