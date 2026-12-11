//! The move of a project's own directory off its old name, in a real git repository with a real worktree of a run
//! under it.

use std::path::Path;

use super::*;
use crate::host::tests::{put, read, set_mtime, Repo};
use crate::state::RunState;

/// A run id as new_run_id makes them, with the key k1a2b3.
const RUN: &str = "20260101-120000-k1a2b3";

/// A run of the project at cwd that failed, so nothing drives it, closed when closed is, saved as state.json text.
fn failed_run(cwd: &str, closed: bool) -> String {
    kept_run(cwd, closed, None)
}

/// As failed_run, its worktree, which close kept, at worktree unless it is None.
fn kept_run(cwd: &str, closed: bool, worktree: Option<&str>) -> String {
    let mut state = RunState::new(RUN, "a task", cwd);
    state.error = Some("it failed".to_string());
    state.closed = closed.then(|| "workspace closed".to_string());
    state.worktree = worktree.map(str::to_string);
    state.to_text()
}

/// The state.json of RUN under the project at cwd's old directory.
fn old_state(cwd: &str) -> String {
    format!("{cwd}/.orchestrator/runs/{RUN}/state.json")
}

#[test]
fn a_project_s_old_directory_of_closed_runs_moves_with_its_kept_worktree_registered_and_saved_at_the_new_place() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let old_tree = format!("{cwd}/.orchestrator/worktrees/k1a2b3");
    let new_tree = format!("{cwd}/.octoflow-ai/worktrees/k1a2b3");
    repo.git(&["worktree", "add", "--quiet", "-b", "run-k1a2b3", &old_tree]);
    put(&old_state(cwd), &kept_run(cwd, true, Some(&old_tree)));
    set_mtime(&old_state(cwd), 1_700_000_000);

    let moved = move_project_dir(&repo.host, cwd, false).expect("the move");

    assert_eq!(moved, Some(format!("moved the project's runs from {cwd}/.orchestrator to {cwd}/.octoflow-ai")));
    assert!(!Path::new(&format!("{cwd}/.orchestrator")).exists());
    // prune finds the kept worktree by its saved path; the run's age stays as it was.
    let new_state = format!("{cwd}/.octoflow-ai/runs/{RUN}/state.json");
    let saved = RunState::from_text(&read(&new_state)).expect("a state");
    assert_eq!(saved.worktree.as_deref(), Some(new_tree.as_str()));
    assert_eq!(repo.host.mtime(&new_state).expect("its mtime"), 1_700_000_000);
    // Git finds the worktree at its new place from both ends.
    assert!(repo.git(&["worktree", "list", "--porcelain"]).contains(&format!("worktree {new_tree}\n")));
    let head = repo.host.git(&new_tree, &["rev-parse", "--abbrev-ref", "HEAD"]).expect("git in the worktree");
    assert_eq!(head, "run-k1a2b3\n");
}

#[test]
fn a_worktree_saved_under_another_spelling_of_the_project_s_path_is_saved_at_the_new_place() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), &kept_run(cwd, true, Some("/a/link/to/it/.orchestrator/worktrees/k1a2b3")));

    move_project_dir(&repo.host, cwd, false).expect("the move");

    let saved = RunState::from_text(&read(&format!("{cwd}/.octoflow-ai/runs/{RUN}/state.json"))).expect("a state");
    assert_eq!(saved.worktree, Some(format!("{cwd}/.octoflow-ai/worktrees/k1a2b3")));
}

#[test]
fn an_old_directory_whose_runs_were_all_forgotten_moves_with_their_metrics() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&format!("{cwd}/.orchestrator/runs/.keep"), "");
    put(&format!("{cwd}/.orchestrator/metrics-archive.jsonl"), "{}\n");

    let moved = move_project_dir(&repo.host, cwd, false).expect("the move");

    assert!(moved.is_some());
    assert!(Path::new(&format!("{cwd}/.octoflow-ai/metrics-archive.jsonl")).exists());
}

#[test]
fn a_worktree_git_cannot_register_again_is_named_and_the_move_stands() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), &failed_run(cwd, true));
    put(&format!("{cwd}/.orchestrator/worktrees/k1a2b3/.git"), "gitdir: /nowhere\n");

    let moved = move_project_dir(&repo.host, cwd, false).expect("the move");

    let tree = format!("{cwd}/.octoflow-ai/worktrees/k1a2b3");
    let said = format!(
        "moved the project's runs from {cwd}/.orchestrator to {cwd}/.octoflow-ai; git could not register the \
         worktree {tree} again: run `git worktree repair {tree}` in {cwd}"
    );
    assert_eq!(moved, Some(said));
    assert!(Path::new(&format!("{cwd}/.octoflow-ai/runs/{RUN}/state.json")).exists());
}

#[test]
fn a_run_not_closed_under_the_old_directory_refuses_the_move() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), &failed_run(cwd, false));

    let e = move_project_dir(&repo.host, cwd, false).expect_err("refused");

    let start = format!("{cwd}/.orchestrator holds runs an older engine left open: {RUN}; this engine moves it to");
    assert!(e.0.starts_with(&start), "{}", e.0);
    assert!(Path::new(&old_state(cwd)).exists());
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());
}

#[test]
fn a_state_json_naming_no_run_under_the_old_directory_refuses_the_move_naming_the_file() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), "{not json");

    let e = move_project_dir(&repo.host, cwd, false).expect_err("refused");

    let start = format!("{cwd}/.orchestrator holds a run state no engine closes: {}", old_state(cwd));
    assert!(e.0.starts_with(&format!("{start} is not JSON")), "{}", e.0);
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());
}

#[test]
fn a_run_directory_whose_name_is_not_utf_8_under_the_old_directory_refuses_the_move_naming_it() {
    // No engine reads it as a run, so whether it is closed cannot be told; its worktree would not be carried over.
    use std::os::unix::ffi::OsStrExt;
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let runs = format!("{cwd}/.orchestrator/runs");
    let odd = Path::new(&runs).join(std::ffi::OsStr::from_bytes(b"x\xff"));
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::write(odd.join("state.json"), failed_run(cwd, false)).unwrap();

    let e = move_project_dir(&repo.host, cwd, false).expect_err("refused");

    assert_eq!(
        e.0,
        format!(
            "{cwd}/.orchestrator holds a run directory whose name is not UTF-8, which no engine reads as a run: \
             {runs}/x\\xff; rename or remove it, then start again"
        )
    );
    assert!(odd.join("state.json").exists());
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());
}

#[test]
fn a_copied_run_directory_moves_when_it_says_closed_and_refuses_the_move_naming_the_file_when_not() {
    // The older engine read a copy of a run's directory as the run it names, and no engine closes the copy itself.
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    let copy = format!("{cwd}/.orchestrator/runs/{RUN}.bak/state.json");
    put(&old_state(cwd), &failed_run(cwd, true));
    put(&copy, &failed_run(cwd, false));

    let e = move_project_dir(&repo.host, cwd, false).expect_err("refused");

    let start =
        format!("{cwd}/.orchestrator holds a run state no engine closes: {copy} names run {RUN}, not {RUN}.bak");
    assert!(e.0.starts_with(&start), "{}", e.0);
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());

    put(&copy, &failed_run(cwd, true));
    let moved = move_project_dir(&repo.host, cwd, false).expect("the move");
    assert_eq!(moved, Some(format!("moved the project's runs from {cwd}/.orchestrator to {cwd}/.octoflow-ai")));
}

#[test]
fn a_dry_run_refuses_a_due_move_and_moves_nothing() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), &failed_run(cwd, true));

    let e = move_project_dir(&repo.host, cwd, true).expect_err("refused");

    let said = format!(
        "{cwd}/.orchestrator holds this project's runs, which the first command that is not a dry run moves to \
         {cwd}/.octoflow-ai"
    );
    assert_eq!(e.0, said);
    assert!(Path::new(&old_state(cwd)).exists());
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());
}

#[test]
fn a_project_whose_new_directory_exists_keeps_both() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&old_state(cwd), &failed_run(cwd, true));
    put(&format!("{cwd}/.octoflow-ai/.gitignore"), "*\n");

    assert_eq!(move_project_dir(&repo.host, cwd, false).expect("no move"), None);

    assert!(Path::new(&old_state(cwd)).exists());
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai/runs")).exists());
}

#[test]
fn an_old_directory_without_runs_is_another_tool_s_and_stays() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let cwd = &repo.path;
    put(&format!("{cwd}/.orchestrator/config.toml"), "x = 1\n");

    assert_eq!(move_project_dir(&repo.host, cwd, false).expect("no move"), None);

    assert!(Path::new(&format!("{cwd}/.orchestrator/config.toml")).exists());
    assert!(!Path::new(&format!("{cwd}/.octoflow-ai")).exists());
}

#[test]
fn a_project_without_an_old_directory_has_nothing_to_move() {
    let repo = Repo::new(&[("a.txt", "a\n")]);

    assert_eq!(move_project_dir(&repo.host, &repo.path, false).expect("no move"), None);

    assert!(!Path::new(&format!("{}/.octoflow-ai", repo.path)).exists());
}
