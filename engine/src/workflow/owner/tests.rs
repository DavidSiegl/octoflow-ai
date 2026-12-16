//! RunOwner on a FakeHost and a FakeClock alone, without a Workflow: claim, renewal, the taken-over check, release
//! and the save after a released run's files, the start a claim records; and Owner::exited.

use super::*;
use crate::host::fake::{FakeClock, FakeHost};
use crate::test_support::owner;
use serde_json::json;

const RUN: &str = "20261001-110000-aaaaa1";

/// A FakeHost, a FakeClock at 1000 s and the state of run RUN in /proj, not saved yet.
fn world() -> (FakeHost, FakeClock, RunState) {
    let clock = FakeClock::default();
    clock.set(1000.0);
    (FakeHost::new(None, "main"), clock, RunState::new(RUN, "a task", "/proj"))
}

/// The saved state.json of state's run, as JSON.
fn saved(host: &FakeHost, state: &RunState) -> Object {
    let text = host.state().files.get(&state_path(state)).cloned().expect("a state.json");
    serde_json::from_str(&text).unwrap()
}

/// Replace the saved state.json's owner by owner, as another orchestrator's claim would.
fn saved_owner_becomes(host: &FakeHost, state: &RunState, owner: Value) {
    let mut text = saved(host, state);
    text.insert("owner".into(), owner);
    host.state().files.insert(state_path(state), Value::Object(text).to_string());
}

fn here() -> ThisMachine<'static> {
    ThisMachine::new("here", &|_| false, &|_| None)
}

#[test]
fn a_claim_records_this_process_on_this_machine_whoever_owned_the_run() {
    let (host, clock, mut state) = world();
    state.owner = Some(owner("laptop", 4242));
    host.state().files.insert(state_path(&state), state.to_text());
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    let saved = saved(&host, &state);
    assert_eq!(saved["owner"]["pid"], Value::from(std::process::id()));
    assert_eq!(saved["owner"]["host"], Value::from("here"));
    assert_eq!(saved["owner"]["started_at"], Value::from(iso_utc(1000)));
    assert_eq!(saved["heartbeat_at"], Value::from(iso_utc(1000)));
}

#[test]
fn a_claim_records_when_this_process_started_as_the_machine_tells_and_nothing_when_it_cannot_tell() {
    let me = i64::from(std::process::id());
    let started = move |pid: i64| (pid == me).then(|| "t0".to_string());
    for (machine, want) in [(ThisMachine::new("here", &|_| true, &started), json!("t0")), (here(), Value::Null)] {
        let (host, clock, mut state) = world();
        RunOwner::new(&host, &clock, machine).claim(&mut state).unwrap();
        let saved = saved(&host, &state);
        assert_eq!(saved["owner"].get("pid_started").cloned().unwrap_or(Value::Null), want);
    }
}

#[test]
fn a_save_while_the_run_is_its_own_renews_the_heartbeat() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    clock.advance(60.0);
    ours.save(&mut state).unwrap();
    assert_eq!(saved(&host, &state)["heartbeat_at"], Value::from(iso_utc(1060)));
}

#[test]
fn a_state_json_that_is_gone_is_written_by_a_save() {
    let (host, clock, mut state) = world();
    RunOwner::new(&host, &clock, here()).save(&mut state).unwrap();
    assert_eq!(saved(&host, &state)["run_id"], Value::from(RUN));
}

#[test]
fn a_run_taken_over_is_not_saved_and_its_new_owner_is_named() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    let theirs = serde_json::to_value(owner("laptop", 4242)).unwrap();
    saved_owner_becomes(&host, &state, theirs.clone());
    let before = host.state().files.get(&state_path(&state)).cloned();
    state.task = "changed".into();
    match ours.save(&mut state) {
        Err(Stopped::TakenOver(e)) => {
            assert_eq!(e.0, format!("run {RUN} was taken over by pid 4242 on laptop; stopping without saving"));
        }
        other => panic!("not taken over: {other:?}"),
    }
    assert_eq!(host.state().files.get(&state_path(&state)).cloned(), before);
}

#[test]
fn an_owner_that_does_not_read_as_one_is_another_orchestrator() {
    for theirs in [r#"{"host": "laptop"}"#, r#"{"pid": 4242}"#, "null"] {
        let (host, clock, mut state) = world();
        let ours = RunOwner::new(&host, &clock, here());
        ours.claim(&mut state).unwrap();
        saved_owner_becomes(&host, &state, serde_json::from_str(theirs).unwrap());
        match ours.save(&mut state) {
            Err(Stopped::TakenOver(e)) => assert!(e.0.contains("taken over by another orchestrator;"), "{e}"),
            other => panic!("{theirs}: not taken over: {other:?}"),
        }
    }
}

#[test]
fn a_state_json_that_is_not_an_object_or_not_json_fails_the_save() {
    for (text, says) in [("[1, 2]", "array where an object belongs"), ("{", "EOF while parsing an object")] {
        let (host, clock, mut state) = world();
        host.state().files.insert(state_path(&state), text.to_string());
        match RunOwner::new(&host, &clock, here()).save(&mut state) {
            Err(Stopped::Failed(e)) => {
                assert!(e.0.starts_with(&format!("corrupt {}: {says}", state_path(&state))), "{e}");
            }
            other => panic!("{text}: not failed: {other:?}"),
        }
        assert_eq!(host.state().files.get(&state_path(&state)).map(String::as_str), Some(text));
    }
}

#[test]
fn a_release_saves_the_run_with_no_owner_and_a_later_save_finds_it_taken_over() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    ours.release(&mut state).unwrap();
    assert_eq!(saved(&host, &state)["owner"], Value::Null);
    assert!(matches!(ours.save(&mut state), Err(Stopped::TakenOver(_))));
}

#[test]
fn a_release_of_a_run_taken_over_saves_nothing() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    saved_owner_becomes(&host, &state, serde_json::to_value(owner("laptop", 4242)).unwrap());
    assert!(matches!(ours.release(&mut state), Err(Stopped::TakenOver(_))));
    assert_eq!(saved(&host, &state)["owner"]["pid"], Value::from(4242));
}

#[test]
fn a_released_run_is_saved_again_as_saved_with_a_fresh_heartbeat() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    ours.claim(&mut state).unwrap();
    ours.release(&mut state).unwrap();
    // A close since the release changed state.json; this orchestrator's state does not know it.
    let mut text = saved(&host, &state);
    text.insert("closed".into(), Value::from("workspace closed"));
    host.state().files.insert(state_path(&state), Value::Object(text).to_string());
    clock.advance(30.0);
    ours.save_released(&state).unwrap();
    let saved = saved(&host, &state);
    assert_eq!(
        (saved["closed"].clone(), saved["heartbeat_at"].clone()),
        ("workspace closed".into(), iso_utc(1030).into())
    );
}

#[test]
fn a_released_run_owned_again_or_gone_is_not_saved_again() {
    let (host, clock, mut state) = world();
    let ours = RunOwner::new(&host, &clock, here());
    assert_eq!(ours.save_released(&state).unwrap_err().0, format!("{} is gone", state_path(&state)));
    ours.claim(&mut state).unwrap();
    ours.release(&mut state).unwrap();
    saved_owner_becomes(&host, &state, serde_json::to_value(owner("b", 7)).unwrap());
    let before = host.state().files.get(&state_path(&state)).cloned();
    let said = ours.save_released(&state).unwrap_err().0;
    assert_eq!(
        said,
        format!("run {RUN} was taken over since it was released; leaving its state.json to that orchestrator")
    );
    assert_eq!(host.state().files.get(&state_path(&state)).cloned(), before);
}

#[test]
fn an_owner_has_exited_only_as_its_own_machine_tells() {
    assert_eq!(owner("here", 4242).exited(here()), Some("orchestrator pid 4242 exited".to_string()));
    assert_eq!(owner("laptop", 4242).exited(here()), None);
    assert_eq!(owner("here", 4242).exited(ThisMachine::new("here", &|_| true, &|_| None)), None);
}
