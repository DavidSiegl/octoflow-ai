//! serve: the runs of any project, and their agents, over HTTP on 127.0.0.1 for the desktop app. [`serve_command`] is
//! the program's `serve`; [`RunServer`] is the server, on tiny_http, each request answered on a thread of its own;
//! crate::serve::runs is what it serves of a project. docs/architecture.md's "serve" describes the protocol and its
//! security checks.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use nix::sys::signal::{SigSet, Signal};
use tiny_http::{Header, Request, Response};

use crate::acp;
use crate::agents::RunPlaces;
use crate::cli::close::{Outcome, RunClosed};
use crate::cli::listing::{RunRecord, RUN_RECORD_VERSION};
use crate::cli::sweep::Sweep;
use crate::constants::EXIT_ERROR;
use crate::env::ConfigDir;
use crate::error::{os_error, OrchestratorError};
use crate::harness::Adapter;
use crate::herdr::{AgentConsole, ProcessHerdr};
use crate::host::{Host, ProcessHost};
use crate::interrupt::Interrupt;
use crate::local_gate::SetUpReport;
use crate::project_dir::{find_project, Project};
use changes::{Diff, Source};
use close_choice::CloseChoice;
use runs::{plain_name, AgentInput, Event, ProjectRuns, RunReadError, RunWatch};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use setup::Setup;
use start::{RunRequest, StartWait, Started, START_WAIT};
use url::{parse_qsl, urlsplit};

pub mod attachments;
pub mod changes;
pub mod close_choice;
#[cfg(test)]
mod fake;
pub mod pr_states;
pub mod runs;
pub mod setup;
pub mod start;
pub mod url;
mod workflows;

/// How often an event stream reads its project's runs again.
pub const SERVE_POLL: Duration = Duration::from_secs(1);

/// How long after the save that finishes a run the engine may still be writing the run's files: summary.md and
/// metrics.json (workflow.rs, end_done_run; release writes summary.md). It must cover those writes on a slow machine,
/// whatever SERVE_POLL is; an event stream lists a finished run's files on every poll until its state.json is this old
/// (RunWatch::poll).
pub const FINISHED_RUN_WRITES: Duration = Duration::from_secs(60);

/// The lines of an agent's terminal /agent gives without ?lines=.
pub const AGENT_LINES: u32 = 200;

/// The most lines /agent and /file give with ?lines=.
pub const MOST_LINES: u32 = 2000;

/// The most bytes of a POST's body serve reads; a longer one gets 413.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// The longest a RunServer's stop waits for the commands it runs to be gone (its Drop): a command ignoring the SIGINT
/// of the stop is killed INTERRUPT_GRACE_MS after it, and this leaves the rest for a loaded machine to reap it. It must
/// stay below the desktop app's SIDECAR_STOP (ui/src-tauri/src/lib.rs, which asserts that), after which the app kills
/// serve mid-wait.
pub const STOP_COMMANDS_WAIT: Duration = Duration::from_secs(1);
const _: () = assert!(
    STOP_COMMANDS_WAIT.as_millis() >= 2 * crate::host::INTERRUPT_GRACE_MS as u128,
    "a stop waits at least twice a command's grace"
);

/// A project on this machine as Connect reaches it. A run serve starts in it runs detached, its agents over ACP
/// (ProjectRuns::start); the herdr it names is only for the runs started in herdr before, by the CLI or by an app
/// before 0.94.0, whose agents' panes the agent tab still shows.
pub struct Reached {
    /// Reaches the project's files; must stop its commands when the server stops.
    pub host: Arc<dyn Host + Send + Sync>,
    /// The project's absolute directory.
    pub dir: String,
    /// Whether dir is kept apart from its checkout's project (Project::apart), so that a later Connect of the same
    /// directory may reach another project.
    pub apart: bool,
    /// Reaches its herdr runs' agents, each by its AgentAddress.
    pub console: Arc<dyn AgentConsole>,
    /// What each sweep (POST /close, /forget and /stop) reaches the project by. Each sweep runs under an Interrupt of
    /// its own, which the server's stop raises (Interrupt::child), and its commands are stopped by that one: a forget
    /// sweep finally-runs it to release its lock (crate::cli::forget's ForgetLock), and the server's own Interrupt
    /// must never be caught or finally-run (dispatch).
    pub sweep: Arc<SweepConnect>,
}

/// How a sweep reaches a project Connect reached, as Connect does for a request: given the Interrupt the sweep runs
/// under, the project's Host and its herdr runs' places, their commands stopped by that Interrupt rather than the one
/// Connect was given.
pub type SweepConnect = dyn Fn(&Interrupt) -> SweepReached + Send + Sync;

/// What a sweep reaches a project by (SweepConnect).
pub struct SweepReached {
    /// Reaches the project's files.
    pub host: Arc<dyn Host + Send + Sync>,
    /// Tells and closes its herdr runs' agents' places, each from what its run saved, for POST /close.
    pub places: Arc<dyn RunPlaces + Send + Sync>,
}

/// How a RunServer reaches the project a request names: given its directory on this machine, which may start with ~,
/// as the request gives it, and the Interrupt the server raises when it stops, which must stop the Host's commands.
/// Errors: the project cannot be reached. [`project_host`] is the real one.
pub type Connect = dyn Fn(&str, &Interrupt) -> Result<Reached, OrchestratorError> + Send + Sync;

/// The program's `serve`: start a RunServer that also answers origins, its setup marker and workflows in config, its
/// runs started by run_program (None for its own; RunServer::start), print {"url", "token"} as one JSON line on
/// standard output, and serve until SIGINT or SIGTERM, or, with until_stdin_closes, until its standard input reaches
/// its end (`stop_when_stdin_closes`); returns 0 then, the server stopped. Returns EXIT_ERROR, with one line
/// on standard error, when no port can be bound, or when the line cannot be printed, as when whoever started serve
/// has stopped reading its standard output: nobody could reach the server then. SIGHUP keeps its default, ending the
/// process.
///
/// Must be called on the main thread before any other thread starts, as crate::interrupt::by_signals must, and
/// instead of it: SIGINT and SIGTERM are blocked in every thread and waited for here, also when the process started
/// with one ignored, which then stops serve too (Linux delivers a blocked signal that
/// is ignored to sigwait; a BSD kernel, macOS's, discards it, so there serve does not stop at an ignored one).
pub fn serve_command(
    origins: &[String],
    run_program: Option<String>,
    until_stdin_closes: bool,
    config: &ConfigDir,
) -> i32 {
    let signals: SigSet = [Signal::SIGINT, Signal::SIGTERM].into_iter().collect();
    if let Err(e) = signals.thread_block() {
        eprintln!("error: cannot wait for SIGINT and SIGTERM: {e}");
        return EXIT_ERROR;
    }
    // A serve that cannot watch its standard input still serves, until a signal stops it.
    if until_stdin_closes {
        if let Err(e) = stop_when_stdin_closes() {
            eprintln!("warning: serve will not stop when its standard input closes: {}", os_error(&e, None));
        }
    }
    let started = RunServer::start(origins, run_program, Box::new(project_host), Setup::of(config), config.clone());
    serve(started, &mut io::stdout(), &mut io::stderr(), || signals.wait().map(drop).map_err(io::Error::from))
}

/// Send this process SIGTERM once its standard input reaches its end, on a thread of its own that reads and drops
/// whatever comes. This is how the desktop app's sidecar ends with the app, however the app ends: the app gives serve
/// a pipe it never writes to, whose last writer the kernel closes when the app's process goes (ui/src-tauri's
/// `spawn`), and asks for this with --until-stdin-closes, as nobody else can tell that an end means the app is gone
/// (`ssh -n` gives a command a standard input already at its end). A read that fails, rather than finding the end,
/// sends nothing: it says why on standard error, and serve goes on until a signal stops it. Call it with SIGTERM
/// blocked in this thread, which the new thread inherits, so that the signal reaches the thread that waits for it.
/// Errors when standard input cannot be had, as when it is closed, or the thread cannot be started.
fn stop_when_stdin_closes() -> io::Result<()> {
    use std::os::fd::AsFd;
    let mut stdin = std::fs::File::from(io::stdin().as_fd().try_clone_to_owned()?);
    std::thread::Builder::new().name("stdin".into()).spawn(move || match io::copy(&mut stdin, &mut io::sink()) {
        // To the process, not this thread, so that serve_command's wait takes it; kill cannot fail on its own pid.
        Ok(_) => drop(nix::sys::signal::kill(nix::unistd::getpid(), Signal::SIGTERM)),
        Err(e) => eprintln!("warning: serve will not stop when its standard input closes: {}", os_error(&e, None)),
    })?;
    Ok(())
}

/// serve_command's serving, given the started server: print its line on out, wait for until to return, and stop it;
/// the exit status and errors on err as serve_command's, and EXIT_ERROR too when until fails, naming why. The server
/// is stopped when this returns.
fn serve(
    started: io::Result<RunServer>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    until: impl FnOnce() -> io::Result<()>,
) -> i32 {
    let server = match started {
        Ok(server) => server,
        Err(e) => {
            // Nowhere else to say it, if stderr does not take it; the status still tells.
            let _ = writeln!(err, "error: cannot serve on 127.0.0.1: {}", os_error(&e, None));
            return EXIT_ERROR;
        }
    };
    let line = object([("url", Value::from(server.url())), ("token", Value::from(server.token()))]);
    if let Err(e) = writeln!(out, "{line}").and_then(|()| out.flush()) {
        let _ = writeln!(err, "error: cannot print the server's address: {}", os_error(&e, None));
        return EXIT_ERROR;
    }
    match until() {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "error: cannot wait for SIGINT and SIGTERM: {}", os_error(&e, None));
            EXIT_ERROR
        }
    }
}

/// The project cwd, a directory on this machine which may start with ~, is in (find_project): the Host that reaches it
/// and this machine's herdr as its herdr runs' console, each command stopped by stopping; its absolute directory; and,
/// for each sweep, a Host and herdr places like them, stopped by the Interrupt the sweep gives instead (Reached::sweep).
/// Reading a project
/// sends herdr no command, so a project without herdr is read too. An agent's commands go to the herdr server its run
/// saved (RunState::herdr_server); an agent of a run saved before runs saved it is reached in the one serve's
/// environment picks (HERDR_SOCKET_PATH, else HERDR_SESSION, else the default session). Errors: the project cannot be
/// found; the project's own directory has to move from its old name, and that is refused or fails
/// (crate::old_project_dir::move_project_dir, whose line saying it moved goes to serve's standard error).
pub fn project_host(cwd: &str, stopping: &Interrupt) -> Result<Reached, OrchestratorError> {
    let host = ProcessHost::local(stopping);
    let Project { dir, apart } = find_project(&host, cwd)?;
    let moved = crate::old_project_dir::move_project_dir(&host, &dir, false)?;
    if let Some(moved) = moved {
        // Nowhere else to say it, if stderr does not take it.
        let _ = writeln!(io::stderr(), "{moved}");
    }
    let sweep = |stopping: &Interrupt| SweepReached {
        host: Arc::new(ProcessHost::local(stopping)),
        places: Arc::new(ProcessHerdr::new(None, stopping)),
    };
    Ok(Reached {
        host: Arc::new(host),
        dir,
        apart: apart.is_some(),
        console: Arc::new(ProcessHerdr::new(None, stopping)),
        sweep: Arc::new(sweep),
    })
}

/// serve's HTTP server, on a free port of 127.0.0.1, with its token, answering until it is dropped. Its endpoints
/// but /setup/checked, /close-choice and the workflow ones each name a project on this machine by ?cwd=, and answer
/// JSON; each is a GET but the sixteen POSTs:
///
/// - /runs: {"version", "runs"}, as `list --json` prints it.
/// - /pr-states: by run id, the state of each run's pull request, of the runs /runs lists that have one, as
///   ProjectRuns::pr_states gives them.
/// - /files?run=ID: {"run", "files"}, the run's files as ProjectRuns::files lists them.
/// - /file?run=ID&name=NAME[&lines=N]: {"run", "name", "text"}, the whole file, or with lines only its last N lines (at
///   most MOST_LINES), as ProjectRuns::read cuts them; 400 for a lines as for /agent, 403 for a name outside the run
///   directory or state.json, 404 for no such file.
/// - /changes?run=ID&source=run|round:K: what the run changed, as its Changes tab shows it
///   (crate::serve::changes::RunChange), each answer with "rounds", the numbers of the rounds saved, ascending:
///   {"source": "worktree" or "branch", "files"}, read from base or a newer base publish merged in, each file
///   {"path", "old_path" for a rename, "status", "added", "removed", "binary"}, no counts for a binary one;
///   {"gone": true} once neither the run's work dir nor its branch is on this computer; {"source": "none", "files":
///   []} for a run with no base. For `round:<k>`, {"source": "round", "files"}, round k's own change, from round
///   k−1's snapshot or base to round k's. 400 for a source that is none, 404 naming the round for one not saved, 403
///   and 404 for the run as for /agent.
/// - /changes/file?run=ID&source=run|round:K&path=PATH: {"run", "path", "text", "cut"}, the unified diff of the file
///   the last /changes of the run and source listed at PATH, as that change held it (ProjectRuns::change_diff), cut
///   after a line end at DIFF_MAX_BYTES (crate::serve::changes), cut true then; 403 for a path it does not list,
///   nothing read; the rest as /changes. Neither route moves a ref or uses the work dir's index.
/// - /agent?run=ID&role=ROLE[&lines=N]: {"run", "role", "text"}, the last N lines (AGENT_LINES by default, at most
///   MOST_LINES) of what the run's agent of the role shows (ProjectRuns::agent_text), "" for one that may still be
///   starting; 400 for a lines that is not a whole number from 1 to MOST_LINES, 404 for no such run or agent, or one
///   that has exited.
/// - POST /agent/input?run=ID&role=ROLE: types into that agent the JSON body's {"text": "..."}, submitted as a prompt,
///   or {"keys": ["esc", ...]}, pressed in order, and answers {"run", "role"}, without waiting for the agent to take
///   it; 400 for a body of another shape, 413 for one over MAX_BODY_BYTES, both before the project is reached, 404 as
///   /agent's, 409 for one that may still be starting, and 502 for a text or key herdr cannot be given
///   (AgentConsole::submit and send_keys say which).
/// - /agent/events?run=ID&role=ROLE[&after=N]: for a run over ACP, {"run", "role", "session_start", "events",
///   "answerable"}, the current session of its agent of the role from its journal (ProjectRuns::conversation): its
///   events after the one numbered N (0 by default), and the seq its session started at; a client that sees
///   session_start change starts the conversation over. answerable is whether the run can be answered now, its
///   orchestrator listening. 400 for an after that is not a whole number, 404 for no such run or a role without a
///   journal (any role of a run in herdr), 409 for a journal of another version of octoflow.
/// - POST /agent/answer?run=ID&role=ROLE: answers the permission request the JSON body's {"request": N, "option":
///   "ID"} names, N being the journal's `request` number and ID one of its options' optionId, through the run's
///   socket (crate::acp::ask); POST /agent/message?run=ID&role=ROLE sends the body's {"text": "...", "attachments":
///   ["PATH", ...]} as the human's message, the agent's next prompt, while the run waits on the human (the journal's
///   pending `waiting`): the text, followed by the list of the attachments' paths (attachments::message_text) when
///   there are any. attachments may be left out, and text may be blank only with attachments. Both answer {"run",
///   "role"}; 400 for a body of another shape and 413 as for /agent/input, both before the project is reached; for a
///   message, 403 for a path that is not one of the run's attachments, 404 for one that is gone, 413 for attachments
///   over attachments::MAX_MESSAGE_ATTACHMENTS_BYTES together, each sending nothing; 409 for a run not running or of
///   another version. A refusal of the run's adds "code", the socket's error code: 404 for `no_agent` and
///   `no_request`, 409 for `already_answered` (the first answer won) and `not_waiting`, 400 for `bad_option`.
/// - POST /agent/attachment?run=ID&role=ROLE&name=NAME: saves the body, a file's bytes as they are, as an attachment
///   of the run for a message to its agent of the role (ProjectRuns::attach), named after NAME, and answers {"path",
///   "bytes"}, the absolute path it was saved at and its size. 400 for an empty body, 413 for one over
///   attachments::MAX_ATTACHMENT_BYTES, both before the project is reached; 404 for no such run or agent, 409 for a
///   run that is not running, 502 for a file that cannot be saved.
/// - /setup?cwd=DIR: {"checks", "passed", "adapters"}, the project's setup checks, and the ACP adapters the dialog
///   offers to install, as Setup::checks gives them; 400 for a cwd missing or empty. It does not reach the project as
///   the others do, so that a folder that is missing shows as a failed check, not as 502.
/// - /setup/checked: {"checked"}, whether the setup dialog need not open by itself (Setup::checked); 500 when that
///   cannot be told.
/// - POST /setup/checked: records that it has (Setup::mark), whatever the checks say, and answers {"checked": true};
///   500 when the marker cannot be written.
/// - /setup/adapters: {"adapters"}, the ACP adapters as /setup gives them (Setup::adapters), with no check run, for
///   the dialog to follow an install by.
/// - POST /setup/adapter?agent=NAME: starts an install of the ACP adapter of harness NAME (Setup::install_adapter),
///   which takes minutes, unless one runs, and answers 202 {"installing": true} at once; /setup/adapters tells how
///   it goes. 400 for a NAME that has no adapter (crate::harness::Adapter), 500 for an install that cannot start.
/// - POST /setup/gate?cwd=DIR: sets the project up for `--quality-gate local` (ProjectRuns::set_up_gate) and answers
///   {"files": [{"path", "written"}, ...], "notes": [TEXT, ...]}, written false for a file it kept, and notes what
///   `gate init` said besides, a line each (SetUpReport::notes), [] when it said nothing; 400 for a cwd missing, 502
///   for a project that cannot be reached or a setup that fails, as for a cwd in no git checkout.
/// - /gate: {"problem"}, why the project's machine cannot run the local quality gate, null when it can
///   (ProjectRuns::gate_problem); 502 when that cannot be found out, as for a project that cannot be reached.
/// - /workflows: what a run can be started with, as start::offered_workflows gives it from the configuration
///   directory; 500 when its workflows directory cannot be listed.
/// - /workflow?name=NAME: one workflow, to edit (workflow_file::read_workflow): {"name", "built_in", "path", "text",
///   "hand_written", "definition"}, path and text null for a built-in workflow; 400 for a name missing, 404 for no
///   such workflow, 422 {"error", "path", "text"} for a file that does not load, text null when it cannot be read
///   (the base a delete of it takes), 500 when the directory cannot be listed.
/// - POST /workflow/check: {"problem", "placeholders"} for the JSON body's {"name", "definition"}
///   (workflow_file::check_workflow), problem null when there is none.
/// - POST /workflow/save: saves the body's {"name", "definition", "base"} (workflow_file::save_workflow), base being
///   the file's text the editor started from, null for a new workflow, and answers 201 {"path"}; 422 for a problem,
///   409 when the file is not base, 500 for a write that failed.
/// - POST /workflow/delete: deletes the file of the body's {"name", "base"} (workflow_file::delete_workflow) and
///   answers {"path"}; 400 for a built-in workflow, 404 for no such file, 409 when the file is not base, 500 for a
///   removal that failed. Each of the three workflow POSTs answers 400 for a body of another shape and 413 for one
///   over MAX_BODY_BYTES.
/// - POST /run?cwd=DIR: starts the run the JSON body asks for (start::RunRequest::parse), as a new run id, detached,
///   its agents over ACP (ProjectRuns::start), and waits for it (start::START_WAIT). 201 {"run"} once it has saved its
///   state.json; 422 {"error", "run"} when `run` exited without saving one, error ending with the last lines its log
///   holds; 202 {"run", "listed": false} after 30 seconds of neither. 400 for a body RunRequest::parse refuses and 413
///   as for /agent/input, both before the project is reached; 502 when it cannot be started.
/// - POST /resume?cwd=DIR&run=ID: resumes the desktop app's run ID (ProjectRuns::resume): ends its leftover agents,
///   starts its `resume` detached, and waits for it as POST /run waits for a run. 200 {"run"} once it has taken the run
///   up; 422 {"error", "run"} when `resume` exited without, error ending with its log's last lines; 202 {"run",
///   "listed": false} after 30 seconds of neither. The body is not read. 403 for a run id that is not a plain name,
///   404 for no such run, 409 for a run not the app's (a run in herdr resumes from the CLI), that a resume would not
///   take up or would find nothing left to do in (the listing's resumable false), or whose resume answered 202 has
///   neither taken it up nor exited yet; 502 for a project that cannot be reached, or a resume that cannot be started.
/// - POST /close?cwd=DIR: with the JSON body {"dry_run": true}, says what closing each run of the project that
///   `close --all` closes would do, changing nothing; with {"close": [{"run", "detail", "discarded"}, ...]}, the
///   "closed" runs of such a dry run's answer (an "outcome" may be kept on each, if it is "closed"), closes those runs
///   and no other, each only while closing it would still do what detail says and discard what discarded lists
///   (crate::cli::close::close_all says how closely).
///   Answers {"runs": [{"run", "outcome", "detail", "discarded"}, ...]}, a run for each the sweep looked at:
///   outcome "closed" (with a dry run: to be closed), "already closed", "skipped" (as is a run that changed since the
///   dry run) or "failed"; detail what was or would be done (`close`'s closed line or its dry run's), what close
///   recorded before, or why the run was skipped or failed; discarded the uncommitted changes, one line of git status
///   each, that went or would go with the run's worktree, a failed run's too. A run that fails does not stop the
///   others. 400 for a body of another shape and 413 as for /agent/input, both before the project is reached; 502 for
///   a project that cannot be reached, or with a dry run one whose runs cannot be read (a close reads each run in its
///   turn, and one it cannot read is "failed").
/// - POST /forget?cwd=DIR: with the JSON body {"dry_run": true}, says what `forget --all` would do with each run of
///   the project, changing nothing; with {"forget": ["RUN", ...]}, the "forgotten" runs of such a dry run's answer,
///   forgets those runs and no other, each only while it is still one forget may delete (crate::cli::forget::forget_all).
///   Answers {"runs": [{"run", "outcome", "detail"}, ...]}, a run for each the sweep looked at: outcome "forgotten"
///   (with a dry run: to be forgotten; its directory deleted, its metrics kept), "not closed", "waiting for prune"
///   (closed, but prune has yet to delete its branch), "skipped" (its state cannot be read, or a listed run is gone)
///   or "failed"; detail why, for "waiting for prune", "skipped" and "failed", else empty. A run that fails does not
///   stop the others. 400 for a body of another shape or a run id that is not a plain name, and 413 as for
///   /agent/input, both before the project is reached; 502 for a project whose runs cannot be read.
/// - POST /stop?cwd=DIR[&run=ID]: with the JSON body {"dry_run": true}, says which of the project's desktop app runs
///   are running, which "Stop all" would stop, changing nothing; with {"dry_run": false}, stops each of them through
///   its socket and waits for it to be released as interrupted (ProjectRuns::stop). With run, only run ID, as the
///   app's Stop of one run: 403 for a run id that is not a plain name, 404 for no such run, 409 for a run in herdr or
///   one whose state.json reads only in part, and {"runs": []} for one no longer running. A run in herdr is never
///   stopped. Answers {"runs": [{"run", "error"}, ...]}, in run id order, error null for a run stopped (with a dry
///   run: for every run), else why it could not be: its socket refused, or it still ran a minute after it was told.
///   A run that fails does not stop the others. 400 for a body of another shape and 413 as for /agent/input, both
///   before the project is reached; 502 for a project that cannot be reached or whose runs cannot be read.
/// - /close-choice: {"choice"}, what the app does with its running runs when its window closes (CloseChoice): "ask",
///   "keep" or "stop". 500 when it cannot be read.
/// - POST /close-choice: saves the JSON body's {"choice": "ask" | "keep" | "stop"} and answers {"choice"}; 400 for a
///   body of another shape and 413 as for /agent/input, 500 when it cannot be saved.
/// - /events: a text/event-stream of RunWatch's events, polled every SERVE_POLL, until the client goes or the server
///   stops. Each stream starts from nothing: it tells of every run again, then `listed` (RunWatch::poll). An HTTP/1.1
///   client gets it chunked, so that the end of the stream is the end of the response; an HTTP/1.0 client's ends when
///   the connection closes.
///
/// Every request is checked in this order: a Host header other than the server's own address, or an Origin other
/// than its own or one of its origins, gets 403 {"error"}; a CORS preflight (OPTIONS) that passes gets 204, allowing
/// GET and POST with an Authorization and a Content-Type header; a GET or POST then needs the server's token as an
/// `Authorization: Bearer` header or, for an EventSource, which cannot set one, as ?token=, compared in constant time;
/// else 401. 404 is an unknown endpoint, 400 a missing or malformed parameter, 502 a project that could not be read
/// or herdr failing, each with {"error"}; a POST of any other endpoint, and any other method, gets 501 with
/// {"error"} too, before any of these checks. A request with a byte beyond ASCII in its request line or a header is
/// not answered: tiny_http closes its connection. Nothing is logged.
pub struct RunServer {
    /// What its request threads share.
    shared: Arc<Shared>,
    /// tiny_http's server on the port, which the dispatcher takes requests from; None once the server has stopped, and
    /// while the dispatcher waits to start another.
    /// The dispatcher starts another on the same port when tiny_http's stops accepting connections, which it does
    /// at the first error accept gives (tiny_http 0.12's lib.rs, `Err(e) => ... break`), so that a passing EMFILE does
    /// not leave a server that answers nothing.
    listening: Arc<Mutex<Option<Arc<tiny_http::Server>>>>,
    /// The thread that hands each request a thread of its own; None once it has been joined.
    dispatcher: Option<JoinHandle<()>>,
}

/// What a RunServer's threads share: what HTTP needs, and the endpoints it answers by.
struct Shared {
    /// `http://127.0.0.1:<port>`.
    url: String,
    /// What every request must carry: 32 random bytes, base64url without padding, as secrets.token_urlsafe(32).
    token: String,
    /// The Host headers a request may carry: anything else came through a name that only resolves here, as a DNS
    /// rebinding page's does.
    hosts: [String; 2],
    /// The Origin headers it answers and allows by CORS: its own, and the origins it was started with.
    origins: Vec<String>,
    /// How often its event streams poll their projects.
    poll: Duration,
    /// What answers each request that passes the checks.
    endpoints: Endpoints,
}

/// serve's endpoints apart from HTTP: the answer to each request RunServer admits (Endpoints::answer), from the
/// projects it reaches, its setup and the configuration directory.
struct Endpoints {
    /// Raised when the server stops, which ends every event stream and stops every command a project's Host runs.
    stopping: Interrupt,
    /// How a request's project is reached (Connect).
    connect: Box<Connect>,
    /// By the directory a request names, as it spells it, the one project that every request for that directory
    /// shares: two spellings of one directory (`~/proj`, `/home/u/proj/`) map to the same.
    projects: Mutex<HashMap<String, Arc<ProjectRuns>>>,
    /// What /setup and /setup/checked answer from.
    setup: Setup,
    /// Where /workflows finds the workflow files.
    config: ConfigDir,
    /// How POST /run waits for the run it starts.
    start_wait: StartWait,
    /// The program POST /run and POST /resume start their runs by; None for serve's own (serve_program).
    run_program: Option<String>,
}

impl RunServer {
    /// Bind a free port of 127.0.0.1 and start answering on it, also requests from origins (the desktop app's webview,
    /// such as tauri://localhost), each project reached by connect, its setup checked and marked by setup, the
    /// workflows a run can be started with read from config. Its runs and resumes start by run_program, a program
    /// that takes the CLI's `run` and `resume` as serve's own does, which must outlive serve; None for serve's own.
    /// The desktop app gives its AppImage file while it runs from the AppImage's mount, which ends with the app,
    /// taking serve's program with it. Errors: no port can be bound, or no token made from the system's random
    /// bytes, or no thread started.
    pub fn start(
        origins: &[String],
        run_program: Option<String>,
        connect: Box<Connect>,
        setup: Setup,
        config: ConfigDir,
    ) -> io::Result<RunServer> {
        RunServer::start_polling(origins, run_program, connect, setup, config, SERVE_POLL, START_WAIT)
    }

    /// As start, the event streams polling every poll, and POST /run waiting as start_wait says.
    pub(crate) fn start_polling(
        origins: &[String],
        run_program: Option<String>,
        connect: Box<Connect>,
        setup: Setup,
        config: ConfigDir,
        poll: Duration,
        start_wait: StartWait,
    ) -> io::Result<RunServer> {
        let token = new_token()?;
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let url = format!("http://127.0.0.1:{port}");
        let mut all_origins = vec![url.clone(), format!("http://localhost:{port}")];
        all_origins.extend(origins.iter().cloned());
        let shared = Arc::new(Shared {
            url,
            token,
            hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
            origins: all_origins,
            poll,
            endpoints: Endpoints::new(connect, setup, config, start_wait, run_program),
        });
        let listening = Arc::new(Mutex::new(Some(Arc::new(on(&listener)?))));
        let (dispatched, to) = (Arc::clone(&listening), Arc::clone(&shared));
        let dispatcher = std::thread::Builder::new()
            .name("serve".to_string())
            .spawn(move || dispatch(&listener, &dispatched, &to))?;
        Ok(RunServer { shared, listening, dispatcher: Some(dispatcher) })
    }

    /// Where it answers: `http://127.0.0.1:<port>`.
    pub fn url(&self) -> &str {
        &self.shared.url
    }

    /// The token every request must carry.
    pub fn token(&self) -> &str {
        &self.shared.token
    }
}

/// Stops it: every event stream ends, no request is taken any more, and the commands it runs (its projects' Hosts',
/// its setup checks', an adapter's install's) and the sweeps under way (POST /close, /forget and /stop, each counted as
/// a command from its start to its end: Reached::sweep) are stopped, waited for up to STOP_COMMANDS_WAIT to be gone,
/// so that none outlives a serve that exits next; a request being answered meanwhile may fail with 502. A stop with no
/// command or sweep running does not wait.
impl Drop for RunServer {
    fn drop(&mut self) {
        self.shared.endpoints.stopping.raise();
        // Under the lock dispatch starts a server by, so that it starts none after this.
        if let Some(http) = lock(&self.listening).take() {
            http.unblock();
        }
        if let Some(dispatcher) = self.dispatcher.take() {
            // A dispatcher that panicked has nothing left to stop.
            let _ = dispatcher.join();
        }
        self.shared.endpoints.stopping.wait_for_commands(STOP_COMMANDS_WAIT);
    }
}

/// A tiny_http server accepting connections on listener, which it shares. Errors: listener cannot be shared.
fn on(listener: &std::net::TcpListener) -> io::Result<tiny_http::Server> {
    tiny_http::Server::from_listener(listener.try_clone()?, None)
        .map_err(|e| e.downcast::<io::Error>().map_or_else(io::Error::other, |e| *e))
}

/// Hand each request the server in listening takes a thread of its own, answering as the server shared says, until it
/// stops (its endpoints' stopping); when tiny_http's server stops accepting connections meanwhile, start another on
/// listener, 100 ms after the last one stopped or failed to start: a lasting EMFILE fails each new server's first
/// accept, which shows only as its recv failing at once, so without the pause the restarts would spin.
///
/// The old server is dropped (and listening emptied) before the pause, not after its successor starts. Dropping it
/// queues a connection on listener to wake its accept thread, which is expected to take it during the pause and end;
/// under a scheduling delay longer than the pause the successor could take it instead, leaving the old thread blocked.
/// Such a thread takes the next real connection into a queue nobody reads, and tiny_http answers it with an empty 500.
/// tiny_http's own accept error ends its thread, so this arises only when recv was ended by `unblock` while the thread
/// still accepts, which serve itself does only at the stop.
fn dispatch(listener: &std::net::TcpListener, listening: &Mutex<Option<Arc<tiny_http::Server>>>, shared: &Arc<Shared>) {
    loop {
        // None once RunServer's drop has taken it, at the stop.
        let Some(http) = lock(listening).clone() else { return };
        // recv fails once the server is unblocked, at its stop, or when tiny_http can accept no more connections.
        while let Ok(request) = http.recv() {
            let shared = Arc::clone(shared);
            // A request that gets no thread is dropped, which tiny_http answers with 500.
            let _ =
                std::thread::Builder::new().name("serve-request".to_string()).spawn(move || respond(&shared, request));
        }
        // Before the pause and the successor: see the doc comment.
        drop(lock(listening).take());
        drop(http);
        loop {
            // Ends at once at the stop, which the check below then sees.
            shared.endpoints.stopping.sleep(Duration::from_millis(100));
            // Under the lock RunServer's drop takes the server by, so that no server is started after the stop, and a
            // stop after this one finds the new server there to take. Relies on that Interrupt never being caught or
            // finally-run (Interrupt::catch and finally clear is_raised): what does so under serve, a sweep, runs
            // under an Interrupt of its own (Reached::sweep).
            let mut current = lock(listening);
            if shared.endpoints.stopping.is_raised() {
                return;
            }
            if let Ok(http) = on(listener) {
                *current = Some(Arc::new(http));
                break;
            }
        }
    }
}

/// The server in listening, its lock held; a poisoned lock only means a thread panicked while it held it.
fn lock(
    listening: &Mutex<Option<Arc<tiny_http::Server>>>,
) -> std::sync::MutexGuard<'_, Option<Arc<tiny_http::Server>>> {
    listening.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    /// Whether request came through another name than the server's address, or from a foreign origin.
    fn refused(&self, request: &Request) -> bool {
        let host_ok = header(request, "Host").is_some_and(|host| self.hosts.iter().any(|h| h == host));
        let origin_ok = header(request, "Origin").is_none_or(|origin| self.origins.iter().any(|o| o == origin));
        !(host_ok && origin_ok)
    }

    /// Whether the request carries the token, as its Authorization header or as query_token, the ?token= it gave
    /// (empty for none). Both are compared, each in constant time.
    fn has_token(&self, request: &Request, query_token: &str) -> bool {
        let authorization = header(request, "Authorization").unwrap_or("");
        let by_header = same_bytes(authorization.as_bytes(), format!("Bearer {}", self.token).as_bytes());
        let by_query = same_bytes(query_token.as_bytes(), self.token.as_bytes());
        by_header | by_query
    }
}

/// Every endpoint of a RunServer, as its doc comment lists them, each by its method and path (Route::of). A path
/// that is both a GET and a POST is two routes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Read(ProjectRead),
    /// The GET of /events, the project's stream, which names it by ?cwd= as the reads do.
    Events,
    // The GETs that reach no project: the setup checks check what one needs, and the adapters, the workflows and the
    // close choice are this machine's, where a run serve starts runs.
    Setup,
    SetupAdapters,
    SetupChecked,
    Workflows,
    Workflow,
    CloseChoice,
    // The POSTs.
    AgentInput,
    AgentAnswer,
    AgentMessage,
    AgentAttachment,
    MarkSetupChecked,
    SetupGate,
    SetupAdapter,
    Run,
    Resume,
    Close,
    Forget,
    Stop,
    SaveCloseChoice,
    WorkflowCheck,
    WorkflowSave,
    WorkflowDelete,
}

/// The GETs that read a project, each naming it by ?cwd= and answered by Endpoints::read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectRead {
    Runs,
    PrStates,
    Files,
    File,
    Changes,
    ChangesFile,
    Agent,
    AgentEvents,
    Gate,
}

impl Route {
    /// The endpoint a request of method at path asks for; None for any other method and path, as an unknown path or
    /// a method other than GET and POST (the method as sent: `get` is none).
    fn of(method: &str, path: &str) -> Option<Route> {
        Some(match (method, path) {
            ("GET", "/runs") => Route::Read(ProjectRead::Runs),
            ("GET", "/pr-states") => Route::Read(ProjectRead::PrStates),
            ("GET", "/files") => Route::Read(ProjectRead::Files),
            ("GET", "/file") => Route::Read(ProjectRead::File),
            ("GET", "/changes") => Route::Read(ProjectRead::Changes),
            ("GET", "/changes/file") => Route::Read(ProjectRead::ChangesFile),
            ("GET", "/agent") => Route::Read(ProjectRead::Agent),
            ("GET", "/agent/events") => Route::Read(ProjectRead::AgentEvents),
            ("GET", "/gate") => Route::Read(ProjectRead::Gate),
            ("GET", "/events") => Route::Events,
            ("GET", "/setup") => Route::Setup,
            ("GET", "/setup/adapters") => Route::SetupAdapters,
            ("GET", "/setup/checked") => Route::SetupChecked,
            ("GET", "/workflows") => Route::Workflows,
            ("GET", "/workflow") => Route::Workflow,
            ("GET", "/close-choice") => Route::CloseChoice,
            ("POST", "/agent/input") => Route::AgentInput,
            ("POST", "/agent/answer") => Route::AgentAnswer,
            ("POST", "/agent/message") => Route::AgentMessage,
            ("POST", "/agent/attachment") => Route::AgentAttachment,
            ("POST", "/setup/checked") => Route::MarkSetupChecked,
            ("POST", "/setup/gate") => Route::SetupGate,
            ("POST", "/setup/adapter") => Route::SetupAdapter,
            ("POST", "/run") => Route::Run,
            ("POST", "/resume") => Route::Resume,
            ("POST", "/close") => Route::Close,
            ("POST", "/forget") => Route::Forget,
            ("POST", "/stop") => Route::Stop,
            ("POST", "/close-choice") => Route::SaveCloseChoice,
            ("POST", "/workflow/check") => Route::WorkflowCheck,
            ("POST", "/workflow/save") => Route::WorkflowSave,
            ("POST", "/workflow/delete") => Route::WorkflowDelete,
            _ => return None,
        })
    }

    /// The most bytes of a POST's body this route reads; a longer one gets 413 (read_body).
    fn body_limit(self) -> usize {
        match self {
            Route::AgentAttachment => attachments::MAX_ATTACHMENT_BYTES,
            _ => MAX_BODY_BYTES,
        }
    }
}

/// What a request answered with JSON gets: its status and body.
type Answer = (u16, Value);

/// What Endpoints::answer gives a request.
enum Answered {
    /// Its status and JSON body, as for every endpoint but /events.
    Json(Answer),
    /// A stream of the project's events, which only HTTP can send (events).
    Events(Arc<ProjectRuns>),
}

/// Answer request, as RunServer's doc comment says: the checks of its Host, Origin and token and a CORS preflight
/// here, the answer by shared's endpoints, which see only a request that passed the checks.
fn respond(shared: &Shared, mut request: Request) {
    let (path, query) = target(request.url());
    let method = request.method().as_str().to_string();
    if method == "OPTIONS" {
        return preflight(shared, request);
    }
    let route = Route::of(&method, &path);
    if route.is_none() && method != "GET" {
        return send(request, unsupported(&method));
    }
    if let Some((code, body)) = refusal(shared, &request, &query) {
        return send_json(request, code, &body);
    }
    let Some(route) = route else {
        return send_json(request, 404, &error(&format!("no endpoint {path}")));
    };
    let body = if method == "POST" { read_body(&mut request, route.body_limit()) } else { Ok(vec![]) };
    match shared.endpoints.answer(route, &query, body) {
        Answered::Json((code, reply)) => send_json(request, code, &reply),
        Answered::Events(project) => {
            let cwd = query.get("cwd").map_or("", String::as_str);
            events(shared, request, &project, cwd)
        }
    }
}

/// The path of a request's target and its query's parameters, a parameter given twice taking its last value.
fn target(target: &str) -> (String, HashMap<String, String>) {
    // A target that starts with // is read with its leading slashes as one, never as a //host authority, so that
    // no answer can redirect a client to another host.
    let target =
        if target.starts_with("//") { format!("/{}", target.trim_start_matches('/')) } else { target.to_string() };
    let url = urlsplit(&target);
    (url.path, parse_qsl(&url.query).into_iter().collect())
}

/// The refusal of a request that fails the Host, Origin or token checks, query being its parameters; None when it
/// passes them.
fn refusal(shared: &Shared, request: &Request, query: &HashMap<String, String>) -> Option<Answer> {
    if shared.refused(request) {
        return Some((403, error("the Host or Origin header is not this server's")));
    }
    if !shared.has_token(request, query.get("token").map_or("", String::as_str)) {
        return Some((401, error("the token is missing or wrong")));
    }
    None
}

/// Answer a CORS preflight that passes the Host and Origin checks with 204, allowing GET and POST with an
/// Authorization and a Content-Type header. A browser sends no Authorization header with a preflight, so there is
/// no token to check.
fn preflight(shared: &Shared, request: Request) {
    if shared.refused(&request) {
        return send_json(request, 403, &error("the Host or Origin header is not this server's"));
    }
    let mut response = Response::empty(204);
    for (name, value) in allowed_origin(&request).into_iter().chain([
        ("Access-Control-Allow-Methods".to_string(), "GET, POST".to_string()),
        ("Access-Control-Allow-Headers".to_string(), "Authorization, Content-Type".to_string()),
    ]) {
        response = with_header(response, &name, &value);
    }
    send(request, response);
}

/// This machine's time, in seconds since the epoch; 0 for a clock set before it.
fn wall_clock() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// 400 naming the parameters of params that query lacks; None when it has them all.
fn missing(query: &HashMap<String, String>, params: &[&str]) -> Option<Answer> {
    let missing: Vec<&str> = params.iter().copied().filter(|p| !query.contains_key(*p)).collect();
    (!missing.is_empty()).then(|| (400, error(&format!("missing parameter {}", missing.join(", ")))))
}

/// The project directory query names, its cwd, once query holds every one of params, cwd among them. Errors: the 400
/// for those it lacks (missing), or for an empty cwd, which would name serve's own directory, a project nobody asked
/// for.
fn project_dir<'q>(query: &'q HashMap<String, String>, params: &[&str]) -> Result<&'q str, Answer> {
    if let Some(answer) = missing(query, params) {
        return Err(answer);
    }
    match query.get("cwd").map_or("", String::as_str) {
        "" => Err((400, error("parameter cwd is empty"))),
        cwd => Ok(cwd),
    }
}

/// The answer to a read of a run that failed with e.
fn read_failure(e: RunReadError) -> Answer {
    match e {
        RunReadError::Refused(why) => (403, error(&why)),
        RunReadError::Missing(why) => (404, error(&why)),
        RunReadError::Conflict(why) => (409, error(&why)),
        RunReadError::Failed(e) => (502, error(&e.0)),
    }
}

impl Endpoints {
    /// Endpoints that reach each project by connect, check and mark the setup by setup, read the workflows from
    /// config, and start runs by run_program as start_wait says (RunServer::start says what each is).
    fn new(
        connect: Box<Connect>,
        setup: Setup,
        config: ConfigDir,
        start_wait: StartWait,
        run_program: Option<String>,
    ) -> Endpoints {
        Endpoints {
            stopping: Interrupt::new(),
            connect,
            projects: Mutex::new(HashMap::new()),
            setup,
            config,
            start_wait,
            run_program,
        }
    }

    /// The answer to a request of route with the query's parameters, as RunServer's doc comment gives it, once the
    /// request passed the Host, Origin and token checks. body is the request's body as read (read_body), or the 400
    /// or 413 the read gave, which an endpoint that reads its body answers with; an empty one for a GET. An endpoint
    /// that reads its body checks it before its project is reached, so that a bad one is told so without a connect
    /// that may fail. Its side effects are the endpoint's: a project reached is kept for the next request.
    fn answer(&self, route: Route, query: &HashMap<String, String>, body: Result<Vec<u8>, Answer>) -> Answered {
        let param = |name: &str| query.get(name).map_or("", String::as_str);
        let (run, role) = (param("run"), param("role"));
        Answered::Json(match route {
            Route::Read(read) => self.read(read, query),
            Route::Events => match self.project_of(query, &["cwd"]) {
                Ok(project) => return Answered::Events(project),
                Err(answer) => answer,
            },
            Route::Setup => match project_dir(query, &["cwd"]) {
                Ok(cwd) => (200, self.setup.checks(cwd, &self.stopping)),
                Err(answer) => answer,
            },
            Route::SetupAdapters => (200, object([("adapters", self.setup.adapters())])),
            Route::SetupChecked => match self.setup.checked() {
                Ok(checked) => (200, object([("checked", Value::from(checked))])),
                Err(why) => (500, error(&why)),
            },
            Route::Workflows => match start::offered_workflows(&self.config) {
                Ok(workflows) => (200, workflows),
                Err(e) => (500, error(&e.0)),
            },
            Route::Workflow => workflows::read(&self.config, query),
            Route::CloseChoice => match CloseChoice::read(&self.config) {
                Ok(choice) => (200, object([("choice", Value::from(choice.name()))])),
                Err(why) => (500, error(&why)),
            },
            Route::AgentInput => self.input(query, run, role, body),
            Route::AgentAnswer | Route::AgentMessage => self.to_agent(route, query, run, role, body),
            Route::AgentAttachment => self.attach(query, run, role, body),
            Route::MarkSetupChecked => self.mark_checked(),
            Route::SetupGate => self.setup_gate(query),
            Route::SetupAdapter => self.setup_adapter(query),
            Route::Run => self.run(query, body),
            Route::Resume => self.resume(query),
            Route::Close => self.sweep(query, body, previewed_runs, |project, previewed, stopping| {
                let sweep = previewed.as_deref().map_or(Sweep::DryRun, Sweep::Given);
                project.close_all(sweep, stopping)
            }),
            Route::Forget => self.sweep(query, body, listed_runs, |project, listed, stopping| {
                let sweep = listed.as_deref().map_or(Sweep::DryRun, Sweep::Given);
                project.forget_all(sweep, stopping)
            }),
            Route::Stop => self.sweep(query, body, stop_dry_run, |project, dry_run, stopping| {
                project.stop(query.get("run").map(String::as_str), dry_run, stopping)
            }),
            Route::SaveCloseChoice => self.save_close_choice(body),
            Route::WorkflowCheck => body.map_or_else(|answer| answer, |body| workflows::check(&body)),
            Route::WorkflowSave => body.map_or_else(|answer| answer, |body| workflows::save(&self.config, &body)),
            Route::WorkflowDelete => body.map_or_else(|answer| answer, |body| workflows::delete(&self.config, &body)),
        })
    }

    /// The answer to the GET read of a project with the query's parameters, as RunServer's doc comment gives it, once
    /// the request passed the Host, Origin and token checks; answered as reading says when a parameter is missing, the
    /// project cannot be reached or the read fails. A project reached is kept for the next request.
    fn read(&self, read: ProjectRead, query: &HashMap<String, String>) -> Answer {
        let param = |name: &str| query.get(name).map_or("", String::as_str);
        let (run, name, role) = (param("run"), param("name"), param("role"));
        match read {
            ProjectRead::Runs => self.reading(query, &["cwd"], |project| {
                let records = project.records().map_err(RunReadError::from)?;
                let runs = Value::Array(records.iter().map(RunRecord::to_json).collect());
                Ok((200, object([("version", Value::from(RUN_RECORD_VERSION)), ("runs", runs)])))
            }),
            ProjectRead::PrStates => {
                self.reading(query, &["cwd"], |project| Ok((200, Value::Object(project.pr_states(wall_clock())?))))
            }
            ProjectRead::Files => self.reading(query, &["cwd", "run"], |project| {
                let files = project.files(run)?;
                Ok((200, object([("run", Value::from(run)), ("files", files)])))
            }),
            ProjectRead::File => self.reading(query, &["cwd", "run", "name"], |project| {
                let lines = match lines_asked(query.get("lines")) {
                    Ok(lines) => lines,
                    Err(answer) => return Ok(answer),
                };
                Ok(match project.read(run, name, lines)? {
                    Some(text) => (
                        200,
                        object([("run", Value::from(run)), ("name", Value::from(name)), ("text", Value::from(text))]),
                    ),
                    None => (404, error(&format!("no file {name} in run {run}"))),
                })
            }),
            ProjectRead::Changes => self.reading_change(query, &["cwd", "run", "source"], |project, source| {
                Ok((200, project.changes(run, source)?))
            }),
            ProjectRead::ChangesFile => {
                self.reading_change(query, &["cwd", "run", "source", "path"], |project, source| {
                    let path = param("path");
                    let Diff { text, cut } = project.change_diff(run, source, path)?;
                    let fields = [
                        ("run", Value::from(run)),
                        ("path", Value::from(path)),
                        ("text", Value::from(text)),
                        ("cut", Value::from(cut)),
                    ];
                    Ok((200, object(fields)))
                })
            }
            ProjectRead::Agent => self.reading(query, &["cwd", "run", "role"], |project| {
                let lines = match lines_asked(query.get("lines")) {
                    Ok(lines) => lines.unwrap_or(AGENT_LINES),
                    Err(answer) => return Ok(answer),
                };
                let text = project.agent_text(run, role, lines)?;
                Ok((200, object([("run", Value::from(run)), ("role", Value::from(role)), ("text", Value::from(text))])))
            }),
            ProjectRead::AgentEvents => self.reading(query, &["cwd", "run", "role"], |project| {
                let after = match query.get("after").map(|a| a.parse::<u64>()) {
                    Some(Err(_)) => return Ok((400, error("after must be a whole number"))),
                    after => after.and_then(Result::ok).unwrap_or(0),
                };
                let mut body = project.conversation(run, role, after)?;
                body.insert("run".into(), run.into());
                body.insert("role".into(), role.into());
                Ok((200, Value::Object(body)))
            }),
            ProjectRead::Gate => self.reading(query, &["cwd"], |project| {
                Ok((200, object([("problem", Value::from(project.gate_problem()?))])))
            }),
        }
    }

    /// The project in directory cwd, which may start with ~. Errors: it cannot be reached.
    fn project(&self, cwd: &str) -> Result<Arc<ProjectRuns>, OrchestratorError> {
        // One kept apart is looked for again each time, as it is its checkout's once its own runs are forgotten.
        if let Some(project) = self.lock_projects().get(cwd).filter(|p| !p.apart()) {
            return Ok(Arc::clone(project));
        }
        let reached = (self.connect)(cwd, &self.stopping)?;
        let project = Arc::new(ProjectRuns::new(reached, target_args(cwd)));
        // Every request for one directory, however it spells it and however many connected at once, gets the project
        // stored first, whose lock (ProjectRuns::forgetting) the directory's sweeps must share.
        let mut projects = self.lock_projects();
        let stored = projects.values().find(|p| p.cwd() == project.cwd());
        let project = Arc::clone(stored.unwrap_or(&project));
        projects.insert(cwd.to_string(), Arc::clone(&project));
        Ok(project)
    }

    fn lock_projects(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<ProjectRuns>>> {
        // A poisoned lock only means a thread panicked while it held it; the map is still whole.
        self.projects.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The project query names, once query holds every one of params, cwd among them. Errors: 400 naming the missing
    /// parameters, 502 for a project that cannot be reached.
    fn project_of(&self, query: &HashMap<String, String>, params: &[&str]) -> Result<Arc<ProjectRuns>, Answer> {
        self.project(project_dir(query, params)?).map_err(|e| (502, error(&e.0)))
    }

    /// The answer read gives from the project query names, once query holds every one of params, cwd among them; a
    /// failed read answered as read_failure says, and project_of's errors as answers.
    fn reading(
        &self,
        query: &HashMap<String, String>,
        params: &[&str],
        read: impl FnOnce(&ProjectRuns) -> Result<Answer, RunReadError>,
    ) -> Answer {
        match self.project_of(query, params) {
            Ok(project) => read(&project).unwrap_or_else(read_failure),
            Err(answer) => answer,
        }
    }

    /// The answer read gives, as reading's does, from the project query names and the change its ?source= picks,
    /// once query holds every one of params, cwd, run and source among them; 400 for a source that is no source
    /// (Source::of).
    fn reading_change(
        &self,
        query: &HashMap<String, String>,
        params: &[&str],
        read: impl FnOnce(&ProjectRuns, Source) -> Result<Answer, RunReadError>,
    ) -> Answer {
        self.reading(query, params, |project| match Source::of(query.get("source").map_or("", String::as_str)) {
            Ok(source) => read(project, source),
            Err(why) => Ok((400, error(&why))),
        })
    }

    /// The answer to a POST of /agent/input with the query's parameters, run and role among them, and body.
    fn input(&self, query: &HashMap<String, String>, run: &str, role: &str, body: Result<Vec<u8>, Answer>) -> Answer {
        let input = match body.and_then(|body| agent_input(&body)) {
            Ok(input) => input,
            Err(answer) => return answer,
        };
        self.reading(query, &["cwd", "run", "role"], |project| {
            project.type_into(run, role, &input)?;
            Ok((200, object([("run", Value::from(run)), ("role", Value::from(role))])))
        })
    }

    /// The answer to a POST of route, /agent/answer or /agent/message, with the query's parameters, run and role
    /// among them, and body: the body's answer or message sent to the run's socket as its command for the role
    /// (crate::acp::ask).
    fn to_agent(
        &self,
        route: Route,
        query: &HashMap<String, String>,
        run: &str,
        role: &str,
        body: Result<Vec<u8>, Answer>,
    ) -> Answer {
        let asked = match body.and_then(|body| agent_command(route, &body)) {
            Ok(asked) => asked,
            Err(answer) => return answer,
        };
        let command = self.project_of(query, &["cwd", "run", "role"]).and_then(|project| {
            let dir = project.acp_dir(run).map_err(read_failure)?;
            Ok((asked.command(project.cwd(), run, role)?, dir))
        });
        match command.map(|(command, dir)| acp::ask(&dir, &command)) {
            Ok(Ok(_)) => (200, object([("run", Value::from(run)), ("role", Value::from(role))])),
            Ok(Err(e)) => socket_failure(e),
            Err(answer) => answer,
        }
    }

    /// The answer to a POST of /agent/attachment with the query's parameters, run and role among them, and body: the
    /// body saved as the run's attachment, as RunServer's doc comment says.
    fn attach(&self, query: &HashMap<String, String>, run: &str, role: &str, body: Result<Vec<u8>, Answer>) -> Answer {
        let bytes = match body {
            Ok(bytes) if bytes.is_empty() => return (400, error("the body is empty: it must be the file's bytes")),
            Ok(bytes) => bytes,
            Err(answer) => return answer,
        };
        self.reading(query, &["cwd", "run", "role", "name"], |project| {
            let name = query.get("name").map_or("", String::as_str);
            let path = project.attach(run, role, name, &bytes)?;
            Ok((200, object([("path", Value::from(path)), ("bytes", Value::from(bytes.len()))])))
        })
    }

    /// The answer to a POST of /setup/checked, which needs no parameter, by writing the setup marker. It trusts the
    /// caller that every Required check passed rather than checking again, which would run the checks twice for one
    /// Close: the marker only keeps the dialog from opening by itself (Setup::checked), and "Check setup…" opens it
    /// whatever the marker says.
    fn mark_checked(&self) -> Answer {
        match self.setup.mark() {
            Ok(()) => (200, object([("checked", Value::from(true))])),
            Err(why) => (500, error(&why)),
        }
    }

    /// The answer to a POST of /setup/adapter with the query's parameters: an install of the adapter its agent names
    /// started.
    fn setup_adapter(&self, query: &HashMap<String, String>) -> Answer {
        let agent = query.get("agent").map_or("", String::as_str);
        match Adapter::named(agent) {
            None => (400, error(&format!("agent {agent:?} has no ACP adapter the app installs"))),
            Some(adapter) => match self.setup.install_adapter(adapter, &self.stopping) {
                Ok(()) => (202, object([("installing", Value::from(true))])),
                Err(why) => (500, error(&why)),
            },
        }
    }

    /// The answer to a POST of /setup/gate with the query's parameters: the project set up for the local quality
    /// gate.
    fn setup_gate(&self, query: &HashMap<String, String>) -> Answer {
        let set_up =
            self.project_of(query, &["cwd"]).and_then(|project| project.set_up_gate().map_err(|e| (502, error(&e.0))));
        match set_up {
            Ok(SetUpReport { files, notes }) => {
                let files = files
                    .into_iter()
                    .map(|f| object([("path", Value::from(f.path)), ("written", Value::from(f.written))]));
                (200, object([("files", Value::Array(files.collect())), ("notes", Value::from(notes))]))
            }
            Err(answer) => answer,
        }
    }

    /// The answer to a POST of /run with the query's parameters and body: the run its body asks for started, as
    /// RunServer's doc comment says.
    fn run(&self, query: &HashMap<String, String>, body: Result<Vec<u8>, Answer>) -> Answer {
        let parsed = body.and_then(|body| RunRequest::parse(&body).map_err(|why| (400, error(&why))));
        let run = match parsed {
            Ok(run) => run,
            Err(answer) => return answer,
        };
        match self.project_of(query, &["cwd"]) {
            Ok(project) => self.start_answer(&project, &run),
            Err(answer) => answer,
        }
    }

    /// The answer to a POST of one of the endpoints that sweep through the project's runs, /close, /forget and /stop,
    /// with the query's parameters and body: the body checked by asked (a 400 Answer for a bad one) before the project
    /// is reached, then {"runs": [...]}, each run as sweep gives it, or the error sweep gives answered as read_failure
    /// says, as 502 when the project's runs cannot be read. stopping, given to sweep, is raised when the server stops.
    ///
    /// serve sweeps in its own process, by the sweeps `close --all` and `forget --all` run (ProjectRuns), rather than
    /// by starting its program as `close --all`, as POST /run starts `run`: the sweep's outcomes come back as values,
    /// with no output format of the CLI's to keep for serve to parse, and a sweep needs no pane for a human to watch.
    fn sweep<Asked, Run: Serialize, Failure: Into<RunReadError>>(
        &self,
        query: &HashMap<String, String>,
        body: Result<Vec<u8>, Answer>,
        asked: fn(&[u8]) -> Result<Asked, Answer>,
        sweep: impl FnOnce(&ProjectRuns, Asked, &Interrupt) -> Result<Vec<Run>, Failure>,
    ) -> Answer {
        let asked = match body.and_then(|body| asked(&body)) {
            Ok(asked) => asked,
            Err(answer) => return answer,
        };
        let swept = self
            .project_of(query, &["cwd"])
            .and_then(|project| sweep(&project, asked, &self.stopping).map_err(|e| read_failure(e.into())));
        match swept {
            Ok(runs) => (200, serde_json::json!({ "runs": runs })),
            Err(answer) => answer,
        }
    }

    /// The answer to a POST of /close-choice, which needs no parameter, with body: the choice it names saved.
    fn save_close_choice(&self, body: Result<Vec<u8>, Answer>) -> Answer {
        let choice = body.and_then(|body| {
            sole_field(&body, "choice")
                .and_then(|choice| choice.as_str().and_then(CloseChoice::named))
                .ok_or_else(|| (400, error(r#"the body must be {"choice": "ask" | "keep" | "stop"}"#)))
        });
        match choice {
            Ok(choice) => match choice.save(&self.config) {
                Ok(()) => (200, object([("choice", Value::from(choice.name()))])),
                Err(why) => (500, error(&why)),
            },
            Err(answer) => answer,
        }
    }

    /// The answer to POST /run once its body is run and its project project: the run started, by run_program's
    /// program, as a new run id, and waited for.
    fn start_answer(&self, project: &ProjectRuns, run: &RunRequest) -> Answer {
        let program = match self.run_program() {
            Ok(path) => path,
            Err(why) => return (500, error(&why)),
        };
        let run_id = match crate::cli::new_run_id(wall_clock(), &crate::workflow::machine_zone()) {
            Ok(id) => id,
            Err(e) => return (500, error(&e.0)),
        };
        match project.start(run, &program, &run_id, self.start_wait, &self.stopping) {
            Ok(Started::Listed) => (201, object([("run", Value::from(run_id))])),
            Ok(Started::Unlisted) => (202, object([("run", Value::from(run_id)), ("listed", Value::from(false))])),
            Ok(Started::Exited(shown)) => {
                let why = format!("run {run_id} exited before it saved its state; {shown}");
                (422, object([("error", Value::from(why)), ("run", Value::from(run_id))]))
            }
            Err(e) => read_failure(e),
        }
    }

    /// The answer to a POST of /resume with the query's parameters: the run it names resumed, as RunServer's doc
    /// comment says.
    fn resume(&self, query: &HashMap<String, String>) -> Answer {
        let project = match self.project_of(query, &["cwd", "run"]) {
            Ok(project) => project,
            Err(answer) => return answer,
        };
        let run_id = query.get("run").map_or("", String::as_str);
        let program = match self.run_program() {
            Ok(path) => path,
            Err(why) => return (500, error(&why)),
        };
        let fields = |more: Option<(&str, Value)>| {
            let mut fields = crate::json::object([("run", Value::from(run_id))]);
            fields.extend(more.map(|(key, value)| (key.to_string(), value)));
            Value::Object(fields)
        };
        match project.resume(&program, run_id, self.start_wait, &self.stopping) {
            Ok(Started::Listed) => (200, fields(None)),
            Ok(Started::Unlisted) => (202, fields(Some(("listed", Value::from(false))))),
            Ok(Started::Exited(shown)) => {
                let why = format!("the resume of run {run_id} exited before it took the run up; {shown}");
                (422, fields(Some(("error", Value::from(why)))))
            }
            Err(e) => read_failure(e),
        }
    }

    /// The program a run, or its resume, is started by: the one it was given (RunServer::start) while it is there,
    /// else serve's own (serve_program). Errors: serve_program's.
    fn run_program(&self) -> Result<String, String> {
        // The app's AppImage file can be moved or deleted while the app runs, as an AppImage integrator moves it; the
        // app's mount still holds serve's program then, which beats starting no run at all.
        let given = self.run_program.as_ref().filter(|path| std::path::Path::new(path).exists());
        given.cloned().map_or_else(serve_program, Ok)
    }
}

/// The last lines /agent or /file is asked for by its ?lines=, given; None without one. Errors: 400 for one that is not
/// a whole number from 1 to MOST_LINES.
fn lines_asked(given: Option<&String>) -> Result<Option<u32>, Answer> {
    let Some(given) = given else { return Ok(None) };
    given
        .parse::<u32>()
        .ok()
        .filter(|n| (1..=MOST_LINES).contains(n))
        .map(Some)
        .ok_or_else(|| (400, error(&format!("lines must be a whole number from 1 to {MOST_LINES}"))))
}

/// What a POST of Route::AgentAnswer or Route::AgentMessage asks to send an agent, as its body gives it.
enum AgentCommand {
    /// The answer {"request": N, "option": "..."} to a permission request.
    Answer { request: Value, option: Value },
    /// The human's message: its text, and the paths of its attachments, as the client gave them.
    Message { text: String, attachments: Vec<String> },
}

impl AgentCommand {
    /// The run socket's command (crate::acp::ask) for this, to the agent of role, of run run of the project whose
    /// directory is project. Errors: attachments::message_text's, for a message's attachments.
    fn command(self, project: &str, run: &str, role: &str) -> Result<Value, Answer> {
        Ok(match self {
            AgentCommand::Answer { request, option } => {
                serde_json::json!({"answer": {"role": role, "request": request, "option": option}})
            }
            AgentCommand::Message { text, attachments } => {
                let text = attachments::message_text(project, run, &text, &attachments)?;
                serde_json::json!({"message": {"role": role, "text": text}})
            }
        })
    }
}

/// What the body of a POST of route, Route::AgentAnswer or Route::AgentMessage, asks to send an agent: {"request": N,
/// "option": "..."} for an answer, {"text": "...", "attachments": ["...", ...]} for a message, attachments optional
/// and the text blank only with some. Errors: 400 for a body of another shape.
fn agent_command(route: Route, body: &[u8]) -> Result<AgentCommand, Answer> {
    let fields = json_object(body);
    let field = |key: &str| fields.as_ref().and_then(|f| f.get(key)).cloned();
    if route == Route::AgentAnswer {
        let (Some(request), Some(option)) =
            (field("request").filter(Value::is_u64), field("option").filter(Value::is_string))
        else {
            return Err((400, error(r#"the body must be {"request": N, "option": "..."}"#)));
        };
        return Ok(AgentCommand::Answer { request, option });
    }
    // A body without attachments is refused in the words it was before they came, as a plain message's errors stay.
    let shape = || {
        let why = match field("attachments") {
            None => r#"the body must be {"text": "..."}, the text not blank"#,
            Some(_) => {
                r#"the body must be {"text": "...", "attachments": ["...", ...]}, the text not blank without attachments"#
            }
        };
        (400, error(why))
    };
    let text = field("text").and_then(|t| t.as_str().map(String::from)).ok_or_else(shape)?;
    let attachments = match field("attachments") {
        None => vec![],
        Some(Value::Array(paths)) => {
            paths.iter().map(|p| p.as_str().map(String::from)).collect::<Option<Vec<_>>>().ok_or_else(shape)?
        }
        Some(_) => return Err(shape()),
    };
    if text.trim().is_empty() && attachments.is_empty() {
        return Err(shape());
    }
    Ok(AgentCommand::Message { text, attachments })
}

/// The answer to a POST to an agent whose run's socket did not answer `ok`, as RunServer's doc comment gives it.
fn socket_failure(e: acp::SocketError) -> Answer {
    match e {
        acp::SocketError::Unreachable(why) => {
            (409, error(&format!("the run is not running, so it cannot be answered: {why}")))
        }
        acp::SocketError::Protocol { hello } => {
            let engine = hello.get("engine").and_then(Value::as_str).unwrap_or("another");
            (409, error(&format!("the run is from octoflow {engine}, another version, so it can only be read")))
        }
        acp::SocketError::Refused { code, message } => {
            let http_code = match code.as_str() {
                "no_agent" | "no_request" => 404,
                "already_answered" | "not_waiting" => 409,
                "too_long" => 413,
                "unwritten" => 502,
                _ => 400,
            };
            (http_code, object([("error", Value::from(message)), ("code", Value::from(code))]))
        }
    }
}

/// The runs a POST /close body asks to close, each as the dry run gave it (an Outcome::Closed); None for a dry run.
/// The shapes are RunServer's doc comment's. Errors: 400 for a body of another shape, or a run that is not a plain
/// name (runs::plain_name).
fn previewed_runs(body: &[u8]) -> Result<Option<Vec<RunClosed>>, Answer> {
    let shape = || {
        (
            400,
            error(
                r#"the body must be {"dry_run": true} or {"close": [{"run": "...", "detail": "...", "discarded": ["...", ...]}, ...]}"#,
            ),
        )
    };
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Body {
        DryRun(bool),
        Close(Vec<RunClosed>),
    }
    let previewed = |r: &RunClosed| matches!(r.outcome, Outcome::Closed { .. }) && plain_name(&r.run_id).is_ok();
    match serde_json::from_slice(body) {
        Ok(Body::DryRun(true)) => Ok(None),
        Ok(Body::Close(runs)) if runs.iter().all(previewed) => Ok(Some(runs)),
        _ => Err(shape()),
    }
}

/// The run ids a POST /forget body asks to forget; None for a dry run. The shapes are RunServer's doc comment's.
/// Errors: 400 for a body of another shape, or a run id that is not a plain name (runs::plain_name).
fn listed_runs(body: &[u8]) -> Result<Option<Vec<String>>, Answer> {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Body {
        DryRun(bool),
        Forget(Vec<String>),
    }
    match serde_json::from_slice(body) {
        Ok(Body::DryRun(true)) => Ok(None),
        Ok(Body::Forget(runs)) if runs.iter().all(|id| plain_name(id).is_ok()) => Ok(Some(runs)),
        _ => Err((400, error(r#"the body must be {"dry_run": true} or {"forget": ["...", ...]}"#))),
    }
}

/// Whether a POST /stop body asks for a dry run. Errors: 400 for a body of another shape.
fn stop_dry_run(body: &[u8]) -> Result<bool, Answer> {
    sole_field(body, "dry_run")
        .and_then(|dry_run| dry_run.as_bool())
        .ok_or_else(|| (400, error(r#"the body must be {"dry_run": true} or {"dry_run": false}"#)))
}

/// The value of key in body when body is a JSON object with that one key; None otherwise.
fn sole_field(body: &[u8], key: &str) -> Option<Value> {
    json_object(body).filter(|fields| fields.len() == 1)?.remove(key)
}

/// The fields of body, when it is a JSON object in UTF-8, as every POST's body is; None otherwise.
fn json_object(body: &[u8]) -> Option<serde_json::Map<String, Value>> {
    match serde_json::from_slice::<Value>(body).ok()? {
        Value::Object(fields) => Some(fields),
        _ => None,
    }
}

/// The path of serve's own program, which POST /run and POST /resume start their runs by unless serve was given
/// another (Endpoints::run_program). Errors: as own_program's.
fn serve_program() -> Result<String, String> {
    own_program("serve's")
}

/// The path of the program this process runs, where a child can start it (live_program). whose is the program's
/// owner as an error names it, such as "serve's". Errors: it cannot be told, or is not UTF-8.
pub(crate) fn own_program(whose: &str) -> Result<String, String> {
    let path = std::env::current_exe().map_err(|e| format!("cannot tell {whose} program: {}", os_error(&e, None)))?;
    let path = path.into_os_string().into_string().map_err(|p| format!("{whose} program {p:?} is not UTF-8"))?;
    Ok(live_program(path, |p| std::path::Path::new(p).exists()))
}

/// The program at path, as current_exe names it, where a run can start it: Linux's /proc/self/exe names a program
/// replaced while it runs, as a build or an upgrade replaces serve's, as `<path> (deleted)`, and the program now at
/// path, by exists, is the one to start. As it is otherwise.
fn live_program(path: String, exists: impl Fn(&str) -> bool) -> String {
    match path.strip_suffix(" (deleted)") {
        Some(replaced) if exists(replaced) => replaced.to_string(),
        _ => path,
    }
}

/// request's body, of at most limit bytes (Route::body_limit). Errors: 413 for a longer one, 400 for one that cannot
/// be read.
fn read_body(request: &mut Request, limit: usize) -> Result<Vec<u8>, Answer> {
    let mut body = Vec::new();
    if let Err(e) = request.as_reader().take(limit as u64 + 1).read_to_end(&mut body) {
        return Err((400, error(&format!("cannot read the body: {}", os_error(&e, None)))));
    }
    within_bounds(body, limit)
}

/// body, as read_body passes it on for a limit of limit bytes. Errors: 413 for a longer one.
fn within_bounds(body: Vec<u8>, limit: usize) -> Result<Vec<u8>, Answer> {
    if body.len() > limit {
        return Err((413, error(&format!("the body is over {limit} bytes"))));
    }
    Ok(body)
}

/// The input a POST /agent/input body asks to type, as RunServer's doc comment gives its shapes. Errors: 400 for a
/// body of another shape.
fn agent_input(body: &[u8]) -> Result<AgentInput, Answer> {
    let shape = || (400, error(r#"the body must be {"text": "..."} or {"keys": ["...", ...]}"#));
    let fields = json_object(body).filter(|o| o.len() == 1).ok_or_else(shape)?;
    if let Some(text) = fields.get("text").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        return Ok(AgentInput::Text(text.to_string()));
    }
    let keys = fields.get("keys").and_then(Value::as_array).filter(|keys| !keys.is_empty()).ok_or_else(shape)?;
    let keys: Option<Vec<String>> =
        keys.iter().map(|k| k.as_str().filter(|k| !k.is_empty()).map(String::from)).collect();
    keys.map(AgentInput::Keys).ok_or_else(shape)
}

/// Stream project's events to request's client until it goes, the server stops, or cwd, the directory the client named
/// the project by, is in another project (ProjectRuns::apart), which an EventSource then gets by connecting again: a
/// poll's events, or a comment when nothing changed, so that a client that went away fails the write and ends the stream.
fn events(shared: &Shared, request: Request, project: &ProjectRuns, cwd: &str) {
    let chunked = *request.http_version() >= (1, 1);
    let head = event_stream_head(&request, chunked);
    let mut out = request.into_writer();
    if out.write_all(head.as_bytes()).and_then(|()| out.flush()).is_err() {
        return;
    }
    let mut watch = RunWatch::new(project);
    // One that cannot be told is a problem poll tells of.
    let moved = || project.apart() && shared.endpoints.project(cwd).is_ok_and(|now| now.cwd() != project.cwd());
    while !shared.endpoints.stopping.is_raised() && !moved() {
        let events = watch.poll();
        // A poll the stop cut short reports the commands it stopped, which is no problem of the project's.
        if shared.endpoints.stopping.is_raised() {
            break;
        }
        let text: String =
            if events.is_empty() { ":\n\n".to_string() } else { events.iter().map(Event::sse).collect() };
        let part = if chunked { format!("{:X}\r\n{text}\r\n", text.len()) } else { text };
        if out.write_all(part.as_bytes()).and_then(|()| out.flush()).is_err() {
            return;
        }
        shared.endpoints.stopping.sleep(shared.poll);
    }
    if chunked {
        // The client may have gone meanwhile; there is no one to tell.
        let _ = out.write_all(b"0\r\n\r\n").and_then(|()| out.flush());
    }
}

/// The status line and headers, through the blank line that ends them, that open an event stream answering request:
/// HTTP/1.1 with chunked transfer encoding when chunked, else HTTP/1.0 with none, allowing request's origin.
fn event_stream_head(request: &Request, chunked: bool) -> String {
    let version = if chunked { "1.1" } else { "1.0" };
    let mut head = format!("HTTP/{version} 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\n");
    for (name, value) in allowed_origin(request) {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if chunked {
        head.push_str("Transfer-Encoding: chunked\r\n");
    }
    head.push_str("\r\n");
    head
}

/// The CORS headers that allow request's Origin, when it has one that is not empty: only after the Host and Origin
/// checks, so an Origin here is one the server answers.
fn allowed_origin(request: &Request) -> Vec<(String, String)> {
    match header(request, "Origin").filter(|o| !o.is_empty()) {
        Some(origin) => vec![
            ("Access-Control-Allow-Origin".to_string(), origin.to_string()),
            ("Vary".to_string(), "Origin".to_string()),
        ],
        None => vec![],
    }
}

/// Answer request with code and body as compact JSON, allowing its origin unless code is 403, and
/// naming the Bearer scheme with a 401.
fn send_json(request: Request, code: u16, body: &Value) {
    let mut response =
        with_header(Response::from_data(body.to_string()).with_status_code(code), "Content-Type", "application/json");
    if code != 403 {
        for (name, value) in allowed_origin(&request) {
            response = with_header(response, &name, &value);
        }
    }
    if code == 401 {
        response = with_header(response, "WWW-Authenticate", "Bearer");
    }
    send(request, response);
}

/// The 501 a request of method gets: {"error"} naming the method. It allows no origin, as no Host or Origin check came
/// before it.
fn unsupported(method: &str) -> Response<io::Cursor<Vec<u8>>> {
    let body = error(&format!("unsupported method {method:?}")).to_string();
    with_header(Response::from_data(body).with_status_code(501), "Content-Type", "application/json")
}

/// Answer request with response; a client that has gone is not told.
fn send<R: Read>(request: Request, response: Response<R>) {
    let _ = request.respond(response);
}

/// response with the header added; as it was, for a value tiny_http cannot send, which no value here is: each is a
/// constant or a header tiny_http read, all ASCII.
fn with_header<R: Read>(response: Response<R>, name: &str, value: &str) -> Response<R> {
    match Header::from_bytes(name.as_bytes(), value.as_bytes()) {
        Ok(header) => response.with_header(header),
        Err(()) => response,
    }
}

/// The value of request's first header of that name, in any case; None without one.
fn header<'r>(request: &'r Request, name: &'static str) -> Option<&'r str> {
    request.headers().iter().find(|h| h.field.equiv(name)).map(|h| h.value.as_str())
}

fn object<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Object(crate::json::object(pairs))
}

fn error(message: &str) -> Value {
    object([("error", Value::from(message))])
}

/// The --cwd flag a request's cwd stands for, left out when empty.
fn target_args(cwd: &str) -> Vec<String> {
    let cwd = (!cwd.is_empty()).then(|| cwd.to_string());
    crate::cli::Target { machine: None, cwd, acp: false }.flags()
}

/// Whether given and expected are the same bytes, in a time that depends on their lengths alone and not on where
/// they first differ, as secrets.compare_digest compares them: given is read to its end whatever it holds.
fn same_bytes(given: &[u8], expected: &[u8]) -> bool {
    let mut differ = given.len() ^ expected.len();
    for (i, &b) in given.iter().enumerate() {
        // black_box: so the compiler cannot end the loop at the first difference.
        differ = std::hint::black_box(differ | usize::from(b ^ expected.get(i).copied().unwrap_or(0)));
    }
    differ == 0
}

/// A new token: 32 bytes from the system's random source, in base64url without padding, as
/// secrets.token_urlsafe(32) makes it. Errors: /dev/urandom cannot be read.
fn new_token() -> io::Result<String> {
    let bytes: [u8; 32] = crate::env::random_bytes()?;
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut token = String::with_capacity(43);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        // A chunk of k bytes makes k + 1 characters.
        for i in 0..=chunk.len() {
            token.push(char::from(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize]));
        }
    }
    Ok(token)
}

#[cfg(test)]
mod tests;
