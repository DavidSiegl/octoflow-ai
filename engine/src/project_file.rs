//! A project's own settings, the file `octoflow.toml` at its repository's top level (docs/usage.md, "Preparing a
//! worktree"):
//!
//! ```text
//! [worktree]
//! setup = "npm ci"      # optional: run by sh in each worktree the engine makes for a run
//! ```
//!
//! It is read as a commit has it, never from a working tree, so what it says is decided by whoever may merge to the
//! run's base: neither an uncommitted edit nor the run's own change counts.

use serde_json::Value;

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::workflow_file::{check_keys, parse_toml};

/// The file's path, relative to the repository's top level.
const PROJECT_FILE: &str = "octoflow.toml";

/// The shell command that makes a fresh worktree of the project usable, as `octoflow.toml` in commit, a commit of
/// cwd's repository, names it; None when commit has no such file, or the file names none.
///
/// Errors, naming the file and the commit: the file is not TOML, or holds a key it does not take or a value of the
/// wrong type, anywhere in it, the key named; git cannot read commit.
pub fn setup_command(host: &dyn Host, cwd: &str, commit: &str) -> Result<Option<String>, OrchestratorError> {
    let Some(bytes) = host.file_at(cwd, commit, PROJECT_FILE)? else { return Ok(None) };
    let text = String::from_utf8(bytes).map_err(|e| format!("it is not UTF-8: {}", e.utf8_error()));
    text.and_then(|text| parse(&text)).map_err(|why| {
        let short: String = commit.chars().take(12).collect();
        OrchestratorError(format!("{PROJECT_FILE} at {short}, the run's base: {why}"))
    })
}

/// The setup command text, an octoflow.toml's, names; what is wrong with the text otherwise.
fn parse(text: &str) -> Result<Option<String>, String> {
    let file = parse_toml(text)?;
    let Value::Object(file) = file else { return Err("it is not a table".into()) };
    check_keys(&file, &["worktree"], "the file")?;
    let worktree = match file.get("worktree") {
        None => return Ok(None),
        Some(Value::Object(worktree)) => worktree,
        Some(_) => return Err("worktree must be a table, [worktree]".into()),
    };
    check_keys(worktree, &["setup"], "[worktree]")?;
    match worktree.get("setup") {
        None => Ok(None),
        Some(Value::String(command)) => Ok(Some(command.clone())),
        Some(_) => Err("[worktree]: setup must be a string".into()),
    }
}

#[cfg(test)]
mod tests;
