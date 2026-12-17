//! The workspace of a run that fails before it launched an agent, which the run closes, and the runs that keep theirs.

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

#[test]
fn a_resume_that_fails_again_closes_the_workspace_once() {
    // Left open by an orchestrator that died before the first agent.
    let mut state = new_run(&solo());
    (state.workspace_id, state.root_pane) = ("w1".into(), "w1:p1".into());
    let host = Rc::new(FakeHost::default());
    lose_origin(&host);
    let f = Fixture::resume(host, state, vec![("build", vec![])], &[], &[]);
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
