//! The watch of a --watch-pr run (workflow/watch.rs): each way it ends, a resume in the middle of it, a Ctrl-C between
//! two looks, and a run without the flag left as it was. The fake host plays the pull request's life
//! (FakeState::watched); the reading of gh's answers is host/tests.rs's.

use std::cell::RefCell;
use std::collections::VecDeque;

use super::pull_request::rounds;
use super::*;
use crate::host::{Check, CheckOutcome, GhError, WatchedPr};
use crate::pipeline::WATCH;
use crate::state::WatchStage;
use crate::workflow::watch::{judge, Judged};

const URL: &str = "https://github.com/o/r/pull/7";
const MERGE: &str = "cccccccccccccccccccccccccccccccccccccccc";

fn check(name: &str, outcome: CheckOutcome) -> Check {
    Check { name: name.into(), outcome, url: Some(format!("https://ci/{name}")) }
}

fn open(outcome: CheckOutcome) -> WatchedPr {
    WatchedPr::Open { conflicting: None, checks: vec![check("build", outcome)] }
}

/// Merged at merged_at, its merge commit's one check build at outcome, or with none.
fn merged(merged_at: i64, outcome: Option<CheckOutcome>) -> WatchedPr {
    let checks = outcome.map(|o| vec![check("build", o)]).unwrap_or_default();
    WatchedPr::Merged { commit: MERGE.into(), merged_at, checks }
}

/// A new --watch-pr run of the default workflow, approved in round 1, whose pull request answers each look as answers
/// says in turn, the last one from then on.
fn watching(answers: Vec<Result<WatchedPr, GhError>>) -> Fixture {
    let mut state = new_state();
    state.watch_pr = true;
    let f = Fixture::on(Rc::new(FakeHost::default()), state, rounds(&[APPROVE]));
    f.host.state().watched.insert(URL.into(), VecDeque::from(answers));
    f
}

/// Its life from open to built: checks running, passed, merged with the merge commit building, then built.
fn to_built() -> Vec<Result<WatchedPr, GhError>> {
    use CheckOutcome::{Passed, Pending};
    vec![Ok(open(Pending)), Ok(open(Passed)), Ok(merged(0, Some(Pending))), Ok(merged(0, Some(Passed)))]
}

/// The watch's lines in the run's log.
fn watch_log(f: &Fixture) -> Vec<String> {
    f.told.lines().into_iter().filter(|line| line.contains(URL)).collect()
}

#[test]
fn a_pull_request_merged_and_built_ends_the_run_done() {
    let f = watching(to_built());
    let start = f.clock.now();
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(f.host.state().watch_calls.len(), 4);
    // One look, then three more a poll apart.
    assert_eq!(f.clock.now() - start, 3.0 * 60.0);
    let saved = f.saved();
    assert_eq!(text(&saved, "phase"), Some("done".into()));
    assert_eq!((saved.get("watch_pr"), saved.get("watch")), (Some(&Value::Bool(true)), None));
    assert_eq!(
        watch_log(&f),
        [
            format!("opened {URL}"),
            format!("watching {URL} until it is merged and its merge commit's checks pass"),
            format!("{URL}: checks pending"),
            format!("{URL}: waiting for the merge"),
            format!("{URL}: merge commit building"),
            format!("{URL} is merged and its merge commit's checks passed"),
        ]
    );
    // Done as any run ends: the human told, the workspace closed.
    assert!(f.told.titles().iter().any(|t| t.contains("finished")), "{:?}", f.told.titles());
    assert!(called(&f, &Call::Close { workspace: "w1".into() }));
}

#[test]
fn each_stage_is_saved_as_the_watch_reaches_it() {
    let f = watching(to_built());
    let stages = Rc::new(RefCell::new(vec![]));
    let (seen, host, dir) = (Rc::clone(&stages), Rc::clone(&f.host), f.state.dir());
    f.clock.hook(move |_| {
        let saved = host.state().files.get(&format!("{dir}/state.json")).cloned().unwrap_or_default();
        let saved: Value = serde_json::from_str(&saved).unwrap_or(Value::Null);
        seen.borrow_mut().push((saved["phase"].as_str().map(String::from), saved["watch"].as_str().map(String::from)));
    });
    f.workflow(RunSettings::default()).run().unwrap();
    let watched: Vec<_> =
        stages.borrow().iter().filter(|(phase, _)| phase.as_deref() == Some(WATCH)).cloned().collect();
    let stage = |s: &str| (Some(WATCH.to_string()), Some(s.to_string()));
    assert_eq!(watched, [stage("checks_pending"), stage("awaiting_merge"), stage("merge_building")]);
}

/// The run's failure, and the state.json it left: in phase watch, resumable.
fn failed_watch(f: &Fixture) -> (String, Object) {
    let message = failure(f.workflow(RunSettings::default()).run());
    let saved = f.saved();
    assert_eq!((text(&saved, "phase"), text(&saved, "error")), (Some(WATCH.into()), Some(message.clone())));
    assert_eq!(saved.get("owner"), Some(&Value::Null));
    (message, saved)
}

#[test]
fn a_failing_check_fails_the_run_naming_it() {
    let f = watching(vec![Ok(open(CheckOutcome::Pending)), Ok(open(CheckOutcome::Failed))]);
    let (message, saved) = failed_watch(&f);
    assert_eq!(message, format!("pull request {URL} failed check build (https://ci/build)"));
    // The stage it last saw.
    assert_eq!(text(&saved, "watch"), Some("checks_pending".into()));
}

#[test]
fn a_conflict_fails_the_run_naming_the_base_and_the_files() {
    let files = vec!["a.rs".to_string(), "b.rs".to_string()];
    let f = watching(vec![Ok(WatchedPr::Open { conflicting: Some(files), checks: vec![] })]);
    let (message, _) = failed_watch(&f);
    let fix = "merge main into its branch and push, then resume the run";
    assert_eq!(message, format!("pull request {URL} conflicts with main in a.rs, b.rs; {fix}"));
    // Files git could not tell.
    let f = watching(vec![Ok(WatchedPr::Open { conflicting: Some(vec![]), checks: vec![] })]);
    let (message, _) = failed_watch(&f);
    assert_eq!(message, format!("pull request {URL} conflicts with main; {fix}"));
}

#[test]
fn a_pull_request_closed_unmerged_fails_the_run() {
    let f = watching(vec![Ok(open(CheckOutcome::Passed)), Ok(WatchedPr::Closed)]);
    let (message, _) = failed_watch(&f);
    assert_eq!(message, format!("pull request {URL} was closed without being merged"));
}

#[test]
fn a_merge_commit_failing_its_build_fails_the_run() {
    let f = watching(vec![Ok(merged(0, Some(CheckOutcome::Pending))), Ok(merged(0, Some(CheckOutcome::Failed)))]);
    let (message, saved) = failed_watch(&f);
    assert_eq!(
        message,
        format!(
            "pull request {URL} is merged, but its merge commit {MERGE} failed check build (https://ci/build); the \
             change is on main, and nothing was reverted"
        )
    );
    assert_eq!(text(&saved, "watch"), Some("merge_building".into()));
}

#[test]
fn a_merge_commit_no_check_reports_on_is_done_after_the_grace() {
    let f = watching(vec![]);
    let merged_at = f.clock.now() as i64;
    f.host.state().watched.insert(URL.into(), VecDeque::from([Ok(merged(merged_at, None))]));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(text(&f.saved(), "phase"), Some("done".into()));
    // Looked at merged_at and each poll after it, until 600 s had passed.
    assert_eq!(f.host.state().watch_calls.len(), 11);
}

#[test]
fn gh_failing_once_is_looked_at_again() {
    let mut answers = vec![Err(GhError::Failed(OrchestratorError("HTTP 502".into())))];
    answers.extend(to_built());
    let f = watching(answers);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(f.host.state().watch_calls.len(), 5);
    assert!(watch_log(&f).contains(&format!("could not read {URL}, looking again in 60 s: HTTP 502")));
}

#[test]
fn gh_that_cannot_be_used_fails_the_run() {
    let f = watching(vec![Err(GhError::Unusable(OrchestratorError("gh auth login".into())))]);
    let (message, _) = failed_watch(&f);
    assert_eq!(message, format!("cannot watch {URL}: gh auth login"));
    assert_eq!(f.host.state().watch_calls.len(), 1);
}

#[test]
fn a_ctrl_c_between_two_looks_interrupts_the_watch() {
    let f = watching(vec![Ok(open(CheckOutcome::Pending))]);
    let (interrupt, host) = (f.interrupt.clone(), Rc::clone(&f.host));
    f.clock.hook(move |_| {
        if !host.state().watch_calls.is_empty() {
            interrupt.raise();
        }
    });
    assert_eq!(f.workflow(RunSettings::default()).run(), Err(Stopped::Interrupted));
    let saved = f.saved();
    assert_eq!((text(&saved, "phase"), text(&saved, "error")), (Some(WATCH.into()), Some("interrupted".into())));
    assert_eq!(text(&saved, "watch"), Some("checks_pending".into()));
    assert_eq!(f.host.state().watch_calls.len(), 1);
}

#[test]
fn a_resumed_watch_looks_again_without_publishing() {
    let mut state = saved_run(WATCH, 1, FULL);
    state.pull_request = true;
    state.watch_pr = true;
    state.watch = Some(WatchStage::AwaitingMerge);
    state.verdict = Some(APPROVE.into());
    state.base_branch = Some("main".into());
    state.branch = Some(super::pull_request::BRANCH.into());
    state.pr_url = Some(URL.into());
    state.error = Some("interrupted".into());
    // The human has moved on to another branch since; the watch leaves the checkout be.
    let host = Rc::new(FakeHost::new(Some("abc123"), "elsewhere"));
    let f = Fixture::resume(host, state, vec![], &[], &[]);
    f.host.state().watched.insert(URL.into(), VecDeque::from([Ok(merged(0, Some(CheckOutcome::Passed)))]));
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(f.host.state().watch_calls, [URL]);
    let host = f.host.state();
    assert!(host.prs.is_empty());
    assert_eq!(host.branch, "elsewhere");
    assert!(host.git_calls.iter().all(|c| !["switch", "push", "commit", "merge"].contains(&c[0].as_str())));
    drop(host);
    assert!(watch_log(&f)[0].ends_with("is merged and its merge commit's checks passed"), "{:?}", watch_log(&f));
    assert_eq!(text(&f.saved(), "phase"), Some("done".into()));
}

#[test]
fn without_the_flag_nothing_is_watched_and_state_json_has_no_watch() {
    let f = Fixture::new(rounds(&[APPROVE]));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(f.host.state().watch_calls.is_empty());
    let saved = f.saved();
    assert_eq!((saved.get("watch_pr"), saved.get("watch")), (None, None));
    assert!(!f.told.lines().iter().any(|line| line.contains("watching")));
}

// -- judge -------------------------------------------------------------------------------------------------------

fn judged(pr: WatchedPr, now: i64) -> Judged {
    judge(&pr, URL, "main", now)
}

#[test]
fn a_failure_outweighs_checks_still_running_and_each_failed_one_is_named() {
    use CheckOutcome::{Failed, Passed, Pending};
    let checks = vec![
        check("lint", Pending),
        check("test", Failed),
        Check { name: "sonar".into(), outcome: Failed, url: None },
        check("build", Passed),
    ];
    assert_eq!(
        judged(WatchedPr::Open { conflicting: None, checks }, 0),
        Judged::Failed(format!("pull request {URL} failed checks test (https://ci/test), sonar"))
    );
}

#[test]
fn an_open_pull_request_with_no_check_waits_for_the_merge() {
    assert_eq!(
        judged(WatchedPr::Open { conflicting: None, checks: vec![] }, 0),
        Judged::Wait(WatchStage::AwaitingMerge)
    );
}

#[test]
fn a_merge_commit_with_no_check_is_waited_on_for_the_grace_alone() {
    let merged_at = 1_000;
    assert_eq!(judged(merged(merged_at, None), merged_at + 599), Judged::Wait(WatchStage::MergeBuilding));
    assert_eq!(judged(merged(merged_at, None), merged_at + 600), Judged::Done);
    // Its checks passed: done at once.
    assert_eq!(judged(merged(merged_at, Some(CheckOutcome::Passed)), merged_at), Judged::Done);
}
