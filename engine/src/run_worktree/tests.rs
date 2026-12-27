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
fn a_run_works_only_in_the_worktree_at_its_own_place() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let own = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    let mine = format!("{}/mine", repo.outside);
    let check = |worktree: Option<&str>| {
        let mut state = RunState::new(RUN, "a task", cwd);
        state.worktree = worktree.map(String::from);
        let work = Work::FixRound { head: repo.base() };
        let refused = refused_worktree(&repo.host, cwd, &state, work, |branch| repo.host.fetch(cwd, branch)).unwrap();
        refused.map(|e| e.to_string())
    };
    repo.git(&["worktree", "add", "--quiet", "--detach", &mine]);

    // Nothing at the place yet, whatever the state names.
    for worktree in [None, Some(own.as_str()), Some("/gone")] {
        assert_eq!(check(worktree), None, "{worktree:?}");
    }
    // Another worktree, and the project's checkout, which git lists as one.
    for tree in [&mine, cwd] {
        let error = check(Some(tree)).unwrap();
        assert!(error.contains(&format!("does not work in worktree {tree}, which is not its own")), "{error}");
        assert!(error.contains(&format!("set \"worktree\" to \"{own}\" in {cwd}/")), "{error}");
    }
    // The place itself a link to another worktree, whether or not the state names it.
    put(&format!("{cwd}/{WORKTREES_DIR}/.keep"), "");
    std::os::unix::fs::symlink(&mine, &own).unwrap();
    for worktree in [None, Some(own.as_str())] {
        let error = check(worktree).unwrap();
        let remedy = format!("remove that link, run `git worktree repair {mine}` in {cwd} and resume");
        assert!(error.contains(&format!("({own} is a symbolic link to it); {remedy}")), "{error}");
    }
    std::fs::remove_file(&own).unwrap();
    repo.git(&["worktree", "add", "--quiet", "--detach", &own]);
    for worktree in [None, Some(own.as_str())] {
        assert_eq!(check(worktree), None, "{worktree:?}");
    }
}
