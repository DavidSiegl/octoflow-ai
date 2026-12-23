//! octoflow.toml read at a commit of a real repository.

use super::*;
use crate::host::tests::Repo;

/// The setup command of a repository whose base commit holds text as octoflow.toml.
fn command_of(text: &str) -> Result<Option<String>, String> {
    let repo = Repo::new(&[(PROJECT_FILE, text)]);
    setup_command(&repo.host, &repo.path, repo.base()).map_err(|e| {
        let at = format!("octoflow.toml at {}, the run's base: ", &repo.base()[..12]);
        e.0.strip_prefix(&at).unwrap_or_else(|| panic!("{e}")).to_string()
    })
}

#[test]
fn the_command_is_the_commits_whatever_the_working_tree_and_later_commits_say() {
    let repo = Repo::new(&[(PROJECT_FILE, "[worktree]\nsetup = \"npm ci\"\n")]);
    repo.commit(&[(PROJECT_FILE, "[worktree]\nsetup = \"later\"\n")], "later");
    repo.put(PROJECT_FILE, "[worktree]\nsetup = \"uncommitted\"\n");
    assert_eq!(setup_command(&repo.host, &repo.path, repo.base()).unwrap().as_deref(), Some("npm ci"));
}

#[test]
fn no_file_and_a_file_that_names_no_command_ask_for_none() {
    let repo = Repo::new(&[("README", "base\n")]);
    repo.put(PROJECT_FILE, "[worktree]\nsetup = \"uncommitted\"\n");
    assert_eq!(setup_command(&repo.host, &repo.path, repo.base()).unwrap(), None);
    for text in ["", "# nothing yet\n", "[worktree]\n"] {
        assert_eq!(command_of(text), Ok(None), "{text:?}");
    }
}

#[test]
fn a_file_that_is_not_valid_is_refused_naming_the_key() {
    let cases = [
        ("[worktre]\nsetup = \"x\"\n", "the file: unknown key worktre; did you mean worktree?"),
        ("[worktree]\nsetpu = \"x\"\n", "[worktree]: unknown key setpu; did you mean setup?"),
        ("[worktree]\nsetup = [\"npm\", \"ci\"]\n", "[worktree]: setup must be a string"),
        ("worktree = \"npm ci\"\n", "worktree must be a table, [worktree]"),
    ];
    for (text, why) in cases {
        assert_eq!(command_of(text), Err(why.to_string()), "{text:?}");
    }
    let e = command_of("[worktree\n").unwrap_err();
    assert!(e.contains("line 1"), "{e}");
}
