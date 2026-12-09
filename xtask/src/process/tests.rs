//! command: what it leaves out of a program's environment.

use std::ffi::OsStr;

use super::{command, GIT_REPOSITORY_ENV};

#[test]
fn a_command_has_every_git_repository_variable_removed() {
    let command = command("git");
    let removed: Vec<&OsStr> =
        command.get_envs().filter(|(_, setting)| setting.is_none()).map(|(name, _)| name).collect();
    for name in GIT_REPOSITORY_ENV {
        assert!(removed.contains(&OsStr::new(name)), "{name} is passed on");
    }
}
