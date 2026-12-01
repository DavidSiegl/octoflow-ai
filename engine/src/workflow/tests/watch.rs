//! The watch of a --watch-pr run (workflow/watch.rs): each way it ends, its fix rounds, a resume in the middle of it, a
//! Ctrl-C between two looks, and a run without the flag left as it was. The fake host plays the pull request's life
//! (FakeState::watched); the reading of gh's answers is host/tests.rs's.

use std::cell::RefCell;
use std::collections::VecDeque;

use super::pull_request::rounds;
use super::pull_request::{git_calls, BRANCH};
use super::*;
use crate::constants::WORKTREES_DIR;
use crate::host::fake::SCANNED;
use crate::host::{Check, CheckOutcome, FailedCheck, GhError, WatchedPr};
use crate::pipeline::WATCH;
use crate::quality::Leak;
use crate::state::{FixCause, FixEnd, WatchFix, WatchStage};
use crate::workflow::watch::{judge, Judged};

const URL: &str = "https://github.com/o/r/pull/7";
const MERGE: &str = "cccccccccccccccccccccccccccccccccccccccc";
/// The pull request's head as publish pushed it: the fake's HEAD after the run's one commit.
const PUBLISHED: &str = "abc123+commit";

fn check(name: &str, outcome: CheckOutcome) -> Check {
    Check { name: name.into(), outcome, url: Some(format!("https://ci/{name}")) }
}

/// Open at head PUBLISHED, its one check build at outcome.
fn open(outcome: CheckOutcome) -> WatchedPr {
    open_at(PUBLISHED, outcome)
}

/// Open at head, its one check build at outcome.
fn open_at(head: &str, outcome: CheckOutcome) -> WatchedPr {
    WatchedPr::Open { head: head.into(), conflicting: None, checks: vec![check("build", outcome)] }
}

/// Open at head PUBLISHED and conflicting with its base in files.
fn conflicting(files: &[&str]) -> WatchedPr {
    let files = files.iter().map(|f| f.to_string()).collect();
    WatchedPr::Open { head: PUBLISHED.into(), conflicting: Some(files), checks: vec![] }
}

/// Merged at merged_at, its merge commit's one check build at outcome, or with none.
fn merged(merged_at: i64, outcome: Option<CheckOutcome>) -> WatchedPr {
    let checks = outcome.map(|o| vec![check("build", o)]).unwrap_or_default();
    WatchedPr::Merged { commit: MERGE.into(), merged_at, checks }
}

/// A new --watch-pr run of the default workflow, approved in round 1, whose pull request answers each look as answers
/// says in turn, the last one from then on, and whose published head failed check build (failed_build).
fn watching(answers: Vec<Result<WatchedPr, GhError>>) -> Fixture {
    let mut state = new_state();
    state.watch_pr = true;
    let f = Fixture::on(Rc::new(FakeHost::default()), state, rounds(&[APPROVE]));
    f.host.state().watched.insert(URL.into(), VecDeque::from(answers));
    f.host.state().failed_checks.insert(PUBLISHED.into(), vec![failed_build()]);
    f
}

/// watching, with --max-watch-fixes 0: a failing check or a conflict fails the run at once.
fn unfixed(answers: Vec<Result<WatchedPr, GhError>>) -> Fixture {
    let mut f = watching(answers);
    f.state.max_watch_fixes = 0;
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
    let f = unfixed(vec![Ok(open(CheckOutcome::Pending)), Ok(open(CheckOutcome::Failed))]);
    let (message, saved) = failed_watch(&f);
    assert_eq!(message, format!("pull request {URL} failed check build (https://ci/build)"));
    // The stage it last saw.
    assert_eq!(text(&saved, "watch"), Some("checks_pending".into()));
}

#[test]
fn a_conflict_fails_the_run_naming_the_base_and_the_files() {
    let f = unfixed(vec![Ok(conflicting(&["a.rs", "b.rs"]))]);
    let (message, _) = failed_watch(&f);
    let fix = "merge main into its branch and push, then resume the run";
    assert_eq!(message, format!("pull request {URL} conflicts with main in a.rs, b.rs; {fix}"));
    // Files git could not tell.
    let f = unfixed(vec![Ok(conflicting(&[]))]);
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
    state.branch = Some(BRANCH.into());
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

// -- fix rounds --------------------------------------------------------------------------------------------------

/// The pull request's head once fix round 1 pushed its commit on PUBLISHED.
const FIXED: &str = "abc123+commit+commit";

/// The worktree a fix round of the fixture's run works in.
fn fix_tree(f: &Fixture) -> String {
    format!("/proj/{WORKTREES_DIR}/{}", f.state.key())
}

/// The Builder's turn of fix round k: it changes fixed.py in the fix tree and reports in watch-fix-<k>.md.
fn fix_turn(f: &Fixture, k: usize) -> Turn {
    let (tree, dir) = (fix_tree(f), f.state.dir());
    Box::new(move |_, _, host| {
        host.write(&format!("{tree}/fixed.py"), &format!("fix {k}"), false).expect("the fake host writes");
        host.write(&format!("{dir}/watch-fix-{k}.md"), &format!("fixed {k}"), false).expect("the fake host writes");
        "done".to_string()
    })
}

/// The Builder's turn of fix round k that writes its report and changes nothing.
fn idle_fix_turn(f: &Fixture, k: usize) -> Turn {
    let dir = f.state.dir();
    writes(move |_| format!("{dir}/watch-fix-{k}.md"), "nothing to fix", "done")
}

/// The failed check build of PUBLISHED, a GitHub Actions job, as failed_checks gives it.
fn failed_build() -> FailedCheck {
    FailedCheck {
        name: "build".into(),
        url: Some("https://github.com/o/r/actions/runs/1/job/2".into()),
        description: None,
        log: Some("error[E0308]: mismatched types".into()),
    }
}

/// The pushes the run made, each git push's arguments.
fn pushes(f: &Fixture) -> Vec<Vec<String>> {
    f.host.state().git_calls.iter().filter(|c| c[0] == "push").cloned().collect()
}

#[test]
fn a_failing_check_is_fixed_pushed_and_the_watch_goes_on_to_done() {
    use CheckOutcome::{Failed, Passed, Pending};
    let mut answers = vec![Ok(open(Failed)), Ok(open_at(FIXED, Pending)), Ok(open_at(FIXED, Passed))];
    answers.extend([Ok(merged(0, Some(Passed)))]);
    let f = watching(answers);
    let prompts = seen();
    f.play("build", vec![recording(fix_turn(&f, 1), &prompts)]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let (dir, tree) = (f.state.dir(), fix_tree(&f));

    // The Builder was pointed at the checks file, which holds the job's log.
    let checks_path = format!("{dir}/watch-fix-1-checks.md");
    assert!(prompts.borrow()[0].contains(&checks_path), "{:?}", prompts.borrow());
    let checks = f.host.state().files[&checks_path].clone();
    assert!(checks.contains("## build") && checks.contains("error[E0308]: mismatched types"), "{checks}");

    // In a worktree of the run's branch, committed on top and pushed plainly, never forced.
    let calls = git_calls(&f);
    assert!(calls.contains(&strings(&["worktree", "add", "--quiet", &tree, BRANCH])), "{calls:?}");
    let body = format!("Fix round 1 of run {RUN_ID}.");
    assert!(calls.contains(&strings(&["commit", "--quiet", "-m", "Fix failing check build", "-m", &body])));
    let push = strings(&["push", "--quiet", "--set-upstream", "origin", BRANCH]);
    assert_eq!(pushes(&f), [push.clone(), push]);
    assert!(calls.iter().flatten().all(|arg| !arg.starts_with("--force")), "{calls:?}");
    assert!(!f.host.state().worktrees.contains_key(&tree));

    let saved = f.saved();
    assert_eq!(text(&saved, "phase"), Some("done".into()));
    let fixes = saved["watch_fixes"].as_array().expect("watch_fixes saved").clone();
    assert_eq!(fixes.len(), 1);
    assert_eq!(
        (fixes[0]["head"].as_str(), &fixes[0]["ended"]),
        (Some(PUBLISHED), &serde_json::json!({"pushed": FIXED}))
    );
    assert_eq!(fixes[0]["cause"], serde_json::json!({"checks": ["build"]}));
    // The fix turn counts among the run's turns.
    let turns = saved["turns"].as_array().expect("turns saved");
    assert!(turns.iter().any(|t| t["file"] == "watch-fix-1.md" && t["role"] == "build"), "{turns:?}");
    assert!(
        watch_log(&f).contains(&format!("{URL}: fixing failing check build (round 1 of 3)")),
        "{:?}",
        watch_log(&f)
    );
    assert!(f.told.lines().contains(&format!("fix round 1 pushed {FIXED} to {URL}")));
}

#[test]
fn a_conflict_is_merged_resolved_and_pushed() {
    use CheckOutcome::Passed;
    let f = watching(vec![Ok(conflicting(&["a.rs"])), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))]);
    let prompts = seen();
    f.play("build", vec![recording(fix_turn(&f, 1), &prompts)]);
    let tree = fix_tree(&f);
    // The base moves on, conflicting, once publish has merged it: as the fix tree is added.
    let host = Rc::clone(&f.host);
    f.host.state().before_git = Some(Box::new(move |_, args| {
        if args.starts_with(&["worktree", "add", "--quiet"]) {
            let mut h = host.state();
            h.upstream = Some("moved".into());
            h.conflicts = vec!["a.rs".into()];
        }
    }));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(prompts.borrow()[0].contains("a.rs") && prompts.borrow()[0].contains("merge is in progress"));
    let calls: Vec<(String, Vec<String>)> = f.host.state().git_log.clone();
    let in_tree: Vec<&Vec<String>> = calls.iter().filter(|(cwd, _)| *cwd == tree).map(|(_, args)| args).collect();
    assert!(in_tree.iter().any(|args| args[0] == "merge" && args[1] == "--no-edit"), "{in_tree:?}");
    let title = format!("Merge origin/main into {BRANCH}");
    assert!(in_tree.iter().any(|args| args.starts_with(&strings(&["commit", "--quiet", "-m", &title]))), "{in_tree:?}");
    assert_eq!(pushes(&f).len(), 2);
    assert!(!f.host.state().merge_head);
    let saved = f.saved();
    assert_eq!(saved["watch_fixes"][0]["cause"], serde_json::json!({"conflict": ["a.rs"]}));
    assert_eq!(text(&saved, "phase"), Some("done".into()));
}

#[test]
fn past_the_limit_the_run_fails_naming_the_fixes_taken() {
    use CheckOutcome::Failed;
    let mut f = watching(vec![Ok(open(Failed)), Ok(open_at(FIXED, Failed))]);
    f.state.max_watch_fixes = 1;
    f.play("build", vec![fix_turn(&f, 1)]);
    let (message, saved) = failed_watch(&f);
    assert_eq!(
        message,
        format!(
            "pull request {URL} failed check build (https://ci/build); the fix round taken was for failing check build"
        )
    );
    assert_eq!(saved["watch_fixes"].as_array().map(Vec::len), Some(1));
}

#[test]
fn a_head_already_fixed_waits_for_the_checks_of_the_push() {
    use CheckOutcome::{Failed, Passed};
    // GitHub still shows the old head failing after the push, then the new one.
    let answers = vec![Ok(open(Failed)), Ok(open(Failed)), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))];
    let f = watching(answers);
    f.play("build", vec![fix_turn(&f, 1)]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(f.saved()["watch_fixes"].as_array().map(Vec::len), Some(1));
    assert_eq!(pushes(&f).len(), 2);
}

#[test]
fn a_fix_round_that_changed_nothing_fails_the_run_at_the_next_look() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    f.play("build", vec![idle_fix_turn(&f, 1)]);
    let (message, saved) = failed_watch(&f);
    assert_eq!(
        message,
        format!(
            "pull request {URL} still has failing check build: fix round 1, for failing check build, changed nothing; \
             fix it by hand and push, then resume the run"
        )
    );
    assert_eq!(saved["watch_fixes"][0]["ended"], "changed_nothing");
    // Only publish pushed.
    assert_eq!(pushes(&f).len(), 1);
    assert!(f.told.lines().contains(&"fix round 1 changed nothing".to_string()));
}

#[test]
fn a_check_no_longer_failing_when_the_round_asks_takes_no_turn() {
    use CheckOutcome::{Failed, Passed};
    let f = watching(vec![Ok(open(Failed)), Ok(open(Passed)), Ok(merged(0, Some(Passed)))]);
    f.host.state().failed_checks.clear();
    // No turn is played: one would fail the run.
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(pushes(&f).len(), 1);
    let message = format!("fix round 1 ended: GitHub lists no failed check of {PUBLISHED} any more");
    assert!(f.told.lines().contains(&message), "{:?}", f.told.lines());
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], "dropped");
}

#[test]
fn with_the_gate_a_checks_round_judges_the_change_from_the_merge_base_with_origins_base() {
    use CheckOutcome::{Failed, Passed};
    let f = watching(vec![Ok(open(Failed)), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))]).gated();
    f.judging(vec![green(), green()]);
    f.play("build", vec![fix_turn(&f, 1)]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(git_calls(&f).contains(&strings(&["merge-base", "HEAD", "origin/main"])), "{:?}", git_calls(&f));
    assert_eq!(text(&f.saved(), "base"), Some("merge-base-of-origin/main".into()));
}

#[test]
fn without_the_gate_a_checks_round_leaves_the_base_alone() {
    use CheckOutcome::{Failed, Passed};
    let f = watching(vec![Ok(open(Failed)), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))]);
    f.play("build", vec![fix_turn(&f, 1)]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(!git_calls(&f).iter().any(|c| c[0] == "merge-base" && c[1] == "HEAD"), "{:?}", git_calls(&f));
}

#[test]
fn a_secret_in_the_fix_stops_the_push_in_phase_watch() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let host = Rc::clone(&f.host);
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            host.state().leaks = vec![Leak {
                rule: "github-pat".into(),
                file: "fixed.py".into(),
                line: 1,
                commit: SCANNED.into(),
                fingerprint: "x:fixed.py:github-pat:1".into(),
            }];
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    // Amended, not reset: a reset would undo a conflict round's merge.
    assert!(message.contains("git commit --amend --all --no-edit"), "{message}");
    assert!(message.contains("it stays in phase watch and pushes again"), "{message}");
    assert_eq!(pushes(&f).len(), 1);
}

/// A --watch-pr run interrupted in fix round 1, for cause, on head PUBLISHED, unpushed; its pull request answers
/// each look as answers says. With tree, the round's fix tree is still there, as the run's worktree.
fn mid_fix(cause: FixCause, answers: Vec<Result<WatchedPr, GhError>>, tree: bool) -> Fixture {
    let mut state = saved_run(WATCH, 1, FULL);
    state.pull_request = true;
    state.watch_pr = true;
    state.watch = Some(WatchStage::Fixing);
    state.verdict = Some(APPROVE.into());
    state.base_branch = Some("main".into());
    state.branch = Some(BRANCH.into());
    state.pr_url = Some(URL.into());
    state.error = Some("interrupted".into());
    state.watch_fixes =
        vec![WatchFix { head: PUBLISHED.into(), cause, quality_round_before: 0, ended: None, unknown: Object::new() }];
    let host = Rc::new(FakeHost::new(Some(PUBLISHED), "main"));
    let path = format!("/proj/{WORKTREES_DIR}/{}", state.key());
    if tree {
        state.worktree = Some(path.clone());
        host.state().worktrees.insert(path, BRANCH.into());
    }
    let f = Fixture::resume(host, state, vec![], &[], &[]);
    f.host.state().watched.insert(URL.into(), VecDeque::from(answers));
    f.host.state().failed_checks.insert(PUBLISHED.into(), vec![failed_build()]);
    f
}

#[test]
fn a_resume_mid_fix_finishes_the_round_while_the_head_is_the_one_it_answers() {
    let answers = vec![Ok(open(CheckOutcome::Failed)), Ok(merged(0, Some(CheckOutcome::Passed)))];
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), answers, false);
    // The checks file the round wrote before it was stopped.
    f.put(&format!("{}/watch-fix-1-checks.md", f.state.dir()), "# Failed checks");
    f.play("build", vec![fix_turn(&f, 1)]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(pushes(&f), [strings(&["push", "--quiet", "--set-upstream", "origin", BRANCH])]);
    assert_eq!(f.host.state().watch_calls, [URL, URL]);
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], serde_json::json!({"pushed": FIXED}));
}

#[test]
fn a_resume_mid_fix_of_a_pull_request_merged_since_gives_the_round_up() {
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), vec![Ok(merged(0, Some(CheckOutcome::Passed)))], true);
    // No turn is played: one would fail the run.
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(pushes(&f).is_empty());
    let (tree, calls) = (fix_tree(&f), git_calls(&f));
    assert!(calls.contains(&strings(&["worktree", "remove", &tree])), "{calls:?}");
    // A commit the round made and never pushed is not left on the branch.
    assert!(calls.contains(&strings(&["branch", "--quiet", "--force", BRANCH, PUBLISHED])), "{calls:?}");
    assert!(f.told.lines().contains(&format!("gave up fix round 1: {URL} is no longer open at {PUBLISHED}")));
    let saved = f.saved();
    assert_eq!(saved["watch_fixes"][0]["ended"], "dropped");
    assert_eq!(text(&saved, "phase"), Some("done".into()));
}

#[test]
fn a_round_given_up_whose_worktree_holds_changes_leaves_it_and_its_branch_alone() {
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into()]), vec![Ok(merged(0, Some(CheckOutcome::Passed)))], true);
    f.host.state().remove_error = Some("fatal: 'a.rs' contains modified or untracked files, use --force".into());
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let (tree, calls) = (fix_tree(&f), git_calls(&f));
    assert!(calls.iter().flatten().all(|arg| arg != "--force"), "{calls:?}");
    assert!(f.host.state().worktrees.contains_key(&tree));
    assert!(f.told.lines().iter().any(|l| l.starts_with(&format!("could not remove worktree {tree}: "))));
}

#[test]
fn a_worktree_an_earlier_round_left_at_another_commit_is_reset_to_the_head_answered() {
    use CheckOutcome::{Failed, Passed};
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), vec![Ok(open(Failed)), Ok(merged(0, Some(Passed)))], true);
    // Round 1's push, before the pull request moved to PUBLISHED: not an ancestor of it.
    f.host.state().head = Some("stale".into());
    f.play("build", vec![fix_turn(&f, 1)]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let tree = fix_tree(&f);
    let in_tree: Vec<Vec<String>> =
        f.host.state().git_log.iter().filter(|(cwd, _)| *cwd == tree).map(|(_, args)| args.clone()).collect();
    assert!(in_tree.contains(&strings(&["reset", "--quiet", "--hard", PUBLISHED])), "{in_tree:?}");
    assert!(f
        .told
        .lines()
        .contains(&format!("reset worktree {tree} from stale to {PUBLISHED}, the pull request's head")));
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], serde_json::json!({"pushed": FIXED}));
}

#[test]
fn a_worktree_left_at_another_commit_with_changes_stops_the_run_for_the_human() {
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), vec![Ok(open(CheckOutcome::Failed))], true);
    f.host.state().head = Some("stale".into());
    let tree = fix_tree(&f);
    f.host.state().changed.insert(format!("{tree}/half.rs"));
    let failed = f.workflow(f.as_saved()).run().unwrap_err();
    assert_eq!(
        failed.to_string(),
        format!(
            "worktree {tree} holds changes an earlier fix round left on stale, which is not on {PUBLISHED}, the pull \
             request's head; discard them there (git reset --hard and git clean -fd) and resume the run: it then \
             fixes {PUBLISHED}"
        )
    );
    assert!(!git_calls(&f).iter().any(|c| c[0] == "reset" || c[0] == "push"), "{:?}", git_calls(&f));
}

#[test]
fn a_resumed_conflict_round_with_every_file_staged_still_takes_its_turn() {
    use CheckOutcome::Passed;
    let answers = vec![Ok(conflicting(&["a.rs"])), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))];
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into()]), answers, true);
    // The merge is in progress with nothing left unmerged, its report not written.
    f.host.state().merge_head = true;
    let prompts = seen();
    f.play("build", vec![recording(fix_turn(&f, 1), &prompts)]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(prompts.borrow()[0].contains("a.rs hold git's conflict markers"), "{:?}", prompts.borrow());
    // The merge is the round's own: not started again.
    assert!(!git_calls(&f).iter().any(|c| c[0] == "merge"), "{:?}", git_calls(&f));
    assert_eq!(pushes(&f).len(), 1);
}

#[test]
fn a_resumed_conflict_round_whose_merge_is_committed_merges_nothing_again() {
    use CheckOutcome::Passed;
    let answers = vec![Ok(conflicting(&["a.rs"])), Ok(open_at("merged", Passed)), Ok(merged(0, Some(Passed)))];
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into()]), answers, true);
    f.host.state().head = Some("merged".into());
    f.host.state().ancestors.insert((PUBLISHED.into(), "merged".into()));
    // No turn is played: one would fail the run.
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert!(
        !calls.iter().any(|c| c[0] == "merge" || c == &strings(&["fetch", "--quiet", "origin", "main"])),
        "{calls:?}"
    );
    assert_eq!(pushes(&f).len(), 1);
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], serde_json::json!({"pushed": "merged"}));
}

#[test]
fn a_committed_merge_that_still_holds_conflict_markers_is_not_pushed() {
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into()]), vec![Ok(conflicting(&["a.rs"]))], true);
    f.host.state().head = Some("merged".into());
    f.host.state().ancestors.insert((PUBLISHED.into(), "merged".into()));
    f.host.state().markers = vec!["a.rs".into()];
    // Two merges, the second on top of the first.
    f.host.state().merges = vec!["merged first newer".into(), format!("first {PUBLISHED} older")];
    f.host.state().merges_since = PUBLISHED.into();
    let failed = f.workflow(f.as_saved()).run().unwrap_err();
    assert!(failed.to_string().starts_with(&format!("fix round 1 left conflict markers in a.rs in {}", fix_tree(&f))));
    assert!(pushes(&f).is_empty());
    // The staged tree, against what each committed merge brought in too, but not against the round's own first merge.
    let checked = |side: &str| {
        strings(&["-c", "core.quotePath=false", "diff", "--no-relative", "--cached", "--find-renames", "--check", side])
    };
    for side in ["newer", "older", PUBLISHED] {
        assert!(git_calls(&f).contains(&checked(side)), "{side}: {:?}", git_calls(&f));
    }
    assert!(!git_calls(&f).contains(&checked("first")), "{:?}", git_calls(&f));
}

#[test]
fn a_committed_merges_markers_resolved_in_the_tree_are_committed_on_top_and_pushed() {
    use CheckOutcome::Passed;
    let fixed = "merged+commit";
    let answers = vec![Ok(conflicting(&["a.rs"])), Ok(open_at(fixed, Passed)), Ok(merged(0, Some(Passed)))];
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into()]), answers, true);
    f.host.state().head = Some("merged".into());
    f.host.state().ancestors.insert((PUBLISHED.into(), "merged".into()));
    f.host.state().merges = vec![format!("merged {PUBLISHED} base")];
    f.host.state().merges_since = PUBLISHED.into();
    // The merge commit still holds a.rs's markers; the human resolved them in the tree, as the stop told them to.
    f.host.state().changed.insert(format!("{}/a.rs", fix_tree(&f)));
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(git_calls(&f).iter().any(|c| c[0] == "commit"), "{:?}", git_calls(&f));
    assert_eq!(pushes(&f).len(), 1);
    assert_eq!(f.saved()["watch_fixes"][0]["ended"], serde_json::json!({"pushed": fixed}));
}

#[test]
fn a_conflict_resolution_that_left_markers_is_neither_committed_nor_pushed() {
    let f = mid_fix(FixCause::Conflict(vec!["a.rs".into(), "b.rs".into()]), vec![Ok(conflicting(&["a.rs"]))], true);
    f.host.state().merge_head = true;
    f.host.state().markers = vec!["b.rs".into()];
    f.put(&format!("{}/watch-fix-1.md", f.state.dir()), "resolved");
    let failed = f.workflow(f.as_saved()).run().unwrap_err();
    let tree = fix_tree(&f);
    assert_eq!(
        failed.to_string(),
        format!(
            "fix round 1 left conflict markers in b.rs in {tree}; resolve them there and resume the run: it stays in \
             phase watch and commits and pushes then. If those lines are meant, as in a test fixture, commit and push \
             them there yourself and resume the run with --no-watch-pr, which ends it done"
        )
    );
    assert!(!git_calls(&f).iter().any(|c| c[0] == "commit" || c[0] == "push"), "{:?}", git_calls(&f));
    assert!(f.host.state().merge_head);
}

#[test]
fn a_merge_a_checks_round_started_itself_and_left_with_markers_is_not_pushed() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let host = Rc::clone(&f.host);
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            // The role merges origin's base in to fix the check, and leaves a.rs half resolved.
            let mut fake = host.state();
            fake.merge_head = true;
            fake.markers = vec!["a.rs".into()];
            drop(fake);
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert!(
        message.starts_with(&format!("fix round 1 left conflict markers in a.rs in {}", fix_tree(&f))),
        "{message}"
    );
    assert_eq!(pushes(&f).len(), 1);
    // Judged against the merge's side too.
    let checked = strings(&[
        "-c",
        "core.quotePath=false",
        "diff",
        "--no-relative",
        "--cached",
        "--find-renames",
        "--check",
        "MERGE_HEAD",
    ]);
    assert!(git_calls(&f).contains(&checked), "{:?}", git_calls(&f));
}

#[test]
fn a_conflict_rounds_markers_are_caught_after_its_merge_was_reset_away() {
    let f = watching(vec![Ok(conflicting(&["a.rs"]))]);
    let (host, before) = (Rc::clone(&f.host), Rc::clone(&f.host));
    f.host.state().before_git = Some(Box::new(move |_, args| {
        if args.starts_with(&["worktree", "add", "--quiet"]) {
            let mut h = before.state();
            h.upstream = Some("moved".into());
            h.conflicts = vec!["a.rs".into()];
        }
    }));
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            // A plain `git reset` in the turn: no merge in progress any more, a.rs's markers left in the tree.
            let mut fake = host.state();
            fake.merge_head = false;
            fake.markers = vec!["a.rs".into()];
            drop(fake);
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert!(
        message.starts_with(&format!("fix round 1 left conflict markers in a.rs in {}", fix_tree(&f))),
        "{message}"
    );
    assert_eq!(pushes(&f).len(), 1);
}

#[test]
fn a_checks_rounds_markers_are_caught_after_its_merge_was_reset_away() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let host = Rc::clone(&f.host);
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            // The role merges origin's base in, then a plain `git reset`: no merge in progress or committed, a.rs's
            // markers left in the tree.
            host.state().markers = vec!["a.rs".into()];
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert!(
        message.starts_with(&format!("fix round 1 left conflict markers in a.rs in {}", fix_tree(&f))),
        "{message}"
    );
    assert_eq!(pushes(&f).len(), 1);
}

#[test]
fn a_merge_a_checks_round_committed_itself_with_markers_is_not_pushed() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let host = Rc::clone(&f.host);
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            // The role merges origin's base in and commits the merge, a.rs still half resolved.
            let mut fake = host.state();
            fake.head = Some("merged".into());
            fake.merges = vec![format!("merged {PUBLISHED} base")];
            fake.merges_since = PUBLISHED.into();
            fake.markers = vec!["a.rs".into()];
            drop(fake);
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert!(
        message.starts_with(&format!("fix round 1 left conflict markers in a.rs in {}", fix_tree(&f))),
        "{message}"
    );
    assert_eq!(pushes(&f).len(), 1);
}

#[test]
fn a_committed_merges_markers_are_caught_in_a_file_the_role_renamed_after() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let host = Rc::clone(&f.host);
    let mut turn = fix_turn(&f, 1);
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            // The role commits a merge with a.rs half resolved, then renames a.rs to b.rs.
            let mut fake = host.state();
            fake.head = Some("merged".into());
            fake.merges = vec![format!("merged {PUBLISHED} base")];
            fake.merges_since = PUBLISHED.into();
            fake.markers = vec!["b.rs".into()];
            drop(fake);
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert!(
        message.starts_with(&format!("fix round 1 left conflict markers in b.rs in {}", fix_tree(&f))),
        "{message}"
    );
    assert_eq!(pushes(&f).len(), 1);
}

#[test]
fn a_role_that_left_the_runs_branch_in_its_turn_stops_the_run_unpushed() {
    let f = watching(vec![Ok(open(CheckOutcome::Failed))]);
    let (host, tree) = (Rc::clone(&f.host), fix_tree(&f));
    let mut turn = fix_turn(&f, 1);
    let switched = tree.clone();
    f.play(
        "build",
        vec![Box::new(move |prompt, state, h| {
            host.state().worktrees.insert(switched.clone(), "try-fix".into());
            turn(prompt, state, h)
        })],
    );
    let (message, _) = failed_watch(&f);
    assert_eq!(
        message,
        format!("worktree {tree} is not on {BRANCH}, the run's branch; check {BRANCH} out there and resume the run")
    );
    assert_eq!(pushes(&f).len(), 1);
    assert!(!git_calls(&f).iter().any(|c| c[0] == "commit" && c.len() > 3 && c[3].starts_with("Fix")));
}

#[test]
fn a_worktree_switched_off_the_runs_branch_stops_the_run_for_the_human() {
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), vec![Ok(open(CheckOutcome::Failed))], true);
    let tree = fix_tree(&f);
    f.host.state().worktrees.insert(tree.clone(), "other".into());
    f.host.state().head = Some("stale".into());
    let failed = f.workflow(f.as_saved()).run().unwrap_err();
    assert_eq!(
        failed.to_string(),
        format!("worktree {tree} is not on {BRANCH}, the run's branch; check {BRANCH} out there and resume the run")
    );
    assert!(!git_calls(&f).iter().any(|c| c[0] == "reset" || c[0] == "commit"), "{:?}", git_calls(&f));
}

#[test]
fn with_the_gate_a_fix_is_judged_and_a_failure_answered_before_the_push() {
    use CheckOutcome::{Failed, Passed};
    let f = watching(vec![Ok(open(Failed)), Ok(open_at(FIXED, Passed)), Ok(merged(0, Some(Passed)))]).gated();
    // The round's own gate passes; the fix's first quality round fails, its second passes.
    f.judging(vec![green(), red(), green()]);
    let (dir, prompts) = (f.state.dir(), seen());
    let answer = writes(move |_| format!("{dir}/watch-fix-1-1.md"), "answered", "done");
    f.play("build", vec![fix_turn(&f, 1), recording(answer, &prompts)]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(f.quality_file(1, 2).starts_with("GATE: ERROR"));
    assert!(f.quality_file(1, 3).starts_with("GATE: OK"));
    assert!(prompts.borrow()[0].contains(&f.state.quality_path(1, 2)), "{:?}", prompts.borrow());
    let saved = f.saved();
    assert_eq!(saved["quality_round"], 3);
    assert_eq!(saved["watch_fixes"][0]["quality_round_before"], 1);
    assert_eq!(pushes(&f).len(), 2);
}

#[test]
fn a_watch_that_fixed_nothing_saves_no_fix_fields() {
    let f = watching(to_built());
    f.workflow(RunSettings::default()).run().unwrap();
    let saved = f.saved();
    assert_eq!((saved.get("max_watch_fixes"), saved.get("watch_fixes")), (None, None));
}

// -- judge -------------------------------------------------------------------------------------------------------

fn judged(pr: WatchedPr, now: i64) -> Judged {
    judge(&pr, URL, "main", now, &[], 0)
}

#[test]
fn a_head_a_dropped_round_answered_fails_again_into_a_round_of_its_own() {
    let cause = FixCause::Checks(vec!["build".into()]);
    let dropped = WatchFix {
        head: PUBLISHED.into(),
        cause: cause.clone(),
        quality_round_before: 0,
        ended: Some(FixEnd::Dropped),
        unknown: Object::new(),
    };
    let judged = judge(&open(CheckOutcome::Failed), URL, "main", 0, &[dropped], 3);
    assert_eq!(judged, Judged::Fix { head: PUBLISHED.into(), cause });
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
        judged(WatchedPr::Open { head: PUBLISHED.into(), conflicting: None, checks }, 0),
        Judged::Failed(format!("pull request {URL} failed checks test (https://ci/test), sonar"))
    );
}

#[test]
fn an_open_pull_request_with_no_check_waits_for_the_merge() {
    assert_eq!(
        judged(WatchedPr::Open { head: PUBLISHED.into(), conflicting: None, checks: vec![] }, 0),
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
