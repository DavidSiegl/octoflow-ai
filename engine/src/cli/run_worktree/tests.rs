//! Which worktree is a run's own, in a real git repository.

use super::*;
use crate::constants::WORKTREES_DIR;
use crate::host::tests::{put, Repo};
use crate::old_project_dir::move_project_dir;

/// A run id with the key a1b2c3.
const RUN: &str = "20261001-120000-a1b2c3";

/// What run_worktree finds in the project at cwd for a run that saved worktree.
fn found(repo: &Repo, cwd: &str, worktree: Option<&str>) -> RunWorktree {
    let mut state = RunState::new(RUN, "a task", cwd);
    state.worktree = worktree.map(String::from);
    run_worktree(&repo.host, cwd, &state).unwrap()
}

#[test]
fn only_the_worktree_at_the_run_s_key_is_its_own() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let own = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    let others = [
        format!("{}/mine", repo.outside),
        format!("{cwd}/{WORKTREES_DIR}/d4e5f6"),
        format!("{cwd}/{WORKTREES_DIR}/d4e5f6/a1b2c3"),
    ];
    assert_eq!(found(&repo, cwd, None), RunWorktree::None);
    assert_eq!(found(&repo, cwd, Some(&own)), RunWorktree::Gone);
    for tree in others.iter().chain([&own]) {
        repo.git(&["worktree", "add", "--quiet", "--detach", tree]);
    }
    assert_eq!(found(&repo, cwd, Some(&own)), RunWorktree::Own(own.clone()));
    // Another spelling of the same place.
    assert_eq!(found(&repo, cwd, Some(&format!("{}/../a1b2c3", others[1]))), RunWorktree::Own(own));
    // The project's own checkout is a worktree git lists too.
    for tree in others.iter().chain([cwd]) {
        let why = format!("not the run's own, which goes at {WORKTREES_DIR}/a1b2c3");
        assert_eq!(found(&repo, cwd, Some(tree)), RunWorktree::Other { path: tree.clone(), why });
    }
}

#[test]
fn a_worktree_moved_from_the_old_project_directory_is_still_the_run_s_own() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let old_tree = format!("{cwd}/.orchestrator/worktrees/a1b2c3");
    repo.git(&["worktree", "add", "--quiet", "--detach", &old_tree]);
    let mut state = RunState::new(RUN, "a task", cwd);
    (state.worktree, state.closed) = (Some(old_tree), Some("workspace closed".into()));
    put(&format!("{cwd}/.orchestrator/runs/{RUN}/state.json"), &state.to_text());

    move_project_dir(&repo.host, cwd, false).unwrap();

    let moved = RunState::from_text(&crate::host::tests::read(&format!("{}/state.json", state.dir()))).unwrap();
    let own = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    assert_eq!(run_worktree(&repo.host, cwd, &moved).unwrap(), RunWorktree::Own(own));
}

#[test]
fn a_worktree_found_at_the_run_s_place_once_its_saved_path_is_gone_is_held_to_the_same_rule() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let own = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    let saved = format!("{}/before-the-move/{WORKTREES_DIR}/a1b2c3", repo.outside);
    repo.git(&["worktree", "add", "--quiet", "--detach", &own]);
    assert_eq!(found(&repo, cwd, Some(&saved)), RunWorktree::Own(own.clone()));

    // Another run has the key too.
    let other = format!("{cwd}/.octoflow-ai/runs/20261111-111111-a1b2c3");
    std::fs::create_dir_all(&other).unwrap();
    let shared = found(&repo, cwd, Some(&saved));
    assert!(matches!(&shared, RunWorktree::Other { path, .. } if *path == own), "{shared:?}");
    std::fs::remove_dir(&other).unwrap();

    // A link in the run's place leads to a worktree elsewhere.
    let mine = format!("{}/mine", repo.outside);
    repo.git(&["worktree", "move", &own, &mine]);
    std::os::unix::fs::symlink(&mine, &own).unwrap();
    let linked = found(&repo, cwd, Some(&saved));
    assert!(matches!(&linked, RunWorktree::Other { path, .. } if *path == mine), "{linked:?}");
}
