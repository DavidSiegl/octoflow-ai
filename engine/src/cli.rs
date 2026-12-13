//! The orchestrator program's command line: [`main`] reads the arguments (crate::cli::args), connects to herdr and the
//! project's host, runs the command and turns how it ended into the program's exit status and its last lines. A command
//! joins as a [`Command`] arm of [`run_command`], given the same [`Connected`], or, when it needs no herdr pane, of
//! [`herdrless_command`], given the same [`Local`]. serve is neither: it is crate::serve's, which main runs before it
//! starts the other commands' signal handling. `run`
//! and `resume` are here and in crate::cli::start, resume's check of the run it takes up in crate::cli::resume_check;
//! the commands about a project's runs in crate::cli::listing, prune
//! and close; `workflows`, `drain`, `refresh` and `doctor` in modules of their names.

use std::cell::Cell;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::ExitStatus;
use std::sync::OnceLock;

use crate::acp::{AcpAgents, LeftoverGroups};
use crate::agents::{Agents, EitherBackend, RunPlaces};
use crate::constants::{
    EXIT_CHANGES_REQUESTED, EXIT_CONFLICT, EXIT_ERROR, EXIT_INTERRUPTED, NO_VERDICT, PROGRAM, STATE_FILE,
};
use crate::env::ConfigDir;
use crate::error::OrchestratorError;
use crate::harness::AgentSettings;
use crate::herdr::ProcessHerdr;
use crate::host::{Host, ProcessHost};
use crate::human::Notify;
use crate::interrupt::Interrupt;
use crate::package_index::PackageIndexes;
use crate::pipeline::Pipeline;
use crate::run_commands::RunCommands;
use crate::runs::{local_host, pid_alive, ThisMachine};
use crate::spec_file::{read_spec_file, SpecFile};
use crate::state::{run_dir, Backend, RunState};
use crate::workflow::{Collaborators, DesktopNotify, LocalHuman, RunSettings, Stopped, SystemClocks, Workflow};
use serde_json::Value;

pub mod args;
pub mod close;
pub mod complete;
pub mod doctor;
pub mod drain;
pub mod forget;
pub mod listing;
pub mod prune;
pub mod refresh;
pub(crate) mod resume_check;
pub(crate) mod start;
pub mod sweep;
mod workflows;

pub use args::{parse_args, Command, RunsCommand, Target};
pub(crate) use start::new_run_id;
pub use start::{new_state, resumable_state, resumed_state, START_LOG};

/// What a command talks to once connected: the Workflow's collaborators and where the orchestrator's configuration
/// is.
#[derive(Clone, Copy)]
pub struct Connected<'a> {
    /// Every collaborator a Workflow is given.
    pub with: Collaborators<'a>,
    /// Where the project's runs have agents, read from their saved state, as close tells and ends them: a herdr run's
    /// workspace, an ACP run's leftover agents (crate::agents::EitherBackend), whichever backend with.agents drives.
    pub places: &'a dyn RunPlaces,
    /// The orchestrator's configuration directory on this machine: its prompt and workflow files.
    pub config: &'a ConfigDir,
    /// The program's standard output, which takes text as it is, a line with its line end: what a command prints.
    pub stdout: &'a dyn Fn(&str),
    /// The program's standard error, as stdout takes text: what a command prints there itself, not its log.
    pub stderr: &'a dyn Fn(&str),
    /// How a run is driven to its verdict: run_workflow, which a test replaces to script the run.
    pub workflow: &'a RunWorkflow<'a>,
    /// How drain runs each run in a process of its own: child_run, which a test replaces with the run played in this
    /// process.
    pub run_child: &'a RunChild<'a>,
    /// True when the command was given --acp (Target::acp), which only serve passes: its agents run over ACP, and it
    /// may act on the desktop app's runs, which the CLI's commands otherwise refuse (refuse_app_run).
    pub acp: bool,
}

/// Drives the run a state describes through its workflow, as run_workflow does: given the world, the state, the
/// workflow, for a run started from a spec, the spec, and how the run's hints word a command (RunSettings::commands).
pub type RunWorkflow<'w> =
    dyn Fn(&Connected, RunState, Pipeline, Option<SpecFile>, &RunCommands) -> Result<Ran, Stopped> + 'w;

/// Runs this program in a child process with these arguments after its name, as child_run does, given the world it is
/// started from, and gives the child once it has exited. Errors: the child cannot be started or waited for.
pub type RunChild<'w> = dyn Fn(&Connected, &[String]) -> Result<ChildExit, OrchestratorError> + 'w;

/// A child process RunChild ran, once it has exited.
#[derive(Clone, Copy, Debug)]
pub struct ChildExit {
    /// Its process id on this machine, as an owner record it saved names it (crate::state::Owner::pid).
    pub pid: u32,
    /// How it ended.
    pub status: ExitStatus,
}

impl Connected<'_> {
    /// Print line and a line end on standard output.
    pub fn say(&self, line: &str) {
        (self.stdout)(&format!("{line}\n"));
    }

    /// Print text on standard output as it is, adding no line end.
    pub fn print(&self, text: &str) {
        (self.stdout)(text);
    }

    /// Print line and a line end on standard error.
    pub fn say_err(&self, line: &str) {
        (self.stderr)(&format!("{line}\n"));
    }
}

/// What a command that needs no herdr pane talks to: this machine, where the orchestrator runs; also what connect
/// reaches herdr and the project's host from.
pub(super) struct Local<'a> {
    /// This machine: its commands, git among them, and over SSH from it a herdr machine's (doctor).
    pub host: &'a ProcessHost,
    /// The herdr here, its commands forwarded to the herdr machine given (ProcessHerdr::new).
    pub herdr: &'a dyn Fn(Option<&str>) -> ProcessHerdr,
    /// Whether this process runs in a pane herdr manages (in_herdr_pane).
    pub in_herdr_pane: bool,
    /// The current directory (current_dir). Errors: it is gone or not UTF-8.
    pub cwd: &'a dyn Fn() -> Result<String, OrchestratorError>,
    /// The orchestrator's configuration directory on this machine.
    pub config: &'a ConfigDir,
    /// The program's standard output, as Connected's stdout.
    pub stdout: &'a dyn Fn(&str),
    /// The program's standard error, which takes text as it is, a line with its line end.
    pub stderr: &'a dyn Fn(&str),
    /// The Ctrl-C, a SIGTERM or a SIGHUP: once raised, the command ends interrupted.
    pub interrupt: &'a Interrupt,
}

/// How a command ended, when it ended as it should.
pub(super) enum Ended {
    /// A run or a resume, to its verdict.
    Ran(Box<Ran>),
    /// Any other command, which has printed what it had, with the program's exit status.
    Status(i32),
}

/// How a run a Workflow drove ended, for the program's last line and exit status (finish).
pub struct Ran {
    /// The run's state as the Workflow left it, at its end. Its verdict is the run's: Workflow::run returns this
    /// state's verdict (Workflow::ended).
    pub state: RunState,
    /// The run's workflow.
    pub pipeline: Pipeline,
}

/// Why a command did not end as it should.
pub(super) enum Stop {
    /// The error main prints, with exit status EXIT_ERROR.
    Failed(OrchestratorError),
    /// The Interrupt, raised by a Ctrl-C, a SIGTERM or a SIGHUP (exit status EXIT_INTERRUPTED); the id of the run it
    /// stopped and where that run's agents run (RunState::backend), None before the run's state was made, for the
    /// note that says how to resume it (interrupted_note).
    Interrupted(Option<(String, Backend)>),
}

/// The program: argv is its command line, the name it was invoked by first, which the hints that name a command give
/// from then on (program_name), then its arguments. Returns its exit status: a usage error's 2 (help's and --version's 0),
/// EXIT_ERROR for an error, EXIT_INTERRUPTED once the Interrupt is raised (crate::interrupt::exit then ends a process
/// that got a SIGTERM or SIGHUP by that signal), serve's (crate::serve::serve_command), or how the run ended
/// (finish). Prints what the command prints and the run's last line on stdout, and its log, errors and the usage on
/// stderr. Standard output that does not take a write (a full disk, a pipe closed early) makes it EXIT_ERROR, since
/// what a command prints is its product; an interrupted command keeps EXIT_INTERRUPTED. Either way the command runs on,
/// the rest of what it prints lost.
///
/// With OCTOFLOW_COMPLETE set, the call is a shell's Tab instead: complete::answer_shell answers it from the process's
/// own arguments, not argv, and exits the process.
///
/// Must be called on the main thread before any other thread starts, since it starts the process's handling of
/// SIGINT, SIGTERM and SIGHUP: serve's own, or else crate::interrupt::by_signals, which those signals then raise
/// rather than end the process.
pub fn main(argv: impl IntoIterator<Item = OsString>) -> i32 {
    complete::answer_shell();
    let mut argv = argv.into_iter();
    if let Some(name) = argv.next().as_deref().map(Path::new).and_then(Path::file_name) {
        let _ = INVOKED_AS.set(name.to_string_lossy().into_owned());
    }
    let config = ConfigDir::from_env();
    let command = match parse_args(argv, &config) {
        Ok(command) => command,
        Err(e) => {
            // Nowhere else to tell the human, if stdout or stderr does not take the usage.
            let _ = e.print();
            return e.exit_code();
        }
    };
    if let Command::Serve { origins, run_program, until_stdin_closes } = command {
        return crate::serve::serve_command(&origins, run_program, until_stdin_closes, &config);
    }
    let interrupt = &match crate::interrupt::by_signals() {
        Ok(interrupt) => interrupt,
        Err(e) => {
            // Nowhere else to say it, if stderr does not take it; the status still tells.
            let _ = writeln!(std::io::stderr(), "error: cannot wait for SIGINT, SIGTERM and SIGHUP: {e}");
            return EXIT_ERROR;
        }
    };
    // The first write standard output refused, if one did. Not a panic, which would end the program before
    // interrupt::exit ends it by a SIGHUP that closed the terminal.
    let unwritten: Cell<Option<std::io::Error>> = Cell::new(None);
    let print = |text: &str| {
        let mut stdout = std::io::stdout().lock();
        if let Err(e) = stdout.write_all(text.as_bytes()).and_then(|()| stdout.flush()) {
            let first = unwritten.take().unwrap_or(e);
            unwritten.set(Some(first));
        }
    };
    let local_host = ProcessHost::local(interrupt);
    // A line stderr does not take is lost, as after a hangup; the status still tells.
    let stderr = |text: &str| drop(std::io::stderr().lock().write_all(text.as_bytes()));
    let herdr = |machine: Option<&str>| ProcessHerdr::new(machine, interrupt);
    let local = Local {
        host: &local_host,
        herdr: &herdr,
        in_herdr_pane: in_herdr_pane(),
        cwd: &current_dir,
        config: &config,
        stdout: &print,
        stderr: &stderr,
        interrupt,
    };
    let ended = match herdrless_command(&command, &local) {
        Some(ended) => ended,
        None => {
            // A run over ACP has no herdr to show its notifications, and runs whether the app is open or not.
            let notifier: Box<dyn Notify> = match command.target().is_some_and(|t| t.acp) {
                true => Box::new(DesktopNotify::new()),
                false => Box::new(ProcessHerdr::new(None, interrupt)),
            };
            connect(&command, &local, &LocalHuman::new(notifier))
        }
    };
    let status = ended_status(ended, &command, &print, &stderr);
    match unwritten.take() {
        Some(e) if status != EXIT_INTERRUPTED => {
            // A line stderr does not take is lost too; the status still tells.
            let _ = writeln!(std::io::stderr(), "error: cannot write standard output: {e}");
            EXIT_ERROR
        }
        _ => status,
    }
}

/// Run command if it is one that needs no herdr pane, in local, and say how it ended; None for any other command,
/// which main runs after connect.
fn herdrless_command(command: &Command, local: &Local) -> Option<Result<Ended, Stop>> {
    let interrupt = local.interrupt;
    let ended = match command {
        // Workflows are on this machine, so listing them needs no herdr.
        Command::Workflows(reference) => {
            workflows::workflows_command(local.config, reference.as_deref(), local.stdout).map(|()| 0)
        }
        // Not being in a herdr pane is one of the things doctor reports.
        Command::Doctor { target, setup_gate, pin_gate } => {
            doctor::doctor_command(local, target, *setup_gate, pin_gate.as_deref())
        }
        _ => return None,
    };
    Some(match ended {
        Err(e) => Err(stop(e, interrupt, None)),
        Ok(_) if interrupt.is_raised() => Err(Stop::Interrupted(None)),
        Ok(status) => Ok(Ended::Status(status)),
    })
}

/// The exit status of a command that ended so, its last line printed: finish's for a run, by print, the command's
/// own for any other, else the error or the interrupted note, by stderr, which takes text as Local's stderr does.
fn ended_status(ended: Result<Ended, Stop>, command: &Command, print: &dyn Fn(&str), stderr: &dyn Fn(&str)) -> i32 {
    match ended {
        Ok(Ended::Ran(ran)) => finish(&ran.state, &ran.pipeline, print),
        Ok(Ended::Status(status)) => status,
        Err(Stop::Failed(e)) => {
            stderr(&format!("error: {e}\n"));
            EXIT_ERROR
        }
        Err(Stop::Interrupted(run)) => {
            let run = run.as_ref().map(|(id, backend)| (id.as_str(), *backend));
            stderr(&format!("{}\n", interrupted_note(run, command.target())));
            EXIT_INTERRUPTED
        }
    }
}

/// Connect to the herdr and the host command names, on this machine (which must be a herdr pane) or over SSH to its
/// --machine, reached from local's host, and run it, printing by local's stdout and stderr, telling human. With
/// --acp the agents run over ACP instead (crate::acp), on this machine, in or out of a herdr pane.
fn connect(command: &Command, local: &Local, human: &LocalHuman) -> Result<Ended, Stop> {
    let Local { interrupt, config, stdout, stderr, .. } = *local;
    let stopped = |e: OrchestratorError| stop(e, interrupt, None);
    let target = command.target();
    let machine = target.and_then(|t| t.machine.as_deref());
    let acp = target.is_some_and(|t| t.acp);
    let herdr = ProcessHerdr::new(machine, interrupt);
    let host = match machine {
        Some(_) => local.host.over_ssh(&herdr.ssh_target().map_err(|e| stopped(e.into()))?),
        None if !acp && !in_herdr_pane() => {
            return Err(stopped(OrchestratorError::new("not inside a herdr pane; run from herdr, or pass --machine")))
        }
        None => local.host.clone(),
    };
    // The agents are driven from this thread, the main one, which lives as long as the run: an ACP agent dies with
    // the thread that started it (crate::acp's Connection::spawn).
    let acp_agents = AcpAgents::new(human, interrupt);
    let agents: &dyn Agents = if acp { &acp_agents } else { &herdr };
    let places = EitherBackend { herdr: &herdr, acp: &LeftoverGroups };
    let clocks = SystemClocks::new(interrupt).map_err(stopped)?;
    let indexes = PackageIndexes::from_env();
    let here = local_host();
    let world = Connected {
        with: Collaborators {
            host: &host,
            agents,
            clocks: &clocks,
            human,
            interrupt,
            machine: ThisMachine::new(&here, &pid_alive),
            indexes: &indexes,
        },
        places: &places,
        config,
        stdout,
        stderr,
        workflow: &run_workflow,
        run_child: &child_run,
        acp,
    };
    run_command(command, &world)
}

/// Refuse run to command (close, forget, refresh or resume) when the desktop app manages it (RunState::app_managed)
/// and acp, the command's --acp, which serve alone passes, is false. Errors: so refused, naming the run, the app and
/// command.
pub(crate) fn refuse_app_run(run: &RunState, command: &str, acp: bool) -> Result<(), OrchestratorError> {
    if acp || !run.app_managed() {
        return Ok(());
    }
    Err(OrchestratorError(format!(
        "run {} is the desktop app's: its agents run over ACP, so manage it from the app; the CLI does not {command} it",
        run.run_id
    )))
}

/// Whether this process runs in a pane herdr manages, which a run without a machine needs: without a machine, herdr
/// commands target whichever session is focused, and only such a pane knows it is talking to its own.
pub(crate) fn in_herdr_pane() -> bool {
    std::env::var_os("HERDR_ENV").is_some_and(|v| v == "1")
}

/// Run command in world, in the project its target names, as world's host resolves it: a run or a resume, to its
/// verdict, or a command about the project's runs. A command the Interrupt stopped, by failing or by its end, ends
/// interrupted.
fn run_command(command: &Command, world: &Connected) -> Result<Ended, Stop> {
    let interrupt = world.with.interrupt;
    let stopped = |e: OrchestratorError| stop(e, interrupt, None);
    let cwd = project_dir(command, world).map_err(stopped)?;
    let (state, pipeline, spec) = match command {
        Command::Run(args) => new_run(args, &cwd, world).map_err(stopped)?,
        Command::Resume(args) => {
            let (state, pipeline) = resumed_state(args, &cwd, world).map_err(stopped)?;
            (state, pipeline, None)
        }
        Command::Runs(target, runs) => {
            runs_command(runs, world, &cwd, &target.flags()).map_err(stopped)?;
            return if interrupt.is_raised() { Err(Stop::Interrupted(None)) } else { Ok(Ended::Status(0)) };
        }
        Command::Drain(args) => return drain::drain_command(args, world, &cwd),
        Command::Refresh(_, run_ref) => {
            let status = refresh::refresh_command(world, &cwd, run_ref.as_deref()).map_err(stopped)?;
            return if interrupt.is_raised() { Err(Stop::Interrupted(None)) } else { Ok(Ended::Status(status)) };
        }
        Command::Close { run_ref, dry_run, .. } => {
            let status = close::close_command(world, &cwd, run_ref.as_deref(), *dry_run).map_err(stopped)?;
            return if interrupt.is_raised() { Err(Stop::Interrupted(None)) } else { Ok(Ended::Status(status)) };
        }
        Command::Forget { run_ref, dry_run, .. } => {
            let status = forget::forget_command(world, &cwd, run_ref.as_deref(), *dry_run).map_err(stopped)?;
            return if interrupt.is_raised() { Err(Stop::Interrupted(None)) } else { Ok(Ended::Status(status)) };
        }
        Command::Workflows(_) | Command::Doctor { .. } | Command::Serve { .. } => {
            unreachable!("main runs {command:?} without herdr (herdrless_command, serve_command)")
        }
    };
    if interrupt.is_raised() {
        return Err(Stop::Interrupted(Some((state.run_id, state.backend))));
    }
    let (run_id, backend) = (state.run_id.clone(), state.backend);
    let commands = hint_commands(&command.target().map(Target::flags).unwrap_or_default());
    match (world.workflow)(world, state, pipeline, spec, &commands) {
        Ok(ran) => Ok(Ended::Ran(Box::new(ran))),
        Err(Stopped::Interrupted) => Err(Stop::Interrupted(Some((run_id, backend)))),
        Err(Stopped::Failed(e) | Stopped::TakenOver(e)) => Err(stop(e, interrupt, Some((&run_id, backend)))),
    }
}

/// The project directory command's target names, the current directory without one, as world's host resolves it,
/// its own directory moved from its old name first if it has to be (crate::old_project_dir::move_project_dir, which
/// says so on standard error, and refuses a --dry-run command). Errors: the current directory cannot be read, the
/// host cannot resolve the directory, or the move is refused or fails.
fn project_dir(command: &Command, world: &Connected) -> Result<String, OrchestratorError> {
    let cwd = match command.target().and_then(|t| t.cwd.clone()) {
        Some(cwd) => cwd,
        None => current_dir()?,
    };
    let cwd = world.with.host.resolve_dir(&cwd)?;
    let moved = crate::old_project_dir::move_project_dir(world.with.host, &cwd, command.dry_run())?;
    if let Some(moved) = moved {
        world.say_err(&moved);
    }
    Ok(cwd)
}

/// The state a new run of args in the project at cwd starts from, its workflow and, for run --spec, its spec. A run
/// that opens a pull request then prunes the branches of the project's earlier runs (prune::sweep_branches), once
/// new_state found nothing to refuse.
/// Errors: what each step gives, a command a Ctrl-C stopped among them, which run_command takes for the interrupt.
fn new_run(
    args: &args::RunArgs,
    cwd: &str,
    world: &Connected,
) -> Result<(RunState, Pipeline, Option<SpecFile>), OrchestratorError> {
    let spec = args.spec.as_deref().map(read_spec_file).transpose()?;
    let (state, pipeline) = new_state(args, cwd, spec.as_ref(), world)?;
    // Only a run that opens a pull request: a --no-pr run's project may have no gh.
    if state.pull_request {
        prune::sweep_branches(world, cwd)?;
    }
    Ok((state, pipeline, spec))
}

/// Run runs, a command about the runs of the project at cwd, in world, printing what it prints; target is the
/// --machine and --cwd flags the human gave, which a resume command it prints repeats. Errors: what the command
/// gives.
fn runs_command(runs: &RunsCommand, world: &Connected, cwd: &str, target: &[String]) -> Result<(), OrchestratorError> {
    let host = world.with.host;
    match runs {
        RunsCommand::List { json: true, pr_state } => {
            let mut records: Vec<_> =
                host.run_states(cwd)?.iter().map(|run| listing::run_record(run, world.with.machine, target)).collect();
            if *pr_state {
                listing::fill_pr_states(world, cwd, &mut records)?;
            }
            let document = serde_json::json!({"version": listing::RUN_RECORD_VERSION, "runs": records});
            // A Value serializes without fail.
            world.say(&serde_json::to_string_pretty(&document).expect("JSON serializes"));
        }
        RunsCommand::List { json: false, .. } => listing::print_runs(world, &host.run_states(cwd)?, target),
        RunsCommand::Show(run_ref) => listing::show_run(world, cwd, run_ref, target)?,
        RunsCommand::Metrics => {
            for record in host.run_metrics(cwd)? {
                world.say(&record.to_string());
            }
        }
        RunsCommand::Prune { dry_run } => {
            prune::print_pruned(world, &prune::prune_branches(world, cwd, *dry_run, true, false)?)
        }
    }
    Ok(())
}

/// Make change to read, the run's state as a command read it, and write the result to the run's state.json in the
/// project at cwd on host, in one write, unless the file no longer holds read; for what prune, close, refresh and drain
/// write about a run they do not drive. The file is looked up under cwd, the project the command found the run in, not
/// under read.cwd, which goes stale once the project moves. The file keeps its modification time, which is the run's
/// heartbeat: a stale run must not look live. meanwhile says what was being done, for the error.
///
/// Errors: the file is gone, or no longer reads as read (naming the fields change gives new values, and meanwhile;
/// nothing is recorded), or cannot be read or written.
pub fn record_in_state(
    host: &dyn Host,
    cwd: &str,
    read: &RunState,
    change: impl FnOnce(&mut RunState),
    meanwhile: &str,
) -> Result<(), OrchestratorError> {
    let path = &format!("{}/{STATE_FILE}", run_dir(cwd, &read.run_id));
    let mut updated = read.clone();
    change(&mut updated);
    let unchanged = host.read(path)?.is_some_and(|text| RunState::from_text(&text).is_ok_and(|now| now == *read));
    if !unchanged {
        let (Value::Object(before), Value::Object(after)) = (read.to_json(), updated.to_json()) else {
            unreachable!("a run state is an object")
        };
        let keys: Vec<&str> =
            after.iter().filter(|(k, v)| before.get(*k) != Some(*v)).map(|(k, _)| k.as_str()).collect();
        let unrecorded = match keys[..] {
            [] => "nothing is recorded".to_string(),
            [key] => format!("{key} is not recorded"),
            _ => format!("{} are not recorded", keys.join(" and ")),
        };
        return Err(OrchestratorError(format!("{path} changed while {meanwhile}; {unrecorded}")));
    }
    host.write(path, &updated.to_text(), true)
}

/// Drive the run state describes through pipeline, by the settings saved in state, to its verdict. spec is the file
/// a new run --spec run starts from; None for any other run. commands is RunSettings::commands. Errors: as
/// Workflow::new and Workflow::run.
pub fn run_workflow(
    world: &Connected,
    state: RunState,
    pipeline: Pipeline,
    spec: Option<SpecFile>,
    commands: &RunCommands,
) -> Result<Ran, Stopped> {
    let settings = RunSettings {
        max_rounds: state.max_rounds,
        turn_timeout: state.turn_timeout,
        agents: AgentSettings {
            permission_mode: state.permission_mode.clone(),
            models: state.models.clone(),
            harnesses: state.next_harnesses.clone(),
        },
        pull_request: state.pull_request,
        max_quality_rounds: state.max_quality_rounds,
        pipeline: Some(pipeline.clone()),
        spec,
        commands: commands.clone(),
    };
    let mut workflow = Workflow::new(world.with, state, settings).map_err(Stopped::Failed)?;
    workflow.run()?;
    Ok(Ran { state: workflow.state().clone(), pipeline })
}

/// What error e means for main: the Ctrl-C when the interrupt is pending, since a command it stopped fails for it,
/// else the error itself. run is the run's id and backend, as Stop::Interrupted takes them.
fn stop(e: OrchestratorError, interrupt: &Interrupt, run: Option<(&str, Backend)>) -> Stop {
    if interrupt.is_raised() {
        Stop::Interrupted(run.map(|(id, backend)| (id.to_string(), backend)))
    } else {
        Stop::Failed(e)
    }
}

/// The current directory, as os.getcwd gives it. Errors: it is gone or not UTF-8.
fn current_dir() -> Result<String, OrchestratorError> {
    let dir = std::env::current_dir().map_err(|e| OrchestratorError(crate::error::os_error(&e, None)))?;
    dir.into_os_string()
        .into_string()
        .map_err(|dir| OrchestratorError(format!("the current directory {} is not UTF-8", dir.to_string_lossy())))
}

/// Print how the run of state ended by print, its verdict (NO_VERDICT for none) and its pull request or result file,
/// and return its exit status: 0 for a run that succeeded (RunState::succeeded), EXIT_CONFLICT for one whose pull
/// request conflicts with its base, EXIT_CHANGES_REQUESTED for any other, or for one without a verdict.
fn finish(state: &RunState, pipeline: &Pipeline, print: &dyn Fn(&str)) -> i32 {
    let conflict = if state.conflicts.is_empty() {
        String::new()
    } else {
        // A resume past its publish can finish a hand-edited state.json whose conflicts have no base (RunState::conflicts).
        let base = state.base_branch.as_deref().unwrap_or("its base branch");
        format!(" (a draft: it conflicts with {base})")
    };
    let verdict = state.verdict.as_deref().unwrap_or(NO_VERDICT);
    let judge = state.verdicts.last().map(|v| v.step.as_str());
    let result = pipeline.result(judge).last_path(&state.dir(), state.round, state.quality_round);
    print(&format!("{verdict}: {}{conflict}\n", state.pr_url.as_deref().filter(|u| !u.is_empty()).unwrap_or(&result)));
    run_status(state)
}

/// The exit status of the run of state, as finish gives it.
fn run_status(state: &RunState) -> i32 {
    if !state.succeeded() {
        return EXIT_CHANGES_REQUESTED;
    }
    if state.conflicts.is_empty() {
        0
    } else {
        EXIT_CONFLICT
    }
}

/// Run this program, as the process was started by (crate::serve::own_program), in a child process with args after
/// its name, as RunChild says. The child works in this process's directory, with its environment, its standard input,
/// output and error, and its process group, so that the terminal's Ctrl-C reaches it as it reaches this process; it
/// gets SIGINT, SIGTERM and SIGHUP unblocked, as every child the engine starts does (crate::host::own_group). A SIGTERM
/// or SIGHUP that reaches this process alone is passed on to it (wait_forwarding).
pub fn child_run(world: &Connected, args: &[String]) -> Result<ChildExit, OrchestratorError> {
    let program = crate::serve::own_program("the orchestrator's").map_err(OrchestratorError)?;
    let failed =
        |e: std::io::Error| OrchestratorError(format!("cannot run {program}: {}", crate::error::os_error(&e, None)));
    let mut command = std::process::Command::new(&program);
    command.args(args);
    crate::host::unblock_signals(&mut command);
    let mut child = command.spawn().map_err(failed)?;
    let status = wait_forwarding(&mut child, world.with.interrupt, crate::interrupt::ending_signal).map_err(failed)?;
    Ok(ChildExit { pid: child.id(), status })
}

/// How long wait_forwarding sleeps between two looks at its child.
const CHILD_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Wait for child to exit and give its status, sending it, once, the signal ending names once interrupt is raised:
/// the SIGTERM or SIGHUP that raised it (crate::interrupt::ending_signal), which a kill of this process alone does not
/// send the child. A SIGINT names none, as the terminal's Ctrl-C or a kill of the group reaches the child itself, and a
/// second one could cut its release short. Errors: the wait fails, or the signal cannot be sent to a child that is
/// still there.
fn wait_forwarding(
    child: &mut std::process::Child,
    interrupt: &Interrupt,
    ending: impl Fn() -> Option<nix::sys::signal::Signal>,
) -> std::io::Result<ExitStatus> {
    let mut forwarded = false;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if let Some(signal) = ending().filter(|_| !forwarded && interrupt.is_raised()) {
            let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).map_err(std::io::Error::other)?);
            match nix::sys::signal::kill(pid, signal) {
                // It exited since try_wait looked: the next look reaps it.
                Ok(()) | Err(nix::errno::Errno::ESRCH) => forwarded = true,
                Err(e) => return Err(e.into()),
            }
        }
        std::thread::sleep(CHILD_POLL);
    }
}

/// The file name of the program's command line's first word, as main was given it; unset until main runs, and when that
/// word is empty or names no file.
static INVOKED_AS: OnceLock<String> = OnceLock::new();

/// The program's name, as the usage and a hint that names a command to run give it: the file name it was invoked by
/// (`octoflow`, or a link's or a copy's own name), or PROGRAM before main runs or when it was invoked by none.
pub fn program_name() -> &'static str {
    INVOKED_AS.get().map_or(PROGRAM, String::as_str)
}

/// How a hint words a command about a run of the project target names, target being its --machine and --cwd flags
/// (Target::flags): as the program was invoked (program_name), with those flags.
pub fn hint_commands(target: &[String]) -> RunCommands {
    RunCommands::new(program_name(), target)
}

/// The command that resumes the run run_id names, by its key, with target's --machine and --cwd flags.
pub fn resume_command(run_id: &str, target: &[String]) -> String {
    hint_commands(target).on_run("resume", run_id)
}

/// What to tell the human whose Ctrl-C, or a SIGTERM or SIGHUP, stopped the orchestrator of run, its id and backend
/// (Stop::Interrupted), for the command whose target is target (None for one that takes no --machine or --cwd).
/// A herdr run's agents outlive the orchestrator, and the note gives the command that resumes the run with target's
/// flags. An ACP run's agents ended with it, and the CLI resumes the app's runs only for serve (refuse_app_run), so the
/// note sends the human to the app instead. run is None for a stop before the run's state existed: the note then
/// names no way to resume, and words it by target's --acp. A run serve started has the note appended to its
/// START_LOG, which the app shows.
fn interrupted_note(run: Option<(&str, Backend)>, target: Option<&Target>) -> String {
    match run {
        None if target.is_some_and(|t| t.acp) => "interrupted".to_string(),
        None => "interrupted; the role agents keep running in herdr".to_string(),
        Some((_, Backend::Acp)) => {
            "interrupted; the role agents were ended; resume the run from the desktop app".to_string()
        }
        Some((id, Backend::Herdr)) => {
            let flags = target.map(Target::flags).unwrap_or_default();
            format!("interrupted; the role agents keep running in herdr; resume with: {}", resume_command(id, &flags))
        }
    }
}

#[cfg(test)]
mod fixture;
#[cfg(test)]
mod tests;
