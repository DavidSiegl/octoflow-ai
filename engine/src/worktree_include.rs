//! The ignored files a project has copied into each worktree the engine makes, such as `.env`: those that
//! `.worktreeinclude`, a file at its repository's top level, lists by patterns in `.gitignore` syntax (docs/usage.md,
//! "Preparing a worktree"). Which files those are is settled here; crate::workflow copies them.
//!
//! The patterns are read as a commit has them, as octoflow.toml is (crate::project_file), so whoever may merge to the
//! run's base decides them. The files are the checkout's, as they are there now.

use std::collections::HashSet;

use crate::constants::PROJECT_DIR;
use crate::error::OrchestratorError;
use crate::host::{checked, sh_over_paths, top_level, utf8_paths, Host, DEFAULT_TIMEOUT};

/// The file's path, relative to the repository's top level.
pub const INCLUDE_FILE: &str = ".worktreeinclude";

/// Prints the untracked files of the checkout whose top level is $1 that the patterns on stdin match, each ended by a
/// NUL, whether or not git ignores them; a repository in the checkout, a worktree included, as its directory alone.
/// The patterns go through a file, since git reads none from a pipe.
const MATCHED: &str = r#"cd -- "$1" || exit 1
t=$(mktemp) || exit 1; trap 'rm -f -- "$t"' EXIT
trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
cat > "$t" && git ls-files -z --others --ignored --exclude-from="$t""#;

/// Prints, of the paths on stdin, each ended by a NUL and relative to $1, the top level of a working tree, those a file
/// may have there that git would not commit and that no link leads elsewhere: git ignores the path, tracks nothing at
/// it, and neither it nor a directory on its way is a symbolic link. Each comes with `./` before it, without which git
/// would read a name that starts with `:` as more than a name. The links go first, since git refuses a path beyond one.
const UNCOMMITTED: &str = r#"cd -- "$1" || exit 1
t=$(mktemp) || exit 1; trap 'rm -f -- "$t"' EXIT
trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
xargs -0 sh -c 'for p; do
    at=$p
    while [ ! -L "$at" ]; do
        case $at in */*) at=${at%/*} ;; *) printf "./%s\0" "$p"; break ;; esac
    done
done' _ > "$t" || exit 1
git check-ignore -z --stdin < "$t"
[ $? -le 1 ]"#;

/// The files .worktreeinclude lists for one tree. Paths are relative to a top level, the checkout's and the tree's
/// alike.
#[derive(Debug, PartialEq, Eq)]
pub struct ListedFiles {
    /// The top level of the checkout the files are in, an absolute path.
    pub checkout: String,
    /// The files to copy: regular files that git ignores in the checkout and would in the tree.
    pub files: Vec<String>,
    /// Those that are not to be copied though the checkout has them to copy: in the tree git would commit the file, or
    /// a symbolic link is in its place or on its way.
    pub left_out: Vec<String>,
}

/// The patterns .worktreeinclude holds in commit, a commit of cwd's repository; None when commit has no such file, so
/// that nothing is to be copied. Errors: git cannot read commit.
pub fn patterns_at(host: &dyn Host, cwd: &str, commit: &str) -> Result<Option<Vec<u8>>, OrchestratorError> {
    host.file_at(cwd, commit, INCLUDE_FILE)
}

/// The files of the checkout cwd is in that patterns match, for the working tree whose top level is tree, a worktree
/// of the same repository. Not among them, in either list, is what is never copied: a file the checkout's git tracks or
/// does not ignore, a symbolic link, a file of a repository inside the checkout, and anything in a PROJECT_DIR, the
/// engine's own. Patterns that match nothing give empty lists. Errors: git fails, or a file matched has a name that is
/// not UTF-8.
pub fn listed_files(host: &dyn Host, cwd: &str, patterns: &[u8], tree: &str) -> Result<ListedFiles, OrchestratorError> {
    let checkout = top_level(host, cwd)?;
    let argv = ["sh", "-c", MATCHED, "_", &checkout];
    let matched = checked(host, &argv, host.run_verbatim(&argv, Some(patterns), DEFAULT_TIMEOUT)?)?;
    let candidates: Vec<String> = utf8_paths(&matched)?
        .into_iter()
        .filter(|path| !path.ends_with('/') && !path.split('/').any(|name| name == PROJECT_DIR))
        .collect();
    let to_copy = uncommitted(host, &checkout, &candidates)?;
    let files = uncommitted(host, tree, &to_copy)?;
    let copied: HashSet<&String> = files.iter().collect();
    let left_out = to_copy.iter().filter(|path| !copied.contains(path)).cloned().collect();
    Ok(ListedFiles { checkout, files, left_out })
}

/// Of paths, those UNCOMMITTED prints for the working tree whose top level is top, in their order. Errors: git fails.
fn uncommitted(host: &dyn Host, top: &str, paths: &[String]) -> Result<Vec<String>, OrchestratorError> {
    let printed = sh_over_paths(host, top, UNCOMMITTED, paths)?;
    Ok(utf8_paths(printed.as_bytes())?.into_iter().map(|p| p.strip_prefix("./").unwrap_or(&p).to_string()).collect())
}

#[cfg(test)]
mod tests;
