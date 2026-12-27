//! The workspace of a run that fails before it launched an agent, which the run closes, and the runs that keep theirs.

use std::cell::Cell;

use super::*;
use crate::test_support::solo;

const NO_REPOSITORY: &str = "fatal: '../origin.git' does not appear to be a git repository";

/// Have meanwhile happen as f's run fetches origin's base with its workspace open, before its first agent: the fetch
/// its branch starts from, not the earlier one of the checks before the workspace.
fn at_the_branch_s_fetch(f: &Fixture, mut meanwhile: impl FnMut(&FakeHost) + 'static) {
    let (host, herdr) = (Rc::clone(&f.host), Rc::clone(&f.herdr));
    f.host.state().before_git = Some(Box::new(move |_, args| {
        if args.first() == Some(&"fetch") && !herdr.state().workspaces.is_empty() {
            meanwhile(&host);
        }
    }));
}

/// Fail the fetch under way and each one after it.
fn lose_origin(host: &FakeHost) {
    host.state().fetch_error = Some(NO_REPOSITORY.into());
}

/// A new run of solo, whose first step edits, so that its branch's fetch comes before its first agent.
fn solo_run() -> Fixture {
    Fixture::on(Rc::new(FakeHost::default()), new_run(&solo()), vec![("build", vec![])])
}

fn solo_settings() -> RunSettings {
    RunSettings { pipeline: Some(solo()), ..RunSettings::default() }
}

/// Whether f's run opened workspace w1, and it is open still.
fn kept_w1(f: &Fixture) -> bool {
    assert!(f.herdr.state().calls.iter().any(|c| matches!(c, Call::Workspace { .. })), "no workspace was opened");
    f.herdr.state().workspaces.contains("w1")
}

#[test]
fn a_run_that_fails_before_it_launched_an_agent_closes_its_workspace() {
    let f = solo_run();
    at_the_branch_s_fetch(&f, lose_origin);
    assert!(failure(f.workflow(solo_settings()).run()).contains(NO_REPOSITORY));
    assert_eq!(starts(&f), []);
    assert!(!kept_w1(&f));
}

/// A resume that cannot reach origin, of a run of solo whose orchestrator died in w1 before the first agent.
fn failing_resume() -> Fixture {
    let mut state = new_run(&solo());
    (state.workspace_id, state.root_pane) = ("w1".into(), "w1:p1".into());
    let host = Rc::new(FakeHost::default());
    lose_origin(&host);
    Fixture::resume(host, state, vec![("build", vec![])], &[], &[])
}

#[test]
fn a_resume_typed_in_the_run_s_own_workspace_does_not_close_the_terminal_it_runs_in() {
    let f = failing_resume();
    f.herdr.state().own_workspace = Some("w1".into());
    assert!(failure(f.workflow(solo_settings()).run()).contains(NO_REPOSITORY));
    assert_eq!(f.herdr.state().calls, []);
    let left = "leaving herdr workspace w1 open, as this orchestrator runs in it";
    assert!(f.told.lines().contains(&left.into()), "{:?}", f.told.lines());
}

#[test]
fn a_failing_resume_that_cannot_tell_the_run_s_server_from_its_own_leaves_a_workspace_of_its_id_open() {
    let mut f = failing_resume();
    f.state.herdr_server = Some(serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap());
    f.herdr.state().own_workspace = Some("w1".into());
    f.herdr.state().reaches_error = Some(crate::herdr::HerdrError::new("internal", "no answer"));
    failure(f.workflow(solo_settings()).run());
    assert_eq!(f.herdr.state().calls, []);
}

#[test]
fn a_resume_refused_its_worktree_closes_the_workspace_unless_it_was_typed_there() {
    for typed_there in [true, false] {
        let mut state = saved_run("review", 1, FULL);
        (state.workspace_id, state.worktree) = ("w1".into(), Some("/elsewhere/mine".into()));
        let host = Rc::new(FakeHost::default());
        host.state().worktrees.insert("/elsewhere/mine".into(), "mine".into());
        let f = Fixture::resume(host, state, vec![], &[], &[]);
        f.herdr.state().workspaces.insert("w1".into());
        f.herdr.state().own_workspace = typed_there.then(|| "w1".into());

        let error = failure(f.workflow(f.as_saved()).run());

        assert!(error.contains("does not work in worktree /elsewhere/mine, which is not its own"), "{error}");
        assert_eq!(f.herdr.state().workspaces.contains("w1"), typed_there);
        let told = error.contains(" and resume the run, from outside herdr workspace w1: close that first");
        assert_eq!(told, typed_there, "{error}");
        assert_eq!(text(&f.saved(), "error"), Some(error));
    }
}

#[test]
fn the_workspace_is_closed_while_the_run_is_still_this_orchestrator_s() {
    // Released first, the run could be resumed, and its workspace closed under that resume.
    let f = solo_run();
    at_the_branch_s_fetch(&f, lose_origin);
    let (host, path, owned) = (Rc::clone(&f.host), format!("{}/state.json", f.state.dir()), Rc::new(Cell::new(None)));
    let seen = Rc::clone(&owned);
    f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::Close { .. }) {
            seen.set(Some(RunState::from_text(&host.state().files[&path]).unwrap().owner.is_some()));
        }
    }));
    failure(f.workflow(solo_settings()).run());
    assert_eq!(owned.get(), Some(true));
    assert_eq!(f.saved().get("owner"), Some(&Value::Null));
}

#[test]
fn a_run_whose_owner_cannot_be_told_keeps_its_workspace() {
    let f = solo_run();
    let path = format!("{}/state.json", f.state.dir());
    at_the_branch_s_fetch(&f, move |host| {
        host.state().files.insert(path.clone(), "{".into());
        lose_origin(host);
    });
    assert!(failure(f.workflow(solo_settings()).run()).contains(NO_REPOSITORY));
    assert!(kept_w1(&f));
}

#[test]
fn a_resume_that_fails_again_closes_the_workspace_once() {
    let f = failing_resume();
    for _ in 0..2 {
        assert!(failure(f.workflow(solo_settings()).run()).contains(NO_REPOSITORY));
    }
    assert_eq!(f.herdr.state().calls, [Call::Close { workspace: "w1".into() }]);
}

#[test]
fn a_ctrl_c_before_an_agent_was_launched_keeps_the_workspace() {
    // The interrupted run's note says its herdr side is left to a resume (cli::interrupted_note).
    let f = solo_run();
    let interrupt = f.interrupt.clone();
    at_the_branch_s_fetch(&f, move |host| {
        interrupt.raise();
        lose_origin(host);
    });
    assert_eq!(f.workflow(solo_settings()).run(), Err(Stopped::Interrupted));
    assert!(kept_w1(&f));
}

#[test]
fn a_failure_after_an_agent_was_launched_keeps_the_workspace() {
    // Launched and not yet prompted: its pane may show why it failed.
    let f = solo_run();
    f.herdr.state().agent_error = Some(crate::herdr::HerdrError::new("internal", "no answer"));
    assert!(failure(f.workflow(solo_settings()).run()).contains("no answer"));
    assert_eq!(starts(&f).len(), 1);
    assert!(f.saved().get("turns").and_then(Value::as_array).is_some_and(|turns| turns.is_empty()));
    assert!(kept_w1(&f));
}

#[test]
fn a_run_taken_over_as_it_fails_leaves_the_workspace_to_its_new_owner() {
    let f = solo_run();
    let path = format!("{}/state.json", f.state.dir());
    at_the_branch_s_fetch(&f, move |host| {
        let mut saved = RunState::from_text(&host.state().files[&path]).unwrap();
        saved.owner.as_mut().expect("a claimed run").pid += 1;
        host.state().files.insert(path.clone(), saved.to_text());
        lose_origin(host);
    });
    assert!(failure(f.workflow(solo_settings()).run()).contains(NO_REPOSITORY));
    assert!(kept_w1(&f));
}
