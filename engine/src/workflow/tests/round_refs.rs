//! Each round's snapshot: saved as the round's last editing turn ends, on top of the round before's, replaced by a
//! resumed round's, and never a step the run waits on.
//!
//! Not here: that done keeps them while deleting the locks' refs (locked_files.rs), close deleting them
//! (crate::cli::close), and the snapshot leaving the work dir's index alone (crate::host).

use super::*;

const ROUND_1: &str = "refs/orchestrator/a1b2c3/round/1";
const ROUND_2: &str = "refs/orchestrator/a1b2c3/round/2";

/// Refs, each paired with what it points at: a parent (a commit or ref) or the ref's commit.
type RefPairs = Vec<(String, String)>;

/// The (ref, parent) of each snapshot the host stored, and the run's local refs with their commits.
fn stored(f: &Fixture) -> (RefPairs, RefPairs) {
    let h = f.host.state();
    (h.stored.clone(), h.refs.iter().map(|(r, sha)| (r.clone(), sha.clone())).collect())
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[test]
fn each_round_s_last_editing_turn_saves_its_snapshot_on_the_round_before_s() {
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![build_turn(1), build_turn(2)]),
        ("review", vec![review_turn(1, CHANGES_REQUESTED), review_turn(2, APPROVE)]),
    ]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));

    // Round 1 on the base, round 2 on round 1's; both kept after done.
    let (snapshots, refs) = stored(&f);
    assert_eq!(snapshots, [pair(ROUND_1, BASE_COMMIT), pair(ROUND_2, ROUND_1)]);
    assert_eq!(refs, [pair(ROUND_1, "stored1"), pair(ROUND_2, "stored2")]);
}

#[test]
fn a_snapshot_is_saved_before_the_verdict_step_reads_the_round() {
    let host = Rc::new(FakeHost::default());
    // The run's refs as the Reviewer's turn starts.
    let seen = seen();
    let review: Turn = {
        let (host, seen) = (Rc::clone(&host), Rc::clone(&seen));
        let mut review = review_turn(1, APPROVE);
        Box::new(move |prompt, state, h| {
            seen.borrow_mut().extend(host.state().refs.keys().cloned());
            review(prompt, state, h)
        })
    };
    let f = Fixture::on(
        host,
        new_state(),
        vec![("spec", vec![spec_turn()]), ("build", vec![build_turn(1)]), ("review", vec![review])],
    );
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(*seen.borrow(), [ROUND_1]);
}

#[test]
fn a_resumed_round_that_edits_again_replaces_its_snapshot() {
    let host = Rc::new(FakeHost::default());
    host.state().refs.extend([pair(ROUND_1, "old1"), pair(ROUND_2, "old2")]);
    let state = saved_run("build", 2, &["spec", "build", "review"]);
    let script = vec![("build", vec![build_turn(2)]), ("review", vec![review_turn(2, APPROVE)])];
    let f = Fixture::resume(host, state, script, &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    let (snapshots, refs) = stored(&f);
    assert_eq!(snapshots, [pair(ROUND_2, ROUND_1)]);
    assert_eq!(refs, [pair(ROUND_1, "old1"), pair(ROUND_2, "stored1")]);
}

#[test]
fn a_round_whose_round_before_has_no_snapshot_is_saved_on_the_base() {
    let state = saved_run("build", 2, &["spec", "build", "review"]);
    let script = vec![("build", vec![build_turn(2)]), ("review", vec![review_turn(2, APPROVE)])];
    let f = Fixture::resume(Rc::new(FakeHost::default()), state, script, &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(stored(&f).0, [pair(ROUND_2, BASE_COMMIT)]);
}

#[test]
fn a_failed_snapshot_is_logged_and_the_run_goes_on() {
    let host = Rc::new(FakeHost::default());
    host.state().store_snapshot_error = Some("disk full".into());
    let f = Fixture::on(host, new_state(), approved());
    let mut wf = f.workflow(RunSettings::default());

    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().error, None);
    assert!(f.host.state().refs.is_empty());
    let line = format!("could not save round 1's snapshot as {ROUND_1}; the run goes on: disk full");
    assert!(f.told.lines().contains(&line), "{:?}", f.told.lines());
}

#[test]
fn a_run_with_no_base_saves_no_snapshot() {
    let f = Fixture::on(Rc::new(FakeHost::new(None, "main")), new_state(), approved());
    let _ = f.workflow(RunSettings { pull_request: false, ..RunSettings::default() }).run();
    assert!(f.host.state().stored.is_empty());
}
