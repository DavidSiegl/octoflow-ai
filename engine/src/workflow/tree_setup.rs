//! Preparing a worktree the engine made for a run, before an agent starts there: the setup command the run's base
//! names (crate::project_file), run to its end in the tree.

use std::cell::RefCell;

use super::{Outcome, Stopped, Workflow};
use crate::constants::{SETUP_POLL_SECONDS, SETUP_TIMEOUT};
use crate::error::OrchestratorError;
use crate::host::{git_status, Host};
use crate::host_job::{self, HostJob};
use crate::project_file::setup_command;
use crate::summary::format_duration;

/// The setup's job (HostJob::start), given the tree and the command as $1 and $2: it ends by the command's exit status.
/// It first asks what a failed command left running in the job's group to end, itself, since once it has ended no later
/// engine can tell the group for the job's (host_job::stop_left), should this one die before it stops the job.
const SETUP: &str = r#"cd -- "$1" && sh -c "$2"
status=$?
if [ "$status" != 0 ]; then trap '' TERM; kill -TERM -"$$" 2>/dev/null; fi
ended "$status""#;

/// How many of the files a setup left changed an error names.
const FILES_NAMED: usize = 10;

impl Workflow<'_> {
    /// Record, before the run's worktree is made or moved to another base, the setup it will be owed: the one base
    /// asks for (RunState::setup_owed). Without one in base the run is owed none, unless a setup ran in it before:
    /// base may no longer ignore what that one made, which set_up_tree then looks for. base is a commit origin's base
    /// branch holds, never one only this clone or the pull request has, since whoever may merge there decides the
    /// command. Saved here, so that an engine that dies once the tree is there leaves a run whose resume sets it up.
    /// Errors: base's octoflow.toml is not valid (setup_command); saving fails.
    pub(super) fn owe_setup(&mut self, base: &str) -> Outcome<()> {
        let command = setup_command(self.host, &self.state.cwd, base)?;
        let owed = command.is_some() || self.host.exists(&self.state.setup_dir())?;
        self.state.setup_owed = owed.then(|| base.to_string());
        self.save()
    }

    /// Set the run's worktree up if it is still owed its setup (owe_setup), however far an earlier try got; nothing
    /// for a tree that is set up or needs none. Call it before an agent starts in the tree.
    ///
    /// Errors, the setup still owed, so that a resume runs it again: the command exits with a status other than 0,
    /// leaves something git would commit, which would end up in the run's change, or runs past SETUP_TIMEOUT, each
    /// said with the command, the end of its output and where the rest is; the base names no command and the tree
    /// holds something git would commit; the host or git fails; saving fails; a takeover or the Ctrl-C, which stop the
    /// command and its children.
    pub(super) fn set_up_tree(&mut self) -> Outcome<()> {
        let Some(base) = self.state.setup_owed.clone() else { return Ok(()) };
        match setup_command(self.host, &self.state.cwd, &base)? {
            Some(command) => self.run_setup(&command)?,
            None => {
                let tree = self.state.work_dir();
                if let Some(files) = changed_files(self.host, tree)? {
                    return Err(OrchestratorError(format!(
                        "worktree {tree} holds changes git would commit into the run's change, in {files}, which the \
                         setup command of an earlier base may have made; remove them there and resume the run"
                    ))
                    .into());
                }
            }
        }
        self.state.setup_owed = None;
        self.save()
    }

    /// Run command in the run's worktree as a job under RunState::setup_dir, the one an engine that died left there
    /// stopped first, and wait for it. What one that fails left running is stopped, so that the next try does not meet
    /// it; where that does not succeed, the error says so and names the process group. Errors: as set_up_tree's.
    fn run_setup(&mut self, command: &str) -> Outcome<()> {
        let (host, tree, jobs) = (self.host, self.state.work_dir().to_string(), self.state.setup_dir());
        host_job::stop_left(host, &jobs)?;
        let dir = host_job::next_dir(host, &jobs)?;
        // A Ctrl-C during the start is met by the wait, which knows the job by then and stops it.
        let job = self.interrupt.finally(|| HostJob::start(host, &dir, SETUP, &[&tree, command]))?;
        self.human.log(&format!("setting up worktree {tree} with `{command}`; its output goes to {}", job.log_path()));
        let unstopped = RefCell::new(None);
        let stop = |host: &dyn Host| job.stop(host).inspect_err(|e| *unstopped.borrow_mut() = Some(e.to_string()));
        let ended = self.await_setup(command, &tree, &job, stop);
        match (ended, unstopped.take()) {
            (Err(Stopped::Failed(e)), Some(why)) => {
                let group = job.group();
                Err(OrchestratorError(format!(
                    "{e}\nWhat the setup left running in process group {group} could not be stopped ({why}): stop it \
                     before a resume."
                ))
                .into())
            }
            (ended, _) => ended,
        }
    }

    /// Wait for job, which runs command to set up tree, and judge how it ended. One that did not succeed is stopped by
    /// stop, which has also to keep its own failure for the caller, as that is only logged here. Errors: as
    /// set_up_tree's.
    fn await_setup(
        &mut self,
        command: &str,
        tree: &str,
        job: &HostJob,
        stop: impl Fn(&dyn Host) -> Result<(), OrchestratorError>,
    ) -> Outcome<()> {
        let host = self.host;
        let started = self.clocks.monotonic();
        let limit = (SETUP_POLL_SECONDS, started + SETUP_TIMEOUT as f64);
        let ended = self.await_job("the setup command", limit, |host| job.ended(host), &stop)?;
        let took = format_duration((self.clocks.monotonic() - started) as i64);
        let problem = setup_problem(host, tree, ended.as_deref());
        if ended.is_some() && !matches!(problem, Ok(None)) {
            // The command ended, but not what it may have left in the background. Run as a finally block, so that a
            // Ctrl-C still pending lets the stop start.
            if let Err(e) = self.interrupt.finally(|| stop(host)) {
                // Named here too: at a Ctrl-C the run ends as interrupted, without the error that names it, and the job
                // that ended has no record left to find the group by.
                let group = job.group();
                self.human
                    .log(&format!("could not stop what the setup command left running in process group {group}: {e}"));
            }
        }
        if let Some(why) = problem? {
            // What keeps the log from being read, such as a lost connection, is not why the setup failed.
            let said = match job.log_end(host) {
                Ok(end) if end.is_empty() => "it printed nothing".into(),
                Ok(end) => format!("it ends:\n{end}"),
                Err(e) => format!("its end could not be read: {e}"),
            };
            return Err(OrchestratorError(format!(
                "setting up worktree {tree}: `{command}` {why}. It took {took}; its output is in {}; {said}",
                job.log_path()
            ))
            .into());
        }
        self.human.log(&format!("set up worktree {tree} in {took}"));
        Ok(())
    }
}

/// What is wrong with a setup of tree that ended by the word ended (HostJob::ended), None when it was stopped at
/// SETUP_TIMEOUT, said as what follows the command; None when nothing is. Errors: git fails.
fn setup_problem(host: &dyn Host, tree: &str, ended: Option<&str>) -> Result<Option<String>, OrchestratorError> {
    let status = match ended {
        None => {
            return Ok(Some(format!("did not finish within {} minutes, after which it is stopped", SETUP_TIMEOUT / 60)))
        }
        Some("") => return Ok(Some("ended without an exit status, as when it is killed".to_string())),
        Some(status) => status,
    };
    if status != "0" {
        return Ok(Some(format!("exited with status {status}")));
    }
    let files = changed_files(host, tree)?;
    Ok(files
        .map(|files| format!("left changes git would commit into the run's change, in {files}; have git ignore them")))
}

/// The files of tree that git would commit, the first FILES_NAMED by name and how many more there are; None when there
/// are none. Errors: git fails.
fn changed_files(host: &dyn Host, tree: &str) -> Result<Option<String>, OrchestratorError> {
    let changed = git_status(host, tree)?;
    // Each line is "XY path".
    let files: Vec<&str> = changed.lines().filter_map(|line| line.get(3..)).collect();
    if files.is_empty() {
        return Ok(None);
    }
    let more = match files.len().saturating_sub(FILES_NAMED) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let named = files[..files.len().min(FILES_NAMED)].join(", ");
    Ok(Some(format!("{named}{more}")))
}
