//! Sweeps (GLOSSARY.md): a command acting on many of a project's runs in turn, each read again just before it is
//! acted on (a dry run, which acts on none, takes them as listed), as close and forget do without a run named; and
//! Sweeper, what those commands talk to, for one run or a sweep.

use super::Connected;
use crate::error::OrchestratorError;
use crate::host::{Host, RunScope};
use crate::interrupt::Interrupt;
use crate::runs::ThisMachine;
use crate::state::{find_run, SavedRun};

/// What close and forget talk to, for one run or a sweep: the CLI's from its Connected (Sweeper::of), or serve's
/// (crate::serve::runs::ProjectRuns).
#[derive(Clone, Copy)]
pub struct Sweeper<'a> {
    /// The machine the project is on: its runs' state, worktrees, branches, refs and metrics archive.
    pub host: &'a dyn Host,
    /// Once raised, a sweep starts no further run.
    pub interrupt: &'a Interrupt,
    /// The machine the command runs on: it tells a run still running (Condition::running_why), and a forget lock is named
    /// after it.
    pub machine: ThisMachine<'a>,
    /// Where the command prints, which takes text as Connected::stdout does, a line with its line end.
    pub stdout: &'a dyn Fn(&str),
    /// Which of the project's runs the command reads, and so can act on, one run named or a sweep.
    pub scope: RunScope,
    /// True when the command may act on the desktop app's runs (refuse_app_run): serve's, and the CLI's given --acp.
    pub acp: bool,
}

/// Which runs a sweep acts on, and whether it changes anything.
#[derive(Debug)]
pub enum Sweep<'g, G> {
    /// Every run the Sweeper's scope reads, in run id order, changing nothing: each says what acting would do to the
    /// run as the sweep listed it. It is not read again at its turn: as nothing changes, saying what acting would do
    /// needs no newer read, and a project on another machine is read in one call rather than one per run.
    DryRun,
    /// Every run the Sweeper's scope reads, in run id order.
    Every,
    /// The runs these items name (Step::given_id), in their order, as an earlier DryRun gave them; nothing else is
    /// read.
    Given(&'g [G]),
}

/// One run a sweep looked at, and what became of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Swept<O> {
    /// The run's id.
    pub run_id: String,
    /// What the sweep did with the run, or with a dry run would do.
    pub outcome: O,
}

/// What one command does in a sweep: its decision and action for one run, and its wording.
pub trait Step {
    /// An item of a Sweep::Given: what the earlier dry run gave for a run.
    type Given;
    /// What became of one run.
    type Outcome;

    /// The id of the run given names; None when the sweep is to pass over it, unread and unreported.
    fn given_id(given: &Self::Given) -> Option<&str>;

    /// Done at each run's turn before the run is read; an error stops the sweep, which then returns it.
    fn before_each(&self) -> Result<(), OrchestratorError> {
        Ok(())
    }

    /// Act on run as read at its turn, or with dry_run say what acting on run as listed would do (Sweep::DryRun);
    /// given is its item of a Sweep::Given, else None. A failure is an outcome: the sweep goes on.
    fn act(&self, run: &SavedRun, given: Option<&Self::Given>, dry_run: bool) -> Self::Outcome;

    /// The outcome of the run run_id that is not there at its turn, or that the Sweeper's scope leaves out.
    fn gone(&self, run_id: &str) -> Self::Outcome;

    /// The outcome of the run run_id whose state.json cannot be read at its turn, as error says; never for a DryRun,
    /// which reads no run at its turn.
    fn unreadable(&self, run_id: &str, error: OrchestratorError) -> Self::Outcome;

    /// The line the sweep prints for the run run_id once it came to outcome, without its line end; None for none.
    fn line(&self, run_id: &str, outcome: &Self::Outcome) -> Option<String>;

    /// The line ending the sweep, counting the outcomes of swept, without its line end.
    fn count_line(&self, swept: &[Swept<Self::Outcome>], dry_run: bool) -> String;
}

impl<'a> Sweeper<'a> {
    /// What a command run from world talks to: every run of the project (RunScope::Every), printing on its standard
    /// output.
    pub fn of(world: &Connected<'a>) -> Sweeper<'a> {
        Sweeper {
            host: world.with.host,
            interrupt: world.with.interrupt,
            machine: world.with.machine,
            stdout: world.stdout,
            scope: RunScope::Every,
            acp: world.acp,
        }
    }

    /// Print line on stdout; line has no line end, which this adds.
    pub fn say(&self, line: &str) {
        (self.stdout)(&format!("{line}\n"));
    }

    /// The run of the project at cwd that run_ref names, by its id or key, among those the scope reads. Errors: the
    /// runs cannot be read; none or several match run_ref (find_run).
    pub fn find(&self, cwd: &str, run_ref: &str) -> Result<SavedRun, OrchestratorError> {
        let runs = self.scope.states(self.host, cwd)?;
        find_run(&runs, run_ref, cwd).cloned()
    }

    /// Sweep the runs of the project at cwd that sweep names, each through step: at each run's turn, stop if the
    /// interrupt is raised, do step's before_each, read the run again and act on it as step says, then print step's
    /// line for it; after the last, print step's count line. A run is read again at its turn so that what is acted on
    /// is the run as it is then, not as the sweep found it; a DryRun acts on the runs as listed (Sweep::DryRun says
    /// why). A DryRun or Every of RunScope::Every first prints, for each run directory whose name is not UTF-8,
    /// which the listing leaves out (Host::run_dirs_not_utf8), a "skipped:" line naming it; it is no run, so it is not
    /// counted. RunScope::Inside's, serve's, which prints no line, leaves it out without one.
    ///
    /// Returns each run looked at, in order; none after the interrupt was raised, nor any Sweep::Given item that
    /// step's given_id passes over. Errors: for DryRun and Every, the runs cannot be read at the start; before_each
    /// fails, which stops the sweep without its count line.
    pub fn sweep<S: Step>(
        &self,
        cwd: &str,
        sweep: Sweep<S::Given>,
        step: &S,
    ) -> Result<Vec<Swept<S::Outcome>>, OrchestratorError> {
        let dry_run = matches!(sweep, Sweep::DryRun);
        let turns: Vec<Turn<S::Given>> = match sweep {
            Sweep::DryRun | Sweep::Every => {
                let mut listed = self.scope.states(self.host, cwd)?;
                listed.sort_by(|a, b| a.shown().run_id.cmp(&b.shown().run_id));
                let unnamed = match self.scope {
                    RunScope::Every => self.host.run_dirs_not_utf8(cwd)?,
                    RunScope::Inside => vec![],
                };
                for dir in unnamed {
                    self.say(&format!("skipped: {dir} is not a run: its name is not UTF-8; rename or remove it"));
                }
                let turn = |run: SavedRun| Turn {
                    run_id: run.shown().run_id.clone(),
                    listed: dry_run.then_some(run),
                    given: None,
                };
                listed.into_iter().map(turn).collect()
            }
            Sweep::Given(items) => items
                .iter()
                .filter_map(|item| {
                    S::given_id(item).map(|id| Turn { run_id: id.to_string(), listed: None, given: Some(item) })
                })
                .collect(),
        };
        let mut swept = vec![];
        for Turn { run_id, listed, given } in turns {
            if self.interrupt.is_raised() {
                break;
            }
            step.before_each()?;
            let read = match listed {
                Some(run) => Ok(Some(run)),
                None => self.scope.state(self.host, cwd, &run_id),
            };
            let outcome = match read {
                Ok(Some(run)) => step.act(&run, given, dry_run),
                Ok(None) => step.gone(&run_id),
                Err(e) => step.unreadable(&run_id, e),
            };
            if let Some(line) = step.line(&run_id, &outcome) {
                self.say(&line);
            }
            swept.push(Swept { run_id, outcome });
        }
        self.say(&step.count_line(&swept, dry_run));
        Ok(swept)
    }
}

/// One run's turn in Sweeper::sweep.
struct Turn<'g, G> {
    /// The run's id, as the listing or the Sweep::Given item names it: what is read at its turn, and reported.
    run_id: String,
    /// The run as the sweep listed it, to act on as it is; None when it is to be read at its turn.
    listed: Option<SavedRun>,
    /// The run's item of a Sweep::Given; None for any other sweep.
    given: Option<&'g G>,
}

#[cfg(test)]
mod tests;
