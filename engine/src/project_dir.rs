//! Which directory is the project a command names: one per git checkout, so that every run that edits a checkout is
//! kept, and looked for, in one place.

use crate::constants::PROJECT_DIR;
use crate::error::OrchestratorError;
use crate::host::{nul_separated, run_states_in, Host, DEFAULT_TIMEOUT};
use crate::old_project_dir::OLD_PROJECT_DIR;
use crate::run_commands::RunCommands;
use crate::state::SavedRun;

/// The project a directory is in (find_project).
#[derive(Debug, PartialEq, Eq)]
pub struct Project {
    /// Its absolute directory, which holds PROJECT_DIR.
    pub dir: String,
    /// Why dir is a directory below its checkout's top level, for the human, and where to start a run instead: it
    /// holds runs an engine kept there that took each directory for a project of its own. Their files name one another
    /// by path, so they are managed there until they are forgotten, and no new run may start there. None for every
    /// other project.
    pub apart: Option<String>,
}

/// The project path is in on host, path as --cwd takes it (Host::resolve_dir): the top level of its git checkout, a
/// linked worktree or a submodule being a checkout of its own; path's own directory where that is the top level or
/// where git finds no checkout; or path's own directory for the reason Project::apart gives. The directory is named as
/// path names it, through a symlink or not. Errors: as Host::resolve_dir's; git cannot be run on host; the runs in
/// path's directory cannot be read.
pub fn find_project(host: &dyn Host, path: &str) -> Result<Project, OrchestratorError> {
    let dir = host.resolve_dir(path)?;
    let Some(top) = top_above(host, &dir)? else { return Ok(Project { dir, apart: None }) };
    // Runs under the old name are move_project_dir's to move to PROJECT_DIR, once it is given dir.
    let old_runs = || run_states_in(host, &dir, &format!("{OLD_PROJECT_DIR}/runs"));
    if host.run_states(&dir)?.is_empty() && old_runs()?.is_empty() {
        return Ok(Project { dir: top, apart: None });
    }
    let apart = format!(
        "{dir} holds runs of its own, from before a project was a whole checkout; they are managed there until they \
         are forgotten, and new runs start at the checkout's top level: give --cwd {top}"
    );
    Ok(Project { dir, apart: Some(apart) })
}

/// Each directory of the checkout dir is in that holds runs or may: dir itself first, then every other one git lists a
/// PROJECT_DIR in, whose runs share the checkout's working tree though find_project keeps them apart. A PROJECT_DIR
/// inside a directory git ignores as a whole is not found. Only dir outside a checkout. dir is absolute, as
/// Host::resolve_dir gives it. Errors: git cannot be run on host, or cannot list the checkout's files.
pub fn project_dirs(host: &dyn Host, dir: &str) -> Result<Vec<String>, OrchestratorError> {
    let mut dirs = vec![dir.to_string()];
    let top = top_above(host, dir)?.unwrap_or_else(|| dir.to_string());
    // The engine has git ignore everything in a PROJECT_DIR.
    let anywhere = format!(":(top,glob)**/{PROJECT_DIR}/**");
    let list = ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", "--full-name", "--"];
    let listed = host.git_run_verbatim(&top, &[&list[..], &[&anywhere]].concat(), DEFAULT_TIMEOUT)?;
    if listed.status != 0 {
        if host.git_run(dir, &["rev-parse", "--show-toplevel"], DEFAULT_TIMEOUT)?.status != 0 {
            return Ok(dirs);
        }
        return Err(OrchestratorError(format!("cannot look for runs in the checkout {top}: {}", listed.stderr.trim())));
    }
    for path in nul_separated(&listed.stdout) {
        let below = format!("/{path}");
        let Some((parent, _)) = below.split_once(&format!("/{PROJECT_DIR}/")) else { continue };
        let found = format!("{top}{parent}");
        if !dirs.contains(&found) {
            dirs.push(found);
        }
    }
    Ok(dirs)
}

/// A run checkout_runs found from one directory of its checkout.
pub struct CheckoutRun {
    pub saved: SavedRun,
    /// The absolute directory whose run it is, the only one a command finds it in; None for the one checkout_runs was
    /// given.
    other_dir: Option<String>,
}

impl CheckoutRun {
    /// How a hint words a command about this run, own being how it words one about a run of the directory
    /// checkout_runs was given.
    pub fn commands(&self, own: &RunCommands) -> RunCommands {
        self.other_dir.as_deref().map_or_else(|| own.clone(), |dir| own.in_project(dir))
    }
}

/// The runs of every directory project_dirs gives for dir, each directory's as Host::run_states gives them, dir's first.
/// Errors: as project_dirs' and Host::run_states'.
pub fn checkout_runs(host: &dyn Host, dir: &str) -> Result<Vec<CheckoutRun>, OrchestratorError> {
    let mut runs = vec![];
    for found in project_dirs(host, dir)? {
        let other_dir = (found != dir).then(|| found.clone());
        let saved = host.run_states(&found)?;
        runs.extend(saved.into_iter().map(|saved| CheckoutRun { saved, other_dir: other_dir.clone() }));
    }
    Ok(runs)
}

/// The top level of the checkout the absolute directory dir is below, named as dir names it; None for the top level
/// itself, and outside a checkout. Errors: git cannot be run on host.
fn top_above(host: &dyn Host, dir: &str) -> Result<Option<String>, OrchestratorError> {
    // The way up from a directory to its checkout's top level, empty at the top itself, and git's name for the top,
    // every symlink resolved.
    let ask = |dir: &str| -> Result<Option<(String, String)>, OrchestratorError> {
        let asked = host.git_run(dir, &["rev-parse", "--show-cdup", "--show-toplevel"], DEFAULT_TIMEOUT)?;
        let lines = asked.stdout.split_once('\n').filter(|_| asked.status == 0);
        Ok(lines.map(|(up, top)| (up.to_string(), top.strip_suffix('\n').unwrap_or(top).to_string())))
    };
    let Some((up, top)) = ask(dir)?.filter(|(up, _)| !up.is_empty()) else { return Ok(None) };
    // Going up by name leads elsewhere when dir's name goes through a symlink inside the checkout.
    let named = host.resolve_dir(&format!("{dir}/{up}")).ok();
    let Some(named) = named else { return Ok(Some(top)) };
    let is_top = ask(&named)?.is_some_and(|(up, its_top)| up.is_empty() && its_top == top);
    Ok(Some(if is_top { named } else { top }))
}

#[cfg(test)]
mod tests;
