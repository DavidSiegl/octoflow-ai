//! Preparing a run's worktree, made by the engine or by the human as an error of the run told them, before an agent
//! starts there, as the run's base asks: the checkout's files that .worktreeinclude lists (crate::worktree_include)
//! copied in, then the setup command (crate::project_file) run to its end in the tree. Each is a job of its own.

use std::cell::RefCell;

use super::{Outcome, Stopped, Workflow};
use crate::constants::{SETUP_POLL_SECONDS, SETUP_TIMEOUT};
use crate::error::OrchestratorError;
use crate::host::{checked, git_status, Host, DEFAULT_TIMEOUT};
use crate::host_job::{self, HostJob};
use crate::project_file::setup_command;
use crate::summary::format_duration;
use crate::worktree_include::{listed_files, patterns_at, there_already, INCLUDE_FILE};

/// The setup command's job (HostJob::start), given the tree and the command as $1 and $2: it ends by the command's exit
/// status. It first asks what a failed command left running in the job's group to end, itself, since once it has ended
/// no later engine can tell the group for the job's (host_job::stop_left), should this one die before it stops the job.
const COMMAND: &str = r#"cd -- "$1" && sh -c "$2"
status=$?
if [ "$status" != 0 ]; then trap '' TERM; kill -TERM -"$$" 2>/dev/null; fi
ended "$status""#;

/// The copy's job, given the checkout, the tree and the list of files, their paths each ended by a NUL, as $1, $2 and
/// $3: it ends by 0, or by 1 when a file could not be copied, which cp's message in the log names, the others copied.
/// What is at a file's path in the tree is removed first: a copy of an earlier try may be read-only, and writing into
/// a hard link would change the file it shares. -P copies no link's target, should one have replaced the file since the
/// list was made. Only cp is started for each file, the looks before mkdir and rm being the shell's own.
const COPY: &str = r#"if xargs -0 sh -c 'from=$1 to=$2 failed=; shift 2
for p; do
    at=$to/$p
    { [ -d "${at%/*}" ] || mkdir -p -- "${at%/*}"; } &&
        if [ -e "$at" ] || [ -L "$at" ]; then rm -f -- "$at"; fi &&
        cp -pP -- "$from/$p" "$at" || failed=1
done
[ -z "$failed" ]' _ "$1" "$2" < "$3"; then ended 0; else ended 1; fi"#;

/// How many files an error or a log line names.
const FILES_NAMED: usize = 10;

/// Given the host and a tree: what is wrong with the tree.
type Spoiled<'j> = dyn Fn(&dyn Host, &str) -> Result<Option<String>, OrchestratorError> + 'j;

/// One job of a worktree's setup.
struct SetupJob<'j> {
    /// What it runs, as the subject of a sentence about it.
    what: &'j str,
    /// Its directory (host_job::next_dir).
    dir: &'j str,
    /// The script and its arguments, as HostJob::start takes them. The script ends by an exit status.
    script: &'j str,
    args: &'j [&'j str],
    /// Given the host and the tree once the job ended by status 0: what is wrong with the tree nevertheless, as what
    /// follows `what`; None when nothing is.
    spoiled: &'j Spoiled<'j>,
}

impl Workflow<'_> {
    /// Record, before the run's worktree is made or moved to another base, the setup it will be owed: the one base
    /// asks for (RunState::setup_owed). Where base names neither a command nor files to copy, the run is owed none,
    /// unless a setup ran in it before: base may no longer ignore what that one left, which set_up_tree then looks
    /// for. base is a commit origin's base branch holds, never one only this clone or the pull request has, since
    /// whoever may merge there decides both. Saved here, so that an engine that dies once the tree is there leaves a
    /// run whose resume sets it up. brought_over is what the human put in the tree before (RunState::brought_over),
    /// empty for one the engine makes. Errors: base's octoflow.toml is not valid (setup_command); git cannot read base;
    /// saving fails.
    pub(super) fn owe_setup(&mut self, base: &str, brought_over: Vec<String>) -> Outcome<()> {
        let (host, cwd) = (self.host, &self.state.cwd);
        let asked = setup_command(host, cwd, base)?.is_some() || patterns_at(host, cwd, base)?.is_some();
        let owed = asked || host.exists(&self.state.setup_dir())?;
        self.state.setup_owed = owed.then(|| base.to_string());
        self.state.brought_over = if owed { brought_over } else { vec![] };
        self.state.tree_by_hand = false;
        self.save()
    }

    /// Owe the worktree the human made for the run, its HEAD where they checked it out, the setup of the newest commit
    /// of origin's base branch it holds, sparing what they have put there (RunState::brought_over). Errors: git's or a
    /// fetch's; owe_setup's.
    fn take_up_tree_by_hand(&mut self) -> Outcome<()> {
        let (host, tree) = (self.host, self.state.work_dir().to_string());
        let base = self.merge_base_with_origin(&tree, "HEAD")?;
        let mut brought_over: Vec<String> = changed_paths(&git_status(host, &tree)?).map(str::to_string).collect();
        if let Some(patterns) = patterns_at(host, &self.state.cwd, &base)? {
            let listed = listed_files(host, &self.state.cwd, &patterns, &tree)?;
            brought_over.extend(there_already(host, &tree, &listed.files)?);
        }
        self.owe_setup(&base, brought_over)
    }

    /// Set the run's worktree up if it is still owed its setup (owe_setup, RunState::tree_by_hand), however far an
    /// earlier try got: the files copied, over what is there but for what the human brought over, then the command run.
    /// Nothing for a tree that is set up or needs no setup. Call it before an agent starts in the tree.
    ///
    /// Errors, the setup still owed, so that a resume does it all again: a file cannot be copied; the command exits
    /// with a status other than 0, or leaves something git would commit that the human did not bring over, which would
    /// end up in the run's change; the copy or the command runs past SETUP_TIMEOUT, each said with what failed, the end
    /// of its output and where the rest is; the base names no command and the tree holds something of that kind; the
    /// host or git fails; saving fails; a takeover or the Ctrl-C, which stop the copy, or the command and its children.
    pub(super) fn set_up_tree(&mut self) -> Outcome<()> {
        if self.state.tree_by_hand {
            self.take_up_tree_by_hand()?;
        }
        let Some(base) = self.state.setup_owed.clone() else { return Ok(()) };
        let command = setup_command(self.host, &self.state.cwd, &base)?;
        // What an engine that died left running there would write into the tree beside this setup.
        host_job::stop_left(self.host, &self.state.setup_dir())?;
        self.copy_listed_files(&base)?;
        match command {
            Some(command) => self.run_command(&command)?,
            None => {
                let tree = self.state.work_dir();
                if let Some(files) = changed_files(self.host, tree, &self.state.brought_over)? {
                    return Err(OrchestratorError(format!(
                        "worktree {tree} holds changes git would commit into the run's change, in {files}, which the \
                         setup of an earlier base may have put there; remove them there and resume the run"
                    ))
                    .into());
                }
            }
        }
        self.state.setup_owed = None;
        self.state.brought_over.clear();
        self.save()
    }

    /// Copy the files of the project's checkout that base's .worktreeinclude lists to the same paths in the run's
    /// worktree, each with its mode, but for those the human brought over (RunState::brought_over), and log which, and
    /// which were left out; without that file in base, nothing. The worktree is the user's alone to enter from before the
    /// copy on, whoever put the listed files there. Errors: as set_up_tree's.
    fn copy_listed_files(&mut self, base: &str) -> Outcome<()> {
        let (host, tree) = (self.host, self.state.work_dir().to_string());
        let Some(patterns) = patterns_at(host, &self.state.cwd, base)? else { return Ok(()) };
        // A file may be open to others in a directory of the checkout that is not, and git makes the tree's without regard
        // to that. A tree the human made may hold such files that the checkout does not, so this goes by the patterns.
        let close = ["chmod", "go-rwx", tree.as_str()];
        checked(host, &close, host.run(&close, None, DEFAULT_TIMEOUT)?)?;
        let mut listed = listed_files(host, &self.state.cwd, &patterns, &tree)?;
        let (theirs, to_copy): (Vec<_>, Vec<_>) =
            listed.files.into_iter().partition(|file| self.state.brought_over.contains(file));
        listed.files = to_copy;
        if let Some(files) = first_named(&theirs) {
            self.human.log(&format!("in worktree {tree} already, and left as they are: {}: {files}", theirs.len()));
        }
        let dir = host_job::next_dir(host, &self.state.setup_dir())?;
        let (list, left_out) = (format!("{dir}/files"), format!("{dir}/left-out"));
        if let Some(files) = first_named(&listed.left_out) {
            write_list(host, &left_out, &listed.left_out)?;
            let count = listed.left_out.len();
            self.human.log(&format!(
                "not copied into worktree {tree}, where git would commit them, or a link or a submodule is in the way: \
                 {count}, all listed in {left_out}: {files}"
            ));
        }
        let Some(files) = first_named(&listed.files) else {
            self.human.log(&format!(
                "{INCLUDE_FILE} lists no {}file to copy into worktree {tree}",
                if theirs.is_empty() { "" } else { "other " }
            ));
            return Ok(());
        };
        write_list(host, &list, &listed.files)?;
        let took = self.run_setup_job(&SetupJob {
            what: &format!("the copy of the files {INCLUDE_FILE} lists"),
            dir: &dir,
            script: COPY,
            args: &[&listed.checkout, &tree, &list],
            // Each file is one that git ignores in the tree.
            spoiled: &|_, _| Ok(None),
        })?;
        let count = listed.files.len();
        self.human.log(&format!("files copied into worktree {tree} in {took}: {count}, all listed in {list}: {files}"));
        Ok(())
    }

    /// Run command, the setup command, in the run's worktree. Errors: as set_up_tree's.
    fn run_command(&mut self, command: &str) -> Outcome<()> {
        let tree = self.state.work_dir().to_string();
        let brought_over = self.state.brought_over.clone();
        let took = self.run_setup_job(&SetupJob {
            what: &format!("`{command}`"),
            dir: &host_job::next_dir(self.host, &self.state.setup_dir())?,
            script: COMMAND,
            args: &[&tree, command],
            spoiled: &|host, tree| {
                let left = |files| {
                    format!("left changes git would commit into the run's change, in {files}; have git ignore them")
                };
                Ok(changed_files(host, tree, &brought_over)?.map(left))
            },
        })?;
        self.human.log(&format!("set up worktree {tree} in {took}"));
        Ok(())
    }

    /// Run setup on the run's worktree and wait for it; how long it took, for a reader. What one that fails left
    /// running is stopped, so that the next try does not meet it; where that does not succeed, the error says so and
    /// names the process group. Errors: as set_up_tree's.
    fn run_setup_job(&mut self, setup: &SetupJob) -> Outcome<String> {
        let (host, tree) = (self.host, self.state.work_dir().to_string());
        let job = self.started(HostJob::start(host, self.interrupt, setup.dir, setup.script, setup.args))?;
        let (what, log) = (setup.what, job.log_path());
        self.human.log(&format!("setting up worktree {tree} with {what}; its output goes to {log}"));
        let unstopped = RefCell::new(None);
        let stop = |host: &dyn Host| job.stop(host).inspect_err(|e| *unstopped.borrow_mut() = Some(e.to_string()));
        let ended = self.await_setup(setup, &tree, &job, stop);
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

    /// Wait for job, which runs setup on tree, and judge how it ended; how long it took, for a reader. One that did not
    /// succeed is stopped by stop, which has also to keep its own failure for the caller, as that is only logged here.
    /// Errors: as set_up_tree's.
    fn await_setup(
        &mut self,
        setup: &SetupJob,
        tree: &str,
        job: &HostJob,
        stop: impl Fn(&dyn Host) -> Result<(), OrchestratorError>,
    ) -> Outcome<String> {
        let host = self.host;
        let started = self.clocks.monotonic();
        let limit = (SETUP_POLL_SECONDS, started + SETUP_TIMEOUT as f64);
        let ended = self.await_job("the setup", limit, |host| job.ended(host), &stop)?;
        let took = format_duration((self.clocks.monotonic() - started) as i64);
        let problem = setup_problem(host, setup, tree, ended.as_deref());
        if ended.is_some() && !matches!(problem, Ok(None)) {
            // The job's script ended, but not what it may have left in the background. Run as a finally block, so that
            // a Ctrl-C still pending lets the stop start.
            if let Err(e) = self.interrupt.finally(|| stop(host)) {
                // Named here too: at a Ctrl-C the run ends as interrupted, without the error that names it, and the job
                // that ended has no record left to find the group by.
                let group = job.group();
                self.human.log(&format!("could not stop what the setup left running in process group {group}: {e}"));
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
                "setting up worktree {tree}: {} {why}. It took {took}; its output is in {}; {said}",
                setup.what,
                job.log_path()
            ))
            .into());
        }
        Ok(took)
    }
}

/// What is wrong with setup, a job run on tree that ended by the word ended (HostJob::ended), None when it was stopped
/// at SETUP_TIMEOUT, said as what follows SetupJob::what; None when nothing is. Errors: SetupJob::spoiled's.
fn setup_problem(
    host: &dyn Host,
    setup: &SetupJob,
    tree: &str,
    ended: Option<&str>,
) -> Result<Option<String>, OrchestratorError> {
    match ended {
        None => Ok(Some(format!("did not finish within {} minutes, after which it is stopped", SETUP_TIMEOUT / 60))),
        Some("") => Ok(Some("ended without an exit status, as when it is killed".to_string())),
        Some("0") => (setup.spoiled)(host, tree),
        Some(status) => Ok(Some(format!("exited with status {status}"))),
    }
}

/// The files of tree that git would commit, but for those of brought_over (RunState::brought_over), as first_named
/// names them; None when there are none. Errors: git fails.
fn changed_files(host: &dyn Host, tree: &str, brought_over: &[String]) -> Result<Option<String>, OrchestratorError> {
    let status = git_status(host, tree)?;
    let others = changed_paths(&status).filter(|path| !brought_over.iter().any(|brought| brought == path));
    Ok(first_named(&others.collect::<Vec<_>>()))
}

/// The paths status, git_status's text, lists, as it words them.
fn changed_paths(status: &str) -> impl Iterator<Item = &str> {
    // Each line is "XY path".
    status.lines().filter_map(|line| line.get(3..))
}

/// Write files to path on host, each ended by a NUL. Errors: it cannot be written.
fn write_list(host: &dyn Host, path: &str, files: &[String]) -> Result<(), OrchestratorError> {
    host.write(path, &files.iter().map(|file| format!("{file}\0")).collect::<String>(), false)
}

/// The first FILES_NAMED of files by name, and how many more there are; None when there are none.
fn first_named<S: AsRef<str>>(files: &[S]) -> Option<String> {
    if files.is_empty() {
        return None;
    }
    let named: Vec<&str> = files.iter().take(FILES_NAMED).map(AsRef::as_ref).collect();
    let more = match files.len() - named.len() {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    Some(format!("{}{more}", named.join(", ")))
}
