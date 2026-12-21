//! Which directory is the project a command names: one per git checkout, so that every run that edits a checkout is
//! kept, and looked for, in one place.

use crate::error::OrchestratorError;
use crate::host::{Host, DEFAULT_TIMEOUT};
use crate::state::run_key;

/// The project a directory is in (find_project).
#[derive(Debug, PartialEq, Eq)]
pub struct Project {
    /// Its absolute directory, which holds PROJECT_DIR.
    pub dir: String,
    /// Why dir is a directory below its checkout's top level, for the human: it holds runs that are not closed, kept
    /// there by an engine that took each directory for a project of its own. Nothing else would find those runs, so
    /// they are managed there until they are closed; no new run may start there, since the runs of the rest of the
    /// checkout do not see it. None for every other project.
    pub apart: Option<String>,
}

/// The project path is in on host, path as --cwd takes it (Host::resolve_dir): the top level of its git checkout, a
/// linked worktree or a submodule being a checkout of its own; path's own directory where that is the top level, by
/// the name path gives it, or where git finds no checkout; or path's own directory for the reason Project::apart
/// gives. Errors: as Host::resolve_dir's; git cannot be run on host; the runs in path's directory cannot be read.
pub fn find_project(host: &dyn Host, path: &str) -> Result<Project, OrchestratorError> {
    let dir = host.resolve_dir(path)?;
    // The first line is the way up to the top level, empty at the top itself.
    let asked = host.git_run(&dir, &["rev-parse", "--show-cdup", "--show-toplevel"], DEFAULT_TIMEOUT)?;
    let top = asked.stdout.split_once('\n').filter(|(up, _)| asked.status == 0 && !up.is_empty());
    let Some(top) = top.map(|(_, top)| top.strip_suffix('\n').unwrap_or(top).to_string()) else {
        return Ok(Project { dir, apart: None });
    };
    let runs = host.run_states(&dir)?;
    let open: Vec<&str> =
        runs.iter().map(|r| r.shown()).filter(|s| !s.is_closed()).map(|s| run_key(&s.run_id)).collect();
    if open.is_empty() {
        return Ok(Project { dir: top, apart: None });
    }
    let apart = format!(
        "{dir} holds runs of its own that are not closed: {}; close them there, and its project is the whole checkout, \
         {top}",
        open.join(", ")
    );
    Ok(Project { dir, apart: Some(apart) })
}

#[cfg(test)]
mod tests;
