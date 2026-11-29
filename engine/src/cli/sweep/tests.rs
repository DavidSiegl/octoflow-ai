//! Sweeper::sweep and Sweeper::find on the CLI fixture's FakeHost, through Noting, a step that notes what it is asked
//! and acts on nothing; close's and forget's own steps are their modules'. That a scope Inside the runs directory
//! leaves a linked run out runs on this machine's host, as only a real filesystem has links.

use std::cell::RefCell;

use super::*;
use crate::cli::fixture::Cli;
use crate::constants::RUNS_DIR;
use crate::host::ProcessHost;
use crate::state::RunState;
use crate::test_support::TempDir;

const A: &str = "20261001-110000-aaaaa1";
const B: &str = "20261001-120000-bbbbb2";
const C: &str = "20261001-130000-ccccc3";

/// A step whose outcome of each run says how the sweep reached it: "acted", "dry" or "gone", with its Sweep::Given
/// item when it has one. Each call of before_each, act and gone is noted in calls; act runs on_act first.
struct Noting<'a> {
    calls: RefCell<Vec<String>>,
    on_act: Box<dyn Fn(&str) + 'a>,
    /// The call of before_each, counted from 1, from which it fails; None for never.
    fails_from: Option<usize>,
}

impl Step for Noting<'_> {
    type Given = (String, bool);
    type Outcome = String;

    /// An item names its run while its flag is true.
    fn given_id(given: &(String, bool)) -> Option<&str> {
        given.1.then_some(given.0.as_str())
    }

    fn before_each(&self) -> Result<(), OrchestratorError> {
        let mut calls = self.calls.borrow_mut();
        calls.push("before".into());
        let n = calls.iter().filter(|c| *c == "before").count();
        match self.fails_from {
            Some(from) if n >= from => Err(OrchestratorError("the lock was taken over".into())),
            _ => Ok(()),
        }
    }

    fn act(&self, run: &SavedRun, given: Option<&(String, bool)>, dry_run: bool) -> String {
        let run_id = &run.shown().run_id;
        (self.on_act)(run_id);
        self.calls.borrow_mut().push(format!("act {run_id}"));
        let how = if dry_run { "dry" } else { "acted" };
        given.map_or(how.to_string(), |(id, _)| format!("{how} as given {id}"))
    }

    fn gone(&self, run_id: &str) -> String {
        self.calls.borrow_mut().push(format!("gone {run_id}"));
        "gone".into()
    }

    fn unreadable(&self, run_id: &str, error: OrchestratorError) -> String {
        format!("unreadable {run_id}: {error}")
    }

    /// A line for every outcome but "acted".
    fn line(&self, run_id: &str, outcome: &String) -> Option<String> {
        (outcome != "acted").then(|| format!("{run_id}: {outcome}"))
    }

    fn count_line(&self, swept: &[Swept<String>], dry_run: bool) -> String {
        format!("{} swept, dry run {dry_run}", swept.len())
    }
}

/// A Noting step whose act runs on_act and whose before_each never fails.
fn noting<'a>(on_act: impl Fn(&str) + 'a) -> Noting<'a> {
    Noting { calls: RefCell::default(), on_act: Box::new(on_act), fails_from: None }
}

/// The CLI fixture with runs of ids saved in /proj, in that order.
fn project(ids: &[&str]) -> Cli {
    let cli = Cli::new();
    for id in ids {
        cli.save(&RunState::new(id, "a task", "/proj").to_json(), 0);
    }
    cli
}

/// What a sweep of /proj with step gives, as (run id, outcome) pairs or the error's text, and what it printed.
type Report = (Result<Vec<(String, String)>, String>, String);

fn swept(cli: &Cli, sweep: Sweep<(String, bool)>, step: &Noting) -> Report {
    let swept = cli.with(|world| Sweeper::of(world).sweep("/proj", sweep, step));
    let pairs = swept.map(|runs| runs.into_iter().map(|r| (r.run_id, r.outcome)).collect()).map_err(|e| e.0);
    (pairs, cli.take_out())
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter().map(|(id, outcome)| (id.to_string(), outcome.to_string())).collect()
}

#[test]
fn every_run_is_swept_in_run_id_order_each_read_at_its_turn_then_counted() {
    let cli = project(&[C, A, B]);
    let step = noting(|_| {});
    let (runs, out) = swept(&cli, Sweep::Every, &step);
    assert_eq!(runs.unwrap(), pairs(&[(A, "acted"), (B, "acted"), (C, "acted")]));
    assert_eq!(out, "3 swept, dry run false\n");
    let calls: Vec<String> = [A, B, C].iter().flat_map(|id| ["before".to_string(), format!("act {id}")]).collect();
    assert_eq!(*step.calls.borrow(), calls);
}

#[test]
fn a_dry_run_sweeps_every_run_as_dry_and_says_so_in_its_lines_and_count() {
    let cli = project(&[B, A]);
    let (runs, out) = swept(&cli, Sweep::DryRun, &noting(|_| {}));
    assert_eq!(runs.unwrap(), pairs(&[(A, "dry"), (B, "dry")]));
    assert_eq!(out, format!("{A}: dry\n{B}: dry\n2 swept, dry run true\n"));
}

#[test]
fn a_dry_run_acts_on_each_run_as_listed_not_read_again() {
    // B's state.json goes as A is looked at; the dry run still says what acting on B, as listed, would do.
    let cli = project(&[A, B]);
    let host = std::rc::Rc::clone(&cli.f.host);
    let step = noting(move |run_id| {
        if run_id == A {
            host.state().files.shift_remove(&format!("/proj/{RUNS_DIR}/{B}/state.json"));
        }
    });
    let (runs, _) = swept(&cli, Sweep::DryRun, &step);
    assert_eq!(runs.unwrap(), pairs(&[(A, "dry"), (B, "dry")]));
}

#[test]
fn given_runs_are_swept_in_their_order_with_their_item_and_one_passed_over_is_not_read() {
    let cli = project(&[A, B, C]);
    let given = [(C.to_string(), true), (A.to_string(), false), (B.to_string(), true)];
    let step = noting(|_| {});
    let (runs, out) = swept(&cli, Sweep::Given(&given), &step);
    let (as_c, as_b) = (format!("acted as given {C}"), format!("acted as given {B}"));
    assert_eq!(runs.unwrap(), pairs(&[(C, &as_c), (B, &as_b)]));
    assert_eq!(out, format!("{C}: {as_c}\n{B}: {as_b}\n2 swept, dry run false\n"));
    assert!(!step.calls.borrow().contains(&format!("act {A}")));
}

#[test]
fn a_run_removed_since_the_sweep_began_or_never_there_is_gone() {
    // As A is acted on, B's state.json goes, as another command or a human would remove it.
    let cli = project(&[A, B]);
    let host = std::rc::Rc::clone(&cli.f.host);
    let step = noting(move |run_id| {
        if run_id == A {
            host.state().files.shift_remove(&format!("/proj/{RUNS_DIR}/{B}/state.json"));
        }
    });
    let (runs, out) = swept(&cli, Sweep::Every, &step);
    assert_eq!(runs.unwrap(), pairs(&[(A, "acted"), (B, "gone")]));
    assert_eq!(out, format!("{B}: gone\n2 swept, dry run false\n"));

    let given = [(C.to_string(), true)];
    assert_eq!(swept(&cli, Sweep::Given(&given), &noting(|_| {})).0.unwrap(), pairs(&[(C, "gone")]));
}

#[test]
fn a_raised_interrupt_starts_no_further_run_and_the_sweep_still_counts() {
    // Raised as A is acted on: A's outcome stands, B is not read.
    let cli = project(&[A, B]);
    let interrupt = cli.f.interrupt.clone();
    let step = noting(move |_| interrupt.raise());
    let (runs, out) = swept(&cli, Sweep::Every, &step);
    assert_eq!(runs.unwrap(), pairs(&[(A, "acted")]));
    assert_eq!(out, "1 swept, dry run false\n");
    assert_eq!(*step.calls.borrow(), ["before".to_string(), format!("act {A}")]);
}

#[test]
fn a_failing_before_each_stops_the_sweep_before_its_run_is_read() {
    let cli = project(&[A, B]);
    let step = Noting { fails_from: Some(2), ..noting(|_| {}) };
    let (runs, out) = swept(&cli, Sweep::Every, &step);
    assert_eq!(runs.unwrap_err(), "the lock was taken over");
    assert_eq!(out, "", "no count line for a sweep that stopped");
    assert_eq!(*step.calls.borrow(), ["before".to_string(), format!("act {A}"), "before".to_string()]);
}

#[test]
fn find_names_a_run_by_id_or_key_among_those_its_scope_reads() {
    let cli = project(&[A, B]);
    let found = |run_ref: &str| {
        cli.with(|world| Sweeper::of(world).find("/proj", run_ref)).map(|run| run.shown().run_id.clone())
    };
    assert_eq!(found(B).unwrap(), B);
    assert_eq!(found("aaaaa1").unwrap(), A);
    assert_eq!(found("ffffff").unwrap_err().0, format!("no run ffffff under /proj/{RUNS_DIR}"));
}

#[test]
fn an_inside_scope_does_not_find_a_run_linked_from_outside_the_runs_directory() {
    // As serve's close and forget see the project (RunScope): the link is a run the app is not shown.
    let tmp = TempDir::new();
    let cwd = tmp.path();
    let host = ProcessHost::local(&Interrupt::new());
    let outside = format!("{cwd}/elsewhere/{A}");
    host.write(&format!("{outside}/state.json"), &RunState::new(A, "a task", &cwd).to_text(), false).unwrap();
    std::fs::create_dir_all(format!("{cwd}/{RUNS_DIR}")).unwrap();
    std::os::unix::fs::symlink(&outside, format!("{cwd}/{RUNS_DIR}/{A}")).unwrap();
    let cli = Cli::new();
    let found = |scope| {
        cli.with(|world| Sweeper { host: &host, scope, ..Sweeper::of(world) }.find(&cwd, A))
            .map(|run| run.shown().run_id.clone())
    };
    assert_eq!(found(RunScope::Every).unwrap(), A);
    assert_eq!(found(RunScope::Inside).unwrap_err().0, format!("no run {A} under {cwd}/{RUNS_DIR}"));
}
