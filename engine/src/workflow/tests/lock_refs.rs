//! Whose lock refs a run's end in done deletes, on real git, where a second run of the project has the same key.
//!
//! Not here: what the locks do (locked_files.rs); close (crate::cli::close's tests).

use super::proofs::{proving_on, Unscanned};
use super::*;
use crate::host::tests::{put, Repo};
use crate::interrupt::Interrupt;

const OTHER_ID: &str = "20261111-111111-a1b2c3";

/// The state of run run_id in repo, which has locked a.txt at the project's HEAD.
fn locking_run(repo: &Repo, run_id: &str, refs_by_id: bool) -> RunState {
    let mut state = RunState::new(run_id, TASK, &repo.path);
    state.refs_by_id = refs_by_id;
    state.base = repo.base.clone();
    let locked = repo.host.lock(&repo.path, repo.base(), &state.lock_ref("tests")).unwrap();
    state.locked.insert("tests".into(), locked);
    state
}

/// The run's locks go, as at its end in done: what it told the human.
fn clean_up(repo: &Repo, state: RunState) -> Vec<String> {
    let mut lines = vec![];
    proving_on(&Unscanned(&repo.host), &Interrupt::new(), state, |wf, told| {
        wf.clean_up_locks();
        lines = told.lines();
    });
    lines
}

/// The commit at git_ref; None for no such ref.
fn at(repo: &Repo, git_ref: &str) -> Option<String> {
    repo.git(&["for-each-ref", "--format=%(objectname)", git_ref]).lines().next().map(str::to_string)
}

#[test]
fn each_of_two_runs_of_one_key_has_lock_refs_of_its_own() {
    let repo = Repo::new(&[("a.txt", "a\n"), (".gitignore", ".octoflow-ai/\n")]);
    put(&format!("{}/a.txt", repo.path), "the other's\n");
    let other = locking_run(&repo, OTHER_ID, true);
    put(&format!("{}/state.json", other.dir()), &other.to_text());
    let recorded = at(&repo, &other.lock_ref("tests"));
    put(&format!("{}/a.txt", repo.path), "this one's\n");
    let state = locking_run(&repo, RUN_ID, true);
    let own = state.lock_ref("tests");
    assert_ne!(at(&repo, &own), recorded);

    clean_up(&repo, state);

    assert_eq!(at(&repo, &own), None);
    assert!(recorded.is_some());
    assert_eq!(at(&repo, &other.lock_ref("tests")), recorded);
}

#[test]
fn lock_refs_named_by_the_key_stay_while_another_run_needs_them() {
    let repo = Repo::new(&[("a.txt", "a\n"), (".gitignore", ".octoflow-ai/\n")]);
    let mut other = RunState::new(OTHER_ID, TASK, &repo.path);
    // The other run has refs under the same names, has some of its own, and is closed.
    for (refs_by_id, closed, stay) in [(false, None, true), (true, None, false), (false, Some("done"), false)] {
        (other.refs_by_id, other.closed) = (refs_by_id, closed.map(String::from));
        put(&format!("{}/state.json", other.dir()), &other.to_text());
        let state = locking_run(&repo, RUN_ID, false);
        let (shared, recorded) = (state.lock_ref("tests"), at(&repo, &state.lock_ref("tests")));
        assert_eq!(shared, "refs/orchestrator/a1b2c3/locked/tests");

        let lines = clean_up(&repo, state);

        assert_eq!(at(&repo, &shared), recorded.filter(|_| stay), "{refs_by_id} {closed:?}");
        let said = format!(
            "kept the refs under refs/orchestrator/a1b2c3/locked/: run {OTHER_ID}, which is not closed, has the same key"
        );
        assert_eq!(lines.contains(&said), stay, "{lines:?}");
    }
}
