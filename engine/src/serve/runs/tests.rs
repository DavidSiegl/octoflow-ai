//! RunWatch, and plain_name and ProjectRuns' refusals, without a server.

use std::sync::atomic::{AtomicI64, Ordering};

use super::*;
use crate::constants::{APPROVE, HEARTBEAT_SECONDS, STALE_SECONDS};
use crate::herdr::ProcessHerdr;
use crate::runs::STALE;
use crate::serve::fake::{reached, FakeConsole, ServeHost};
use crate::serve::{FINISHED_RUN_WRITES, SERVE_POLL};

const SERVE_ID: &str = "20261024-120000-5e7e00";

fn run_dir() -> String {
    crate::state::run_dir("/proj", SERVE_ID)
}

/// A run's state.json as serve's tests save it: a fresh run in round 1's build, with the extra keys.
fn serve_state(extra: &[(&str, Value)]) -> String {
    let mut fresh = crate::state::RunState::new(SERVE_ID, "add a rate limiter", "/proj");
    (fresh.phase, fresh.round) = ("build".into(), 1);
    let Value::Object(mut state) = fresh.to_json() else { unreachable!("a state is saved as an object") };
    for (key, value) in extra {
        state.insert(key.to_string(), value.clone());
    }
    Value::Object(state).to_string()
}

struct Watched {
    host: Arc<ServeHost>,
    project: ProjectRuns,
}

impl Watched {
    fn new() -> Watched {
        let host = Arc::new(ServeHost::default());
        let project = ProjectRuns::new(reached(&host, &Arc::default()), vec![]);
        Watched { host, project }
    }

    fn save(&self, age: u64, extra: &[(&str, Value)]) {
        let mut s = self.host.state();
        s.files.insert(format!("{}/state.json", run_dir()), serve_state(extra));
        s.ages.insert(SERVE_ID.to_string(), age);
    }
}

/// The keys that make a saved run an "acp" one, in the state format such a run is saved in.
fn acp() -> Vec<(&'static str, Value)> {
    vec![("backend", Value::from("acp")), ("format", Value::from(crate::state::ACP_STATE_FORMAT))]
}

fn kinds(events: &[Event]) -> Vec<&str> {
    events.iter().map(|e| e.kind).collect()
}

#[test]
fn first_poll_sends_everything() {
    let w = Watched::new();
    w.save(0, &[]);
    w.host.state().files.insert(format!("{}/spec.md", run_dir()), "# Spec\n".to_string());
    let mut watch = RunWatch::new(&w.project);
    let events = watch.poll();
    assert_eq!(kinds(&events), ["record", "files", "listed"]);
    let runs: Vec<Option<&str>> = events.iter().map(|e| e.payload.get("run").and_then(Value::as_str)).collect();
    assert_eq!(runs, [Some(SERVE_ID), Some(SERVE_ID), None]);
    assert_eq!(events[0].payload.get("record").and_then(|r| r.get("phase")), Some(&Value::from("build")));
    assert_eq!(events[1].payload.get("files").unwrap().to_string(), r#"[{"name":"spec.md","mtime":0,"size":7}]"#);
    assert_eq!(watch.poll(), vec![]);
}

#[test]
fn an_older_heartbeat_alone_is_no_event() {
    let w = Watched::new();
    w.save(10, &[]);
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    w.save(50, &[]);
    assert_eq!(watch.poll(), vec![]);
}

#[test]
fn a_newer_heartbeat_of_a_running_run_is_a_record_event() {
    let w = Watched::new();
    let beat = |at: &str| [("heartbeat_at", Value::from(at))];
    w.save(10, &beat("2026-10-24T12:00:00Z"));
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    // The record is the same but for its age, which the app counts from the event that brought it.
    w.save(0, &beat("2026-10-24T12:01:00Z"));
    let events = watch.poll();
    assert_eq!(kinds(&events), ["record"]);
    assert_eq!(events[0].payload.get("record").and_then(|r| r.get("heartbeat_age")), Some(&Value::from(0)));
    assert_eq!(watch.poll(), vec![]);
}

#[test]
fn a_run_turning_stale_is_an_event() {
    let w = Watched::new();
    w.save(10, &[]);
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    w.save(STALE_SECONDS + 1, &[]);
    let events = watch.poll();
    assert_eq!(kinds(&events), ["record"]);
    assert_eq!(events[0].payload.get("record").and_then(|r| r.get("health")), Some(&Value::from(STALE)));
}

#[test]
fn a_change_of_what_a_running_acp_run_asks_is_an_event() {
    let w = Watched::new();
    let agents = serde_json::from_str::<Value>(r#"{"build": {"name": "build-5e7e00", "pane": "", "kind": "claude"}}"#);
    w.save(0, &[acp(), vec![("agents", agents.unwrap())]].concat());
    let journal = format!("{}/build.events.jsonl", run_dir());
    let asking = "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"waiting\", \"why\": \"idle\"}\n";
    w.host.state().files.insert(journal.clone(), asking.to_string());
    let mut watch = RunWatch::new(&w.project);
    let asks = |events: &[Event]| events[0].payload["record"]["asks"].clone();

    let first = watch.poll();
    let unchanged = watch.poll();
    w.host.state().files.insert(journal, format!("{asking}{{\"seq\": 2, \"kind\": \"prompt\", \"text\": \"go\"}}\n"));
    let prompted = watch.poll();

    assert_eq!(
        asks(&first),
        serde_json::json!([{"role": "build", "permissions": [], "waiting": "idle", "message": null, "message_cut": false}])
    );
    assert_eq!(unchanged, vec![]);
    // The journal is one of the run's files, so its growth is told of too.
    assert_eq!(kinds(&prompted), ["record", "files"]);
    assert_eq!(asks(&prompted), serde_json::json!([]));
}

/// Save a running "acp" run whose agents are of roles, and the journals of those roles journals gives as (role, text).
fn save_asking(w: &Watched, roles: &[&str], journals: &[(&str, &str)]) {
    let agents: serde_json::Map<String, Value> = roles
        .iter()
        .map(|role| {
            (role.to_string(), serde_json::json!({"name": format!("{role}-5e7e00"), "pane": "", "kind": "claude"}))
        })
        .collect();
    w.save(0, &[acp(), vec![("agents", Value::Object(agents))]].concat());
    for (role, text) in journals {
        w.host.state().files.insert(format!("{}/{role}.events.jsonl", run_dir()), text.to_string());
    }
}

#[test]
fn a_role_whose_journal_cannot_be_told_is_left_out_of_what_the_run_asks() {
    let w = Watched::new();
    let asking = "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"waiting\", \"why\": \"interview\"}\n";
    save_asking(&w, &["spec", "build", "review"], &[("spec", "{\"journal\": 2}\n"), ("build", asking)]);

    let records = w.project.records().expect("a run with a journal of another version still lists");

    let asks = serde_json::to_value(&records[0].asks).unwrap();
    assert_eq!(
        asks,
        serde_json::json!([{"role": "build", "permissions": [], "waiting": "interview", "message": null, "message_cut": false}])
    );
}

/// The keys of a run in its spec step, the human-paced one, with the spec turn under way.
fn interviewing() -> Vec<(&'static str, Value)> {
    let turn = serde_json::json!({
        "step": "spec", "role": "spec", "round": 1, "quality_round": 0, "file": "spec.md", "agent": "claude",
        "model": null, "session": null, "tokens": null, "human_paced": true, "started_at": "2026-10-24T12:00:00Z",
        "ended_at": null, "seconds": null,
    });
    vec![("phase", Value::from("spec")), ("turns", Value::Array(vec![turn]))]
}

#[test]
fn an_acp_interview_waits_only_while_its_agent_waits_for_the_human() {
    let w = Watched::new();
    let agents = serde_json::json!({"spec": {"name": "spec-5e7e00", "pane": "", "kind": "claude"}});
    w.save(0, &[acp(), interviewing(), vec![("agents", agents)]].concat());
    let journal = format!("{}/spec.events.jsonl", run_dir());
    let working =
        "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"prompt\", \"text\": \"interview\", \"from\": \"orchestrator\"}\n";
    w.host.state().files.insert(journal.clone(), working.to_string());
    let waiting = || serde_json::to_value(&w.project.records().unwrap()[0].waiting).unwrap();

    let while_working = waiting();
    w.host
        .state()
        .files
        .insert(journal.clone(), format!("{working}{{\"seq\": 2, \"kind\": \"waiting\", \"why\": \"interview\"}}\n"));
    let while_asking = waiting();

    assert_eq!(while_working, Value::Null);
    assert_eq!(while_asking, serde_json::json!({"reason": "interview", "detail": "spec"}));
}

#[test]
fn an_acp_interview_whose_journal_cannot_be_told_waits_as_its_turn_says() {
    let w = Watched::new();
    let agents = serde_json::json!({"spec": {"name": "spec-5e7e00", "pane": "", "kind": "claude"}});
    w.save(0, &[acp(), interviewing(), vec![("agents", agents)]].concat());
    let journal = format!("{}/spec.events.jsonl", run_dir());
    let waiting = || serde_json::to_value(&w.project.records().unwrap()[0].waiting).unwrap();
    let interview = serde_json::json!({"reason": "interview", "detail": "spec"});

    let missing = waiting();
    w.host.state().files.insert(journal.clone(), "{\"journal\": 2}\n".to_string());
    let other_version = waiting();
    w.host.state().files.insert(journal, "{\"journal\": 1}\n".to_string());
    w.host.state().read_error = Some("ssh: connection reset".to_string());
    let unread = waiting();

    assert_eq!((missing, other_version, unread), (interview.clone(), interview.clone(), interview));
}

#[test]
fn a_herdr_interview_waits_while_its_turn_is_under_way() {
    let w = Watched::new();
    let agents = serde_json::json!({"spec": {"name": "spec-5e7e00", "pane": "w1:p2", "kind": "claude"}});
    w.save(0, &[interviewing(), vec![("agents", agents)]].concat());

    let records = w.project.records().unwrap();

    let waiting = serde_json::to_value(&records[0].waiting).unwrap();
    assert_eq!(waiting, serde_json::json!({"reason": "interview", "detail": "spec"}));
}

#[test]
fn a_journal_is_read_again_only_once_it_changed() {
    let w = Watched::new();
    let asking = "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"waiting\", \"why\": \"idle\"}\n";
    save_asking(&w, &["build"], &[("build", asking)]);
    let journal = format!("{}/build.events.jsonl", run_dir());
    let reads = || w.host.state().reads.iter().filter(|path| **path == journal).count();

    w.project.records().unwrap();
    w.project.records().unwrap();
    let after_two = reads();
    w.host
        .state()
        .files
        .insert(journal.clone(), format!("{asking}{{\"seq\": 2, \"kind\": \"prompt\", \"text\": \"go\"}}\n"));
    let records = w.project.records().unwrap();

    assert_eq!((after_two, reads()), (1, 2));
    assert_eq!(records[0].asks, Some(vec![]));
}

#[test]
fn a_journal_that_could_not_be_read_is_read_again_though_it_did_not_change() {
    let w = Watched::new();
    let asking = "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"waiting\", \"why\": \"interview\"}\n";
    save_asking(&w, &["build"], &[("build", asking)]);
    w.host.state().read_error = Some("ssh: connection reset".to_string());
    let failed = w.project.records().unwrap();
    w.host.state().read_error = None;

    let records = w.project.records().unwrap();

    assert_eq!(failed[0].asks, Some(vec![]));
    let asks = serde_json::to_value(&records[0].asks).unwrap();
    assert_eq!(
        asks,
        serde_json::json!([{"role": "build", "permissions": [], "waiting": "interview", "message": null, "message_cut": false}])
    );
}

#[test]
fn a_finished_runs_files_are_read_until_they_settle_and_then_only_when_it_changes() {
    let w = Watched::new();
    let done = [("phase", Value::from("done")), ("verdict", Value::from(APPROVE))];
    w.save(0, &done);
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    // The engine writes summary.md after the save that finished the run: the next poll still reads it.
    w.host.state().files.insert(format!("{}/summary.md", run_dir()), "done".to_string());
    let events = watch.poll();
    assert_eq!(kinds(&events), ["files"]);
    assert_eq!(events[0].payload.get("files").unwrap().to_string(), r#"[{"name":"summary.md","mtime":0,"size":4}]"#);
    // Once the finishing save is FINISHED_RUN_WRITES old, a poll that reads the same list as the one before settles
    // it, and from then on nothing lists the run's files.
    w.save(FINISHED_RUN_WRITES.as_secs(), &done);
    assert_eq!(watch.poll(), vec![]);
    let listings = w.host.state().run_files_inside_calls;
    assert_eq!(watch.poll(), vec![]);
    assert_eq!(w.host.state().run_files_inside_calls, listings);
    w.save(0, &[done[0].clone(), done[1].clone(), ("closed", Value::from("2026-10-24T12:00:00Z"))]);
    assert_eq!(kinds(&watch.poll()), ["record"]);
    w.host.state().files.insert(format!("{}/metrics.json", run_dir()), "{}".to_string());
    assert_eq!(kinds(&watch.poll()), ["files"]);
}

#[test]
fn a_blocked_acp_run_closed_a_moment_ago_asks_nothing_and_its_journals_are_not_read() {
    let w = Watched::new();
    let journal = format!("{}/build.events.jsonl", run_dir());
    let asking = "{\"journal\": 1}\n{\"seq\": 1, \"kind\": \"waiting\", \"why\": \"idle\"}\n";
    w.host.state().files.insert(journal.clone(), asking.to_string());
    // close's write leaves the beat fresh (age 0), so the run's health still reads Running.
    let blocked = serde_json::json!({"file": "build-1.md", "question": "which store?", "k": 1});
    let agents = serde_json::json!({"build": {"name": "build-5e7e00", "pane": "", "kind": "claude"}});
    let closed = ("closed", Value::from("workspace closed"));
    w.save(0, &[acp(), vec![("agents", agents), ("blocked", blocked), closed]].concat());

    let records = w.project.records().unwrap();

    assert_eq!((records[0].condition, records[0].waiting.clone()), ("closed", None));
    assert_eq!(records[0].asks, Some(vec![]));
    assert!(!w.host.state().reads.contains(&journal));
}

#[test]
fn a_run_closed_while_stale_has_its_files_settle() {
    let w = Watched::new();
    // Closed while stale with no error: its health stays Stale for good.
    let closed = [("closed", Value::from("workspace closed"))];
    w.save(STALE_SECONDS + 1, &closed);
    w.host.state().files.insert(format!("{}/spec.md", run_dir()), "# Spec\n".to_string());
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    assert_eq!(watch.poll(), vec![]);
    let listings = w.host.state().run_files_inside_calls;

    assert_eq!(watch.poll(), vec![]);

    assert_eq!(w.host.state().run_files_inside_calls, listings);
}

#[test]
fn a_finished_runs_file_written_later_than_a_poll_interval_is_still_sent() {
    let w = Watched::new();
    let done = [("phase", Value::from("done")), ("verdict", Value::from(APPROVE))];
    let late = SERVE_POLL.as_secs() * 3;
    assert!(late < FINISHED_RUN_WRITES.as_secs());
    w.save(0, &done);
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    // Polls with the same record and the same files, while the engine is still writing summary.md.
    for age in 1..late {
        w.save(age, &done);
        assert_eq!(watch.poll(), vec![]);
    }
    w.host.state().files.insert(format!("{}/summary.md", run_dir()), "done".to_string());
    w.save(late, &done);
    let events = watch.poll();
    assert_eq!(kinds(&events), ["files"]);
    assert_eq!(events[0].payload.get("files").unwrap().to_string(), r#"[{"name":"summary.md","mtime":0,"size":4}]"#);
}

#[test]
fn a_finished_runs_file_written_after_its_files_settled_is_sent_once_state_json_is_saved_again() {
    let w = Watched::new();
    let saved_at = |at: &str| ("heartbeat_at", Value::from(at));
    let failed = |at: &str| [("phase", Value::from("done")), ("error", Value::from("the build failed")), saved_at(at)];
    let settled = FINISHED_RUN_WRITES.as_secs() + 10;
    w.save(settled, &failed("2026-10-24T12:00:00Z"));
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    assert_eq!(watch.poll(), vec![]);
    // summary.md lands after the files settled: nothing tells of it until the engine saves state.json again.
    w.host.state().files.insert(format!("{}/summary.md", run_dir()), "failed".to_string());
    w.save(settled + 30, &failed("2026-10-24T12:00:00Z"));
    assert_eq!(watch.poll(), vec![]);
    // The save comes while polls fail, so that the next one that reads finds state.json older than the last one did.
    w.save(settled + 40, &failed("2026-10-24T12:01:40Z"));
    let events = watch.poll();
    assert_eq!(kinds(&events), ["record", "files"]);
    assert_eq!(events[1].payload.get("files").unwrap().to_string(), r#"[{"name":"summary.md","mtime":0,"size":6}]"#);
}

#[test]
fn a_finished_run_saved_again_late_is_a_record_event_aged_from_that_save() {
    let w = Watched::new();
    let done = |at: &str| {
        [("phase", Value::from("done")), ("verdict", Value::from(APPROVE)), ("heartbeat_at", Value::from(at))]
    };
    w.save(FINISHED_RUN_WRITES.as_secs() + 10, &done("2026-10-24T12:00:00Z"));
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    assert_eq!(watch.poll(), vec![]);
    // The late save (RunOwner::save_released) leaves the record as it was but for its age, which the app counts from
    // the event that brought it.
    w.save(0, &done("2026-10-24T12:01:00Z"));
    let events = watch.poll();
    assert_eq!(kinds(&events), ["record"]);
    assert_eq!(events[0].payload.get("record").and_then(|r| r.get("heartbeat_age")), Some(&Value::from(0)));
    assert_eq!(watch.poll(), vec![]);
}

#[test]
fn a_run_of_this_host_whose_orchestrator_exited_is_stale() {
    static ASKED: AtomicI64 = AtomicI64::new(0);
    let w = Watched::new();
    let owner = Value::Object(object([
        ("host", Value::from(local_host())),
        ("pid", Value::from(4242)),
        ("started_at", Value::from("x")),
    ]));
    w.save(HEARTBEAT_SECONDS + 1, &[("owner", owner)]);
    let console = Arc::new(FakeConsole::default());
    let project = ProjectRuns::new(reached(&w.host, &console), vec![]).with_pid_alive(|pid| {
        ASKED.fetch_add(1, Ordering::SeqCst);
        assert_eq!(pid, 4242);
        false
    });
    let events = RunWatch::new(&project).poll();
    assert_eq!(kinds(&events), ["record", "files", "listed"]);
    // The project's pid_alive judged it, for its health and for whether it is resumable.
    assert_ne!(ASKED.load(Ordering::SeqCst), 0);
    let record = events[0].payload.get("record").unwrap();
    assert_eq!(
        (record.get("health"), record.get("health_reason")),
        (Some(&Value::from(STALE)), Some(&Value::from("orchestrator pid 4242 exited")))
    );
}

#[test]
fn a_problem_is_told_once_and_its_end_too() {
    let w = Watched::new();
    w.host.state().run_states_inside_error = Some("ssh: connection refused".to_string());
    let mut watch = RunWatch::new(&w.project);
    let problem = watch.poll();
    assert_eq!(kinds(&problem), ["problem"]);
    assert_eq!(problem[0].payload.to_string(), r#"{"error":"ssh: connection refused"}"#);
    assert_eq!(watch.poll(), vec![]);
    w.host.state().run_states_inside_error = None;
    w.save(0, &[]);
    let events = watch.poll();
    assert_eq!(kinds(&events), ["problem", "record", "files", "listed"]);
    assert_eq!(events[0].payload.to_string(), r#"{"error":null}"#);
    assert_eq!(watch.poll(), vec![]);
}

#[test]
fn listed_follows_only_the_first_poll_that_reads_the_project() {
    let w = Watched::new();
    let mut watch = RunWatch::new(&w.project);
    // A project with no runs tells of none, and still says it has told of every one.
    let events = watch.poll();
    assert_eq!(kinds(&events), ["listed"]);
    assert_eq!(events[0].payload.to_string(), "{}");
    w.save(0, &[]);
    assert_eq!(kinds(&watch.poll()), ["record", "files"]);
    w.host.state().run_states_inside_error = Some("ssh: connection refused".to_string());
    assert_eq!(kinds(&watch.poll()), ["problem"]);
    w.host.state().run_states_inside_error = None;
    assert_eq!(kinds(&watch.poll()), ["problem"]);
}

#[test]
fn a_run_whose_state_is_gone_gets_a_null_record() {
    let w = Watched::new();
    w.save(0, &[]);
    let mut watch = RunWatch::new(&w.project);
    watch.poll();
    w.host.state().files.clear();
    let events = watch.poll();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].sse(), format!("event: record\ndata: {{\"run\":\"{SERVE_ID}\",\"record\":null}}\n\n"));
}

#[test]
fn a_run_id_that_is_not_its_directory_name_is_its_directory_s_run_unreadable() {
    // A state.json whose run_id would lead the file listing out of the runs directory: the run is its directory's
    // (SavedRun::read), so what is listed is that directory's files, and the record says why it cannot be read.
    let w = Watched::new();
    w.host.state().files.insert(format!("{}/state.json", run_dir()), r#"{"run_id": "../.."}"#.to_string());
    w.host.state().files.insert(format!("{}/spec.md", run_dir()), "# Spec\n".to_string());
    let events = RunWatch::new(&w.project).poll();
    assert_eq!(kinds(&events), ["record", "files", "listed"]);
    let record = events[0].payload.get("record").unwrap();
    let error = format!(
        "{}/state.json names run ../.., not {SERVE_ID}, its directory's; name the directory ../.. again if it was \
         renamed, or remove {} if it is a copy",
        run_dir(),
        run_dir()
    );
    assert_eq!((record.get("id"), record.get("error")), (Some(&Value::from(SERVE_ID)), Some(&Value::from(error))));
    assert_eq!(events[1].payload.get("files").unwrap().to_string(), r#"[{"name":"spec.md","mtime":0,"size":7}]"#);
}

#[test]
fn plain_names_and_the_rest() {
    for name in ["spec.md", "..x", "a..b", ".hidden", "é", " ", "x\\y"] {
        assert_eq!(plain_name(name), Ok(name), "{name:?}");
    }
    for (name, said) in [
        ("", r#""""#),
        (".", r#"".""#),
        ("..", r#""..""#),
        ("../x", r#""../x""#),
        ("/etc/passwd", r#""/etc/passwd""#),
        ("a/", r#""a/""#),
        ("spec\0.md", r#""spec\0.md""#),
    ] {
        assert_eq!(plain_name(name), Err(RunReadError::Refused(format!("{said} is not a name in the run directory"))));
    }
}

#[test]
fn state_json_and_names_outside_the_run_are_refused_unread() {
    let w = Watched::new();
    w.save(0, &[]);
    w.host.state().files.insert("/proj/secret".to_string(), "secret".to_string());
    let refused = |run: &str, name: &str| match w.project.read(run, name, None) {
        Err(RunReadError::Refused(why)) => why,
        other => panic!("{run:?} {name:?} gave {other:?}"),
    };
    assert_eq!(refused(SERVE_ID, "state.json"), "state.json is not a handoff file");
    // The run id is checked first.
    assert_eq!(refused("..", "../secret"), "\"..\" is not a name in the run directory");
    assert_eq!(refused(SERVE_ID, "../../../secret"), "\"../../../secret\" is not a name in the run directory");
    assert!(matches!(w.project.files("../.."), Err(RunReadError::Refused(_))));
    assert_eq!(w.host.state().reads, Vec::<String>::new());
    assert_eq!(w.project.read(SERVE_ID, "spec.md", None), Ok(None));
    assert_eq!(w.host.state().reads, [format!("{}/spec.md", run_dir())]);
}

#[test]
fn an_agent_is_reached_in_the_herdr_server_its_run_saved() {
    let host = Arc::new(ServeHost::default());
    let console = Arc::new(FakeConsole::default());
    let project = ProjectRuns::new(reached(&host, &console), vec![]);
    console.state().screens.insert("build-5e7e00".to_string(), "> ready".to_string());
    let agents =
        serde_json::from_str::<Value>(r#"{"build": {"name": "build-5e7e00", "pane": "w1:p2", "kind": "claude"}}"#)
            .unwrap();
    let save = |server: Option<&str>| {
        let mut extra = vec![("agents", agents.clone())];
        extra.extend(server.map(|s| ("herdr_server", serde_json::from_str::<Value>(s).unwrap())));
        host.state().files.insert(format!("{}/state.json", run_dir()), serve_state(&extra));
    };
    let work = r#"{"HERDR_SOCKET_PATH":null,"HERDR_SESSION":"work"}"#;
    save(Some(work));
    assert_eq!(project.agent_text(SERVE_ID, "build", 10), Ok("> ready".to_string()));
    project.type_into(SERVE_ID, "build", &AgentInput::Keys(vec!["enter".to_string()])).unwrap();
    // The default session's, neither variable set, is reached as one too: serve's own variables are not its.
    save(Some(r#"{"HERDR_SOCKET_PATH":null,"HERDR_SESSION":null}"#));
    project.type_into(SERVE_ID, "build", &AgentInput::Text("go".to_string())).unwrap();
    // A run saved before runs saved their server, or saved with null, names none.
    save(None);
    project.agent_text(SERVE_ID, "build", 10).unwrap();
    save(Some("null"));
    project.agent_text(SERVE_ID, "build", 10).unwrap();
    let servers: Vec<Option<String>> =
        console.state().servers.iter().map(|s| s.as_ref().map(|s| serde_json::to_string(s).unwrap())).collect();
    let default = r#"{"HERDR_SOCKET_PATH":null,"HERDR_SESSION":null}"#;
    let expected = [Some(work), Some(work), Some(default), None, None].map(|s| s.map(String::from));
    assert_eq!(servers, expected);
    // A server of another shape is no server to guess at.
    save(Some(r#""work""#));
    let e = project.agent_text(SERVE_ID, "build", 10).unwrap_err();
    assert_eq!(e.to_string(), format!("{}/state.json: run state {SERVE_ID} is invalid: herdr_server: invalid type: string \"work\", expected struct HerdrServer", run_dir()));
    // One whose text is not JSON names its file once (cross-review 251 F6).
    host.state().files.insert(format!("{}/state.json", run_dir()), "{\"run_id\": \n".to_string());
    let e = project.agent_text(SERVE_ID, "build", 10).unwrap_err().to_string();
    assert!(e.starts_with(&format!("{}/state.json is not JSON (", run_dir())), "{e}");
    assert_eq!(console.state().typed.len(), 5);
}

/// Text herdr would take for its own option, typed to an earlier app run's herdr agent, is refused in its own words,
/// herdr not run: herdr was not unreachable (cross-review 265).
#[test]
fn a_text_herdr_would_take_for_its_option_is_refused_as_such_not_as_herdr_unreached() {
    let host = Arc::new(ServeHost::default());
    let console = Arc::new(FakeConsole::default());
    let herdr = ProcessHerdr::with_runner(None, |argv, _| panic!("herdr is run: {argv:?}"));
    let project = ProjectRuns::new(Reached { console: Arc::new(herdr), ..reached(&host, &console) }, vec![]);
    let agents = r#"{"build": {"name": "build-5e7e00", "pane": "w1:p2", "kind": "claude"}}"#;
    let agents = serde_json::from_str::<Value>(agents).unwrap();
    host.state().files.insert(format!("{}/state.json", run_dir()), serve_state(&[("agents", agents)]));

    let typed = project.type_into(SERVE_ID, "build", &AgentInput::Text("--help".to_string()));
    let keyed = project.type_into(SERVE_ID, "build", &AgentInput::Keys(vec!["--help".to_string()]));

    let refused =
        |what: &str| format!("{what} cannot start with -- and a letter or digit: herdr may take it for its own option");
    assert!(matches!(&typed, Err(RunReadError::Failed(e)) if e.0 == refused("a prompt")), "{typed:?}");
    assert!(matches!(&keyed, Err(RunReadError::Failed(e)) if e.0 == refused("a key")), "{keyed:?}");
}

#[test]
fn herdr_unreached_sends_to_the_cli_and_an_answered_error_is_herdr_s_own() {
    let failure = |e| match herdr_failure("build", e) {
        RunReadError::Failed(e) => e.0,
        other => panic!("{other:?}"),
    };
    let to_cli = "; follow the run and resume it from octoflow's command line";

    let missing = failure(HerdrError::Unreached(OrchestratorError::new("herdr is not on PATH")));
    let stopped = failure(HerdrError::new("server_not_running", "no server"));
    let answered = failure(HerdrError::new("pane_not_found", "no pane p2"));
    // A text herdr would take for its own option is refused before herdr is asked (cross-review 265).
    let refused = "a key cannot start with -- and a letter or digit: herdr may take it for its own option";
    let typed = failure(HerdrError::Failed(OrchestratorError::new(refused)));

    assert_eq!(
        missing,
        format!("cannot reach herdr, which this run's build agent runs in: herdr is not on PATH{to_cli}")
    );
    assert!(
        stopped.starts_with("cannot reach herdr, which this run's build agent runs in: ") && stopped.ends_with(to_cli)
    );
    assert_eq!(answered, OrchestratorError::from(HerdrError::new("pane_not_found", "no pane p2")).0);
    assert_eq!(typed, refused);
}
