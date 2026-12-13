//! The runs drain keeps going in child processes of its own: [`ChildRuns`], which starts them and gives each once it
//! has exited, and [`ProcessChildren`], its implementation by this program's processes.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;

use super::Connected;
use crate::error::OrchestratorError;
use crate::interrupt::Interrupt;

/// The child runs a drain has going: this program started with arguments after its name, each waited for until it
/// exits. A run with no prefix shares the drain's terminal, input included; a run with one gets no input, its
/// standard input being /dev/null, and each line it writes on standard output or error is written on the drain's own,
/// after `[<prefix>] `, whole, so that several runs' lines do not mix within a line.
pub trait ChildRuns {
    /// Start a child of args, after the program's name, in world, prefixed as above, and give the key wait_any names
    /// it by, which no other child of these has had. Errors: it cannot be started, the error naming the program.
    fn start(&self, world: &Connected, args: &[String], prefix: Option<&str>) -> Result<usize, OrchestratorError>;

    /// Wait until one of the children started and not yet given has exited, and give its key and how it exited,
    /// each line it wrote passed on first; None, at once, when there is none. A SIGTERM or SIGHUP that raised world's
    /// interrupt reached this process alone, so each child running gets it, once; a SIGINT reached the whole process
    /// group, children included, and none is sent. Errors, each the given child's, which is then forgotten: it cannot
    /// be waited for, or the signal cannot be sent to it.
    fn wait_any(&self, world: &Connected) -> Option<(usize, Result<ChildExit, OrchestratorError>)>;
}

/// A child process ChildRuns ran, once it has exited.
#[derive(Clone, Copy, Debug)]
pub struct ChildExit {
    /// Its process id on this machine, as an owner record it saved names it (crate::state::Owner::pid).
    pub pid: u32,
    /// How it ended.
    pub status: ExitStatus,
}

/// ChildRuns by processes of this program, as the process was started by (crate::serve::own_program), each in this
/// process's directory, with its environment and its process group, so that the terminal's Ctrl-C reaches it as it
/// reaches this process, and with SIGINT, SIGTERM and SIGHUP unblocked, as every child the engine starts has them
/// (crate::host::unblock_signals).
pub struct ProcessChildren {
    /// The program each child runs; None for this program's own, found at each start.
    program: Option<String>,
    /// The SIGTERM or SIGHUP that raised the interrupt, which each child is sent (crate::interrupt::ending_signal).
    ending: fn() -> Option<nix::sys::signal::Signal>,
    /// The children started and not yet given by wait_any.
    running: RefCell<Vec<Running>>,
    /// The key the next child started gets.
    next_key: Cell<usize>,
}

/// A child of ProcessChildren, until wait_any gives it.
struct Running {
    key: usize,
    child: Child,
    /// The prefix its lines are written after, as ChildRuns::start was given it.
    prefix: Option<String>,
    /// True once it was sent the ending signal.
    signalled: bool,
    /// The threads that pass on its standard output and error, for a child with a prefix: each ends once the pipe
    /// it reads reaches its end, with what writing to the drain's output failed with, if it did.
    copies: Vec<JoinHandle<std::io::Result<()>>>,
}

/// How long wait_any sleeps between two looks at the children.
const CHILD_POLL: std::time::Duration = std::time::Duration::from_millis(50);

impl ProcessChildren {
    /// Children of this program's own, sent the signal that ended the process (crate::interrupt::ending_signal).
    pub fn new() -> ProcessChildren {
        ProcessChildren::by(None, crate::interrupt::ending_signal)
    }

    /// Children of program in place of this program's, sent what ending names once the interrupt is raised.
    #[cfg(test)]
    fn of(program: &str, ending: fn() -> Option<nix::sys::signal::Signal>) -> ProcessChildren {
        ProcessChildren::by(Some(program.to_string()), ending)
    }

    fn by(program: Option<String>, ending: fn() -> Option<nix::sys::signal::Signal>) -> ProcessChildren {
        ProcessChildren { program, ending, running: RefCell::new(vec![]), next_key: Cell::new(0) }
    }

    /// The first of running that has exited, removed from it, with its status or what waiting for it failed with;
    /// each still running sent the ending signal, once, while interrupt is raised. None when each is running still.
    fn exited(&self, interrupt: &Interrupt) -> Option<(Running, std::io::Result<ExitStatus>)> {
        let signal = (self.ending)().filter(|_| interrupt.is_raised());
        let mut all = self.running.borrow_mut();
        for i in 0..all.len() {
            let running = &mut all[i];
            let looked = match running.child.try_wait() {
                Ok(None) => match signal.filter(|_| !running.signalled) {
                    Some(signal) => send(&running.child, signal).map(|()| {
                        running.signalled = true;
                        None
                    }),
                    None => Ok(None),
                },
                Ok(Some(status)) => Ok(Some(status)),
                Err(e) => Err(e),
            };
            match looked {
                Ok(None) => {}
                Ok(Some(status)) => return Some((all.remove(i), Ok(status))),
                Err(e) => return Some((all.remove(i), Err(e))),
            }
        }
        None
    }
}

impl Default for ProcessChildren {
    fn default() -> Self {
        ProcessChildren::new()
    }
}

impl ChildRuns for ProcessChildren {
    fn start(&self, _: &Connected, args: &[String], prefix: Option<&str>) -> Result<usize, OrchestratorError> {
        let program = match &self.program {
            Some(program) => program.clone(),
            None => crate::serve::own_program("the orchestrator's").map_err(OrchestratorError)?,
        };
        let failed = |e: std::io::Error| {
            OrchestratorError(format!("cannot run {program}: {}", crate::error::os_error(&e, None)))
        };
        let mut command = Command::new(&program);
        command.args(args);
        crate::host::unblock_signals(&mut command);
        if prefix.is_some() {
            command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        let mut child = command.spawn().map_err(failed)?;
        let copies = match prefix {
            Some(prefix) => match pass_on(&mut child, prefix) {
                Ok(copies) => copies,
                Err(e) => {
                    // A child whose output nobody reads would block once its pipe is full; it has saved nothing yet
                    // that a kill could lose more of than a Ctrl-C would.
                    let mut e = failed(e);
                    if let Err(k) = child.kill().and_then(|()| child.wait()) {
                        e.0.push_str(&format!("; its process {} was not ended: {k}", child.id()));
                    }
                    return Err(e);
                }
            },
            None => vec![],
        };
        let key = self.next_key.get();
        self.next_key.set(key + 1);
        self.running.borrow_mut().push(Running {
            key,
            child,
            prefix: prefix.map(String::from),
            signalled: false,
            copies,
        });
        Ok(key)
    }

    fn wait_any(&self, world: &Connected) -> Option<(usize, Result<ChildExit, OrchestratorError>)> {
        loop {
            if self.running.borrow().is_empty() {
                return None;
            }
            if let Some((running, exited)) = self.exited(world.with.interrupt) {
                let Running { key, child, prefix, copies, .. } = running;
                for copy in copies {
                    let copied = copy.join().unwrap_or_else(|_| Err(std::io::Error::other("its thread panicked")));
                    if let Err(e) = copied {
                        let whose = prefix.as_deref().unwrap_or_default();
                        world.with.human.log(&format!("cannot pass on the output of {whose}'s run: {e}"));
                    }
                }
                let pid = child.id();
                let exited = exited
                    .map(|status| ChildExit { pid, status })
                    .map_err(|e| OrchestratorError(format!("cannot wait for process {pid}: {e}")));
                return Some((key, exited));
            }
            std::thread::sleep(CHILD_POLL);
        }
    }
}

/// Send signal to child, unless it has exited since it was last looked at. Errors: as kill(2)'s, but ESRCH.
fn send(child: &Child, signal: nix::sys::signal::Signal) -> std::io::Result<()> {
    let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).map_err(std::io::Error::other)?);
    match nix::sys::signal::kill(pid, signal) {
        // It exited since try_wait looked: the next look reaps it.
        Ok(()) | Err(nix::errno::Errno::ESRCH) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// Start the threads that pass on child's piped standard output and error, each to this process's own, each line
/// after `[<prefix>] ` (copy_prefixed). Errors: a thread cannot be started.
fn pass_on(child: &mut Child, prefix: &str) -> std::io::Result<Vec<JoinHandle<std::io::Result<()>>>> {
    let mut copies = vec![];
    if let Some(out) = child.stdout.take() {
        let prefix = prefix.to_string();
        copies.push(
            std::thread::Builder::new()
                .name(format!("{prefix} stdout"))
                .spawn(move || copy_prefixed(out, &prefix, &mut std::io::stdout()))?,
        );
    }
    if let Some(err) = child.stderr.take() {
        let prefix = prefix.to_string();
        copies.push(
            std::thread::Builder::new()
                .name(format!("{prefix} stderr"))
                .spawn(move || copy_prefixed(err, &prefix, &mut std::io::stderr()))?,
        );
    }
    Ok(copies)
}

/// Copy what from reads to to, until from reaches its end, each line written whole, after `[<prefix>] `; a last line
/// without a line end gets one. Bytes that are not UTF-8 pass as they are. Errors: a read or a write fails, the copy
/// ending there.
fn copy_prefixed(from: impl Read, prefix: &str, to: &mut impl Write) -> std::io::Result<()> {
    let mut from = BufReader::new(from);
    let mut line = format!("[{prefix}] ").into_bytes();
    let start = line.len();
    loop {
        line.truncate(start);
        if from.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            line.push(b'\n');
        }
        to.write_all(&line)?;
        to.flush()?;
    }
}

#[cfg(test)]
mod tests;
