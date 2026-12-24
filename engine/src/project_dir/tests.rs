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
fn a_directory_below_the_top_level_that_holds_runs_is_apart_until_they_are_forgotten() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let top = repo.host.resolve_dir(&repo.path).unwrap();
    let pkg = format!("{top}/pkg");
    let apart = format!(
        "{pkg} holds runs of its own, from before a project was a whole checkout; they are managed there until they are \
         forgotten, and new runs start at the checkout's top level: give --cwd {top}"
    );
    let is_apart = |why: &str| {
        let project = Project { dir: pkg.clone(), apart: Some(apart.clone()) };
        assert_eq!(find_project(&repo.host, &pkg).unwrap(), project, "{why}");
    };
    save_run(&pkg, false);
    is_apart("an open run");
    save_run(&pkg, true);
    is_apart("a closed run, which prune, show and forget still need");
    put(&format!("{pkg}/.octoflow-ai/runs/{RUN}/state.json"), "{");
    is_apart("a run that cannot be read");
    repo.host.forget_run(&pkg, RUN, crate::host::RunScope::Every).unwrap();
    assert_eq!(dir_of(&repo, &pkg), top);
}

#[test]
fn a_directory_below_the_top_level_with_runs_under_the_old_name_is_apart() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let pkg = format!("{}/pkg", repo.host.resolve_dir(&repo.path).unwrap());
    put(&format!("{pkg}/.orchestrator/runs/{RUN}/state.json"), &RunState::new(RUN, "a task", &pkg).to_text());
    let project = find_project(&repo.host, &pkg).unwrap();
    assert_eq!((project.dir, project.apart.is_some()), (pkg, true));
}

#[test]
fn the_top_level_is_named_as_the_directory_is_unless_a_symlink_inside_the_checkout_leads_there() {
    let repo = Repo::new(&[("pkg/src/a.txt", "a\n")]);
    let elsewhere = crate::test_support::TempDir::new();
    let link = format!("{}/link", repo.host.resolve_dir(&elsewhere.path()).unwrap());
    std::os::unix::fs::symlink(&repo.path, &link).unwrap();
    assert_eq!(dir_of(&repo, &format!("{link}/pkg/src")), link);
    std::os::unix::fs::symlink(format!("{}/pkg/src", repo.path), format!("{}/short", repo.path)).unwrap();
    let top = repo.git(&["rev-parse", "--show-toplevel"]).trim().to_string();
    assert_eq!(dir_of(&repo, &format!("{link}/short")), top);
}

#[test]
fn every_directory_of_a_checkout_that_holds_runs_is_found_from_each() {
    let repo = Repo::new(&[("pkg/\u{fc} b/a.txt", "a\n"), ("other/a.txt", "a\n")]);
    let top = repo.host.resolve_dir(&repo.path).unwrap();
    let (pkg, deep) = (format!("{top}/pkg"), format!("{top}/pkg/\u{fc} b"));
    for dir in [&pkg, &deep] {
        save_run(dir, false);
        put(&format!("{dir}/.octoflow-ai/.gitignore"), "*\n");
    }
    let sorted = |dir: &str| {
        let mut dirs = project_dirs(&repo.host, dir).unwrap();
        assert_eq!(dirs[0], dir);
        dirs.sort();
        dirs
    };
    assert_eq!(sorted(&top), [top.clone(), pkg.clone(), deep.clone()]);
    assert_eq!(sorted(&pkg), [pkg.clone(), deep]);
    save_run(&top, false);
    put(&format!("{top}/.octoflow-ai/.gitignore"), "*\n");
    assert!(sorted(&pkg).contains(&top));
    let outside = crate::test_support::TempDir::new();
    let outside = repo.host.resolve_dir(&outside.path()).unwrap();
    assert_eq!(project_dirs(&repo.host, &outside).unwrap(), [outside]);
}

#[test]
fn a_command_about_a_run_of_the_checkout_names_the_directory_the_run_is_in() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let top = repo.host.resolve_dir(&repo.path).unwrap();
    let pkg = format!("{top}/pkg");
    for dir in [&top, &pkg] {
        save_run(dir, false);
        put(&format!("{dir}/.octoflow-ai/.gitignore"), "*\n");
    }
    let given = RunCommands::new("octoflow", &["--machine".into(), "box".into(), "--cwd".into(), "here".into()]);
    for (dir, other) in [(&top, &pkg), (&pkg, &top)] {
        let runs = checkout_runs(&repo.host, dir).unwrap();
        let commands: Vec<String> = runs.iter().map(|run| run.commands(&given).on_run("close", RUN)).collect();
        let expected = ["here", other].map(|cwd| format!("octoflow close k1a2b3 --machine box --cwd {cwd}"));
        assert_eq!(commands, expected, "from {dir}");
    }
}
