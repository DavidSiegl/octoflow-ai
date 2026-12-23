//! Workflows other than the default, one without a verdict step, a run saved before workflows existed, and a
//! workflow file's run.
//!
//! Not here: the CLI's (crate::cli's tests): role_models giving a role without a flag of its own the model, the exit
//! status of a workflow without a verdict, and `list` reading the gated step from the saved definition;
//! resumable_state's, in crate::cli (cli/start/tests.rs): a saved definition that cannot be filled in or is corrupt
//! stopping the resume. Parsing workflow definitions and files, and an old run's root pane, are crate::pipeline's,
//! crate::workflow_file's and crate::state's.

use super::*;
use crate::constants::{FINISHED, QUALITY_GATE_FAILED};
use crate::paths::file_name;
use crate::pipeline::{Pipeline, Step};
use crate::prompts::QUALITY_PASSED_NOTE;
use crate::state::QualityGate;
use crate::test_support::{four, impl_, quick, roles, solo, TempDir};
use crate::workflow::fixture::Outcome;
use crate::workflow_file::{find_workflow, load_workflow_file, workflow_definition, workflow_toml};

const D: &str = "/proj/.octoflow-ai/runs/20260929-120000-a1b2c3";
/// What a step's {change} is in a run in /proj based on BASE_COMMIT.
const CHANGE: &str = "`git diff --no-relative abc1230000000000000000000000000000000000` in /proj, plus the untracked files `git status --porcelain --untracked-files=all` lists";

fn with_pipeline(p: &Pipeline) -> RunSettings {
    RunSettings { pipeline: Some(p.clone()), ..RunSettings::default() }
}

/// The arguments of the commit the run made.
fn commit_args(f: &Fixture) -> Vec<String> {
    f.host.state().git_calls.iter().find(|c| c[0] == "commit").cloned().expect("a commit")
}

#[test]
fn workflow_without_a_spec_step() {
    let quick = quick();
    let (seen, at_first_build) = (seen(), Rc::new(std::cell::RefCell::new(vec![])));
    let (record, mut build) = (Rc::clone(&at_first_build), build_turn(1));
    let building: Turn = Box::new(move |prompt, state, host| {
        record.borrow_mut().push((state.base.clone(), host.state().branch.clone(), state.round));
        build(prompt, state, host)
    });
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&quick),
        vec![("build", vec![recording(building, &seen)]), ("review", vec![recording(review_turn(1, APPROVE), &seen)])],
    );
    assert_eq!(f.workflow(with_pipeline(&quick)).run(), verdict(APPROVE));
    let branch = "orchestrator/add-a-rate-limiter-a1b2c3";
    assert_eq!(*at_first_build.borrow(), [(Some(BASE_COMMIT.to_string()), branch.to_string(), 1)]);
    assert_eq!(
        *seen.borrow(),
        [
            format!("Build add a rate limiter in /proj; report to {D}/build-1.md.{}", note(&format!("{D}/build-1.md"))),
            format!("Review {CHANGE} against add a rate limiter; write {D}/review-1.md."),
        ]
    );
    assert_eq!(names(&f, "start"), ["build-a1b2c3", "review-a1b2c3"]);
    assert_eq!(calls_of(&f, "split"), [split("w1:p1", Direction::Right)]);
    assert!(calls_of(&f, "focus").is_empty());
    let pr = f.host.state().prs[0].clone();
    assert_eq!((pr.title.as_str(), pr.head.as_str()), ("add a rate limiter", branch));
    let commit = commit_args(&f);
    assert_eq!(commit[commit.iter().position(|a| a == "-m").unwrap() + 1], "add a rate limiter");
    let saved = f.saved();
    assert_eq!((text(&saved, "workflow"), text(&saved, "phase")), (Some("quick".into()), Some("done".into())));
}

#[test]
fn a_task_line_over_72_characters_titles_the_commit_and_pull_request_cut_at_a_word() {
    let quick = quick();
    let mut state = new_run(&quick);
    state.task = "add a rate limiter to every endpoint of the public API, with a token bucket per client".into();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        state,
        vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, APPROVE)])],
    );

    assert_eq!(f.workflow(with_pipeline(&quick)).run(), verdict(APPROVE));

    let title = "add a rate limiter to every endpoint of the public API, with a token…";
    assert_eq!(f.host.state().prs[0].title, title);
    let commit = commit_args(&f);
    assert_eq!(commit[commit.iter().position(|a| a == "-m").unwrap() + 1], title);
}

#[test]
fn a_task_written_with_crlf_titles_the_pull_request_without_its_carriage_return() {
    let quick = quick();
    let mut state = new_run(&quick);
    state.task = "add a rate limiter\r\nwith a token bucket per client".into();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        state,
        vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, APPROVE)])],
    );

    assert_eq!(f.workflow(with_pipeline(&quick)).run(), verdict(APPROVE));

    assert_eq!(f.host.state().prs[0].title, "add a rate limiter");
}

#[test]
fn verdict_step_of_another_name_gets_one_retry() {
    let mut build = Step::new("build", "build", "build-{n}.md", "Build {task}; report to {build_path}.");
    (build.again, build.edits) = (Some("Fix {prev_check_path}; report to {build_path}.".into()), true);
    let mut check = Step::new("check", "check", "check-{n}.md", "Check {change}; write {path}.");
    check.loop_to = Some("build".into());
    let checked =
        Pipeline::new("checked", roles(&[("build", "Builder"), ("check", "Checker")]), vec![build, check]).unwrap();
    let seen = seen();
    let check_1 = |s: &RunState| format!("{}/check-1.md", s.dir());
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&checked),
        vec![
            ("build", vec![build_turn(1)]),
            (
                "check",
                vec![
                    writes(check_1, "fine by me", "done"),
                    recording(writes(check_1, &format!("VERDICT: {APPROVE}\n"), "done"), &seen),
                ],
            ),
        ],
    );
    let mut wf = f.workflow(with_pipeline(&checked));
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(*seen.borrow(), [retry_prompt(&format!("{D}/check-1.md"))]);
    assert_eq!(f.host.state().files.get(&format!("{D}/check-1.rejected.md")).map(String::as_str), Some("fine by me"));
    assert_eq!(wf.state().retried, ["check-1.md"]);
}

#[test]
fn four_roles_loop_back_to_the_builder_only() {
    let four = four();
    let seen = seen();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&four),
        vec![
            ("spec", vec![spec_turn()]),
            ("tests", vec![write_tests()]),
            ("build", vec![recording(build_turn(1), &seen), recording(build_turn(2), &seen)]),
            ("review", vec![review_turn(1, CHANGES_REQUESTED), review_turn(2, APPROVE)]),
        ],
    );
    let mut wf = f.workflow(with_pipeline(&four));
    assert_eq!(wf.run(), verdict(APPROVE));
    let prompted = ["spec", "tests", "build", "review", "build", "review"].map(|r| format!("{r}-a1b2c3"));
    assert_eq!(names(&f, "prompt"), prompted);
    assert_eq!(
        calls_of(&f, "split"),
        [split("w1:p1", Direction::Right), split("w1:p2", Direction::Down), split("w1:p3", Direction::Down)]
    );
    let labels: Vec<String> = calls_of(&f, "rename")
        .into_iter()
        .map(|c| match c {
            Call::Rename { label, .. } => label,
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(labels, ["Spec Collector", "Test Writer", "Builder", "Reviewer"]);
    assert_eq!(
        *seen.borrow(),
        [
            format!(
                "Build {D}/spec.md against {D}/tests.md; report to {D}/build-1.md.{}",
                note(&format!("{D}/build-1.md"))
            ),
            format!("Fix {D}/review-1.md; report to {D}/build-2.md.{}", note(&format!("{D}/build-2.md"))),
        ]
    );
    assert_eq!(f.told.titles()[0], "Spec Collector is waiting for you");
    let pr = f.host.state().prs[0].clone();
    assert_eq!(pr.title, "Add a token-bucket rate limiter");
    assert!(pr.body.contains("<summary>Builder report (round 2)</summary>\n\nreport 2"));
    assert_eq!(wf.state().round, 2);
}

#[test]
fn interrupted_mid_loop_resumes_at_the_right_step() {
    let four = four();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&four),
        vec![
            ("spec", vec![spec_turn()]),
            ("tests", vec![write_tests()]),
            ("build", vec![build_turn(1)]),
            ("review", vec![review_turn(1, CHANGES_REQUESTED)]),
        ],
    );
    f.play("build", vec![then_interrupted(&f.interrupt, build_turn(2))]);
    assert_eq!(f.workflow(with_pipeline(&four)).run(), Err(Stopped::Interrupted));
    let saved = f.saved();
    let fields = ["workflow", "phase", "error"].map(|key| text(&saved, key).unwrap_or_default());
    assert_eq!(
        (fields, saved.get("round")),
        (["four", "build", "interrupted"].map(String::from), Some(&Value::from(2)))
    );
    let seen = seen();
    let state = RunState::from_saved(&saved).unwrap();
    let f2 = Fixture::resume(
        Rc::clone(&f.host),
        state,
        vec![("review", vec![recording(review_turn(2, APPROVE), &seen)])],
        &[],
        &[],
    );
    f2.herdr.state().panes = 4;
    let mut wf = f2.workflow(RunSettings { pipeline: Some(four), ..f2.as_saved() });
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(names(&f2, "prompt"), ["review-a1b2c3"]);
    assert_eq!(names(&f2, "start"), ["review-a1b2c3"]);
    assert_eq!(*seen.borrow(), [format!("Recheck; write {D}/review-2.md.")]);
    let s = wf.state();
    assert_eq!((s.round, s.phase.as_str(), s.verdict.as_deref()), (2, "done", Some(APPROVE)));
}

#[test]
fn model_reaches_a_role_without_its_own_flag() {
    // Its Workflow half: the models role_models gives for --model X --build-model Y (crate::cli's tests).
    let four = four();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&four),
        vec![
            ("spec", vec![spec_turn()]),
            ("tests", vec![write_tests()]),
            ("build", vec![build_turn(1)]),
            ("review", vec![review_turn(1, APPROVE)]),
        ],
    );
    let mut settings = with_pipeline(&four);
    settings.agents.models = [("spec", "X"), ("tests", "X"), ("build", "Y"), ("review", "X")]
        .into_iter()
        .map(|(role, model)| (role.to_string(), model.to_string()))
        .collect();
    f.workflow(settings).run().unwrap();
    let start = Call::Start { name: "tests-a1b2c3".into(), pane: "w1:p2".into(), args: strings(&["--model", "X"]) };
    assert!(called(&f, &start));
}

/// The Implementer's report in round n of test_support's impl workflow, answering quality round q when q is not 0.
fn impl_turn(n: u32, q: u32) -> Turn {
    Box::new(move |_, state, host| {
        host.write("/proj/limiter.py", &format!("version {n}.{q}"), false).expect("the fake host writes");
        let path = impl_().steps()[0].path(&state.dir(), n, q);
        host.write(&path, &format!("impl {n} q{q}"), false).expect("the fake host writes");
        "done".to_string()
    })
}

/// The files the run wrote to its run directory, but state.json and the local gate's in its own directories, by name
/// and in order.
fn written(f: &Fixture) -> Vec<String> {
    let h = f.host.state();
    let in_run_dir = |p: &&String| p.strip_prefix(D).is_some_and(|name| !name.trim_start_matches('/').contains('/'));
    h.writes
        .iter()
        .filter(in_run_dir)
        .filter(|p| !p.ends_with("state.json"))
        .map(|p| file_name(p).to_string())
        .collect()
}

/// A saved run of the impl workflow in round 1 of phase impl, with the gate's job and the Implementer's agent.
fn impl_saved() -> RunState {
    let mut state = saved_run("impl", 1, &[]);
    (state.quality_gate, state.workflow) = (QualityGate::local(), "impl".into());
    state.agents.insert("impl".to_string(), AgentRecord::new("impl-a1b2c3", "w1:p1", DEFAULT_HARNESS));
    state
}

#[test]
fn gated_step_with_another_name() {
    let imp = impl_();
    let (impls, reviews) = (seen(), seen());
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&imp),
        vec![
            ("impl", vec![recording(impl_turn(1, 0), &impls), recording(impl_turn(1, 1), &impls)]),
            ("review", vec![recording(review_turn(1, APPROVE), &reviews)]),
        ],
    )
    .gated();
    f.judging(vec![red(), green()]);

    assert_eq!(f.workflow(with_pipeline(&imp)).run(), verdict(APPROVE));
    let fix = filled(
        crate::prompts::QUALITY_FIX_PROMPT,
        &[("quality_path", &format!("{D}/quality-1-1.md")), ("report_path", &format!("{D}/impl-1-q1.md"))],
    );
    assert_eq!(
        *impls.borrow(),
        [
            format!("Implement add a rate limiter; report to {D}/impl-1.md.{}", gated_note(&format!("{D}/impl-1.md"))),
            fix + &gated_note(&format!("{D}/impl-1-q1.md"))
        ]
    );
    let passed = quality_note(QUALITY_PASSED_NOTE, &format!("{D}/quality-1-2.md"));
    assert_eq!(
        *reviews.borrow(),
        [format!("Review {CHANGE} with {D}/impl-1-q1.md; write {D}/review-1.md.\n\n{passed}")]
    );
    assert_eq!(
        written(&f),
        ["impl-1.md", "quality-1-1.md", "impl-1-q1.md", "quality-1-2.md", "review-1.md", "summary.md", "metrics.json"]
    );
    let file = |name: &str| f.host.state().files.get(&format!("{D}/{name}")).cloned().unwrap_or_default();
    assert!(file("quality-1-1.md").starts_with("GATE: ERROR\n"));
    assert!(file("quality-1-2.md").starts_with("GATE: OK\n"));
    assert_eq!(f.gate.borrow().jobs.len(), 2);
    let pr = f.host.state().prs[0].clone();
    assert!(pr.body.contains("<summary>Builder report (round 1)</summary>\n\nimpl 1 q1"));
    assert!(pr.body.contains("<summary>Quality gate (round 1)</summary>\n\nGATE: OK"));
    assert_eq!(pr.title, "add a rate limiter");
}

#[test]
fn fresh_gated_step_answering_a_quality_round() {
    let seen = seen();
    let mut state = impl_saved();
    (state.quality_round, state.prompted) = (1, Some("impl-1-q1.md".into()));
    let script = vec![("impl", vec![recording(impl_turn(1, 1), &seen)]), ("review", vec![review_turn(1, APPROVE)])];
    let f = Fixture::resume_gated(Rc::new(FakeHost::default()), state, script, &[]);
    f.put(&format!("{D}/impl-1.md"), "impl 1");
    f.put(&f.state.quality_path(1, 1), "GATE: ERROR\n");

    let mut wf = f.workflow(RunSettings { pipeline: Some(impl_()), ..f.as_saved_gated() });
    assert_eq!(wf.run(), verdict(APPROVE));
    let fix = filled(
        crate::prompts::QUALITY_FIX_PROMPT,
        &[("quality_path", &format!("{D}/quality-1-1.md")), ("report_path", &format!("{D}/impl-1-q1.md"))],
    );
    assert_eq!(
        *seen.borrow(),
        [format!(
            "Implement add a rate limiter; report to {D}/impl-1-q1.md.\n\nEarlier reports: {D}/impl-1.md.\n\n{fix}{}",
            gated_note(&format!("{D}/impl-1-q1.md"))
        )]
    );
    // The second role goes to the right of the first.
    assert_eq!(calls_of(&f, "split"), [split("w1:p1", Direction::Right)]);
    assert_eq!(wf.state().quality_round, 2);
}

#[test]
fn phase_outside_the_workflow_is_refused() {
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&four()), vec![]);
    let error = failure(f.workflow(with_pipeline(&quick())).run());
    assert!(error.contains("phase spec, which workflow quick has no step for"), "{error}");
}

// -- A workflow without a verdict -------------------------------------------------------------------------------

#[test]
fn a_finished_run_that_changed_nothing_tracked_opens_no_pull_request() {
    let solo = solo();
    let report_only: Turn = Box::new(|_, state, host| {
        host.write(&format!("{}/build.md", state.dir()), "wrote only ignored files", false).expect("written");
        "done".to_string()
    });
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&solo), vec![("build", vec![report_only])]);
    assert_eq!(f.workflow(with_pipeline(&solo)).run(), verdict(FINISHED));
    assert!(f.host.state().prs.is_empty());
    assert_eq!(f.saved().get("nothing_to_publish"), Some(&Value::Bool(true)));
}

#[test]
fn a_run_finishes_and_opens_a_ready_pull_request() {
    let solo = solo();
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&solo), vec![("build", vec![solo_turn()])]);
    assert_eq!(f.workflow(with_pipeline(&solo)).run(), verdict(FINISHED));
    let pr = f.host.state().prs[0].clone();
    assert!(!pr.draft);
    // The head line, then the commit's trailers, then, since solo has no spec, the Builder's report.
    let parts: Vec<&str> = pr.body.splitn(3, "\n\n").collect();
    assert_eq!(
        parts[0],
        "Opened by Octoflow AI run `20260929-120000-a1b2c3`. **FINISHED**: its workflow has no review step, so no \
         agent reviewed this change."
    );
    assert_eq!(
        parts[1],
        "| Commit trailer | Value |\n| --- | --- |\n| Octoflow-Run | `20260929-120000-a1b2c3` |\n| \
         Octoflow-Workflow | `solo` |\n| Octoflow-Role | `build=claude/default` |"
    );
    assert!(parts[2].starts_with("<details>\n<summary>Builder report (round 1)</summary>\n\nsolo report"));
    assert!(!pr.body.contains("<summary>Spec"));
    assert!(!pr.body.contains("<summary>Review"));
    let commit = commit_args(&f);
    assert_eq!(
        commit[5..],
        strings(&[
            "Orchestrator run 20260929-120000-a1b2c3: FINISHED, unreviewed.",
            "--trailer",
            "Octoflow-Run: 20260929-120000-a1b2c3",
            "--trailer",
            "Octoflow-Workflow: solo",
            "--trailer",
            "Octoflow-Role: build=claude/default",
        ])
    );
    assert!(f.told.titles().contains(&"Run finished: FINISHED".to_string()));
    let saved = f.saved();
    assert_eq!((text(&saved, "phase"), text(&saved, "verdict")), (Some("done".into()), Some(FINISHED.into())));
}

#[test]
fn a_resume_at_publish_keeps_the_outcome() {
    let mut state = saved_run("publish", 1, &["build"]);
    state.pull_request = true;
    (state.base_branch, state.branch) = (Some("main".into()), Some("orchestrator/x-a1b2c3".into()));
    (state.verdict, state.workflow) = (Some(FINISHED.into()), "solo".into());
    let host = FakeHost::new(Some("def456"), "orchestrator/x-a1b2c3");
    let f = Fixture::resume(Rc::new(host), state, vec![], &[], &[]);
    assert_eq!(f.workflow(RunSettings { pipeline: Some(solo()), ..f.as_saved() }).run(), verdict(FINISHED));
    assert!(!f.host.state().prs[0].draft);
}

/// The log of a run of issue 7, whose repository's default branch is main, resumed at publish on base branch base,
/// and the body of the pull request it opened.
fn issue_published_on(base: &str) -> (Vec<String>, String) {
    let mut state = saved_run("publish", 1, &["build"]);
    state.pull_request = true;
    (state.base_branch, state.branch) = (Some(base.into()), Some("orchestrator/x-a1b2c3".into()));
    (state.verdict, state.workflow) = (Some(FINISHED.into()), "solo".into());
    state.issue = Some(crate::state::SourceIssue {
        number: 7,
        url: "https://github.com/o/r/issues/7".into(),
        default_branch: "main".into(),
        unknown: crate::json::Object::new(),
    });
    let host = FakeHost::new(Some("def456"), "orchestrator/x-a1b2c3");
    let f = Fixture::resume(Rc::new(host), state, vec![], &[], &[]);
    assert_eq!(f.workflow(RunSettings { pipeline: Some(solo()), ..f.as_saved() }).run(), verdict(FINISHED));
    let body = f.host.state().prs[0].body.clone();
    (f.told.lines(), body)
}

#[test]
fn a_run_of_an_issue_into_another_branch_than_the_default_says_merging_will_not_close_it() {
    let (log, body) = issue_published_on("release");
    let warning = "the pull request goes into release, not main, its repository's default branch, so merging it will \
                   not close issue #7";
    assert!(log.iter().any(|line| line == warning), "{log:?}");
    assert!(body.contains("\n\nCloses #7\n\n"), "{body}");
    let (log, body) = issue_published_on("main");
    assert!(!log.iter().any(|line| line.contains("will not close")), "{log:?}");
    assert!(body.contains("\n\nCloses #7\n\n"), "{body}");
}

/// A run of a one-step gated workflow, with up to two quality rounds playing outcomes: its verdict and fixture.
fn gated_solo(outcomes: Vec<Outcome>) -> (Result<Option<String>, Stopped>, Fixture) {
    let mut step = Step::new("impl", "impl", "impl-{n}.md", "Implement {task}; report to {path}.");
    (step.edits, step.quality_gated) = (true, true);
    let solo = Pipeline::new("gsolo", roles(&[("impl", "Implementer")]), vec![step]).unwrap();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&solo),
        vec![("impl", vec![impl_turn(1, 0), impl_turn(1, 1)])],
    )
    .gated();
    f.judging(outcomes);
    let ran = f.workflow(RunSettings { max_quality_rounds: 2, ..with_pipeline(&solo) }).run();
    (ran, f)
}

#[test]
fn a_gate_that_still_fails_is_not_finished() {
    let (ran, f) = gated_solo(vec![red(), red()]);

    assert_eq!(ran, verdict(QUALITY_GATE_FAILED));
    let pr = f.host.state().prs[0].clone();
    assert!(pr.draft);
    let parts: Vec<&str> = pr.body.splitn(3, "\n\n").collect();
    assert_eq!(
        parts[0],
        "Opened by Octoflow AI run `20260929-120000-a1b2c3`. **QUALITY_GATE_FAILED**: its workflow has no review step, \
         and the quality gate still did not pass after the last quality round, so this is a draft."
    );
    assert!(parts[1].split('\n').any(|l| l == "| Octoflow-Gate | `ERROR after 2 quality rounds` |"), "{}", parts[1]);
    // solo has no spec, so the Builder's report follows the trailers.
    assert!(parts[2].starts_with("<details>\n<summary>Builder report"), "{}", parts[2]);
    assert!(!pr.body.contains("Reviewer"));
    assert!(pr.body.contains("<summary>Quality gate (round 1)</summary>\n\nGATE: ERROR"));
    assert_eq!(commit_args(&f)[5], "Orchestrator run 20260929-120000-a1b2c3: QUALITY_GATE_FAILED, unreviewed.");
    assert!(f.told.titles().contains(&"Run finished: QUALITY_GATE_FAILED".to_string()));
}

#[test]
fn a_missing_last_quality_file_fails_the_gate() {
    // The quality round before passed, but the current one's file is not written: as before gate_passed read
    // last_quality, which falls back to the round before.
    let state = quality_state(2);
    let f = Fixture::resume(Rc::new(FakeHost::default()), state, vec![], &[], &[]).gated();
    f.put(&f.state.quality_path(1, 1), "GATE: OK\n");
    let wf = f.workflow(f.as_saved());
    assert_eq!(wf.gate_passed(1), Ok(false));
    f.put(&f.state.quality_path(1, 2), "GATE: OK\n");
    assert_eq!(wf.gate_passed(1), Ok(true));
}

#[test]
fn a_gate_that_passes_is_finished() {
    let (ran, f) = gated_solo(vec![red(), green()]);
    assert_eq!(ran, verdict(FINISHED));
    let pr = f.host.state().prs[0].clone();
    assert!(!pr.draft);
    assert!(pr.body.contains("<summary>Quality gate (round 1)</summary>\n\nGATE: OK"));
}

// -- Workflow definitions and files, as a run takes them -------------------------------------------------------------

#[test]
fn the_gate_needs_a_gated_step() {
    let quick = quick();
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&quick), vec![]).gated();
    let refused = f.try_workflow(with_pipeline(&quick)).err().map(|e| e.0);
    assert_eq!(
        refused.as_deref(),
        Some("workflow quick has no quality-gated step, so the quality gate does not apply")
    );
}

#[test]
fn a_pull_request_needs_an_editing_step() {
    let talk = Pipeline::new(
        "talk",
        roles(&[("spec", "Spec Collector")]),
        vec![Step::new("spec", "spec", "spec.md", "{task}")],
    )
    .unwrap();
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&talk), vec![]);
    let refused = f.try_workflow(with_pipeline(&talk)).err().map(|e| e.0);
    let expected = "workflow talk has no editing step, so it cannot end in a pull request; pass --no-pr";
    assert_eq!(refused.as_deref(), Some(expected));
    let notes = writes(|s| format!("{}/spec.md", s.dir()), "notes", "done");
    let f = Fixture::on(Rc::new(FakeHost::default()), new_run(&talk), vec![("spec", vec![notes])]);
    let mut wf = f.workflow(RunSettings { pull_request: false, ..with_pipeline(&talk) });
    assert_eq!(wf.run(), verdict(FINISHED));
    assert_eq!(wf.state().phase, "done");
}

#[test]
fn a_run_keeps_its_workflow_when_the_file_is_gone() {
    let workflows = TempDir::new();
    let path = workflows.join("mine.toml");
    let built_in = find_workflow("quick", &Default::default()).unwrap();
    std::fs::write(&path, workflow_toml(&built_in)).unwrap();
    let quick = load_workflow_file(&path, &Default::default()).unwrap();
    let f = Fixture::on(
        Rc::new(FakeHost::default()),
        new_run(&quick),
        vec![("build", vec![build_turn(1)]), ("review", vec![review_turn(1, CHANGES_REQUESTED)])],
    );
    f.play("build", vec![then_interrupted(&f.interrupt, build_turn(2))]);
    assert_eq!(f.workflow(with_pipeline(&quick)).run(), Err(Stopped::Interrupted));
    let saved = f.saved();
    assert_eq!(saved.get("workflow_definition"), Some(&workflow_definition(&quick)));
    std::fs::remove_file(&path).unwrap();
    let seen = seen();
    let state = RunState::from_saved(&saved).unwrap();
    assert_eq!(Some(&state.root_pane), state.agents.get("build").map(|a| &a.pane));
    let f2 = Fixture::resume(
        Rc::clone(&f.host),
        state,
        vec![("review", vec![recording(review_turn(2, APPROVE), &seen)])],
        &[],
        &[],
    );
    let mut wf = f2.workflow(f2.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(*wf.pipeline, quick);
    let answered = format!("The Builder has answered your review; the new report is in {D}/build-2.md.");
    assert!(seen.borrow()[0].starts_with(&answered), "{}", seen.borrow()[0]);
}

#[test]
fn a_built_in_workflow_is_saved_with_its_definition() {
    let f = Fixture::new(approved());
    let mut wf = f.workflow(no_pr());
    wf.run().unwrap();
    let definition = crate::workflow_file::workflow_definition(&crate::pipeline::DEFAULT_WORKFLOW);
    assert_eq!((wf.state().workflow.as_str(), wf.state().workflow_definition.as_ref()), ("default", Some(&definition)));
}
