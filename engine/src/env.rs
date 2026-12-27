//! The environment the engine gives the processes it starts, and where its configuration lives (ConfigDir).

use std::ffi::OsString;
use std::fs::File;
use std::io::Read;

use crate::constants::{GIT_PATHSPEC_ENV, GIT_REPOSITORY_ENV};

/// The variable, as (name, value), that has each git of the engine and of its agents read a commit as it was made,
/// whatever `git replace` says of it in the clone: so what the engine judges, an agent reviews and a push sends are one
/// change. A commit's parents in the clone's grafts file are another matter, left out only of the engine's own git
/// commands (host::process::TRUE_PARENTS). child_env sets it; what reaches a process by another way than its parent's
/// environment, as over SSH or in a herdr pane, is given it there.
pub(crate) const COMMITS_AS_MADE: (&str, &str) = ("GIT_NO_REPLACE_OBJECTS", "1");

/// The environment for what the orchestrator runs on a project: its own, without GIT_PATHSPEC_ENV and
/// GIT_REPOSITORY_ENV, and with COMMITS_AS_MADE. The commands of a ProcessHost get it, git, gh and scripts among them,
/// herdr's CLI, and the agents the engine starts itself, over ACP, with their adapters' installs. The human's notify
/// command, the desktop notification and the engine's own child runs get the engine's environment as it is; a child run
/// makes this one of it for its own commands.
///
/// So the git the orchestrator runs reads each pathspec in its default syntax, and the repository at the directory it
/// runs in, whatever the user exported. An agent does not inherit those variables either, but in herdr its pane's shell
/// reads the user's startup files and takes any they set. Over SSH this is the local ssh process's environment; the
/// remote git reads the remote shell's.
pub fn child_env() -> Vec<(OsString, OsString)> {
    child_env_of(std::env::vars_os())
}

/// What child_env gives where vars are the orchestrator's own variables: those it keeps in their order, then
/// COMMITS_AS_MADE.
pub(crate) fn child_env_of(vars: impl Iterator<Item = (OsString, OsString)>) -> Vec<(OsString, OsString)> {
    let (name, value) = COMMITS_AS_MADE;
    let kept = vars.filter(|(k, _)| k != name && !GIT_PATHSPEC_ENV.iter().chain(&GIT_REPOSITORY_ENV).any(|w| k == w));
    kept.chain([(name.into(), value.into())]).collect()
}

/// The name of the configuration directory ConfigDir::from_env finds in $XDG_CONFIG_HOME or ~/.config. Only this
/// name is read: a directory under the product's earlier name is not a fallback (docs/releases has the move).
pub const CONFIG_DIR_NAME: &str = "octoflow-ai";

/// The orchestrator's own configuration directory, on the machine it runs on, and where in it each of its files is:
/// the prompt files, the workflow files, and the desktop app's setup marker and close choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigDir {
    /// The directory's path, without a trailing "/".
    path: String,
}

impl ConfigDir {
    /// The configuration directory of the user running the engine: CONFIG_DIR_NAME in $XDG_CONFIG_HOME when
    /// that is an absolute path, else in ~/.config, ~ being $HOME, or without it the user's home in /etc/passwd.
    pub fn from_env() -> ConfigDir {
        ConfigDir::for_env(&|name| std::env::var(name).ok(), &passwd_home)
    }

    /// from_env for the environment env gives, by variable name, and home, the user's home without HOME.
    fn for_env(env: &dyn Fn(&str) -> Option<String>, home: &dyn Fn() -> Option<String>) -> ConfigDir {
        ConfigDir::at(&xdg_dir(env, home, "XDG_CONFIG_HOME", ".config"))
    }

    /// The configuration directory at path.
    pub fn at(path: &str) -> ConfigDir {
        let trimmed = path.trim_end_matches('/');
        ConfigDir { path: if trimmed.is_empty() { "/".to_string() } else { trimmed.to_string() } }
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Where a new run finds its prompt files, NAME.md for the Prompt named NAME (crate::prompts).
    pub fn prompts_dir(&self) -> String {
        self.join("prompts")
    }

    /// Where `run --workflow NAME` finds NAME.toml (crate::workflow_file).
    pub fn workflows_dir(&self) -> String {
        self.join("workflows")
    }

    /// The file whose presence means the desktop app's setup dialog once closed with every Required check passed, which
    /// Setup::checked (crate::serve::setup) reads to tell whether the dialog opens by itself; empty. Named for app runs
    /// over ACP: `setup-checked`, an app's before 0.94.0, was the marker of the checks for app runs in herdr, which say
    /// nothing of ACP's (claude's ACP adapter among its Required ones).
    pub fn setup_checked_path(&self) -> String {
        self.join("setup-checked-acp")
    }

    /// The file that holds what the desktop app does with its running runs when its window closes, once the user chose
    /// not to be asked again (crate::serve::close_choice).
    pub fn close_choice_path(&self) -> String {
        self.join("close-choice")
    }

    fn join(&self, name: &str) -> String {
        format!("{}/{name}", self.path.trim_end_matches('/'))
    }
}

/// The engine's data directory on this machine, where the desktop app keeps what it installs (crate::acp_adapter):
/// CONFIG_DIR_NAME in $XDG_DATA_HOME when that is an absolute path, else in ~/.local/share, ~ being $HOME, or without
/// it the user's home in /etc/passwd, as env gives each variable by name. On macOS too, as ConfigDir is.
pub fn data_dir(env: &dyn Fn(&str) -> Option<String>) -> String {
    xdg_dir(env, &passwd_home, "XDG_DATA_HOME", ".local/share")
}

/// CONFIG_DIR_NAME in the XDG base directory that variable names, as env gives it, when that is an absolute path; else
/// in fallback under the home directory, HOME's, or home's without it, or under ~ when neither names one. Without a
/// trailing "/".
fn xdg_dir(
    env: &dyn Fn(&str) -> Option<String>,
    home: &dyn Fn() -> Option<String>,
    variable: &str,
    fallback: &str,
) -> String {
    let base = env(variable).filter(|c| c.starts_with('/'));
    let base = base.unwrap_or_else(|| match env("HOME").or_else(home) {
        Some(home) => format!("{}/{fallback}", home.trim_end_matches('/')),
        None => format!("~/{fallback}"),
    });
    format!("{}/{CONFIG_DIR_NAME}", base.trim_end_matches('/'))
}

/// The home directory /etc/passwd gives the user the engine runs as, which ~ stands for without HOME; None when
/// either file cannot be read or names none. It reads the file alone, not whatever else the system's name service
/// has, such as LDAP.
pub(crate) fn passwd_home() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let uid = status.lines().find_map(|line| line.strip_prefix("Uid:"))?.split_whitespace().next()?.to_string();
    home_of(&std::fs::read_to_string("/etc/passwd").ok()?, &uid)
}

/// The home directory of the user of uid in passwd, a passwd(5) file's text.
fn home_of(passwd: &str, uid: &str) -> Option<String> {
    passwd.lines().find_map(|line| {
        let fields: Vec<&str> = line.split(':').collect();
        (fields.len() >= 7 && fields[2] == uid).then(|| fields[5].to_string())
    })
}

/// N bytes from the system's random source, /dev/urandom, for run ids and serve's tokens. Errors: it cannot be read.
pub fn random_bytes<const N: usize>() -> std::io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests;
