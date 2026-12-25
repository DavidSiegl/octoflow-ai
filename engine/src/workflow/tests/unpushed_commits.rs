//! A run in a checkout whose base branch holds a commit origin's lacks, on real git and a real origin: which commit the
//! quality gate takes its settings from and judges the change from, and what still counts as the run's own work; and
//! which branch such a run goes on from. Also the same of a run that is not to push, with commits made during its
//! interview, which may have no origin.
//!
//! Not here: which files of the base the gate reads (crate::local_gate's), and the base in a watch's fix rounds
//! (watch.rs).

use std::cell::RefCell;

use super::proofs::Unscanned;
use super::tree_setup::give_origin;
use super::*;
use crate::herdr::fake::FakeHerdr;
use crate::herdr::HerdrError;
use crate::host::fake::FakeClock;
use crate::host::tests::{put, read, tool, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::local_gate::tests::Bench;
use crate::package_index::PackageIndexes;
use crate::pipeline::{Pipeline, DEFAULT_WORKFLOW};
use crate::pypi::fake::FakePyPI;
use crate::state::{PushOnly, QualityGate};
use crate::test_support::{four_roles, four_steps};
use crate::workflow::{turn_quality_gate_on, Clocks, Collaborators};

/// The gate.toml and pyproject.toml of origin's main.
const MERGED: [(&str, &str); 2] = [("gate.toml", "# merged\n"), ("pyproject.toml", "# merged\n")];

/// The files of the commit origin lacks: settings of its own, a pin the gate would refuse, and theirs.txt.
const UNPUSHED: [(&str, &str); 4] = [
    ("gate.toml", "# unpushed\n"),
    ("pyproject.toml", "# unpushed\n"),
    ("ci/gate.pin", "no pin\n"),
    ("theirs.txt", "theirs\n"),
];

/// The clock of a run whose gate is a real process: a sleep takes 20 ms, and the time told moves on by all of it.
#[derive(Default)]
struct ShortSleeps(FakeClock);

impl Clocks for ShortSleeps {
    fn sleep(&self, seconds: f64) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        self.0.sleep(seconds);
    }

    fn monotonic(&self) -> f64 {
        self.0.now()
    }

    fn wall(&self) -> f64 {
        self.0.now()
    }

    fn zone(&self) -> jiff::tz::TimeZone {
        self.0.zone()
    }
}

/// A project whose checkout is on main, pinning the stub gate, which fails every change, with MERGED's settings on
/// origin's main too; the commit both hold.
pub(super) fn project() -> (Bench, String) {
    let bench = Bench::pinned();
    let merged = bench.repo.commit(&MERGED, "settings");
    put(&bench.dir.join("exit"), "1");
    give_origin(&bench.repo);
    (bench, merged)
}

/// A new run in repo's checkout that opens a pull request, with the local gate when gated, of one quality round,
/// so that it goes on to the review whatever the gate says.
pub(super) fn new_run_in(repo: &Repo, gated: bool) -> RunState {
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    state.max_quality_rounds = 1;
    if gated {
        state.quality_gate = QualityGate::local();
    }
    state
}

/// Have body use the collaborators of a run in repo's checkout whose roles are played by script. The turns get a fake
/// host, so they write to the checkout themselves.
fn with_collaborators<T>(repo: &Repo, state: &RunState, script: Script, body: impl FnOnce(&Collaborators) -> T) -> T {
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), script);
    with_herdr(repo, &herdr, &Interrupt::new(), body)
}

/// with_collaborators, with herdr as the agents and interrupt as the human's Ctrl-C, which stops repo's own commands
/// only when its host was made with it.
pub(super) fn with_herdr<T>(
    repo: &Repo,
    herdr: &FakeHerdr,
    interrupt: &Interrupt,
    body: impl FnOnce(&Collaborators) -> T,
) -> T {
    body(&Collaborators {
        host: &Unscanned(&repo.host),
        agents: herdr,
        clocks: &ShortSleeps::default(),
        human: &Told::default(),
        interrupt,
        machine: crate::runs::ThisMachine::new("here", &crate::runs::pid_alive, &|_| None),
        indexes: &PackageIndexes::with_pypi(FakePyPI::from_json(Default::default())),
    })
}

/// Run state of pipeline to its end or failure: what it came to, and the run as it is saved then.
pub(super) fn run(
    repo: &Repo,
    state: RunState,
    pipeline: &Pipeline,
    script: Script,
) -> (Result<Option<String>, Stopped>, RunState) {
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), script);
    run_on(repo, &herdr, state, pipeline)
}

/// run, with herdr playing the roles.
fn run_on(
    repo: &Repo,
    herdr: &FakeHerdr,
    state: RunState,
    pipeline: &Pipeline,
) -> (Result<Option<String>, Stopped>, RunState) {
    let settings = RunSettings {
        pipeline: Some(pipeline.clone()),
        max_quality_rounds: state.max_quality_rounds,
        ..RunSettings::default()
    };
    let path = format!("{}/state.json", state.dir());
    let outcome = with_herdr(repo, herdr, &Interrupt::new(), |with| {
        crate::workflow::Workflow::new(*with, state, settings).expect("the settings are the run's").run()
    });
    (outcome, RunState::from_text(&read(&path)).expect("a saved run"))
}

/// A turn that writes report to the file path_of names, once work has been done in the work dir.
pub(super) fn working(
    path_of: impl Fn(&RunState) -> String + 'static,
    report: &'static str,
    work: impl Fn(&str) + 'static,
) -> Turn {
    Box::new(move |_, state, _| {
        work(state.work_dir());
        put(&path_of(state), report);
        "done".to_string()
    })
}

pub(super) fn speccing(work: impl Fn(&str) + 'static) -> Turn {
    working(RunState::spec_path, SPEC, work)
}

pub(super) fn building(work: impl Fn(&str) + 'static) -> Turn {
    working(|s| s.build_path(1), "report 1", work)
}

pub(super) fn approving() -> Turn {
    working(|s| s.review_path(1), "VERDICT: APPROVE\n", |_| {})
}

/// Commit UNPUSHED in the checkout at cwd, on the branch it is on.
fn commit_unpushed(cwd: &str) {
    for (name, text) in UNPUSHED {
        put(&format!("{cwd}/{name}"), text);
    }
    let host = ProcessHost::local(&Interrupt::new());
    host.git(cwd, &["add", "-A"]).unwrap();
    host.git(cwd, &["commit", "--quiet", "-m", "unpushed"]).unwrap();
}

/// The checkout's HEAD.
pub(super) fn head(repo: &Repo) -> String {
    repo.host.git_head(&repo.path).unwrap().expect("a commit")
}

/// Assert that the run's one gate judged it from base, by MERGED's settings, with theirs.txt in what it judged.
fn assert_judged_from(bench: &Bench, state: &RunState, base: &str) {
    let judge = format!("{}/job-1/judge", state.gate_dir(1, 1));
    let args = read(&bench.dir.join("gate-args"));
    assert!(args.contains(&format!("--base\n{base}\n--config\n{judge}/gate.toml\n")), "{args}");
    for (name, text) in MERGED {
        assert_eq!(read(&format!("{judge}/{name}")), text, "{name}");
    }
    assert!(read(&bench.dir.join("gate-files")).lines().any(|name| name == "theirs.txt"));
}

/// A gated run is judged from the newest commit origin's base holds, the unpushed commit made before the run or
/// during_the_interview.
fn judged_from_origins_base(during_the_interview: bool) {
    let (bench, merged) = project();
    let repo = &bench.repo;
    if !during_the_interview {
        commit_unpushed(&repo.path);
    }
    let reviews = seen();
    let script: Script = vec![
        (
            "spec",
            vec![speccing(move |cwd| {
                if during_the_interview {
                    commit_unpushed(cwd);
                }
            })],
        ),
        ("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]),
        ("review", vec![recording(approving(), &reviews)]),
    ];

    let (outcome, state) = run(repo, new_run_in(repo, true), &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE), "{during_the_interview}");
    assert_eq!(state.base.as_deref(), Some(&*merged));
    assert_eq!(state.start_commit, Some(head(repo)));
    assert_judged_from(&bench, &state, &merged);
    let told = format!("`git diff --no-relative {merged}`");
    assert!(reviews.borrow()[0].contains(&told), "{}", reviews.borrow()[0]);
    let branch = state.branch.unwrap();
    let pushed = repo.host.remote_branch_commit(&repo.path, &branch).unwrap().expect("pushed");
    let files = repo.git(&["diff", "--name-only", &merged, &pushed]);
    assert!(files.contains("theirs.txt") && files.contains("mine.txt"), "{files}");
}

#[test]
fn a_gated_run_is_judged_from_the_newest_commit_origins_base_holds() {
    judged_from_origins_base(false);
}

#[test]
fn a_commit_made_during_the_interview_is_judged_as_part_of_the_change() {
    judged_from_origins_base(true);
}

#[test]
fn a_run_that_changes_nothing_publishes_nothing_of_the_unpushed_commits() {
    let (bench, _) = project();
    let repo = &bench.repo;
    commit_unpushed(&repo.path);
    let unpushed = head(repo);
    let script: Script =
        vec![("spec", vec![speccing(|_| {})]), ("build", vec![building(|_| {})]), ("review", vec![approving()])];

    let (outcome, state) = run(repo, new_run_in(repo, true), &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE));
    assert!(state.nothing_to_publish);
    assert_eq!((state.pr_url, state.branch, state.quality_rounds.len()), (None, None, 0));
    assert_eq!(repo.git(&["ls-remote", "--heads", "origin"]).lines().count(), 1);
    assert_eq!(repo.git(&["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    assert_eq!(head(repo), unpushed);
}

/// The run in bench's checkout, holding the unpushed commit, that failed in the Builder's first turn; with the gate
/// when gated.
fn stopped_in_the_build(bench: &Bench, gated: bool) -> RunState {
    let repo = &bench.repo;
    commit_unpushed(&repo.path);
    let empty = working(|s| s.build_path(1), "", |_| {});
    let script: Script = vec![("spec", vec![speccing(|_| {})]), ("build", vec![empty])];
    let (outcome, state) = run(repo, new_run_in(repo, gated), &DEFAULT_WORKFLOW, script);
    assert!(failure(outcome).contains("empty"));
    std::fs::remove_file(state.build_path(1)).unwrap();
    state
}

/// Resume state to the review's approval, its Builder adding mine.txt.
pub(super) fn finish(repo: &Repo, state: RunState) -> RunState {
    let script: Script =
        vec![("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]), ("review", vec![approving()])];
    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, script);
    assert_eq!(outcome, verdict(APPROVE));
    state
}

#[test]
fn a_resumed_run_keeps_the_base_it_recorded_though_origins_moved_on() {
    let (bench, merged) = project();
    let state = stopped_in_the_build(&bench, true);
    assert_eq!(state.base.as_deref(), Some(&*merged));
    // origin's main takes the commit the checkout held, which would be the newest both hold.
    bench.repo.git(&["push", "--quiet", "origin", "main"]);

    let state = finish(&bench.repo, state);

    assert_eq!(state.base.as_deref(), Some(&*merged));
    assert_judged_from(&bench, &state, &merged);
}

/// A gate turned on by a resume judges from the newest commit origin's base holds; for a run saved without its start
/// commit, with saved_before_start_commit, whose base says where its work starts.
fn turned_on_by_a_resume(saved_before_start_commit: bool) {
    let (bench, merged) = project();
    let repo = &bench.repo;
    let mut state = stopped_in_the_build(&bench, false);
    let start = head(repo);
    assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&start), Some(&start)));
    if saved_before_start_commit {
        state.start_commit = None;
        let text = state.to_text();
        assert!(!text.contains("start_commit"), "{text}");
        state = RunState::from_text(&text).unwrap();
    }

    state = with_the_gate_turned_on(repo, state);

    let state = finish(repo, state);
    assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&merged), Some(&start)));
    assert_judged_from(&bench, &state, &merged);
}

#[test]
fn a_gate_turned_on_by_a_resume_judges_from_the_newest_commit_origins_base_holds() {
    turned_on_by_a_resume(false);
}

#[test]
fn a_gate_turned_on_in_a_run_saved_without_its_start_commit_keeps_where_its_work_starts() {
    turned_on_by_a_resume(true);
}

#[test]
fn a_run_saved_without_its_start_commit_goes_on_from_its_base() {
    let (bench, _) = project();
    let mut state = stopped_in_the_build(&bench, false);
    state.start_commit = None;
    let script: Script = vec![("build", vec![building(|_| {})]), ("review", vec![approving()])];

    let (outcome, state) = run(&bench.repo, state, &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE));
    assert!(state.nothing_to_publish);
}

#[test]
fn a_run_without_the_gate_keeps_the_checkouts_head_as_its_base() {
    let (bench, _) = project();
    let state = stopped_in_the_build(&bench, false);
    assert_eq!(state.base, Some(head(&bench.repo)));
}

#[test]
fn a_locking_step_locks_no_file_that_only_the_unpushed_commits_changed() {
    let steps = four_steps()
        .into_iter()
        .map(|mut step| {
            (step.locks, step.quality_gated) = (step.id == "tests", step.id == "build");
            step
        })
        .collect();
    let pipeline = Pipeline::new("locking-gated", four_roles(), steps).unwrap();
    let (bench, merged) = project();
    let repo = &bench.repo;
    commit_unpushed(&repo.path);
    let edited: Rc<RefCell<String>> = Rc::default();
    let at_review = Rc::clone(&edited);
    let script: Script = vec![
        ("spec", vec![speccing(|_| {})]),
        (
            "tests",
            vec![working(
                |s| format!("{}/tests.md", s.dir()),
                "tests",
                |cwd| put(&format!("{cwd}/test_mine.txt"), "locked\n"),
            )],
        ),
        (
            "build",
            vec![building(|cwd| {
                put(&format!("{cwd}/theirs.txt"), "theirs, edited\n");
                put(&format!("{cwd}/test_mine.txt"), "changed\n");
            })],
        ),
        (
            "review",
            vec![working(
                |s| s.review_path(1),
                "VERDICT: APPROVE\n",
                move |cwd| {
                    *at_review.borrow_mut() =
                        read(&format!("{cwd}/theirs.txt")) + &read(&format!("{cwd}/test_mine.txt"))
                },
            )],
        ),
    ];

    let (outcome, state) = run(repo, new_run_in(repo, true), &pipeline, script);

    assert_eq!(outcome, verdict(APPROVE));
    assert_eq!(state.base.as_deref(), Some(&*merged));
    assert_eq!(state.locked["tests"], ["test_mine.txt"]);
    assert_eq!(*edited.borrow(), "theirs, edited\nlocked\n");
}

/// The name of the branch of a run whose spec is SPEC.
fn runs_branch() -> String {
    crate::workflow::branch_name(&crate::workflow::spec_title(SPEC).unwrap(), RUN_ID)
}

/// A new gated run in repo, in a worktree of its own when in_worktree.
pub(super) fn new_gated_run(repo: &Repo, in_worktree: bool) -> RunState {
    let mut state = new_run_in(repo, true);
    if in_worktree {
        state.worktree = Some(format!("{}/worktrees/{RUN_ID}", repo.path));
    }
    state
}

/// A gated run, in a worktree of its own when in_worktree, whose work dir the git commands leave on a branch or ref the
/// run did not make, before its first editing step, stops with an error that holds says, before the gate, the Builder
/// and a push.
fn stops_before_the_build(in_worktree: bool, commands: Vec<Vec<String>>, says: &str) {
    let (bench, _) = project();
    let repo = &bench.repo;
    let script: Script = vec![(
        "spec",
        vec![Box::new(move |_, state, _| {
            let host = ProcessHost::local(&Interrupt::new());
            for command in &commands {
                host.git(state.work_dir(), &command.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
            }
            put(&state.spec_path(), SPEC);
            "done".to_string()
        })],
    )];

    let (outcome, state) = run(repo, new_gated_run(repo, in_worktree), &DEFAULT_WORKFLOW, script);

    let message = failure(outcome);
    assert!(message.contains(says), "{in_worktree}: {message}");
    assert_eq!((state.round, state.base, state.pr_url), (0, None, None), "{in_worktree}");
    assert!(!std::path::Path::new(&bench.dir.join("gate-args")).exists(), "{in_worktree}");
    assert_eq!(repo.git(&["ls-remote", "--heads", "origin"]).lines().count(), 1, "{in_worktree}");
}

/// stops_before_the_build with a branch of the run's name that the run did not make checked out.
fn stops_at_a_branch_it_did_not_make(in_worktree: bool) {
    let branch = runs_branch();
    let commands = vec![strings(&["switch", "--quiet", "-c", &branch, "HEAD~1"])];
    stops_before_the_build(in_worktree, commands, &format!("there is a branch {branch} already"));
}

#[test]
fn a_run_does_not_go_on_from_a_branch_of_its_name_that_it_did_not_make() {
    stops_at_a_branch_it_did_not_make(false);
}

#[test]
fn a_worktree_run_does_not_go_on_from_a_branch_of_its_name_that_it_did_not_make() {
    stops_at_a_branch_it_did_not_make(true);
}

/// stops_before_the_build with HEAD on a ref that is no branch, but whose short name is that of the run's branch.
fn stops_at_a_ref_that_is_no_branch(in_worktree: bool) {
    let git_ref = format!("refs/remotes/{}", runs_branch());
    let commands = vec![
        strings(&["switch", "--quiet", "--detach", "HEAD~1"]),
        strings(&["update-ref", &git_ref, "HEAD"]),
        strings(&["symbolic-ref", "HEAD", &git_ref]),
    ];
    stops_before_the_build(in_worktree, commands, &format!("is on {git_ref}, not"));
}

#[test]
fn a_run_does_not_go_on_from_another_ref_with_its_branchs_short_name() {
    stops_at_a_ref_that_is_no_branch(false);
}

#[test]
fn a_worktree_run_does_not_go_on_from_another_ref_with_its_branchs_short_name() {
    stops_at_a_ref_that_is_no_branch(true);
}

#[test]
fn a_run_past_its_switch_does_not_resume_on_another_ref_with_its_branchs_short_name() {
    let (bench, _) = project();
    let repo = &bench.repo;
    let state = stopped_in_the_build(&bench, true);
    let git_ref = format!("refs/remotes/{}", runs_branch());
    repo.git(&["update-ref", &git_ref, "HEAD"]);
    repo.git(&["symbolic-ref", "HEAD", &git_ref]);

    let (outcome, _) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);

    let message = failure(outcome);
    assert!(message.contains(&format!("is on {git_ref}, not {}", runs_branch())), "{message}");
}

/// A gated run killed between saving its branch and saving its first editing step goes on to its approval from the
/// commit it saved; killed once the branch was made and checked out, when switched, else before.
fn goes_on_from_its_saved_branch(in_worktree: bool, switched: bool) {
    let (bench, merged) = project();
    let repo = &bench.repo;
    let mut state = new_gated_run(repo, in_worktree);
    let start = if in_worktree {
        repo.git(&["worktree", "add", "--quiet", "--detach", state.work_dir(), &merged]);
        merged.clone()
    } else {
        commit_unpushed(&repo.path);
        head(repo)
    };
    state.base_branch = Some("main".into());
    put(&state.spec_path(), SPEC);
    (state.branch, state.start_commit) = (Some(runs_branch()), Some(start.clone()));
    if switched {
        repo.host.git(state.work_dir(), &["switch", "--quiet", "-c", &runs_branch()]).unwrap();
    }

    let state = finish(repo, state);

    let case = format!("in a worktree: {in_worktree}, switched: {switched}");
    assert_eq!((state.base, state.start_commit), (Some(merged), Some(start)), "{case}");
    assert_eq!(state.branch, Some(runs_branch()), "{case}");
}

#[test]
fn a_run_stopped_around_its_switch_goes_on_from_its_branch() {
    goes_on_from_its_saved_branch(false, false);
    goes_on_from_its_saved_branch(false, true);
}

#[test]
fn a_worktree_run_stopped_around_its_switch_goes_on_from_its_branch() {
    goes_on_from_its_saved_branch(true, false);
    goes_on_from_its_saved_branch(true, true);
}

/// A gated run that made its branch and stopped before round 1, and whose work dir is then on another branch, or on a
/// detached HEAD when detached, stops when resumed, and goes on once what the error says is done.
fn goes_on_once_its_branch_is_checked_out(in_worktree: bool, detached: bool) {
    let (bench, merged) = project();
    let repo = &bench.repo;
    let mut state = new_gated_run(repo, in_worktree);
    // As switch_to_branch leaves a run stopped before goto saves round 1, but for the switch below.
    put(&state.spec_path(), SPEC);
    state.base_branch = Some("main".into());
    if in_worktree {
        repo.git(&["worktree", "add", "--quiet", "--detach", state.work_dir(), &merged]);
    }
    repo.git(&["branch", &runs_branch(), &merged]);
    (state.branch, state.start_commit) = (Some(runs_branch()), Some(merged.clone()));
    let work_dir = state.work_dir().to_string();
    let switch = |args: &[&str]| repo.host.git(&work_dir, &[&["switch", "--quiet"], args].concat()).unwrap();
    if detached {
        switch(&["--detach"]);
    } else {
        switch(&["-c", "another"]);
    }

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);

    let message = failure(outcome);
    let case = format!("in a worktree: {in_worktree}, detached: {detached}: {message}");
    let on = if detached { "HEAD" } else { "another" };
    assert!(message.contains(&format!("{work_dir} is on {on}, not {}", runs_branch())), "{case}");
    assert!(message.contains(&format!("check out {} there and resume", runs_branch())), "{case}");
    switch(&[&runs_branch()]);
    let state = finish(repo, state);
    assert_eq!((state.base, state.start_commit), (Some(merged.clone()), Some(merged)), "{case}");
}

#[test]
fn a_run_off_the_branch_it_made_goes_on_once_that_is_checked_out() {
    goes_on_once_its_branch_is_checked_out(false, false);
}

#[test]
fn a_worktree_run_off_the_branch_it_made_goes_on_once_that_is_checked_out() {
    goes_on_once_its_branch_is_checked_out(true, false);
    goes_on_once_its_branch_is_checked_out(true, true);
}

/// A gated run in bench's checkout, saved in round 0 with its spec written.
fn stopped_after_the_spec(bench: &Bench) -> RunState {
    let mut state = new_run_in(&bench.repo, true);
    state.base_branch = Some("main".into());
    put(&state.spec_path(), SPEC);
    state
}

/// The text of a pyproject.toml whose project depends on packages, a TOML array's items.
fn manifest(packages: &str) -> String {
    format!("[project]\nname = \"p\"\nversion = \"1\"\ndependencies = [{packages}]\n")
}

/// Commit files in the checkout at cwd, by name and text, on the branch it is on.
pub(super) fn commit_files(cwd: &str, files: &[(&str, &str)]) {
    let host = ProcessHost::local(&Interrupt::new());
    for (name, text) in files {
        put(&format!("{cwd}/{name}"), text);
        host.git(cwd, &["add", name]).unwrap();
    }
    host.git(cwd, &["commit", "--quiet", "-m", "unpushed"]).unwrap();
}

/// Commit the dependency theirdep and theirs.txt, neither of which SPEC names.
fn commit_theirs(cwd: &str) {
    commit_files(cwd, &[("pyproject.toml", &manifest("\"theirdep\"")), ("theirs.txt", "theirs\n")]);
}

/// The quality file and the Reviewer's prompt of the gated run of state, whose interview does during_the_interview, and
/// whose Builder adds the dependency minedep and mine.txt to what commit_theirs committed.
fn judged(repo: &Repo, state: RunState, during_the_interview: impl Fn(&str) + 'static) -> (String, String) {
    let reviews = seen();
    let script: Script = vec![
        ("spec", vec![speccing(during_the_interview)]),
        (
            "build",
            vec![building(|cwd| {
                put(&format!("{cwd}/pyproject.toml"), &manifest("\"theirdep\", \"minedep\""));
                put(&format!("{cwd}/mine.txt"), "mine\n");
            })],
        ),
        ("review", vec![recording(approving(), &reviews)]),
    ];
    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, script);
    assert_eq!(outcome, verdict(APPROVE));
    let quality = read(&state.quality_path(1, 1));
    assert!(quality.contains("`minedep` is a new dependency that the spec does not name"), "{quality}");
    assert!(quality.contains("mine.txt"), "{quality}");
    let prompt = reviews.borrow()[0].clone();
    (quality, prompt)
}

/// Assert that the checks against the spec left out what commit_theirs committed, and the Reviewer was told of it.
fn assert_vouched_for((quality, prompt): (String, String)) {
    assert!(!quality.contains("theirdep") && !quality.contains("theirs.txt"), "{quality}");
    assert!(prompt.contains("were there before this run"), "{prompt}");
}

/// Assert that what commit_theirs committed was held against the spec, and the Reviewer was told nothing of it.
fn assert_held_against_the_spec((quality, prompt): (String, String)) {
    assert!(quality.contains("`theirdep` is a new dependency that the spec does not name"), "{quality}");
    assert!(quality.contains("theirs.txt"), "{quality}");
    assert!(!prompt.contains("were there before") && !prompt.contains("to be taken out"), "{prompt}");
}

#[test]
fn the_checks_against_the_spec_leave_out_what_the_unpushed_commits_added() {
    let (bench, _) = project();
    commit_theirs(&bench.repo.path);
    assert_vouched_for(judged(&bench.repo, new_run_in(&bench.repo, true), |_| {}));
}

#[test]
fn a_commit_made_during_the_interview_is_held_against_the_spec() {
    let (bench, _) = project();
    assert_held_against_the_spec(judged(&bench.repo, new_run_in(&bench.repo, true), commit_theirs));
}

#[test]
fn an_earlier_commit_is_held_against_the_spec_with_one_made_during_the_interview() {
    let (bench, _) = project();
    commit_theirs(&bench.repo.path);
    let commit_another = |cwd: &str| commit_files(cwd, &[("later.txt", "later\n")]);
    assert_held_against_the_spec(judged(&bench.repo, new_run_in(&bench.repo, true), commit_another));
}

#[test]
fn a_run_saved_without_where_head_was_vouches_for_no_commit() {
    let (bench, _) = project();
    let repo = &bench.repo;
    commit_theirs(&repo.path);
    // An engine without the field had the interview's turn, which left an empty spec.
    let script: Script = vec![("spec", vec![working(RunState::spec_path, "", |_| {})])];
    let (outcome, mut state) = run(repo, new_run_in(repo, true), &DEFAULT_WORKFLOW, script);
    assert!(failure(outcome).contains("empty"));
    std::fs::remove_file(state.spec_path()).unwrap();
    state.head_before_turns = None;

    assert_held_against_the_spec(judged(repo, state, |_| {}));
}

/// A commit made once the run's first start has failed is held against the spec by the resume, whether the interview's
/// file is there by then or the resume has it written.
#[test]
fn a_commit_made_after_a_start_that_failed_is_held_against_the_spec() {
    for spec_written in [false, true] {
        let (bench, merged) = project();
        let repo = &bench.repo;
        let new = new_run_in(repo, true);
        let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), new.clone(), vec![]);
        // The agent starts and is recorded, and herdr fails as the run waits for it to be ready.
        herdr.state().blocked_at_start.insert("spec".into());
        herdr.state().wait_with = Some(Box::new(|_, _, _| Err(HerdrError::new("internal", "no answer"))));
        let (outcome, state) = run_on(repo, &herdr, new, &DEFAULT_WORKFLOW);
        failure(outcome);
        assert!(herdr.state().prompts.is_empty());
        assert_eq!(state.head_before_turns, Some(merged));

        commit_theirs(&repo.path);
        if spec_written {
            put(&state.spec_path(), SPEC);
        }
        assert_held_against_the_spec(judged(repo, state, |_| {}));
    }
}

/// The Reviewer's prompt in a gated run whose Builder does work, in a checkout with the unpushed commit; origin's
/// newest commit, and the unpushed one.
fn review_prompt_after(work: impl Fn(&str) + 'static) -> (String, String, String) {
    let (bench, merged) = project();
    let repo = &bench.repo;
    commit_unpushed(&repo.path);
    let unpushed = head(repo);
    let reviews = seen();
    let script: Script = vec![
        ("spec", vec![speccing(|_| {})]),
        ("build", vec![building(work)]),
        ("review", vec![recording(approving(), &reviews)]),
    ];
    let (outcome, _) = run(repo, new_run_in(repo, true), &DEFAULT_WORKFLOW, script);
    assert_eq!(outcome, verdict(APPROVE));
    let prompt = reviews.borrow()[0].clone();
    (prompt, merged, unpushed)
}

#[test]
fn the_reviewer_of_a_run_that_changed_nothing_is_not_given_the_unpushed_commits() {
    let (prompt, merged, unpushed) = review_prompt_after(|_| {});
    assert!(prompt.contains(&format!("`git diff --no-relative {unpushed}`")), "{prompt}");
    assert!(!prompt.contains(&merged), "{prompt}");
}

#[test]
fn the_reviewer_is_told_which_commits_were_there_before_the_run() {
    let (prompt, merged, unpushed) = review_prompt_after(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"));
    assert!(prompt.contains(&format!("`git diff --no-relative {merged}`")), "{prompt}");
    let told = format!("the commits `git log {merged}..{unpushed}` lists were there before this run");
    assert!(prompt.contains(&told), "{prompt}");
    assert!(prompt.contains("read them as part of it, but do not ask for them to be taken out"), "{prompt}");
}

#[test]
fn turning_the_gate_on_reaches_no_origin_and_the_resumed_run_takes_the_base() {
    let (bench, merged) = project();
    let repo = &bench.repo;
    let mut state = stopped_in_the_build(&bench, false);
    let start = head(repo);
    let origin = repo.git(&["remote", "get-url", "origin"]).trim().to_string();
    repo.git(&["remote", "set-url", "origin", "/nowhere"]);
    state = with_the_gate_turned_on(repo, state);
    assert_eq!((state.base.as_ref(), state.base_owed), (Some(&start), true));

    // The base it had stays until the new one is known: the app's Changes tab and close go by it.
    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);
    failure(outcome);
    assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&start), Some(&start)));
    assert!(state.base_owed);

    repo.git(&["remote", "set-url", "origin", &origin]);
    let state = finish(repo, state);
    assert_eq!((state.base, state.base_owed), (Some(merged), false));
}

#[test]
fn a_gated_worktree_run_is_judged_from_origins_newest_commit() {
    let (bench, merged) = project();
    let repo = &bench.repo;
    commit_unpushed(&repo.path);
    let script: Script = vec![
        ("spec", vec![speccing(|_| {})]),
        ("build", vec![building(|dir| put(&format!("{dir}/mine.txt"), "mine\n"))]),
        ("review", vec![approving()]),
    ];

    let (outcome, state) = run(repo, new_gated_run(repo, true), &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE));
    assert_eq!((state.base, state.start_commit), (Some(merged.clone()), Some(merged)));
}

/// run, for a run that opens no pull request, of the default workflow.
pub(super) fn run_unpublished(
    repo: &Repo,
    state: RunState,
    script: Script,
) -> (Result<Option<String>, Stopped>, RunState) {
    let settings = RunSettings { max_quality_rounds: 1, ..no_pr() };
    let path = format!("{}/state.json", state.dir());
    let outcome = with_collaborators(repo, &state, script, |with| {
        crate::workflow::Workflow::new(*with, state.clone(), settings).unwrap().run()
    });
    (outcome, RunState::from_text(&read(&path)).unwrap())
}

/// A run that opens no pull request, resumed from state, to the review's approval, its Builder adding mine.txt.
pub(super) fn finish_unpublished(repo: &Repo, state: RunState) -> RunState {
    let script: Script =
        vec![("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]), ("review", vec![approving()])];
    let (outcome, state) = run_unpublished(repo, state, script);
    assert_eq!(outcome, verdict(APPROVE));
    state
}

#[test]
fn a_gated_run_that_opens_no_pull_request_is_judged_from_the_checkouts_head() {
    let (bench, _) = project();
    commit_unpushed(&bench.repo.path);
    // Its own pin would be the one the gate refuses.
    let pin = bench.repo.git(&["show", "HEAD~1:ci/gate.pin"]);
    let start = bench.repo.commit(&[("ci/gate.pin", &pin)], "the pin again");
    let state = finish_unpublished(&bench.repo, stopped_after_the_spec(&bench));
    assert_eq!((state.base, state.pr_url), (Some(start), None));
}

#[test]
fn a_run_resumed_to_push_without_a_pull_request_is_judged_from_origins_newest_commit() {
    let (bench, merged) = project();
    commit_unpushed(&bench.repo.path);
    let mut state = stopped_after_the_spec(&bench);
    // As resume --no-pr leaves it, before the run has a base.
    state.push_only = Some(PushOnly::Asked);
    let state = finish(&bench.repo, state);
    assert_eq!((state.base.as_deref(), state.pr_url.as_deref()), (Some(&*merged), None));
    assert_eq!(state.push_only, Some(PushOnly::Pushed));
    assert_judged_from(&bench, &state, &merged);
}

/// project, whose checkout has no origin unless with_origin.
fn project_with(with_origin: bool) -> (Bench, String) {
    let (bench, merged) = project();
    if !with_origin {
        bench.repo.git(&["remote", "remove", "origin"]);
    }
    (bench, merged)
}

/// The commit HEAD is at where state's run works.
fn work_head(repo: &Repo, state: &RunState) -> String {
    repo.host.git_head(state.work_dir()).unwrap().expect("a commit")
}

/// A gated run that opens no pull request, whose interview commits UNPUSHED and whose Builder then does work, is judged
/// from the commit it was started at, with the interview's commit in what the gate and the Reviewer are given.
fn judged_from_where_it_was_started(in_worktree: bool, with_origin: bool, work: impl Fn(&str) + 'static) {
    let (bench, started_at) = project_with(with_origin);
    let repo = &bench.repo;
    if in_worktree {
        // So that the checkout's HEAD is not the commit the worktree is made at.
        commit_files(&repo.path, &[("only_here.txt", "only here\n")]);
    }
    let reviews = seen();
    let script: Script = vec![
        ("spec", vec![speccing(commit_unpushed)]),
        ("build", vec![building(work)]),
        ("review", vec![recording(approving(), &reviews)]),
    ];

    let (outcome, state) = run_unpublished(repo, new_gated_run(repo, in_worktree), script);

    let case = format!("in a worktree: {in_worktree}, with an origin: {with_origin}");
    assert_eq!(outcome, verdict(APPROVE), "{case}");
    assert_eq!(state.base.as_ref(), Some(&started_at), "{case}");
    assert_eq!(state.start_commit, Some(work_head(repo, &state)), "{case}");
    assert_eq!(state.quality_rounds.len(), 1, "{case}");
    assert_judged_from(&bench, &state, &started_at);
    let prompt = &reviews.borrow()[0];
    assert!(prompt.contains(&format!("`git diff --no-relative {started_at}`")), "{case}: {prompt}");
    assert!(!prompt.contains("were there before"), "{case}: {prompt}");
}

#[test]
fn a_run_that_is_not_to_push_is_judged_from_the_commit_it_was_started_at() {
    for (in_worktree, with_origin) in [(false, true), (false, false), (true, true)] {
        judged_from_where_it_was_started(in_worktree, with_origin, |dir| put(&format!("{dir}/mine.txt"), "mine\n"));
    }
}

#[test]
fn a_commit_made_during_the_interview_is_judged_though_the_builder_changed_nothing() {
    judged_from_where_it_was_started(false, false, |_| {});
}

#[test]
fn a_run_that_is_not_to_push_leaves_out_the_commits_there_before_it() {
    let (bench, _) = project();
    let repo = &bench.repo;
    commit_files(&repo.path, &[("gate.toml", "# newest\n"), ("theirs.txt", "theirs\n")]);
    let newest = head(repo);
    let script: Script = vec![
        ("spec", vec![speccing(|_| {})]),
        ("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]),
        ("review", vec![approving()]),
    ];

    let (outcome, state) = run_unpublished(repo, new_run_in(repo, true), script);

    assert_eq!(outcome, verdict(APPROVE));
    assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&newest), Some(&newest)));
    assert!(read(&bench.dir.join("gate-args")).contains(&format!("--base\n{newest}\n")));
    assert_eq!(read(&format!("{}/job-1/judge/gate.toml", state.gate_dir(1, 1))), "# newest\n");
}

/// The run of state, which opens no pull request, failed in an interview that did work and left an empty spec, which is
/// then deleted.
pub(super) fn failed_in_the_interview(repo: &Repo, state: RunState, work: impl Fn(&str) + 'static) -> RunState {
    let script: Script = vec![("spec", vec![working(RunState::spec_path, "", work)])];
    let (outcome, state) = run_unpublished(repo, state, script);
    assert!(failure(outcome).contains("empty"));
    std::fs::remove_file(state.spec_path()).unwrap();
    state
}

#[test]
fn a_resumed_run_that_is_not_to_push_is_judged_from_the_commit_it_was_first_started_at() {
    for in_worktree in [false, true] {
        let (bench, started_at) = project();
        let repo = &bench.repo;
        let state = failed_in_the_interview(repo, new_gated_run(repo, in_worktree), commit_unpushed);
        // The resume goes on after the interview.
        put(&state.spec_path(), SPEC);

        let state = finish_unpublished(repo, state);

        assert_eq!(state.base.as_ref(), Some(&started_at), "{in_worktree}");
        assert_judged_from(&bench, &state, &started_at);
    }
}

/// state with the gate turned on, as resume --quality-gate local does.
fn with_the_gate_turned_on(repo: &Repo, mut state: RunState) -> RunState {
    let before = state.clone();
    with_collaborators(repo, &before, vec![], |with| {
        turn_quality_gate_on(&mut state, &DEFAULT_WORKFLOW, with.host, with.human)
    })
    .unwrap();
    state
}

/// A run without the gate, in a worktree of its own, that opens no pull request and failed in the Builder's first turn,
/// after an interview that did work.
fn ungated_and_stopped_in_the_build(repo: &Repo, work: impl Fn(&str) + 'static) -> RunState {
    let mut state = new_gated_run(repo, true);
    state.quality_gate = QualityGate::Never;
    let script: Script =
        vec![("spec", vec![speccing(work)]), ("build", vec![working(|s| s.build_path(1), "", |_| {})])];
    let (outcome, state) = run_unpublished(repo, state, script);
    assert!(failure(outcome).contains("empty"));
    std::fs::remove_file(state.build_path(1)).unwrap();
    // Without the gate, the base is HEAD as the interview left it.
    let start = Some(work_head(repo, &state));
    assert_eq!((&state.base, &state.start_commit), (&start, &start));
    state
}

#[test]
fn a_gate_turned_on_in_a_run_that_is_not_to_push_judges_from_the_commit_it_was_started_at() {
    let (bench, started_at) = project();
    let repo = &bench.repo;
    let state = ungated_and_stopped_in_the_build(repo, commit_unpushed);
    let start = state.start_commit.clone();

    let state = finish_unpublished(repo, with_the_gate_turned_on(repo, state));

    assert_eq!((state.base.as_ref(), &state.start_commit, state.base_owed), (Some(&started_at), &start, false));
    assert_judged_from(&bench, &state, &started_at);
}

#[test]
fn a_gate_turned_on_before_the_first_editing_step_judges_from_the_commit_the_run_was_started_at() {
    let (bench, started_at) = project();
    let repo = &bench.repo;
    let state = failed_in_the_interview(repo, new_run_in(repo, false), commit_unpushed);
    put(&state.spec_path(), SPEC);

    let state = finish_unpublished(repo, with_the_gate_turned_on(repo, state));

    assert_eq!(state.base.as_ref(), Some(&started_at));
    assert_judged_from(&bench, &state, &started_at);
}

/// Move the branch or HEAD of the checkout at cwd back to the commit before its newest.
fn go_back_a_commit(cwd: &str) {
    ProcessHost::local(&Interrupt::new()).git(cwd, &["reset", "--quiet", "--hard", "HEAD~1"]).unwrap();
}

/// go_back_a_commit, then make a commit there, beside the one left.
fn leave_the_newest_commit(cwd: &str) {
    go_back_a_commit(cwd);
    commit_files(cwd, &[("theirs.txt", "theirs\n")]);
}

/// Assert that the run of outcome stopped before the gate because HEAD no longer holds started_at, and that it goes on
/// from there once the error's advice is taken: the run as it ended.
fn goes_on_once_merged(
    bench: &Bench,
    (outcome, state): (Result<Option<String>, Stopped>, RunState),
    started_at: &str,
) -> RunState {
    let message = failure(outcome);
    assert!(message.contains(&format!("no longer holds {started_at}")), "{message}");
    assert!(message.contains(&format!("run `git merge {started_at}` there")), "{message}");
    assert!(!std::path::Path::new(&bench.dir.join("gate-args")).exists(), "{message}");

    bench.repo.host.git(state.work_dir(), &["merge", "--quiet", "--no-edit", started_at]).unwrap();
    let state = finish_unpublished(&bench.repo, state);

    assert_eq!(state.base.as_deref(), Some(started_at), "{message}");
    let args = read(&bench.dir.join("gate-args"));
    assert!(args.contains(&format!("--base\n{started_at}\n")), "{args}");
    state
}

#[test]
fn a_run_whose_head_left_the_commit_it_was_started_at_stops_until_head_holds_it_again() {
    for in_worktree in [false, true] {
        let (bench, started_at) = project();
        let repo = &bench.repo;
        let script: Script = vec![("spec", vec![speccing(leave_the_newest_commit)])];

        let (outcome, state) = run_unpublished(repo, new_gated_run(repo, in_worktree), script);

        assert_eq!((state.round, state.base.as_ref()), (0, None), "{in_worktree}");
        let state = goes_on_once_merged(&bench, (outcome, state), &started_at);
        assert_judged_from(&bench, &state, &started_at);
    }
}

#[test]
fn whether_head_holds_the_commit_a_run_was_started_at_goes_by_the_parents_commits_were_made_with() {
    let (bench, started_at) = project();
    let repo = &bench.repo;
    let left = started_at.clone();
    let leave = move |cwd: &str| {
        leave_the_newest_commit(cwd);
        let host = ProcessHost::local(&Interrupt::new());
        let head = host.git(cwd, &["rev-parse", "HEAD"]).unwrap();
        put(&format!("{cwd}/.git/info/grafts"), &format!("{} {left}\n", head.trim()));
        // By this file HEAD holds the commit it left.
        let by_the_file = ["sh", "-c", "git -C \"$1\" merge-base --is-ancestor \"$2\" HEAD", "_", cwd, &left];
        host.check(&by_the_file, None, 60).unwrap();
    };

    let outcome = run_unpublished(repo, new_run_in(repo, true), vec![("spec", vec![speccing(leave)])]);

    goes_on_once_merged(&bench, outcome, &started_at);
}

#[test]
fn a_gate_turned_on_in_a_run_whose_head_left_the_commit_it_was_started_at_waits_until_head_holds_it() {
    for leave in [go_back_a_commit, leave_the_newest_commit] {
        let (bench, started_at) = project();
        let repo = &bench.repo;
        let state = with_the_gate_turned_on(repo, ungated_and_stopped_in_the_build(repo, leave));

        let (outcome, state) = run_unpublished(repo, state, vec![]);

        assert!(state.base_owed);
        let state = goes_on_once_merged(&bench, (outcome, state), &started_at);
        // What the commit it was started at changed is neither the run's work nor an earlier commit of its own.
        assert_eq!(state.start_commit, Some(started_at));
        let quality = read(&state.quality_path(1, 1));
        assert!(quality.contains("mine.txt") && !quality.contains("pyproject.toml"), "{quality}");
    }
}

#[test]
fn a_run_that_is_not_to_push_saved_without_where_head_was_is_judged_from_head_after_the_interview() {
    let (bench, _) = project();
    let repo = &bench.repo;
    let commit = |cwd: &str| commit_files(cwd, &[("gate.toml", "# later\n")]);
    let mut state = failed_in_the_interview(repo, new_run_in(repo, true), commit);
    state.head_before_turns = None;
    put(&state.spec_path(), SPEC);

    let state = finish_unpublished(repo, state);

    assert_eq!(state.base, Some(head(repo)));
    assert_eq!(read(&format!("{}/job-1/judge/gate.toml", state.gate_dir(1, 1))), "# later\n");
}

#[test]
fn a_gate_turned_on_in_a_run_saved_without_where_head_was_judges_from_where_its_work_starts() {
    let (bench, _) = project();
    let repo = &bench.repo;
    let commit = |cwd: &str| commit_files(cwd, &[("gate.toml", "# later\n")]);
    let mut state = ungated_and_stopped_in_the_build(repo, commit);
    state.head_before_turns = None;
    let start = state.start_commit.clone();

    let state = finish_unpublished(repo, with_the_gate_turned_on(repo, state));

    assert_eq!((state.base, state.start_commit), (start.clone(), start));
}

#[test]
fn a_run_stopped_in_the_build_that_is_not_to_push_keeps_its_base_when_resumed() {
    for in_worktree in [false, true] {
        let (bench, started_at) = project();
        let repo = &bench.repo;
        let empty = working(|s| s.build_path(1), "", |_| {});
        let script: Script = vec![("spec", vec![speccing(commit_unpushed)]), ("build", vec![empty])];
        let (outcome, state) = run_unpublished(repo, new_gated_run(repo, in_worktree), script);
        assert!(failure(outcome).contains("empty"), "{in_worktree}");
        std::fs::remove_file(state.build_path(1)).unwrap();
        assert_eq!((state.round, state.base.as_ref()), (1, Some(&started_at)), "{in_worktree}");

        let state = finish_unpublished(repo, state);

        assert_eq!(state.base.as_ref(), Some(&started_at), "{in_worktree}");
        assert_judged_from(&bench, &state, &started_at);
    }
}

/// A gated run in a worktree, resumed after its interview failed and origin's main moved on, is judged from the commit
/// its worktree is made at: the new one's when the worktree is gone by then, else the one it was first made at.
#[test]
fn a_resumed_worktree_run_is_judged_from_the_commit_its_worktree_was_made_at() {
    for gone in [false, true] {
        let (bench, first) = project();
        let repo = &bench.repo;
        let state = failed_in_the_interview(repo, new_gated_run(repo, true), |_| {});
        commit_files(&repo.path, &[("gate.toml", "# newer\n")]);
        repo.git(&["push", "--quiet", "origin", "main"]);
        if gone {
            repo.git(&["worktree", "remove", "--force", state.work_dir()]);
        }
        put(&state.spec_path(), SPEC);

        let state = finish_unpublished(repo, state);

        let (base, settings) = if gone { (head(repo), "# newer\n") } else { (first, "# merged\n") };
        assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&base), Some(&base)), "{gone}");
        assert_eq!(read(&format!("{}/job-1/judge/gate.toml", state.gate_dir(1, 1))), settings, "{gone}");
    }
}

#[test]
fn a_resume_that_refuses_a_dirty_tree_says_what_committing_it_does() {
    let (bench, _) = project();
    let repo = &bench.repo;
    put(&format!("{}/notes.txt", repo.path), "notes\n");
    let refused = |state| {
        let (outcome, state) = run_unpublished(repo, state, vec![]);
        (failure(outcome), state)
    };
    let (message, _) = refused(new_run_in(repo, true));
    assert!(message.contains("has uncommitted changes; commit or stash them first:\n?? notes.txt"), "{message}");

    let state = failed_in_the_interview(repo, new_run_in(repo, false), |_| {});
    let (message, _) = refused(with_the_gate_turned_on(repo, state));

    assert!(message.contains("has uncommitted changes; stash them first, which keeps them out of"), "{message}");
    assert!(message.contains("what is committed now is judged as part of it"), "{message}");
    assert!(message.ends_with(":\n?? notes.txt"), "{message}");
}

#[test]
fn a_failed_try_at_making_the_worktree_anew_keeps_the_commit_the_run_was_started_at() {
    let (bench, first) = project();
    let repo = &bench.repo;
    let state = failed_in_the_interview(repo, new_gated_run(repo, true), |_| {});
    let (work_dir, away) = (state.work_dir().to_string(), format!("{}/away", repo.outside));
    commit_files(&repo.path, &[("gate.toml", "# newer\n")]);
    repo.git(&["push", "--quiet", "origin", "main"]);
    // Away, but still registered, for which git refuses to make another there.
    std::fs::rename(&work_dir, &away).unwrap();
    let (outcome, state) = run_unpublished(repo, state, vec![]);
    let message = failure(outcome);
    assert!(message.contains("worktree"), "{message}");
    assert_eq!(state.head_before_turns.as_ref(), Some(&first), "{message}");
    std::fs::rename(&away, &work_dir).unwrap();
    put(&state.spec_path(), SPEC);

    let state = finish_unpublished(repo, state);

    assert_eq!(state.base, Some(first));
}

#[test]
fn a_worktree_that_git_made_though_it_failed_has_the_run_judged_from_the_commit_it_is_at() {
    let (bench, _) = project();
    let repo = &bench.repo;
    let state = failed_in_the_interview(repo, new_gated_run(repo, true), |_| {});
    commit_files(&repo.path, &[("gate.toml", "# newer\n")]);
    let newer = head(repo);
    repo.git(&["push", "--quiet", "origin", "main"]);
    repo.git(&["worktree", "remove", "--force", state.work_dir()]);
    // git runs it last, with the worktree made, and fails when it does.
    let hook = format!("{}/.git/hooks/post-checkout", repo.path);
    tool(&format!("{}/.git/hooks", repo.path), "post-checkout", "#!/bin/sh\necho 'the hook failed' >&2\nexit 1\n");

    let (outcome, state) = run_unpublished(repo, state, vec![]);

    let message = failure(outcome);
    assert!(message.contains("the hook failed"), "{message}");
    assert_eq!(state.head_before_turns.as_ref(), Some(&newer), "{message}");
    std::fs::remove_file(hook).unwrap();
    put(&state.spec_path(), SPEC);

    let state = finish_unpublished(repo, state);

    assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&newer), Some(&newer)));
    assert_eq!(read(&format!("{}/job-1/judge/gate.toml", state.gate_dir(1, 1))), "# newer\n");
}
