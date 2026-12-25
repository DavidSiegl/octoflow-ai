//! The run's branch, its commit, the merge of the moved base and the pull
//! request.

use std::cell::RefCell;

use super::*;
use crate::error::OrchestratorError;
use crate::host::fake::commit_on;
use crate::host::GhError;
use crate::origin_failure::ORIGIN_LOOKUP_FAILED;

/// The default run with one review round per verdict, each Builder turn changing /proj/limiter.py.
pub(super) fn rounds(verdicts: &[&str]) -> Script {
    let n = verdicts.len() as u32;
    let reviews = verdicts.iter().zip(1..).map(|(v, i)| review_turn(i, v)).collect();
    vec![("spec", vec![spec_turn()]), ("build", (1..=n).map(build_turn).collect()), ("review", reviews)]
}

pub(super) const BRANCH: &str = "orchestrator/add-a-token-bucket-rate-limiter-a1b2c3";

/// The git commands f's run started, in order, but for its looks at origin's URLs, which it takes again and again
/// (Host::origin_urls).
pub(super) fn git_calls(f: &Fixture) -> Vec<Vec<String>> {
    let looks = [strings(&["remote", "get-url", "--all"]), strings(&["remote", "get-url", "--push", "--all"])];
    let calls = f.host.state().git_calls.clone();
    calls.into_iter().filter(|call| !looks.iter().any(|look| call.starts_with(look))).collect()
}

fn position(calls: &[Vec<String>], start: &[&str]) -> usize {
    calls.iter().position(|c| c.starts_with(&strings(start))).unwrap_or_else(|| panic!("no git {start:?} in {calls:?}"))
}

/// Where in calls commit was pushed to BRANCH.
fn position_of_push(calls: &[Vec<String>], commit: &str) -> usize {
    let push = push_of(commit, BRANCH);
    calls.iter().position(|c| *c == push).unwrap_or_else(|| panic!("no git {push:?} in {calls:?}"))
}

#[test]
fn approved_change_becomes_a_pull_request() {
    let f = Fixture::new(rounds(&[APPROVE]));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert!(calls.contains(&strings(&["switch", "-c", BRANCH, BASE_COMMIT])));
    let commit = calls.iter().find(|c| c[0] == "commit").unwrap();
    let m = commit.iter().position(|a| a == "-m").unwrap();
    assert_eq!(commit[m + 1], "Add a token-bucket rate limiter");
    assert!(calls.contains(&push_of(&commit_on(BASE_COMMIT), BRANCH)));
    let host = f.host.state();
    let pr = &host.prs[0];
    assert_eq!((pr.base.as_str(), pr.head.as_str(), pr.draft), ("main", BRANCH, false));
    assert!(pr.body.contains("## Goal"));
    assert_eq!(host.branch, "main");
    drop(host);
    assert_eq!(f.herdr.state().calls.last(), Some(&Call::Close { workspace: "w1".into() }));
    let saved = f.saved();
    assert_eq!(
        (text(&saved, "phase"), text(&saved, "pr_url")),
        (Some("done".into()), Some("https://github.com/o/r/pull/7".into()))
    );
}

#[test]
fn builder_works_on_the_branch() {
    let branches = Rc::new(RefCell::new(vec![]));
    let seen = Rc::clone(&branches);
    let mut build = build_turn(1);
    let on_branch: Turn = Box::new(move |prompt, state, host| {
        let branch = host.state().branch.clone();
        seen.borrow_mut().push(branch);
        build(prompt, state, host)
    });
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![on_branch]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    f.workflow(RunSettings::default()).run().unwrap();
    assert_eq!(*branches.borrow(), [BRANCH]);
}

#[test]
fn changes_still_requested_opens_a_draft() {
    let f = Fixture::new(rounds(&[CHANGES_REQUESTED, CHANGES_REQUESTED]));
    assert_eq!(f.workflow(max_rounds(2)).run(), verdict(CHANGES_REQUESTED));
    let pr = f.host.state().prs[0].clone();
    assert!(pr.draft);
    assert!(pr.body.contains("<details open>\n<summary>Review (round 2)</summary>"));
    assert!(f.herdr.state().calls.contains(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn dirty_tree_fails_before_the_interview() {
    let host = FakeHost::default();
    host.state().changed.insert("/proj/wip.py".into());
    let f = Fixture::on(Rc::new(host), new_state(), vec![("spec", vec![])]);
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(message.contains("uncommitted changes"), "{message}");
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn tree_touched_during_interview_fails_before_branching() {
    let mut spec = spec_turn();
    let spec_and_wip: Turn = Box::new(move |prompt, state, host| {
        host.write("/proj/wip.py", "x", false).unwrap();
        spec(prompt, state, host)
    });
    let f = Fixture::new(vec![("spec", vec![spec_and_wip])]);
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(message.contains("uncommitted changes"), "{message}");
    assert_eq!(f.host.state().branch, "main");
}

#[test]
fn detached_head_is_refused() {
    let f = Fixture::on(Rc::new(FakeHost::new(Some(BASE_COMMIT), "HEAD")), new_state(), vec![("spec", vec![])]);
    assert!(failure(f.workflow(RunSettings::default()).run()).contains("detached HEAD"));
}

#[test]
fn not_a_git_repo_needs_no_pr() {
    let f = Fixture::on(Rc::new(FakeHost::new(None, "main")), new_state(), vec![("spec", vec![])]);
    assert!(failure(f.workflow(RunSettings::default()).run()).contains("--no-pr"));
}

#[test]
fn an_origin_gh_finds_no_repository_at_is_refused_before_the_interview_in_place_and_in_a_worktree() {
    for worktree in [None, Some("/proj/.octoflow-ai/worktrees/a1b2c3".to_string())] {
        let mut state = new_state();
        state.worktree = worktree;
        let f = Fixture::on(Rc::new(FakeHost::default()), state, vec![("spec", vec![])]);
        f.host.state().origin_url = "https://x-access-token:hunter2@git.example/o/r.git".into();
        f.host.state().github_repository = Ok(None);
        let message = failure(f.workflow(RunSettings::default()).run());
        assert_eq!(
            message,
            "gh finds no GitHub repository at origin, https://git.example/o/r.git, to open the run's pull request in; \
             pass --no-pr, or point origin at a GitHub repository that gh is logged in to see"
        );
        // Nor is the credential in what the run saved of itself.
        for (path, text) in &f.host.state().files {
            assert!(!text.contains("hunter2"), "{path}: {text}");
        }
        assert_eq!(f.clock.now(), 0.0);
        assert!(f.herdr.state().calls.is_empty());
        let host = f.host.state();
        assert_eq!(host.repositories_asked, ["https://x-access-token:hunter2@git.example/o/r.git"]);
        assert!(host.worktrees.is_empty() && host.git_calls.iter().all(|c| c[0] != "fetch"), "{:?}", host.git_calls);
    }
}

#[test]
fn an_origin_whose_login_is_not_clear_is_refused_without_its_url() {
    let f = Fixture::new(vec![("spec", vec![])]);
    f.host.state().origin_url = "https://user:hunter2/x@git.example/o/r.git".into();
    f.host.state().github_repository = Ok(None);
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(message.contains("at origin, a URL that is not shown, as it may hold a login, to open"), "{message}");
    for (path, text) in &f.host.state().files {
        assert!(!text.contains("hunter2"), "{path}: {text}");
    }
}

/// gh's failure to look origin up while GitHub cannot be reached, as Host::github_repository words it.
fn no_answer() -> GhError {
    GhError::Failed(OrchestratorError(format!("{ORIGIN_LOOKUP_FAILED}: error connecting to api.github.com")))
}

#[test]
fn a_short_outage_of_github_is_waited_out_before_the_interview() {
    let f = Fixture::new(rounds(&[APPROVE]));
    f.host.state().github_repository = Err(no_answer());
    let host = Rc::clone(&f.host);
    f.clock.hook(move |_| host.state().github_repository = Ok(Some("https://github.com/o/r".into())));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(f.host.state().repositories_asked.len(), 2);
}

#[test]
fn an_origin_gh_cannot_look_up_is_refused_without_saying_it_is_not_on_github() {
    let logged_out = GhError::Unusable(OrchestratorError::new("gh repo view failed with status 4: run gh auth login"));
    for (error, tries, said) in
        [(no_answer(), 4, "error connecting to api.github.com"), (logged_out, 1, "run gh auth login")]
    {
        let f = Fixture::new(vec![("spec", vec![])]);
        f.host.state().github_repository = Err(error);
        let message = failure(f.workflow(RunSettings::default()).run());
        assert!(message.starts_with("could not check that origin is on GitHub"), "{message}");
        assert!(message.contains("--no-pr") && message.contains(said), "{message}");
        assert!(!message.contains("finds no GitHub repository"), "{message}");
        assert_eq!(f.host.state().repositories_asked.len(), tries);
        assert!(f.herdr.state().calls.is_empty());
    }
}

#[test]
fn a_run_without_a_pull_request_does_not_ask_gh_about_origin() {
    for worktree in [None, Some("/proj/.octoflow-ai/worktrees/a1b2c3".to_string())] {
        let mut state = new_state();
        state.worktree = worktree;
        let f = Fixture::on(Rc::new(FakeHost::default()), state, rounds(&[APPROVE]));
        f.host.state().github_repository = Ok(None);
        let settings = RunSettings { pull_request: false, ..RunSettings::default() };
        assert_eq!(f.workflow(settings).run(), verdict(APPROVE));
        assert!(f.host.state().repositories_asked.is_empty());
    }
}

/// A Builder turn of round n that writes its report and nothing git tracks: whatever else it did is in ignored files.
fn report_only(n: u32) -> Turn {
    writes(move |s| s.build_path(n), "wrote the design to .scratch/, which git ignores", "done")
}

#[test]
fn an_approved_run_that_changed_nothing_tracked_opens_no_pull_request_and_leaves_the_base_checked_out() {
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![report_only(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert!(calls.contains(&strings(&["branch", "--quiet", "-D", BRANCH])), "{calls:?}");
    assert!(!calls.iter().any(|c| c[0] == "commit" || c[0] == "push"), "{calls:?}");
    let host = f.host.state();
    assert!(host.prs.is_empty());
    assert_eq!(host.branch, "main");
    let summary = host.files.get(&format!("{}/summary.md", f.state.dir())).cloned().unwrap_or_default();
    drop(host);
    let saved = f.saved();
    assert_eq!(
        (text(&saved, "phase"), text(&saved, "error"), text(&saved, "branch"), saved.get("nothing_to_publish")),
        (Some("done".into()), None, None, Some(&Value::Bool(true)))
    );
    let said = "the run changed nothing git tracks, so there was nothing to publish";
    assert!(f.told.lines().iter().any(|l| l.contains(said)), "{:?}", f.told.lines());
    assert!(summary.contains("- **Pull request:** none: the run changed nothing git tracks"), "{summary}");
    assert!(f.herdr.state().calls.contains(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn a_rejected_run_that_changed_nothing_fails_and_keeps_its_branch_and_workspace() {
    let f = Fixture::new(vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![report_only(1)]),
        ("review", vec![review_turn(1, CHANGES_REQUESTED)]),
    ]);
    assert!(failure(f.workflow(max_rounds(1)).run()).contains("changed no files"));
    assert!(f.host.state().prs.is_empty());
    assert_eq!(f.host.state().branch, BRANCH);
    assert!(!f.herdr.state().calls.contains(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn close_failure_does_not_fail_the_run() {
    let f = Fixture::new(rounds(&[APPROVE]));
    f.herdr.state().close_error = Some(crate::herdr::HerdrError::new("workspace_not_found", "gone"));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(f.told.lines().contains(&"could not close herdr workspace w1: herdr workspace_not_found: gone".into()));
}

#[test]
fn no_pr_leaves_changes_and_workspace() {
    let f = Fixture::new(rounds(&[APPROVE]));
    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));
    let host = f.host.state();
    assert!(host.git_calls.is_empty());
    assert!(host.prs.is_empty());
    assert_eq!(host.changed.iter().cloned().collect::<Vec<_>>(), ["/proj/limiter.py"]);
    drop(host);
    assert!(!f.herdr.state().calls.contains(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn no_pr_neither_fetches_nor_merges_even_when_origin_moved() {
    let host = FakeHost::default();
    host.state().upstream = Some(UPSTREAM_COMMIT.into());
    let f = Fixture::on(Rc::new(host), new_state(), rounds(&[APPROVE]));
    let mut wf = f.workflow(no_pr());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert!(f.host.state().git_calls.is_empty());
    assert_eq!(wf.state().base.as_deref(), Some(BASE_COMMIT));
}

// -- The base branch is brought up to origin's before the interview and the branch, and merged in
// before the push. ------------------------------------------------------------------------------------------------

pub(super) const FETCH: &[&str] =
    &["fetch", "--quiet", "--no-tags", "origin", "+refs/heads/main:refs/remotes/origin/main"];
/// What git is asked after FETCH: the commit it brought.
const FETCHED: &[&str] = &["rev-parse", "--verify", "refs/remotes/origin/main^{commit}"];
/// How a fast-forward to origin's base begins; the commit follows.
pub(super) const FAST_FORWARD: &[&str] = &["merge", "--ff-only", "--quiet"];
/// How a merge of origin's base begins; its message and the commit follow.
pub(super) const MERGE: &[&str] = &["merge", "--no-log", "--quiet", "-m"];

/// The default run approved, or ending with verdict, its turns replaced where given.
fn script(spec: Option<Turn>, build: Option<Turn>, review: Option<Turn>, verdict: &str) -> Script {
    vec![
        ("spec", vec![spec.unwrap_or_else(spec_turn)]),
        ("build", vec![build.unwrap_or_else(|| build_turn(1))]),
        ("review", vec![review.unwrap_or_else(|| review_turn(1, verdict))]),
    ]
}

/// turn, after changing the host as change does.
fn after(change: impl Fn(&mut crate::host::fake::FakeState) + 'static, mut turn: Turn) -> Turn {
    Box::new(move |prompt, state, host| {
        change(&mut host.state());
        turn(prompt, state, host)
    })
}

#[test]
fn base_is_fast_forwarded_before_the_interview() {
    let host = FakeHost::default();
    host.state().upstream = Some(UPSTREAM_COMMIT.into());
    let at_interview = Rc::new(RefCell::new(vec![]));
    let seen = Rc::clone(&at_interview);
    let mut spec = spec_turn();
    let watching: Turn = Box::new(move |prompt, state, h| {
        let s = h.state();
        seen.borrow_mut().push((s.git_calls.clone(), s.head.clone()));
        drop(s);
        spec(prompt, state, h)
    });
    let f = Fixture::on(Rc::new(host), new_state(), script(Some(watching), None, None, APPROVE));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let (calls, head) = at_interview.borrow()[0].clone();
    let fetch = position(&calls, FETCH);
    assert_eq!(calls[fetch + 1..fetch + 3], [strings(FETCHED), strings(&[FAST_FORWARD, &[UPSTREAM_COMMIT]].concat())]);
    assert_eq!(head.as_deref(), Some(UPSTREAM_COMMIT));
}

#[test]
fn fetch_failure_stops_before_the_interview() {
    let host = FakeHost::default();
    host.state().fetch_error = Some("fatal: couldn't find remote ref main".into());
    let f = Fixture::on(Rc::new(host), new_state(), vec![("spec", vec![])]);
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(
        message.contains(
            "could not fetch main from origin: git -C /proj fetch --quiet --no-tags origin \
             +refs/heads/main:refs/remotes/origin/main failed: fatal: couldn't find"
        ),
        "{message}"
    );
    assert!(f.herdr.state().calls.is_empty());
    assert!(text(&f.saved(), "error").unwrap().contains("could not fetch main"));
}

#[test]
fn a_fetch_origin_refuses_twice_is_tried_again_and_the_run_goes_on() {
    // As GitHub refused known keys during its incident of 2026-11-04 (origin-retry/01).
    let host = FakeHost::default();
    host.state().fetch_error =
        Some("git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.".into());
    host.state().fetch_failures_left = Some(2);
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let retries: Vec<String> = f.told.lines().into_iter().filter(|l| l.contains("trying again")).collect();
    assert_eq!(
        retries,
        ["origin unreachable, trying again in 5 s (1 of 3)", "origin unreachable, trying again in 20 s (2 of 3)"]
    );
    assert_eq!(f.host.state().prs.len(), 1);
}

#[test]
fn a_fetch_killed_for_running_past_its_time_is_tried_again_and_the_run_goes_on() {
    let host = FakeHost::default();
    host.state().fetch_hangs_left = 1;
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let retries: Vec<String> = f.told.lines().into_iter().filter(|l| l.contains("trying again")).collect();
    assert_eq!(retries, ["origin unreachable, trying again in 5 s (1 of 3)"]);
    assert_eq!(f.host.state().prs.len(), 1);
}

#[test]
fn a_ctrl_c_while_waiting_for_origin_stops_the_run_as_interrupted() {
    let host = FakeHost::default();
    host.state().fetch_error = Some("fatal: unable to access 'https://github.com/o/r/': Could not resolve host".into());
    let f = Fixture::on(Rc::new(host), new_state(), vec![("spec", vec![])]);
    let raised = f.interrupt.clone();
    f.clock.hook(move |_| raised.raise());
    assert_eq!(f.workflow(RunSettings::default()).run(), Err(Stopped::Interrupted));
    // One try, one wait, which the Ctrl-C ended.
    assert_eq!(f.host.state().git_calls.iter().filter(|c| c[0] == "fetch").count(), 1);
    assert_eq!(text(&f.saved(), "error").as_deref(), Some("interrupted"));
}

#[test]
fn diverged_base_stops_before_the_interview() {
    let host = FakeHost::default();
    host.state().diverged = true;
    let f = Fixture::on(Rc::new(host), new_state(), vec![("spec", vec![])]);
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(
        message.contains("main has diverged from origin/main; reconcile it first. git merge --ff-only --quiet "),
        "{message}"
    );
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn base_is_fast_forwarded_again_before_branching() {
    let seen = seen();
    let spec = after(|h| h.upstream = Some(UPSTREAM_COMMIT.into()), spec_turn());
    let f = Fixture::new(script(Some(spec), None, Some(recording(review_turn(1, APPROVE), &seen)), APPROVE));
    let mut wf = f.workflow(RunSettings::default());
    assert_eq!(wf.run(), verdict(APPROVE));
    let calls = git_calls(&f);
    let switch = position(&calls, &["switch", "-c", BRANCH, UPSTREAM_COMMIT]);
    let before = [
        strings(FETCH),
        strings(FETCHED),
        strings(&[FAST_FORWARD, &[UPSTREAM_COMMIT]].concat()),
        strings(&["merge-base", "--is-ancestor", UPSTREAM_COMMIT, UPSTREAM_COMMIT]),
    ];
    assert_eq!(calls[switch - 4..switch], before);
    assert_eq!(wf.state().base.as_deref(), Some(UPSTREAM_COMMIT));
    assert!(seen.borrow()[0].contains(&format!("git diff --no-relative {UPSTREAM_COMMIT}")));
}

#[test]
fn switching_away_from_the_base_during_the_interview_is_refused() {
    let spec = after(|h| h.branch = "wip".into(), spec_turn());
    let f = Fixture::new(script(Some(spec), None, None, APPROVE));
    assert!(failure(f.workflow(RunSettings::default()).run()).contains("is on wip, not main"));
    assert!(!git_calls(&f).iter().any(|c| c[0] == "switch"));
}

#[test]
fn moved_base_is_merged_before_the_push() {
    let build = after(|h| h.upstream = Some(UPSTREAM_COMMIT.into()), build_turn(1));
    let f = Fixture::new(script(None, Some(build), None, APPROVE));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    let commit = calls.iter().position(|c| c[0] == "commit").unwrap();
    let push = position_of_push(&calls, &format!("merge-{UPSTREAM_COMMIT}"));
    assert!(commit < position(&calls, MERGE));
    assert!(position(&calls, MERGE) < push);
    assert_eq!(calls[position(&calls, MERGE)].last().unwrap(), UPSTREAM_COMMIT);
    let host = f.host.state();
    assert_eq!(host.head.as_deref(), Some(format!("merge-{UPSTREAM_COMMIT}").as_str()));
    assert!(!host.prs[0].draft);
    assert!(!host.prs[0].body.starts_with("> [!WARNING]"));
    drop(host);
    assert_eq!(f.saved().get("conflicts"), Some(&Value::Array(vec![])));
    assert_eq!(f.saved().get("merged_base"), Some(&Value::from(UPSTREAM_COMMIT)));
    assert!(!f.told.titles().iter().any(|t| t.contains("conflicts")));
}

#[test]
fn base_already_merged_is_not_merged_again() {
    let f = Fixture::new(script(None, None, None, APPROVE));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    let push = position_of_push(&calls, &commit_on(BASE_COMMIT));
    // Publish finds the base in HEAD, so it has no merged base to save (Host::merge_upstream); the merge asks whether
    // one is already in progress, as a fix round's resume needs (Host::start_merge), then finds the base in HEAD too;
    // then origin is asked what it has and the branch's commit is read, for the secret scan before the push.
    let branch_ref = format!("refs/heads/{BRANCH}");
    let before = [
        strings(FETCH),
        strings(FETCHED),
        strings(&["merge-base", "--is-ancestor", BASE_COMMIT, "HEAD"]),
        strings(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]),
        strings(&["merge-base", "--is-ancestor", BASE_COMMIT, "HEAD"]),
        strings(&["ls-remote", "--heads", "--tags", "origin"]),
        strings(&["rev-parse", "--verify", &branch_ref]),
    ];
    assert_eq!(calls[push - 7..push], before);
    assert_eq!(f.saved().get("merged_base"), None);
    assert!(!calls.iter().any(|c| c.starts_with(&strings(MERGE))));
}

/// A run whose base conflicts with the Builder's change when it publishes, ending with verdict in round 1; the
/// fixture and the run's state at its end.
fn conflicting(verdict_word: &str) -> (Fixture, RunState) {
    let build = after(
        |h| {
            h.upstream = Some(UPSTREAM_COMMIT.into());
            h.conflicts = vec!["limiter.py".into(), "docs/api.md".into()];
        },
        build_turn(1),
    );
    let f = Fixture::new(script(None, Some(build), None, verdict_word));
    let state = {
        let mut wf = f.workflow(max_rounds(1));
        assert_eq!(wf.run(), verdict(verdict_word));
        wf.state().clone()
    };
    (f, state)
}

#[test]
fn conflict_is_aborted_and_opens_a_draft_that_says_so() {
    let (f, _) = conflicting(APPROVE);
    let calls = git_calls(&f);
    let push = position_of_push(&calls, &commit_on(BASE_COMMIT));
    assert!(position(&calls, MERGE) < position(&calls, &["merge", "--abort"]));
    assert!(position(&calls, &["merge", "--abort"]) < push);
    let host = f.host.state();
    // Pushed without the merge.
    assert_eq!(host.head.as_deref(), Some(commit_on(BASE_COMMIT).as_str()));
    assert!(!host.merge_head);
    let pr = &host.prs[0];
    assert!(pr.draft);
    let warning = pr.body.split("\n\n").next().unwrap();
    assert!(warning.starts_with("> [!WARNING]"));
    for name in ["`main`", "`limiter.py`", "`docs/api.md`"] {
        assert!(warning.contains(name), "{warning}");
    }
    drop(host);
    let conflicts = Value::Array(vec![Value::from("limiter.py"), Value::from("docs/api.md")]);
    assert_eq!(f.saved().get("conflicts"), Some(&conflicts));
    assert!(f.told.titles().contains(&"Pull request conflicts with main".into()));
}

#[test]
fn conflict_with_changes_requested_is_a_draft_too() {
    let (f, state) = conflicting(CHANGES_REQUESTED);
    assert!(f.host.state().prs[0].draft);
    assert_eq!(state.conflicts, ["limiter.py", "docs/api.md"]);
}

#[test]
fn fetch_failure_at_publish_stops_and_resume_retries() {
    let offline = |h: &mut crate::host::fake::FakeState| {
        h.fetch_error = Some("fatal: unable to access 'https://github.com/o/r/': Could not resolve host".into());
    };
    let f = Fixture::new(script(None, Some(after(offline, build_turn(1))), None, APPROVE));
    assert!(failure(f.workflow(max_rounds(1)).run()).contains("could not fetch main from origin"));
    assert!(f.host.state().prs.is_empty());
    assert!(!git_calls(&f).iter().any(|c| c[0] == "push"));
    let saved = f.saved();
    assert_eq!(text(&saved, "phase").as_deref(), Some("publish"));

    f.host.state().fetch_error = None;
    let state = RunState::from_saved(&saved).unwrap();
    let pull_request = state.pull_request;
    let f2 = Fixture::resume(Rc::clone(&f.host), state, vec![], &[], &[]);
    assert_eq!(f2.workflow(RunSettings { pull_request, ..RunSettings::default() }).run(), verdict(APPROVE));
    assert_eq!(f.host.state().prs.len(), 1);
    assert_eq!(git_calls(&f).iter().filter(|c| c[0] == "commit").count(), 1);
}
