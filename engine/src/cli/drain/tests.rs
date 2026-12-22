//! drain through main's dispatch (run_command), on the fixture's FakeHost, each run's child played in this process
//! (in_process_child), its Workflow::run played by a script through Connected's workflow that saves the run's state
//! as Workflow leaves it (save_as_left).
//!
//! A case that asks whether drain swept gives the project a run whose sweep asks gh about a pull request no other step
//! asks about (Drain::sweepable). a_spec_deleted_before_its_run_line_is_written_is_not_run runs start_run on a spec
//! deleted after it was read; a_spec_that_cannot_be_written_stops_the_drain_and_keeps_the_old_file blocks the file
//! written aside with a directory of its name, which fails as a full disk would, for root too. That a relative DIR is
//! the shell's goes untested: read_queue reads DIR with std::fs, relative to the process's directory, which a test
//! cannot change without changing it for the others.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::OsString;
use std::rc::Rc;

use super::queue::*;
use super::*;
use crate::cli::fixture::{in_process_child, Cli, Played, RunChild};
use crate::cli::{exit_code, run_command, ChildExit, Ran, RunWorkflow};
use crate::constants::{
    APPROVE, CHANGES_REQUESTED, EXIT_CHANGES_REQUESTED, EXIT_CONFLICT, EXIT_INTERRUPTED, FINISHED, HEARTBEAT_SECONDS,
    QUALITY_GATE_FAILED, STALE_SECONDS, WORKTREES_DIR,
};
use crate::env::ConfigDir;
use crate::host::fake::{FakePr, PrEdit, BASE_COMMIT};
use crate::host::Completed;
use crate::json::object;
use crate::json::{Object, ValueExt};
use crate::pipeline::Pipeline;
use crate::pipeline::DONE;
use crate::pull_request::conflict_warning;
use crate::run_commands::RunCommands;
use crate::spec_file::SpecFile;
use crate::state::{QualityGate, RunState};
use crate::test_support::{built_in_as_file, TempDir};
use crate::workflow::fixture::{build_turn, review_turn};
use crate::workflow::Stopped;
use serde_json::Value;

const PR_A: &str = "https://github.com/o/r/pull/1";
const PR_B: &str = "https://github.com/o/r/pull/2";
/// The pull request of the run Drain::sweepable saves, which only the sweep of earlier runs' branches asks gh about.
const SWEPT_PR: &str = "https://github.com/o/r/pull/99";

/// A spec as drain reads it: a title, a Status: line unless status is None, the further header lines, a body.
fn spec_text(title: &str, status: Option<&str>, header: &[&str]) -> String {
    spec_text_nl(title, status, header, "\n")
}

fn spec_text_nl(title: &str, status: Option<&str>, header: &[&str], nl: &str) -> String {
    let mut lines = vec![format!("# {title}"), String::new()];
    if let Some(status) = status {
        lines.push(format!("Status: {status}"));
    }
    lines.extend(header.iter().map(|h| h.to_string()));
    lines.extend(["", "## Goal", "Status: in the body, which drain never reads", ""].map(String::from));
    lines.join(nl)
}

/// A ready spec without further header lines.
fn ready(title: &str) -> String {
    spec_text(title, Some(SPEC_READY), &[])
}

/// Fields of a saved state, each in place of the state's own.
type Fields = Vec<(&'static str, Value)>;

/// How one scripted run ends, given its state to change as the run would.
type Outcome = Box<dyn FnOnce(&mut RunState) -> Result<Option<String>, Stopped>>;

/// A run that opened the pull request pr against main, with conflicts, and approved.
fn approved(pr: &str, conflicts: &[&str]) -> Outcome {
    let (pr, conflicts): (String, Vec<String>) = (pr.into(), conflicts.iter().map(|c| c.to_string()).collect());
    Box::new(move |state| {
        (state.pr_url, state.base_branch, state.conflicts) = (Some(pr), Some("main".into()), conflicts);
        state.base = Some(BASE_COMMIT.into());
        state.phase = DONE.into();
        Ok(Some(APPROVE.into()))
    })
}

/// A run that opened PR_A and ended with verdict.
fn ended(verdict: &str) -> Outcome {
    let verdict = verdict.to_string();
    Box::new(move |state| {
        (state.pr_url, state.phase) = (Some(PR_A.into()), DONE.into());
        Ok(Some(verdict))
    })
}

/// A run that stopped so.
fn raising(stopped: Stopped) -> Outcome {
    Box::new(move |_| Err(stopped))
}

/// A run that does what before does to the world, then ends as outcome.
fn after(before: impl FnOnce() + 'static, outcome: Outcome) -> Outcome {
    Box::new(move |state| {
        before();
        outcome(state)
    })
}

/// How a drain ended: its exit status, standard output, and standard error, the log's lines first.
struct Drained {
    status: i32,
    out: String,
    err: String,
}

/// What an interrupted note of a herdr run says of its agents (interrupted_note).
const HERDR_KEEPS: &str = "the role agents keep running in herdr";

/// Each line of err that is an interrupted note (interrupted_note), a --jobs prefix kept, in order.
fn notes(err: &str) -> Vec<String> {
    let is_note = |l: &str| match l.strip_prefix('[').and_then(|l| l.split_once("] ")) {
        Some((_, rest)) => rest.starts_with("interrupted"),
        None => l.starts_with("interrupted"),
    };
    err.lines().filter(|l| is_note(l)).map(String::from).collect()
}

/// A world on a FakeHost whose project is /proj, with a directory of specs.
struct Drain {
    cli: Cli,
    dir: TempDir,
    /// Each run's state as its Workflow::run got it, and the spec it was given.
    runs: RefCell<Vec<(RunState, Option<SpecFile>)>>,
    /// How each run's hints word a command, as it was given (RunSettings::commands).
    commands: RefCell<Vec<RunCommands>>,
}

impl Drain {
    fn new() -> Drain {
        Drain { cli: Cli::new(), dir: TempDir::new(), runs: RefCell::new(vec![]), commands: RefCell::new(vec![]) }
    }

    fn dir(&self) -> String {
        self.dir.path()
    }

    fn path(&self, slug: &str) -> String {
        format!("{}/{slug}/spec.md", self.dir())
    }

    fn spec(&self, slug: &str, text: &str) {
        crate::host::tests::put(&self.path(slug), text);
    }

    fn text(&self, slug: &str) -> String {
        std::fs::read_to_string(self.path(slug)).unwrap()
    }

    fn remove(&self, slug: &str) {
        std::fs::remove_file(self.path(slug)).unwrap();
    }

    /// The path of spec slug's ticket of file name name, without .md.
    fn ticket_path(&self, slug: &str, name: &str) -> String {
        format!("{}/{slug}/issues/{name}.md", self.dir())
    }

    fn ticket(&self, slug: &str, name: &str, text: &str) {
        crate::host::tests::put(&self.ticket_path(slug, name), text);
    }

    fn ticket_text(&self, slug: &str, name: &str) -> String {
        std::fs::read_to_string(self.ticket_path(slug, name)).unwrap()
    }

    /// The ticket's Status:, Run: and PR: values, None for each it lacks.
    fn ticket_header(&self, slug: &str, name: &str) -> (Option<String>, Option<String>, Option<String>) {
        let text = self.ticket_text(slug, name);
        let field = |k| header_field(&text, k);
        (field(STATUS_KEY), field(RUN_KEY), field(PR_KEY))
    }

    /// The spec's Status:, Run: and PR: values, None for each it lacks.
    fn header(&self, slug: &str) -> (Option<String>, Option<String>, Option<String>) {
        let text = self.text(slug);
        let field = |k| header_field(&text, k);
        (field(STATUS_KEY), field(RUN_KEY), field(PR_KEY))
    }

    /// The spec's Status: and PR: values.
    fn status_pr(&self, slug: &str) -> (Option<String>, Option<String>) {
        let (status, _, pr) = self.header(slug);
        (status, pr)
    }

    /// Why drain finds the spec deleted, as read_spec_file says it.
    fn gone(&self, slug: &str) -> String {
        format!("cannot read spec file {}: No such file or directory", self.path(slug))
    }

    /// A run of the spec's, as an interrupted drain leaves it in the project's runs, saved age seconds ago.
    fn saved_run(&self, slug: &str, run_id: &str, age: u64, fields: &[(&str, Value)]) {
        let state = RunState::new(run_id, &format!("spec {slug}"), "/proj");
        let mut saved: Object = serde_json::from_str::<Value>(&state.to_text()).unwrap().as_object().unwrap().clone();
        for (key, value) in fields {
            saved.insert(key.to_string(), value.clone());
        }
        self.cli.save(&Value::Object(saved), age);
    }

    /// What gh says of the pull request at url: state, headRefOid and closedAt, with fields in place of those.
    fn pull_request(&self, url: &str, state: &str, fields: &[(&str, Value)]) {
        let mut pr: Object = object([
            ("state", Value::from(state)),
            ("headRefOid", Value::from("a".repeat(40))),
            ("closedAt", Value::Null),
        ]);
        for (key, value) in fields {
            pr.insert(key.to_string(), value.clone());
        }
        self.cli.f.host.state().pull_requests.insert(url.into(), FakePr::Prints(Value::Object(pr)));
    }

    /// Give the project a done run whose branch the sweep of earlier runs' branches would prune, so that whether the
    /// sweep ran shows in gh's calls (swept); its gh is logged out, so the sweep stops at it.
    fn sweepable(&self) {
        let fields = [
            ("phase", Value::from(DONE)),
            ("branch", Value::from("orchestrator/swept-5eeeee")),
            ("pr_url", Value::from(SWEPT_PR)),
        ];
        self.saved_run("swept", "20261001-000000-5eeeee", 10_000, &fields);
        let unusable = Completed { status: 4, stdout: String::new(), stderr: "not logged in".into() };
        self.cli.f.host.state().pull_requests.insert(SWEPT_PR.into(), FakePr::Fails(unusable));
    }

    /// Whether drain swept the branches of earlier runs (sweepable).
    fn swept(&self) -> bool {
        self.cli.f.host.state().gh_calls.iter().any(|c| c.get(2).map(String::as_str) == Some(SWEPT_PR))
    }

    /// The URL each gh command but the sweep's asked about, in order.
    fn gh_urls(&self) -> Vec<String> {
        let calls = self.cli.f.host.state().gh_calls.clone();
        calls.into_iter().filter_map(|c| c.get(2).cloned()).filter(|u| u != SWEPT_PR).collect()
    }

    /// main's exit status for drain with argv after DIR, each run ending by the next of outcomes; and what it printed.
    fn drain(&self, outcomes: Vec<Outcome>, argv: &[&str]) -> Drained {
        let dir = self.dir();
        let argv: Vec<&str> = ["drain", &dir, "--cwd", "/proj"].iter().copied().chain(argv.iter().copied()).collect();
        self.drain_argv(outcomes, &argv)
    }

    /// drain, the command line being argv.
    fn drain_argv(&self, outcomes: Vec<Outcome>, argv: &[&str]) -> Drained {
        self.drain_children(outcomes, argv, &in_process_child)
    }

    /// drain_argv, each child run by child in place of the fixture's (in_process_child).
    fn drain_children(&self, outcomes: Vec<Outcome>, argv: &[&str], child: &RunChild<'_>) -> Drained {
        let script = RefCell::new(VecDeque::from(outcomes));
        let workflow =
            |world: &Connected, state: RunState, pipeline: Pipeline, spec: Option<SpecFile>, commands: &RunCommands| {
                self.runs.borrow_mut().push((state.clone(), spec));
                self.commands.borrow_mut().push(commands.clone());
                let outcome = script.borrow_mut().pop_front().expect("a run scripted for each run drain starts");
                let mut state = state;
                // As Workflow::ended: a run's verdict is its state's.
                let ended = outcome(&mut state);
                save_as_left(world, &mut state, &ended);
                state.verdict = ended?;
                Ok(Ran { state, pipeline })
            };
        let command = self.cli.command(argv);
        let children = Played::by(child);
        let ended = self.cli.with_workflow(&workflow as &RunWorkflow<'_>, |world| {
            run_command(&command, &Connected { child_runs: &children, ..*world })
        });
        assert!(script.borrow().is_empty(), "every scripted run ran");
        let mut err: String = self.cli.f.told.lines().iter().map(|l| format!("{l}\n")).collect();
        self.cli.f.told.log.borrow_mut().clear();
        err.push_str(&std::mem::take(&mut *self.cli.err.borrow_mut()));
        assert!(!matches!(ended, Ok(Ended::Ran(_))), "drain ended as a run");
        let tail = RefCell::new(String::new());
        let status = exit_code(ended, &command, &|_| {}, &|t| tail.borrow_mut().push_str(t));
        err.push_str(&tail.into_inner());
        Drained { status, out: self.cli.take_out(), err }
    }

    /// The task of each run drain started, in order.
    fn tasks(&self) -> Vec<String> {
        self.runs.borrow().iter().map(|(s, _)| s.task.clone()).collect()
    }

    /// The id of the n-th run drain started.
    fn run_id(&self, n: usize) -> String {
        self.runs.borrow()[n].0.run_id.clone()
    }

    fn run_conflicts(&self, run_id: &str) -> Value {
        self.cli.saved(run_id).get("conflicts").cloned().unwrap()
    }

    /// refreshed_headers of the queue as drain reads it, in /proj, with gh's calls before it forgotten.
    fn refreshed(&self) -> Vec<(usize, Entries)> {
        let specs = read_queue(&self.dir()).unwrap();
        self.cli.f.host.state().gh_calls.clear();
        self.cli.with(|world| refreshed_headers(&specs, world, "/proj", &[], false)).unwrap().headers
    }

    /// The URL of each gh command, each a `gh pr view`.
    fn views(&self) -> Vec<String> {
        let calls = self.cli.f.host.state().gh_calls.clone();
        calls
            .into_iter()
            .map(|c| {
                assert_eq!(&c[..2], ["pr", "view"]);
                c[2].clone()
            })
            .collect()
    }
}

/// Save the run's state as Workflow leaves it once the run ended so, its verdict ended's when it has one: released,
/// with the error it stopped for when it failed or was interrupted; owned, its heartbeat fresh, by a live orchestrator
/// elsewhere when another took it over.
fn save_as_left(world: &Connected, state: &mut RunState, ended: &Result<Option<String>, Stopped>) {
    let elsewhere = r#"{"host": "elsewhere", "pid": 1, "started_at": "x"}"#;
    state.owner = None;
    match ended {
        Ok(verdict) => state.verdict = verdict.clone(),
        Err(Stopped::TakenOver(_)) => state.owner = Some(serde_json::from_str(elsewhere).unwrap()),
        Err(Stopped::Failed(e)) => state.error = Some(e.0.clone()),
        Err(Stopped::Interrupted) => state.error = Some("interrupted".into()),
    }
    world.with.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), true).unwrap();
}

fn some(text: &str) -> Option<String> {
    Some(text.to_string())
}

fn entries(pairs: &[(&'static str, &str)]) -> Entries {
    pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
}

#[test]
fn independent_specs_run_in_slug_order() {
    let d = Drain::new();
    d.sweepable();
    d.spec("b-second", &ready("Second"));
    d.spec("a-first", &ready("First"));
    let r = d.drain(vec![approved(PR_A, &[]), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.tasks(), ["First", "Second"]);
    assert_eq!(d.header("a-first"), (some(SPEC_IN_REVIEW), Some(d.run_id(0)), some(PR_A)));
    assert_eq!(d.header("b-second"), (some(SPEC_IN_REVIEW), Some(d.run_id(1)), some(PR_B)));
    let tail = format!(
        "a-first: ready-for-agent -> in-review  {PR_A}\nb-second: ready-for-agent -> in-review  {PR_B}\nall specs cleared\n"
    );
    assert!(r.out.ends_with(&tail), "{}", r.out);
    assert!(d.swept());
}

#[test]
fn an_approved_run_with_nothing_to_publish_leaves_its_spec_to_the_human() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let nothing: Outcome = Box::new(|state| {
        (state.nothing_to_publish, state.branch, state.phase) = (true, None, DONE.into());
        Ok(Some(APPROVE.into()))
    });
    let r = d.drain(vec![nothing], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(d.run_id(0)), None));
}

#[test]
fn each_run_is_a_run_spec_run_of_its_spec() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.drain(vec![approved(PR_A, &[])], &[]);
    let (state, given) = d.runs.borrow()[0].clone();
    // The run reads its spec once drain has written the Run: line naming it.
    let text = spec_text("First", Some(SPEC_READY), &[&format!("Run: {}", state.run_id)]);
    assert_eq!(given, Some(SpecFile { path: d.path("a"), text }));
    assert_eq!((state.phase.as_str(), state.pull_request, state.cwd.as_str()), ("build", true, "/proj"));
}

#[test]
fn each_run_is_a_child_run_of_its_spec_with_drains_flags_after_its_run_line() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let seen = RefCell::new(vec![]);
    let child = |world: &Connected, args: &[String]| {
        seen.borrow_mut().push((args.to_vec(), d.header("a")));
        in_process_child(world, args)
    };
    let dir = d.dir();
    let argv = ["drain", &dir, "--cwd", "/proj", "--max-rounds", "5", "--agent", "codex", "--no-watch-pr"];
    let r = d.drain_children(vec![approved(PR_A, &[])], &argv, &child);
    assert_eq!(r.status, 0, "{}", r.err);
    let run_id = d.run_id(0);
    let expected = [
        "run".to_string(),
        "--cwd=/proj".into(),
        "--max-rounds=5".into(),
        "--agent=codex".into(),
        "--workflow=default".into(),
        format!("--spec={}", d.path("a")),
        format!("--run-id={run_id}"),
        "--no-watch-pr".into(),
    ];
    assert_eq!(*seen.borrow(), [(expected.to_vec(), (some(SPEC_READY), Some(run_id.clone()), None))]);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id), some(PR_A)));
}

#[test]
fn a_child_that_saves_no_state_leaves_its_spec_to_the_human_with_its_exit_status() {
    use std::os::unix::process::ExitStatusExt;
    let ends: [(Result<i32, &str>, &str); 3] = [
        (Ok(2 << 8), "exit status: 2"),
        (Ok(9), "signal: 9 (SIGKILL)"),
        (Err("cannot run /gone/octoflow: No such file or directory"), "cannot run /gone/octoflow"),
    ];
    for (end, shown) in ends {
        let d = Drain::new();
        d.spec("a", &ready("First"));
        d.spec("b", &ready("Second"));
        let child = |_: &Connected, _: &[String]| match end {
            Ok(raw) => Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(raw) }),
            Err(e) => Err(OrchestratorError::new(e)),
        };
        let dir = d.dir();
        let r = d.drain_children(vec![], &["drain", &dir, "--cwd", "/proj"], &child);
        assert_eq!(r.status, EXIT_ERROR, "{shown}");
        // The Run: line drain wrote goes with the run that never was.
        assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), None, None));
        let line = format!(" saved no state ({shown}");
        assert!(r.err.starts_with("spec a: run ") && r.err.contains(&line), "{}", r.err);
        assert!(r.err.contains("a is ready-for-human\n"), "{}", r.err);
        assert_eq!(d.header("b"), (some(SPEC_READY), None, None));
        assert_eq!(r.out, "a: ready-for-agent -> ready-for-human\n");
    }
}

#[test]
fn a_ctrl_c_before_the_child_saves_its_run_removes_the_run_line_so_the_next_drain_runs_the_spec() {
    use std::os::unix::process::ExitStatusExt;
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let child = |_: &Connected, _: &[String]| {
        // The Ctrl-C reaches drain and its child, which exits before it saved a state.
        d.cli.f.interrupt.raise();
        Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(EXIT_INTERRUPTED << 8) })
    };
    let dir = d.dir();
    let r = d.drain_children(vec![], &["drain", &dir, "--cwd", "/proj"], &child);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    // The child printed nothing; drain's note names no run.
    assert_eq!(notes(&r.err), [format!("interrupted; {HERDR_KEEPS}")]);
    assert_eq!(d.text("a"), ready("First"));
    d.cli.f.interrupt.catch();
    let r = d.drain(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(d.run_id(0)), some(PR_A)));
}

#[test]
fn a_child_that_dies_after_saving_its_run_leaves_its_spec_to_the_human_as_a_crash_not_a_takeover() {
    use std::os::unix::process::ExitStatusExt;
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let child = |world: &Connected, args: &[String]| {
        // It saved its run as its owner, its beat fresh, and panicked.
        let run_id = args.iter().find_map(|a| a.strip_prefix("--run-id=")).unwrap();
        let mut state = RunState::new(run_id, "First", "/proj");
        state.phase = "build".into();
        let owner = format!(r#"{{"host": "{}", "pid": 4242, "started_at": "x"}}"#, world.with.machine.name());
        state.owner = Some(serde_json::from_str(&owner).unwrap());
        world.with.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), true).unwrap();
        Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(101 << 8) })
    };
    let dir = d.dir();
    let r = d.drain_children(vec![], &["drain", &dir, "--cwd", "/proj"], &child);
    assert_eq!(r.status, EXIT_ERROR);
    let (status, run, _) = d.header("a");
    let run_id = run.unwrap();
    assert_eq!(status, some(SPEC_FOR_HUMAN));
    let why = format!(
        "run {run_id}, on its Run: line, was left unreleased by its process 4242, which exited (exit status: 101)"
    );
    assert!(r.err.contains(&why), "{}", r.err);
    assert!(r.err.contains(&format!("octoflow resume {}", run_id.rsplit('-').next().unwrap())), "{}", r.err);
    assert!(!r.err.contains("stays ready-for-agent"), "{}", r.err);
    assert_eq!(d.header("b"), (some(SPEC_READY), None, None));
}

#[test]
fn the_run_line_is_written_before_the_run() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    let seen = Rc::new(RefCell::new(vec![]));
    let (dd, s) = (Rc::clone(&d), Rc::clone(&seen));
    d.drain(vec![after(move || s.borrow_mut().push(dd.header("a")), approved(PR_A, &[]))], &[]);
    assert_eq!(*seen.borrow(), [(some(SPEC_READY), Some(d.run_id(0)), None)]);
}

#[test]
fn an_edit_made_while_a_spec_runs_is_kept() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let dd = Rc::clone(&d);
    let edit = move || {
        // The human adds to a's body, and holds b back, while a runs.
        let path = dd.path("a");
        let text = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{text}A note added during the run.\n")).unwrap();
        dd.spec("b", &spec_text("Second", Some("needs-info"), &[]));
    };
    let r = d.drain(vec![after(edit, approved(PR_A, &[]))], &[]);
    assert_eq!(r.status, 0);
    assert_eq!(d.runs.borrow().len(), 1);
    assert!(d.text("a").ends_with("A note added during the run.\n"));
    assert_eq!(d.status_pr("a"), (some(SPEC_IN_REVIEW), some(PR_A)));
    assert_eq!(d.text("b"), spec_text("Second", Some("needs-info"), &[]));
}

#[test]
fn a_spec_deleted_while_another_runs_is_skipped() {
    let d = Rc::new(Drain::new());
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    let dd = Rc::clone(&d);
    let r = d.drain(vec![after(move || dd.remove("b"), approved(PR_A, &[])), approved(PR_B, &[])], &[]);
    // b was ready-for-agent when drain last read it, so it is left, gone, and the drain does not end cleared.
    assert_eq!(r.status, EXIT_WAITING);
    assert_eq!(d.tasks(), ["First", "Third"]);
    assert_eq!(r.err.matches(&format!("b: {}; not running it\n", d.gone("b"))).count(), 1, "{}", r.err);
    assert!(!r.out.contains("all specs cleared"));
    let tail = format!("c: ready-for-agent -> in-review  {PR_B}\nb: gone ({})\n", d.gone("b"));
    assert!(r.out.ends_with(&tail), "{}", r.out);
}

#[test]
fn the_running_spec_deleted_during_its_run_is_not_recorded() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let dd = Rc::clone(&d);
    let r = d.drain(vec![after(move || dd.remove("a"), approved(PR_A, &[])), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, EXIT_WAITING);
    assert_eq!(d.runs.borrow().len(), 2);
    assert!(!std::path::Path::new(&d.path("a")).exists());
    let line = format!("a: {}; not recording Status: in-review, PR: {PR_A}\n", d.gone("a"));
    assert!(r.err.contains(&line), "{}", r.err);
    assert!(!r.err.contains("not running it"));
    assert_eq!(d.status_pr("b"), (some(SPEC_IN_REVIEW), some(PR_B)));
    let tail =
        format!("a: ready-for-agent -> gone\nb: ready-for-agent -> in-review  {PR_B}\na: gone ({})\n", d.gone("a"));
    assert!(r.out.ends_with(&tail), "{}", r.out);
}

#[test]
fn the_running_spec_emptied_during_a_failed_run_is_not_recorded() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    let dd = Rc::clone(&d);
    let failed = raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")));
    let r = d.drain(vec![after(move || dd.spec("a", ""), failed)], &[]);
    let run_id = d.run_id(0);
    let why = format!("spec file {} is empty", d.path("a"));
    assert_eq!(r.status, EXIT_ERROR);
    assert_eq!(d.text("a"), "");
    assert!(r.err.contains("error: the Builder's pane is gone\n"), "{}", r.err);
    assert!(r.err.contains(&format!("octoflow resume {}", run_id.rsplit('-').next().unwrap())), "{}", r.err);
    assert!(r.err.contains(&format!("a: {why}; not recording Status: ready-for-human\n")), "{}", r.err);
    assert!(!r.err.contains("a is ready-for-human"));
    assert_eq!(r.out, "a: ready-for-agent -> gone\n");
}

#[test]
fn a_spec_deleted_before_its_run_line_is_written_is_not_run() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let mut specs = SpecBacklog::new(read_queue(&d.dir()).unwrap());
    // The human deletes the spec after drain read it, just before start_run writes its Run: line.
    d.remove("a");
    let args = match d.cli.command(&["drain", &d.dir(), "--cwd", "/proj"]) {
        crate::cli::Command::Drain(args) => args,
        other => panic!("{other:?}"),
    };
    let workflow =
        |_: &Connected, _: RunState, _: Pipeline, _: Option<SpecFile>, _: &RunCommands| -> Result<Ran, Stopped> {
            panic!("a run started")
        };
    let started =
        d.cli.with_workflow(&workflow, |world| start_run(&args, world, &mut specs, 0, None).map(|s| s.is_none()));
    assert!(matches!(started, Ok(true)));
    let log = d.cli.f.told.lines();
    let [line] = &log[..] else { panic!("{log:?}") };
    let prefix = format!("a: {}; not recording Run: ", d.gone("a"));
    let run_id = line.strip_prefix(&prefix).unwrap_or_else(|| panic!("{line}"));
    assert_eq!(run_id.len(), "20261024-100000-aaaaaa".len(), "{line}");
    assert!(!specs.queue[0].changed);
    let status = d.cli.with(|world| drain_end(&specs.queue, &specs.by_slug, world));
    assert_eq!((status, d.cli.take_out()), (EXIT_WAITING, format!("a: gone ({})\n", d.gone("a"))));
}

#[test]
fn a_blocker_deleted_mid_drain_is_shown_gone_without_its_pull_request() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &spec_text("Second", Some(SPEC_IN_REVIEW), &[&format!("PR: {PR_B}")]));
    d.spec("c", &spec_text("Third", Some(SPEC_READY), &["Blocked by: b"]));
    d.pull_request(PR_B, "OPEN", &[]);
    let dd = Rc::clone(&d);
    let r = d.drain(vec![after(move || dd.remove("b"), approved(PR_A, &[]))], &[]);
    assert_eq!(r.status, EXIT_WAITING);
    assert_eq!(r.err.matches(&format!("b: {}; gone\n", d.gone("b"))).count(), 1, "{}", r.err);
    assert!(!r.err.contains("not running it"));
    assert!(r.out.ends_with(&format!("c waits on:\n    b: gone ({})\n", d.gone("b"))), "{}", r.out);
    assert!(!r.out.contains(PR_B));
}

#[test]
fn a_done_spec_deleted_mid_drain_is_logged_once() {
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    d.spec("c", &spec_text("Third", Some(SPEC_DONE), &[]));
    let dd = Rc::clone(&d);
    let r = d.drain(vec![after(move || dd.remove("c"), approved(PR_A, &[])), approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0);
    assert_eq!(r.err.matches("c: ").count(), 1, "{}", r.err);
    assert!(r.err.contains(&format!("c: {}; gone\n", d.gone("c"))));
    assert!(!r.err.contains("not running it"));
    assert!(r.out.ends_with("all specs cleared\n"), "{}", r.out);
}

#[test]
fn a_spec_emptied_then_restored_is_run() {
    let d = Rc::new(Drain::new());
    for (slug, title) in [("a", "First"), ("b", "Second"), ("c", "Third")] {
        d.spec(slug, &ready(title));
    }
    let (d1, d2) = (Rc::clone(&d), Rc::clone(&d));
    let r = d.drain(
        vec![
            after(move || d1.spec("b", ""), approved(PR_A, &[])),
            after(move || d2.spec("b", &ready("Second")), approved(PR_B, &[])),
            approved(PR_B, &[]),
        ],
        &[],
    );
    assert_eq!(r.status, 0);
    assert_eq!(d.tasks(), ["First", "Third", "Second"]);
    let line = format!("b: spec file {} is empty; not running it\n", d.path("b"));
    assert_eq!(r.err.matches(&line).count(), 1, "{}", r.err);
    assert_eq!(d.status_pr("b"), (some(SPEC_IN_REVIEW), some(PR_B)));
    let tail = format!(
        "b: ready-for-agent -> in-review  {PR_B}\nc: ready-for-agent -> in-review  {PR_B}\nall specs cleared\n"
    );
    assert!(r.out.ends_with(&tail), "{}", r.out);
}

#[test]
fn a_gone_spec_change_line_ends_gone() {
    let d = Drain::new();
    let file = SpecFile { path: d.path("a"), text: ready("A") };
    let was = some(SPEC_READY);
    let mut spec = Queued {
        slug: "a".into(),
        kind: Kind::Spec,
        file,
        blockers: vec![],
        unread: vec![],
        was,
        changed: false,
        gone: None,
    };
    let told = crate::workflow::fixture::Told::default();
    assert!(spec.update(&entries(&[(STATUS_KEY, SPEC_IN_REVIEW), (PR_KEY, PR_A)]), false, &told).unwrap());
    assert!(!spec.reread());
    assert_eq!(spec.change_line(), "a: ready-for-agent -> gone");
}

#[test]
fn a_change_line_of_a_spec_without_a_status_says_so() {
    // No Status: line, or an empty one.
    for was in [None, some("")] {
        let d = Drain::new();
        let file = SpecFile { path: d.path("a"), text: ready("A") };
        let mut spec = Queued {
            slug: "a".into(),
            kind: Kind::Spec,
            file,
            blockers: vec![],
            unread: vec![],
            was: was.clone(),
            changed: false,
            gone: None,
        };
        let told = crate::workflow::fixture::Told::default();
        assert!(spec.update(&entries(&[(STATUS_KEY, SPEC_IN_REVIEW)]), false, &told).unwrap());
        assert_eq!(spec.change_line(), "a: no status -> in-review", "{was:?}");
    }
}

#[test]
fn a_blocked_by_line_naming_no_blocker() {
    for line in ["Blocked by: -", "Blocked by: none", "Blocked by: None"] {
        let d = Drain::new();
        d.spec("a", &spec_text("First", Some(SPEC_READY), &[line]));
        let r = d.drain(vec![approved(PR_A, &[])], &[]);
        assert_eq!((r.status, d.runs.borrow().len()), (0, 1), "{line}");
    }
}

#[test]
fn a_run_taken_over_leaves_its_spec_for_the_next_drain() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let taken = Stopped::TakenOver(OrchestratorError::new("run x was taken over by host 1"));
    let r = d.drain(vec![raising(taken)], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    let (status, run, _) = d.header("a");
    assert_eq!((status, run), (some(SPEC_READY), Some(d.run_id(0))));
    assert!(r.err.contains("error: run x was taken over by host 1\n"), "{}", r.err);
    assert!(r.err.contains("a stays ready-for-agent; run drain again once that run has ended"), "{}", r.err);
    // Drain's own reason, which names the orchestrator that drives the run now.
    let why = format!("spec a: run {}, on its Run: line, is running (pid 1 on elsewhere, beat 0s ago)", d.run_id(0));
    assert!(r.err.contains(&why), "{}", r.err);
    assert!(!r.err.contains("resume its run"));
}

#[test]
fn a_run_taken_over_from_a_child_interrupted_alone_stops_the_drain_as_taken_over() {
    use std::os::unix::process::ExitStatusExt;
    let d = Drain::new();
    d.spec("a", &ready("First"));
    // The child ends interrupted, as a signal to it alone ends it, while another orchestrator drives its run.
    let child = |world: &Connected, args: &[String]| {
        in_process_child(world, args)?;
        Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(EXIT_INTERRUPTED << 8) })
    };
    let taken = Stopped::TakenOver(OrchestratorError::new("run x was taken over by host 1"));
    let dir = d.dir();
    let r = d.drain_children(vec![raising(taken)], &["drain", &dir, "--cwd", "/proj"], &child);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert_eq!(d.header("a").0, some(SPEC_READY));
    assert!(r.err.contains("a stays ready-for-agent"), "{}", r.err);
}

#[test]
fn a_watched_run_an_earlier_drain_left_finished_marks_its_spec_done_without_asking_gh() {
    let run_id = "20261024-100000-aaaaaa";
    let d = Drain::new();
    d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
    let fields = [
        ("phase", Value::from(DONE)),
        ("verdict", Value::from(APPROVE)),
        ("pr_url", Value::from(PR_A)),
        ("watch_pr", Value::from(true)),
    ];
    d.saved_run("a", run_id, 10_000, &fields);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.status_pr("a"), (some(SPEC_DONE), some(PR_A)));
    assert_eq!(d.gh_urls(), Vec::<String>::new());
}

#[test]
fn a_symlinked_spec_stays_a_link_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let d = Drain::new();
    let target = format!("{}/elsewhere.md", d.dir());
    std::fs::write(&target, ready("First")).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::create_dir(format!("{}/a", d.dir())).unwrap();
    std::os::unix::fs::symlink(&target, d.path("a")).unwrap();
    d.drain(vec![approved(PR_A, &[])], &[]);
    assert!(std::fs::symlink_metadata(d.path("a")).unwrap().file_type().is_symlink());
    assert_eq!(d.status_pr("a"), (some(SPEC_IN_REVIEW), some(PR_A)));
    assert_eq!(std::fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_blocked_spec_waits_for_its_blockers_pull_request() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a"]));
    let r = d.drain(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, EXIT_WAITING);
    assert_eq!(d.runs.borrow().len(), 1);
    assert_eq!(d.status_pr("a"), (some(SPEC_IN_REVIEW), some(PR_A)));
    assert_eq!(d.header("b"), (some(SPEC_READY), None, None));
    assert!(r.out.ends_with(&format!("b waits on:\n    a: in-review  {PR_A}\n")), "{}", r.out);
}

#[test]
fn a_watched_run_marks_its_spec_done_so_what_it_blocks_runs_in_the_same_drain() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a"]));
    let r = d.drain(vec![approved(PR_A, &[]), approved(PR_B, &[])], &["--watch-pr"]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.tasks(), ["First", "Second"]);
    assert_eq!(d.status_pr("a"), (some(SPEC_DONE), some(PR_A)));
    assert_eq!(d.status_pr("b"), (some(SPEC_DONE), some(PR_B)));
}

#[test]
fn the_next_drain_follows_the_blockers_pull_request() {
    let cases: [(&str, bool, i32, &str, &str); 3] = [
        ("MERGED", true, 0, SPEC_DONE, SPEC_IN_REVIEW),
        ("OPEN", false, EXIT_WAITING, SPEC_IN_REVIEW, SPEC_READY),
        ("CLOSED", false, EXIT_WAITING, SPEC_FOR_HUMAN, SPEC_READY),
    ];
    for (pr_state, runs, exit_code, a_after, b_after) in cases {
        let d = Drain::new();
        let header = ["Run: 20261024-100000-aaaaaa", &format!("PR: {PR_A}")];
        d.spec("a", &spec_text("First", Some(SPEC_IN_REVIEW), &header));
        d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a/spec.md"]));
        d.pull_request(PR_A, pr_state, &[]);
        let outcomes = if runs { vec![approved(PR_B, &[])] } else { vec![] };
        let r = d.drain(outcomes, &[]);
        assert_eq!(r.status, exit_code, "{pr_state}: {}", r.err);
        assert_eq!((d.header("a").0, d.header("b").0), (some(a_after), some(b_after)), "{pr_state}");
        assert_eq!(d.runs.borrow().len(), usize::from(runs));
        if pr_state == "OPEN" {
            assert!(!r.out.contains("->"), "{}", r.out);
        } else {
            assert!(r.out.contains(&format!("a: in-review -> {a_after}  {PR_A}\n")), "{}", r.out);
        }
    }
}

#[test]
fn a_run_that_does_not_succeed_stops_the_drain() {
    let cases: [(fn() -> Outcome, i32); 3] = [
        (|| ended(CHANGES_REQUESTED), EXIT_CHANGES_REQUESTED),
        (|| ended(QUALITY_GATE_FAILED), EXIT_CHANGES_REQUESTED),
        (|| approved(PR_A, &["x.py"]), EXIT_CONFLICT),
    ];
    for (outcome, exit_code) in cases {
        let d = Drain::new();
        d.spec("a", &ready("First"));
        d.spec("b", &ready("Second"));
        let r = d.drain(vec![outcome()], &[]);
        assert_eq!(r.status, exit_code);
        assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(d.run_id(0)), some(PR_A)));
        assert_eq!(d.header("b"), (some(SPEC_READY), None, None));
        assert!(r.out.contains(&format!("a: ready-for-agent -> ready-for-human  {PR_A}\n")), "{}", r.out);
        assert!(!r.out.contains("all specs cleared"));
    }
}

#[test]
fn a_failed_run_stops_the_drain_with_its_resume_command() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let r = d.drain(vec![raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")))], &[]);
    let run_id = d.run_id(0);
    assert_eq!(r.status, EXIT_ERROR);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id.clone()), None));
    assert_eq!(d.header("b"), (some(SPEC_READY), None, None));
    assert!(r.err.contains("error: the Builder's pane is gone\n"), "{}", r.err);
    assert!(r.err.contains(&format!("octoflow resume {}", run_id.rsplit('-').next().unwrap())), "{}", r.err);
    assert!(r.err.contains("a is ready-for-human\n"), "{}", r.err);
    assert_eq!(r.out, "a: ready-for-agent -> ready-for-human\n");
}

#[test]
fn an_interrupted_run_keeps_its_spec_ready_with_its_run() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let dir = d.dir();
    let r = d.drain_argv(vec![raising(Stopped::Interrupted)], &["drain", &dir, "--machine", "m", "--cwd", "~/p"]);
    let run_id = d.run_id(0);
    assert_eq!(r.status, EXIT_INTERRUPTED);
    assert_eq!(d.header("a"), (some(SPEC_READY), Some(run_id.clone()), None));
    let key = run_id.rsplit('-').next().unwrap();
    assert!(r.err.contains(&format!("resume with: octoflow resume {key} --machine m --cwd '~/p'")), "{}", r.err);
    // The run's own hints, such as one to close another run, name the drain's project too.
    assert_eq!(
        d.commands.borrow()[0].on_run("close", &run_id),
        format!("octoflow close {key} --machine m --cwd '~/p'")
    );
    // Its Run: line is a change drain made, printed though the drain was interrupted.
    assert_eq!(r.out, "a: ready-for-agent -> ready-for-agent\n");
}

#[test]
fn one_ctrl_c_of_a_run_that_saved_its_state_prints_its_childs_note_alone() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let r = d.drain(vec![raising(Stopped::Interrupted)], &[]);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    let key = d.run_id(0).rsplit('-').next().unwrap().to_string();
    assert_eq!(notes(&r.err), [format!("interrupted; {HERDR_KEEPS}; resume with: octoflow resume {key} --cwd /proj")]);
}

#[test]
fn a_ctrl_c_as_a_run_that_saved_its_state_fails_on_its_own_prints_drains_note_naming_it() {
    use std::os::unix::process::ExitStatusExt;
    let d = Drain::new();
    d.spec("a", &ready("First"));
    // The child fails after saving its state, printing its error and no note, as the Ctrl-C reaches drain.
    let child = |world: &Connected, args: &[String]| {
        in_process_child(world, args)?;
        d.cli.f.interrupt.raise();
        Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(EXIT_ERROR << 8) })
    };
    let failed = raising(Stopped::Failed(OrchestratorError::new("the Builder's pane is gone")));
    let dir = d.dir();
    let r = d.drain_children(vec![failed], &["drain", &dir, "--cwd", "/proj"], &child);
    assert_eq!(r.status, EXIT_INTERRUPTED, "{}", r.err);
    let key = d.run_id(0).rsplit('-').next().unwrap().to_string();
    assert_eq!(notes(&r.err), [format!("interrupted; {HERDR_KEEPS}; resume with: octoflow resume {key} --cwd /proj")]);
}

#[test]
fn a_ctrl_c_between_runs_stops_the_drain_with_the_changes_printed() {
    // A Ctrl-C that no run took.
    let d = Rc::new(Drain::new());
    d.spec("a", &ready("First"));
    d.spec("b", &ready("Second"));
    let dd = Rc::clone(&d);
    let r = d.drain(vec![after(move || dd.cli.f.interrupt.raise(), approved(PR_A, &[]))], &[]);
    assert_eq!(r.status, EXIT_INTERRUPTED);
    assert_eq!(d.tasks(), ["First"]);
    assert_eq!(r.out, format!("APPROVE: {PR_A}\na: ready-for-agent -> in-review  {PR_A}\n"));
    assert!(r.err.ends_with("interrupted; the role agents keep running in herdr\n"), "{}", r.err);
}

#[test]
fn a_finished_run_on_the_run_line_is_taken_up_without_a_new_run() {
    let pr_a = || ("pr_url", Value::from(PR_A));
    let verdict = |v: &str| ("verdict", Value::from(v));
    let cases: [(Fields, &str, Option<&str>); 5] = [
        (vec![verdict(APPROVE), pr_a()], SPEC_IN_REVIEW, Some(PR_A)),
        (vec![verdict(FINISHED), pr_a()], SPEC_IN_REVIEW, Some(PR_A)),
        (
            vec![verdict(APPROVE), pr_a(), ("conflicts", Value::Array(vec![Value::from("x.py")]))],
            SPEC_FOR_HUMAN,
            Some(PR_A),
        ),
        (vec![verdict(CHANGES_REQUESTED), pr_a()], SPEC_FOR_HUMAN, Some(PR_A)),
        (vec![verdict(CHANGES_REQUESTED)], SPEC_FOR_HUMAN, None),
    ];
    for (mut fields, spec_after, pr) in cases {
        let d = Drain::new();
        d.spec("a", &spec_text("First", Some(SPEC_READY), &["Run: 20261024-100000-aaaaaa"]));
        fields.push(("phase", Value::from(DONE)));
        d.saved_run("a", "20261024-100000-aaaaaa", 10_000, &fields);
        d.pull_request(PR_A, "OPEN", &[]);
        let r = d.drain(vec![], &[]);
        assert_eq!(d.header("a"), (some(spec_after), some("20261024-100000-aaaaaa"), pr.map(String::from)));
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(r.out.contains(&format!("a: ready-for-agent -> {spec_after}")), "{}", r.out);
    }
}

#[test]
fn a_finished_runs_pull_request_is_followed_in_the_same_pass() {
    let run_id = "20261024-100000-aaaaaa";
    for (pr_state, spec_after) in [("MERGED", SPEC_DONE), ("CLOSED", SPEC_FOR_HUMAN), ("OPEN", SPEC_IN_REVIEW)] {
        let d = Drain::new();
        d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
        let fields = [("phase", Value::from(DONE)), ("verdict", Value::from(APPROVE)), ("pr_url", Value::from(PR_A))];
        d.saved_run("a", run_id, 10_000, &fields);
        d.pull_request(PR_A, pr_state, &[]);
        assert_eq!(d.refreshed(), [(0, entries(&[(STATUS_KEY, spec_after), (PR_KEY, PR_A)]))], "{pr_state}");
        assert_eq!(d.views(), [PR_A]);
    }
}

#[test]
fn one_drain_marks_a_merged_finished_run_done_and_runs_its_dependant() {
    let d = Drain::new();
    let run_id = "20261024-100000-aaaaaa";
    d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a"]));
    let fields = [("phase", Value::from(DONE)), ("verdict", Value::from(APPROVE)), ("pr_url", Value::from(PR_A))];
    d.saved_run("a", run_id, 10_000, &fields);
    d.pull_request(PR_A, "MERGED", &[]);
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!(r.status, 0);
    assert_eq!(r.out, format!("a: ready-for-agent -> done  {PR_A}\nwould run, in order: b\n"));
    assert_eq!(d.header("a"), (some(SPEC_READY), some(run_id), None));
    let r = d.drain(vec![approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_DONE), some(run_id), some(PR_A)));
    assert_eq!(d.tasks(), ["Second"]);
    assert_eq!(d.status_pr("b"), (some(SPEC_IN_REVIEW), some(PR_B)));
}

/// Spec a, of status, whose run with verdict opened PR_A over a conflict in x.py, and what gh says of PR_A: OPEN, a
/// draft and MERGEABLE unless pr says otherwise, its body the warning and a line. The run's id.
fn conflicted_spec(d: &Drain, status: &str, verdict: &str, pr: &[(&str, Value)]) -> String {
    let run_id = "20261024-100000-aaaaaa";
    d.spec("a", &spec_text("First", Some(status), &[&format!("Run: {run_id}"), &format!("PR: {PR_A}")]));
    let fields = [
        ("phase", Value::from(DONE)),
        ("verdict", Value::from(verdict)),
        ("pr_url", Value::from(PR_A)),
        ("base", Value::from(BASE_COMMIT)),
        ("base_branch", Value::from("main")),
        ("conflicts", Value::Array(vec![Value::from("x.py")])),
    ];
    d.saved_run("a", run_id, 10_000, &fields);
    let body = format!("{}\n\nOpened by run {run_id}.\n", conflict_warning("main", &["x.py".to_string()]));
    let mut all =
        vec![("isDraft", Value::Bool(true)), ("mergeable", Value::from("MERGEABLE")), ("body", Value::from(body))];
    all.extend(pr.iter().cloned());
    let state = pr.iter().find(|(k, _)| *k == "state").map_or("OPEN".to_string(), |(_, v)| v.text());
    d.pull_request(PR_A, &state, &all);
    run_id.to_string()
}

#[test]
fn a_spec_for_the_human_only_for_its_conflict_goes_to_review_once_refresh_clears_it() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)));
    assert!(r.out.contains(&format!("a: ready-for-human -> in-review  {PR_A}\n")), "{}", r.out);
    assert!(r.err.contains(&format!("{run_id}: conflict cleared, ready for review  {PR_A}\n")), "{}", r.err);
    let body = format!("Opened by run {run_id}.\n");
    let edits = [PrEdit::Body { url: PR_A.into(), body }, PrEdit::Ready { url: PR_A.into() }];
    assert_eq!(d.cli.f.host.state().pr_edits, edits);
    assert_eq!(d.run_conflicts(&run_id), Value::Array(vec![]));
}

#[test]
fn a_spec_for_the_human_stays_when_its_run_did_not_succeed_or_still_conflicts() {
    let cases: [(&str, (&str, &str), usize); 3] = [
        (CHANGES_REQUESTED, ("", ""), 1),
        (APPROVE, ("mergeable", "CONFLICTING"), 0),
        (APPROVE, ("state", "CLOSED"), 0),
    ];
    for (verdict, (key, value), edits) in cases {
        let d = Drain::new();
        let pr: Vec<(&str, Value)> = if key.is_empty() { vec![] } else { vec![(key, Value::from(value))] };
        let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, verdict, &pr);
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id), some(PR_A)));
        assert!(!r.out.contains("a: "), "{}", r.out);
        let made = d.cli.f.host.state().pr_edits.clone();
        assert_eq!(made.len(), edits, "{made:?}");
        assert!(made.iter().all(|e| matches!(e, PrEdit::Body { .. })));
    }
}

#[test]
fn a_run_whose_description_is_refused_leaves_its_spec_and_the_drain_goes_on() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    d.cli.f.host.state().secret_texts = vec!["Opened by".into()];
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &[]));
    let r = d.drain(vec![approved(PR_B, &[])], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert!(r.err.contains(&format!("{run_id}: the description of {PR_A} was not edited: ")), "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id.clone()), some(PR_A)));
    assert_eq!(d.run_conflicts(&run_id), serde_json::json!(["x.py"]));
    assert_eq!(d.header("b").0, some(SPEC_IN_REVIEW));
    assert_eq!(d.cli.f.host.state().pr_edits, []);
}

#[test]
fn an_in_review_specs_run_is_refreshed_too() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_IN_REVIEW, APPROVE, &[]);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)));
    assert_eq!(d.run_conflicts(&run_id), Value::Array(vec![]));
    assert_eq!(r.out, "all specs cleared\n");
}

#[test]
fn a_conflicted_run_an_earlier_release_saved_is_left_saying_why() {
    // Its state.json has no format (crate::state::format_problem): no refresh, and the spec stays as it is.
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    let Value::Object(mut saved) = d.cli.saved(&run_id) else { unreachable!("a state is saved as an object") };
    saved.shift_remove("format");
    d.cli.save(&Value::Object(saved.clone()), 10_000);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id.clone()), some(PR_A)));
    let problem = crate::state::format_problem(&saved).unwrap();
    assert!(r.err.contains(&format!("{run_id}: {problem}; a is left as it is\n")), "{}", r.err);
    assert!(d.cli.f.host.state().pr_edits.is_empty() && d.views().is_empty());
    assert_eq!(d.cli.saved(&run_id), Value::Object(saved));
}

#[test]
fn an_in_review_spec_whose_refresh_finds_its_pull_request_merged_is_done_asking_gh_once() {
    let d = Drain::new();
    conflicted_spec(&d, SPEC_IN_REVIEW, APPROVE, &[("state", Value::from("MERGED"))]);
    assert_eq!(d.refreshed(), [(0, entries(&[(STATUS_KEY, SPEC_DONE)]))]);
    assert_eq!(d.views(), [PR_A]);
}

#[test]
fn a_spec_for_the_human_whose_conflict_clears_has_one_entry_and_gh_asked_once() {
    let d = Drain::new();
    conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    assert_eq!(d.refreshed(), [(0, entries(&[(STATUS_KEY, SPEC_IN_REVIEW), (PR_KEY, PR_A)]))]);
    assert_eq!(d.views(), [PR_A]);
}

#[test]
fn a_spec_for_the_human_whose_refresh_finds_its_pull_request_merged_is_done_asking_gh_once() {
    let d = Drain::new();
    conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[("state", Value::from("MERGED"))]);
    assert_eq!(d.refreshed(), [(0, entries(&[(STATUS_KEY, SPEC_DONE)]))]);
    assert_eq!(d.views(), [PR_A]);
}

#[test]
fn a_refresh_of_another_pull_request_than_the_spec_s_settles_nothing_by_it() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_IN_REVIEW, APPROVE, &[("state", Value::from("MERGED"))]);
    d.spec("a", &spec_text("First", Some(SPEC_IN_REVIEW), &[&format!("Run: {run_id}"), &format!("PR: {PR_B}")]));
    d.pull_request(PR_B, "OPEN", &[]);
    assert_eq!(d.refreshed(), []);
    assert_eq!(d.views(), [PR_A, PR_B]);
}

#[test]
fn a_spec_for_the_human_whose_conflict_refresh_cleared_first_goes_to_review_then_done() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    let refreshed = d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None));
    assert_eq!(refreshed.unwrap(), 0);
    assert_eq!(d.run_conflicts(&run_id), Value::Array(vec![]));
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)));
    assert!(r.out.contains(&format!("a: ready-for-human -> in-review  {PR_A}\n")), "{}", r.out);
    d.pull_request(PR_A, "MERGED", &[]);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_DONE), Some(run_id), some(PR_A)));
}

#[test]
fn a_spec_for_the_human_whose_conflict_refresh_cleared_stays_unless_its_run_succeeded_and_its_pr_is_open() {
    // The verdict, the pull request's state as gh gives it after the refresh, and the spec's status that leaves.
    let cases = [
        (APPROVE, "CLOSED", SPEC_FOR_HUMAN),
        (APPROVE, "MERGED", SPEC_DONE),
        (CHANGES_REQUESTED, "OPEN", SPEC_FOR_HUMAN),
        (CHANGES_REQUESTED, "MERGED", SPEC_DONE),
    ];
    for (verdict, pr_state, spec_after) in cases {
        let d = Drain::new();
        let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, verdict, &[]);
        d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
        d.pull_request(PR_A, pr_state, &[]);
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert_eq!(d.header("a"), (some(spec_after), Some(run_id), some(PR_A)), "{verdict} {pr_state}");
    }
}

#[test]
fn a_spec_for_the_human_whose_pull_request_refresh_found_merged_or_closed_is_settled_by_the_next_drain() {
    // The pull request's state as refresh finds it, and the spec's status the drain after it leaves.
    for (pr_state, spec_after) in [("MERGED", SPEC_DONE), ("CLOSED", SPEC_FOR_HUMAN)] {
        let d = Drain::new();
        let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[("state", Value::from(pr_state))]);
        d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
        assert_eq!(d.run_conflicts(&run_id), Value::Array(vec![]), "{pr_state}");
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert_eq!(d.header("a"), (some(spec_after), Some(run_id.clone()), some(PR_A)), "{pr_state}");
        assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::Null), "{pr_state}");
    }
}

/// Spec a set back to SPEC_FOR_HUMAN by the human, its Run: and PR: lines kept.
fn set_back_for_human(d: &Drain, run_id: &str) {
    d.spec("a", &spec_text("First", Some(SPEC_FOR_HUMAN), &[&format!("Run: {run_id}"), &format!("PR: {PR_A}")]));
}

#[test]
fn a_spec_the_human_sets_back_after_drain_took_up_its_cleared_conflict_is_left() {
    // Whether refresh cleared the conflict by hand before the first drain, or that drain's own refresh did.
    for by_hand in [true, false] {
        let d = Drain::new();
        let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
        if by_hand {
            d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
        }
        let r = d.drain(vec![], &[]);
        assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)), "{by_hand} {}", r.err);
        set_back_for_human(&d, &run_id);
        d.cli.f.host.state().gh_calls.clear();
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id), some(PR_A)), "{by_hand}");
        assert_eq!(d.gh_urls(), Vec::<String>::new(), "{by_hand}");
    }
}

#[test]
fn a_ready_spec_whose_finished_run_refresh_cleared_is_left_once_the_human_sets_it_back() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
    // As an interrupted drain leaves it: ready, with the Run: line of its finished run.
    d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
    let r = d.drain(vec![], &[]);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)), "{}", r.err);
    set_back_for_human(&d, &run_id);
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id), some(PR_A)));
}

#[test]
fn a_dry_run_leaves_a_conflict_refresh_cleared_for_the_next_drain() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
    let r = d.drain(vec![], &["--dry-run"]);
    assert!(r.out.contains(&format!("a: ready-for-human -> in-review  {PR_A}\n")), "{}", r.out);
    assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::from(PR_A)));
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)));
    assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::Null));
}

#[test]
fn a_conflict_refresh_cleared_whose_pull_request_gh_cannot_tell_is_logged_and_kept_for_the_next_drain() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
    let unreachable =
        Completed { status: 1, stdout: String::new(), stderr: "Could not resolve to a PullRequest".into() };
    d.cli.f.host.state().pull_requests.insert(PR_A.into(), FakePr::Fails(unreachable));
    // Each drain while gh cannot tell goes on, says why the spec stays, and keeps the record.
    for _ in 0..2 {
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(r.err.contains(&format!("{run_id}: cannot ask gh about {PR_A}")), "{}", r.err);
        assert_eq!(d.header("a"), (some(SPEC_FOR_HUMAN), Some(run_id.clone()), some(PR_A)));
        assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::from(PR_A)));
    }
    d.pull_request(PR_A, "OPEN", &[]);
    let r = d.drain(vec![], &[]);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)), "{}", r.err);
    assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::Null));
}

#[test]
fn a_drain_that_fails_later_in_its_pass_keeps_the_conflict_refresh_cleared() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
    // Spec b, after a, fails the pass: its Run: line names no run.
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Run: 20261024-100000-bbbbbb"]));
    let before = d.text("a");
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert_eq!(d.text("a"), before);
    assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::from(PR_A)));
    std::fs::remove_dir_all(format!("{}/b", d.dir())).unwrap();
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, 0, "{}", r.err);
    assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)));
    assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::Null));
}

#[test]
fn a_spec_gone_before_its_move_is_written_keeps_its_runs_conflict_refresh_cleared() {
    // Deleted, or emptied, while the pass asks gh about pull requests.
    for emptied in [false, true] {
        let d = Drain::new();
        let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
        d.cli.with(|world| crate::cli::refresh::refresh_command(world, "/proj", None)).unwrap();
        let (path, text) = (d.path("a"), d.text("a"));
        let gone_path = path.clone();
        d.cli.f.host.state().run_states_with = Some(Box::new(move |_: &str| {
            if emptied {
                std::fs::write(&gone_path, "").unwrap()
            } else {
                let _ = std::fs::remove_file(&gone_path);
            }
            None
        }));
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, 0, "{}", r.err);
        assert!(r.err.contains("a: ") && r.err.contains("not recording Status: in-review"), "{}", r.err);
        assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::from(PR_A)), "{emptied}");
        // Back again, the spec is taken up by the next drain.
        d.cli.f.host.state().run_states_with = None;
        std::fs::write(&path, &text).unwrap();
        let r = d.drain(vec![], &[]);
        assert_eq!(d.header("a"), (some(SPEC_IN_REVIEW), Some(run_id.clone()), some(PR_A)), "{emptied} {}", r.err);
        assert_eq!(d.cli.saved(&run_id).get("conflict_cleared"), Some(&Value::Null), "{emptied}");
    }
}

#[test]
fn a_spec_for_the_human_whose_run_never_conflicted_stays_and_gh_is_not_asked() {
    let d = Drain::new();
    let run_id = "20261024-100000-aaaaaa";
    d.spec("a", &spec_text("First", Some(SPEC_FOR_HUMAN), &[&format!("Run: {run_id}"), &format!("PR: {PR_A}")]));
    let fields = [("phase", Value::from(DONE)), ("verdict", Value::from(APPROVE)), ("pr_url", Value::from(PR_A))];
    d.saved_run("a", run_id, 10_000, &fields);
    d.pull_request(PR_A, "OPEN", &[]);
    assert_eq!(d.refreshed(), []);
    assert_eq!(d.views(), Vec::<String>::new());
}

#[test]
fn a_dry_run_shows_the_move_and_refreshes_nothing() {
    let d = Drain::new();
    let run_id = conflicted_spec(&d, SPEC_FOR_HUMAN, APPROVE, &[]);
    let before = d.text("a");
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!(r.status, 0);
    assert!(r.out.contains(&format!("a: ready-for-human -> in-review  {PR_A}\n")), "{}", r.out);
    assert!(!r.err.contains("conflict cleared"));
    assert_eq!(d.text("a"), before);
    assert_eq!(d.cli.f.host.state().pr_edits, []);
    assert_eq!(d.run_conflicts(&run_id), Value::Array(vec![Value::from("x.py")]));
}

#[test]
fn an_unfinished_run_on_the_run_line_stops_the_drain_before_any_run() {
    let run_id = "20261024-100000-aaaaaa";
    let stale = HEARTBEAT_SECONDS + STALE_SECONDS;
    let owner = serde_json::from_str::<Value>(r#"{"host": "elsewhere", "pid": 1, "started_at": "x"}"#).unwrap();
    // The project is --cwd /proj's, which the command repeats.
    let resume = "resume it with `octoflow resume aaaaaa --cwd /proj`";
    let cases: [(Option<Fields>, u64, &str, &str); 6] = [
        (
            Some(vec![("owner", owner)]),
            0,
            "is running (pid 1 on elsewhere, beat 0s ago)",
            "wait for it to finish, or remove the Run: line",
        ),
        (Some(vec![]), stale, "is stale (no heartbeat for", resume),
        (Some(vec![("error", Value::from("interrupted"))]), stale, "failed: interrupted", resume),
        (
            Some(vec![("closed", Value::from("workspace closed"))]),
            stale,
            "was closed (workspace closed)",
            "; remove the Run: line from",
        ),
        // resume refuses a state of another format, so drain does not offer it.
        (
            Some(vec![("format", Value::from(1))]),
            stale,
            "cannot be resumed: run 20261024-100000-aaaaaa has state format 1",
            "; remove the Run: line from",
        ),
        (None, 0, "is not under /proj/.octoflow-ai/runs", "; remove the Run: line from"),
    ];
    for (fields, age, why, remedy) in cases {
        let d = Drain::new();
        d.sweepable();
        d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
        d.spec("b", &ready("Second"));
        if let Some(mut fields) = fields {
            fields.push(("phase", Value::from("build")));
            d.saved_run("a", run_id, age, &fields);
        }
        let before = d.text("a");
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, EXIT_ERROR);
        assert!(r.err.starts_with(&format!("error: spec a: run {run_id}, on its Run: line, {why}")), "{}", r.err);
        assert!(r.err.contains(remedy), "{}", r.err);
        assert!(r.err.contains(&format!("{} to start the spec over", d.path("a"))), "{}", r.err);
        assert_eq!((d.text("a"), d.header("b")), (before, (some(SPEC_READY), None, None)));
        assert_eq!(r.out, "");
        assert!(!d.swept(), "{why}");
    }
}

#[test]
fn a_run_an_earlier_release_saved_is_waited_for_while_it_runs_and_never_resumed() {
    let run_id = "20261024-100000-aaaaaa";
    let stale = HEARTBEAT_SECONDS + STALE_SECONDS;
    let owner = serde_json::from_str::<Value>(r#"{"host": "elsewhere", "pid": 1, "started_at": "x"}"#).unwrap();
    let cases: [(Option<Value>, u64, &str, &str); 2] = [
        // Its own release is still driving it: removing its directory would pull the run out from under that process.
        (
            Some(owner),
            0,
            "is running (pid 1 on elsewhere, beat 0s ago)",
            "wait for it to finish, or remove the Run: line",
        ),
        (
            None,
            stale,
            "cannot be resumed: run 20261024-100000-aaaaaa was saved by an octoflow before",
            "; remove the Run: line from",
        ),
    ];
    for (owner, age, why, remedy) in cases {
        let d = Drain::new();
        d.sweepable();
        d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
        let mut saved = serde_json::from_str::<Value>(&RunState::new(run_id, "spec a", "/proj").to_text()).unwrap();
        let fields = saved.as_object_mut().unwrap();
        fields.remove("format");
        fields.insert("phase".into(), Value::from("build"));
        if let Some(owner) = owner {
            fields.insert("owner".into(), owner);
        }
        d.cli.save(&saved, age);
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, EXIT_ERROR);
        assert!(r.err.starts_with(&format!("error: spec a: run {run_id}, on its Run: line, {why}")), "{}", r.err);
        assert!(r.err.contains(remedy), "{}", r.err);
        assert!(!d.swept(), "{why}");
    }
}

#[test]
fn a_finished_run_an_earlier_release_saved_stops_the_drain_without_starting_the_spec_over() {
    // Its pull request is open: starting the spec over would do its work twice, so the remedy names the release that
    // saved it and the header lines to set by hand.
    let run_id = "20261024-100000-aaaaaa";
    let d = Drain::new();
    d.sweepable();
    d.spec("a", &spec_text("First", Some(SPEC_READY), &[&format!("Run: {run_id}")]));
    let mut saved = serde_json::from_str::<Value>(&RunState::new(run_id, "spec a", "/proj").to_text()).unwrap();
    let fields = saved.as_object_mut().unwrap();
    fields.remove("format");
    fields.insert("phase".into(), Value::from("done"));
    fields.insert("pr_url".into(), Value::from(PR_A));
    d.cli.save(&saved, HEARTBEAT_SECONDS + STALE_SECONDS);
    let before = d.text("a");
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    let why =
        format!("error: spec a: run {run_id}, on its Run: line, is done but cannot be read: run {run_id} was saved");
    assert!(r.err.starts_with(&why), "{}", r.err);
    assert!(r.err.contains(&format!("set its Status: and PR: lines by hand (its pull request: {PR_A})")), "{}", r.err);
    assert!(!r.err.contains("start the spec over"), "{}", r.err);
    assert_eq!(d.text("a"), before);
    assert!(!d.swept());
}

#[test]
fn a_refresh_that_fails_changes_no_spec() {
    let d = Drain::new();
    d.spec("a", &spec_text("First", Some(SPEC_IN_REVIEW), &[&format!("PR: {PR_A}")]));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Run: 20261024-100000-bbbbbb"]));
    d.pull_request(PR_A, "MERGED", &[]);
    let before = d.text("a");
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    assert!(r.err.contains("error: spec b: run 20261024-100000-bbbbbb"), "{}", r.err);
    assert_eq!(d.text("a"), before);
}

#[test]
fn bad_blockers_stop_the_drain_before_any_run() {
    let cycle = "error: the blockers form a cycle: b -> c -> b\n";
    let cases: [(&[(&str, &str)], &str); 3] = [
        (&[("a", "Blocked by: nosuch")], "error: spec a is blocked by nosuch, which has no spec.md in"),
        (&[("a", "Blocked by: b"), ("b", "Blocked by: c"), ("c", "Blocked by: b")], cycle),
        (&[("a", "Blocked by: a")], "error: the blockers form a cycle: a -> a\n"),
    ];
    for (blockers, message) in cases {
        let d = Drain::new();
        d.sweepable();
        for slug in ["a", "b", "c"] {
            let header: Vec<&str> = blockers.iter().filter(|(s, _)| *s == slug).map(|(_, h)| *h).collect();
            d.spec(slug, &spec_text(&slug.to_uppercase(), Some(SPEC_READY), &header));
        }
        let r = d.drain(vec![], &[]);
        assert_eq!(r.status, EXIT_ERROR);
        assert!(r.err.starts_with(message), "{}", r.err);
        assert_eq!(r.out, "");
        assert!(!d.swept());
    }
}

#[test]
fn specs_with_any_other_known_status_are_left_alone() {
    let d = Drain::new();
    let texts = [
        ("a", spec_text("A", Some("needs-info"), &[])),
        ("b", spec_text("B", Some("needs-triage"), &[])),
        ("c", spec_text("C", Some(SPEC_FOR_HUMAN), &[&format!("PR: {PR_A}")])),
        ("d", spec_text("D", Some("wontfix"), &["Run: 20261024-100000-dddddd"])),
        ("e", spec_text("E", Some(SPEC_IN_REVIEW), &[])),
        ("f", spec_text("F", Some(SPEC_DONE), &[])),
    ];
    for (slug, text) in &texts {
        d.spec(slug, text);
    }
    std::fs::create_dir_all(format!("{}/no-spec/issues", d.dir())).unwrap();
    let r = d.drain(vec![], &[]);
    assert_eq!((r.status, r.out.as_str()), (0, "all specs cleared\n"));
    for (slug, text) in &texts {
        assert_eq!(d.text(slug), *text, "{slug}");
    }
    assert_eq!(d.gh_urls(), Vec::<String>::new());
}

#[test]
fn only_the_header_lines_drain_owns_change() {
    for nl in ["\n", "\r\n"] {
        let d = Drain::new();
        let header = [
            "Owner: me",
            "Status:   ready-for-agent  ",
            "Blocked by:",
            "Run: stale",
            "## Notes",
            "PR: not in the header",
        ];
        d.spec("a", &spec_text_nl("First", None, &header, nl));
        let fields = [("phase", Value::from(DONE)), ("verdict", Value::from(APPROVE)), ("pr_url", Value::from(PR_A))];
        d.saved_run("a", "stale", 0, &fields);
        d.pull_request(PR_A, "OPEN", &[]);
        assert_eq!(d.drain(vec![], &[]).status, 0);
        let pr = format!("PR: {PR_A}");
        let want =
            ["Owner: me", "Status: in-review", &pr, "Blocked by:", "Run: stale", "## Notes", "PR: not in the header"];
        assert_eq!(d.text("a"), spec_text_nl("First", None, &want, nl), "{nl:?}");
    }
}

#[test]
fn added_lines_go_directly_below_the_status_line() {
    let d = Drain::new();
    d.spec("a", "# First\r\nOwner: me\r\nStatus: ready-for-agent\r\nNote: x\r\n");
    d.drain(vec![approved(PR_A, &[])], &[]);
    let run_id = d.run_id(0);
    let want = format!("# First\r\nOwner: me\r\nStatus: in-review\r\nPR: {PR_A}\r\nRun: {run_id}\r\nNote: x\r\n");
    assert_eq!(d.text("a"), want);
}

#[test]
fn a_after_line_that_ends_the_file() {
    assert_eq!(with_header_field("# T\nStatus: done", "PR", PR_A).unwrap(), format!("# T\nStatus: done\nPR: {PR_A}"));
    let e = with_header_field("# T\n## Status: done\n", "PR", PR_A).unwrap_err();
    assert_eq!(e.0, "the spec has no Status: line to add PR: below");
}

#[test]
fn a_spec_that_cannot_be_written_stops_the_drain_and_keeps_the_old_file() {
    let d = Drain::new();
    d.spec("a", &ready("First"));
    let before = d.text("a");
    // The file written aside cannot be made, as on a full disk: a directory has its name.
    let real = std::fs::canonicalize(d.path("a")).unwrap();
    std::fs::create_dir(format!("{}.tmp.{}", real.display(), std::process::id())).unwrap();
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    let aside = format!("{}.tmp.{}", real.display(), std::process::id());
    assert!(r.err.contains(&format!("error: cannot write {}: {aside}: Is a directory\n", d.path("a"))), "{}", r.err);
    assert_eq!(d.text("a"), before);
    let names = std::fs::read_dir(format!("{}/a", d.dir())).unwrap().count();
    assert_eq!(names, 2, "spec.md and the directory in the way, and nothing else");
    assert_eq!(d.runs.borrow().len(), 0);
}

#[test]
fn dry_run_changes_nothing_and_says_what_it_would_do() {
    let d = Drain::new();
    d.sweepable();
    d.spec("a", &spec_text("A", Some(SPEC_IN_REVIEW), &[&format!("PR: {PR_A}")]));
    d.spec("b", &spec_text("B", Some(SPEC_READY), &["Blocked by: a"]));
    d.spec("c", &spec_text("C", Some(SPEC_READY), &["Run: 20261024-100000-cccccc"]));
    d.spec("d", &ready("D"));
    d.spec("e", &spec_text("E", Some(SPEC_READY), &["Blocked by: d"]));
    d.pull_request(PR_A, "MERGED", &[]);
    let fields = [("phase", Value::from(DONE)), ("verdict", Value::from(APPROVE)), ("pr_url", Value::from(PR_B))];
    d.saved_run("c", "20261024-100000-cccccc", 0, &fields);
    d.pull_request(PR_B, "OPEN", &[]);
    let texts = || -> Vec<String> { ["a", "b", "c", "d", "e"].iter().map(|s| d.text(s)).collect() };
    let before = texts();
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!(r.status, 0);
    assert_eq!(texts(), before);
    assert_eq!(std::fs::read_dir(format!("{}/a", d.dir())).unwrap().count(), 1);
    let want =
        format!("a: in-review -> done  {PR_A}\nc: ready-for-agent -> in-review  {PR_B}\nwould run, in order: b, d\ne waits on:\n    d: ready-for-agent\n");
    assert_eq!(r.out, want);
    assert!(!d.swept());
}

#[test]
fn drain_takes_no_task_spec_or_no_pr() {
    let config = ConfigDir::at("/nowhere");
    let parse = |argv: &[&str]| crate::cli::parse_args(argv.iter().map(OsString::from), &config);
    for argv in [&["--no-pr"][..], &["task", "--spec", "spec.md"], &["--spec", "spec.md"], &["a", "b"]] {
        let argv: Vec<&str> = std::iter::once("drain").chain(argv.iter().copied()).collect();
        assert_eq!(parse(&argv).unwrap_err().exit_code(), 2, "{argv:?}");
    }
    let e = parse(&["drain", "--spec"]).unwrap_err().to_string();
    assert!(e.contains("unexpected argument '--spec' found; drain runs the specs in DIR"), "{e}");
    match parse(&["drain", "--spec-model", "opus"]).unwrap() {
        crate::cli::Command::Drain(args) => {
            assert_eq!(args.run.settings.label_models, [("spec".to_string(), "opus".to_string())]);
            assert_eq!(args.backlog, crate::cli::args::DrainBacklog::Specs(DRAIN_DIR.into()));
            assert_eq!((args.run.task, args.run.spec, args.run.no_pr), (None, None, false));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_flags_reach_every_run() {
    let d = Drain::new();
    d.spec("a", &ready("A"));
    d.spec("b", &ready("B"));
    let files = TempDir::new();
    let mine = built_in_as_file(&files, "default", "mine");
    let job = crate::state::LOCAL_GATE;
    let argv = [
        "--workflow-file",
        &mine,
        "--worktree",
        "--quality-gate",
        job,
        "--max-quality-rounds",
        "2",
        "--max-rounds",
        "5",
        "--timeout",
        "60",
        "--permission-mode",
        "auto",
        "--model",
        "m",
        "--review-model",
        "r",
        "--agent",
        "codex",
    ];
    assert_eq!(d.drain(vec![approved(PR_A, &[]), approved(PR_A, &[])], &argv).status, 0);
    let runs = d.runs.borrow();
    assert_eq!(runs.len(), 2);
    for (state, _) in runs.iter() {
        assert_eq!(state.workflow, "mine");
        assert_eq!(
            (&state.quality_gate, state.max_quality_rounds, state.max_rounds),
            (&QualityGate::On(job.into()), 2, 5)
        );
        assert_eq!((state.turn_timeout, state.permission_mode.as_deref()), (60, Some("auto")));
        assert_eq!(state.worktree, Some(format!("/proj/{WORKTREES_DIR}/{}", state.key())));
        let models: Vec<(String, String)> = state.models.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let want = [("spec", "m"), ("build", "m"), ("review", "r")].map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(models, want);
        assert!(state.next_harnesses.values().all(|k| k == "codex"));
    }
}

#[test]
fn a_workflow_that_cannot_take_a_spec_fails_before_any_run() {
    let d = Drain::new();
    d.sweepable();
    d.spec("a", &ready("A"));
    let r = d.drain(vec![], &["--workflow", "quick"]);
    assert_eq!(r.status, EXIT_ERROR);
    assert!(r.err.contains("--spec needs a first step that writes the spec"), "{}", r.err);
    assert!(!d.swept());
    assert_eq!(d.header("a"), (some(SPEC_READY), None, None));
}

#[test]
fn max_watch_fixes_without_a_watch_fails_before_anything_is_touched_dry_run_too() {
    let d = Drain::new();
    d.sweepable();
    d.spec("a", &ready("A"));
    for extra in [&[][..], &["--dry-run"][..]] {
        let flags: Vec<&str> = ["--max-watch-fixes", "2"].iter().chain(extra).copied().collect();
        let r = d.drain(vec![], &flags);
        assert_eq!(r.status, EXIT_ERROR, "{extra:?}");
        assert!(r.err.contains("--max-watch-fixes applies only to a run that watches its pull request"), "{}", r.err);
    }
    assert!(!d.swept());
    assert_eq!(d.header("a"), (some(SPEC_READY), None, None));
}

#[test]
fn a_missing_dir_is_an_error() {
    let d = Drain::new();
    let nosuch = format!("{}/nosuch", d.dir());
    let r = d.drain_argv(vec![], &["drain", &nosuch, "--cwd", "/proj"]);
    assert_eq!(r.status, EXIT_ERROR);
    assert!(r.err.contains("error: cannot list the specs in"), "{}", r.err);
}

#[test]
fn blocker_slugs_read_slugs_and_spec_paths() {
    assert_eq!(blocker_slugs(Some("a, specs/b/spec.md ,, /c/spec.md")), ["a", "b", "c"]);
    assert_eq!(blocker_slugs(Some(" NONE ")), Vec::<String>::new());
    assert_eq!(blocker_slugs(None), Vec::<String>::new());
}

// -- A bad prompt file stops drain before any run --------------------------------------------------------------------

#[test]
fn a_bad_prompt_file_stops_drain_before_any_run() {
    let mut d = Drain::new();
    let config = TempDir::new();
    crate::host::tests::put(&config.join("prompts/BUILD_PROMPT.md"), "Build {nope}.");
    d.cli.config = ConfigDir::at(&config.path());
    d.spec("a", &ready("First"));
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    let want = format!("{}/BUILD_PROMPT.md: placeholder {{nope}}", d.cli.config.prompts_dir());
    assert!(r.err.contains(&want), "{}", r.err);
    assert_eq!(d.runs.borrow().len(), 0);
}

// -- drain's workflows -----------------------------------------------------------------------------------------------

#[test]
fn two_specs_end_as_two_pull_requests() {
    let d = Drain::new();
    for slug in ["a", "b"] {
        d.spec(slug, &ready(&format!("Spec {slug}")));
    }
    let builds = vec![build_turn(1), build_turn(1)];
    let reviews = vec![review_turn(1, APPROVE), review_turn(1, APPROVE)];
    // b's run, as run --spec, sweeps the branches of earlier runs first, a's among them, asking gh about its pull
    // request.
    d.pull_request("https://github.com/o/r/pull/7", "OPEN", &[]);
    let dir = d.dir();
    let ended =
        d.cli.playing(vec![("build", builds), ("review", reviews)], || d.cli.ended(&["drain", &dir, "--cwd", "/proj"]));
    assert!(matches!(ended, Ok(Ended::Status(0))));
    let titles: Vec<String> = d.cli.f.host.state().prs.iter().map(|pr| pr.title.clone()).collect();
    assert_eq!(titles, ["Spec a", "Spec b"]);
    assert!(d.cli.take_out().ends_with("all specs cleared\n"));
    for slug in ["a", "b"] {
        assert_eq!(d.status_pr(slug), (some(SPEC_IN_REVIEW), some("https://github.com/o/r/pull/7")));
    }
}

#[test]
fn a_blocker_with_an_empty_status_waits_as_one_with_none() {
    // An empty Status: is no status (cross-review 104, F1).
    let d = Drain::new();
    d.spec("a", &spec_text("First", Some(""), &[&format!("PR: {PR_A}")]));
    d.spec("b", &spec_text("Second", Some(SPEC_READY), &["Blocked by: a"]));
    let r = d.drain(vec![], &[]);
    assert_eq!(r.status, EXIT_ERROR);
    let held = "a needs the human: it has an empty Status: line";
    assert!(r.out.ends_with(&format!("{held}\nb waits on:\n    a: no status  {PR_A}\n")), "{}", r.out);
}

mod backlog;
mod issues;
mod jobs;
mod tickets;
mod unread_specs;
