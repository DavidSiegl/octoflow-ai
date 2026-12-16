//! A run's health (how runs are printed is crate::cli::listing's tests) and pid_alive.

use super::*;
use crate::constants::APPROVE;
use crate::state::Owner;

const ME_PID: u32 = 4242;

/// A run of 20260930-070000-c0ffee in round 1 of phase, with owner, error and verdict.
fn run_record(phase: &str, owner: Option<Owner>, error: Option<&str>, verdict: Option<&str>) -> RunState {
    let mut state = RunState::new("20260930-070000-c0ffee", "add a rate limiter", "/proj");
    state.phase = phase.to_string();
    state.round = 1;
    state.owner = owner;
    state.error = error.map(String::from);
    state.verdict = verdict.map(String::from);
    state
}

/// ME, the owner on host "here", or on another host.
fn owner(host: &str) -> Owner {
    crate::test_support::owner(host, ME_PID)
}

fn health(record: &RunState, age: u64, alive: bool) -> Option<Health> {
    record.health(age, ThisMachine::new("here", &|_| alive, &|_| None))
}

#[test]
fn fresh_heartbeat_is_running() {
    let got = health(&run_record("build", Some(owner("here")), None, None), 40, true);
    assert_eq!(got, Some(Health::Running("pid 4242 on here, beat 40s ago".to_string())));
}

#[test]
fn old_heartbeat_is_stale() {
    let got = health(&run_record("build", Some(owner("here")), None, None), STALE_SECONDS + 120, true);
    assert_eq!(got, Some(Health::Stale("no heartbeat for 12m".to_string())));
}

/// ME on host, recording that its process started at started.
fn owner_started(host: &str, started: Option<&str>) -> Owner {
    Owner { pid_started: started.map(String::from), ..owner(host) }
}

/// The health of a run ME owns as owner_started records it, its state.json age seconds old, judged on a machine "here"
/// whose process 4242 started at now_started, and whose other pids no process has.
fn health_started(host: &str, started: Option<&str>, age: u64, now_started: Option<&str>) -> Option<Health> {
    let now_started = now_started.map(String::from);
    let pid_started = move |pid: i64| now_started.clone().filter(|_| pid == i64::from(ME_PID));
    let pid_alive = |pid: i64| pid == i64::from(ME_PID);
    let record = run_record("build", Some(owner_started(host, started)), None, None);
    record.health(age, ThisMachine::new("here", &pid_alive, &pid_started))
}

#[test]
fn a_late_heartbeat_is_running_while_its_orchestrator_started_as_recorded_still_runs_here() {
    let got = health_started("here", Some("t0"), STALE_SECONDS + 120, Some("t0"));
    let why = "no heartbeat for 12m, but its orchestrator, pid 4242, is still running here";
    assert_eq!(got, Some(Health::Running(why.to_string())));
}

#[test]
fn a_late_heartbeat_is_stale_when_its_pid_is_another_process_s_or_its_start_cannot_be_told() {
    let late = STALE_SECONDS + 120;
    let stale = Some(Health::Stale("no heartbeat for 12m".to_string()));
    // A later process took the pid; its start cannot be read; an older release recorded no start; another machine's
    // process, whose start text this machine's matches by chance.
    for (host, started, now_started) in [
        ("here", Some("t0"), Some("t1")),
        ("here", Some("t0"), None),
        ("here", None, Some("t0")),
        ("laptop", Some("t0"), Some("t0")),
    ] {
        assert_eq!(health_started(host, started, late, now_started), stale, "{host} {started:?} {now_started:?}");
    }
}

#[test]
fn dead_local_pid_is_stale_once_a_beat_is_late() {
    let record = run_record("build", Some(owner("here")), None, None);
    assert_eq!(
        health(&record, HEARTBEAT_SECONDS + 1, false).unwrap(),
        Health::Stale("orchestrator pid 4242 exited".into())
    );
    assert_eq!(health(&record, 10, false).unwrap().name(), RUNNING);
}

#[test]
fn pid_on_another_host_is_not_checked() {
    assert_eq!(health(&run_record("build", Some(owner("laptop")), None, None), 120, false).unwrap().name(), RUNNING);
}

#[test]
fn run_from_before_owners_existed() {
    let got = health(&run_record("spec", None, None, None), 7 * 3600 + 720, true);
    assert_eq!(got, Some(Health::Stale("no heartbeat for 7h12m".to_string())));
}

#[test]
fn finished_and_failed_runs_are_never_stale() {
    assert_eq!(health(&run_record("done", None, None, Some(APPROVE)), 1_000_000, true), None);
    assert_eq!(health(&run_record("build", None, Some("interrupted"), None), 1_000_000, true), None);
}

#[test]
fn a_done_run_not_yet_released_is_judged_by_its_owner_as_ending() {
    let owned = run_record("done", Some(owner("here")), None, Some(APPROVE));
    assert_eq!(health(&owned, 40, true), Some(Health::Running("pid 4242 on here, beat 40s ago".to_string())));
    assert_eq!(health(&owned, HEARTBEAT_SECONDS + 1, false).unwrap().name(), STALE);
}

#[test]
fn a_failed_run_with_an_empty_error_is_judged_by_its_heartbeat() {
    assert_eq!(health(&run_record("build", None, Some(""), None), 40, true).unwrap().name(), RUNNING);
}

#[test]
fn a_state_json_naming_no_run_is_driven_by_nothing() {
    let dir = "/proj/.octoflow-ai/runs/20260930-070000-c0ffee";
    let owned = serde_json::to_string(&owner("here")).unwrap();
    for text in ["{not json".to_string(), format!(r#"{{"done": true, "owner": {owned}}}"#), "[]".to_string()] {
        let run = SavedRun::read(40, dir, text.as_bytes());
        assert_eq!(run.health(ThisMachine::new("here", &|_| true, &|_| None)), None, "{text}");
    }
    // One of a format this engine does not read may be another release's, which may still drive it.
    let other = format!(r#"{{"run_id": "20260930-070000-c0ffee", "format": 999, "owner": {owned}}}"#);
    assert_eq!(
        SavedRun::read(40, dir, other.as_bytes())
            .health(ThisMachine::new("here", &|_| true, &|_| None))
            .unwrap()
            .name(),
        RUNNING
    );
}

#[test]
fn own_process_is_alive() {
    assert!(pid_alive(i64::from(std::process::id())));
}

#[test]
fn exited_process_is_not() {
    // A child that has exited and been waited for has no process left; its pid is free until reused.
    let mut child = std::process::Command::new("true").spawn().expect("true starts");
    let pid = child.id();
    child.wait().expect("true ends");
    assert!(!pid_alive(i64::from(pid)));
    assert!(!pid_alive(i64::from(i32::MAX) + 1));
}

#[test]
fn an_id_of_0_or_below_names_a_group() {
    // This process's own group holds this process; -1 leaves this process and init out, and holds the test runner
    // that started it.
    assert!(pid_alive(0));
    assert!(pid_alive(-1));
}

#[test]
fn another_users_process_is_alive() {
    // pid 1 is root's init: kill answers EPERM to any other user, and succeeds for root.
    assert!(pid_alive(1));
}

#[test]
fn local_host_is_the_systems_name() {
    let name = std::fs::read_to_string("/proc/sys/kernel/hostname").map(|n| n.trim().to_string());
    if let Ok(name) = name {
        assert_eq!(local_host(), name);
    }
    assert!(!local_host().is_empty());
}

/// The run saved as record, its state.json written age seconds ago, as Host::run_states reads it, lacking an ending
/// file as lacks says.
fn saved(record: &RunState, age: u64, lacks: bool) -> SavedRun {
    crate::test_support::read_saved(age, &record.to_json()).lacking_ending_file(lacks)
}

#[test]
fn each_saved_run_has_one_condition_by_its_precedence() {
    let here = Some(owner("here"));
    let closed = |mut s: RunState| {
        s.closed = Some("discarded the worktree".into());
        s
    };
    let running = |why: &str, ending| Condition::Running { why: why.into(), ending };
    let stale = |why: &str, ending| Condition::Stale { why: why.into(), ending };
    let beat = "pid 4242 on here, beat 40s ago";
    let late = "no heartbeat for 12m";
    let old = STALE_SECONDS + 120;
    let cases = [
        (saved(&run_record("build", here.clone(), None, None), 40, false), running(beat, false)),
        (saved(&run_record("build", here.clone(), None, None), old, false), stale(late, false)),
        (
            saved(&run_record("build", None, Some("the Builder failed"), None), old, false),
            Condition::Failed("the Builder failed".into()),
        ),
        (saved(&run_record("done", None, None, Some(APPROVE)), old, false), Condition::Finished { ending_left: false }),
        (saved(&run_record("done", None, None, Some(APPROVE)), old, true), Condition::Finished { ending_left: true }),
        // Done and not yet released: its ending runs, or was cut short.
        (saved(&run_record("done", here.clone(), None, Some(APPROVE)), 40, false), running(beat, true)),
        (saved(&run_record("done", here.clone(), None, Some(APPROVE)), old, false), stale(late, true)),
        // Done with an error saved, which no orchestrator writes: its change is finished all the same.
        (
            saved(&run_record("done", None, Some("interrupted"), Some(APPROVE)), old, false),
            Condition::Finished { ending_left: false },
        ),
        // Closed: close's own write makes its heartbeat fresh, and it may have been stale or failed before.
        (
            saved(&closed(run_record("build", None, None, None)), 0, false),
            Condition::Closed("discarded the worktree".into()),
        ),
        (
            saved(&closed(run_record("build", here.clone(), None, None)), old, false),
            Condition::Closed("discarded the worktree".into()),
        ),
        (
            saved(&closed(run_record("build", None, Some("interrupted"), None)), old, false),
            Condition::Closed("discarded the worktree".into()),
        ),
    ];
    for (run, want) in cases {
        assert_eq!(run.condition(ThisMachine::new("here", &|_| true, &|_| None)), want, "{:?}", run.shown().to_json());
    }
}

#[test]
fn an_unreadable_run_is_unreadable_whatever_drives_it() {
    let dir = "/proj/.octoflow-ai/runs/20260930-070000-c0ffee";
    let owned = serde_json::to_string(&owner("here")).unwrap();
    let machine = ThisMachine::new("here", &|_| true, &|_| None);
    // Another release's format: it may still be driven, and done as far as it reads; closed, it is driven by nothing,
    // though close's write leaves its beat fresh.
    let other = format!(r#"{{"run_id": "20260930-070000-c0ffee", "format": 999, "owner": {owned}}}"#);
    let Condition::Unreadable { problem, health } = SavedRun::read(40, dir, other.as_bytes()).condition(machine) else {
        panic!("readable");
    };
    assert!(problem.contains("format 999"), "{problem}");
    assert_eq!(health.unwrap().name(), RUNNING);
    let closed = format!(r#"{{"run_id": "20260930-070000-c0ffee", "format": 999, "owner": {owned}, "closed": "x"}}"#);
    let condition = SavedRun::read(0, dir, closed.as_bytes()).condition(machine);
    assert!(matches!(condition, Condition::Unreadable { health: None, .. }), "{condition:?}");
    assert_eq!(condition.running_why(), None);
    // A state.json naming no run is driven by nothing.
    let condition = SavedRun::read(40, dir, b"{not json").condition(machine);
    assert!(matches!(condition, Condition::Unreadable { health: None, .. }), "{condition:?}");
}

#[test]
fn a_run_succeeded_by_a_verdict_counting_as_success() {
    for (verdict, succeeded) in [
        (Some(APPROVE), true),
        (Some(crate::constants::FINISHED), true),
        (Some("CHANGES_REQUESTED"), false),
        (None, false),
    ] {
        assert_eq!(run_record("done", None, None, verdict).succeeded(), succeeded, "{verdict:?}");
    }
}
