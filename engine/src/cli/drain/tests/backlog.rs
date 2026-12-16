//! drain_ready driving a backlog that is not the specs' (Fake), so that what the loop does is told apart from what
//! SpecBacklog records. Its children are played by the fixture (Played), in the order they started, and save no state,
//! so each run ends as Outcome::NoState, or Outcome::Interrupted once the interrupt is raised: never
//! Outcome::InterruptedNoted, which takes a saved state.

use std::os::unix::process::ExitStatusExt;

use super::*;

/// A backlog of items 0..n, each started once at most, which records what drain_ready asks of it.
struct Fake {
    n: usize,
    /// The item whose run's end stops the drain, with EXIT_ERROR; None for none.
    stops_at: Option<usize>,
    /// Each item started, in the order Backlog::start was asked.
    started: Rc<RefCell<Vec<usize>>>,
    /// Each item whose end was recorded, in the order Backlog::ended was asked, with whether its Outcome was
    /// Interrupted.
    ended: Vec<(usize, bool)>,
    /// Each item's name.
    names: Vec<String>,
}

impl Fake {
    fn new(n: usize, stops_at: Option<usize>) -> Fake {
        let names = (0..n).map(|i| format!("item{i}")).collect();
        Fake { n, stops_at, started: Rc::new(RefCell::new(vec![])), ended: vec![], names }
    }
}

impl Backlog for Fake {
    fn next(&mut self, _: &Connected, busy: &[usize]) -> Option<usize> {
        let started = self.started.borrow();
        (0..self.n).find(|i| !busy.contains(i) && !started.contains(i))
    }

    fn start(&mut self, i: usize, _: &str, run: &RunArgs, _: &Connected) -> Result<Option<RunArgs>, Stop> {
        self.started.borrow_mut().push(i);
        Ok(Some(run.clone()))
    }

    fn ended(
        &mut self,
        i: usize,
        _: &str,
        outcome: crate::cli::drain::Outcome,
        _: &Connected,
    ) -> Result<Option<i32>, Stop> {
        use crate::cli::drain::Outcome;
        let interrupted = matches!(outcome, Outcome::Interrupted(_) | Outcome::InterruptedNoted);
        self.ended.push((i, interrupted));
        match outcome {
            _ if interrupted => Err(Stop::Interrupted(None)),
            _ if self.stops_at == Some(i) => Ok(Some(EXIT_ERROR)),
            _ => Ok(None),
        }
    }

    fn name(&self, i: usize) -> &str {
        &self.names[i]
    }
}

/// How drain_ready ended driving backlog on cli's world, given drain's flags after DIR and --cwd, the interrupt raised
/// as the child of index raise_at among those played starts playing (None: never); and, for each child as it played,
/// how many items had started by then.
fn drive(
    cli: &Cli,
    backlog: &mut Fake,
    flags: &[&str],
    raise_at: Option<usize>,
) -> (Result<Option<i32>, Stop>, Vec<usize>) {
    let argv: Vec<&str> = ["drain", "/specs", "--cwd", "/proj"].iter().chain(flags).copied().collect();
    let args = match cli.command(&argv) {
        crate::cli::Command::Drain(args) => args,
        other => panic!("{other:?}"),
    };
    let started = Rc::clone(&backlog.started);
    let seen = RefCell::new(vec![]);
    let child = |_: &Connected, _: &[String]| {
        let mut seen = seen.borrow_mut();
        if raise_at == Some(seen.len()) {
            cli.f.interrupt.raise();
        }
        seen.push(started.borrow().len());
        Ok(ChildExit { pid: 4242, status: std::process::ExitStatus::from_raw(0) })
    };
    let children = Played::by(&child);
    let ended = cli.with(|world| drain_ready(&args, &Connected { child_runs: &children, ..*world }, "/proj", backlog));
    (ended, seen.into_inner())
}

#[test]
fn a_backlog_driven_with_two_jobs_has_two_started_at_once_and_the_next_as_one_ends() {
    let cli = Cli::new();
    let mut backlog = Fake::new(3, None);
    let (ended, seen) = drive(&cli, &mut backlog, &["--worktree", "-j", "2"], None);
    assert!(matches!(ended, Ok(None)));
    // As the first plays, two have started and the third waits; once the first ended, the third took its slot.
    assert_eq!(seen, [2, 3, 3]);
    assert_eq!(*backlog.started.borrow(), [0, 1, 2]);
    assert_eq!(backlog.ended, [(0, false), (1, false), (2, false)]);
}

#[test]
fn a_backlog_items_end_that_stops_the_drain_starts_nothing_more() {
    let cli = Cli::new();
    let mut backlog = Fake::new(4, Some(0));
    let (ended, seen) = drive(&cli, &mut backlog, &["--worktree", "-j", "2"], None);
    assert!(matches!(ended, Ok(Some(EXIT_ERROR))));
    // The one running when the first stopped the drain is waited for and recorded; neither of the others starts.
    assert_eq!(seen, [2, 2]);
    assert_eq!(*backlog.started.borrow(), [0, 1]);
    assert_eq!(backlog.ended, [(0, false), (1, false)]);
}

#[test]
fn a_backlog_drained_one_at_a_time_starts_each_once_the_one_before_ended() {
    let cli = Cli::new();
    let mut backlog = Fake::new(3, None);
    let (ended, seen) = drive(&cli, &mut backlog, &[], None);
    assert!(matches!(ended, Ok(None)));
    assert_eq!(seen, [1, 2, 3]);
    assert_eq!(backlog.ended, [(0, false), (1, false), (2, false)]);
}

#[test]
fn a_backlog_interrupted_starts_nothing_more_and_ends_interrupted() {
    let cli = Cli::new();
    let mut backlog = Fake::new(4, None);
    let (ended, seen) = drive(&cli, &mut backlog, &["--worktree", "-j", "2"], Some(0));
    assert!(matches!(ended, Err(Stop::Interrupted(None))), "not interrupted");
    // The Ctrl-C comes as the first plays: the second, already running, is waited for, and each run's end reaches the
    // backlog read as interrupted.
    assert_eq!(seen, [2, 2]);
    assert_eq!(*backlog.started.borrow(), [0, 1]);
    assert_eq!(backlog.ended, [(0, true), (1, true)]);
}
