//! The files .worktreeinclude lists, chosen on real git for a checkout and a worktree of it.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::symlink;

use super::*;
use crate::host::tests::Repo;

/// A repository whose base commit holds files and patterns as .worktreeinclude, and the path of a worktree of it at
/// that commit, where the engine makes a run's.
fn with_tree(files: &[(&str, &str)], patterns: &str) -> (Repo, String) {
    let repo = Repo::new(&[files, &[(INCLUDE_FILE, patterns)]].concat());
    // As the engine has git ignore its own directory.
    repo.put(&format!("{PROJECT_DIR}/.gitignore"), "*\n");
    let tree = format!("{}/{PROJECT_DIR}/worktrees/x", repo.path);
    repo.host.add_worktree(&repo.path, &tree, repo.base()).unwrap();
    (repo, tree)
}

/// listed_files by the patterns of repo's base, asked from cwd: the files, and those left out.
fn listed(repo: &Repo, cwd: &str, tree: &str) -> (Vec<String>, Vec<String>) {
    let patterns = patterns_at(&repo.host, cwd, repo.base()).unwrap().unwrap();
    let listed = listed_files(&repo.host, cwd, &patterns, tree).unwrap();
    assert_eq!(listed.checkout, std::fs::canonicalize(&repo.path).unwrap().display().to_string());
    (listed.files, listed.left_out)
}

#[test]
fn only_the_ignored_files_of_the_checkout_itself_are_listed() {
    let ignored = "*.env\nlink\nlinked/\nnested/\n:odd *\n.octoflow-ai/\n";
    let base = [(".gitignore", ignored), ("tracked.txt", "base\n")];
    let (repo, tree) = with_tree(&base, "*.env\n*.txt\nlink\nlinked\nnested/\n:odd *\n.octoflow-ai/\n.git/\n");
    // Tracked although it is ignored.
    repo.put("forced.env", "x");
    repo.git(&["add", "-f", "forced.env"]);
    for name in [".env", "sub/dir/a.env", ":odd \"näme\"\n", "nested/a"] {
        repo.put(name, "x");
    }
    repo.put("notes.txt", "untracked, not ignored");
    symlink(format!("{}/.env", repo.path), format!("{}/link", repo.path)).unwrap();
    symlink(format!("{}/sub", repo.path), format!("{}/linked", repo.path)).unwrap();
    // The engine's own files, a project's below the top level too, and another repository's.
    repo.put(".octoflow-ai/runs/r/a.env", "x");
    repo.put("sub/.octoflow-ai/a.env", "x");
    repo.put(".octoflow-ai/worktrees/x/other.env", "x");
    repo.git(&["init", "--quiet", "nested/repo"]);
    repo.put("nested/repo/a.env", "x");

    let (files, left_out) = listed(&repo, &repo.path, &tree);
    assert_eq!(files, [".env", ":odd \"näme\"\n", "nested/a", "sub/dir/a.env"]);
    assert!(left_out.is_empty(), "{left_out:?}");
    // From a project below the top level, the same.
    assert_eq!(listed(&repo, &format!("{}/sub", repo.path), &tree).0, files);
}

#[test]
fn the_patterns_are_the_commits_and_a_negated_one_takes_files_out() {
    let (repo, tree) = with_tree(&[(".gitignore", ".env*\n")], "# secrets\n.env*\n!.env.example\n");
    for name in [".env", ".env.example", ".env.test"] {
        repo.put(name, "x");
    }
    repo.put(INCLUDE_FILE, ".env.example\n");
    assert_eq!(listed(&repo, &repo.path, &tree).0, [".env", ".env.test"]);

    let later = repo.commit(&[(INCLUDE_FILE, "")], "lists nothing");
    let none =
        listed_files(&repo.host, &repo.path, &patterns_at(&repo.host, &repo.path, &later).unwrap().unwrap(), &tree);
    assert!(none.unwrap().files.is_empty());
    std::fs::remove_file(format!("{}/{INCLUDE_FILE}", repo.path)).unwrap();
    let without = repo.commit(&[], "no file");
    assert_eq!(patterns_at(&repo.host, &repo.path, &without).unwrap(), None);
}

#[test]
fn a_file_the_tree_would_commit_or_has_a_link_for_is_left_out() {
    // At the base, config is a link that leads outside the tree, a.env is tracked, and no.env is not ignored.
    let (mut repo, _) = with_tree(&[(".gitignore", "*.env\n!no.env\n")], "*.env\n");
    let outside = repo.outside.clone();
    symlink(&outside, format!("{}/config", repo.path)).unwrap();
    repo.put("a.env", "tracked");
    repo.git(&["add", "-f", "a.env"]);
    repo.base = Some(repo.commit(&[], "links and tracks"));
    let tree = format!("{}/tree", outside);
    repo.host.add_worktree(&repo.path, &tree, repo.base()).unwrap();
    // The checkout is at a commit that has neither, and ignores more.
    repo.git(&["rm", "--quiet", "--cached", "a.env", "config"]);
    std::fs::remove_file(format!("{}/config", repo.path)).unwrap();
    repo.commit(&[(".gitignore", "*.env\n")], "ignores them");
    for name in ["a.env", "b.env", "config/deep/c.env", "no.env", "placed.env"] {
        repo.put(name, "x");
    }
    symlink(format!("{outside}/elsewhere"), format!("{tree}/placed.env")).unwrap();

    let (files, left_out) = listed(&repo, &repo.path, &tree);
    assert_eq!(files, ["b.env"]);
    assert_eq!(left_out, ["a.env", "config/deep/c.env", "no.env", "placed.env"]);
}

#[test]
fn a_carriage_return_in_a_name_is_kept() {
    let (repo, tree) = with_tree(&[(".gitignore", "secrets/\n")], "secrets/\n");
    repo.put("secrets/Icon\r", "x");
    assert_eq!(listed(&repo, &repo.path, &tree), (vec!["secrets/Icon\r".to_string()], vec![]));
}

#[test]
fn a_name_that_is_not_utf8_is_an_error_only_where_git_ignores_the_file() {
    let (repo, tree) = with_tree(&[(".gitignore", "ignored/\n")], "*.env\n");
    let put = |dir: &str| {
        std::fs::create_dir_all(format!("{}/{dir}", repo.path)).unwrap();
        std::fs::write(std::path::Path::new(&repo.path).join(dir).join(OsStr::from_bytes(b"a\xff.env")), "x").unwrap();
    };
    put("seen");
    repo.put("ignored/b.env", "x");
    assert_eq!(listed(&repo, &repo.path, &tree).0, ["ignored/b.env"]);

    put("ignored");
    let e = listed_files(&repo.host, &repo.path, b"*.env\n", &tree).unwrap_err().to_string();
    assert!(e.contains("not UTF-8"), "{e}");
}

#[test]
fn a_file_where_the_tree_has_a_submodule_is_left_out() {
    let (mut repo, _) = with_tree(&[(".gitignore", "*.env\n")], "*.env\n");
    let base = repo.base().to_string();
    repo.git(&["update-index", "--add", "--cacheinfo", &format!("160000,{base},vendor")]);
    repo.git(&["commit", "--quiet", "-m", "a submodule"]);
    let with_submodule = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    let tree = format!("{}/tree", repo.outside);
    repo.host.add_worktree(&repo.path, &tree, &with_submodule).unwrap();
    repo.base = Some(with_submodule);
    // The checkout has a plain directory there.
    repo.git(&["rm", "--quiet", "--cached", "vendor"]);
    for name in ["vendor/deep/.env", "vendored.env"] {
        repo.put(name, "x");
    }
    assert_eq!(listed(&repo, &repo.path, &tree), (vec!["vendored.env".to_string()], vec!["vendor/deep/.env".into()]));
}
