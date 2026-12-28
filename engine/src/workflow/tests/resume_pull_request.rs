//! A resumed run that ends in a pull request keeps its base branch, finishes publishing where an earlier orchestrator
//! stopped, and refuses to go on while the checkout is on another branch than the run's.
//!
//! Not here: the CLI's exit status 1 on another branch, and --no-pr saved with the run, which drive main and
//! parse_args (crate::cli's tests and crate::cli::args').

use super::pull_request::{git_calls, BRANCH, FAST_FORWARD, FETCH, MERGE};
use super::*;
use crate::constants::PR_SECTION_LIMIT;
use crate::host::fake::commit_on;
use crate::host::GIT_STATUS_ARGS;
use crate::state::{PushOnly, BRANCH_PUSHED_ONLY};
use crate::test_support::herdr_server;

const ON_BRANCH: &[&str] = &["symbolic-ref", "--quiet", "HEAD"];

/// All that a run refused off its branch asks git: ON_BRANCH, and then where that branch is, whose commits HEAD's are
/// compared with; here there is none.
fn off_branch_reads() -> [Vec<String>; 2] {
    [strings(ON_BRANCH), strings(&["rev-parse", "-q", "--verify", &format!("refs/heads/{BRANCH}")])]
}
/// The git commands that would change the tree, the branch or origin.
const MUTATING: &[&str] = &["add", "commit", "merge", "push", "switch"];

/// A saved run of the default workflow in phase and round 1, ending in a pull request from BRANCH into main.
fn pr_run(phase: &str) -> RunState {
    let mut state = saved_run(phase, 1, FULL);
    state.pull_request = true;
    state.base_branch = Some("main".into());
    state.branch = Some(BRANCH.into());
    state
}

/// pr_run in phase publish, approved.
fn approved_publish() -> RunState {
    let mut state = pr_run("publish");
    state.verdict = Some(APPROVE.into());
    state
}

/// A host whose /proj is at head, on branch.
fn host_on(head: &str, branch: &str) -> Rc<FakeHost> {
    Rc::new(FakeHost::new(Some(head), branch))
}

fn count(calls: &[Vec<String>], start: &[&str]) -> usize {
    calls.iter().filter(|c| c.starts_with(&strings(start))).count()
}

/// The run fails naming both branches, state.json records it as resumable, and nothing in git_calls changed the
/// tree, the branch or origin. The state saved.
fn assert_refused(f: &Fixture, current: &str) -> Object {
    let message = failure(f.workflow(f.as_saved()).run());
    assert_eq!(
        message,
        format!("/proj is on {current}, not {BRANCH}, which holds this run's change; check out {BRANCH} and resume")
    );
    let saved = f.saved();
    assert_eq!((text(&saved, "error"), saved.get("owner")), (Some(message), Some(&Value::Null)));
    assert!(!git_calls(f).iter().any(|c| MUTATING.contains(&c[0].as_str())), "{:?}", git_calls(f));
    assert!(f.host.state().prs.is_empty());
    saved
}

#[test]
fn a_run_without_a_pull_request_opens_none() {
    let state = saved_run("review", 1, FULL);
    assert!(!state.pull_request);
    let f =
        Fixture::resume(Rc::new(FakeHost::default()), state, vec![("review", vec![review_turn(1, APPROVE)])], &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(f.host.state().prs.is_empty());
    assert!(!called(&f, &Call::Close { workspace: "w1".into() }));
}

#[test]
fn resumed_review_ends_in_a_pull_request() {
    let host = host_on(BASE_COMMIT, BRANCH);
    host.state().changed.insert("/proj/limiter.py".into());
    let f = Fixture::resume(host, pr_run("review"), vec![("review", vec![review_turn(1, APPROVE)])], &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let host = f.host.state();
    let prs: Vec<(&str, &str)> = host.prs.iter().map(|p| (p.base.as_str(), p.head.as_str())).collect();
    assert_eq!(prs, [("main", BRANCH)]);
    assert_eq!(host.branch, "main");
}

#[test]
fn spec_resumed_after_switching_keeps_the_base_branch() {
    // The earlier orchestrator stopped between `git switch -c`, before which it saved the branch and where it starts,
    // and saving the build phase.
    let mut state = saved_run("spec", 0, &["spec"]);
    state.pull_request = true;
    (state.branch, state.start_commit) = (Some(BRANCH.into()), Some(BASE_COMMIT.into()));
    state.base_branch = Some("main".into());
    let f = Fixture::resume(
        host_on(BASE_COMMIT, BRANCH),
        state,
        vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, APPROVE)])],
        &[],
        &[],
    );
    f.put(&f.state.spec_path(), "# Add a token-bucket rate limiter\n");
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert_eq!(count(&calls, &["switch", "-c", BRANCH, BASE_COMMIT]), 0);
    assert_eq!(f.host.state().prs[0].base, "main");
    // Neither before the interview nor before branching: the only fetch is the one at publish.
    assert_eq!(count(&calls, FAST_FORWARD), 0);
    assert_eq!(count(&calls, FETCH), 1);
}

#[test]
fn publish_resumed_after_the_commit_does_not_commit_again() {
    let f = Fixture::resume(host_on("def456", BRANCH), approved_publish(), vec![], &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert!(!calls.iter().any(|c| c[0] == "commit"));
    assert_eq!(calls.iter().filter(|c| **c == push_of("def456", BRANCH)).count(), 1);
    assert_eq!(f.host.state().prs.len(), 1);
    assert!(!f.herdr.state().calls.iter().any(|c| matches!(c, Call::Workspace { .. })));
    // Whether HEAD is the Builder's commit or the merge commit after it, origin's base is in it.
    assert_eq!(count(&calls, MERGE), 0);
}

/// approved_publish of a run at the pull request's step: its spec is titled title, and its Builder's report is report.
fn pull_request_to_open(title: &str, report: &str) -> Fixture {
    let mut state = approved_publish();
    state.base = Some(BASE_COMMIT.into());
    let f = Fixture::resume(host_on(&"d".repeat(40), BRANCH), state, vec![], &[], &[]);
    f.put(&f.state.spec_path(), &format!("# {title}\n"));
    f.put(&f.state.build_path(1), report);
    f.host.state().secret_texts = vec!["AKIA-PLANTED".into()];
    f
}

#[test]
fn a_pull_request_holding_a_secret_is_not_opened_until_the_handoff_file_drops_it() {
    let mut f = pull_request_to_open("Add a limiter", "STATUS: DONE\nThe log says key = AKIA-PLANTED\n");
    let message = failure(f.workflow(f.as_saved()).run());

    // The title and the body were scanned as one text, with the rules of the run's base.
    let scans = f.host.state().text_scans.clone();
    assert_eq!(scans.len(), 1);
    let leaks_path = f.state.leaks_path("pull-request");
    assert_eq!((scans[0].base.as_str(), &scans[0].report_path), (BASE_COMMIT, &leaks_path));
    assert!(scans[0].text.starts_with("Add a limiter\n\nOpened by Octoflow AI run"), "{}", scans[0].text);
    let line = scans[0].text.lines().position(|l| l.contains("AKIA-PLANTED")).unwrap() + 1;
    assert_eq!(
        message,
        format!(
            "{BRANCH} is pushed, but its pull request was not opened: gitleaks found what it takes for a secret in it \
             (report: {leaks_path}):\n- line {line} of its title and description: fake-secret (fingerprint \
             `:fake-secret:{line}`)\nLine 1 is the title, which the pushed commit's message has too: revoke a \
             secret found there. The text comes from {}, {}. Take the secret out of it there and resume \
             the run: it stays in phase publish and opens the pull request.",
            f.state.spec_path(),
            f.state.build_path(1),
        )
    );
    assert!(f.host.state().prs.is_empty());
    let saved = f.saved();
    assert_eq!((text(&saved, "phase"), text(&saved, "error")), (Some("publish".into()), Some(message)));
    assert_eq!(saved["pr_url"], Value::Null);

    // The branch is on origin already; the resume opens the pull request all the same.
    f.put(&f.state.build_path(1), "STATUS: DONE\nThe log names a key.\n");
    f.state = RunState::from_saved(&f.saved()).unwrap();
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let prs = f.host.state().prs.clone();
    assert_eq!(prs.len(), 1);
    assert!(prs[0].body.contains("The log names a key."), "{}", prs[0].body);
}

#[test]
fn every_handoff_file_a_pull_request_quotes_is_scanned_and_named() {
    // Past where the description cuts a section, so that only the uncut text holds it.
    let far = "x".repeat(PR_SECTION_LIMIT) + "\nAKIA-PLANTED\n";
    let mut f = pull_request_to_open("Add a limiter", "STATUS: DONE\n");
    f.state.quality_round = 1;
    let (review, quality) = (f.state.review_path(1), f.state.quality_path(1, 1));
    f.put(&review, &format!("VERDICT: APPROVE\n{far}"));
    f.put(&quality, &format!("GATE: OK\n{far}"));
    let message = failure(f.workflow(f.as_saved()).run());
    assert_eq!(message.matches("fake-secret (fingerprint").count(), 2, "{message}");
    assert!(message.contains(&format!("{}, {review}, {quality}. Take", f.state.build_path(1))), "{message}");
    assert!(f.host.state().prs.is_empty());
}

#[test]
fn a_pull_request_whose_title_holds_a_secret_is_not_opened() {
    let f = pull_request_to_open("Rotate AKIA-PLANTED", "STATUS: DONE\n");
    let message = failure(f.workflow(f.as_saved()).run());
    assert!(message.contains("- line 1 of its title and description: fake-secret"), "{message}");
    assert!(!message.contains("AKIA-PLANTED"), "{message}");
    assert!(f.host.state().prs.is_empty());
}

#[test]
fn a_secret_in_a_title_taken_from_the_task_is_looked_for_in_state_json() {
    let mut f = pull_request_to_open("Unused", "STATUS: DONE\n");
    f.state.task = "Rotate AKIA-PLANTED".into();
    f.put(&f.state.spec_path(), "No title here.\n");
    let message = failure(f.workflow(f.as_saved()).run());
    assert!(message.contains(&format!("the task in {}/state.json", f.state.dir())), "{message}");
    assert!(f.host.state().prs.is_empty());
}

#[test]
fn a_pull_request_gitleaks_cannot_scan_is_not_opened() {
    let f = pull_request_to_open("Add a limiter", "STATUS: DONE\n");
    f.host.state().text_scan_error = Some("gitleaks could not scan the text: it exited with status 2: FTL".into());
    assert_eq!(
        failure(f.workflow(f.as_saved()).run()),
        format!(
            "{BRANCH} is pushed, but its pull request was not opened: gitleaks could not scan the text: it exited \
             with status 2: FTL"
        )
    );
    assert!(f.host.state().prs.is_empty());
}

#[test]
fn publish_resumed_mid_merge_aborts_it_before_committing() {
    let host = host_on("def456", BRANCH);
    {
        let mut h = host.state();
        (h.upstream, h.conflicts, h.merge_head) = (Some(UPSTREAM_COMMIT.into()), vec!["limiter.py".into()], true);
        // The conflict markers.
        h.changed = ["/proj/limiter.py".to_string()].into();
    }
    let f = Fixture::resume(host, approved_publish(), vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    let calls = git_calls(&f);
    // The branch is checked at the start and again in publish, before anything touches the tree.
    assert_eq!(
        calls[..5],
        [
            strings(ON_BRANCH),
            strings(ON_BRANCH),
            strings(&["rev-parse", "-q", "--verify", "MERGE_HEAD"]),
            strings(&["merge", "--abort"]),
            strings(GIT_STATUS_ARGS),
        ]
    );
    assert!(!calls.iter().any(|c| c[0] == "add" || c[0] == "commit"));
    // The merge is tried again, conflicts again, and is aborted again.
    assert_eq!(count(&calls, &["merge", "--abort"]), 2);
    assert!(f.host.state().prs[0].draft);
    assert_eq!(wf.state().conflicts, ["limiter.py"]);
}

#[test]
fn publish_resumed_after_the_pull_request_only_switches_back() {
    let mut state = approved_publish();
    state.pr_url = Some("https://github.com/o/r/pull/7".into());
    let f = Fixture::resume(host_on(BASE_COMMIT, BRANCH), state, vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert!(f.host.state().prs.is_empty());
    assert_eq!(git_calls(&f), [strings(&["switch", "--quiet", "main"])]);
    assert_eq!(wf.state().phase, "done");
}

/// state, resumed with --no-pr (cli::start's resume_without_pr).
fn push_only(mut state: RunState) -> RunState {
    state.push_only = Some(PushOnly::Asked);
    state
}

#[test]
fn publish_resumed_with_no_pr_pushes_the_branch_and_opens_no_pull_request() {
    // Stuck at gh: the change committed, and the base moved on since.
    let host = host_on("def456", BRANCH);
    host.state().upstream = Some(UPSTREAM_COMMIT.into());
    let f = Fixture::resume(host, push_only(approved_publish()), vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    let s = wf.state();
    assert_eq!((s.phase.as_str(), s.push_only, s.pr_url.as_deref()), ("done", Some(PushOnly::Pushed), None));
    assert_eq!((s.branch.as_deref(), s.error.as_deref()), (Some(BRANCH), None));
    let calls = git_calls(&f);
    assert_eq!(calls.iter().filter(|c| **c == push_of("def456", BRANCH)).count(), 1);
    assert!(!calls.iter().any(|c| c[0] == "merge" || c[0] == "commit"), "{calls:?}");
    assert_eq!(calls.last(), Some(&strings(&["switch", "--quiet", "main"])));
    let host = f.host.state();
    assert!(host.prs.is_empty() && host.repositories_asked.is_empty());
    let summary = &host.files[&format!("{}/summary.md", f.state.dir())];
    assert!(summary.contains(&format!("- **Pull request:** {BRANCH_PUSHED_ONLY}\n")), "{summary}");
    drop(host);
    assert!(called(&f, &Call::Close { workspace: "w1".into() }));
}

#[test]
fn review_resumed_with_no_pr_commits_and_pushes_once_approved() {
    let host = host_on(BASE_COMMIT, BRANCH);
    host.state().changed.insert("/proj/limiter.py".into());
    let script = vec![("review", vec![review_turn(1, APPROVE)])];
    let f = Fixture::resume(host, push_only(pr_run("review")), script, &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let calls = git_calls(&f);
    assert_eq!(calls.iter().filter(|c| c[0] == "commit").count(), 1);
    assert_eq!(calls.iter().filter(|c| **c == push_of(&commit_on(BASE_COMMIT), BRANCH)).count(), 1);
    assert!(f.host.state().prs.is_empty());
}

#[test]
fn a_run_stopped_after_pushing_its_branch_alone_finishes_without_its_worktree() {
    let mut state = approved_publish();
    (state.push_only, state.worktree) = (Some(PushOnly::Pushed), Some("/proj/.octoflow-ai/worktrees/a1b2c3".into()));
    let f = Fixture::resume(host_on(BASE_COMMIT, "main"), state, vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().phase, "done");
    assert!(!git_calls(&f).iter().any(|c| MUTATING.contains(&c[0].as_str())), "{:?}", git_calls(&f));
}

#[test]
fn resume_on_another_branch_fails_before_any_turn() {
    // HEAD: detached.
    for current in ["main", "HEAD"] {
        for phase in ["build", "review", "quality"] {
            let host = host_on(BASE_COMMIT, current);
            host.state().changed.insert("/proj/limiter.py".into());
            let f = if phase == "quality" {
                let mut state = quality_state(1);
                state.pull_request = true;
                state.base_branch = Some("main".into());
                state.branch = Some(BRANCH.into());
                Fixture::resume_gated(host, state, vec![("build", vec![fix_turn(1, 1)])], &[])
            } else {
                let script = vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, APPROVE)])];
                Fixture::resume(host, pr_run(phase), script, &[], &[]).gated()
            };
            let saved = assert_refused(&f, current);
            assert_eq!(text(&saved, "phase").as_deref(), Some(phase));
            assert_eq!(f.herdr.state().calls, []);
            assert!(f.gate.borrow().jobs.is_empty(), "{phase}: {:?}", f.gate.borrow().jobs);
            assert_eq!(git_calls(&f), off_branch_reads());
        }
    }
}

#[test]
fn publish_resumed_on_another_branch_touches_nothing() {
    let host = host_on("def456", "main");
    {
        let mut h = host.state();
        h.changed = ["/proj/limiter.py".to_string()].into();
        h.merge_head = true;
    }
    let f = Fixture::resume(host, approved_publish(), vec![], &[], &[]);
    assert_refused(&f, "main");
    assert_eq!(git_calls(&f), off_branch_reads());
    assert!(f.host.state().merge_head);
}

#[test]
fn branch_switched_during_a_turn_is_refused_before_the_commit() {
    /// turn, the human checking out main while it runs.
    fn switching(mut turn: Turn) -> Turn {
        Box::new(move |prompt, state, host| {
            host.state().branch = "main".into();
            // From here on, git_calls holds only what ran after the switch.
            host.state().git_calls.clear();
            turn(prompt, state, host)
        })
    }
    for role in ["build", "review"] {
        let mut script = approved();
        for (r, turns) in &mut script {
            if *r == role {
                let turn = turns.pop().unwrap();
                turns.push(switching(turn));
            }
        }
        let f = Fixture::new(script);
        let saved = {
            let message = failure(f.workflow(RunSettings::default()).run());
            assert_eq!(
                message,
                format!("/proj is on main, not {BRANCH}, which holds this run's change; check out {BRANCH} and resume")
            );
            let saved = f.saved();
            assert_eq!((text(&saved, "error"), saved.get("owner")), (Some(message), Some(&Value::Null)));
            assert!(f.host.state().prs.is_empty());
            saved
        };
        assert_eq!(text(&saved, "phase").as_deref(), Some("publish"), "{role}");
        assert_eq!(git_calls(&f), off_branch_reads(), "{role}");

        f.host.state().branch = BRANCH.into();
        let f2 = Fixture::resume(Rc::clone(&f.host), RunState::from_saved(&saved).unwrap(), vec![], &[], &[]);
        let mut wf2 = f2.workflow(f2.as_saved());
        assert_eq!(wf2.run(), verdict(APPROVE), "{role}");
        let host = f.host.state();
        let prs: Vec<(&str, &str)> = host.prs.iter().map(|p| (p.base.as_str(), p.head.as_str())).collect();
        assert_eq!(prs, [("main", BRANCH)]);
        assert_eq!(host.git_calls.iter().filter(|c| c[0] == "commit").count(), 1);
        assert_eq!(wf2.state().error, None);
    }
}

#[test]
fn runs_without_a_branch_to_guard_are_not_checked() {
    let mut published = approved_publish();
    published.pr_url = Some("https://github.com/o/r/pull/7".into());
    let cases: Vec<(&str, RunState, Script)> = vec![
        (
            "no-pr",
            saved_run("build", 1, FULL),
            vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, APPROVE)])],
        ),
        ("pr_url set", published, vec![]),
    ];
    for (name, state, script) in cases {
        let f = Fixture::resume(host_on(BASE_COMMIT, "feature"), state, script, &[], &[]);
        assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE), "{name}");
        assert_eq!(count(&git_calls(&f), ON_BRANCH), 0, "{name}");
    }
}

#[test]
fn publish_resumed_from_another_herdr_server_closes_the_workspace_in_the_run_s() {
    // Publish skips prepare, so the run's workspace is still the one in the server it saved.
    let mut state = approved_publish();
    state.herdr_server = Some(herdr_server(None, Some("octoflow")));
    let f = Fixture::resume(host_on("def456", BRANCH), state, vec![], &[], &[]);
    f.herdr.state().server = Some(herdr_server(None, Some("work")));
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(called(&f, &Call::Close { workspace: "w1".into() }));
    let reached = f.herdr.state().reached.clone();
    assert_eq!(reached.last(), Some(&("w1".to_string(), Some(herdr_server(None, Some("octoflow"))))));
}
