//! What the CLI's tests run a command on, in place of a real host and herdr: a workflow Fixture's fakes and the
//! program's standard output as text.

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;
use std::rc::Rc;

use super::{
    exit_code, herdrless_command, parse_args, run_command, run_workflow, ChildExit, ChildRuns, Command, Connected,
    Ended, Local, RunWorkflow, Stop,
};
use crate::env::ConfigDir;
use crate::error::OrchestratorError;
use crate::herdr::fake::Turn;
use crate::herdr::HerdrError;
use crate::host::fake::FakeHost;
use crate::host::ProcessHost;
use crate::json::ValueExt;
use crate::state::RunState;
use crate::workflow::fixture::{new_state, Fixture};
use serde_json::Value;

/// A command line's world: the fakes of `f`, this machine named "here", and what the commands print.
pub(super) struct Cli {
    pub f: Fixture,
    /// Everything printed on standard output, in order.
    pub out: RefCell<String>,
    /// Everything a command printed on standard error itself, in order: not main's error or interrupted note.
    pub err: RefCell<String>,
    /// The configuration directory: /nowhere unless a test gives one.
    pub config: ConfigDir,
}

impl Cli {
    /// A world on a default FakeHost, for the default run's state.
    pub fn new() -> Cli {
        Cli::on(Rc::new(FakeHost::default()))
    }

    /// A world on a default FakeHost whose commands of the local gate Fixture::gated plays, for runs given
    /// --quality-gate local.
    pub fn gated() -> Cli {
        Cli::of(Fixture::on(Rc::new(FakeHost::default()), new_state(), vec![]).gated())
    }

    /// A world on host.
    pub fn on(host: Rc<FakeHost>) -> Cli {
        Cli::of(Fixture::on(host, new_state(), vec![]))
    }

    /// A world on f's fakes.
    pub fn of(f: Fixture) -> Cli {
        Cli { f, out: RefCell::new(String::new()), err: RefCell::new(String::new()), config: ConfigDir::at("/nowhere") }
    }

    /// Run f with the world: run_command's, on f's fakes, its runs driven by run_workflow.
    pub fn with<T>(&self, f: impl FnOnce(&Connected) -> T) -> T {
        self.with_workflow(&run_workflow, f)
    }

    /// with, its runs driven by workflow, a script in place of Workflow::run.
    pub fn with_workflow<T>(&self, workflow: &RunWorkflow<'_>, f: impl FnOnce(&Connected) -> T) -> T {
        let print = |text: &str| self.out.borrow_mut().push_str(text);
        let stderr = |text: &str| self.err.borrow_mut().push_str(text);
        let world = Connected {
            with: self.f.collaborators(),
            places: &*self.f.herdr,
            config: &self.config,
            stdout: &print,
            stderr: &stderr,
            workflow,
            child_runs: &Played::by(&in_process_child),
            acp: false,
        };
        f(&world)
    }

    /// How main's command of argv ended, connected to the fakes, or run without herdr as main runs workflows, on
    /// this machine in /nowhere.
    pub fn ended(&self, argv: &[&str]) -> Result<Ended, Stop> {
        self.ended_here(argv, &ProcessHost::local(&self.f.interrupt), "/nowhere")
    }

    /// ended, a command that needs no herdr pane run on host in the current directory cwd.
    pub fn ended_here(&self, argv: &[&str], host: &ProcessHost, cwd: &str) -> Result<Ended, Stop> {
        let command = self.command(argv);
        let print = |text: &str| self.out.borrow_mut().push_str(text);
        let stderr = |text: &str| self.err.borrow_mut().push_str(text);
        let cwd = || Ok(cwd.to_string());
        let herdr = |_: Option<&str>| -> crate::herdr::ProcessHerdr { panic!("{argv:?} asked for herdr here") };
        let local = Local {
            host,
            herdr: &herdr,
            in_herdr_pane: true,
            cwd: &cwd,
            config: &self.config,
            stdout: &print,
            stderr: &stderr,
            interrupt: &self.f.interrupt,
        };
        if let Some(ended) = herdrless_command(&command, &local) {
            return ended;
        }
        // As connect gives it: --acp lets the command act on the desktop app's runs.
        let acp = command.target().is_some_and(|t| t.acp);
        self.with(|world| run_command(&command, &Connected { acp, ..*world }))
    }

    /// main's exit status for argv, its last line printed as the command's output, its error or interrupted note
    /// on stderr.
    pub fn main(&self, argv: &[&str]) -> i32 {
        let ended = self.ended(argv);
        self.status(ended, argv)
    }

    /// main's exit status for argv's command that ended so, its last line printed as the command's output.
    pub fn status(&self, ended: Result<Ended, Stop>, argv: &[&str]) -> i32 {
        let print = |text: &str| self.out.borrow_mut().push_str(text);
        exit_code(ended, &self.command(argv), &print, &|text: &str| eprint!("{text}"))
    }

    /// The error main prints for argv, without its "error: ", or a panic if it ended otherwise.
    pub fn error(&self, argv: &[&str]) -> String {
        match self.ended(argv) {
            Err(Stop::Failed(e)) => e.0,
            Err(Stop::Interrupted(_) | Stop::InterruptedNoted) => panic!("{argv:?} was interrupted"),
            Ok(_) => panic!("{argv:?} did not fail"),
        }
    }

    /// argv parsed, with the configuration directory.
    pub fn command(&self, argv: &[&str]) -> Command {
        parse_args(argv.iter().map(OsString::from), &self.config).expect("a command line parse_args takes")
    }

    /// What was printed on standard output so far, and forget it.
    pub fn take_out(&self) -> String {
        std::mem::take(&mut *self.out.borrow_mut())
    }

    /// Its lines.
    pub fn lines(&self) -> Vec<String> {
        self.take_out().lines().map(String::from).collect()
    }

    /// Put a run's saved state in /proj's runs, saved age seconds ago.
    pub fn save(&self, state: &Value, age: u64) {
        let run_id = state.get("run_id").map(Value::text).unwrap_or_default();
        let mut host = self.f.host.state();
        host.files.insert(format!("/proj/{}/{run_id}/state.json", crate::constants::RUNS_DIR), state.to_string());
        host.ages.insert(run_id, age);
    }

    /// A new run of argv (after `run`) in /proj, stopped at its first prompt: how main's command ended, and the
    /// state.json of the run it started, None when it saved none.
    pub fn started(&self, argv: &[&str]) -> (Result<Ended, Stop>, Option<Value>) {
        let states = |host: &FakeHost| -> Vec<String> {
            host.state().files.keys().filter(|p| p.ends_with("/state.json")).map(String::from).collect()
        };
        let before = states(&self.f.host);
        self.f.herdr.state().prompt_with = Some(Box::new(|name: &str, _: &str| {
            Err(HerdrError::Failed(OrchestratorError(format!("the test stops {name} at its first prompt"))))
        }));
        let argv: Vec<&str> = ["run", "--cwd", "/proj"].iter().chain(argv).copied().collect();
        let ended = self.ended(&argv);
        self.f.herdr.state().prompt_with = None;
        let new = states(&self.f.host).into_iter().find(|p| !before.contains(p));
        let saved =
            new.map(|p| serde_json::from_str::<Value>(&self.f.host.state().files.get(&p).cloned().unwrap_or_default()));
        (ended, saved.map(|s| s.expect("state.json is JSON")))
    }

    /// A new run of argv (after `run`) in /proj, its roles played by script against the run it started: how main's
    /// command ended (playing).
    pub fn played(&self, argv: &[&str], script: Vec<(&str, Vec<Turn>)>) -> Result<Ended, Stop> {
        let argv: Vec<&str> = ["run", "--cwd", "/proj"].iter().chain(argv).copied().collect();
        self.playing(script, || self.ended(&argv))
    }

    /// What f gives, the roles of each run it starts in /proj played by script, each role's turns in order whichever
    /// run its agent is in. The fake herdr's turns are written for the fixture's run, so each prompt first points the
    /// fake at the run whose agent is prompted, by the key ending the agent's name.
    pub fn playing<T>(&self, script: Vec<(&str, Vec<Turn>)>, f: impl FnOnce() -> T) -> T {
        for (role, turns) in script {
            self.f.play(role, turns);
        }
        let (host, herdr) = (Rc::clone(&self.f.host), Rc::downgrade(&self.f.herdr));
        self.f.herdr.state().prompt_with = Some(Box::new(move |name: &str, _: &str| {
            let key = name.rsplit('-').next().unwrap_or(name);
            let text = host.state().files.iter().find_map(|(path, text)| {
                let run = path.strip_suffix("/state.json")?.rsplit('/').next()?;
                run.ends_with(&format!("-{key}")).then(|| text.clone())
            });
            if let (Some(text), Some(herdr)) = (text, herdr.upgrade()) {
                herdr.state().run = RunState::from_text(&text).expect("the run's state.json reads");
            }
            Ok(())
        }));
        let played = f();
        self.f.herdr.state().prompt_with = None;
        played
    }

    /// The saved state of run_id in /proj, as JSON.
    pub fn saved(&self, run_id: &str) -> Value {
        let path = format!("/proj/{}/{run_id}/state.json", crate::constants::RUNS_DIR);
        let text = self.f.host.state().files.get(&path).cloned().unwrap_or_else(|| panic!("no {path}"));
        serde_json::from_str::<Value>(&text).expect("state.json is JSON")
    }
}

/// Plays one child run of args in world to its end, in this process, as in_process_child does, and gives how it
/// exited. Errors: as ChildRuns::start's and wait_any's.
pub(super) type RunChild<'w> = dyn Fn(&Connected, &[String]) -> Result<ChildExit, OrchestratorError> + 'w;

/// ChildRuns played in this process by a RunChild, in the order they were started: start only notes a child, and
/// wait_any plays the first not yet played to its end, its lines prefixed as ChildRuns says. So a child started
/// before another ends before it, and a drain's starts and ends come in an order a test can tell.
pub(super) struct Played<'c> {
    child: &'c RunChild<'c>,
    /// Each child started and not yet played, first started first.
    waiting: RefCell<std::collections::VecDeque<Waiting>>,
    /// The key the next child started gets.
    next_key: std::cell::Cell<usize>,
}

/// A child Played has yet to play: its key, its args and its prefix, as ChildRuns::start gave and was given them.
type Waiting = (usize, Vec<String>, Option<String>);

impl<'c> Played<'c> {
    /// No children yet, each to be played by child.
    pub fn by(child: &'c RunChild<'c>) -> Played<'c> {
        Played { child, waiting: Default::default(), next_key: Default::default() }
    }
}

impl ChildRuns for Played<'_> {
    fn start(&self, _: &Connected, args: &[String], prefix: Option<&str>) -> Result<usize, OrchestratorError> {
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        self.waiting.borrow_mut().push_back((key, args.to_vec(), prefix.map(String::from)));
        Ok(key)
    }

    fn wait_any(&self, world: &Connected) -> Option<(usize, Result<ChildExit, OrchestratorError>)> {
        let (key, args, prefix) = self.waiting.borrow_mut().pop_front()?;
        let Some(prefix) = prefix else { return Some((key, (self.child)(world, &args))) };
        // As copy_prefixed writes them: each line after the prefix, whatever pieces it was printed in, the last given
        // a line end. Each stream's flag is true at the start of a line.
        let prefixed = |to: &dyn Fn(&str), at_start: &Cell<bool>, text: &str| {
            for piece in text.split_inclusive('\n') {
                if at_start.get() {
                    to(&format!("[{prefix}] "));
                }
                to(piece);
                at_start.set(piece.ends_with('\n'));
            }
        };
        let (out_at_start, err_at_start) = (Cell::new(true), Cell::new(true));
        let stdout = |text: &str| prefixed(world.stdout, &out_at_start, text);
        let stderr = |text: &str| prefixed(world.stderr, &err_at_start, text);
        let exited = (self.child)(&Connected { stdout: &stdout, stderr: &stderr, ..*world }, &args);
        for (to, at_start) in [(world.stdout, &out_at_start), (world.stderr, &err_at_start)] {
            if !at_start.get() {
                to("\n");
            }
        }
        Some((key, exited))
    }
}

/// A child run of args in world, as ChildRuns::start takes them, played in this process instead: main's command
/// of args, parsed and run on world as main would run it (run_command), its last line, error or interrupted note
/// printed by world's stdout and stderr (exit_code), and its exit status as the child would exit with it. A usage
/// error prints its text by world's stderr and exits as main does with it.
pub(super) fn in_process_child(world: &Connected, args: &[String]) -> Result<ChildExit, OrchestratorError> {
    let status = match parse_args(args.iter().map(OsString::from), world.config) {
        Ok(command) => exit_code(run_command(&command, world), &command, world.stdout, world.stderr),
        Err(e) => {
            (world.stderr)(&e.to_string());
            e.exit_code()
        }
    };
    // A wait status: the exit code in its second byte (wait(2)). The child is this process.
    Ok(ChildExit { pid: std::process::id(), status: ExitStatus::from_raw(status << 8) })
}
