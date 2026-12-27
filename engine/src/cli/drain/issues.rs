//! `drain --issues LABEL`: the open issues with a label of the repository gh finds in the project, run oldest first,
//! each as `run --issue` takes it but as its spec (RunArgs::issue_as_spec), by drain's loop (drain_ready) through
//! IssueBacklog.
//!
//! Drain writes nothing about an issue, on GitHub or anywhere else: what it knows of one is what GitHub says (open,
//! labelled, its blockers and the pull requests that close it) and the project's runs, each of which records the issue
//! it was started from (RunState::issue). So there is no header to refresh, as there is for specs: each pass lists the
//! issues and the runs again.

use std::collections::HashMap;

use super::{drain_ready, unfinished_run, Backlog, Finished, Outcome, Remedy, Unfinished};
use crate::cli::args::{DrainArgs, RunArgs};
use crate::cli::start::issue_task;
use crate::cli::{hint_commands, prune, stop, Connected, Stop};
use crate::constants::{EXIT_ERROR, EXIT_WAITING};
use crate::error::OrchestratorError;
use crate::host::ListedIssue;
use crate::project_dir::{checkout_runs, CheckoutRun};
use crate::run_commands::RunCommands;
use crate::runs::Condition;

/// Run the open issues labelled label, in world on the project at cwd, as drain_command says, and return drain's exit
/// status: 0 once no labelled issue is left to start, EXIT_WAITING when those left wait on open blockers, each printed
/// with them, and each skipped printed with why (IssueBacklog::end); or the status of the run that stopped the drain. An
/// issue with a run that is not closed, with an open pull request that closes it, or that a run would refuse
/// (IssueBacklog::refusal) is skipped. With args.dry_run, print the issues it would run, in order, start nothing and
/// return 0.
///
/// Errors (Stop::Failed), before any run starts: the issues or the runs cannot be listed (IssueBacklog::read); a
/// labelled issue has a failed run, which the human is to resume, close or forget (failed_run). Then drain_ready's.
pub(super) fn drain_issues(args: &DrainArgs, label: &str, world: &Connected, cwd: &str) -> Result<i32, Stop> {
    let stopped = |e: OrchestratorError| stop(e, world.with.interrupt, None);
    let mut issues = IssueBacklog::read(world, cwd, label).map_err(stopped)?;
    issues.failed_run(world, &hint_commands(&args.run.target.flags())).map_err(stopped)?;
    if args.dry_run {
        return Ok(issues.dry_run_end(args.jobs, world));
    }
    prune::sweep_branches(world, cwd).map_err(stopped)?;
    Ok(match drain_ready(args, world, cwd, &mut issues)? {
        Some(stopped_with) => stopped_with,
        None => issues.end(world),
    })
}

/// The open issues with a label, as a Backlog: an item is an issue any listing of this drain gave, by the order it was
/// first listed in. It records nothing: GitHub and the project's runs are the record of each issue's progress.
struct IssueBacklog {
    /// The label, and the project, as drain_issues was given them.
    label: String,
    cwd: String,
    /// Each issue any listing of this drain gave; an item's index is its index here.
    items: Vec<Item>,
    /// The runs of the project's checkout, as the last listing gave them.
    runs: Vec<CheckoutRun>,
    /// By URL, whether each pull request that closes an issue is open, as gh said since the last listing; one not here
    /// has not been asked about since.
    open_prs: HashMap<String, bool>,
    /// By issue number, why a run of it would refuse it (refusal), None for one it would take, as read since the last
    /// listing; one not here has not been read since.
    refusals: HashMap<u64, Option<String>>,
}

/// One issue of an IssueBacklog.
struct Item {
    /// The issue, as the last listing that gave it did.
    issue: ListedIssue,
    /// `#N`, its name in drain's messages and --jobs prefix.
    name: String,
    /// True while the last listing gave it: it is open and has the label.
    listed: bool,
    /// True once this drain started a run of it, which it then never starts again.
    started: bool,
}

/// Whether an issue of an IssueBacklog can start now (IssueBacklog::standing).
enum Standing {
    /// It can.
    Startable,
    /// It never starts in this drain: with why, for the human, a run of it is not closed, an open pull request closes
    /// it, or a run would refuse it (refusal); None when it is no longer listed or this drain started it.
    Skipped(Option<String>),
    /// It waits on these blockers, each open: their pages.
    Waits(Vec<String>),
}

impl IssueBacklog {
    /// The open issues with label in the project at cwd, on world's host, and its checkout's runs. Errors: as
    /// Host::labelled_issues, naming the label, and checkout_runs.
    fn read(world: &Connected, cwd: &str, label: &str) -> Result<IssueBacklog, OrchestratorError> {
        let mut issues = IssueBacklog {
            label: label.to_string(),
            cwd: cwd.to_string(),
            items: vec![],
            runs: vec![],
            open_prs: HashMap::new(),
            refusals: HashMap::new(),
        };
        let listed = world.with.host.labelled_issues(cwd, label).map_err(|e| issues.unlisted(e.into()))?;
        issues.take(listed);
        issues.runs = checkout_runs(world.with.host, cwd)?;
        Ok(issues)
    }

    /// The error that the issues could not be listed, for why.
    fn unlisted(&self, why: OrchestratorError) -> OrchestratorError {
        OrchestratorError(format!("could not list the open issues labelled {:?}: {why}", self.label))
    }

    /// Take listed as the issues the label has now: each already an item is updated, each new one added, and each item
    /// not among them no longer listed.
    fn take(&mut self, listed: Vec<ListedIssue>) {
        for item in &mut self.items {
            item.listed = false;
        }
        for issue in listed {
            match self.items.iter_mut().find(|item| item.issue.number == issue.number) {
                Some(item) => (item.issue, item.listed) = (issue, true),
                None => {
                    let name = format!("#{}", issue.number);
                    self.items.push(Item { issue, name, listed: true, started: false })
                }
            }
        }
        self.open_prs.clear();
        self.refusals.clear();
    }

    /// List the issues and the runs again, on world's host. A listing that fails is logged on world's human, and the
    /// last one kept, so that a gh that fails for a moment does not stop the drain.
    fn relist(&mut self, world: &Connected) {
        let host = world.with.host;
        match host.labelled_issues(&self.cwd, &self.label) {
            Ok(listed) => self.take(listed),
            Err(e) => world.with.human.log(&format!("{}; going on with the last list", self.unlisted(e.into()))),
        }
        match checkout_runs(host, &self.cwd) {
            Ok(runs) => self.runs = runs,
            Err(e) => world.with.human.log(&format!("could not list the runs again: {e}; going on with the last list")),
        }
    }

    /// The indexes of the listed items, oldest issue first.
    fn order(&self) -> Vec<usize> {
        let mut order: Vec<usize> = (0..self.items.len()).filter(|&i| self.items[i].listed).collect();
        order.sort_by(|&a, &b| self.items[a].issue.created_at.cmp(&self.items[b].issue.created_at));
        order
    }

    /// The checkout's runs of issue number, as the last listing gave them (RunState::issue).
    fn runs_of(&self, number: u64) -> impl Iterator<Item = &CheckoutRun> {
        self.runs.iter().filter(move |run| run.saved.shown().issue.as_ref().is_some_and(|issue| issue.number == number))
    }

    /// Whether item i can start now, as Standing says: a run of it counts as not closed unless its state, as far as it
    /// reads, records that close closed it, so that an unreadable done run is never started over; a pull request that
    /// closes it counts as open when gh cannot say, which is logged on world's human. An issue whose blockers are all
    /// closed is read as its run would read it (refusal) before it counts as startable.
    fn standing(&mut self, i: usize, world: &Connected) -> Standing {
        let item = &self.items[i];
        if !item.listed || item.started {
            return Standing::Skipped(None);
        }
        let number = item.issue.number;
        if let Some(CheckoutRun { saved: run, .. }) =
            self.runs_of(number).find(|r| r.saved.shown().closed_line().is_none())
        {
            let condition = run.condition(world.with.machine).name();
            return Standing::Skipped(Some(format!("its run {} is {condition}, not closed", run.shown().run_id)));
        }
        for url in item.issue.closing_prs.clone() {
            if self.pr_open(&url, world) {
                return Standing::Skipped(Some(format!("pull request {url} closes it")));
            }
        }
        let blockers: Vec<String> =
            self.items[i].issue.blocked_by.iter().filter(|b| b.open).map(|b| b.url.clone()).collect();
        if !blockers.is_empty() {
            return Standing::Waits(blockers);
        }
        match self.refusal(number, world) {
            Some(why) => Standing::Skipped(Some(why)),
            None => Standing::Startable,
        }
    }

    /// Why a run of issue number would refuse it, as its start reads it (Host::issue, start::issue_task): it is
    /// closed, no one with write access wrote any of it, or gh cannot read it; None when a run would take it. Read once
    /// a listing. A run refused so saves no state, so drain skips such an issue rather than starting a run that fails
    /// and leaves nothing for a later drain to stop at.
    fn refusal(&mut self, number: u64, world: &Connected) -> Option<String> {
        if let Some(refusal) = self.refusals.get(&number) {
            return refusal.clone();
        }
        let read = world.with.host.issue(&self.cwd, number);
        let refusal = match read.map_err(OrchestratorError::from).and_then(|issue| issue_task(&issue)) {
            Ok(_) => None,
            Err(e) => Some(e.0),
        };
        self.refusals.insert(number, refusal.clone());
        refusal
    }

    /// Whether the pull request at url is open, asking gh unless it was asked since the last listing; true when gh
    /// cannot say, which is logged on world's human.
    fn pr_open(&mut self, url: &str, world: &Connected) -> bool {
        if let Some(open) = self.open_prs.get(url) {
            return *open;
        }
        let open = match world.with.host.pull_request(&self.cwd, url) {
            Ok(pr) => pr.state == "OPEN",
            Err(e) => {
                let e = OrchestratorError::from(e);
                world.with.human.log(&format!("cannot ask gh about {url} ({e}); taking it as open"));
                true
            }
        };
        self.open_prs.insert(url.to_string(), open);
        open
    }

    /// Fail when a listed issue has a failed run (Condition::Failed), oldest issue first, as a spec whose Run: line
    /// names an unfinished run fails the drain: the human is to resume it, or close or forget it to start the issue
    /// over, before drain takes the issue again. commands is how a hint words a command about a run of the project.
    /// Errors: that, naming the issue, the run and what to do (unfinished_sentence).
    fn failed_run(&self, world: &Connected, commands: &RunCommands) -> Result<(), OrchestratorError> {
        for i in self.order() {
            let issue = &self.items[i].issue;
            for run in self.runs_of(issue.number) {
                if let Condition::Failed(_) = run.saved.condition(world.with.machine) {
                    let run_id = &run.saved.shown().run_id;
                    let commands = run.commands(commands);
                    let unfinished = unfinished_run(run_id, Some(&run.saved), world, &self.cwd, &commands);
                    return Err(OrchestratorError(unfinished_sentence(issue, run_id, &unfinished)));
                }
            }
        }
        Ok(())
    }

    /// Print, for a dry run, the issues a drain would run now, oldest first; with jobs, drain's --jobs, above 1, the
    /// first jobs of them, which it would start at once. Returns its exit status, 0.
    fn dry_run_end(&mut self, jobs: usize, world: &Connected) -> i32 {
        let order = self.order();
        let startable: Vec<usize> =
            order.into_iter().filter(|&i| matches!(self.standing(i, world), Standing::Startable)).collect();
        let names: Vec<&str> = startable.iter().map(|&i| self.items[i].name.as_str()).collect();
        world.say(&if names.is_empty() {
            "would run no issue".to_string()
        } else {
            format!("would run, in order: {}", names.join(", "))
        });
        if jobs > 1 && !names.is_empty() {
            world.say(&format!("would start at once: {}", names[..jobs.min(names.len())].join(", ")));
        }
        0
    }

    /// Print what is left once drain can start nothing, as the last listing says, and return its exit status: 0 when no
    /// labelled issue waits; else EXIT_WAITING. Each issue skipped for a reason the human can act on is printed with it,
    /// and each that waits with the open blockers it waits on, oldest first.
    fn end(&mut self, world: &Connected) -> i32 {
        let mut exit_status = 0;
        for i in self.order() {
            match self.standing(i, world) {
                Standing::Skipped(Some(why)) => world.say(&format!("{}: skipped: {why}", self.items[i].name)),
                Standing::Waits(blockers) => {
                    world.say(&format!("{} waits on:", self.items[i].name));
                    for blocker in blockers {
                        world.say(&format!("    {blocker}: open"));
                    }
                    exit_status = EXIT_WAITING;
                }
                Standing::Skipped(None) | Standing::Startable => {}
            }
        }
        if exit_status == 0 {
            world.say(&format!("no issue labelled {:?} is left to start", self.label));
        }
        exit_status
    }
}

impl Backlog for IssueBacklog {
    /// The oldest listed issue that can start (IssueBacklog::standing), none of busy, the issues and runs listed again
    /// first (relist).
    fn next(&mut self, world: &Connected, busy: &[usize]) -> Option<usize> {
        self.relist(world);
        let order = self.order();
        order.into_iter().find(|&i| !busy.contains(&i) && matches!(self.standing(i, world), Standing::Startable))
    }

    /// Note that the issue has started, so that this drain never starts it again, and give run as a run of the issue
    /// taken as its spec (RunArgs::issue_as_spec), whose state then records the issue. Writes nothing.
    fn start(&mut self, i: usize, run_id: &str, run: &RunArgs, _: &Connected) -> Result<Option<RunArgs>, Stop> {
        let item = &mut self.items[i];
        item.started = true;
        let issue = Some(item.issue.number);
        Ok(Some(RunArgs { issue, issue_as_spec: true, run_id: Some(run_id.to_string()), ..run.clone() }))
    }

    /// Print how the run ended unless it succeeded, and stop the drain unless it did: with the run's exit status when it
    /// finished, EXIT_ERROR when it did not, as Backlog::ended says when it was interrupted. Records nothing: the run's
    /// state is what a later drain reads, which skips the issue while that run is not closed and stops at it while it
    /// failed.
    fn ended(&mut self, i: usize, run_id: &str, outcome: Outcome, world: &Connected) -> Result<Option<i32>, Stop> {
        let issue = &self.items[i].issue;
        let of = format!("issue #{} ({}): run {run_id}", issue.number, issue.url);
        match outcome {
            Outcome::Finished(Finished { code: 0, .. }, _) => Ok(None),
            Outcome::Finished(Finished { code, pr, .. }, _) => {
                let pr = pr.map(|pr| format!(", its pull request {pr}")).unwrap_or_default();
                world.say_err(&format!(
                    "{of} did not succeed (exit status {code}){pr}; drain takes the issue again once that run is \
                     closed or forgotten"
                ));
                Ok(Some(code))
            }
            Outcome::Interrupted(None) => Err(Stop::Interrupted(None)),
            Outcome::Interrupted(Some(backend)) => Err(Stop::Interrupted(Some((run_id.to_string(), backend)))),
            Outcome::InterruptedNoted => Err(Stop::InterruptedNoted),
            Outcome::NoState(how) => {
                world.say_err(&format!("{of} saved no state ({how})"));
                Ok(Some(EXIT_ERROR))
            }
            Outcome::Elsewhere(unfinished) | Outcome::Unfinished(unfinished, _) => {
                world.say_err(&unfinished_sentence(issue, run_id, &unfinished));
                Ok(Some(EXIT_ERROR))
            }
        }
    }

    fn name(&self, i: usize) -> &str {
        &self.items[i].name
    }
}

/// The sentence that tells the human why the issue's run run_id is not finished, and what they can do about it:
/// IssueBacklog's wording of unfinished.
fn unfinished_sentence(issue: &ListedIssue, run_id: &str, unfinished: &Unfinished) -> String {
    let why = &unfinished.why;
    let start_over = format!("close or forget run {run_id} to have drain start the issue over");
    let remedy = match &unfinished.remedy {
        Remedy::StartOver => start_over,
        Remedy::Resume(command) => format!("resume it with `{command}`, or {start_over}"),
        Remedy::Wait => format!("wait for it to finish, or {start_over}"),
        Remedy::ByHand(pr) => {
            let pr = pr.as_deref().map(|p| format!(" (its pull request: {p})")).unwrap_or_default();
            format!("drain with that release, or {start_over} once its work is dealt with{pr}")
        }
    };
    format!("issue #{} ({}): run {run_id} {why}; {remedy}", issue.number, issue.url)
}
