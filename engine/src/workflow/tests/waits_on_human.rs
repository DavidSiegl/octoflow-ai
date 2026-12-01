//! When a turn lets the human's message reach its agent (Agents::await_human): while the agent is idle in an
//! interview, and once a non-interview agent has stalled, until its turn is over (Agents::end_human_wait); and when a
//! run lets its agents settle (Agents::settle) or
//! cancels them (Agents::cancel).

use std::cell::RefCell;

use super::*;
use crate::agents::Waiting;

/// Each Agents::await_human, Agents::end_human_wait, Agents::settle and Agents::cancel a fixture's run asks of its
/// agents, as asked_of records them.
#[derive(Default)]
struct Asked {
    /// Each await_human's role and Some(why), and each end_human_wait's role and None, in order.
    waits: RefCell<Vec<(String, Option<Waiting>)>>,
    /// The run as each settle found it, in order.
    settled: RefCell<Vec<Settle>>,
    /// The run as each cancel found it, in order.
    cancelled: RefCell<Vec<Settle>>,
}

/// The run as a settle or a cancel found it.
#[derive(Debug, PartialEq)]
struct Settle {
    /// Some turn of the run had its tokens counted.
    counted: bool,
    /// The run still had an owner: it was not released yet.
    owned: bool,
    /// The run's Ctrl-C was raised and not yet caught.
    interrupted: bool,
}

/// What f's run will ask of its agents' await_human, end_human_wait, settle and cancel, recorded from now on in place of the herdr's
/// answers, which do nothing.
fn asked_of(f: &Fixture) -> Rc<Asked> {
    let asked = Rc::new(Asked::default());
    let found = {
        let interrupt = f.interrupt.clone();
        move |run: &RunState| Settle {
            counted: run.turns.iter().any(|t| t.tokens.is_set()),
            owned: run.owner.is_some(),
            interrupted: interrupt.is_raised(),
        }
    };
    let a = Rc::clone(&asked);
    f.agents.replace_await_human(move |_, role, why| a.waits.borrow_mut().push((role.to_string(), Some(why))));
    let a = Rc::clone(&asked);
    f.agents.replace_end_human_wait(move |_, role| a.waits.borrow_mut().push((role.to_string(), None)));
    let (a, found_settled) = (Rc::clone(&asked), found.clone());
    f.agents.replace_settle(move |run| a.settled.borrow_mut().push(found_settled(run)));
    let a = Rc::clone(&asked);
    f.agents.replace_cancel(move |run| a.cancelled.borrow_mut().push(found(run)));
    asked
}

#[test]
fn an_idle_interview_and_a_stalled_agent_wait_on_the_human_until_their_turn_ends_and_a_working_one_does_not() {
    let f = Fixture::new(vec![("spec", vec![idle()]), ("build", vec![idle()]), ("review", vec![showing("working")])]);
    let (host, spec, build, review) =
        (Rc::clone(&f.host), f.state.spec_path(), f.state.build_path(1), f.state.review_path(1));
    // Each file written well after its agent went quiet: the build's past STALL_SECONDS.
    f.clock.hook(move |now| {
        let write = |path: &str, text: &str| {
            if host.read(path).unwrap().is_none() {
                host.write(path, text, false).unwrap();
            }
        };
        if now > 100.0 {
            write(&spec, "spec");
        }
        if now > (STALL_SECONDS + 200) as f64 {
            write(&build, "report");
        }
        if now > (STALL_SECONDS + 400) as f64 {
            write(&review, &format!("VERDICT: {APPROVE}\n"));
        }
    });
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert_eq!(ran, verdict(APPROVE));
    let mut waits = asked.waits.take();
    waits.dedup();
    let role = |r: &str| r.to_string();
    assert_eq!(
        waits,
        [
            (role("spec"), Some(Waiting::Interview)),
            (role("spec"), None),
            (role("build"), Some(Waiting::Idle)),
            (role("build"), None),
            (role("review"), None),
        ]
    );
}

#[test]
fn an_agent_that_reports_a_wait_waits_on_the_human_before_it_would_stall() {
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![idle()]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    let (host, spec, build) = (Rc::clone(&f.host), f.state.spec_path(), f.state.build_path(1));
    let waiting = build.replace("build-1.md", "build-1.waiting");
    // The report written well before STALL_SECONDS.
    f.clock.hook(move |now| {
        if host.read(&spec).unwrap().is_none() || host.read(&build).unwrap().is_some() {
            return;
        }
        if host.read(&waiting).unwrap().is_none() {
            host.write(&waiting, "the merge of pull request #526", false).unwrap();
        } else if now > 60.0 {
            host.write(&build, "report", false).unwrap();
        }
    });
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert_eq!(ran, verdict(APPROVE));
    assert!(asked.waits.take().contains(&("build".to_string(), Some(Waiting::Idle))));
}

/// A run's agents settle once its turns are over, before its tokens are counted: an ACP agent records a turn's usage
/// only when it answers the turn's prompt (cross-review 257 F7).
#[test]
fn a_finished_run_s_agents_settle_before_its_tokens_are_counted() {
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert_eq!(ran, verdict(APPROVE));
    assert_eq!(asked.settled.take(), [Settle { counted: false, owned: true, interrupted: false }]);
}

/// An interrupted run's agents are cancelled before its release: an ACP agent then gets a short wait to answer its
/// cancel with its usage, and the run reads as released only once that is recorded (cross-review 311 F1).
#[test]
fn an_interrupted_run_s_agents_are_cancelled_before_its_release() {
    let f = Fixture::new(vec![("spec", vec![idle()])]);
    let interrupt = f.interrupt.clone();
    f.clock.hook(move |now| {
        if now > 100.0 {
            interrupt.raise();
        }
    });
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert_eq!(ran, Err(Stopped::Interrupted));
    assert_eq!(asked.cancelled.take(), [Settle { counted: false, owned: true, interrupted: true }]);
    assert_eq!(asked.settled.take(), []);
}

/// A run that fails cancels its agents before its release, as an interrupted one does, so that an ACP agent's pending
/// prompt is cancelled and its usage recorded before the agent is killed (todo 117).
#[test]
fn a_failed_run_s_agents_are_cancelled_before_its_release() {
    let f = Fixture::new(vec![("spec", vec![spec_turn()]), ("build", vec![build_turn(1)])]);
    f.herdr.state().dropped.insert("build".into(), 2);
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert!(matches!(ran, Err(Stopped::Failed(_))), "{ran:?}");
    assert_eq!(asked.cancelled.take(), [Settle { counted: false, owned: true, interrupted: false }]);
    assert_eq!(asked.settled.take(), []);
}

/// A run taken over is another orchestrator's, and so are the files its agents' answers would be recorded in: its
/// agents are neither cancelled nor settled, only left for the run's end to kill (todo 117).
#[test]
fn a_taken_over_run_s_agents_are_not_cancelled() {
    let f = Fixture::new(vec![("spec", vec![spec_turn()]), ("build", vec![idle()])]);
    let path = format!("{}/state.json", f.state.dir());
    let host = Rc::clone(&f.host);
    f.clock.hook(move |now| {
        let mut files = host.state();
        let saved = files.files.get(&path).cloned().expect("a saved state.json");
        let mut saved: Value = serde_json::from_str(&saved).expect("state.json is JSON");
        if now > 30.0 && saved["owner"]["pid"] != 4242 {
            saved["owner"] =
                serde_json::json!({"host": "laptop", "pid": 4242, "started_at": "2026-09-30T07:00:00+00:00"});
            files.files.insert(path.clone(), saved.to_string());
        }
    });
    let asked = asked_of(&f);

    let ran = f.workflow(no_pr()).run();

    assert!(matches!(ran, Err(Stopped::TakenOver(_))), "{ran:?}");
    assert_eq!(asked.cancelled.take(), []);
    assert_eq!(asked.settled.take(), []);
}
