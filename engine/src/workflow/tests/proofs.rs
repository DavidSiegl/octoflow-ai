//! The verdict step's proofs, run for real by sh, in a scratch directory that
//! stands in for the project on a FakeHost whose other commands run for real (FakeState::processes), and in a real
//! run's worktree.
//!
//! The worktree run's proof is a shell script that finds its repository with git, which looks upwards from the proof
//! as pytest does for its rootdir: the tests have no pytest to run.
//!
//! The test of a carried proof running again after the round's last quality round and before the review logs what
//! happens in a file of the scratch project, which the proof appends to too: a quality round is logged as the gate
//! checks its snapshot out, and a proof without its round, which its place among the turns gives.
//!
//! Not here: proof_command needing a verdict step, and proof_command and proofs_dir in a workflow file, which are
//! crate::pipeline's and crate::workflow_file's.

use std::cell::RefCell;

use super::*;
use crate::constants::PROOF_COPIES_DIR;
use crate::herdr::fake::FakeHerdr;
use crate::host::fake::FakeClock;
use crate::host::tests::Repo;
use crate::host::{ProcessHost, PushError, Scanned};
use crate::interrupt::Interrupt;
use crate::pipeline::{Pipeline, DEFAULT_WORKFLOW};
use crate::proofs::{ProofOutcome, PROOFS_HEADING};
use crate::state::ProofRun;
use crate::test_support::{accepting, ended, quick, raise_once_written, record, replaced, TempDir};
use crate::workflow::Collaborators;

const COMMAND: &str = "sh {proofs}";

/// How a proof the Reviewer writes exits.
#[derive(Clone, Copy)]
enum Exit {
    /// With this status.
    Status(i32),
    /// With 1 until a Builder turn fixes it (Proving::fixes), then 0.
    Fixable,
}

/// The quick workflow with the proof command `sh {proofs}`.
pub(super) fn proving() -> Pipeline {
    replaced(&quick(), |s| s.proof_command = Some(COMMAND.into())).unwrap()
}

/// Write the proof file name, exiting as exit says, into dir.
fn write_proof(dir: &str, name: &str, exit: Exit) {
    std::fs::create_dir_all(dir).unwrap();
    let check = match exit {
        Exit::Fixable => format!("test -e fixed-{name} || exit 1\n"),
        Exit::Status(status) => format!("exit {status}\n"),
    };
    std::fs::write(format!("{dir}/{name}"), format!("echo checking {name}\n{check}")).unwrap();
}

/// The outcome of a proof that ran.
fn ran(demonstrated: bool, said: impl Into<String>) -> ProofOutcome {
    ProofOutcome { demonstrated, said: said.into(), moved: false }
}

/// The fixture of state played by script on a FakeHost whose commands but git run for real.
fn on_real_processes(state: RunState, script: Script) -> Fixture {
    let f = Fixture::on(Rc::new(FakeHost::default()), state, script);
    f.run_processes();
    f
}

/// A quick run in a scratch project whose Reviewer writes, per round, a review with a verdict and proofs.
struct Proving {
    /// Per round, the Reviewer's verdict and its proofs, each a file name and how it exits.
    reviews: Vec<(&'static str, Vec<(&'static str, Exit)>)>,
    /// How many turns the Builder takes.
    builds: u32,
    /// Per Builder turn from round 2 on, the Fixable proofs it makes pass.
    fixes: Vec<Vec<&'static str>>,
    max_rounds: u32,
    pipeline: Pipeline,
    /// What each review says after its numbered findings.
    review_end: &'static str,
}

impl Default for Proving {
    fn default() -> Proving {
        Proving { reviews: vec![], builds: 2, fixes: vec![], max_rounds: 3, pipeline: proving(), review_end: "" }
    }
}

/// The run Proving makes: the fixture and the settings to run it with, the Builder's prompts and the Reviewer's.
struct Proved {
    f: Fixture,
    settings: RunSettings,
    seen: Rc<RefCell<Vec<String>>>,
    reviewed: Rc<RefCell<Vec<String>>>,
}

impl Proving {
    fn run_in(self, proj: &TempDir) -> Proved {
        let (seen, reviewed) = (super::seen(), super::seen());
        let builds = (1..=self.builds)
            .map(|n| {
                let fixed: Vec<&str> =
                    if n >= 2 { self.fixes.get(n as usize - 2).cloned().unwrap_or_default() } else { vec![] };
                let (dir, mut build) = (proj.path(), build_turn(n));
                let turn: Turn = Box::new(move |prompt, state, host| {
                    for name in &fixed {
                        std::fs::write(format!("{dir}/fixed-{name}"), "").unwrap();
                    }
                    build(prompt, state, host)
                });
                recording(turn, &seen)
            })
            .collect();
        let reviews = self
            .reviews
            .into_iter()
            .zip(1..)
            .map(|((verdict, proofs), n)| {
                let text = format!("VERDICT: {verdict}\n1. a bug\n2. another\n3. more\n{}", self.review_end);
                let turn: Turn = Box::new(move |_, state, host| {
                    for (name, exit) in &proofs {
                        write_proof(&state.proofs_dir(n), name, *exit);
                    }
                    host.write(&state.review_path(n), &text, false).unwrap();
                    "done".to_string()
                });
                recording(turn, &reviewed)
            })
            .collect();
        let mut state = RunState::new(RUN_ID, TASK, &proj.path());
        state.phase = "build".to_string();
        state.workflow = self.pipeline.name().to_string();
        let f = on_real_processes(state, vec![("build", builds), ("review", reviews)]);
        let settings = settings(&self.pipeline, self.max_rounds);
        Proved { f, settings, seen, reviewed }
    }
}

/// The settings of a run of pipeline without a pull request, its verdict loop bounded by max_rounds.
fn settings(pipeline: &Pipeline, max_rounds: u32) -> RunSettings {
    RunSettings { pipeline: Some(pipeline.clone()), max_rounds, pull_request: false, ..RunSettings::default() }
}

/// Proving's run of reviews, with its other settings the defaults.
fn run_proofs(proj: &TempDir, reviews: Vec<(&'static str, Vec<(&'static str, Exit)>)>) -> Proved {
    Proving { reviews, ..Proving::default() }.run_in(proj)
}

fn proofs_note(proofs: &str) -> String {
    format!("\n\n{}", filled(crate::prompts::PROOFS_NOTE, &[("proofs", proofs)]))
}

/// The note the Reviewer hears of proofs from earlier rounds run again in proj, items being its list's items.
fn carried_note(proj: &str, items: &[&str]) -> String {
    let proofs = items.join("\n\n");
    let note = filled(crate::prompts::CARRIED_PROOFS_NOTE, &[("command", COMMAND), ("cwd", proj), ("proofs", &proofs)]);
    format!("\n\n{note}")
}

/// (round, written, file, demonstrated) of each proof run the state records.
fn runs(state: &RunState) -> Vec<(u32, u32, String, bool)> {
    state.proofs.iter().map(|p| (p.round, p.written, p.file.clone(), p.demonstrated)).collect()
}

fn review(f: &Fixture, state: &RunState, n: u32) -> String {
    f.host.state().files.get(&state.review_path(n)).cloned().expect("the review")
}

#[test]
fn a_failing_proof_demonstrates_its_finding_and_the_builder_must_make_it_pass() {
    let proj = TempDir::new();
    let p = run_proofs(
        &proj,
        vec![
            (
                CHANGES_REQUESTED,
                vec![
                    ("test_1_bug.sh", Exit::Status(1)),
                    ("test_2.sh", Exit::Status(0)),
                    ("test_3.sh", Exit::Status(4)),
                ],
            ),
            (APPROVE, vec![]),
        ],
    );
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));

    let state = wf.state();
    let reviewed = review(&p.f, state, 1);
    assert!(reviewed.starts_with("VERDICT: CHANGES_REQUESTED\n1. a bug\n"));
    let proj = proj.path();
    assert!(reviewed.contains(&format!(
        "## Proofs the orchestrator ran\n\nThe orchestrator ran each proof with `sh {{proofs}}` in {proj}, from a copy of \
         its directory under `{proj}/.octoflow-ai/proofs/`, removed after each run; a path to a proof in its output is \
         the copy's."
    )));
    assert!(reviewed.contains(
        "- `test_1_bug.sh` (finding 1): demonstrated, it fails.\n\n  ````\n  checking test_1_bug.sh\n  ````"
    ));
    assert!(reviewed.contains("- `test_2.sh` (finding 2): not demonstrated, it passes."));
    assert!(reviewed.contains("- `test_3.sh` (finding 3): not demonstrated, it errors, with exit status 4."));
    let firsts: Vec<(Option<u64>, String, bool)> =
        state.proofs.iter().filter(|p| p.round == 1).map(|p| (p.finding, p.file.clone(), p.demonstrated)).collect();
    assert_eq!(
        firsts,
        [
            (Some(1), "test_1_bug.sh".to_string(), true),
            (Some(2), "test_2.sh".to_string(), false),
            (Some(3), "test_3.sh".to_string(), false),
        ]
    );
    assert_eq!(state.proofs[0].said, "it fails:\nchecking test_1_bug.sh");
    let seen = p.seen.borrow();
    assert!(seen[1].contains(&proofs_note(&format!("{}/test_1_bug.sh", state.proofs_dir(1)))), "{}", seen[1]);
    assert!(!seen[0].contains("Findings were backed with tests"));
}

#[test]
fn findings_without_a_proof_stand_as_unproven() {
    let proj = TempDir::new();
    let p = run_proofs(&proj, vec![(CHANGES_REQUESTED, vec![("test_2.sh", Exit::Status(1))]), (APPROVE, vec![])]);
    let mut wf = p.f.workflow(p.settings.clone());
    wf.run().unwrap();
    assert!(review(&p.f, wf.state(), 1).contains("Findings without a proof, unproven: 1, 3."));
}

#[test]
fn no_proofs_directory_leaves_the_review_as_it_is() {
    let proj = TempDir::new();
    let p = run_proofs(&proj, vec![(CHANGES_REQUESTED, vec![]), (APPROVE, vec![])]);
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(review(&p.f, wf.state(), 1), "VERDICT: CHANGES_REQUESTED\n1. a bug\n2. another\n3. more\n");
    assert!(wf.state().proofs.is_empty());
    assert!(!p.seen.borrow()[1].contains("Findings were backed with tests"));
}

#[test]
fn an_approval_runs_no_proof() {
    let proj = TempDir::new();
    let p = Proving { reviews: vec![(APPROVE, vec![("test_1.sh", Exit::Status(1))])], builds: 1, ..Proving::default() }
        .run_in(&proj);
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert!(!review(&p.f, wf.state(), 1).contains(PROOFS_HEADING));
    assert!(wf.state().proofs.is_empty());
}

#[test]
fn only_the_first_of_several_verdict_steps_has_its_proofs_run() {
    // build -> review (back to build) -> accept (back to build): the review backs a finding with a proof the Builder
    // fixes in round 2; the acceptance writes a failing proof with its request for changes in round 2, which nothing
    // runs, and hears of no proof run again.
    let proj = TempDir::new();
    let pipeline = replaced(&accepting(), |s| s.proof_command = Some(COMMAND.into())).unwrap();
    let accepted = seen();
    let dir = proj.path();
    let builds: Vec<Turn> = (1..=3)
        .map(|n| {
            let (dir, mut build) = (dir.clone(), build_turn(n));
            Box::new(move |prompt: &str, state: &RunState, host: &Rc<FakeHost>| {
                if n == 2 {
                    std::fs::write(format!("{dir}/fixed-test_1_bug.sh"), "").unwrap();
                }
                build(prompt, state, host)
            }) as Turn
        })
        .collect();
    let review = |n: u32, verdict: &'static str| -> Turn {
        Box::new(move |_, state, host| {
            if n == 1 {
                write_proof(&state.proofs_dir(1), "test_1_bug.sh", Exit::Fixable);
            }
            host.write(&state.review_path(n), &format!("VERDICT: {verdict}\n1. a bug\n"), false).unwrap();
            "done".to_string()
        })
    };
    let accept = |n: u32, verdict: &'static str| -> Turn {
        Box::new(move |_, state, host| {
            if n == 2 {
                write_proof(&state.proofs_dir(2), "test_1_unmet.sh", Exit::Status(1));
            }
            let path = format!("{}/accept-{n}.md", state.dir());
            host.write(&path, &format!("VERDICT: {verdict}\n1. unmet\n"), false).unwrap();
            "done".to_string()
        })
    };
    let mut state = RunState::new(RUN_ID, TASK, &dir);
    (state.phase, state.workflow) = ("build".to_string(), pipeline.name().to_string());
    let f = on_real_processes(
        state,
        vec![
            ("build", builds),
            ("review", vec![review(1, CHANGES_REQUESTED), review(2, APPROVE), review(3, APPROVE)]),
            (
                "accept",
                vec![recording(accept(2, CHANGES_REQUESTED), &accepted), recording(accept(3, APPROVE), &accepted)],
            ),
        ],
    );
    let mut wf = f.workflow(settings(&pipeline, 3));
    assert_eq!(wf.run(), verdict(APPROVE));
    let state = wf.state();
    // The review's proof, run in round 1 and again before round 2's review; the acceptance's never.
    assert_eq!(runs(state), [(1, 1, "test_1_bug.sh".to_string(), true), (2, 1, "test_1_bug.sh".to_string(), false)]);
    let acceptance = f.host.state().files.get(&format!("{}/accept-2.md", state.dir())).cloned().unwrap();
    assert_eq!(acceptance, "VERDICT: CHANGES_REQUESTED\n1. unmet\n");
    for prompt in accepted.borrow().iter() {
        assert!(!prompt.contains("test_1_bug.sh"), "{prompt}");
    }
}

#[test]
fn a_workflow_without_proof_command_runs_none() {
    let proj = TempDir::new();
    let reviews = vec![(CHANGES_REQUESTED, vec![("test_1.sh", Exit::Status(1))]), (APPROVE, vec![])];
    let p = Proving { reviews, pipeline: quick(), ..Proving::default() }.run_in(&proj);
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert!(!review(&p.f, wf.state(), 1).contains(PROOFS_HEADING));
}

/// A run in proj resumed in round 1's review, which is review, with proofs recorded: run to its approval in round 2,
/// whose review runs the demonstrated proofs again and finds no file. The fixture, the state it ended in, and the
/// Builder's prompts.
fn resumed_in_review(proj: &TempDir, review: &str, proofs: Vec<ProofRun>) -> (Fixture, RunState, Vec<String>) {
    let mut state = RunState::new(RUN_ID, TASK, &proj.path());
    (state.phase, state.round, state.workflow, state.base) =
        ("review".into(), 1, "quick".into(), Some(BASE_COMMIT.into()));
    state.proofs = proofs;
    let seen = seen();
    let f = on_real_processes(
        state.clone(),
        vec![("build", vec![recording(build_turn(2), &seen)]), ("review", vec![review_turn(2, APPROVE)])],
    );
    f.put(&state.review_path(1), review);
    f.put(&state.build_path(1), "report 1");
    let mut wf = f.workflow(settings(&proving(), 3));
    assert_eq!(wf.run(), verdict(APPROVE));
    let end = wf.state().clone();
    drop(wf);
    let prompts = seen.borrow().clone();
    (f, end, prompts)
}

const FIRST_RUN: &str =
    r#"{"round": 1, "written": 1, "file": "test_1.sh", "finding": 1, "demonstrated": true, "said": "it fails"}"#;

#[test]
fn a_review_judged_before_a_resume_is_not_judged_again() {
    let proj = TempDir::new();
    let judged = format!("VERDICT: CHANGES_REQUESTED\n1. a bug\n\n{PROOFS_HEADING}\n\nalready judged\n");
    let (f, state, seen) = resumed_in_review(&proj, &judged, vec![record(FIRST_RUN)]);
    assert_eq!(review(&f, &state, 1), judged);
    let firsts: Vec<&ProofRun> = state.proofs.iter().filter(|p| p.round == 1).collect();
    assert_eq!(firsts, [&record::<ProofRun>(FIRST_RUN)]);
    assert!(seen[0].contains(&proofs_note(&format!("{}/test_1.sh", state.proofs_dir(1)))));
}

#[test]
fn proofs_recorded_before_a_resume_are_appended_without_running_again() {
    // No proof file is on disk: running one again would fail to find it.
    let proj = TempDir::new();
    let (f, state, _) = resumed_in_review(&proj, "VERDICT: CHANGES_REQUESTED\n1. a bug\n", vec![record(FIRST_RUN)]);
    assert!(review(&f, &state, 1).contains("- `test_1.sh` (finding 1): demonstrated, it fails."));
}

#[test]
fn a_demonstrated_proof_runs_again_every_round_until_it_passes() {
    let proj = TempDir::new();
    let p = Proving {
        reviews: vec![
            (
                CHANGES_REQUESTED,
                vec![("test_1_bug.sh", Exit::Fixable), ("test_2.sh", Exit::Fixable), ("test_3.sh", Exit::Status(0))],
            ),
            (CHANGES_REQUESTED, vec![("test_4.sh", Exit::Status(1))]),
            (CHANGES_REQUESTED, vec![]),
            (APPROVE, vec![]),
        ],
        builds: 4,
        fixes: vec![vec!["test_2.sh"], vec![], vec!["test_1_bug.sh"]],
        max_rounds: 4,
        ..Proving::default()
    }
    .run_in(&proj);
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    let state = wf.state();
    let (one, two, proj) = (state.proofs_dir(1), state.proofs_dir(2), proj.path());
    let (reviewed, seen) = (p.reviewed.borrow(), p.seen.borrow());

    assert!(!reviewed[0].contains("run again"));
    let fails_1 =
        format!("- `{one}/test_1_bug.sh`: still fails, it fails.\n\n  ````\n  checking test_1_bug.sh\n  ````");
    let fails_4 = format!("- `{two}/test_4.sh`: still fails, it fails.\n\n  ````\n  checking test_4.sh\n  ````");
    let passes_2 = format!("- `{one}/test_2.sh`: now passes.");
    let passes_1 = format!("- `{one}/test_1_bug.sh`: now passes.");
    assert!(reviewed[1].ends_with(&carried_note(&proj, &[&fails_1, &passes_2])), "{}", reviewed[1]);
    assert!(reviewed[2].ends_with(&carried_note(&proj, &[&fails_1, &fails_4])));
    assert!(reviewed[3].contains(&carried_note(&proj, &[&passes_1, &fails_4])));
    let expected: Vec<(u32, u32, String, bool)> = [
        (1, 1, "test_1_bug.sh", true),
        (1, 1, "test_2.sh", true),
        (1, 1, "test_3.sh", false),
        (2, 1, "test_1_bug.sh", true),
        (2, 1, "test_2.sh", false),
        (2, 2, "test_4.sh", true),
        (3, 1, "test_1_bug.sh", true),
        (3, 2, "test_4.sh", true),
        (4, 1, "test_1_bug.sh", false),
        (4, 2, "test_4.sh", true),
    ]
    .into_iter()
    .map(|(round, written, file, demonstrated)| (round, written, file.to_string(), demonstrated))
    .collect();
    assert_eq!(runs(state), expected);

    // The step the review loops back to hears every proof that still fails, from whichever round wrote it.
    assert!(seen[1].contains(&proofs_note(&format!("{one}/test_1_bug.sh, {one}/test_2.sh"))));
    assert!(seen[2].contains(&proofs_note(&format!("{one}/test_1_bug.sh, {two}/test_4.sh"))));
    assert!(seen[3].contains(&proofs_note(&format!("{one}/test_1_bug.sh, {two}/test_4.sh"))));

    // Round 1's review is the only one with proofs of its own written into it; reruns leave the reviews alone.
    assert!(!review(&p.f, state, 3).contains(PROOFS_HEADING));
    assert!(!review(&p.f, state, 2).contains("test_1_bug"));
}

#[test]
fn a_round_with_no_proof_to_carry_prompts_the_reviewer_as_before() {
    // Proofs that pass or error are not carried, so round 2's review is prompted as in a run without proofs.
    let proj = TempDir::new();
    let p = run_proofs(
        &proj,
        vec![
            (CHANGES_REQUESTED, vec![("test_1.sh", Exit::Status(0)), ("test_2.sh", Exit::Status(4))]),
            (APPROVE, vec![]),
        ],
    );
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    let rounds: Vec<u32> = runs(wf.state()).into_iter().map(|(round, ..)| round).collect();
    assert_eq!(rounds, [1, 1]);
    let without = run_proofs(&proj, vec![(CHANGES_REQUESTED, vec![]), (APPROVE, vec![])]);
    assert_eq!(without.f.workflow(without.settings.clone()).run(), verdict(APPROVE));
    assert_eq!(*p.reviewed.borrow(), *without.reviewed.borrow());
}

/// A run in proj saved in phase phase of round n, with the proofs runs, round 1's review judged and each round's
/// report before n written: the fixture, on a FakeHost whose processes are real.
fn saved_with_proofs(proj: &TempDir, phase: &str, n: u32, runs: Vec<ProofRun>, script: Script) -> Fixture {
    let mut state = RunState::new(RUN_ID, TASK, &proj.path());
    (state.phase, state.round, state.workflow, state.base) =
        (phase.into(), n, "quick".into(), Some(BASE_COMMIT.into()));
    state.proofs = runs;
    let f = on_real_processes(state.clone(), script);
    for i in 1..n {
        f.put(&state.build_path(i), &format!("report {i}"));
    }
    f.put(&state.review_path(1), &format!("VERDICT: CHANGES_REQUESTED\n1. a bug\n\n{PROOFS_HEADING}\n"));
    f
}

#[test]
fn reruns_recorded_before_a_resume_are_not_run_again_and_still_heard() {
    // No proof file is on disk: running one again would record that it errors.
    let proj = TempDir::new();
    let rerun = r#"{"round": 2, "written": 1, "file": "test_1.sh", "finding": 1, "demonstrated": true, "said": "it fails:\nstill broken"}"#;
    let reviewed = seen();
    let f = saved_with_proofs(
        &proj,
        "review",
        2,
        vec![record(FIRST_RUN), record(rerun)],
        vec![("review", vec![recording(review_turn(2, APPROVE), &reviewed)])],
    );
    f.put(&f.state.build_path(2), "report 2");
    let mut wf = f.workflow(settings(&proving(), 3));
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().proofs, [record::<ProofRun>(FIRST_RUN), record(rerun)]);
    let item =
        format!("- `{}/test_1.sh`: still fails, it fails.\n\n  ````\n  still broken\n  ````", f.state.proofs_dir(1));
    assert!(reviewed.borrow()[0].contains(&carried_note(&proj.path(), &[&item])));
}

#[test]
fn a_proof_that_errors_when_run_again_stays_carried() {
    // A change that makes a demonstrated proof crash has not made it pass.
    let proj = TempDir::new();
    let first =
        r#"{"round": 1, "written": 1, "file": "test_1.sh", "finding": 1, "demonstrated": true, "said": "it fails"}"#;
    let (seen, reviewed) = (seen(), seen());
    let f = saved_with_proofs(
        &proj,
        "build",
        2,
        vec![record(first)],
        vec![
            ("build", vec![recording(build_turn(2), &seen), recording(build_turn(3), &seen)]),
            (
                "review",
                vec![
                    recording(review_turn(2, CHANGES_REQUESTED), &reviewed),
                    recording(review_turn(3, APPROVE), &reviewed),
                ],
            ),
        ],
    );
    let dir = f.state.proofs_dir(1);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/test_1.sh"), "echo crashed\nexit 2\n").unwrap();
    let mut wf = f.workflow(settings(&proving(), 3));
    assert_eq!(wf.run(), verdict(APPROVE));
    let path = format!("{dir}/test_1.sh");
    let item =
        format!("- `{path}`: no longer fails but errors, it errors, with exit status 2.\n\n  ````\n  crashed\n  ````");
    for prompt in reviewed.borrow().iter() {
        assert!(prompt.contains(&carried_note(&proj.path(), &[&item])), "{prompt}");
    }
    assert!(seen.borrow()[1].contains(&proofs_note(&path)));
    let demonstrated: Vec<(u32, bool)> = runs(wf.state()).into_iter().map(|(round, _, _, d)| (round, d)).collect();
    assert_eq!(demonstrated, [(1, true), (2, false), (3, false)]);
}

#[test]
fn a_proof_the_builder_moves_into_the_project_is_told_once_as_moved_and_carried_no_further() {
    // The Builder moves a demonstrated proof out of its directory in round 2, as PROOFS_NOTE lets it.
    let proj = TempDir::new();
    let first =
        r#"{"round": 1, "written": 1, "file": "test_1.sh", "finding": 1, "demonstrated": true, "said": "it fails"}"#;
    let (seen, reviewed) = (seen(), seen());
    let dir = RunState::new(RUN_ID, TASK, &proj.path()).proofs_dir(1);
    let path = format!("{dir}/test_1.sh");
    write_proof(&dir, "test_1.sh", Exit::Status(1));
    let moves_it: Turn = {
        let (path, mut build) = (path.clone(), build_turn(2));
        Box::new(move |prompt, state, host| {
            std::fs::remove_file(&path).unwrap();
            build(prompt, state, host)
        })
    };
    let f = saved_with_proofs(
        &proj,
        "build",
        2,
        vec![record(first)],
        vec![
            ("build", vec![recording(moves_it, &seen), recording(build_turn(3), &seen)]),
            (
                "review",
                vec![
                    recording(review_turn(2, CHANGES_REQUESTED), &reviewed),
                    recording(review_turn(3, APPROVE), &reviewed),
                ],
            ),
        ],
    );
    let mut wf = f.workflow(settings(&proving(), 3));
    assert_eq!(wf.run(), verdict(APPROVE));

    // Round 2's builder still hears it fails; its verdict step hears it moved, not erroring.
    let item = format!(
        "- `{path}`: not run, as its file is gone from its directory, taken as moved into the project. \
         Check that the change holds it as a test that passes; if it does not, the proof's finding stands."
    );
    assert!(seen.borrow()[0].contains(&proofs_note(&path)));
    assert!(reviewed.borrow()[0].ends_with(&carried_note(&proj.path(), &[&item])), "{}", reviewed.borrow()[0]);

    // Round 3 neither reruns it nor names it.
    assert!(!seen.borrow()[1].contains("test_1.sh"), "{}", seen.borrow()[1]);
    assert!(!reviewed.borrow()[1].contains("test_1.sh"), "{}", reviewed.borrow()[1]);
    let rounds: Vec<u32> = runs(wf.state()).into_iter().map(|(round, ..)| round).collect();
    assert_eq!(rounds, [1, 2]);
}

#[test]
fn the_reviewers_own_proofs_heading_does_not_stop_the_run() {
    let proj = TempDir::new();
    let p = Proving {
        reviews: vec![(CHANGES_REQUESTED, vec![("test_1.sh", Exit::Status(1))]), (APPROVE, vec![])],
        review_end: "\n## Proofs\n\n1. test_1.sh\n",
        ..Proving::default()
    }
    .run_in(&proj);
    let mut wf = p.f.workflow(p.settings.clone());
    assert_eq!(wf.run(), verdict(APPROVE));
    let demonstrated: Vec<bool> = runs(wf.state()).into_iter().filter(|r| r.0 == 1).map(|r| r.3).collect();
    assert_eq!(demonstrated, [true]);
    // The orchestrator's own section follows the Reviewer's.
    let judged = review(&p.f, wf.state(), 1);
    assert!(judged.contains(&format!("## Proofs\n\n1. test_1.sh\n\n{PROOFS_HEADING}\n")), "{judged}");
}

/// The Workflow of a run in proj that has run no proof yet, to run one by hand.
fn unrun(proj: &TempDir) -> Proved {
    run_proofs(proj, vec![(CHANGES_REQUESTED, vec![]), (APPROVE, vec![])])
}

#[test]
fn a_proof_that_runs_too_long_is_stopped_with_what_it_started() {
    let proj = TempDir::new();
    let p = unrun(&proj);
    let mut wf = p.f.workflow(p.settings.clone());
    wf.proof_timeout = 1;
    let dir = wf.state().proofs_dir(1);
    std::fs::create_dir_all(&dir).unwrap();
    let leaked = proj.join("leaked");
    std::fs::write(format!("{dir}/test_1.sh"), format!("(sleep 3; echo leaked > {leaked}) &\nsleep 30\n")).unwrap();
    assert_eq!(wf.run_proof(COMMAND, 1, "test_1.sh"), Ok(ran(false, "it errors, running out of its 1 s")));
    std::thread::sleep(std::time::Duration::from_secs(4));
    assert!(!std::path::Path::new(&leaked).exists());
}

#[test]
fn a_proof_runs_from_a_copy_of_its_directory_in_the_checkout_which_goes_after_it() {
    let proj = TempDir::new();
    let p = unrun(&proj);
    let wf = p.f.workflow(p.settings.clone());
    let dir = wf.state().proofs_dir(1);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/data.txt"), "beside the proof\n").unwrap();
    // Reads the file beside it, and leaves a directory it cannot be removed from as it is.
    std::fs::write(
        format!("{dir}/test_1.sh"),
        "here=$(dirname \"$0\"); echo \"$0\"; cat \"$here/data.txt\"; mkdir \"$here/locked\"; \
         touch \"$here/locked/f\"; chmod 555 \"$here/locked\"; exit 1\n",
    )
    .unwrap();
    let copies = format!("{}/{PROOF_COPIES_DIR}", proj.path());
    assert_eq!(
        wf.run_proof(COMMAND, 1, "test_1.sh"),
        Ok(ran(true, format!("it fails:\n{copies}/1/test_1.sh\nbeside the proof")))
    );
    assert!(!std::path::Path::new(&copies).exists());
    let mut listed: Vec<String> =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    listed.sort();
    assert_eq!(listed, ["data.txt", "test_1.sh"]);
}

#[test]
fn a_proof_whose_file_or_directory_is_gone_is_moved_and_not_run() {
    let proj = TempDir::new();
    let p = unrun(&proj);
    let wf = p.f.workflow(p.settings.clone());
    let dir = wf.state().proofs_dir(1);
    // The proof is gone from a directory that stays, as when the Builder moved it into the project; then the
    // directory goes too. A command that exits 1 for a missing file would make either look demonstrated.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/test_2.sh"), "").unwrap();
    let did_not_run = || {
        let outcome = wf.run_proof("test -f {proofs} || exit 1", 1, "test_1.sh").unwrap();
        assert_eq!(
            outcome,
            ProofOutcome { demonstrated: false, said: "it did not run: its file is gone".into(), moved: true }
        );
        assert!(!std::path::Path::new(&format!("{}/{PROOF_COPIES_DIR}", proj.path())).exists());
    };
    did_not_run();
    std::fs::remove_dir_all(&dir).unwrap();
    did_not_run();
}

#[test]
fn an_interrupted_proof_is_no_outcome() {
    // A Ctrl-C stops the run before a proof's outcome is recorded, and starts no proof once raised.
    let proj = TempDir::new();
    let p = unrun(&proj);
    let wf = p.f.workflow(p.settings.clone());
    let dir = wf.state().proofs_dir(1);
    let ran = proj.join("ran");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/test_1.sh"), format!(": > {ran}\nexit 1\n")).unwrap();
    p.f.interrupt.raise();
    assert_eq!(wf.run_proof(COMMAND, 1, "test_1.sh"), Err(Stopped::Interrupted));
    assert!(!std::path::Path::new(&ran).exists(), "the proof ran");
    assert!(!std::path::Path::new(&format!("{}/{PROOF_COPIES_DIR}", proj.path())).exists());
}

#[test]
fn a_ctrl_c_while_a_proof_runs_stops_it_with_what_it_started() {
    // The proof runs under GNU timeout, which leads the process group ProcessHost started,
    // so the group the Ctrl-C stops holds the proof and what it started; and the run records no outcome of it.
    let proj = TempDir::new();
    let (pid, background) = (proj.join("pid"), proj.join("background"));
    let p = run_proofs(&proj, vec![(CHANGES_REQUESTED, vec![]), (APPROVE, vec![])]);
    let dir = p.f.state.proofs_dir(1);
    std::fs::create_dir_all(&dir).unwrap();
    let proof = format!("sleep 600 & echo $! > '{background}'\necho $$ > '{pid}'\nwait\n");
    std::fs::write(format!("{dir}/test_1.sh"), proof).unwrap();
    let raising = raise_once_written(&pid, &p.f.interrupt);
    let started = std::time::Instant::now();
    assert_eq!(p.f.workflow(p.settings.clone()).run(), Err(Stopped::Interrupted));
    raising.join().unwrap();
    // Caught, so that the release's commands ran.
    assert!(!p.f.interrupt.is_raised());
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
    assert!(ended(&pid), "the proof outlived the Ctrl-C");
    assert!(ended(&background), "what the proof started outlived the Ctrl-C");
    // The proof's copies are removed even so.
    assert!(!std::path::Path::new(&format!("{}/{PROOF_COPIES_DIR}", proj.path())).exists());
    let saved = RunState::from_saved(&p.f.saved()).unwrap();
    assert_eq!((saved.error.as_deref(), saved.phase.as_str(), saved.proofs.len()), (Some("interrupted"), "review", 0));
}

// -- A proof in a worktree run -------------------------------------------------------------------------------------

/// The repository's Host, but for the secret scans, which find nothing, and for what it asks of GitHub, where
/// any origin is https://github.com/o/r, its pull request 1 is opened, and each reply to a thread is reply-1. A pull
/// request watched is open at origin's BRANCH, its check build failed, with no unresolved review thread.
pub(super) struct Unscanned<'h>(pub &'h dyn Host);

impl Host for Unscanned<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(
        &self,
        argv: &[&str],
        stdin: Option<&[u8]>,
        timeout: u64,
    ) -> Result<crate::host::Exec, crate::host::ExecError> {
        self.0.exec(argv, stdin, timeout)
    }

    fn refuse_leaks(
        &self,
        _cwd: &str,
        _commit: &str,
        _base: &str,
        _: Scanned<'_>,
        _report_path: &str,
    ) -> Result<(), PushError> {
        Ok(())
    }

    fn check_gitleaks(&self, _: &str) -> Result<(), crate::error::OrchestratorError> {
        Ok(())
    }

    fn scan_text(
        &self,
        _cwd: &str,
        _text: &str,
        _base: &str,
        _report_path: &str,
    ) -> Result<Vec<crate::quality::Leak>, crate::error::OrchestratorError> {
        Ok(vec![])
    }

    fn github_repository(&self, _origin_url: &str) -> Result<Option<String>, crate::host::GhError> {
        Ok(Some("https://github.com/o/r".to_string()))
    }

    fn create_pr(
        &self,
        _cwd: &str,
        _base: &str,
        _head: &str,
        _title: &str,
        _body: &str,
        _draft: bool,
    ) -> Result<String, crate::error::OrchestratorError> {
        Ok("https://github.com/o/r/pull/1".to_string())
    }

    fn watched_pr(&self, cwd: &str, _url: &str) -> Result<crate::host::WatchedPr, crate::host::GhError> {
        let head = self.0.remote_branch_commit(cwd, super::pull_request::BRANCH).unwrap().expect("a pushed branch");
        let build = crate::host::Check { name: "build".into(), outcome: crate::host::CheckOutcome::Failed, url: None };
        Ok(crate::host::WatchedPr::Open { head, conflicting: None, checks: vec![build] })
    }

    fn review_threads(
        &self,
        _cwd: &str,
        _url: &str,
        _bots: &[String],
    ) -> Result<Vec<crate::host::ReviewThread>, crate::host::GhError> {
        Ok(vec![])
    }

    /// Gives the reply's first line as its id, so that WatchFix::replies tells what was posted.
    fn reply_to_thread(
        &self,
        _cwd: &str,
        _url: &str,
        _thread: &str,
        body: &str,
    ) -> Result<String, crate::host::GhError> {
        Ok(body.lines().next().unwrap_or_default().to_string())
    }
}

/// The branch of in_a_worktree's run.
const BRANCH: &str = "orchestrator/a1b2c3-rate";

/// Call body with the Workflow of a quick run of state, put in review in round 1, on host, and with what the run told
/// the human; interrupt is the run's Ctrl-C. The run ends in a pull request when state says so.
pub(super) fn proving_on(
    host: &dyn Host,
    interrupt: &Interrupt,
    state: RunState,
    body: impl FnOnce(&mut crate::workflow::Workflow, &Told),
) {
    reviewing_on(host, interrupt, &proving(), state, body);
}

/// proving_on for a run of pipeline, which has a review.
pub(super) fn reviewing_on(
    host: &dyn Host,
    interrupt: &Interrupt,
    pipeline: &Pipeline,
    state: RunState,
    body: impl FnOnce(&mut crate::workflow::Workflow, &Told),
) {
    playing_on(host, interrupt, pipeline, state, vec![], body);
}

/// reviewing_on, with the roles' turns played by script.
pub(super) fn playing_on(
    host: &dyn Host,
    interrupt: &Interrupt,
    pipeline: &Pipeline,
    mut state: RunState,
    script: Script,
    body: impl FnOnce(&mut crate::workflow::Workflow, &Told),
) {
    (state.phase, state.round, state.workflow) = ("review".into(), 1, pipeline.name().into());
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), script);
    let (clock, told) = (FakeClock::default(), Told::default());
    let with = Collaborators {
        host,
        agents: &herdr,
        clocks: &clock,
        human: &told,
        interrupt,
        machine: crate::runs::ThisMachine::new("here", &crate::runs::pid_alive, &|_| None),
        indexes: &crate::package_index::PackageIndexes::with_pypi(crate::pypi::fake::FakePyPI::from_json(
            Default::default(),
        )),
    };
    let settings = RunSettings { pull_request: state.pull_request, ..settings(pipeline, 3) };
    let mut wf = crate::workflow::Workflow::new(with, state, settings).unwrap();
    body(&mut wf, &told);
}

/// A run in_a_worktree hands its body, besides its Workflow.
struct InAWorktree<'a> {
    /// The checkout.
    repo: &'a Repo,
    /// The run's worktree.
    path: &'a str,
    told: &'a Told,
    /// The run's Ctrl-C, which stops repo's host's commands.
    interrupt: &'a Interrupt,
}

/// Call body with the Workflow of a quick run, in review in round 1 with changes requested, whose worktree holds the
/// change: limiter.sh reads `RATE=change` there and `RATE=base` in the checkout, whose origin has its main. The run has
/// claimed the checkout, as a run's start does.
fn in_a_worktree(body: impl FnOnce(&mut crate::workflow::Workflow, &InAWorktree)) {
    let interrupt = Interrupt::new();
    let repo = Repo::with_host(&[("limiter.sh", "RATE=base\n")], ProcessHost::local(&interrupt));
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
    repo.git(&["remote", "add", "origin", &origin]);
    repo.git(&["fetch", "--quiet", "origin"]);
    let worktree = format!("{}/{}/a1b2c3", repo.path, crate::constants::WORKTREES_DIR);
    repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &worktree, "main"]);
    std::fs::write(format!("{worktree}/limiter.sh"), "RATE=change\n").unwrap();

    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.base_branch, state.branch) = (repo.base.clone(), Some("main".into()), Some(BRANCH.into()));
    (state.pull_request, state.worktree) = (true, Some(worktree.clone()));
    state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    state.verdict = Some(crate::constants::CHANGES_REQUESTED.into());
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, told| {
        wf.claim().unwrap();
        body(wf, &InAWorktree { repo: &repo, path: &worktree, told, interrupt: &interrupt });
    });
}

/// Call body with the Workflow of a quick --no-pr run in proj itself, in review in round 1, with what it told the
/// human.
fn in_place(proj: &TempDir, body: impl FnOnce(&mut crate::workflow::Workflow, &Told)) {
    let interrupt = Interrupt::new();
    let mut state = RunState::new(RUN_ID, TASK, &proj.path());
    state.pull_request = false;
    proving_on(&ProcessHost::local(&interrupt), &interrupt, state, body);
}

/// Write the proof test_1_rate.sh, whose text is script, for wf's round 1.
fn write_script(wf: &crate::workflow::Workflow, script: &str) {
    let dir = wf.state().proofs_dir(1);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/test_1_rate.sh"), script).unwrap();
}

/// The paths BRANCH's commit holds, and its limiter.sh.
fn committed(repo: &Repo) -> (Vec<String>, String) {
    let paths = repo.git(&["ls-tree", "-r", "--name-only", BRANCH]);
    (paths.split_whitespace().map(String::from).collect(), repo.git(&["show", &format!("{BRANCH}:limiter.sh")]))
}

#[test]
fn a_proof_runs_on_the_worktrees_code_and_the_commit_holds_no_copy_of_it() {
    // The checkout and the run's worktree differ in the code the proof reads, and the proof finds that code where
    // git finds the repository it lies in: a proof that ran in the checkout's run directory would read the checkout's.
    in_a_worktree(|wf, run| {
        let (repo, worktree) = (run.repo, run.path);
        // Writes beside itself too, which only the copy's directory may hold.
        let dir = wf.state().proofs_dir(1);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            format!("{dir}/test_1_rate.sh"),
            "here=$(dirname \"$0\"); : > \"$here/beside.txt\"\ntop=$(git -C \"$here\" rev-parse --show-toplevel) || exit 2\n\
             . \"$top/limiter.sh\"; echo \"$top/limiter.sh\"; echo \"RATE is $RATE\"; [ \"$RATE\" = base ] || exit 1\n",
        )
        .unwrap();
        let copies = format!("{worktree}/{PROOF_COPIES_DIR}");
        std::fs::create_dir_all(format!("{copies}/1")).unwrap();
        std::fs::write(format!("{copies}/1/test_9_old.sh"), "").unwrap();

        let ProofOutcome { demonstrated: failed, said, .. } = wf.run_proof(COMMAND, 1, "test_1_rate.sh").unwrap();

        assert!(failed, "{said}");
        let physical = std::fs::canonicalize(worktree).unwrap();
        assert!(said.contains(&format!("\n{}/limiter.sh\nRATE is change", physical.display())), "{said}");
        assert!(!std::path::Path::new(&copies).exists());
        assert_eq!(repo.host.read(&format!("{worktree}/.octoflow-ai/.gitignore")).unwrap().as_deref(), Some("*\n"));
        let listed: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert_eq!(listed, ["test_1_rate.sh"]);
        assert_eq!(repo.host.git(worktree, &["status", "--porcelain"]).unwrap(), " M limiter.sh\n");

        wf.publish().unwrap();
        assert_eq!(committed(repo), (vec!["limiter.sh".to_string()], "RATE=change\n".to_string()));
    });
}

#[test]
fn what_a_proof_writes_in_the_tree_is_undone_and_stays_out_of_the_commit() {
    // A file it adds at the tree's top and in a new directory, as a coverage file or a __pycache__ is, and a tracked
    // file it edits.
    in_a_worktree(|wf, run| {
        write_script(wf, ": > stray.txt; mkdir -p out && : > out/report.txt; echo RATE=proof > limiter.sh; exit 1\n");

        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(true, "it fails")));

        assert_eq!(run.repo.host.git(run.path, &["status", "--porcelain"]).unwrap(), " M limiter.sh\n");
        assert_eq!(std::fs::read_to_string(format!("{}/limiter.sh", run.path)).unwrap(), "RATE=change\n");
        wf.publish().unwrap();
        assert_eq!(committed(run.repo), (vec!["limiter.sh".to_string()], "RATE=change\n".to_string()));
        // No human edits a run's worktree, so what was put back there is not told.
        assert!(!run.told.lines().iter().any(|l| l.starts_with("a proof's run changed")), "{:?}", run.told.lines());
    });
}

#[test]
fn what_a_proof_that_errors_writes_is_undone() {
    in_a_worktree(|wf, run| {
        write_script(wf, ": > stray.txt; exit 2\n");
        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(false, "it errors, with exit status 2")));
        assert_eq!(run.repo.host.git(run.path, &["status", "--porcelain"]).unwrap(), " M limiter.sh\n");
    });
}

#[test]
fn an_in_place_run_names_each_file_a_proof_changed_with_the_way_back() {
    // The proof's edit, file and deletion stand for a human's, saved in the checkout while the proof ran: nothing tells
    // the two apart, so all are put back, and the log names each with the command that brings them back.
    let interrupt = Interrupt::new();
    let repo = Repo::with_host(&[("limiter.sh", "RATE=base\n"), ("gone.sh", "x\n")], ProcessHost::local(&interrupt));
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.pull_request) = (repo.base.clone(), false);
    proving_on(&repo.host, &interrupt, state, |wf, told| {
        write_script(wf, "echo RATE=proof > limiter.sh; : > stray.txt; rm gone.sh; exit 1\n");

        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(true, "it fails")));

        assert_eq!(repo.host.git(&repo.path, &["status", "--porcelain"]).unwrap(), "");
        let lines = told.lines();
        let named = format!("{0}/gone.sh, {0}/limiter.sh, {0}/stray.txt; to have them as the proof left them, a nested repository's files aside: ", repo.path);
        let warned: Vec<&String> = lines.iter().filter(|l| l.starts_with("a proof's run changed files, ")).collect();
        let [warning] = warned[..] else { panic!("{lines:?}") };
        let (_, undo) = warning.split_once(&named).unwrap_or_else(|| panic!("{warning}"));
        repo.host.check(&["sh", "-c", undo], None, crate::host::DEFAULT_TIMEOUT).unwrap();
        let file = |name: &str| std::fs::read_to_string(format!("{}/{name}", repo.path)).ok();
        assert_eq!(
            (file("limiter.sh"), file("stray.txt"), file("gone.sh")),
            (Some("RATE=proof\n".into()), Some(String::new()), None)
        );
    });
}

#[test]
fn what_an_interrupted_proof_writes_is_undone() {
    in_a_worktree(|wf, run| {
        let pid = format!("{}/pid", run.repo.outside);
        write_script(wf, &format!(": > stray.txt; echo $$ > '{pid}'; sleep 600\n"));
        let raising = raise_once_written(&pid, run.interrupt);
        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Err(Stopped::Interrupted));
        raising.join().unwrap();
        // The host's commands stay interrupted; git runs on another.
        let git = ProcessHost::local(&Interrupt::new());
        assert_eq!(git.git(run.path, &["status", "--porcelain"]).unwrap(), " M limiter.sh\n");
    });
}

#[test]
fn a_proof_whose_writes_cannot_be_undone_did_not_run_cleanly() {
    // It fails, but adds a nested repository without a commit, which git add -A refuses.
    in_a_worktree(|wf, run| {
        write_script(wf, "git init --quiet fixture; exit 1\n");

        let ProofOutcome { demonstrated: failed, said, .. } = wf.run_proof(COMMAND, 1, "test_1_rate.sh").unwrap();

        assert!(!failed);
        assert!(said.starts_with("it did not run cleanly: ") && said.contains("fixture"), "{said}");
        assert!(
            run.told.lines().iter().any(|l| l.starts_with("could not undo what a proof wrote in ")),
            "{:?}",
            run.told.lines()
        );
    });
}

#[test]
fn a_tree_that_cannot_be_snapshotted_is_left_to_the_proof() {
    // A nested repository without a commit, which git add -A refuses, was there before the proof.
    in_a_worktree(|wf, run| {
        run.repo.git(&["init", "--quiet", &format!("{}/fixture", run.path)]);
        write_script(wf, ": > stray.txt; exit 1\n");

        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(true, "it fails")));

        assert!(std::path::Path::new(&format!("{}/stray.txt", run.path)).exists());
        assert!(run.told.lines().iter().any(|l| l.starts_with("cannot snapshot ")), "{:?}", run.told.lines());
    });
}

#[test]
fn what_a_proof_writes_in_a_repository_without_a_commit_is_undone() {
    let proj = TempDir::new();
    ProcessHost::local(&Interrupt::new()).git(&proj.path(), &["init", "--quiet"]).unwrap();
    std::fs::write(proj.join("mine.txt"), "mine\n").unwrap();
    in_place(&proj, |wf, told| {
        write_script(wf, "echo edited > mine.txt; : > stray.txt; exit 1\n");
        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(true, "it fails")));
        assert_eq!(std::fs::read_to_string(proj.join("mine.txt")).unwrap(), "mine\n");
        assert!(!std::path::Path::new(&proj.join("stray.txt")).exists());
        let [warning] = &told.lines()[..] else { panic!("{:?}", told.lines()) };
        assert!(warning.contains(&format!(": {0}/mine.txt, {0}/stray.txt; ", proj.path())), "{warning}");
    });
}

#[test]
fn a_proof_outside_git_runs_and_nothing_is_put_back() {
    let proj = TempDir::new();
    in_place(&proj, |wf, told| {
        write_script(wf, ": > stray.txt; exit 1\n");
        assert_eq!(wf.run_proof(COMMAND, 1, "test_1_rate.sh"), Ok(ran(true, "it fails")));
        assert!(std::path::Path::new(&proj.join("stray.txt")).exists());
        assert_eq!(told.lines(), Vec::<String>::new());
    });
}

#[test]
fn a_carried_proof_runs_again_after_the_rounds_last_quality_round_and_before_the_review() {
    // Round 2's first quality round fails, so its last is the one after the Builder's fix.
    let proj = TempDir::new();
    let dir = proj.path();
    let log = format!("{dir}/events.log");
    let event = {
        let log = log.clone();
        move |line: String| {
            use std::io::Write;
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap();
            writeln!(file, "{line}").unwrap();
        }
    };
    let logged = |name: &'static str, mut turn: Turn| -> Turn {
        let event = event.clone();
        Box::new(move |prompt, state, host| {
            event(format!("{name} {}", state.round));
            turn(prompt, state, host)
        })
    };
    let mut review_1 = review_turn(1, CHANGES_REQUESTED);
    let proof_log = log.clone();
    let review_with_proof: Turn = Box::new(move |prompt, state, host| {
        std::fs::create_dir_all(state.proofs_dir(1)).unwrap();
        std::fs::write(format!("{}/test_1.sh", state.proofs_dir(1)), format!("echo proof >> '{proof_log}'\nexit 1\n"))
            .unwrap();
        review_1(prompt, state, host)
    });
    let pipeline = replaced(&DEFAULT_WORKFLOW, |s| s.proof_command = Some(COMMAND.into())).unwrap();
    let mut state = RunState::new(RUN_ID, TASK, &dir);
    (state.phase, state.workflow) = ("build".into(), pipeline.name().to_string());
    let host = Rc::new(FakeHost::default());
    // git ignores the scratch project's .octoflow-ai, as FakeHost has it ignore /proj's, for the gate's clean-tree
    // check; and a quality round is logged as the local gate checks its snapshot out, in gate-<n>-<q>/job-1/tree.
    let (weak, orchestrator_dir, judged) = (Rc::downgrade(&host), format!("{dir}/.octoflow-ai/"), event.clone());
    host.state().before_git = Some(Box::new(move |_, args| {
        if let Some(host) = weak.upgrade() {
            host.state().changed.retain(|p| !p.starts_with(&orchestrator_dir));
        }
        if let ["worktree", "add", "--detach", tree, _] = args {
            let round =
                tree.rsplit_once("/gate-").map_or("", |(_, nq)| nq).trim_end_matches("/job-1/tree").replace('-', " ");
            judged(format!("quality round {round}"));
        }
    }));
    let f = Fixture::on(
        host,
        state,
        vec![
            (
                "build",
                vec![
                    logged("build", build_turn(1)),
                    logged("build", build_turn(2)),
                    logged("quality fix", fix_turn(2, 1)),
                ],
            ),
            ("review", vec![logged("review", review_with_proof), logged("review", review_turn(2, APPROVE))]),
        ],
    )
    .gated();
    f.run_processes();
    f.judging(vec![green(), red(), green()]);

    let mut wf = f.workflow(settings(&pipeline, 3));
    assert_eq!(wf.run(), verdict(APPROVE));
    let events = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        events.lines().collect::<Vec<_>>(),
        [
            "build 1",
            "quality round 1 1",
            "review 1",
            "proof",
            "build 2",
            "quality round 2 1",
            "quality fix 2",
            "quality round 2 2",
            "proof",
            "review 2"
        ]
    );
    let proofs: Vec<(u32, u32, bool)> =
        wf.state().proofs.iter().map(|p| (p.round, p.written, p.demonstrated)).collect();
    assert_eq!(proofs, [(1, 1, true), (2, 1, true)]);
}
