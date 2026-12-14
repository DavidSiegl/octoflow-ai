//! `drain`: run each ready spec in a directory, or each ready ticket of a ready spec that has tickets, one after
//! another or, with --jobs, several at once, each as run --spec runs it in a process of its own, recording each run
//! and how it ended in its header. First it follows the pull requests and runs that earlier drains left behind
//! (refreshed_headers). The specs and tickets, and their headers, are crate::cli::drain::queue's.

use std::collections::HashMap;

use super::args::{DrainArgs, RunArgs};
use super::refresh::{has_conflict, refresh_conflict};
use super::start::{flagged_workflow, watches_pr};
use super::{new_run_id, prune, record_in_state, resume_command, ChildExit, Connected, Ended, Stop};
use crate::constants::{EXIT_ERROR, EXIT_INTERRUPTED, EXIT_WAITING, RUNS_DIR};
use crate::error::OrchestratorError;
use crate::prompts::load_prompts;
use crate::runs::{Condition, Health, RUNNING, STALE};
use crate::state::{Backend, RunState, SavedRun};

pub mod queue;

use queue::{entry, merge, read_queue, status_word, Entries, Kind, Queued, PR_KEY, RUN_KEY, STATUS_KEY};

/// Where drain looks for specs when given no DIR, relative to the current directory.
pub const DRAIN_DIR: &str = ".scratch";
/// The values of a spec's Status: line that drain acts on. A spec moves from SPEC_READY to SPEC_IN_REVIEW, its pull
/// request open, to SPEC_DONE, merged, or straight to SPEC_DONE for a run that watched it merge (--watch-pr); or to
/// SPEC_FOR_HUMAN, for a run that failed, did not succeed, conflicts, or
/// opened no pull request (RunState::nothing_to_publish), which drain leaves only for SPEC_IN_REVIEW, once a succeeded
/// run's conflict is cleared (refreshed_headers). Drain runs no spec with any other value, or none; a spec with tickets
/// it may still make SPEC_DONE, as Kind::Ticketed says. A value is the line's first word (queue::status_word), so a
/// note may follow it.
pub const SPEC_READY: &str = "ready-for-agent";
pub const SPEC_IN_REVIEW: &str = "in-review";
pub const SPEC_DONE: &str = "done";
pub const SPEC_FOR_HUMAN: &str = "ready-for-human";
/// A ticket moves as a spec does, through the same values, but to TICKET_RESOLVED, written `resolved (PR #<n>
/// merged)`, in place of SPEC_DONE (pull_request_header). Its spec turns SPEC_DONE once each of its tickets is
/// TICKET_RESOLVED or TICKET_WONTFIX, as Kind::Ticketed says when. A spec or ticket blocked by one
/// that is TICKET_WONTFIX is held for the human (held).
pub const TICKET_RESOLVED: &str = "resolved";
pub const TICKET_WONTFIX: &str = "wontfix";

/// Run the specs and tickets in args.dir that are ready (queue::read_queue), up to args.jobs at once (drain_ready),
/// recording each in its header, in world on the project at cwd, and say how drain ended (drain_end): with exit status
/// 0 once none it drains is SPEC_READY, EXIT_ERROR when one is held for the human (held), EXIT_WAITING when those left
/// are blocked or gone; or the status of the run that stopped the drain. With args.dry_run, print what it would change
/// and run, and each held for the human, and change nothing, exiting EXIT_ERROR when one is held, else 0. Prints the
/// header changes it made, however it ended.
///
/// Errors (Stop::Failed), before any run starts: the workflow cannot take a spec (Pipeline::seeded_start), or as
/// watches_pr refuses its flags, before anything is changed or printed; and as
/// read_queue and refreshed_headers fail, and a taken-up run's state that changed since the pass read it or cannot be
/// written (forget_cleared); at any point, a spec header that cannot be written, and drain_ready's errors. A Ctrl-C
/// ends it interrupted, with the run it stopped when there was one.
pub(super) fn drain_command(args: &DrainArgs, world: &Connected, cwd: &str) -> Result<Ended, Stop> {
    let interrupt = world.with.interrupt;
    let stopped = |e: OrchestratorError| super::stop(e, interrupt, None);
    let prompts = load_prompts(world.config).map_err(stopped)?;
    let pipeline = flagged_workflow(&args.run, &prompts, world).map_err(stopped)?;
    pipeline.seeded_start().map_err(stopped)?;
    watches_pr(&args.run, &pipeline).map_err(stopped)?;
    let mut queue = read_queue(&args.dir).map_err(stopped)?;
    let target = args.run.target.flags();
    let refreshed = refreshed_headers(&queue, world, cwd, &target, args.dry_run).map_err(stopped)?;
    let mut unwritten = vec![];
    for (i, entries) in refreshed.headers {
        if !queue[i].update(&entries, !args.dry_run, world.with.human).map_err(stopped)? {
            unwritten.push(i);
        }
    }
    // Only for a spec whose header took it up, or had nothing to change, so a drain that fails before, or a spec found
    // gone, keeps the record for the next drain.
    if !args.dry_run {
        let taken: Vec<RunState> =
            refreshed.taken.into_iter().filter(|(i, _)| !unwritten.contains(i)).map(|(_, state)| state).collect();
        forget_cleared(world, cwd, &taken).map_err(stopped)?;
    }
    let by_slug = slug_indexes(&queue);
    let ended_with = if args.dry_run {
        print_changes(&queue, world);
        dry_run_end(&queue, &by_slug, args.jobs, world)
    } else {
        prune::sweep_branches(world, cwd).map_err(stopped)?;
        let drained = drain_ready(args, world, cwd, &mut queue, &by_slug);
        // The changes are printed whether the drain ended or failed.
        print_changes(&queue, world);
        match drained? {
            Some(stopped_with) => stopped_with,
            None => drain_end(&queue, &by_slug, world),
        }
    };
    if interrupt.is_raised() {
        return Err(Stop::Interrupted(None));
    }
    Ok(Ended::Status(ended_with))
}

/// Run each of queue that is startable, up to args.jobs at once, each in a child process of its own (start_run),
/// starting the next whenever one ends, until none is startable and none is running; by_slug indexes queue by slug.
/// Once a run stops the drain (record_end), or the interrupt is raised, nothing more starts: those running are waited
/// for and each run's end recorded.
///
/// Returns None, or the exit status of the first run that stopped the drain. Errors, once every run has ended: a run
/// was interrupted (Stop::Interrupted, naming the run when it was the only one, so that the next drain is what picks up
/// several), or the interrupt was raised while no run was (no run named); else the first of record_end's other errors.
fn drain_ready(
    args: &DrainArgs,
    world: &Connected,
    cwd: &str,
    queue: &mut [Queued],
    by_slug: &HashMap<String, usize>,
) -> Result<Option<i32>, Stop> {
    let interrupt = world.with.interrupt;
    // Each child running, by the key ChildRuns::start gave it: the index in queue of its spec or ticket, and its run id.
    let mut running: HashMap<usize, (usize, String)> = HashMap::new();
    let mut stops = Stops::default();
    loop {
        // Fill each free slot, while nothing has stopped the drain.
        while running.len() < args.jobs && !stops.any() && !interrupt.is_raised() {
            let busy: Vec<usize> = running.values().map(|(i, _)| *i).collect();
            let Some(i) = next_startable(queue, by_slug, world, &busy) else { break };
            let prefix = (args.jobs > 1).then(|| queue[i].slug.clone());
            match start_run(args, world, &mut queue[i], prefix.as_deref()) {
                Ok(Some((run_id, Ok(key)))) => {
                    running.insert(key, (i, run_id));
                }
                Ok(Some((run_id, Err(e)))) => {
                    stops.record(world, record_end(args, world, cwd, &mut queue[i], &run_id, Err(e)))
                }
                Ok(None) => {}
                Err(e) => stops.record(world, Err(e)),
            }
        }
        let Some((key, exited)) = world.child_runs.wait_any(world) else { break };
        let (i, run_id) = running.remove(&key).expect("wait_any gives a child that start gave");
        stops.record(world, record_end(args, world, cwd, &mut queue[i], &run_id, exited));
    }
    stops.end(world)
}

/// How the runs drain_ready recorded so far stopped the drain, each kind's first: as record_end returns it.
#[derive(Default)]
struct Stops {
    /// The exit status of the first run that stopped it, having ended; None while none has.
    exit_code: Option<i32>,
    /// The first error that is not an interrupt.
    failed: Option<Stop>,
    /// Each run that was interrupted, as Stop::Interrupted names it.
    interrupted: Vec<Option<(String, Backend)>>,
}

impl Stops {
    /// Take in how one run ended, as record_end or start_run gives it. An error after the first is printed on world's
    /// standard error, as main prints the one returned, since only one is.
    fn record(&mut self, world: &Connected, ended: Result<Option<i32>, Stop>) {
        match ended {
            Ok(None) => {}
            Ok(Some(code)) => {
                self.exit_code.get_or_insert(code);
            }
            Err(Stop::Interrupted(run)) => self.interrupted.push(run),
            Err(Stop::Failed(e)) if self.failed.is_some() => world.say_err(&format!("error: {e}")),
            Err(e) => self.failed = Some(e),
        }
    }

    /// Whether a run has stopped the drain, so that nothing more starts.
    fn any(&self) -> bool {
        self.exit_code.is_some() || self.failed.is_some() || !self.interrupted.is_empty()
    }

    /// How the drain ends once every run has, as drain_ready returns it, in world. An error an interrupt takes the
    /// place of is printed as record prints one.
    fn end(self, world: &Connected) -> Result<Option<i32>, Stop> {
        if let (Some(Stop::Failed(e)), false) = (&self.failed, self.interrupted.is_empty()) {
            world.say_err(&format!("error: {e}"));
        }
        match (self.interrupted.as_slice(), self.failed) {
            ([only], _) => Err(Stop::Interrupted(only.clone())),
            ([_, ..], _) => Err(Stop::Interrupted(None)),
            ([], Some(e)) => Err(e),
            // A Ctrl-C that no run took.
            ([], None) if world.with.interrupt.is_raised() => Err(Stop::Interrupted(None)),
            ([], None) => Ok(self.exit_code),
        }
    }
}

/// Each of queue's slugs, with its index in queue.
fn slug_indexes(queue: &[Queued]) -> HashMap<String, usize> {
    queue.iter().enumerate().map(|(i, s)| (s.slug.clone(), i)).collect()
}

/// The ticket's spec among queue, by by_slug; None for a spec, and for a ticket whose directory has no spec.md.
fn spec_of<'q>(item: &Queued, queue: &'q [Queued], by_slug: &HashMap<String, usize>) -> Option<&'q Queued> {
    match &item.kind {
        Kind::Ticket(spec) => by_slug.get(spec).map(|&i| &queue[i]),
        _ => None,
    }
}

/// Whether drain runs it: a spec it runs whole, or a ticket whose spec is SPEC_READY as drain last read it
/// (Queued::status_as_read), so that a ticket whose spec went gone while ready is still drain's, to report gone;
/// among queue, by by_slug.
fn drains(item: &Queued, queue: &[Queued], by_slug: &HashMap<String, usize>) -> bool {
    match &item.kind {
        Kind::Spec => true,
        Kind::Ticketed => false,
        Kind::Ticket(_) => {
            spec_of(item, queue, by_slug).is_some_and(|s| s.status_as_read().as_deref() == Some(SPEC_READY))
        }
    }
}

/// Why it is gone (Queued::gone): its own file, or for a ticket its spec's, which then never runs it; None while both
/// can be read. queue and by_slug are as drains's.
fn gone(item: &Queued, queue: &[Queued], by_slug: &HashMap<String, usize>) -> Option<String> {
    if let Some(gone) = &item.gone {
        return Some(gone.clone());
    }
    let spec = spec_of(item, queue, by_slug)?;
    spec.gone.as_ref().map(|gone| format!("its spec {} is gone: {gone}", spec.slug))
}

/// Whether drain runs it next: it drains, is SPEC_READY, is not gone, is not held for the human (held), and waits for
/// nothing unfinished among queue, by by_slug (waits_for, Queued::finished).
fn startable(item: &Queued, queue: &[Queued], by_slug: &HashMap<String, usize>) -> bool {
    drains(item, queue, by_slug)
        && item.status().as_deref() == Some(SPEC_READY)
        && gone(item, queue, by_slug).is_none()
        && held(item, queue, by_slug).is_none()
        && waits_for(item, queue, by_slug).into_iter().all(|b| queue[by_slug[b]].finished())
}

/// The slugs, among queue by by_slug, of what must be finished before it starts: its blockers, then a ticket's spec's.
fn waits_for<'q>(item: &'q Queued, queue: &'q [Queued], by_slug: &HashMap<String, usize>) -> Vec<&'q str> {
    let of_spec = match &item.kind {
        Kind::Ticket(spec) => by_slug.get(spec).map_or(&[][..], |&i| queue[i].blockers.as_slice()),
        _ => &[],
    };
    item.blockers.iter().chain(of_spec).map(String::as_str).collect()
}

/// Why a spec or ticket can never start until the human acts, which holds it out of the drain: what drain could not
/// read for it (Queued::unread), a blocker that is TICKET_WONTFIX, which never finishes, or, for a ticket, that its
/// spec is held; None for one that can. queue and by_slug are as waits_for's.
fn held(item: &Queued, queue: &[Queued], by_slug: &HashMap<String, usize>) -> Option<String> {
    if let Some(unread) = item.unread.first() {
        return Some(unread.clone());
    }
    let wontfix = waits_for(item, queue, by_slug)
        .into_iter()
        .find(|b| queue[by_slug[*b]].status().as_deref() == Some(TICKET_WONTFIX));
    if let Some(wontfix) = wontfix {
        return Some(format!("it is blocked by {wontfix}, which is {TICKET_WONTFIX}"));
    }
    let spec = spec_of(item, queue, by_slug)?;
    held(spec, queue, by_slug).map(|_| format!("its spec {} needs the human", spec.slug))
}

/// The line that says the human must act on item, held for why (held).
fn needs_human_line(item: &Queued, why: &str) -> String {
    format!("{} needs the human: {why}", item.slug)
}

/// The index of the first of queue drain runs next (startable), but those whose indexes are in running, each read
/// again from disk first, so a status the human changed while an earlier one ran counts; None when there is none.
/// Logs each that has become gone.
fn next_startable(
    queue: &mut [Queued],
    by_slug: &HashMap<String, usize>,
    world: &Connected,
    running: &[usize],
) -> Option<usize> {
    for spec in queue.iter_mut() {
        let was_gone = spec.gone.is_some();
        if !spec.reread() && !was_gone {
            let what = if spec.status_as_read().as_deref() == Some(SPEC_READY) { "not running it" } else { "gone" };
            let gone = spec.gone.as_deref().unwrap_or_default();
            world.with.human.log(&format!("{}: {gone}; {what}", spec.slug));
        }
    }
    // One running is still SPEC_READY on disk, with its Run: line, until its end is recorded.
    (0..queue.len()).find(|i| !running.contains(i) && startable(&queue[*i], queue, by_slug))
}

/// A run start_run started: its id, and the key ChildRuns::start gave its child, or why the child could not start.
type Started = (String, Result<usize, OrchestratorError>);

/// Start the spec or ticket as run --spec would with args's flags, in a child process of world's, prefixed so
/// (ChildRuns::start), given the run id drain picks, once its Run: line names that id. Returns that id with the key
/// world's ChildRuns gave the child, or why it could not be started, whose end record_end is then to record; None
/// when the spec is found gone before its Run: line is written, which then starts nothing.
///
/// Errors (Stop::Failed): no run id can be made (new_run_id), or the spec cannot be written.
fn start_run(
    args: &DrainArgs,
    world: &Connected,
    spec: &mut Queued,
    prefix: Option<&str>,
) -> Result<Option<Started>, Stop> {
    let interrupt = world.with.interrupt;
    let clocks = world.with.clocks;
    let stopped = |e: OrchestratorError| super::stop(e, interrupt, None);
    let run_id = new_run_id(clocks.wall(), &clocks.zone()).map_err(stopped)?;
    if !spec.update(&vec![(RUN_KEY, run_id.clone())], true, world.with.human).map_err(stopped)? {
        return Ok(None);
    }
    let run = RunArgs { spec: Some(spec.file.path.clone()), run_id: Some(run_id.clone()), ..args.run.clone() };
    let started = world.child_runs.start(world, &run.argv(), prefix);
    Ok(Some((run_id, started)))
}

/// Record in the spec's header how its run run_id, started by start_run, ended, from its saved state, as run_end reads
/// it; exited is how its child exited, or why it could not be started or waited for.
///
/// Returns None when the run succeeded without conflicts, and the spec is SPEC_IN_REVIEW, SPEC_DONE (a ticket
/// TICKET_RESOLVED) for a run that watched its pull request merge, or SPEC_FOR_HUMAN for a run that opened no pull
/// request (SPEC_READY's doc), or gone; otherwise the exit status that stops the drain, having
/// printed why on standard error: the finished run's own (run_exit_code); EXIT_ERROR, the spec staying SPEC_READY, for a
/// run another orchestrator took over, which it is still running; and EXIT_ERROR, the spec made SPEC_FOR_HUMAN, for a
/// run that is not finished otherwise, its own child's crash among them, and for a child that saved no state, whose
/// exit status, or why it could not be run, is printed, its Run: line removed. A header write to a gone spec is logged
/// instead (Queued::update).
///
/// Errors: the run's state cannot be listed, or the spec cannot be written (Stop::Failed); the run was interrupted
/// (Stop::Interrupted, with its id once it saved its state, its Run: line removed before), by drain's Ctrl-C or as the
/// child's exit says (interrupted_exit), unless it finished first, which is then recorded, or another orchestrator
/// took it over.
fn record_end(
    args: &DrainArgs,
    world: &Connected,
    cwd: &str,
    spec: &mut Queued,
    run_id: &str,
    exited: Result<ChildExit, OrchestratorError>,
) -> Result<Option<i32>, Stop> {
    let interrupt = world.with.interrupt;
    let human = world.with.human;
    let stopped = |e: OrchestratorError| super::stop(e, interrupt, None);
    let saved = world.with.host.run_state(cwd, run_id).map_err(stopped)?;
    let interrupted = interrupt.is_raised() || exited.as_ref().is_ok_and(|child| interrupted_exit(&child.status));
    let target = args.run.target.flags();
    let Some(saved) = saved else {
        // No run of that id exists, so the Run: line goes: a later drain would stop at it (unfinished_run).
        spec.update(&vec![(RUN_KEY, String::new())], true, human).map_err(stopped)?;
        if interrupted {
            return Err(Stop::Interrupted(None));
        }
        let how = match exited {
            Ok(child) => child.status.to_string(),
            Err(e) => e.0,
        };
        let why = format!("{} {}: run {run_id} saved no state ({how})", spec.noun(), spec.slug);
        return for_human(world, spec, &why).map_err(stopped);
    };
    let stopped = |e: OrchestratorError| super::stop(e, interrupt, Some((run_id, saved.shown().backend)));
    let ended = match (run_end(spec, run_id, Some(&saved), world, cwd, &target), &exited) {
        // A run its own child still owns, whose beat is fresh, reads as running though that child exited without
        // releasing it, as a panic or a kill leaves it.
        (Err(unfinished), Ok(child)) if unfinished.running && owned_by(saved.shown(), world, child.pid) => {
            let why = format!("was left unreleased by its process {}, which exited ({})", child.pid, child.status);
            Err(Unfinished { why, remedy: resume_remedy(spec, run_id, &target), running: false })
        }
        (ended, _) => ended,
    };
    match ended {
        Ok((entries, status)) => {
            spec.update(&entries, true, human).map_err(stopped)?;
            Ok((status != 0).then_some(status))
        }
        Err(unfinished) if unfinished.running => {
            // Another orchestrator drives the run now; the next drain finds it by the Run: line and records its end.
            world.say_err(&unfinished.sentence(spec, run_id));
            world.say_err(&format!("{} stays {SPEC_READY}; run drain again once that run has ended", spec.slug));
            Ok(Some(EXIT_ERROR))
        }
        Err(_) if interrupted => Err(Stop::Interrupted(Some((run_id.to_string(), saved.shown().backend)))),
        Err(unfinished) => for_human(world, spec, &unfinished.sentence(spec, run_id)).map_err(stopped),
    }
}

/// Whether state names, as its owner, process pid on world's machine.
fn owned_by(state: &RunState, world: &Connected, pid: u32) -> bool {
    state.owner.as_ref().is_some_and(|o| o.pid == pid && o.host == world.with.machine.name())
}

/// Whether a child run's exit status says it was interrupted, as a run whose Ctrl-C reached it alone ends: with
/// EXIT_INTERRUPTED, or by one of the signals that raise its Interrupt (crate::interrupt::SIGNALS).
fn interrupted_exit(status: &std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    let by_signal = status.signal().is_some_and(|n| crate::interrupt::SIGNALS.iter().any(|s| *s as i32 == n));
    status.code() == Some(EXIT_INTERRUPTED) || by_signal
}

/// Make the spec SPEC_FOR_HUMAN for why, its run's end, printed first on standard error so that it survives a header
/// write that fails; and give EXIT_ERROR, the status that stops the drain. Errors: as Queued::update.
fn for_human(world: &Connected, spec: &mut Queued, why: &str) -> Result<Option<i32>, OrchestratorError> {
    world.say_err(why);
    if spec.update(&vec![(STATUS_KEY, SPEC_FOR_HUMAN.to_string())], true, world.with.human)? {
        world.say_err(&format!("{} is {SPEC_FOR_HUMAN}", spec.slug));
    }
    Ok(Some(EXIT_ERROR))
}

/// Print the change_line of each of queue that drain changed, in their order.
fn print_changes(queue: &[Queued], world: &Connected) {
    for spec in queue.iter().filter(|s| s.changed) {
        world.say(&spec.change_line());
    }
}

/// Those of queue, by by_slug, that a drain which can start nothing more leaves to report: each it drains that was
/// SPEC_READY as drain last read it, each Ticketed spec so that is held for the human (held), which may have no ticket
/// to report it, and each Ticketed spec with a ticket drain cannot read (Queued::unread), whatever its status.
fn left<'q>(queue: &'q [Queued], by_slug: &HashMap<String, usize>) -> Vec<&'q Queued> {
    let ready = |s: &Queued| s.status_as_read().as_deref() == Some(SPEC_READY);
    let held_ticketed = |s: &Queued| s.kind == Kind::Ticketed && held(s, queue, by_slug).is_some();
    let unread_ticket = |s: &Queued| s.kind == Kind::Ticketed && !s.unread.is_empty();
    queue.iter().filter(|s| (ready(s) && (drains(s, queue, by_slug) || held_ticketed(s))) || unread_ticket(s)).collect()
}

/// Print, for a dry run, the specs and tickets of queue a drain would run, in order; with jobs, drain's --jobs, above
/// 1, the first jobs of them, which it would start at once; then each it would hold for the human (held) with why.
/// Return its exit status: EXIT_ERROR when one is held, else 0. by_slug indexes queue.
fn dry_run_end(queue: &[Queued], by_slug: &HashMap<String, usize>, jobs: usize, world: &Connected) -> i32 {
    let order: Vec<&str> = queue.iter().filter(|s| startable(s, queue, by_slug)).map(|s| s.slug.as_str()).collect();
    world.say(&if order.is_empty() {
        "would run no spec".to_string()
    } else {
        format!("would run, in order: {}", order.join(", "))
    });
    if jobs > 1 && !order.is_empty() {
        world.say(&format!("would start at once: {}", order[..jobs.min(order.len())].join(", ")));
    }
    let mut ended_with = 0;
    for item in left(queue, by_slug) {
        if let Some(why) = held(item, queue, by_slug) {
            world.say(&needs_human_line(item, &why));
            ended_with = EXIT_ERROR;
        }
    }
    ended_with
}

/// Print what is left once drain can start nothing (left), and return its exit status: 0 when nothing is;
/// EXIT_ERROR when one is held for the human (held), each printed with why; else EXIT_WAITING, for those left blocked,
/// or gone.
fn drain_end(queue: &[Queued], by_slug: &HashMap<String, usize>, world: &Connected) -> i32 {
    let left = left(queue, by_slug);
    if left.is_empty() {
        world.say("all specs cleared");
        return 0;
    }
    let mut exit_status = EXIT_WAITING;
    // A blocker's line: its status and pull request, or why it is gone.
    let say_blocker = |slug: &str| {
        let blocker = &queue[by_slug[slug]];
        if let Some(gone) = &blocker.gone {
            world.say(&format!("    {slug}: gone ({gone})"));
        } else {
            let status = queue::status_text(blocker.status());
            let pr = blocker.pr().filter(|p| !p.is_empty()).map(|p| format!("  {p}")).unwrap_or_default();
            world.say(&format!("    {slug}: {status}{pr}"));
        }
    };
    for item in left {
        if let Some(gone) = gone(item, queue, by_slug) {
            world.say(&format!("{}: gone ({gone})", item.slug));
            continue;
        }
        if let Some(why) = held(item, queue, by_slug) {
            world.say(&needs_human_line(item, &why));
            exit_status = EXIT_ERROR;
            continue;
        }
        world.say(&format!("{} waits on:", item.slug));
        for b in waits_for(item, queue, by_slug) {
            say_blocker(b);
        }
    }
    exit_status
}

/// What has become of the pull requests and runs that earlier drains left behind (Refreshed): the header lines to set,
/// each of queue followed to where it settles in this pass (settled_header), so that a pull request already merged or
/// closed frees its dependants in this drain, and a Ticketed spec SPEC_DONE once its tickets are (Kind::Ticketed); and
/// the runs whose cleared conflict this pass took up. A ticket's Run: line is read only while drain may run it: its
/// spec.md is there, SPEC_READY and not held for the human (held), so a stale one under a held spec stops no drain. It
/// refreshes a run's conflict and logs what refresh_conflict did; with dry_run, it does nothing of that, and gives the
/// header lines as though it had. It changes no run's conflict_cleared: the caller does, with forget_cleared.
///
/// cwd is the project, where gh asks about pull requests and the runs are, on world's host; target is the --machine
/// and --cwd flags as given, for a resume command. Errors: as Host::pull_request and refresh_conflict, and a run on a
/// SPEC_READY spec's Run: line that is not finished (run_end), the message naming the spec, the run and what to do
/// about it.
pub fn refreshed_headers(
    queue: &[Queued],
    world: &Connected,
    cwd: &str,
    target: &[String],
    dry_run: bool,
) -> Result<Refreshed, OrchestratorError> {
    let statuses = [SPEC_READY, SPEC_IN_REVIEW, SPEC_FOR_HUMAN];
    // Read once, and only when a spec's run is to be looked at.
    let looked_at = |s: &Queued| {
        s.run().is_some_and(|r| !r.is_empty()) && s.status().is_some_and(|st| statuses.contains(&st.as_str()))
    };
    let runs = if queue.iter().any(looked_at) { world.with.host.run_states(cwd)? } else { vec![] };
    let mut prs = PullRequestStates { world, cwd, states: HashMap::new() };
    let mut refreshed = Refreshed { headers: vec![], taken: vec![] };
    let by_slug = slug_indexes(queue);
    for (i, spec) in queue.iter().enumerate() {
        let mut taken = vec![];
        let reads_run = match spec.kind {
            Kind::Ticket(_) => spec_of(spec, queue, &by_slug)
                .is_some_and(|s| s.status().as_deref() == Some(SPEC_READY) && held(s, queue, &by_slug).is_none()),
            _ => true,
        };
        let entries = settled_header(spec, reads_run, &runs, &mut prs, &mut taken, target, dry_run)?;
        refreshed.taken.extend(taken.into_iter().map(|state| (i, state)));
        if !entries.is_empty() {
            refreshed.headers.push((i, entries));
        }
    }
    // Each ticket's status as this pass leaves it.
    let settled = |i: usize| {
        let set = refreshed.headers.iter().find(|(at, _)| *at == i).and_then(|(_, e)| entry(e, STATUS_KEY));
        set.map(|s| status_word(s).to_string()).or_else(|| queue[i].status())
    };
    // A held Ticketed spec, one with a ticket it could not read among them, is not done while the human has yet to
    // act; nor is a wontfix one, which the human closed with nothing merged, or one without a Status: line, which has
    // no line to set.
    let mut done = vec![];
    for (i, spec) in queue.iter().enumerate() {
        let status = spec.status();
        if spec.kind != Kind::Ticketed
            || held(spec, queue, &by_slug).is_some()
            || status.is_none()
            || [SPEC_DONE, TICKET_WONTFIX].contains(&status.as_deref().unwrap_or_default())
        {
            continue;
        }
        let ticket = Kind::Ticket(spec.slug.clone());
        let mut tickets = (0..queue.len()).filter(|&t| queue[t].kind == ticket);
        if tickets.all(|t| settled(t).is_some_and(|s| [TICKET_RESOLVED, TICKET_WONTFIX].contains(&s.as_str()))) {
            done.push((i, vec![(STATUS_KEY, SPEC_DONE.to_string())]));
        }
    }
    refreshed.headers.extend(done);
    Ok(refreshed)
}

/// What refreshed_headers found in one pass.
pub struct Refreshed {
    /// The header lines to set, by the index of their spec or ticket among the queue, one pair for each that has any.
    pub headers: Vec<(usize, Entries)>,
    /// The saved states, as read, of the runs whose conflict_cleared the pass took up (cleared_conflict), each by the
    /// index of the spec that took it up, whose header lines, if any, are in headers.
    pub taken: Vec<(usize, RunState)>,
}

/// Remove conflict_cleared from the state of each run of taken, as refreshed_headers read it, so that no later drain
/// takes it up again (RunState::conflict_cleared); for the caller to do once the headers that took them up are
/// written, for the runs of specs whose header was written or had nothing to change. cwd is the project, on world's host. Errors, naming the run: as record_in_state.
pub fn forget_cleared(world: &Connected, cwd: &str, taken: &[RunState]) -> Result<(), OrchestratorError> {
    for state in taken {
        let run_id = &state.run_id;
        record_in_state(
            world.with.host,
            cwd,
            state,
            |s| s.conflict_cleared = None,
            "drain took up its cleared conflict",
        )
        .map_err(|e| OrchestratorError(format!("run {run_id}: {e}")))?;
    }
    Ok(())
}

/// The states gh gives pull requests in one refreshed_headers pass, OPEN, CLOSED or MERGED by URL: each asked of gh
/// once at most, or taken from what a conflict refresh was told (learn).
struct PullRequestStates<'w, 'a> {
    /// Whom to ask, and in which project, as refreshed_headers says.
    world: &'w Connected<'a>,
    cwd: &'w str,
    /// By URL, each state heard in this pass.
    states: HashMap<String, String>,
}

impl PullRequestStates<'_, '_> {
    /// Take state as the pull request's at url for the rest of the pass, as gh gave it another way.
    fn learn(&mut self, url: &str, state: &str) {
        self.states.insert(url.to_string(), state.to_string());
    }

    /// The pull request's state at url, if this pass has heard it; None, asking no one, if not.
    fn known(&self, url: &str) -> Option<&str> {
        self.states.get(url).map(String::as_str)
    }

    /// The pull request's state at url, asking gh unless this pass has heard it. Errors: as Host::pull_request.
    fn state(&mut self, url: &str) -> Result<String, OrchestratorError> {
        if let Some(state) = self.states.get(url) {
            return Ok(state.clone());
        }
        let state = self.world.with.host.pull_request(self.cwd, url)?.state;
        self.states.insert(url.to_string(), state.clone());
        Ok(state)
    }
}

/// The header lines to set for the spec or ticket, empty for none, from these steps in this order, each on the status the one
/// before it left:
///
/// 1. a SPEC_IN_REVIEW or SPEC_FOR_HUMAN spec's run, its conflict refreshed, or found cleared by a refresh before
///    this drain (conflict_header), which can make a SPEC_FOR_HUMAN spec SPEC_IN_REVIEW with its pull request;
/// 2. with reads_run, a SPEC_READY spec's finished run on its Run: line, which an interrupted drain leaves
///    (run_end): SPEC_IN_REVIEW with its pull request, SPEC_DONE (a ticket's TICKET_RESOLVED) for a run that watched
///    it merge, or SPEC_FOR_HUMAN; a conflict a refresh cleared is
///    taken up so, its run added to taken;
/// 3. a spec now SPEC_IN_REVIEW with a pull request, or SPEC_FOR_HUMAN with one whose state step 1 heard, which it
///    hears only of a run whose conflict is refreshed or was cleared: SPEC_DONE, or a ticket's TICKET_RESOLVED, once
///    it is merged, SPEC_FOR_HUMAN once it is closed (pull_request_header).
///
/// gh hears of each pull request once a pass (prs). runs are Host::run_states's; taken is Refreshed::taken, so far; the
/// rest is as refreshed_headers says. Errors: as those steps.
fn settled_header(
    spec: &Queued,
    reads_run: bool,
    runs: &[SavedRun],
    prs: &mut PullRequestStates,
    taken: &mut Vec<RunState>,
    target: &[String],
    dry_run: bool,
) -> Result<Entries, OrchestratorError> {
    let mut entries: Entries = vec![];
    let status = spec.status();
    let run = spec.run().filter(|r| !r.is_empty());
    match (status.as_deref(), run) {
        (Some(SPEC_IN_REVIEW | SPEC_FOR_HUMAN), _) => {
            merge(&mut entries, conflict_header(spec, runs, prs, taken, dry_run)?)
        }
        (Some(SPEC_READY), Some(run)) if reads_run => {
            let ended = run_end(spec, &run, saved_run(runs, &run), prs.world, prs.cwd, target);
            let (finished, _) = ended.map_err(|u| OrchestratorError(u.sentence(spec, &run)))?;
            merge(&mut entries, finished);
            let state = saved_run(runs, &run).and_then(|r| r.state().ok());
            if let Some(state) = state.filter(|s| cleared_conflict(s).is_some()) {
                taken.push(state.clone());
            }
        }
        _ => {}
    }
    let status = entry(&entries, STATUS_KEY).map(String::from).or(status);
    let pr = entry(&entries, PR_KEY).map(String::from).or_else(|| spec.pr()).filter(|p| !p.is_empty());
    if let Some(pr) = pr {
        let follow = status.as_deref() == Some(SPEC_IN_REVIEW)
            || (status.as_deref() == Some(SPEC_FOR_HUMAN) && prs.known(&pr).is_some());
        if follow {
            let settled = pull_request_header(spec, &prs.state(&pr)?, &pr);
            if entry(&settled, STATUS_KEY).map(|s| status_word(s).to_string()).or_else(|| status.clone()) != status {
                merge(&mut entries, settled);
            }
        }
    }
    Ok(entries)
}

/// The run of runs whose id is run_id, readable or not; None when there is none.
fn saved_run<'r>(runs: &'r [SavedRun], run_id: &str) -> Option<&'r SavedRun> {
    runs.iter().find(|r| r.shown().run_id == run_id)
}

/// Refresh the run on the spec's Run: line, if it has_conflict, as refreshed_headers says, telling prs the state gh
/// gave its pull request, and return the header lines that sets: SPEC_IN_REVIEW and the pull request for a
/// SPEC_FOR_HUMAN spec whose succeeded run's pull request is open and no longer conflicts; none otherwise, and for a
/// run not among runs, Host::run_states's, or one whose state cannot be read, which is logged with why.
///
/// A run whose conflict a refresh before this drain cleared (cleared_conflict) counts as one this refresh cleared, its
/// pull request's state asked of prs, and is added to taken once gh has answered. If gh cannot answer, that is logged
/// and the spec left as it is, the record kept for the next drain: each drain asks again, and none fails for it.
fn conflict_header(
    spec: &Queued,
    runs: &[SavedRun],
    prs: &mut PullRequestStates,
    taken: &mut Vec<RunState>,
    dry_run: bool,
) -> Result<Entries, OrchestratorError> {
    let Some(run) = spec.run().and_then(|run| saved_run(runs, &run)) else { return Ok(vec![]) };
    let state = match run.state() {
        Ok(state) => state,
        Err(e) => {
            prs.world.with.human.log(&format!("{}: {e}; {} is left as it is", run.shown().run_id, spec.slug));
            return Ok(vec![]);
        }
    };
    // The pull request whose conflict is cleared now, while it is open; None when there is none.
    let cleared_open = if has_conflict(state) {
        let check = refresh_conflict(prs.world, prs.cwd, state, dry_run, false)?;
        if !dry_run {
            prs.world.with.human.log(&check.line());
        }
        prs.learn(&check.url, &check.pr_state);
        (check.pr_state == "OPEN" && check.clears()).then_some(check.url)
    } else if let Some(url) = cleared_conflict(state) {
        match prs.state(&url) {
            Ok(pr_state) => {
                taken.push(state.clone());
                (pr_state == "OPEN").then_some(url)
            }
            Err(e) => {
                let run_id = &state.run_id;
                prs.world.with.human.log(&format!(
                    "{run_id}: cannot ask gh about {url}, whose conflict refresh cleared ({e}); {} is left as it is \
                     until a drain can",
                    spec.slug
                ));
                None
            }
        }
    } else {
        None
    };
    let succeeded = state.succeeded();
    match cleared_open {
        Some(url) if spec.status().as_deref() == Some(SPEC_FOR_HUMAN) && succeeded => {
            Ok(vec![(STATUS_KEY, SPEC_IN_REVIEW.into()), (PR_KEY, url)])
        }
        _ => Ok(vec![]),
    }
}

/// The pull request whose conflict a refresh run by hand cleared for the run whose state is state, which no drain has
/// taken up yet (RunState::conflict_cleared); None for a run without one.
fn cleared_conflict(state: &RunState) -> Option<String> {
    state.conflict_cleared.clone().filter(|u| !u.is_empty())
}

/// The header lines to set for a spec or ticket whose pull request at url is in state, as gh gives it: for MERGED,
/// SPEC_DONE, or a ticket's TICKET_RESOLVED with the pull request's number; SPEC_FOR_HUMAN for CLOSED; none for OPEN.
fn pull_request_header(item: &Queued, state: &str, url: &str) -> Entries {
    match state {
        "MERGED" => merged_header(item, url),
        "CLOSED" => vec![(STATUS_KEY, SPEC_FOR_HUMAN.into())],
        _ => vec![],
    }
}

/// The header lines to set for a spec or ticket whose pull request at url merged: SPEC_DONE, or a ticket's
/// TICKET_RESOLVED with the pull request's number.
fn merged_header(item: &Queued, url: &str) -> Entries {
    if matches!(item.kind, Kind::Ticket(_)) {
        let number = url.trim_end_matches('/').rsplit('/').next().unwrap_or(url);
        vec![(STATUS_KEY, format!("{TICKET_RESOLVED} (PR #{number} merged)"))]
    } else {
        vec![(STATUS_KEY, SPEC_DONE.into())]
    }
}

/// How the run run_id on the spec's Run: line ended, as its saved state says, run being the run as Host::run_states
/// gives it (None for no such run): for a finished one, the header lines to set and the run's exit status
/// (super::run_exit_code). The lines are SPEC_IN_REVIEW and its pull request for one that succeeded without conflicts
/// and opened one, SPEC_DONE (a ticket's TICKET_RESOLVED) instead for such a run that watched its pull request,
/// which it succeeds only once that merged and its merge commit built (Workflow::watch); SPEC_FOR_HUMAN otherwise
/// (SPEC_READY's doc), with its pull request if it has one. This is how drain records every run's end: one it ran
/// (record_end) and one an earlier drain left (settled_header).
///
/// world and cwd are the project's, as refreshed_headers says; target is the --machine and --cwd flags as given, for
/// a resume command. Errors (Unfinished): the run is not finished, being running, stale, failed, closed or not among
/// the runs, or is done but cannot be read (SavedRun::problem).
fn run_end(
    spec: &Queued,
    run_id: &str,
    run: Option<&SavedRun>,
    world: &Connected,
    cwd: &str,
    target: &[String],
) -> Result<(Entries, i32), Unfinished> {
    let Some(s) = run.and_then(|r| r.state().ok()).filter(|s| s.done()) else {
        return Err(unfinished_run(spec, run_id, run, world, cwd, target));
    };
    let pr = s.pr_url.clone().filter(|p| !p.is_empty());
    let code = super::run_exit_code(s);
    let mut entries = match &pr {
        Some(pr) if code == 0 && s.watch_pr => merged_header(spec, pr),
        Some(_) if code == 0 => vec![(STATUS_KEY, SPEC_IN_REVIEW.into())],
        _ => vec![(STATUS_KEY, SPEC_FOR_HUMAN.into())],
    };
    entries.extend(pr.map(|pr| (PR_KEY, pr)));
    Ok((entries, code))
}

/// Why a run on a spec's Run: line is not finished (run_end), and what the human can do about it.
struct Unfinished {
    /// What became of the run, as a clause: "failed: …", "is running (…)".
    why: String,
    /// What the human can do, as a clause: resume it, wait for it, or start the spec over.
    remedy: String,
    /// True when an orchestrator may drive it still (Condition::running_why).
    running: bool,
}

impl Unfinished {
    /// The sentence that tells the human, naming the spec and its run run_id.
    fn sentence(&self, spec: &Queued, run_id: &str) -> String {
        let Unfinished { why, remedy, .. } = self;
        format!("{} {}: run {run_id}, on its {RUN_KEY}: line, {why}; {remedy}", spec.noun(), spec.slug)
    }
}

/// What the human can do to start the spec over, as Unfinished::remedy's clause.
fn start_over(spec: &Queued) -> String {
    format!("remove the {RUN_KEY}: line from {} to start the {} over", spec.file.path, spec.noun())
}

/// What the human can do with an unfinished run run_id of the spec's that can be resumed, as Unfinished::remedy's
/// clause: resume it, its command with target's --machine and --cwd flags, or start the spec over.
fn resume_remedy(spec: &Queued, run_id: &str, target: &[String]) -> String {
    format!("resume it with `{}`, or {}", resume_command(run_id, target), start_over(spec))
}

/// Why the run run_id on the spec's Run: line is not finished, for run_end: for a done run whose state cannot be read,
/// why the human is to settle its spec instead. run is the run as Host::run_states gives it, None when there is no
/// such run; it must not be both readable and done. world, cwd and target are as run_end's.
fn unfinished_run(
    spec: &Queued,
    run_id: &str,
    run: Option<&SavedRun>,
    world: &Connected,
    cwd: &str,
    target: &[String],
) -> Unfinished {
    let start_over = start_over(spec);
    let unfinished = |why: String, remedy: String| Unfinished { why, remedy, running: false };
    let Some(run) = run else {
        return unfinished(format!("is not under {cwd}/{RUNS_DIR}"), start_over);
    };
    let s = run.shown();
    let resume = || resume_remedy(spec, run_id, target);
    let condition = run.condition(world.with.machine);
    match &condition {
        Condition::Closed(closed) => unfinished(format!("was closed ({closed})"), start_over),
        // An unreadable run is closed or done only as far as its state reads.
        Condition::Unreadable { .. } if let Some(closed) = s.closed_line() => {
            unfinished(format!("was closed ({closed})"), start_over)
        }
        // A run still running is waited for whatever release drives it, since the remedy for a state this release
        // cannot read is removing its directory; resume refuses any other such run, and the problem says what to do
        // instead.
        Condition::Running { .. } | Condition::Unreadable { health: Some(Health::Running(_)), .. } => {
            let why = condition.running_why().unwrap_or_default();
            Unfinished {
                why: format!("is {RUNNING} ({why})"),
                remedy: format!("wait for it to finish, or {start_over}"),
                running: true,
            }
        }
        // Starting over would do a finished run's work twice, so its spec's header is the human's to set.
        Condition::Unreadable { problem, .. } if s.done() => {
            let pr = s
                .pr_url
                .as_deref()
                .filter(|p| !p.is_empty())
                .map(|p| format!(" (its pull request: {p})"))
                .unwrap_or_default();
            unfinished(
                format!("is done but cannot be read: {problem}"),
                format!("drain with that release, or set its {STATUS_KEY}: and {PR_KEY}: lines by hand{pr}"),
            )
        }
        Condition::Unreadable { problem, .. } => unfinished(format!("cannot be resumed: {problem}"), start_over),
        Condition::Failed(error) => unfinished(format!("failed: {error}"), resume()),
        Condition::Stale { why, .. } => unfinished(format!("is {STALE} ({why})"), resume()),
        Condition::Finished { .. } => unreachable!("unfinished_run is never given a readable done run"),
    }
}

#[cfg(test)]
mod tests;
