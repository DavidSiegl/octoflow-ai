//! The ignored files a project has copied into each worktree the engine makes, such as `.env`: those that
//! `.worktreeinclude`, a file at its repository's top level, lists by patterns in `.gitignore` syntax (docs/usage.md,
//! "Preparing a worktree"). Which files those are is settled here; crate::workflow copies them.
//!
//! The patterns are read as a commit has them, as octoflow.toml is (crate::project_file), so whoever may merge to the
//! run's base decides them. The files are the checkout's, as they are there now.

use std::collections::HashSet;

use crate::constants::PROJECT_DIR;
use crate::error::OrchestratorError;
use crate::host::{checked_git, sh_over_paths, top_level, utf8_paths, Host, DEFAULT_TIMEOUT};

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
/// would read a name that starts with `:` as more than a name. The links go first, since git refuses a path beyond one,
/// as it does one in a submodule, which is not to be among the paths.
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

/// Prints, of the paths on stdin, each ended by a NUL and relative to $1, those with something at them, a dangling link
/// included, each ended by a NUL.
const THERE: &str = r#"cd -- "$1" && xargs -0 sh -c 'for p; do
    if [ -e "./$p" ] || [ -L "./$p" ]; then printf "%s\0" "$p"; fi
done' _"#;

/// The files .worktreeinclude lists for one tree. Paths are relative to a top level, the checkout's and the tree's
/// alike.
#[derive(Debug, PartialEq, Eq)]
pub struct ListedFiles {
    /// The top level of the checkout the files are in, an absolute path.
    pub checkout: String,
    /// The files to copy: regular files that git ignores in the checkout and would in the tree.
    pub files: Vec<String>,
    /// Those that are not to be copied though the checkout has them to copy: in the tree git would commit the file, or
    /// a symbolic link or a submodule is in its place or on its way.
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
/// engine's own. Patterns that match nothing give empty lists. Errors: git fails, or a file matched that the
/// checkout's git ignores has a name that is not UTF-8.
pub fn listed_files(host: &dyn Host, cwd: &str, patterns: &[u8], tree: &str) -> Result<ListedFiles, OrchestratorError> {
    let checkout = top_level(host, cwd)?;
    let argv = ["sh", "-c", MATCHED, "_", &checkout];
    let matched = checked_git(host, &checkout, &argv, host.run_verbatim(&argv, Some(patterns), DEFAULT_TIMEOUT)?)?;
    // As bytes: a name that is not UTF-8 matters only if git ignores the file.
    let in_project_dir = |path: &[u8]| path.split(|&b| b == b'/').any(|name| name == PROJECT_DIR.as_bytes());
    let candidates: Vec<&[u8]> = matched
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty() && !path.ends_with(b"/") && !in_project_dir(path))
        .collect();
    let to_copy = uncommitted(host, &checkout, &candidates)?;
    let files = uncommitted(host, tree, &to_copy)?;
    let copied: HashSet<&String> = files.iter().collect();
    let left_out = to_copy.iter().filter(|path| !copied.contains(path)).cloned().collect();
    Ok(ListedFiles { checkout, files, left_out })
}

/// Of files, ListedFiles::files, those the working tree whose top level is tree has something at already, in their
/// order. Errors: the shell fails.
pub fn there_already(host: &dyn Host, tree: &str, files: &[String]) -> Result<Vec<String>, OrchestratorError> {
    utf8_paths(&sh_over_paths(host, tree, THERE, files)?)
}

/// Of paths, those UNCOMMITTED prints for the working tree whose top level is top, in their order; none in a submodule
/// of it. Errors: git fails, or one of those is not UTF-8.
fn uncommitted<S: AsRef<[u8]>>(host: &dyn Host, top: &str, paths: &[S]) -> Result<Vec<String>, OrchestratorError> {
    let submodules = submodules(host, top)?;
    let in_submodule = |path: &[u8]| {
        let whole = |end: usize| end == path.len() || path[end] == b'/';
        (1..=path.len()).any(|end| whole(end) && submodules.contains(&path[..end]))
    };
    let paths: Vec<&[u8]> = paths.iter().map(AsRef::as_ref).filter(|path| !in_submodule(path)).collect();
    let printed = sh_over_paths(host, top, UNCOMMITTED, &paths)?;
    Ok(utf8_paths(&printed)?.into_iter().map(|p| p.strip_prefix("./").unwrap_or(&p).to_string()).collect())
}

/// The paths at which the index of the working tree whose top level is top has a submodule, checked out or not. Errors:
/// git fails.
fn submodules(host: &dyn Host, top: &str) -> Result<HashSet<Vec<u8>>, OrchestratorError> {
    // Each entry is "MODE OBJECT STAGE<TAB>path".
    let listing = host.git_verbatim(top, &["ls-files", "--stage", "-z"])?;
    let entries = listing.split(|&b| b == 0).filter(|entry| entry.starts_with(b"160000 "));
    Ok(entries.filter_map(|entry| entry.splitn(2, |&b| b == b'\t').nth(1)).map(<[u8]>::to_vec).collect())
}

#[cfg(test)]
mod tests;
