//! The project of a directory, in real git repositories.

use super::*;
use crate::host::tests::{put, Repo};
use crate::state::RunState;

/// A run id as new_run_id makes them, with the key k1a2b3.
const RUN: &str = "20260101-120000-k1a2b3";

/// Save a run of the project at dir, closed when closed is.
fn save_run(dir: &str, closed: bool) {
    let mut state = RunState::new(RUN, "a task", dir);
    state.closed = closed.then(|| "workspace closed".to_string());
    put(&format!("{dir}/.octoflow-ai/runs/{RUN}/state.json"), &state.to_text());
}

/// The project's directory, for a project that is not apart.
fn dir_of(repo: &Repo, path: &str) -> String {
    let project = find_project(&repo.host, path).unwrap();
    assert_eq!(project.apart, None);
    project.dir
}

#[test]
fn every_directory_of_a_checkout_is_in_the_project_at_its_top_level() {
    let repo = Repo::new(&[("pkg/src/a.txt", "a\n")]);
    let top = repo.git(&["rev-parse", "--show-toplevel"]).trim().to_string();
    for below in ["pkg", "pkg/src"] {
        assert_eq!(dir_of(&repo, &format!("{}/{below}", repo.path)), top);
    }
    // The top level keeps the name it was given.
    assert_eq!(dir_of(&repo, &repo.path), repo.host.resolve_dir(&repo.path).unwrap());
}

#[test]
fn a_linked_worktree_is_a_project_of_its_own() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let tree = format!("{}/tree", repo.path);
    repo.git(&["worktree", "add", "--quiet", "-b", "other", &tree]);
    let top = repo.host.git(&tree, &["rev-parse", "--show-toplevel"]).unwrap();
    assert_eq!(dir_of(&repo, &format!("{tree}/pkg")), top.trim());
}

#[test]
fn a_directory_in_no_checkout_is_its_own_project() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let outside = crate::test_support::TempDir::new();
    assert_eq!(dir_of(&repo, &outside.path()), repo.host.resolve_dir(&outside.path()).unwrap());
}

#[test]
fn a_directory_below_the_top_level_keeps_its_own_runs_until_they_are_closed() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let top = repo.git(&["rev-parse", "--show-toplevel"]).trim().to_string();
    let pkg = repo.host.resolve_dir(&format!("{}/pkg", repo.path)).unwrap();
    save_run(&pkg, false);
    let apart = format!(
        "{pkg} holds runs of its own that are not closed: k1a2b3; close them there, and its project is the whole \
         checkout, {top}"
    );
    assert_eq!(find_project(&repo.host, &pkg).unwrap(), Project { dir: pkg.clone(), apart: Some(apart) });
    save_run(&pkg, true);
    assert_eq!(dir_of(&repo, &pkg), top);
}
