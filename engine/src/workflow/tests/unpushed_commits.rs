//! A run in a checkout whose base branch holds a commit origin's lacks, on real git and a real origin: which commit the
//! quality gate takes its settings from and judges the change from, and what still counts as the run's own work; and
//! which branch such a run goes on from.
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
use crate::host::tests::{put, read, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::local_gate::tests::Bench;
use crate::package_index::PackageIndexes;
use crate::pipeline::{Pipeline, DEFAULT_WORKFLOW};
use crate::pypi::fake::FakePyPI;
use crate::state::{HeadBeforeTurns, PushOnly, QualityGate};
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
fn project() -> (Bench, String) {
    let bench = Bench::pinned();
    let merged = bench.repo.commit(&MERGED, "settings");
    put(&bench.dir.join("exit"), "1");
    give_origin(&bench.repo);
    (bench, merged)
}

/// A new run in repo's checkout that opens a pull request, with the local gate when gated, of one quality round,
/// so that it goes on to the review whatever the gate says.
fn new_run_in(repo: &Repo, gated: bool) -> RunState {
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
    with_herdr(repo, &herdr, body)
}

/// with_collaborators, with herdr as the agents.
fn with_herdr<T>(repo: &Repo, herdr: &FakeHerdr, body: impl FnOnce(&Collaborators) -> T) -> T {
    body(&Collaborators {
        host: &Unscanned(&repo.host),
        agents: herdr,
        clocks: &ShortSleeps::default(),
        human: &Told::default(),
        interrupt: &Interrupt::new(),
        machine: crate::runs::ThisMachine::new("here", &crate::runs::pid_alive, &|_| None),
        indexes: &PackageIndexes::with_pypi(FakePyPI::from_json(Default::default())),
    })
}

/// Run state of pipeline to its end or failure: what it came to, and the run as it is saved then.
fn run(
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
    let outcome = with_herdr(repo, herdr, |with| {
        crate::workflow::Workflow::new(*with, state, settings).expect("the settings are the run's").run()
    });
    (outcome, RunState::from_text(&read(&path)).expect("a saved run"))
}

/// A turn that writes report to the file path_of names, once work has been done in the work dir.
fn working(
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

fn speccing(work: impl Fn(&str) + 'static) -> Turn {
    working(RunState::spec_path, SPEC, work)
}

fn building(work: impl Fn(&str) + 'static) -> Turn {
    working(|s| s.build_path(1), "report 1", work)
}

fn approving() -> Turn {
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
fn head(repo: &Repo) -> String {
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
fn finish(repo: &Repo, state: RunState) -> RunState {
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

    let before = state.clone();
    with_collaborators(repo, &before, vec![], |with| {
        turn_quality_gate_on(&mut state, &DEFAULT_WORKFLOW, with.host, with.human)
    })
    .unwrap();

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
fn new_gated_run(repo: &Repo, in_worktree: bool) -> RunState {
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
fn commit_files(cwd: &str, files: &[(&str, &str)]) {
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
    commit_theirs(&bench.repo.path);
    let mut state = new_run_in(&bench.repo, true);
    state.head_before_turns = None;
    assert_held_against_the_spec(judged(&bench.repo, state, |_| {}));
}

#[test]
fn a_commit_made_between_a_start_that_sent_no_prompt_and_the_resume_was_there_before_the_run() {
    // The agent starts and is recorded; herdr fails as the run waits for it to be ready, or as it shows its pane.
    let unready = |herdr: &FakeHerdr| {
        herdr.state().blocked_at_start.insert("spec".into());
        herdr.state().wait_with = Some(Box::new(|_, _, _| Err(HerdrError::new("internal", "no answer"))));
    };
    let unshown = |herdr: &FakeHerdr| herdr.state().focus_error = Some(HerdrError::new("internal", "no answer"));
    for failing in [&unready as &dyn Fn(&FakeHerdr), &unshown] {
        let (bench, _) = project();
        let repo = &bench.repo;
        let new = new_run_in(repo, true);
        let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), new.clone(), vec![]);
        failing(&herdr);
        let (outcome, state) = run_on(repo, &herdr, new, &DEFAULT_WORKFLOW);
        failure(outcome);
        assert!(state.agents.contains_key("spec") && herdr.state().prompts.is_empty());

        commit_theirs(&repo.path);
        assert_vouched_for(judged(repo, state, |_| {}));
    }
}

#[test]
fn a_commit_made_after_the_first_prompt_may_have_gone_out_is_held_against_the_spec() {
    let (bench, merged) = project();
    let repo = &bench.repo;
    let new = new_run_in(repo, true);
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), new.clone(), vec![]);
    // What an engine killed as it sends the prompt leaves is what is saved by then.
    let path = format!("{}/state.json", new.dir());
    let at_the_prompt = Rc::new(RefCell::new(None));
    let saved = Rc::clone(&at_the_prompt);
    herdr.state().prompt_with = Some(Box::new(move |_, _| {
        *saved.borrow_mut() = Some(RunState::from_text(&read(&path)).unwrap());
        Err(HerdrError::new("internal", "no answer"))
    }));
    let (outcome, _) = run_on(repo, &herdr, new, &DEFAULT_WORKFLOW);
    failure(outcome);
    let mut state = at_the_prompt.take().expect("a prompt");
    assert_eq!(state.head_before_turns, Some(HeadBeforeTurns::At(merged)));
    assert!(state.turns.is_empty() && state.prompted.is_none());
    // Its process is gone.
    state.owner = None;

    commit_theirs(&repo.path);
    assert_held_against_the_spec(judged(repo, state, |_| {}));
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
    let before = state.clone();
    with_collaborators(repo, &before, vec![], |with| {
        turn_quality_gate_on(&mut state, &DEFAULT_WORKFLOW, with.host, with.human)
    })
    .unwrap();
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

/// A run that opens no pull request, resumed from state, to the review's approval.
fn finish_unpublished(repo: &Repo, state: RunState) -> RunState {
    let settings = RunSettings { max_quality_rounds: 1, ..no_pr() };
    let path = format!("{}/state.json", state.dir());
    let script: Script =
        vec![("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]), ("review", vec![approving()])];
    let outcome = with_collaborators(repo, &state, script, |with| {
        crate::workflow::Workflow::new(*with, state.clone(), settings).unwrap().run()
    });
    assert_eq!(outcome, verdict(APPROVE));
    RunState::from_text(&read(&path)).unwrap()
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
