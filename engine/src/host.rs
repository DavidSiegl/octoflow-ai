//! The machine the agents run on: its files, its clock and its git checkout, locally or
//! over `ssh -o BatchMode=yes`, and gh and gitleaks run there.
//!
//! [`Host`] is a trait so that the engine's tests can stand a fake in for the machine. Every operation is a provided
//! method built on two primitives, [`Host::exec`], which runs one command, and [`Host::ssh_target`]: [`ProcessHost`]
//! implements only those, and a fake overrides what it plays in memory, as `FakeHost` (host/fake.rs) plays git one
//! command at a time through [`Host::git_run`], so that Host's own git steps run on it.

use indexmap::IndexMap;

use crate::constants::{CONSOLE_TAIL_LINES, NETWORK_TIMEOUT, PROJECT_DIR, PROOF_COPIES_DIR, REMOTE, RUNS_DIR};
use crate::error::{path_text, OrchestratorError};
use crate::git_names::{is_branch_name, is_commit_id};
use crate::harness::{harness, SessionLog};
use crate::json::ValueExt;
use crate::origin_failure::{ORIGIN_LOOKUP_FAILED, ORIGIN_SILENT};
use crate::origin_urls::OriginUrls;
use crate::paths::file_name;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};

mod origin_urls;
mod process;
mod published;
mod saved_runs;
mod scan;

pub(crate) use origin_urls::hiding_logins;
#[cfg(test)]
pub(crate) use origin_urls::SUBMODULES_CHECKED_OUT;
use origin_urls::{hiding_logins_of, read_origin_urls, worktree_push_setting};
pub use process::ProcessHost;
pub(crate) use process::{
    kill_group, own_group, run_process, spawn_detached, start_time, unblock_signals, Detached, ProcessError,
    INTERRUPT_GRACE_MS,
};
pub use published::Published;
pub use saved_runs::RunScope;
pub(crate) use saved_runs::{run_dirs_not_utf8_in, run_states_in};
pub use scan::{LeaksFound, Scanned, GATE_SCANS, PUSH_SCANS};

use crate::quality::Leak;
use crate::state::SavedRun;
use crate::timestamp::epoch_seconds;

#[cfg(test)]
pub(crate) mod fake;

/// How long a command may take when its caller names no other time, in seconds.
pub const DEFAULT_TIMEOUT: u64 = 60;
/// How many paths Host::restore deletes with one command, each of which has DEFAULT_TIMEOUT: few enough that a heavily
/// loaded machine, on which one `rm` of 5000 ran past that, deletes them well within it.
const DELETE_BATCH: usize = 500;
/// The status the scripts of read, read_inside and session_log exit with when the file they read is not there, and
/// those of resolve_dir and saved_runs::run_dir_resolved when the directory is not.
pub const MISSING_FILE_STATUS: i32 = 3;
/// The status why_not_entered's sh exits with when something that is no directory is at the path.
const NOT_A_DIRECTORY_STATUS: i32 = 4;
/// gh's exit status when it is not logged in, and sh's when gh is not installed: no gh call can succeed then.
pub const GH_UNUSABLE_STATUS: [i32; 2] = [4, 127];
/// git's exit status for an option it does not know, as merge-tree --write-tree before git 2.38.
const GIT_USAGE_STATUS: i32 = 129;
/// Runs a command in a directory: gh, which finds the repository from its working directory and has no -C, and
/// gitleaks, which reads an `[extend] path` from its working directory. Run as `sh -c IN_DIR _ DIR COMMAND...`, the
/// words command_text looks for to leave it out of an error.
pub const IN_DIR: &str = "cd -- \"$1\" && shift && exec \"$@\"";
/// Runs `git -C "$1"` with the rest of its arguments, a command that reads origin (a fetch, an `ls-remote`), under
/// limits git and ssh enforce themselves, so that a try that stalls ends, well before NETWORK_TIMEOUT, in an error
/// that origin_unreachable takes for an outage: over HTTPS, under 1000 bytes a second for 60 s; over SSH, no
/// connection after 30 s, or a server silent through 4 keep-alives 15 s apart.
///
/// What the user's own configuration sets is kept: git's http.lowSpeedLimit and http.lowSpeedTime, each on its own,
/// which the GIT_HTTP_LOW_SPEED_* variables outrank in any case; an ssh of their own (GIT_SSH_COMMAND, GIT_SSH,
/// core.sshCommand or ssh.variant), which is run as they set it, without either limit; and ssh's ConnectTimeout and
/// ServerAliveInterval for origin's host, as `ssh -G` resolves them from git's own arguments.
pub const ORIGIN_READ: &str = r#"c=$1; shift
git -C "$c" config http.lowSpeedLimit >/dev/null 2>&1 || set -- -c http.lowSpeedLimit=1000 "$@"
git -C "$c" config http.lowSpeedTime >/dev/null 2>&1 || set -- -c http.lowSpeedTime=60 "$@"
if [ -z "${GIT_SSH_COMMAND-}${GIT_SSH-}" ] && ! git -C "$c" config core.sshCommand >/dev/null 2>&1 &&
  ! git -C "$c" config ssh.variant >/dev/null 2>&1; then
  GIT_SSH_COMMAND='o=$(ssh -G "$@" 2>/dev/null); t=
printf "%s\n" "$o" | grep -qx "connecttimeout none" && t="-o ConnectTimeout=30"
printf "%s\n" "$o" | grep -qx "serveraliveinterval 0" && t="$t -o ServerAliveInterval=15 -o ServerAliveCountMax=4"
exec ssh $t'
  GIT_SSH_VARIANT=ssh
  export GIT_SSH_COMMAND GIT_SSH_VARIANT
fi
exec git -C "$c" "$@""#;
/// Prints the JSON gh gives for the repository a git remote at the URL on stdin is, run in an empty repository whose
/// only remote that is: in a project's checkout gh answers for any of its remotes on GitHub, and an argument in place of
/// a remote would lose the host aliases of ssh's configuration, which gh resolves in a remote's URL alone.
///
/// The URL may hold a credential, so it comes by stdin and reaches git in the environment, after any configuration
/// already there, and is never in a command's arguments, which every user of the machine can read. The repository is
/// not bare, since git refuses to work in a bare one it was not pointed at where safe.bareRepository is explicit.
const REMOTE_REPOSITORY: &str = r#"IFS= read -r url; n=${GIT_CONFIG_COUNT:-0}
export "GIT_CONFIG_KEY_$n=remote.origin.url" "GIT_CONFIG_VALUE_$n=$url" "GIT_CONFIG_COUNT=$((n + 1))"
d=$(mktemp -d) || exit 1
trap 'rm -rf -- "$d"' EXIT
trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
git init --quiet "$d" && cd -- "$d" && gh repo view --json url"#;
/// What gh says when it has its answer about REMOTE_REPOSITORY's remote and the answer is that there is no repository:
/// the remote's URL names no host gh knows, or no repository gh's login can see there.
const NO_REPOSITORY: [&str; 2] = ["none of the git remotes configured", "Could not resolve to a Repository"];
/// sh, run once `cd` into the directory at $p has failed: exits with MISSING_FILE_STATUS when nothing is there, with
/// NOT_A_DIRECTORY_STATUS when it is no directory, and with 1 when the directory cannot be entered or whether it is
/// there cannot be told. A path that cannot be looked up fails [ -e ] as one that is not there does. It is missing only
/// when its nearest part that is there may be searched; a link on the way that leads nowhere is followed to its target,
/// which is judged so too, and links that loop, more than the 40 Linux follows, lead to nothing. A relative path's last
/// part is `.`, its own dirname, which fails [ -e ] too when the working directory may not be searched. On one line, as
/// some login shells, which over SSH read it quoted, take no newline in quotes.
fn why_not_entered() -> String {
    format!(
        "[ -d \"$p\" ] && exit 1; [ -e \"$p\" ] && exit {NOT_A_DIRECTORY_STATUS}; \
         n=0; until [ -e \"$p\" ]; do up=$(dirname -- \"$p\") || exit 1; \
         if [ -L \"$p\" ]; then n=$((n + 1)); [ \"$n\" -le 40 ] || exit {MISSING_FILE_STATUS}; \
         t=$(readlink -- \"$p\") || exit 1; case $t in /*) p=$t;; *) p=$up/$t;; esac; continue; fi; \
         [ \"$up\" = \"$p\" ] && exit 1; p=$up; done; \
         [ -d \"$p\" ] && [ ! -x \"$p\" ] && exit 1; exit {MISSING_FILE_STATUS}"
    )
}

/// The most bytes a line-bounded read (print_unless_gone with lines) prints, so that a log of long lines crosses SSH
/// as no more than this: of its last lines, the whole ones among the file's last this many bytes; or, when the last
/// line alone is longer, that line's last this many bytes.
pub(crate) const TAIL_MAX_BYTES: usize = 1 << 20;

/// sh printing the file at path, a shell parameter such as `$1`: whole for lines None, else only its last lines
/// lines, as `tail -n` counts them, cut to TAIL_MAX_BYTES as that says, so the text starts at a line unless the last
/// line alone passes the cap, when it may start inside a character. A print that fails on a file no longer there,
/// removed since the script tested it, exits MISSING_FILE_STATUS, as a file never there does; one that fails on a file
/// still there exits 1. It uses the shell variables `w` and `failed`, file descriptor 3 and the EXIT, HUP, INT and
/// TERM traps.
fn print_unless_gone(path: &str, lines: Option<u32>) -> String {
    let unless_gone = format!("{{ [ -f \"{path}\" ] && exit 1; exit {MISSING_FILE_STATUS}; }}");
    let Some(n) = lines else { return format!("cat -- \"{path}\" || {unless_gone}") };
    // w holds the window: the last TAIL_MAX_BYTES + 1 bytes of the lines with a "\n" put before them, which stands
    // for the line end before the first of them and is in the window only when the lines fit the cap. sh has no
    // pipefail, so tail -n's status comes out of the pipeline as text on fd 3, captured in failed.
    //
    // `tail -n +2` of the window drops the "\n" put before the lines, or what is left of the line the cut fell inside,
    // or the line end just before a cut at a line's start. It prints nothing when no whole line is left (the last
    // line alone passes the cap, or the file is empty); `tail -c +2` then drops only the window's first byte.
    //
    // sh runs an EXIT trap when it exits, not when a signal kills it, so HUP, INT and TERM are trapped to exit as the
    // signal would, 128 plus its number, and the EXIT trap removes the window on the way out (review 540, Round 3).
    // That covers an Interrupt's SIGINT to the command's process group (stop_group in host/process.rs), unless the
    // shell started with SIGINT ignored, and a HUP or TERM from outside the engine. It does not cover a timeout, whose
    // SIGKILL (abandon in host/process.rs) cannot be trapped and leaves the window in TMPDIR, nor a read over SSH,
    // where the signals reach the local ssh, not this shell.
    let window = TAIL_MAX_BYTES + 1;
    format!(
        "w=$(mktemp) || exit 1; trap 'rm -f -- \"$w\"' EXIT; \
         trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM; \
         failed=$({{ {{ printf '\\n'; tail -n {n} -- \"{path}\" || echo $? >&3; }} | tail -c {window} >\"$w\"; }} 3>&1) \
         || exit 1; [ -z \"$failed\" ] || {unless_gone}; \
         if [ \"$(tail -n +2 -- \"$w\" | wc -c)\" -gt 0 ]; then tail -n +2 -- \"$w\"; else tail -c +2 -- \"$w\"; fi"
    )
}

/// What one command printed, and how it ended, as [`Host::exec`] gives it: its output as the bytes it wrote.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exec {
    /// The command as an error about it names it (command_text), over SSH followed by ` on ` and the target.
    pub command: String,
    /// Its exit status, or minus the number of the signal that ended it.
    pub status: i32,
    /// What the command wrote to its standard output; over SSH, the remote command's, which ssh passes on.
    pub stdout: Vec<u8>,
    /// What it wrote to its standard error; over SSH, the remote command's and ssh's own, such as why it could not
    /// connect.
    pub stderr: Vec<u8>,
}

/// A command's exit status and output, as [`Host::run`] decodes it: `Completed` for text, `Completed<Vec<u8>>` for
/// output kept verbatim ([`Host::run_verbatim`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completed<T = String> {
    /// The exit status, or minus the number of the signal that ended it.
    pub status: i32,
    /// What it wrote to its standard output, as Exec::stdout says.
    pub stdout: T,
    /// What it wrote to its standard error, as Exec::stderr says. For a verbatim run, decoded with each byte that is
    /// not UTF-8 replaced, as it is only ever shown.
    pub stderr: String,
}

impl Completed {
    /// A command that exited with status, having printed stdout and stderr: what a fake answers a command with.
    pub fn new(status: i32, stdout: &str, stderr: &str) -> Completed {
        Completed { status, stdout: stdout.to_string(), stderr: stderr.to_string() }
    }
}

/// What [`Host::merge_upstream`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpstreamMerge {
    /// The files that conflict, the merge aborted; empty for a merge made or one not needed.
    pub conflicts: Vec<String>,
    /// The commit of origin's branch the merge commit merged in; None when nothing was merged, HEAD holding it
    /// already, or the merge conflicted.
    pub merged: Option<String>,
}

/// A file a change touches, as [`Host::changed_line_counts`] gives it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChangedFile {
    /// Its path at the base: path, unless git paired the file with another as a rename.
    pub base_path: String,
    /// Its path in the change; for a file the change adds or deletes, the side without it has no file there.
    pub path: String,
    /// Lines added; 0 for a binary file.
    pub added: u64,
    /// Lines removed; 0 for a binary file.
    pub removed: u64,
    /// True when git counts no lines of it, as for a file it takes for binary (`-` in `--numstat`).
    pub binary: bool,
}

/// What [`Host::restore_tree`] changed in a working tree, and the way back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PutBack {
    /// The files it wrote or deleted, by absolute path.
    pub paths: Vec<String>,
    /// One line of sh that makes those files again what restore_tree found them, from any directory, all but the
    /// files of a nested repository it removed, which comes back an empty directory. It reads a tree object that no
    /// ref holds, so it works only until git gc prunes it, after two weeks by default (`gc.pruneExpire`).
    pub undo: String,
}

impl PutBack {
    /// What restore_tree changed in the repository whose top level is top, an absolute path: paths, relative to top,
    /// the files it put back; found, a tree object of the working tree as restore_tree found it; absent, paths relative
    /// to top that held no file in found, any of the repository's, not only of paths.
    pub fn new(top: &str, found: &str, paths: &[String], absent: &HashSet<String>) -> PutBack {
        let abs = |p: &String| format!("{top}/{p}");
        let mut steps = vec![];
        // Deleted first, as Host::restore does: a file absent then may be a directory now that found holds as a file.
        let gone: Vec<String> = paths.iter().filter(|p| absent.contains(*p)).map(abs).collect();
        if !gone.is_empty() {
            steps.push(format!("rm -f -- {}", shlex_join(&gone)));
        }
        let held: Vec<&str> = paths.iter().filter(|p| !absent.contains(*p)).map(String::as_str).collect();
        if !held.is_empty() {
            let source = format!("--source={found}");
            let mut argv = vec!["git", "--literal-pathspecs", "-C", top, "restore", &source, "--"];
            argv.extend(held);
            steps.push(shlex_join(&argv));
        }
        PutBack { paths: paths.iter().map(abs).collect(), undo: steps.join(" && ") }
    }
}

/// Why [`Host::restore_tree`] failed, with what it had changed by then.
#[derive(Debug)]
pub struct RestoreError {
    /// What it put back before it failed, each pass's PutBack in turn; the last may be of a pass that failed partway,
    /// its paths then the files it was putting back, and its undo right for each of them, put back or not.
    pub put_back: Vec<PutBack>,
    /// What failed.
    pub cause: OrchestratorError,
}

/// A file in a run directory, as [`Host::run_files`] lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunFile {
    /// The run directory's path, a slash and the file's name.
    pub path: String,
    /// When it was last modified, in seconds since the epoch by its host's clock.
    pub mtime: i64,
    /// Its length in bytes when it was listed.
    pub size: u64,
}

/// A run directory's file as [`Host::read_inside`] reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunFileText {
    /// The file's bytes, as it holds them: line ends kept, and bytes that are not UTF-8 too, so that each reader decides
    /// how to decode them.
    Text(Vec<u8>),
    /// There is no such file, or no such run directory.
    Missing,
    /// The file, or the run directory, leads out of where it must stay; nothing was read.
    Outside,
}

/// A pull request as [`Host::pull_request`] reads it from gh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequest {
    /// OPEN, CLOSED or MERGED.
    pub state: String,
    /// The commit its head branch is at: 40 to 64 lowercase hex digits.
    pub head_ref_oid: String,
    /// When it was closed or merged, as GitHub writes the time; None while it is open.
    pub closed_at: Option<String>,
}

/// A pull request as [`Host::pull_request_merge`] reads it from gh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestMerge {
    /// OPEN, CLOSED or MERGED.
    pub state: String,
    /// Whether it is a draft, which cannot be merged until it is marked ready.
    pub is_draft: bool,
    /// MERGEABLE, CONFLICTING, or UNKNOWN while GitHub has not computed it.
    pub mergeable: String,
    /// Its description, as Markdown.
    pub body: String,
}

/// A pull request as [`Host::pull_request_state`] reads it from gh.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullRequestState {
    /// OPEN, CLOSED or MERGED.
    pub state: String,
    /// Whether it is a draft, which only an open one can be.
    pub is_draft: bool,
}

/// A pull request as [`Host::watched_pr`] reads it: how far it is on its way to merged, and the checks that judge it
/// there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchedPr {
    /// Open. conflicting: Some once GitHub found that it does not merge cleanly into its base, with the files that
    /// conflict as git merge-tree finds them from origin's branches, sorted; empty when they cannot be told (a git
    /// older than 2.38, or origin's branches merging cleanly now). None while it merges cleanly or GitHub has not
    /// worked that out yet. head: its head commit (full id), which checks are those of.
    Open { head: String, conflicting: Option<Vec<String>>, checks: Vec<Check> },
    /// Merged as commit (its full id), at merged_at, in seconds since the epoch. checks: those of commit, empty
    /// while none has reported on it yet.
    Merged { commit: String, merged_at: i64, checks: Vec<Check> },
    /// Closed without being merged.
    Closed,
}

/// One check run or commit status on a commit, as GitHub reports it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// The check run's name, or the status's context.
    pub name: String,
    pub outcome: CheckOutcome,
    /// The page that says more of it; None when GitHub gives none.
    pub url: Option<String>,
}

/// A check of a pull request's head that failed, with what GitHub says of why (Host::failed_checks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FailedCheck {
    /// The check run's name, or the status's context.
    pub name: String,
    /// The page that says more of it; None when GitHub gives none.
    pub url: Option<String>,
    /// What the CI that set a status said of it; None for a check run, and for a status that says nothing.
    pub description: Option<String>,
    /// For a GitHub Actions job: the end of its failed steps' log, at most FAILED_LOG_LINES lines, or, where gh could
    /// not give it, why. None for a check of any other CI, which has no log GitHub can give.
    pub log: Option<String>,
}

/// An unresolved review thread of a pull request, as [`Host::review_threads`] reads it: comments on a line of the
/// change, answered in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewThread {
    /// Its GraphQL node id, which [`Host::reply_to_thread`] posts to.
    pub id: String,
    /// The file it comments on, as the pull request's diff names it.
    pub path: String,
    /// The line of path it comments on, in the pull request's head; None once the line is outdated.
    pub line: Option<u64>,
    /// The diff hunk GitHub shows above it, as its first comment listed gives it.
    pub diff_hunk: String,
    /// Its comments, oldest first, at most the last 100 of them (REVIEW_THREADS_QUERY); never empty.
    pub comments: Vec<ReviewComment>,
}

/// One comment of a ReviewThread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewComment {
    /// Its GraphQL node id, as [`Host::reply_to_thread`] returns a reply's.
    pub id: String,
    /// Its author's login; None for a deleted account.
    pub author: Option<String>,
    /// Its text, as Markdown.
    pub body: String,
    /// Whether the run answers it ([`Host::review_threads`]): its author is a user GitHub gives admin, maintain or
    /// write on the repository, or it is the comment that opens the thread, by a bot account named among the bots the
    /// threads were read for. A named bot's reply to anyone, itself and the run included, is not heeded, since whoever
    /// it answers may have prompted it; nor is a deleted account's, an unnamed bot's or any other author's.
    pub heeded: bool,
}

/// A GitHub issue as [`Host::issue`] reads it, each of its texts with whether its author may write to the repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub number: u64,
    /// As its author wrote it, who wrote body too.
    pub title: String,
    /// Its page, https://HOST/OWNER/REPO/issues/N.
    pub url: String,
    /// True while it is open; false once closed, as completed or not planned.
    pub open: bool,
    /// Its description, by its author; blank when there is none.
    pub body: IssueText,
    /// Its comments, oldest first, every one GitHub's REST API lists.
    pub comments: Vec<IssueText>,
    /// The default branch of the repository the issue is in: GitHub closes the issue on the merge of a pull request
    /// whose body says it closes it only when the pull request is into this branch
    /// (https://docs.github.com/en/issues/tracking-your-work-with-issues/using-issues/linking-a-pull-request-to-an-issue).
    pub default_branch: String,
}

/// An issue's body or one of its comments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueText {
    /// Its author's login; None when GitHub names none, as for a deleted account.
    pub author: Option<String>,
    /// Its text, as Markdown.
    pub body: String,
    /// Whether its author is a user GitHub gives admin, maintain or write on the repository. A bot, an author GitHub
    /// names none for, and one GitHub does not know are not.
    pub by_writer: bool,
}

/// An open issue as [`Host::labelled_issues`] lists it: what drain needs to know of it before it runs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedIssue {
    pub number: u64,
    /// Its page, https://HOST/OWNER/REPO/issues/N.
    pub url: String,
    /// When it was opened, as GitHub gives it, RFC 3339 in UTC (2026-12-15T10:00:00Z): its order among the listed.
    pub created_at: String,
    /// The issues GitHub marks as blocking it (issue dependencies, its blockedBy), of any repository.
    pub blocked_by: Vec<BlockingIssue>,
    /// The URL of each pull request GitHub links as closing it (closedByPullRequestsReferences): open or merged, as
    /// a merge into a branch other than the default branch leaves the issue open; closed unmerged ones are not listed.
    pub closing_prs: Vec<String>,
}

/// An issue that blocks a ListedIssue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockingIssue {
    /// Its page, https://HOST/OWNER/REPO/issues/N, which names its repository.
    pub url: String,
    /// True while it is open.
    pub open: bool,
}

/// The most issues Host::labelled_issues lists, the oldest.
pub const ISSUE_LIST_LIMIT: usize = 1000;

/// Where a check stands. A check run that completed as SUCCESS, NEUTRAL or SKIPPED, and a status of SUCCESS, passed;
/// one that completed otherwise (FAILURE, CANCELLED, TIMED_OUT, ...), and a status of FAILURE or ERROR, failed;
/// a check run not yet completed, and a status of PENDING or EXPECTED, is pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    Pending,
    Passed,
    Failed,
}

/// Why a gh command about a pull request failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GhError {
    /// No later try of the call can succeed until the human sees to it: gh is missing or logged out where the project
    /// is, or what the call is about cannot be asked of gh (an unreachable origin, a URL of another shape).
    Unusable(OrchestratorError),
    /// Any other failure: gh failed, or printed what is not the pull request asked for.
    Failed(OrchestratorError),
}

impl From<GhError> for OrchestratorError {
    fn from(e: GhError) -> OrchestratorError {
        match e {
            GhError::Unusable(e) | GhError::Failed(e) => e,
        }
    }
}

/// Why [`Host::exec`] gave no Exec.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecError {
    /// The command's program is not on this host's PATH, so it could not be started. Over SSH it is the remote shell
    /// that cannot find a program, which exits 127 as an Exec does.
    NotFound(OrchestratorError),
    /// The command ran longer than its timeout and was killed.
    TimedOut(OrchestratorError),
    /// Any other failure: the command could not be started otherwise, was interrupted, or its output could not be
    /// read.
    Failed(OrchestratorError),
}

impl From<ExecError> for OrchestratorError {
    fn from(e: ExecError) -> OrchestratorError {
        match e {
            ExecError::NotFound(e) | ExecError::TimedOut(e) | ExecError::Failed(e) => e,
        }
    }
}

impl From<OrchestratorError> for ExecError {
    fn from(e: OrchestratorError) -> ExecError {
        ExecError::Failed(e)
    }
}

/// What Host::push_branch pushes, where, and over what.
#[derive(Clone, Copy, Debug)]
pub struct PushTo<'p> {
    /// The commit pushed, by full id: the one the run's branch was at when the caller read it.
    pub commit: &'p str,
    /// origin's branch.
    pub branch: &'p str,
    /// The commit origin's branch must be at, by full id, for the push to go through: also a push that would be a
    /// fast-forward of what it is at instead is refused, as one of a branch that was reset, whose commits taken off the
    /// push would bring back. None for wherever it is, or for no such branch yet.
    pub over: Option<&'p str>,
}

/// Why a push of a run's work did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PushError {
    /// The secret scan found secrets in what the push would publish.
    Leaks(LeaksFound),
    /// git was not asked to push: the scan could not judge, or something else had to hold first.
    Failed(OrchestratorError),
    /// git's own push failed. origin may have the commit all the same, as where another of its push URLs failed or the
    /// connection broke after it.
    ByGit(OrchestratorError),
}

impl From<OrchestratorError> for PushError {
    fn from(e: OrchestratorError) -> PushError {
        PushError::Failed(e)
    }
}

impl From<PushError> for OrchestratorError {
    fn from(e: PushError) -> OrchestratorError {
        match e {
            PushError::Leaks(leaks) => OrchestratorError(leaks.to_string()),
            PushError::Failed(e) | PushError::ByGit(e) => e,
        }
    }
}

/// The machine the agents run on: its files, its clock, its git checkouts, gh and gitleaks, reached locally or over
/// SSH. Each path is one on that machine; each command runs with the environment child_env gives
/// (crate::env::child_env), so no process it starts inherits the CI credentials, and a git among them, on either
/// machine, reads each commit as it was made, whatever `git replace` says of it in the clone. A git command, one whose
/// argv starts with git, also goes by the parents the commit was made with, whatever the clone's grafts file,
/// commit-graph or bitmaps say, and starts no gc of its own; a git that a script starts does neither, unless the script
/// has it so (process::Parents::in_sh).
///
/// Every error is an [`OrchestratorError`] naming the command, and, over SSH, the target, unless a method says
/// otherwise. Timeouts are in seconds; a method that names none gives each command [`DEFAULT_TIMEOUT`], and those that
/// reach origin or GitHub NETWORK_TIMEOUT.
pub trait Host {
    /// The SSH target the commands run on, as ssh takes it (`[user@]host`); None for this machine.
    fn ssh_target(&self) -> Option<&str>;

    /// Runs argv on this host and gives its exit status and output, as they are, once it has exited and closed its
    /// output. stdin, when given, is its standard input, else it reads none. Errors: ExecError::NotFound when argv[0]
    /// is not on PATH; ExecError::TimedOut when it runs longer than timeout seconds, in which case every process it
    /// started that has not left its process group is killed; ExecError::Failed when it cannot be started otherwise.
    /// Each one's text is the command as Exec::command names it, `: ` and why.
    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError>;

    /// argv's exit status and output as text, each line end made "\n", which suits output that is parsed, such as
    /// JSON or a state file. stdin is as for exec. Errors: as exec's, and output that is not UTF-8.
    fn run(&self, argv: &[&str], stdin: Option<&str>, timeout: u64) -> Result<Completed, OrchestratorError> {
        decoded(self.exec(argv, stdin.map(str::as_bytes), timeout)?)
    }

    /// argv's exit status and output as the command printed it, for output that carries paths or file contents: line
    /// ends as they are, and bytes that are not UTF-8 kept. stdin and the errors are as exec's.
    fn run_verbatim(
        &self,
        argv: &[&str],
        stdin: Option<&[u8]>,
        timeout: u64,
    ) -> Result<Completed<Vec<u8>>, OrchestratorError> {
        let exec = self.exec(argv, stdin, timeout)?;
        Ok(Completed {
            status: exec.status,
            stdout: exec.stdout,
            stderr: String::from_utf8_lossy(&exec.stderr).into_owned(),
        })
    }

    /// argv's standard output, run as run runs it. Errors: as run's, and argv exiting with a status other than 0
    /// (checked).
    fn check(&self, argv: &[&str], stdin: Option<&str>, timeout: u64) -> Result<String, OrchestratorError> {
        checked(self, argv, self.run(argv, stdin, timeout)?)
    }

    /// The file's contents, or None when it does not exist yet. Errors: it cannot be read, or is not UTF-8.
    fn read(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        let script = format!("[ -f \"$1\" ] || exit {MISSING_FILE_STATUS}; {}", print_unless_gone("$1", None));
        let proc = self.run(&["sh", "-c", &script, "_", path], None, DEFAULT_TIMEOUT)?;
        match proc.status {
            MISSING_FILE_STATUS => Ok(None),
            0 => Ok(Some(proc.stdout)),
            _ => Err(OrchestratorError(format!("reading {path}: {}", proc.stderr.trim()))),
        }
    }

    /// Whether anything, a file, a directory or a link, is at path. Errors: it cannot be told, as when the host cannot
    /// be reached.
    fn exists(&self, path: &str) -> Result<bool, OrchestratorError> {
        let script = format!("[ -e \"$1\" ] || [ -L \"$1\" ] || exit {MISSING_FILE_STATUS}");
        let proc = self.run(&["sh", "-c", &script, "_", path], None, DEFAULT_TIMEOUT)?;
        match proc.status {
            0 => Ok(true),
            MISSING_FILE_STATUS => Ok(false),
            _ => Err(OrchestratorError(format!("checking for {path}: {}", proc.stderr.trim()))),
        }
    }

    /// Replace the file's contents with text, making its directory if it is missing; with keep_mtime, the existing
    /// file keeps its modification time. keep_mtime is for a state.json written by someone other than its run: its
    /// age is the run's heartbeat. The file is written aside and renamed into place, so a reader never sees half of
    /// it.
    fn write(&self, path: &str, text: &str, keep_mtime: bool) -> Result<(), OrchestratorError> {
        let keep = if keep_mtime { " && touch -r \"$1\" -- \"$t\"" } else { "" };
        let script = format!(
            "t=\"$1.tmp.$$\"; mkdir -p -- \"$(dirname -- \"$1\")\" && cat > \"$t\"{keep} && mv -f -- \"$t\" \"$1\" \
             || {{ rm -f -- \"$t\"; exit 1; }}"
        );
        self.check(&["sh", "-c", &script, "_", path], Some(text), DEFAULT_TIMEOUT).map(drop)
    }

    /// Add text at the end of the file at path, making the file and its directory when they are missing. Unlike
    /// write, this does not read the file first, so an append made at the same time by another process is kept, not
    /// overwritten; a text up to a few KiB goes in one write(2) to a file opened O_APPEND, which on a local Linux file
    /// system does not interleave with another's. Errors: the file cannot be written.
    fn append(&self, path: &str, text: &str) -> Result<(), OrchestratorError> {
        let script = "mkdir -p -- \"$(dirname -- \"$1\")\" && cat >> \"$1\"";
        self.check(&["sh", "-c", script, "_", path], Some(text), DEFAULT_TIMEOUT).map(drop)
    }

    /// Make a file at path holding text, but only if nothing is at path yet: true when it was made, false when
    /// something was there, which is left as it is. Of several processes making one path at once, on this host or
    /// another reaching it, exactly one gets true (O_EXCL, which NFS keeps from version 3 on). A reader may find the
    /// file empty or partly written while it is being written. Errors: path's directory is missing, the file cannot
    /// be written (it is then not left there), or the host cannot be reached.
    fn create_new(&self, path: &str, text: &str) -> Result<bool, OrchestratorError> {
        // noclobber makes the redirection O_EXCL. `command` keeps a failed exec's redirection from ending the shell
        // before the path is looked at, as it would for a special built-in.
        const TAKEN: i32 = 4;
        let script = format!(
            "set -C; command exec 3>\"$1\" || {{ if [ -e \"$1\" ] || [ -L \"$1\" ]; then exit {TAKEN}; fi; exit 1; }}; \
             cat >&3 || {{ rm -f -- \"$1\"; exit 1; }}"
        );
        let proc = self.run(&["sh", "-c", &script, "_", path], Some(text), DEFAULT_TIMEOUT)?;
        match proc.status {
            0 => Ok(true),
            TAKEN => Ok(false),
            _ => Err(OrchestratorError(format!("making {path}: {}", proc.stderr.trim()))),
        }
    }

    /// Set the mtime of the file at path to the host's now; a path with nothing there is left so. Errors: the file
    /// cannot be touched, or the host cannot be reached.
    fn touch(&self, path: &str) -> Result<(), OrchestratorError> {
        self.check(&["touch", "-c", "--", path], None, DEFAULT_TIMEOUT).map(drop)
    }

    /// Move the file at path to new_path, replacing what is there.
    fn rename(&self, path: &str, new_path: &str) -> Result<(), OrchestratorError> {
        self.check(&["mv", "-f", "--", path, new_path], None, DEFAULT_TIMEOUT).map(drop)
    }

    /// Delete the file at path; a path with nothing there is left as it is. Errors: the file is there and cannot be
    /// deleted, or the host cannot be reached.
    fn remove(&self, path: &str) -> Result<(), OrchestratorError> {
        self.check(&["rm", "-f", "--", path], None, DEFAULT_TIMEOUT).map(drop)
    }

    /// The time on this host, in seconds since the epoch. now and mtime both read this host, the one that stamps the
    /// handoff files, so skew between machines cannot distort a turn's duration; an mtime can still trail now by a few
    /// milliseconds (Workflow::end_turn says why). Errors: date prints what is not a time.
    fn now(&self) -> Result<i64, OrchestratorError> {
        seconds(&self.check(&["date", "+%s"], None, DEFAULT_TIMEOUT)?, "date +%s")
    }

    /// When the file was last modified, in seconds since the epoch by this host's clock. Errors: there is no such
    /// file, or stat prints what is not a time.
    fn mtime(&self, path: &str) -> Result<i64, OrchestratorError> {
        // stat -c is GNU, stat -f is BSD.
        let script = "stat -c %Y -- \"$1\" 2>/dev/null || stat -f %m -- \"$1\"";
        seconds(&self.check(&["sh", "-c", script, "_", path], None, DEFAULT_TIMEOUT)?, &format!("stat of {path}"))
    }

    /// The absolute form of path, the project directory as --cwd gives it, a leading ~ expanded to the home directory
    /// on this host. Errors, each naming --cwd, path and the SSH target if any: there is no such directory; it is not a
    /// directory; or it cannot be entered or looked up otherwise, as under a directory this user may not search or on
    /// a host that does not answer, with what the shell, ssh or exec says of it.
    fn resolve_dir(&self, path: &str) -> Result<String, OrchestratorError> {
        let (word, arg) = shell_path(path);
        // Looked at only once cd has failed, so that whatever cd takes is entered.
        let script = format!("if cd -- {word}; then pwd; exit; fi; p={word}; {}", why_not_entered());
        let argv = ["sh", "-c", &script, "_", arg];
        let refused = |why: String| OrchestratorError(format!("--cwd {}: {why}", path_text(path)));
        let proc = self.run(&argv, None, DEFAULT_TIMEOUT).map_err(|e| {
            // exec's errors open with the command, here the script above, which says nothing to whoever gave --cwd.
            let why = e.0.strip_prefix(&command_text(&argv)).map(String::from);
            refused(format!("cannot be entered{}", why.unwrap_or_else(|| format!(": {e}"))))
        })?;
        let on = self.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
        match proc.status {
            0 => Ok(proc.stdout.trim().to_string()),
            MISSING_FILE_STATUS => Err(refused(format!("no such directory{on}"))),
            NOT_A_DIRECTORY_STATUS => Err(refused(format!("not a directory{on}"))),
            _ => Err(refused(format!("cannot be entered{on}: {}", proc.stderr.trim()))),
        }
    }

    /// HEAD's commit, or None when cwd is not a git repository with a commit.
    fn git_head(&self, cwd: &str) -> Result<Option<String>, OrchestratorError> {
        let proc = self.git_run(cwd, &["rev-parse", "--verify", "HEAD"], DEFAULT_TIMEOUT)?;
        Ok((proc.status == 0).then(|| proc.stdout.trim().to_string()))
    }

    /// The standard output of git args in cwd, as run gives it. Errors: as run's, and git exiting with a status other
    /// than 0.
    fn git(&self, cwd: &str, args: &[&str]) -> Result<String, OrchestratorError> {
        git_timed(self, cwd, args, DEFAULT_TIMEOUT)
    }

    /// The standard output of git args in cwd, verbatim, as run_verbatim gives it. Errors: as git's.
    fn git_verbatim(&self, cwd: &str, args: &[&str]) -> Result<Vec<u8>, OrchestratorError> {
        let proc = self.git_run_verbatim(cwd, args, DEFAULT_TIMEOUT)?;
        checked(self, &git_argv(cwd, args), proc)
    }

    /// A git command in cwd whose failure the caller interprets, git using exit status 1 for answers such as "no";
    /// as run runs it, but for a failure's standard error, which is without what may show a login
    /// (origin_urls::hiding_logins).
    fn git_run(&self, cwd: &str, args: &[&str], timeout: u64) -> Result<Completed, OrchestratorError> {
        let argv = git_argv(cwd, args);
        Ok(hiding_logins(self, cwd, &argv, &argv, self.run(&argv, None, timeout)?))
    }

    /// git_run, with the output verbatim, as run_verbatim gives it.
    fn git_run_verbatim(
        &self,
        cwd: &str,
        args: &[&str],
        timeout: u64,
    ) -> Result<Completed<Vec<u8>>, OrchestratorError> {
        let argv = git_argv(cwd, args);
        Ok(hiding_logins(self, cwd, &argv, &argv, self.run_verbatim(&argv, None, timeout)?))
    }

    /// Fetch the branch from origin into its remote-tracking ref (tracking_ref) and return the commit it is at. Use
    /// that commit from then on: another run's fetch in the same clone may move the ref at any time. Errors: the fetch
    /// fails, as for a branch origin lacks.
    fn fetch(&self, cwd: &str, branch: &str) -> Result<String, OrchestratorError> {
        let tracked = tracking_ref(branch);
        // Both refs by their full names, so that the branch is what is fetched, and is stored, whatever tags origin has
        // and whatever fetch refspec the clone is configured with. With a destination named, git would bring tags too.
        let refspec = format!("+refs/heads/{branch}:{tracked}");
        origin_read(self, cwd, &["fetch", "--quiet", "--no-tags", REMOTE, &refspec], None)
            .map_err(|e| OrchestratorError(format!("could not fetch {branch} from {REMOTE}: {e}")))?;
        Ok(self.git(cwd, &["rev-parse", "--verify", &format!("{tracked}^{{commit}}")])?.trim().to_string())
    }

    /// Bring the checked-out branch up to origin's, and return the commit that is at, as fetch gives it; one only ahead
    /// of origin's is left as it is. Errors: the fetch fails, or the branch has diverged from origin's or cannot be
    /// fast-forwarded to it, saying to reconcile it.
    fn fast_forward(&self, cwd: &str, branch: &str) -> Result<String, OrchestratorError> {
        let upstream = self.fetch(cwd, branch)?;
        let args = ["merge", "--ff-only", "--quiet", upstream.as_str()];
        let proc = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
        if proc.status == 0 {
            return Ok(upstream);
        }
        let why = if git_test(self, cwd, &["merge-base", "--is-ancestor", "HEAD", &upstream])? {
            format!("{branch} cannot be fast-forwarded to {REMOTE}/{branch}")
        } else {
            format!("{branch} has diverged from {REMOTE}/{branch}")
        };
        Err(OrchestratorError(format!(
            "{why}; reconcile it first. git {} failed: {}",
            shlex_join(&args),
            proc.stderr.trim()
        )))
    }

    /// Merge origin's branch, at the commit upstream that fetch gave, into HEAD with a merge commit, and say what
    /// conflicted or what was merged in. Nothing is merged when HEAD already holds it, so a repeated call merges once.
    /// A conflicting merge is aborted, leaving HEAD and the working tree as they were. Errors: the merge fails without
    /// a conflict.
    fn merge_upstream(&self, cwd: &str, branch: &str, upstream: &str) -> Result<UpstreamMerge, OrchestratorError> {
        let held = git_test(self, cwd, &["merge-base", "--is-ancestor", upstream, "HEAD"])?;
        let conflicts = self.start_merge(cwd, branch, upstream)?;
        if !conflicts.is_empty() {
            self.abort_merge(cwd)?;
            return Ok(UpstreamMerge { conflicts, merged: None });
        }
        Ok(UpstreamMerge { conflicts, merged: (!held).then(|| upstream.to_string()) })
    }

    /// Merge origin's branch, at the commit upstream that fetch gave, into HEAD with a merge commit, whose message is
    /// git's for a merge of `origin/<branch>`, and return the files that conflict. Nothing is merged when HEAD already
    /// holds the commit. A conflicting merge is left in progress, its conflicting files holding git's markers, for
    /// whoever resolves them to commit, or for abort_merge; a merge already in progress, as an earlier call left it,
    /// is taken as this one, and its files not yet resolved (staged) returned. Errors: the merge fails without a
    /// conflict, which leaves HEAD and the working tree as they were.
    fn start_merge(&self, cwd: &str, branch: &str, upstream: &str) -> Result<Vec<String>, OrchestratorError> {
        let unmerged = || Ok(nul_separated(&git_diff(self, cwd, &["--name-only", "-z", "--diff-filter=U"])?));
        if self.merging(cwd)? {
            return unmerged();
        }
        if git_test(self, cwd, &["merge-base", "--is-ancestor", upstream, "HEAD"])? {
            return Ok(vec![]);
        }
        // For a commit git's own message would give its id, so it is made from the line git merge itself writes for a
        // remote-tracking ref. What merge.log adds is in it by then, so the merge is not to add that again; the
        // comments that come with it, meant for an editor, are stripped, as `git merge -m` would keep them.
        let merged = format!("{upstream}\t\tremote-tracking branch '{REMOTE}/{branch}' of .\n");
        let from_stdin = |args: &[&str], text: &str| {
            let argv = git_argv(cwd, args);
            checked_git(self, cwd, &argv, self.run(&argv, Some(text), DEFAULT_TIMEOUT)?)
        };
        let message = from_stdin(&["fmt-merge-msg"], &merged)?;
        let message = from_stdin(&["stripspace", "--strip-comments"], &message)?;
        let args = ["merge", "--no-log", "--quiet", "-m", message.trim_end(), upstream];
        let merge = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
        if merge.status == 0 {
            return Ok(vec![]);
        }
        let conflicts = unmerged()?;
        if conflicts.is_empty() {
            self.abort_merge(cwd)?;
            return Err(OrchestratorError(format!(
                "git merge {REMOTE}/{branch} failed in {cwd}: {}",
                merge.stderr.trim()
            )));
        }
        Ok(conflicts)
    }

    /// Whether a merge is in progress in cwd: one that conflicted, neither committed nor aborted yet.
    fn merging(&self, cwd: &str) -> Result<bool, OrchestratorError> {
        git_test(self, cwd, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])
    }

    /// The files staged in cwd's index that hold conflict markers none of sides has, as a merge's resolution that
    /// missed some leaves, sorted: lines `git diff --check` flags against every one of sides (renames followed), in
    /// a file where at least one of them opens or closes a conflict (`<<<<<<<` or `>>>>>>>`, or longer, as a
    /// `conflict-marker-size` attribute makes them). A marker-like line one of sides has at that place, and a file
    /// whose only such lines are rows of `=`, as a document's heading underline, are not ones. sides are commits the
    /// staged tree may take lines from, as a merge's sides; empty when sides is. Errors: git cannot be run, or a `git
    /// diff --check` or `git grep` fails, as for a commit this clone lacks.
    fn staged_conflict_markers(&self, cwd: &str, sides: &[&str]) -> Result<Vec<String>, OrchestratorError> {
        // (file, line) of each line git diff --check flags against one side; it exits non-zero when it flags anything.
        let flagged = |side: &str| -> Result<BTreeSet<(String, String)>, OrchestratorError> {
            let args =
                ["-c", "core.quotePath=false", "diff", "--no-relative", "--cached", "--find-renames", "--check", side];
            let diff = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
            if diff.status != 0 && diff.stdout.is_empty() {
                return Err(OrchestratorError(format!(
                    "git diff --check {side} failed in {cwd}: {}",
                    diff.stderr.trim()
                )));
            }
            let marked = diff.stdout.lines().filter_map(|l| l.strip_suffix(": leftover conflict marker"));
            Ok(marked.filter_map(|l| l.rsplit_once(':')).map(|(path, n)| (path.to_string(), n.to_string())).collect())
        };
        let Some((first, rest)) = sides.split_first() else { return Ok(vec![]) };
        let mut marked = flagged(first)?;
        for side in rest {
            let flagged = flagged(side)?;
            marked.retain(|line| flagged.contains(line));
        }
        if marked.is_empty() {
            return Ok(vec![]);
        }
        // The staged lines that open or close a conflict, each as file NUL line NUL text; git grep exits 1 for none.
        let args = ["-c", "core.quotePath=false", "grep", "--cached", "--full-name", "-n", "-z", "-I", "-E"];
        let grep = self.git_run(cwd, &[&args[..], &["^(<{7,}|>{7,})([[:space:]]|$)"]].concat(), DEFAULT_TIMEOUT)?;
        if grep.status > 1 {
            return Err(OrchestratorError(format!(
                "git grep for conflict markers failed in {cwd}: {}",
                grep.stderr.trim()
            )));
        }
        let ends: BTreeSet<(String, String)> = grep
            .stdout
            .lines()
            .filter_map(|l| {
                let mut fields = l.splitn(3, '\0');
                Some((fields.next()?.to_string(), fields.next()?.to_string()))
            })
            .collect();
        let files: BTreeSet<String> =
            marked.into_iter().filter(|line| ends.contains(line)).map(|(path, _)| path).collect();
        Ok(files.into_iter().collect())
    }

    /// Abort a merge in progress, if there is one; true when there was.
    fn abort_merge(&self, cwd: &str) -> Result<bool, OrchestratorError> {
        if !self.merging(cwd)? {
            return Ok(false);
        }
        self.git(cwd, &["merge", "--abort"])?;
        Ok(true)
    }

    /// Commit the working tree as it is, untracked files included, on top of parent, with message; returns the
    /// commit. No ref moves and the index stays as it was. `.gitignore` is honoured, which keeps `.octoflow-ai/` out,
    /// so the snapshot holds what committing the change would. Errors: git fails, or prints what is no commit.
    fn snapshot(&self, cwd: &str, parent: &str, message: &str) -> Result<String, OrchestratorError> {
        let tree = working_tree(self, cwd)?;
        let out = self.git(cwd, &["commit-tree", &tree, "-p", parent, "-m", message])?;
        let sha = out.trim();
        if !is_commit_id(sha) {
            return Err(OrchestratorError(format!("snapshot of {cwd}: git commit-tree printed {sha:?}, not a commit")));
        }
        Ok(sha.to_string())
    }

    /// The working tree as committing it would hold it, untracked files included and ignored ones not, as a git tree
    /// object, which restore_tree takes; None when cwd is in no git repository. Needs no commit. No ref moves and the
    /// index stays as it was; nothing keeps the tree from git gc, which prunes no object younger than two weeks.
    /// Errors: git fails, as `git add -A` does on a nested repository without a commit.
    fn tree_snapshot(&self, cwd: &str) -> Result<Option<String>, OrchestratorError> {
        // git exits 128 outside a repository, and gives this question no other answer with that status.
        if self.git_run(cwd, &["rev-parse", "--is-inside-work-tree"], DEFAULT_TIMEOUT)?.status == 128 {
            return Ok(None);
        }
        working_tree(self, cwd).map(Some)
    }

    /// Put the working tree back as tree, which tree_snapshot made of it, holds it: every file, untracked ones
    /// included, that differs from tree's is written as tree has it, or deleted where tree has none, as restore does.
    /// Ignored files are left as they are, by the ignore rules tree holds: changed `.gitignore` files are put back
    /// first, so a rule added since hides nothing added since. A directory a deleted file leaves empty stays, which
    /// git does not see. The index stays as it is.
    ///
    /// Returns what it changed, each PutBack with the way back to the tree as found: none when nothing differed, one
    /// for the changed `.gitignore` files and one for the rest when both differed. Errors: RestoreError, its cause as
    /// tree_snapshot's and restore's, as for a nested repository without a commit added since; the tree may then be
    /// partly restored.
    fn restore_tree(&self, cwd: &str, tree: &str) -> Result<Vec<PutBack>, RestoreError> {
        let mut done = vec![];
        match restore_passes(self, cwd, tree, &mut done) {
            Ok(()) => Ok(done),
            Err(cause) => Err(RestoreError { put_back: done, cause }),
        }
    }

    /// Snapshot the working tree on top of parent, as snapshot does, with message, and store the commit under ref, a
    /// full local ref name, replacing what ref held; returns the commit. The ref keeps the commit from git gc; nothing
    /// pushes it. No other ref moves and the index stays as it was. Errors: as snapshot's; git cannot write the ref.
    fn store_snapshot(
        &self,
        cwd: &str,
        parent: &str,
        git_ref: &str,
        message: &str,
    ) -> Result<String, OrchestratorError> {
        let sha = self.snapshot(cwd, parent, message)?;
        self.git(cwd, &["update-ref", git_ref, &sha])?;
        Ok(sha)
    }

    // Locked files (Step.locks). Their paths are relative to the repository's top level, whatever directory of the
    // repository cwd is.

    /// Snapshot the working tree on top of base, store the commit under ref, replacing what ref held
    /// (store_snapshot), and return the paths whose files the snapshot changes from base: added, edited or deleted, a
    /// rename as its two paths.
    fn lock(&self, cwd: &str, base: &str, git_ref: &str) -> Result<Vec<String>, OrchestratorError> {
        let sha = self.store_snapshot(cwd, base, git_ref, &format!("locked files, {git_ref}"))?;
        utf8_paths(&names_between(self, cwd, base, &sha, &[])?)
    }

    /// Of paths, the ones whose file in the working tree, untracked files included, differs from ref's, a file
    /// missing on one side counting as different; and the diff from ref to the working tree over them, as text for a
    /// reader, a byte that is not UTF-8 replaced. ([], "") when none differs. Reads only: ref, the tree and the index
    /// stay as they are.
    fn locked_changes(
        &self,
        cwd: &str,
        git_ref: &str,
        paths: &[String],
    ) -> Result<(Vec<String>, String), OrchestratorError> {
        if paths.is_empty() {
            return Ok((vec![], String::new()));
        }
        let sha = self.snapshot(cwd, git_ref, &format!("the working tree against {git_ref}"))?;
        let differ = utf8_paths(&names_between(self, cwd, git_ref, &sha, paths)?)?;
        if differ.is_empty() {
            return Ok((vec![], String::new()));
        }
        let mut args = vec!["--no-color", "--no-ext-diff", "--no-renames", git_ref, &sha, "--"];
        let literal = top_literal(&differ);
        args.extend(literal.iter().map(String::as_str));
        let diff = git_diff(self, cwd, &args)?;
        Ok((differ, String::from_utf8_lossy(&diff).into_owned()))
    }

    /// Make each of paths in the working tree what it is in ref, a commit or a tree: written as ref has it, or deleted
    /// where ref has none. A directory there, such as a nested repository, keeps what the rules ref holds ignore (its
    /// `.gitignore` files, those outside it, `.git/info/exclude` and `core.excludesFile`), an ignored subdirectory
    /// whole, a repository's included, and a repository ref holds as a gitlink, whole; it loses everything else,
    /// every `.git` and every `.gitignore` ref lacks among it included, so a file only such a `.gitignore` ignored
    /// goes. The directory itself stays while it holds anything. Any number of paths. The index stays as it is.
    fn restore(&self, cwd: &str, git_ref: &str, paths: &[String]) -> Result<(), OrchestratorError> {
        if paths.is_empty() {
            return Ok(());
        }
        // The whole of ref is listed, and the paths go over stdin below, since an argv has a limit.
        let listing = self.git_verbatim(cwd, &["ls-tree", "-r", "--name-only", "-z", "--full-tree", git_ref])?;
        let held: HashSet<String> = utf8_paths(&listing)?.into_iter().collect();
        let (kept, gone): (Vec<&String>, Vec<&String>) = paths.iter().partition(|p| held.contains(*p));
        let top = &top_level(self, cwd)?;
        // Deleted first: where ref has a directory and the tree a file in its place, the checkout below makes the
        // directory again, and the file's path then names it.
        let mut gone_dirs: Vec<&String> = vec![];
        for batch in gone.chunks(DELETE_BATCH) {
            let printed = sh_over_paths(
                self,
                top,
                r#"cd -- "$1" && xargs -0 sh -c 'for p; do
                if [ -d "$p" ] && [ ! -L "$p" ]; then printf "%s\0" "$p"; fi
            done' _"#,
                batch,
            )?;
            let dirs: HashSet<String> = nul_separated(&printed).into_iter().collect();
            let (dirs, files): (Vec<&String>, Vec<&String>) = batch.iter().copied().partition(|p| dirs.contains(*p));
            if !files.is_empty() {
                sh_over_paths(self, top, r#"cd -- "$1" && xargs -0 rm -f --"#, &files)?;
            }
            gone_dirs.extend(dirs);
        }
        // Once every batch's files are gone: a `.gitignore` among them would keep what it ignores in a directory.
        clean_directories(self, top, &gone_dirs, &held)?;
        // Written from an index of ref's own, in a directory of its own that goes whole on exit, as working_tree's
        // copy does. Not `git restore --source=<ref> --pathspec-from-file`, which matches every pathspec against
        // every path ref holds: restoring 16000 paths took it over two minutes, past DEFAULT_TIMEOUT, where
        // checkout-index looks each path up (restore-tree-argv-flake/01). It refuses a path its index lacks, so only
        // these; GIT_INDEX_FILE needs the sh -c, as in working_tree. The `.gitattributes` the working tree lacks
        // come from ref, not from the human's index as under git restore, so a path gets ref's line ends and filters,
        // as ref holds it.
        if !kept.is_empty() {
            let script = "cd -- \"$1\" || exit 1; d=$(mktemp -d) || exit 1; trap 'rm -rf -- \"$d\"' EXIT; \
                          GIT_INDEX_FILE=$d/index git read-tree \"$2\" && \
                          GIT_INDEX_FILE=$d/index git checkout-index -f -z --stdin";
            let listed: String = kept.iter().map(|p| format!("{p}\0")).collect();
            let argv = ["sh", "-c", script, "_", top, git_ref];
            checked_git(self, top, &argv, self.run(&argv, Some(&listed), DEFAULT_TIMEOUT)?)?;
        }
        Ok(())
    }

    /// The full names of the local refs of cwd's repository whose name starts with prefix, such as
    /// `refs/orchestrator/<run id>/`, in git's order; none is no error. Errors: git fails, cwd outside a repository git
    /// will read included.
    fn refs(&self, cwd: &str, prefix: &str) -> Result<Vec<String>, OrchestratorError> {
        let listed = self.git(cwd, &["for-each-ref", "--format=%(refname)", prefix])?;
        Ok(listed.split_whitespace().map(String::from).collect())
    }

    /// Delete every local ref of cwd's repository whose name starts with prefix (refs), and return whether there was
    /// any; none is no error. Errors: a git command fails, cwd outside a repository git will read included, some of
    /// the refs perhaps deleted already.
    fn delete_refs(&self, cwd: &str, prefix: &str) -> Result<bool, OrchestratorError> {
        let listed = self.refs(cwd, prefix)?;
        for git_ref in &listed {
            self.git(cwd, &["update-ref", "-d", git_ref])?;
        }
        Ok(!listed.is_empty())
    }

    /// The file at path, relative to the repository's top level and taken literally, as commit has it, its bytes as
    /// git stores them; None where commit has no file there. A symbolic link gives the path it points to. Errors: git
    /// cannot read commit, or cwd is not in a git repository.
    fn file_at(&self, cwd: &str, commit: &str, path: &str) -> Result<Option<Vec<u8>>, OrchestratorError> {
        Ok(scan::blob_at(self, cwd, commit, path)?.map(|(text, _)| text))
    }

    /// Each file the change from base to commit touches, a rename (git's -M) as one file, with the lines it
    /// adds and removes, from `git diff --numstat`. Errors: git fails, or names a path that is not UTF-8.
    fn changed_line_counts(&self, cwd: &str, base: &str, commit: &str) -> Result<Vec<ChangedFile>, OrchestratorError> {
        let out = git_diff(self, cwd, &["--numstat", "-z", "-M", "--no-ext-diff", base, commit])?;
        numstat(&out)
    }

    /// Push to.commit to origin's branch, once scan_secrets finds no secret in what that commit would publish; base and
    /// report_path are as scan_secrets takes them. Every tag stays local, whatever push.followTags says. The branch's
    /// upstream is left as it is (track_origin_branch). The push, and so a pre-push hook, which is given
    /// `<commit id>^{commit}` as the local ref's name, runs in cwd; checkout, cwd itself or the checkout cwd is a
    /// worktree of, is where a relative origin URL is resolved. published is what origin has, asked just before; the
    /// URLs it was asked at are what origin_urls must give in cwd once the scan is done, right before the push.
    ///
    /// Errors, nothing pushed: PushError::Leaks with what the scan found; PushError::Failed when it cannot judge,
    /// origin's URLs are others (OriginUrls::changed_to) or to.commit is not on top of to.over. PushError::ByGit when
    /// the push fails, as one that is no fast-forward does, and one of a branch of origin's that is not at to.over.
    fn push_branch(
        &self,
        cwd: &str,
        checkout: &str,
        to: PushTo<'_>,
        base: &str,
        report_path: &str,
        published: &Published,
    ) -> Result<(), PushError> {
        let (PushTo { commit, branch, over }, origin) = (to, &published.urls);
        self.refuse_leaks(cwd, commit, base, Scanned::Unpublished(published), report_path)?;
        let push_url = if cwd == checkout { None } else { worktree_push_setting(self, origin, checkout)? };
        // `^{commit}` has git read the id as the commit's: a bare one it first looks up as the name of a ref.
        let refspec = format!("{commit}^{{commit}}:refs/heads/{branch}");
        let lease = over.map(|over| format!("--force-with-lease=refs/heads/{branch}:{over}"));
        // git takes a lease that holds for a leave to force the push too, so that it is a fast-forward is seen to here.
        if let Some(over) = over {
            if !self.is_ancestor(cwd, over, commit)? {
                return Err(PushError::Failed(OrchestratorError(format!(
                    "nothing was pushed to {REMOTE}'s {branch}: {commit} is not on top of {over}, the commit to push \
                     over, so it would be a non-fast-forward"
                ))));
            }
        }
        let mut args: Vec<&str> = push_url.iter().flat_map(|setting| ["-c", setting.as_str()]).collect();
        args.extend(["push", "--quiet", "--no-follow-tags"]);
        args.extend(lease.as_deref());
        args.extend([REMOTE, &refspec]);
        if let Some(changed) = origin.changed_to(read_origin_urls(self, cwd, checkout)?.as_ref(), cwd) {
            return Err(PushError::Failed(changed));
        }
        git_timed(self, cwd, &args, NETWORK_TIMEOUT).map(drop).map_err(PushError::ByGit)
    }

    /// Why no gitleaks that scan_secrets and scan_text can rely on runs here; None when one does. Its help, not its
    /// version, is asked (GITLEAKS_NEW_FLAG): a distribution's build may print no version number.
    fn gitleaks_problem(&self) -> Option<String> {
        match self.run(&["gitleaks", "git", "--help"], None, DEFAULT_TIMEOUT) {
            Err(e) => Some(format!("gitleaks cannot be started ({e})")),
            Ok(proc) if proc.status != 0 => Some("`gitleaks git` does not run".to_string()),
            Ok(proc) if !proc.stdout.contains(crate::constants::GITLEAKS_NEW_FLAG) => {
                Some("gitleaks is older than 8.24".to_string())
            }
            Ok(_) => None,
        }
    }

    /// Check that gitleaks can run here, for a run that needs it for what needed_for says, PUSH_SCANS or GATE_SCANS.
    /// Errors, when it cannot (gitleaks_problem), as "<needed_for>, but <problem>: <how to install it>".
    fn check_gitleaks(&self, needed_for: &str) -> Result<(), OrchestratorError> {
        match self.gitleaks_problem() {
            Some(problem) => {
                Err(OrchestratorError(format!("{needed_for}, but {problem}: {}", crate::constants::GITLEAKS_INSTALL)))
            }
            None => Ok(()),
        }
    }

    /// What origin has now, for a scan and a push of commit, a revision of cwd's repository. cwd is the project's
    /// checkout, where a relative URL of origin's resolves, and origin the URLs it has there, which the caller has just
    /// checked.
    ///
    /// Only what origin answers counts, not what the clone's refs say it has. Where those say it had some of commit's
    /// history that no branch or tag here accounts for, the branches of origin's that the clone lacks are fetched to
    /// find it, without a change to any ref. What origin has but is not found so, as below a tag the clone lacks, is
    /// taken for unpublished, and scanned; so is what is below a branch the clone does not follow, when the fetch of
    /// those fails (Published::not_fetched).
    ///
    /// Errors: origin cannot be asked, or a branch the clone follows cannot be fetched, which
    /// crate::workflow::reaching_origin can wait out; git cannot read commit.
    fn published(&self, cwd: &str, commit: &str, origin: &OriginUrls) -> Result<Published, OrchestratorError> {
        published::read_published(self, cwd, commit, origin)
            .map_err(|e| OrchestratorError(format!("could not read which commits {REMOTE} has: {e}")))
    }

    /// PushError::Leaks when scan_secrets finds any in the scanned commits reachable from commit, and
    /// PushError::Failed when it cannot judge, as scan_secrets says, which also says what it writes beside
    /// report_path.
    fn refuse_leaks(
        &self,
        cwd: &str,
        commit: &str,
        base: &str,
        scanned: Scanned<'_>,
        report_path: &str,
    ) -> Result<(), PushError> {
        let leaks = self.scan_secrets(cwd, commit, base, scanned, report_path)?;
        if leaks.is_empty() {
            return Ok(());
        }
        Err(PushError::Leaks(LeaksFound { leaks, report_path: report_path.to_string() }))
    }

    /// The secrets gitleaks finds, and the `gitleaks:allow` comments added, in the scanned commits reachable from
    /// commit: those that scanned names. A merge's own content is what it adds beyond git's automatic merge of its
    /// parents (git's remerge diff), and a range holding a merge of three or more parents, of which git gives no such
    /// diff, is refused.
    ///
    /// The rules come from base, a commit before the change: its .gitleaks.toml (else gitleaks' defaults), each file
    /// it extends with `[extend] path`, in turn, and its .gitleaksignore (else none), and nothing the change holds, so
    /// that the change cannot allowlist itself. The diffs are git's own by default: no setting, attribute, ref or
    /// graft of the user's or the clone's changes them. A change git diffs as binary is left out on purpose, and nothing
    /// catches a secret in it. git does so when either side of a file's change has a NUL in its first 8000 bytes or is
    /// larger than 512 MiB. So a text file replacing a binary one goes unread too. gitleaks skips such a change before
    /// any rule runs, path rules and its own `pkcs12-file` rule included, and the comment check never reads it, so a
    /// `.p12` keystore, or a key or `gitleaks:allow` comment in such a change, goes unreported (TODO.md, "The secret scan
    /// does not look inside a change git diffs as binary").
    /// gitleaks honours a `gitleaks:allow` comment silently, so each one an added line holds is a Leak of its own.
    /// gitleaks runs with --redact and writes its JSON report to report_path, a path in the run's directory, beside
    /// the .gitleaksignore copy, the rules directory and, during the scan, the repository it reads the commits from.
    ///
    /// Errors, failing closed: git cannot read base or the range; base's rules cannot be taken whole from base (a
    /// file in the chain is no TOML, extends what base lacks or what leaves the repository, or is a symbolic link) or
    /// its .gitleaksignore is a symbolic link; the range holds an octopus merge; or gitleaks cannot be started, exits
    /// other than 0 or 1, writes no report or one that is not a list of findings, exits 1 with an empty one, as it
    /// does when it cannot load its config, or did not read all that the scanned commits add, as when its git dies or
    /// prints a warning.
    fn scan_secrets(
        &self,
        cwd: &str,
        commit: &str,
        base: &str,
        scanned: Scanned<'_>,
        report_path: &str,
    ) -> Result<Vec<Leak>, OrchestratorError> {
        scan::scan_secrets(self, cwd, commit, base, scanned, report_path)
    }

    /// The secrets gitleaks finds in text, which the run is about to post where the repository's readers see it (a pull
    /// request's title and description, a reply in a review thread): each Leak's file and commit empty, its line
    /// text's, from 1, and its fingerprint gitleaks' `:<rule>:<line>`, which a .gitleaksignore can list, and which
    /// names no text: such a line exempts that rule on that line of every text scanned with those rules, of every run.
    /// The report, and a rule that goes by a file's path, see the text as a file named posted-text. The rules are
    /// base's, taken as scan_secrets takes them, so that a commit after base cannot allowlist the text; a
    /// `gitleaks:allow` in text hides nothing. gitleaks runs with --redact and writes its JSON report to report_path, a
    /// path in the run's directory, beside the rules it reads, which are the files scan_secrets writes there. An empty
    /// text has no secret; nothing runs for it, and nothing is written.
    ///
    /// Errors, failing closed: base's rules cannot be taken whole from base, as for scan_secrets, the error saying so
    /// and nothing of what it leaves undone; or gitleaks is missing or too old (gitleaks_problem), git cannot commit
    /// text for it, or it does not read all of text, exits other than 0 or 1, writes no report or one that is not a
    /// list of findings, or exits 1 with an empty one.
    fn scan_text(&self, cwd: &str, text: &str, base: &str, report_path: &str) -> Result<Vec<Leak>, OrchestratorError> {
        scan::scan_text(self, cwd, text, base, report_path)
    }

    /// Ok when scan_text, given the same cwd, text, base and report_path, finds no secret in text, which may then be
    /// posted. Errors, for the caller to open with what was not posted: the scan cannot run, as scan_text says; or it
    /// finds a secret, the error listing each finding's line, rule and fingerprint, never the secret, and ending with
    /// remedy, what the human is to do about it. text_name is what the findings call text: "the reply".
    fn refuse_secret_in_text(
        &self,
        cwd: &str,
        text: &str,
        base: &str,
        report_path: &str,
        text_name: &str,
        remedy: &str,
    ) -> Result<(), OrchestratorError> {
        let leaks = self.scan_text(cwd, text, base, report_path)?;
        if leaks.is_empty() {
            return Ok(());
        }
        let found: String = leaks
            .iter()
            .map(|leak| {
                format!("\n- line {} of {text_name}: {} (fingerprint `{}`)", leak.line, leak.rule, leak.fingerprint)
            })
            .collect();
        Err(OrchestratorError(format!(
            "gitleaks found what it takes for a secret in it (report: {report_path}):{found}\n{remedy}"
        )))
    }

    /// The commit origin's branch is at; None when origin has no such branch.
    fn remote_branch_commit(&self, cwd: &str, branch: &str) -> Result<Option<String>, OrchestratorError> {
        let git_ref = format!("refs/heads/{branch}");
        let out = origin_read(self, cwd, &["ls-remote", REMOTE, &git_ref], None)?;
        // ls-remote matches its pattern against the end of each ref's name, so the exact name is picked out.
        Ok(out.lines().find_map(|line| {
            let (commit, name) = line.split_once('\t').unwrap_or((line, ""));
            (name == git_ref).then(|| commit.to_string())
        }))
    }

    /// origin's default branch, the one its HEAD names, as origin answers now. Errors: origin cannot be asked, or its
    /// HEAD names no branch, as for an empty origin.
    fn origin_default_branch(&self, cwd: &str) -> Result<String, OrchestratorError> {
        let out = origin_read(self, cwd, &["ls-remote", "--symref", REMOTE, "HEAD"], None)?;
        // A symref's line is `ref: refs/heads/<branch>\tHEAD`; the line after it is the commit's.
        let named = out.lines().find_map(|line| line.strip_prefix("ref: ")?.strip_suffix("\tHEAD"));
        match named.and_then(|r| r.strip_prefix("refs/heads/")) {
            Some(branch) if !branch.is_empty() => Ok(branch.to_string()),
            _ => Err(OrchestratorError(format!("{REMOTE}'s HEAD names no branch"))),
        }
    }

    /// The name of origin's branch that the local branch's upstream is set to; None when the branch has no upstream,
    /// or one on another remote, or there is no such local branch. Read from this clone's config, origin unasked: the
    /// branch named may be gone from origin.
    fn origin_upstream(&self, cwd: &str, branch: &str) -> Result<Option<String>, OrchestratorError> {
        let format = "--format=%(upstream:remotename) %(upstream:remoteref)";
        let out = self.git(cwd, &["for-each-ref", format, &format!("refs/heads/{branch}")])?;
        Ok(out.trim_end().split_once(' ').and_then(|(remote, git_ref)| {
            (remote == REMOTE).then(|| git_ref.strip_prefix("refs/heads/")).flatten().map(String::from)
        }))
    }

    /// Set the local branch's upstream to origin's branch of its name, whether or not this clone has a tracking ref
    /// for it, and have a pull of it rebase where branch.autoSetupRebase asks that of such a branch. Errors: git
    /// cannot read or write the clone's config; the upstream may be half set then.
    fn track_origin_branch(&self, cwd: &str, branch: &str) -> Result<(), OrchestratorError> {
        // Not `git branch --set-upstream-to`, which needs the tracking ref: a clone of a single branch keeps none for
        // the others.
        self.git(cwd, &["config", &format!("branch.{branch}.remote"), REMOTE])?;
        self.git(cwd, &["config", &format!("branch.{branch}.merge"), &format!("refs/heads/{branch}")])?;
        // Status 1, the setting unset, prints nothing.
        let args = ["config", "--get", "branch.autoSetupRebase"];
        let proc = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
        let asked = if proc.status == 1 { String::new() } else { checked(self, &git_argv(cwd, &args), proc)? };
        if ["always", "remote"].contains(&asked.trim()) {
            self.git(cwd, &["config", &format!("branch.{branch}.rebase"), "true"])?;
        }
        Ok(())
    }

    /// Delete origin's branch while it is at commit; the lease fails the push if anyone pushed since. It sends nothing,
    /// no tag either where push.followTags is set.
    fn delete_remote_branch_at(&self, cwd: &str, branch: &str, commit: &str) -> Result<(), OrchestratorError> {
        let git_ref = format!("refs/heads/{branch}");
        let lease = format!("--force-with-lease={git_ref}:{commit}");
        let args = ["push", "--quiet", "--no-follow-tags", &lease, REMOTE, "--delete", &git_ref];
        git_timed(self, cwd, &args, NETWORK_TIMEOUT).map(drop)
    }

    /// Drop `origin/<branch>`, which outlives the branch on origin until a fetch prunes it; none is no error.
    fn delete_tracking_ref(&self, cwd: &str, branch: &str) -> Result<(), OrchestratorError> {
        self.git(cwd, &["update-ref", "-d", &tracking_ref(branch)]).map(drop)
    }

    /// The commit the local branch is at; None when there is no such branch.
    fn branch_commit(&self, cwd: &str, branch: &str) -> Result<Option<String>, OrchestratorError> {
        let git_ref = format!("refs/heads/{branch}");
        let args = ["rev-parse", "-q", "--verify", git_ref.as_str()];
        let proc = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
        if proc.status == 1 {
            return Ok(None);
        }
        Ok(Some(checked(self, &git_argv(cwd, &args), proc)?.trim().to_string()))
    }

    /// Whether this clone has commit.
    fn has_commit(&self, cwd: &str, commit: &str) -> Result<bool, OrchestratorError> {
        git_test(self, cwd, &["rev-parse", "-q", "--verify", &format!("{commit}^{{commit}}")])
    }

    /// Whether commit is of or one of its ancestors.
    fn is_ancestor(&self, cwd: &str, commit: &str, of: &str) -> Result<bool, OrchestratorError> {
        git_test(self, cwd, &["merge-base", "--is-ancestor", commit, of])
    }

    /// How many commits the local branch has that commit lacks. Errors: git fails, or prints what is no count.
    fn commits_beyond(&self, cwd: &str, commit: &str, branch: &str) -> Result<u64, OrchestratorError> {
        let range = format!("{commit}..refs/heads/{branch}");
        let out = self.git(cwd, &["rev-list", "--count", &range])?;
        let count = out.trim();
        match count.parse() {
            Ok(n) if count.bytes().all(|b| b.is_ascii_digit()) => Ok(n),
            _ => Err(OrchestratorError(format!("git rev-list --count {range} printed {count:?}, not a count"))),
        }
    }

    /// Have the local branch at commit, a full commit id, wherever it was, or make it there. Errors: git refuses, as
    /// for a branch that a worktree has checked out.
    fn move_branch(&self, cwd: &str, branch: &str, commit: &str) -> Result<(), OrchestratorError> {
        // `^{commit}` as in push_branch: git takes a bare id for the name of a ref first.
        self.git(cwd, &["branch", "--quiet", "--force", branch, &format!("{commit}^{{commit}}")]).map(drop)
    }

    /// Delete the local branch, whether or not it is merged.
    fn delete_branch(&self, cwd: &str, branch: &str) -> Result<(), OrchestratorError> {
        // -D: -d checks the branch against HEAD or its upstream, not its pull request, so it refuses a squash merge.
        self.git(cwd, &["branch", "--quiet", "-D", branch]).map(drop)
    }

    /// Check commit out, on a detached HEAD, in a new worktree of cwd's repository at path.
    fn add_worktree(&self, cwd: &str, path: &str, commit: &str) -> Result<(), OrchestratorError> {
        self.git(cwd, &["worktree", "add", "--detach", path, commit]).map(drop)
    }

    /// Check branch out in a new worktree of cwd's repository at path, the local branch first brought to origin's:
    /// fetched, then made there when there is no local branch, or moved there when the local one is behind it; a local
    /// branch with commits origin's lacks is kept as it is. Errors: the fetch fails; the local branch and origin's
    /// have diverged; git refuses the worktree, as for a path already taken or a branch checked out elsewhere.
    fn add_branch_worktree(&self, cwd: &str, path: &str, branch: &str) -> Result<(), OrchestratorError> {
        let upstream = self.fetch(cwd, branch)?;
        if let Some(local) = self.branch_commit(cwd, branch)? {
            if !git_test(self, cwd, &["merge-base", "--is-ancestor", &upstream, &local])? {
                if !git_test(self, cwd, &["merge-base", "--is-ancestor", &local, &upstream])? {
                    return Err(OrchestratorError(format!(
                        "{branch} and {REMOTE}/{branch} have diverged in {cwd}; reconcile them first"
                    )));
                }
                self.move_branch(cwd, branch, &upstream)?;
            }
        } else {
            // From the ref, which git sets as the new branch's upstream.
            self.git(cwd, &["branch", "--quiet", branch, &tracking_ref(branch)])?;
        }
        self.git(cwd, &["worktree", "add", "--quiet", path, branch]).map(drop)
    }

    /// Whether cwd's repository has a remote named origin: git names its URL. Any exit of git's but 0 counts as
    /// none, as outside a repository. Errors: git cannot be run, or runs out of time (run's).
    fn has_origin(&self, cwd: &str) -> Result<bool, OrchestratorError> {
        Ok(self.git_run(cwd, &["remote", "get-url", REMOTE], DEFAULT_TIMEOUT)?.status == 0)
    }

    /// The URLs git reaches origin by in cwd, a directory of a repository, now; None when that has no remote named
    /// origin. A linked worktree can have others than its checkout (git's extensions.worktreeConfig). Errors: git
    /// fails, or prints a URL that is not UTF-8.
    fn origin_urls(&self, cwd: &str) -> Result<Option<OriginUrls>, OrchestratorError> {
        read_origin_urls(self, cwd, cwd)
    }

    /// The path of the directory at path without symbolic links; None when no directory is there. Errors: there is one
    /// that cannot be entered, or it cannot be told, as when the host cannot be reached.
    fn physical_dir(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        let script = format!("if cd -P -- \"$1\"; then pwd -P; exit; fi; p=$1; {}", why_not_entered());
        let proc = self.run(&["sh", "-c", &script, "_", path], None, DEFAULT_TIMEOUT)?;
        match proc.status {
            // Only pwd's own newline goes: a name may end in white space.
            0 => Ok(Some(proc.stdout.strip_suffix('\n').unwrap_or(&proc.stdout).to_string())),
            MISSING_FILE_STATUS | NOT_A_DIRECTORY_STATUS => Ok(None),
            _ => Err(OrchestratorError(format!("resolving {path}: {}", proc.stderr.trim()))),
        }
    }

    /// The worktrees of cwd's repository whose directory is still there, the main checkout first, in the order git
    /// lists them: each one's path without symbolic links, or as git lists it when it cannot be entered, and the branch
    /// checked out in it, None on a detached HEAD. Git keeps the path a worktree was added at, which leads through a
    /// link once the project was moved and a link left in its place.
    fn listed_worktrees(&self, cwd: &str) -> Result<Vec<(String, Option<String>)>, OrchestratorError> {
        let out = self.git(cwd, &["worktree", "list", "--porcelain"])?;
        let mut listed = vec![];
        // One record per worktree, separated by a blank line; "prunable" marks one whose directory is gone.
        for record in out.split("\n\n").filter(|record| !record.lines().any(|line| line.starts_with("prunable"))) {
            let field = |key: &str| record.lines().find_map(|line| line.strip_prefix(key));
            if let Some(path) = field("worktree ") {
                let branch = field("branch ").map(|b| b.strip_prefix("refs/heads/").unwrap_or(b).to_string());
                listed.push((path, branch));
            }
        }
        let paths: Vec<&str> = listed.iter().map(|(path, _)| *path).collect();
        let physical = self.physical_dirs(&paths)?;
        Ok(physical.into_iter().zip(listed).map(|(path, (_, branch))| (path, branch)).collect())
    }

    /// Each of paths, in their order, without symbolic links, or as given when it cannot be entered.
    fn physical_dirs(&self, paths: &[&str]) -> Result<Vec<String>, OrchestratorError> {
        // Each path ends at a NUL, which no path holds.
        let script = "for d; do (cd -P -- \"$d\" 2>/dev/null && p=$(pwd -P) || p=$d; printf '%s\\000' \"$p\"); done";
        let argv = [&["sh", "-c", script, "_"], paths].concat();
        let out = self.check(&argv, None, DEFAULT_TIMEOUT)?;
        Ok(out.split_terminator('\0').map(String::from).collect())
    }

    /// The branches a rebase or a bisect under way in each of the worktrees at trees works on, in trees' order: git
    /// lists such a worktree as detached, yet refuses to delete them. None for a tree git cannot read.
    fn branches_in_progress(&self, trees: &[&str]) -> Result<Vec<Vec<String>>, OrchestratorError> {
        // The files git itself reads for this (branch.c, wt-status.c): full ref names but for BISECT_START's. Each
        // tree's end at a NUL.
        let script = "for d; do if g=$(git -C \"$d\" rev-parse --absolute-git-dir 2>/dev/null); then \
                      for f in rebase-merge/head-name rebase-merge/update-refs rebase-apply/head-name; do \
                      [ ! -f \"$g/$f\" ] || cat -- \"$g/$f\"; done; \
                      [ ! -f \"$g/BISECT_START\" ] || printf 'refs/heads/%s\\n' \"$(cat -- \"$g/BISECT_START\")\"; \
                      fi; printf '\\000'; done";
        let out = self.check(&[&["sh", "-c", script, "_"], trees].concat(), None, DEFAULT_TIMEOUT)?;
        let branches = |of_tree: &str| {
            of_tree.lines().filter_map(|line| line.strip_prefix("refs/heads/")).map(String::from).collect()
        };
        Ok(out.split_terminator('\0').map(branches).collect())
    }

    /// Whether path is a worktree of cwd's repository, registered and still there.
    fn is_worktree(&self, cwd: &str, path: &str) -> Result<bool, OrchestratorError> {
        Ok(self.worktree_at(cwd, path)?.is_some())
    }

    /// The worktree of cwd's repository at path, by its path without symbolic links; None when there is none
    /// registered, or its directory is gone. Errors: git's, and physical_dir's.
    fn worktree_at(&self, cwd: &str, path: &str) -> Result<Option<String>, OrchestratorError> {
        let Some(physical) = self.physical_dir(path)? else { return Ok(None) };
        let there = self.listed_worktrees(cwd)?.iter().any(|(listed, _)| *listed == physical);
        Ok(there.then_some(physical))
    }

    /// Remove the worktree at path; without force, git refuses one with changes it would lose.
    fn remove_worktree(&self, cwd: &str, path: &str, force: bool) -> Result<(), OrchestratorError> {
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(path);
        self.git(cwd, &args).map(drop)
    }

    /// Remove the worktree at path without force, as remove_worktree, but with git's refusal (a locked worktree, a
    /// submodule, changes it would lose) an answer: Ok(Some(git's message)), the worktree still there; Ok(None) once
    /// removed. Errors: git cannot be run to its end (it does not start, runs out of time, or is interrupted).
    fn try_remove_worktree(&self, cwd: &str, path: &str) -> Result<Option<String>, OrchestratorError> {
        let proc = self.git_run(cwd, &["worktree", "remove", path], DEFAULT_TIMEOUT)?;
        Ok((proc.status != 0).then(|| proc.stderr.trim().to_string()))
    }

    /// Forget the worktrees of cwd's repository whose directory is gone, as `git worktree prune`: git then no longer
    /// counts their branches as checked out. Errors: as Host::git's.
    fn prune_worktrees(&self, cwd: &str) -> Result<(), OrchestratorError> {
        self.git(cwd, &["worktree", "prune"]).map(drop)
    }

    /// The branches git will not delete since a worktree of the repository, the main checkout included, holds them,
    /// each with the paths of all that do, as worktree_at gives them, at least one, in the order git lists them: the
    /// one checked out there, and those a rebase or a bisect under way there works on. A worktree whose directory is
    /// gone (git marks it prunable) holds nothing here, as is_worktree has it; gone_worktree_holding finds it.
    fn checked_out_branches(&self, cwd: &str) -> Result<IndexMap<String, Vec<String>>, OrchestratorError> {
        let listed = self.listed_worktrees(cwd)?;
        let trees: Vec<&str> = listed.iter().map(|(path, _)| path.as_str()).collect();
        let in_progress = self.branches_in_progress(&trees)?;
        let mut branches: IndexMap<String, Vec<String>> = IndexMap::new();
        for ((path, checked_out), worked_on) in listed.iter().zip(in_progress) {
            for branch in checked_out.iter().cloned().chain(worked_on) {
                branches.entry(branch).or_default().push(path.clone());
            }
        }
        Ok(branches)
    }

    /// Where a worktree of cwd's repository was whose directory is gone, but which git still has registered as holding
    /// branch, in the ways checked_out_branches names, and so does not delete it; None when there is none.
    fn gone_worktree_holding(&self, cwd: &str, branch: &str) -> Result<Option<String>, OrchestratorError> {
        // What git keeps of each linked worktree (gitrepository-layout(5)): gitdir names its .git file, relative to
        // the entry with worktree.useRelativePaths.
        let script = "cd -- \"$1\" && c=$(git rev-parse --git-common-dir) || exit 1; r=refs/heads/$2; \
                      for g in \"$c\"/worktrees/*; do [ -f \"$g/gitdir\" ] || continue; \
                      t=$(cat -- \"$g/gitdir\"); case $t in /*) ;; *) t=$g/$t;; esac; [ -e \"$t\" ] && continue; \
                      if grep -qxF -e \"ref: $r\" \"$g/HEAD\" || grep -qxF -e \"$2\" \"$g/BISECT_START\" || \
                      grep -qxF -e \"$r\" \"$g/rebase-merge/head-name\" \"$g/rebase-merge/update-refs\" \
                      \"$g/rebase-apply/head-name\"; then printf '%s\\n' \"${t%/.git}\"; break; fi 2>/dev/null; done";
        let out = self.check(&["sh", "-c", script, "_", cwd, branch], None, DEFAULT_TIMEOUT)?;
        Ok(out.strip_suffix('\n').map(String::from))
    }

    /// The branch checked out in the worktree at cwd, or the checkout there; None on a detached HEAD. Errors: git
    /// fails otherwise, as when cwd is no worktree.
    fn checked_out_branch(&self, cwd: &str) -> Result<Option<String>, OrchestratorError> {
        let args = ["symbolic-ref", "--quiet", "HEAD"];
        let proc = self.git_run(cwd, &args, DEFAULT_TIMEOUT)?;
        if proc.status == 1 {
            return Ok(None);
        }
        let git_ref = checked(self, &git_argv(cwd, &args), proc)?;
        let git_ref = git_ref.trim();
        Ok(Some(git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref).to_string()))
    }

    /// A gh command in cwd whose failure the caller interprets.
    fn gh_run(&self, cwd: &str, args: &[&str]) -> Result<Completed, OrchestratorError> {
        self.run(&gh_argv(cwd, args), None, NETWORK_TIMEOUT)
    }

    /// The page, https://HOST/OWNER/REPO, of the GitHub repository that gh finds at origin_url, origin's URL as `git
    /// remote get-url` gives it; None when there is none gh knows of, as for a path, another forge's URL or a
    /// repository gh's login cannot see. Asks GitHub. No error shows a login in origin_url
    /// (origin_urls::hiding_logins_of). Errors: GhError::Unusable when gh is missing or logged out;
    /// GhError::Failed, starting with ORIGIN_LOOKUP_FAILED, when gh gave no answer, as while GitHub cannot be reached.
    fn github_repository(&self, origin_url: &str) -> Result<Option<String>, GhError> {
        let failed = |e: OrchestratorError| GhError::Failed(OrchestratorError(format!("{ORIGIN_LOOKUP_FAILED}: {e}")));
        let argv = ["gh", "repo", "view", "--json", "url"];
        let exec = self
            .exec(&["sh", "-c", REMOTE_REPOSITORY], Some(format!("{origin_url}\n").as_bytes()), NETWORK_TIMEOUT)
            .map_err(|e| match e {
                // Its own error would show the whole script.
                ExecError::TimedOut(_) => {
                    OrchestratorError(format!("{} did not answer within {NETWORK_TIMEOUT} seconds", shlex_join(&argv)))
                }
                e => e.into(),
            })
            .map_err(failed)?;
        let proc = decoded(exec).map_err(failed)?;
        if proc.status != 0 && NO_REPOSITORY.iter().any(|said| proc.stderr.contains(said)) {
            return Ok(None);
        }
        let proc = hiding_logins_of(self, origin_url, &argv, proc);
        let answered = || {
            let (reply, out) = parsed_json(gh_printed(self, &argv, proc)?, "gh repo view")?;
            text(&reply, "url").map(String::from).map_err(|why| {
                GhError::Failed(OrchestratorError(format!("gh repo view printed {:?}: {why}", out.trim())))
            })
        };
        answered().map(Some).map_err(|e| match e {
            GhError::Failed(e) => failed(e),
            unusable => unusable,
        })
    }

    /// The pull request at url's state, head commit and closing time, as gh reports them. Errors: GhError::Unusable
    /// when gh is missing or logged out, GhError::Failed when it fails otherwise or prints what is not that.
    fn pull_request(&self, cwd: &str, url: &str) -> Result<PullRequest, GhError> {
        let (pr, out) = pr_view(self, cwd, url, "state,headRefOid,closedAt")?;
        // Each field read and judged in turn, so that the first one wrong is the one an error names.
        let parsed = (|| {
            let Some(state) = subscript(&pr, "state")?.as_str() else { return Ok(None) };
            let head = subscript(&pr, "headRefOid")?;
            let Some(head) = head.as_str() else {
                return Err(format!("headRefOid is {}, not a string", head.kind()));
            };
            if !is_commit_id(head) {
                return Ok(None);
            }
            let closed = subscript(&pr, "closedAt")?;
            if !(closed.is_null() || closed.as_str().is_some()) {
                return Ok(None);
            }
            let closed_at = closed.as_str().map(String::from);
            Ok(Some(PullRequest { state: state.to_string(), head_ref_oid: head.to_string(), closed_at }))
        })();
        pr_fields(url, &out, parsed)
    }

    /// The pull request at url's state, whether it is a draft, whether it can be merged and its body, as gh reports
    /// them. Errors: as pull_request's.
    fn pull_request_merge(&self, cwd: &str, url: &str) -> Result<PullRequestMerge, GhError> {
        let (pr, out) = pr_view(self, cwd, url, "state,isDraft,mergeable,body")?;
        // As pull_request reads its fields.
        let parsed = (|| {
            let Some(state) = subscript(&pr, "state")?.as_str() else { return Ok(None) };
            let Some(is_draft) = subscript(&pr, "isDraft")?.as_bool() else { return Ok(None) };
            let mergeable = subscript(&pr, "mergeable")?.as_str();
            let Some(mergeable) = mergeable.filter(|m| ["MERGEABLE", "CONFLICTING", "UNKNOWN"].contains(m)) else {
                return Ok(None);
            };
            let Some(body) = subscript(&pr, "body")?.as_str() else { return Ok(None) };
            let (state, mergeable, body) = (state.to_string(), mergeable.to_string(), body.to_string());
            Ok(Some(PullRequestMerge { state, is_draft, mergeable, body }))
        })();
        pr_fields(url, &out, parsed)
    }

    /// The pull request at url's state and whether it is a draft, as gh reports them, for the desktop app's badge.
    /// Errors: as pull_request's.
    fn pull_request_state(&self, cwd: &str, url: &str) -> Result<PullRequestState, GhError> {
        let (pr, out) = pr_view(self, cwd, url, "state,isDraft")?;
        // As pull_request reads its fields.
        let parsed = (|| {
            let Some(state) = subscript(&pr, "state")?.as_str() else { return Ok(None) };
            let Some(is_draft) = subscript(&pr, "isDraft")?.as_bool() else { return Ok(None) };
            Ok(Some(PullRequestState { state: state.to_string(), is_draft }))
        })();
        pr_fields(url, &out, parsed)
    }

    /// The pull request at url as it stands on its way to merged (WatchedPr), as gh reports it: for an open one, its
    /// head's checks and whether it conflicts, the files that do found by fetching its base and head branches from
    /// origin into the checkout at cwd; for a merged one, its merge commit's checks, read with a second gh call.
    /// Errors: GhError::Unusable when gh is missing or logged out, or for a merged one whose url is not a pull
    /// request's on a GitHub host (https://HOST/OWNER/REPO/pull/N); GhError::Failed when it fails otherwise or prints
    /// what is not that, or a fetch or git merge-tree fails.
    fn watched_pr(&self, cwd: &str, url: &str) -> Result<WatchedPr, GhError> {
        let fields = "state,mergeable,statusCheckRollup,mergeCommit,mergedAt,baseRefName,headRefName,headRefOid";
        let (pr, out) = pr_view(self, cwd, url, fields)?;
        let (mut watched, branches) = pr_fields(url, &out, read_watched_pr(&pr))?;
        match (&mut watched, branches) {
            (WatchedPr::Merged { commit, checks, .. }, _) => *checks = commit_checks(self, cwd, url, commit)?,
            (WatchedPr::Open { conflicting: Some(files), .. }, Some((base, head))) => {
                *files = conflicting_files(self, cwd, base, head)?;
            }
            _ => {}
        }
        Ok(watched)
    }

    /// The checks of head, a commit of the pull request at url, that failed, in the order GitHub lists them, each
    /// with what GitHub says of why (FailedCheck): one gh api graphql query, as for a merge commit's checks, and for
    /// each GitHub Actions job, a check whose URL is https://HOST/OWNER/REPO/actions/runs/RUN/job/JOB, a `gh run view
    /// --log-failed` of that job. A log gh fails to give does not fail the call: its FailedCheck says why instead.
    /// Errors: as the query's, GhError::Unusable for a url that is not https://HOST/OWNER/REPO/pull/N.
    fn failed_checks(&self, cwd: &str, url: &str, head: &str) -> Result<Vec<FailedCheck>, GhError> {
        let nodes = rollup_nodes(self, cwd, url, head, "its head")?;
        let mut failed = vec![];
        for node in nodes {
            // Only a StatusContext has a description; the query asks a CheckRun for none.
            let description = || -> Result<Option<String>, String> {
                match subscript(&node, "__typename")?.as_str() {
                    Some("StatusContext") => Ok(optional_text(&node, "description")?.map(String::from)),
                    _ => Ok(None),
                }
            };
            let parsed = check(&node).and_then(|c| Ok((c, description()?)));
            let (check, description) = parsed.map_err(|why| {
                GhError::Failed(OrchestratorError(format!("gh api graphql for the checks of {head} printed {why}")))
            })?;
            if check.outcome != CheckOutcome::Failed {
                continue;
            }
            let log = check.url.as_deref().and_then(actions_job).map(|(repo, run, job)| {
                let args = ["run", "view", run, "--job", job, "--log-failed", "--repo", &repo];
                match self.gh_run(cwd, &args).and_then(|proc| checked(self, &gh_argv(cwd, &args), proc)) {
                    Ok(out) => log_tail(&out),
                    Err(e) => format!("(gh could not give the log: {e})"),
                }
            });
            let description = description.filter(|said| !said.is_empty());
            failed.push(FailedCheck { name: check.name, url: check.url, description, log });
        }
        Ok(failed)
    }

    /// The unresolved review threads of the pull request at url, in the order GitHub lists them, each comment with
    /// whether the run answers its author (ReviewComment::heeded): one gh api graphql query, REVIEW_THREADS_QUERY, then
    /// per user who wrote a comment one REST ask of their permission
    /// (https://docs.github.com/en/rest/collaborators/collaborators#get-repository-permissions-for-a-user), asked once
    /// per user per call; a user GitHub does not know (HTTP 404) does not write. bots are the logins of the bot
    /// accounts whose comment that opens a thread is heeded without that ask (RunState::review_bots), each matched as
    /// named_bot says; a user is never taken for one. Only the pull request's last 100 threads are read, and the last
    /// 100 comments of each.
    /// Errors: GhError::Unusable when gh is missing or logged out, or for a url that is not
    /// https://HOST/OWNER/REPO/pull/N; GhError::Failed when it fails otherwise, or prints what is not that.
    fn review_threads(&self, cwd: &str, url: &str, bots: &[String]) -> Result<Vec<ReviewThread>, GhError> {
        let Some((gh_host, owner, repo, number)) = pr_repo(url) else {
            return Err(not_a_pr_url(url, "its review threads"));
        };
        let what = format!("gh api graphql for the review threads of {url}");
        let vars = [("owner", Var::Text(owner)), ("repo", Var::Text(repo)), ("number", Var::Int(number))];
        let (reply, out) = gh_graphql(self, cwd, gh_host, REVIEW_THREADS_QUERY, &vars, &what)?;
        let mut threads = review_thread_nodes(&reply, bots)
            .map_err(|why| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim()))))?;
        let heeded = threads.iter_mut().flat_map(|(thread, users)| {
            thread.comments.iter_mut().map(|comment| &mut comment.heeded).zip(std::mem::take(users))
        });
        mark_writers(self, cwd, gh_host, owner, repo, heeded)?;
        Ok(threads.into_iter().map(|(thread, _)| thread).collect())
    }

    /// Post body as a reply in the review thread whose GraphQL node id is thread, of the pull request at url, with gh
    /// (the addPullRequestReviewThreadReply mutation); returns the reply's node id. The thread is left as it was,
    /// resolved or not. Errors: as review_threads', GhError::Failed also for a reply that names no comment.
    fn reply_to_thread(&self, cwd: &str, url: &str, thread: &str, body: &str) -> Result<String, GhError> {
        let Some((gh_host, ..)) = pr_repo(url) else {
            return Err(not_a_pr_url(url, "a review thread's reply"));
        };
        let what = format!("gh api graphql for a reply in review thread {thread}");
        let vars = [("thread", Var::Text(thread)), ("body", Var::Text(body))];
        let (reply, out) = gh_graphql(self, cwd, gh_host, REPLY_MUTATION, &vars, &what)?;
        let parsed = (|| {
            let added = subscript(subscript(&reply, "data")?, "addPullRequestReviewThreadReply")?;
            text(subscript(added, "comment")?, "id").map(String::from)
        })();
        parsed.map_err(|why| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim()))))
    }

    /// Issue number of the repository gh resolves in cwd, as `run --issue` takes it (Issue): one `gh issue view`, one
    /// REST ask of the repository for its default branch, the issue's comments over REST, every page of them, and per
    /// user who wrote its body or a comment one REST ask of their permission, asked once per user, as review_threads
    /// asks it. Errors: GhError::Unusable when gh is missing or logged out; GhError::Failed when it fails otherwise,
    /// as for an issue the repository does not have or a number that is a pull request's, or prints what is not issue
    /// number, each naming the gh command.
    fn issue(&self, cwd: &str, number: u64) -> Result<Issue, GhError> {
        let n = number.to_string();
        let what = format!("gh issue view {n}");
        let args = ["issue", "view", &n, "--json", "number,title,body,author,state,url"];
        let (reply, out) = gh_json(self, cwd, &args, &what)?;
        let printed =
            |why: String| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim())));
        let (mut issue, author) = read_issue(&reply).map_err(printed)?;
        if issue.number != number {
            return Err(printed(format!("number is {}, not {number}", issue.number)));
        }
        let Some((gh_host, owner, repo, _)) = repo_page(&issue.url, "issues").filter(|page| page.3 == n) else {
            return Err(printed(format!(
                "url {:?} is not issue {number}'s page, https://HOST/OWNER/REPO/issues/{number}",
                issue.url
            )));
        };
        let path = format!("repos/{owner}/{repo}");
        let what = format!("gh api {path}");
        let (reply, out) = gh_json(self, cwd, &["api", "--hostname", gh_host, &path], &what)?;
        issue.default_branch = text(&reply, "default_branch")
            .map_err(|why| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim()))))?
            .to_string();
        // gh issue view gives a comment's author as its login alone, so a bot's comment would pass for its login's;
        // REST gives each author's account type.
        let path = format!("repos/{owner}/{repo}/issues/{n}/comments");
        let args = ["api", "--hostname", gh_host, "--paginate", &path, "--jq", ISSUE_COMMENTS_JQ];
        let out = gh_out(self, cwd, &args)?;
        let mut users = vec![author];
        for line in out.lines().filter(|line| !line.trim().is_empty()) {
            let (comment, user) = read_issue_comment(line).map_err(|why| {
                GhError::Failed(OrchestratorError(format!("gh api {path} printed {:?}: {why}", line.trim())))
            })?;
            issue.comments.push(comment);
            users.push(user);
        }
        let texts = std::iter::once(&mut issue.body).chain(issue.comments.iter_mut());
        mark_writers(self, cwd, gh_host, owner, repo, texts.map(|said| &mut said.by_writer).zip(users))?;
        Ok(issue)
    }

    /// The open issues with label of the repository gh resolves in cwd, oldest first, at most ISSUE_LIST_LIMIT of
    /// them: one `gh issue list`, which writes nothing. Errors: GhError::Unusable when gh is missing or logged out;
    /// GhError::Failed when it fails otherwise, as in a directory with no GitHub repository, or prints what is not
    /// such a list, naming the command.
    fn labelled_issues(&self, cwd: &str, label: &str) -> Result<Vec<ListedIssue>, GhError> {
        let limit = ISSUE_LIST_LIMIT.to_string();
        let what = format!("gh issue list --label {}", shlex_join(&[label]));
        let args = [
            "issue",
            "list",
            "--label",
            label,
            "--state",
            "open",
            // gh lists the newest first otherwise, so that the limit would leave out the oldest.
            "--search",
            "sort:created-asc",
            "--limit",
            &limit,
            "--json",
            LISTED_ISSUE_FIELDS,
        ];
        let (reply, out) = gh_json(self, cwd, &args, &what)?;
        let printed =
            |why: String| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim())));
        let Value::Array(nodes) = &reply else {
            return Err(printed(format!("{} where an array of issues belongs", reply.kind())));
        };
        let mut issues = nodes.iter().map(read_listed_issue).collect::<Result<Vec<_>, _>>().map_err(printed)?;
        // A stable sort, so that issues opened in the same second keep gh's order.
        issues.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        Ok(issues)
    }

    /// Make body the description of the pull request at url, with gh.
    fn edit_pr_body(&self, cwd: &str, url: &str, body: &str) -> Result<(), OrchestratorError> {
        self.check(&gh_argv(cwd, &["pr", "edit", url, "--body-file", "-"]), Some(body), NETWORK_TIMEOUT).map(drop)
    }

    /// Take the pull request at url out of draft, with gh.
    fn mark_pr_ready(&self, cwd: &str, url: &str) -> Result<(), OrchestratorError> {
        self.check(&gh_argv(cwd, &["pr", "ready", url]), None, NETWORK_TIMEOUT).map(drop)
    }

    /// Open a pull request of head into base with gh, a draft when draft says so, and return its URL. Errors: gh
    /// fails, or prints no URL.
    fn create_pr(
        &self,
        cwd: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, OrchestratorError> {
        let mut args = vec!["pr", "create", "--base", base, "--head", head, "--title", title, "--body-file", "-"];
        if draft {
            args.push("--draft");
        }
        let out = self.check(&gh_argv(cwd, &args), Some(body), NETWORK_TIMEOUT)?;
        match out.split_whitespace().last() {
            Some(url) => Ok(url.to_string()),
            None => Err(OrchestratorError(format!("gh pr create printed no URL for {head}"))),
        }
    }

    /// Each run under the project at cwd as its state.json reads back (SavedRun), its age measured by this host's own
    /// clock, the one that stamped the file, so clock skew between the machines involved cannot shift it. A run whose
    /// directory is removed while the runs are read, as prune removes one, is among them or not, never an error; one
    /// of a format this engine does not read, or not UTF-8 JSON naming its run, is among them, as unreadable
    /// (SavedRun::read), and so is a copy of a run's directory, whose state.json names the run it was copied from:
    /// each run is the one its directory is named for. A run directory whose name is not UTF-8 names no run, so it is
    /// left out, here and in every listing of runs, list's included; run_dirs_not_utf8 gives it, for a sweep to say so.
    /// Errors: a state.json that is still there cannot be stat'ed or read.
    fn run_states(&self, cwd: &str) -> Result<Vec<SavedRun>, OrchestratorError> {
        run_states_in(self, cwd, RUNS_DIR)
    }

    /// The other runs of the project at cwd whose key (crate::state::run_key) is that of the run run_id, each as its
    /// directory's name, worded as run_dirs_not_utf8 words one: normally none, as a run's key is random. A run
    /// directory without a state.json counts too. Errors: the host cannot be asked.
    fn other_runs_with_key(&self, cwd: &str, run_id: &str) -> Result<Vec<String>, OrchestratorError> {
        saved_runs::others_with_key(self, cwd, run_id)
    }

    /// The run of the project at cwd whose id is run_id, as run_states gives each, reading only its state.json; None
    /// when it has none. Errors: as run_states'.
    fn run_state(&self, cwd: &str, run_id: &str) -> Result<Option<SavedRun>, OrchestratorError> {
        saved_runs::state(self, cwd, run_id)
    }

    /// As run_states, but serve's view of the runs: a run whose directory, every link resolved, is not below the
    /// runs directory, links resolved, or whose state.json, links resolved, is not below its run directory, is left
    /// out, as a run without a state.json is; so is a run directory listed under a link's name rather than its own.
    /// The links are resolved on this host, as saved_runs::BELOW says. Errors: as run_states'.
    fn run_states_inside(&self, cwd: &str) -> Result<Vec<SavedRun>, OrchestratorError> {
        saved_runs::states_inside(self, cwd)
    }

    /// As run_state, but serve's view of the run, as run_states_inside's: None also for a run that view leaves out.
    /// Errors: as run_states'.
    fn run_state_inside(&self, cwd: &str, run_id: &str) -> Result<Option<SavedRun>, OrchestratorError> {
        saved_runs::state_inside(self, cwd, run_id)
    }

    /// The run directories of the project at cwd that hold a state.json but whose names are not UTF-8, which
    /// run_states and run_states_inside leave out: each as its path, cwd/RUNS_DIR/name, the name on one line that
    /// reads back to its bytes alone: each byte that is not UTF-8, and each byte of a control character, written as
    /// \xNN (two lowercase hex digits), so "x\xff" for the bytes x, 0xff, and a backslash as two. In the byte order
    /// of their names; none when there is no runs directory. Errors: the runs directory cannot be listed.
    fn run_dirs_not_utf8(&self, cwd: &str) -> Result<Vec<String>, OrchestratorError> {
        run_dirs_not_utf8_in(self, cwd, RUNS_DIR)
    }

    /// The log in which the harness named name keeps a session's token usage (crate::harness::SessionLog), found in
    /// the directory that the variable of its SessionLog::moved names here, or else in the home directory here, as it
    /// is on disk: whole for lines None, else only its last lines lines, of which at most TAIL_MAX_BYTES
    /// (print_unless_gone). None for a harness without one, a session id that is not a plain name, or no such file.
    /// Both are looked in since an agent in herdr has its pane's environment, not this one.
    fn session_log(&self, name: &str, session: &str, lines: Option<u32>) -> Result<Option<Vec<u8>>, OrchestratorError> {
        let Some(SessionLog { glob, moved, .. }) = harness(name).ok().and_then(|h| h.session_log) else {
            return Ok(None);
        };
        if session.is_empty() || !session.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
            return Ok(None);
        }
        // The variable's directory quoted, so that only the glob after it expands; nothing while it is unset or empty.
        let (moved, moved_glob) = moved
            .map_or((String::new(), ""), |(variable, glob)| (format!("${{{variable}:+\"${variable}\"/$2}}"), glob));
        let script = format!(
            "cd -- \"$HOME\" || exit 1; for f in {moved} $1; do [ -f \"$f\" ] || continue; {}; exit 0; done; \
             exit {MISSING_FILE_STATUS}",
            print_unless_gone("$f", lines)
        );
        let [glob, moved_glob] = [glob, moved_glob].map(|glob| glob.replace("{session}", session));
        let proc = self.run_verbatim(&["sh", "-c", &script, "_", &glob, &moved_glob], None, DEFAULT_TIMEOUT)?;
        if proc.status == MISSING_FILE_STATUS {
            return Ok(None);
        }
        checked(self, &["sh", "-c", &script], proc).map(Some)
    }

    /// The metrics.json of each run of the project at cwd that has one, and of each run forget_run deleted that had
    /// one, oldest run first (by run id). Errors: one that is not JSON, or the archive of the forgotten runs' cannot be
    /// read or holds a line that is not JSON.
    fn run_metrics(&self, cwd: &str) -> Result<Vec<Value>, OrchestratorError> {
        saved_runs::metrics(self, cwd)
    }

    /// Delete the directory of the run of the project at cwd whose id is run_id, and everything in it; nothing when
    /// it is not there. Errors: run_id is not a plain name (crate::paths::plain_name), so that it could name a
    /// directory outside the runs directory; or the directory cannot be deleted, part of it then perhaps gone.
    fn remove_run_dir(&self, cwd: &str, run_id: &str) -> Result<(), OrchestratorError> {
        saved_runs::remove_dir(self, cwd, run_id)
    }

    /// Delete the directory of the run of the project at cwd whose id is run_id, keeping its metrics: run_metrics
    /// gives the same records before and after. The run's metrics.json, when it has one, is added to an archive in
    /// the project first, unless a forget_run interrupted after that step already added it, so that forgetting a run
    /// again finishes the job. With scope Inside, the scope serve acts in, the metrics.json is read as read_inside
    /// reads it, and one that leads out of the run directory, or in a run directory that leads out of the runs
    /// directory, counts as none: nothing is archived, so its record leaves run_metrics, and the run is still
    /// forgotten. With Every, links are followed. Forgets of other runs of the project at the same time keep their
    /// lines too. Whether the run may be deleted is the caller's to decide. Errors: run_id is not a
    /// plain name, before anything is read; the metrics.json or the archive cannot be read, the metrics.json is not
    /// JSON, or the archive cannot be written (the directory then stays); or remove_run_dir's.
    fn forget_run(&self, cwd: &str, run_id: &str, scope: RunScope) -> Result<(), OrchestratorError> {
        saved_runs::forget(self, cwd, run_id, scope)
    }

    /// The files in a run directory, oldest first, those of one time by name, except state.json and write's temporary
    /// files; none for a directory that is not there. A file removed while the directory is listed, as a running
    /// run removes some, is in the list or not, never an error. Errors: stat fails on a file that is still there, or
    /// prints what is not a time and a size.
    fn run_files(&self, run_dir: &str) -> Result<Vec<RunFile>, OrchestratorError> {
        saved_runs::files(self, run_dir)
    }

    /// As run_files, but only what stays inside the run directory, as serve shows it to the desktop app: a file whose
    /// path, every link resolved, is not in run_dir, links resolved, is left out, and a run_dir that, links resolved,
    /// is not in its parent directory, the runs directory, links resolved, lists none. The links are resolved on this
    /// host, as saved_runs::BELOW says. Errors: as run_files'.
    fn run_files_inside(&self, run_dir: &str) -> Result<Vec<RunFile>, OrchestratorError> {
        saved_runs::files_inside(self, run_dir)
    }

    /// The bytes of the file name, a plain name, in run_dir, if it stays inside the run directory as run_files_inside
    /// lists only those that do: all of them for lines None, else only those of its last lines lines, a line being what
    /// ends at a "\n" or the file's end (`tail -n`), and of those no more than TAIL_MAX_BYTES says, cut on this host so
    /// that no more crosses SSH. Outside, having read nothing, for a file that leads out or a run_dir that does;
    /// Missing for a file not there, or removed before it is read. Errors: the file cannot be read.
    fn read_inside(&self, run_dir: &str, name: &str, lines: Option<u32>) -> Result<RunFileText, OrchestratorError> {
        saved_runs::read_inside(self, run_dir, name, lines)
    }
}

/// argv as an error names it: one line of sh (shlex_join), but for a command run through IN_DIR that command and, in
/// parentheses, its directory, as `gh pr ready 7 (in /proj)`. For reading only: sh does not take the second form.
pub(crate) fn command_text(argv: &[&str]) -> String {
    match argv {
        ["sh", "-c", IN_DIR, "_", dir, command @ ..] => format!("{} (in {})", shlex_join(command), path_text(dir)),
        _ => shlex_join(argv),
    }
}

/// proc's output, proc being argv run on host; Errors, naming argv (command_text), the SSH target if any, and proc's
/// standard error, when it exited with a status other than 0.
pub fn checked<H: Host + ?Sized, T>(host: &H, argv: &[&str], proc: Completed<T>) -> Result<T, OrchestratorError> {
    if proc.status == 0 {
        return Ok(proc.stdout);
    }
    let on = host.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
    Err(OrchestratorError(format!("{} failed{on}: {}", command_text(argv), proc.stderr.trim())))
}

/// checked for a git run in cwd, or a script argv's that runs git there: its error is without what may show a login
/// (origin_urls::hiding_logins).
pub(crate) fn checked_git<H: Host + ?Sized, T>(
    host: &H,
    cwd: &str,
    argv: &[&str],
    proc: Completed<T>,
) -> Result<T, OrchestratorError> {
    checked_script(host, cwd, argv, argv, proc)
}

/// checked_git for a script, argv, that runs one git command to tell of, git: its error names that in place of the
/// script.
fn checked_script<H: Host + ?Sized, T>(
    host: &H,
    cwd: &str,
    argv: &[&str],
    git: &[&str],
    proc: Completed<T>,
) -> Result<T, OrchestratorError> {
    checked(host, git, hiding_logins(host, cwd, argv, git, proc))
}

/// text with each "\r\n" and each lone "\r" made "\n": how the engine reads what a program printed (Host::run,
/// herdr) and a prompt file, so that what splits it into lines has one line end to split at, and a progress bar's
/// updates, each ended by a lone "\r", are lines of their own.
pub fn line_ends_as_lf(text: &str) -> String {
    if !text.contains('\r') {
        return text.to_string();
    }
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// The last CONSOLE_TAIL_LINES lines of text, each line ending at "\n", "\r\n" or a lone "\r" (line_ends_as_lf),
/// joined by "\n": the end of a log that is shown.
pub fn last_lines(text: &str) -> String {
    let text = line_ends_as_lf(text);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(CONSOLE_TAIL_LINES)..].join("\n")
}

/// argv as one line of sh that runs it, each word quoted by shlex_quote, between single spaces.
pub fn shlex_join<S: AsRef<str>>(argv: &[S]) -> String {
    argv.iter().map(|word| shlex_quote(word.as_ref())).collect::<Vec<_>>().join(" ")
}

/// word as sh reads it back as one word: as it is when it is not empty and holds
/// nothing but ASCII letters, digits and `_@%+=:,./-`, else in single quotes, a quote inside written `'"'"'`.
pub fn shlex_quote(word: &str) -> String {
    if !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c)) {
        return word.to_string();
    }
    format!("'{}'", word.replace('\'', "'\"'\"'"))
}

/// `git -C cwd args`.
fn git_argv<'a>(cwd: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut argv = vec!["git", "-C", cwd];
    argv.extend(args);
    argv
}

/// `gh args`, run in cwd through IN_DIR.
fn gh_argv<'a>(cwd: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut argv = vec!["sh", "-c", IN_DIR, "_", cwd, "gh"];
    argv.extend(args);
    argv
}

/// Host::git with timeout in seconds.
fn git_timed<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str], timeout: u64) -> Result<String, OrchestratorError> {
    checked(host, &git_argv(cwd, args), host.git_run(cwd, args, timeout)?)
}

/// git_timed for a command that reads stdin on its standard input.
fn git_with_stdin<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    args: &[&str],
    stdin: &str,
    timeout: u64,
) -> Result<String, OrchestratorError> {
    let argv = git_argv(cwd, args);
    checked_git(host, cwd, &argv, host.run(&argv, Some(stdin), timeout)?)
}

/// Host::git for a command that reads origin, run through ORIGIN_READ with NETWORK_TIMEOUT. Its failure names the git
/// command, not the script, when git fails and when it runs past NETWORK_TIMEOUT (ORIGIN_SILENT); one that cannot be
/// started names the script. stdin is what git reads on its standard input, if anything.
fn origin_read<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    args: &[&str],
    stdin: Option<&str>,
) -> Result<String, OrchestratorError> {
    let git = git_argv(cwd, args);
    let mut argv = vec!["sh", "-c", ORIGIN_READ, "_", cwd];
    argv.extend(args);
    let exec = host.exec(&argv, stdin.map(str::as_bytes), NETWORK_TIMEOUT).map_err(|e| match e {
        ExecError::TimedOut(_) => {
            OrchestratorError(format!("{}: {ORIGIN_SILENT} {NETWORK_TIMEOUT} seconds", shlex_join(&git)))
        }
        e => e.into(),
    })?;
    checked_script(host, cwd, &argv, &git, decoded(exec)?)
}

/// Whether a yes-or-no git command answers yes: status 0 is yes, 1 is no. Errors: any other status.
fn git_test<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<bool, OrchestratorError> {
    let proc = host.git_run(cwd, args, DEFAULT_TIMEOUT)?;
    match proc.status {
        0 => Ok(true),
        1 => Ok(false),
        _ => checked(host, &git_argv(cwd, args), proc).map(|_| false),
    }
}

/// exec's exit status and output as Host::run gives them: as text, its line ends made "\n" (line_ends_as_lf).
/// Errors: the output is not UTF-8.
pub fn decoded(exec: Exec) -> Result<Completed, OrchestratorError> {
    let Exec { command, status, stdout, stderr } = exec;
    let decode = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .map(|text| line_ends_as_lf(&text))
            .map_err(|e| OrchestratorError(format!("{command}: printed what is not UTF-8: {}", e.utf8_error())))
    };
    let stdout = decode(stdout)?;
    Ok(Completed { status, stdout, stderr: decode(stderr)? })
}

/// path, which may start with ~ for the home directory, as an `sh -c` script takes it: the word to write in the
/// script where the path goes, and the argument to pass the script as its `$1`, which the word expands.
pub(crate) fn shell_path(path: &str) -> (&'static str, &str) {
    if path == "~" || path.starts_with("~/") {
        ("\"$HOME$1\"", &path[1..])
    } else {
        ("\"$1\"", path)
    }
}

/// git pathspecs that each match exactly one of paths, relative to the repository's top level, whatever directory git
/// runs in, and with no glob in them.
fn top_literal<S: AsRef<str>>(paths: &[S]) -> Vec<String> {
    paths.iter().map(|p| format!(":(top,literal){}", p.as_ref())).collect()
}

/// Host::restore_tree's passes, each one's PutBack added to done before it changes anything. Errors: as restore_tree's.
fn restore_passes<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    tree: &str,
    done: &mut Vec<PutBack>,
) -> Result<(), OrchestratorError> {
    let found = working_tree(host, cwd)?;
    let differ = utf8_paths(&names_between(host, cwd, tree, &found, &[])?)?;
    let ignores: Vec<String> = differ.iter().filter(|p| file_name(p) == ".gitignore").cloned().collect();
    if ignores.is_empty() {
        return put_back(host, cwd, tree, &found, &differ, done);
    }
    put_back(host, cwd, tree, &found, &ignores, done)?;
    // Found again: with the rules put back, it holds the files only the added rules hid.
    let found = working_tree(host, cwd)?;
    let differ = utf8_paths(&names_between(host, cwd, tree, &found, &[])?)?;
    put_back(host, cwd, tree, &found, &differ, done)
}

/// Make paths, relative to the repository's top level, in the working tree in cwd what they are in tree, as
/// Host::restore does, where found is a tree object of them as they are now; adds to done the PutBack of that, before
/// it changes anything, so that one that fails partway is in it; nothing for no paths. Errors: git fails.
fn put_back<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    tree: &str,
    found: &str,
    paths: &[String],
    done: &mut Vec<PutBack>,
) -> Result<(), OrchestratorError> {
    if paths.is_empty() {
        return Ok(());
    }
    // Over the whole trees, and filtered in PutBack::new, since an argv has a limit.
    let args = ["--name-only", "-z", "--no-renames", "--no-ext-diff", "--diff-filter=D", tree, found];
    let deleted: HashSet<String> = utf8_paths(&git_diff(host, cwd, &args)?)?.into_iter().collect();
    done.push(PutBack::new(&top_level(host, cwd)?, found, paths, &deleted));
    host.restore(cwd, tree, paths)
}

/// The working tree in cwd as `git add -A` would stage it, as a tree object; the index stays as it was. Errors: git
/// fails.
fn working_tree<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<String, OrchestratorError> {
    // Through a copy of the index, in one sh -c script, because git -C cannot pass GIT_INDEX_FILE.
    let script = "cd -- \"$1\" || exit 1; i=$(git rev-parse --git-path index) || exit 1; d=$(mktemp -d) || exit 1; \
                  trap 'rm -rf -- \"$d\"' EXIT; t=$d/index; \
                  if [ -f \"$i\" ]; then { cat > \"$t\" && touch -r /dev/stdin -- \"$t\"; } < \"$i\" || exit 1; fi; \
                  GIT_INDEX_FILE=$t git add -A && GIT_INDEX_FILE=$t git write-tree";
    // `touch -r`, which gives the copy the index's modification time: git reads a file whose size and times are its
    // entry's only when the index is no younger than the entry (https://git-scm.com/docs/racy-git), so a copy dated
    // now would have git add take a file rewritten at its size within the second it was staged as unchanged, and the
    // tree hold the old one. Not `cp -p`, which carries owner and mode too: it fails where the owner cannot be kept.
    // Entries and time come from the one open file on stdin: a git renaming a new index into place between two opens
    // would leave the copy the old entries under the new time, which is the race again.
    // The copy sits in a directory of its own, which only its owner can enter whatever mode the copy has once git
    // rewrites it, and which goes whole on exit, with the index.lock a git killed mid-write leaves beside the copy.
    // No index to copy: a repository whose index was never written, from which git starts the copy afresh.
    let argv = ["sh", "-c", script, "_", cwd];
    Ok(checked_git(host, cwd, &argv, host.run(&argv, None, DEFAULT_TIMEOUT)?)?.trim().to_string())
}

/// The top level of the working tree cwd is in, an absolute path, every symbolic link in it resolved. Errors: cwd is in
/// no working tree, or the path is not UTF-8.
pub(crate) fn top_level<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<String, OrchestratorError> {
    let top = utf8_path(&host.git_verbatim(cwd, &["rev-parse", "--show-toplevel"])?)?;
    Ok(top.strip_suffix('\n').unwrap_or(&top).to_string())
}

/// Run script with `sh -c`, its `$1` top, and paths on its stdin, each ended by a NUL; what it printed, verbatim, since
/// that holds paths too. Errors: `sh` cannot be started, the script exits non-zero, or it outlasts DEFAULT_TIMEOUT.
pub(crate) fn sh_over_paths<H: Host + ?Sized, S: AsRef<[u8]>>(
    host: &H,
    top: &str,
    script: &str,
    paths: &[S],
) -> Result<Vec<u8>, OrchestratorError> {
    let listed: Vec<u8> = paths.iter().flat_map(|p| [p.as_ref(), b"\0"].concat()).collect();
    let argv = ["sh", "-c", script, "_", top];
    checked_git(host, top, &argv, host.run_verbatim(&argv, Some(&listed), DEFAULT_TIMEOUT)?)
}

/// Clean each of dirs, directories under top that ref lacks, as Host::restore's doc says of such a directory. held is
/// every file and gitlink ref holds. Errors: a command fails, as `rm` on a file it may not remove.
fn clean_directories<H: Host + ?Sized>(
    host: &H,
    top: &str,
    dirs: &[&String],
    held: &HashSet<String>,
) -> Result<(), OrchestratorError> {
    if dirs.is_empty() {
        return Ok(());
    }
    // Cleaned rather than removed: their ignored files are the human's, and no ref holds them. Walked a level at a
    // time, each level losing its .git, so that git sees what is in it as the outer repository's, and its .gitignore
    // unless ref holds it, before git judges the next level's subdirectories, so that only the rules ref holds judge
    // them. Not entered: a subdirectory those rules ignore, or one ref holds, a repository of the tree before.
    let mut level: Vec<String> = dirs.iter().map(|p| p.to_string()).collect();
    while !level.is_empty() {
        let unheld: Vec<String> =
            level.iter().map(|p| format!("{p}/.gitignore")).filter(|g| !held.contains(g)).collect();
        if !unheld.is_empty() {
            sh_over_paths(
                host,
                top,
                r#"cd -- "$1" && xargs -0 sh -c 'for g; do
                [ -d "./$g" ] || rm -f -- "./$g" || exit 1
            done' _"#,
                &unheld,
            )?;
        }
        let found = sh_over_paths(
            host,
            top,
            r#"cd -- "$1" && xargs -0 sh -c 'for p; do
            rm -rf -- "./$p/.git" || exit 1
            find "./$p" -mindepth 1 -maxdepth 1 -type d ! -name .git -print0 || exit 1
        done' _"#,
            &level,
        )?;
        let below: Vec<String> = nul_separated(&found)
            .into_iter()
            .map(|c| c.strip_prefix("./").unwrap_or(&c).to_string())
            .filter(|c| !held.contains(c))
            .collect();
        if below.is_empty() {
            break;
        }
        // check-ignore prints the ignored ones and exits 1 when there are none.
        let script = r#"cd -- "$1" && { git check-ignore --no-index -z --stdin; [ $? -le 1 ]; }"#;
        let ignored: HashSet<String> = nul_separated(&sh_over_paths(host, top, script, &below)?).into_iter().collect();
        level = below.into_iter().filter(|c| !ignored.contains(c)).collect();
    }
    // Without -x, it leaves what the outer rules ignore; with one -f, a repository the walk did not enter.
    sh_over_paths(
        host,
        top,
        r#"cd -- "$1" && xargs -0 sh -c 'for p; do
        git clean -fdq -- ":(top,literal)$p" || exit 1
    done' _"#,
        dirs,
    )?;
    Ok(())
}

/// `git diff args` in cwd, its output verbatim as git_verbatim gives it, whatever the user's git config and whatever
/// directory of the repository cwd is: every path is relative to the repository's top level, a diff covers the whole
/// repository, a path that is not ASCII comes as its bytes rather than quoted in octal, and a patch gives a submodule's
/// change as the ids of its two commits. Every `git diff` of the engine's runs through it, but for
/// staged_conflict_markers' check, which makes no patch; args are what follows `diff`. Errors: as git_verbatim's.
pub(crate) fn git_diff<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<Vec<u8>, OrchestratorError> {
    // --no-relative: under the user's diff.relative, a diff run in a subdirectory lists only that subdirectory's
    // files, named relative to it, so that a top_literal pathspec for a file elsewhere matches nothing.
    // --submodule=short: under the user's diff.submodule, git makes a patch in the submodule's repository; with it, it
    // opens none for that (origin_urls::Settings::may_go_on_to_submodules).
    let mut argv = vec!["-c", "core.quotePath=false", "diff", "--no-relative", "--submodule=short"];
    argv.extend(args);
    host.git_verbatim(cwd, &argv)
}

/// The arguments of the one `git status` the engine runs, which `git_status` sends and a fake host answers. They
/// override every user setting that hides part of a change from `git status`: `status.showUntrackedFiles` (new files
/// are listed one by one, also those in a new directory), `diff.ignoreSubmodules` and `submodule.<name>.ignore` (a
/// submodule at another commit is listed), and `core.quotePath` (a name that is not ASCII comes as its bytes, not
/// quoted in octal).
pub(crate) const GIT_STATUS_ARGS: &[&str] =
    &["-c", "core.quotePath=false", "status", "--porcelain", "--untracked-files=all", "--ignore-submodules=none"];

/// What `git status --porcelain` lists in cwd, one change or untracked file to a line, under the user's settings that
/// GIT_STATUS_ARGS names overridden. Empty means a clean working tree. Every `git status` of the engine's runs through
/// it or holds_nothing. Errors: as Host::git's.
pub(crate) fn git_status<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<String, OrchestratorError> {
    host.git(cwd, GIT_STATUS_ARGS)
}

/// Whether the working tree at cwd holds nothing but what the engine writes there: no change, no untracked file and
/// no ignored one, as `git status --ignored` lists them under GIT_STATUS_ARGS's settings, but PROJECT_DIR's .gitignore
/// (Orchestrator::ignore_project_dir) and the proofs' copies under PROOF_COPIES_DIR, whose originals are in the run's
/// directory. Removing such a worktree loses no file a run or a human wrote, though git may still refuse to
/// (Host::try_remove_worktree). Errors: as Host::git's.
pub(crate) fn holds_nothing<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<bool, OrchestratorError> {
    let args = [GIT_STATUS_ARGS, &["--ignored"]].concat();
    let listed = host.git(cwd, &args)?;
    // Each line is "XY path", a path in quotes when it has a quote, a backslash or a control character in it; with
    // --untracked-files=all, each file in an ignored directory has a line of its own.
    let (ignore, copies) = (format!("{PROJECT_DIR}/.gitignore"), format!("{PROOF_COPIES_DIR}/"));
    let engines = |path: &str| path == ignore || path.starts_with(&copies);
    Ok(listed.lines().all(|line| line.get(3..).is_some_and(engines)))
}

/// The paths whose files differ between commits a and b, their mode included, a rename as its two paths, each ended
/// by a NUL, as git prints them; with paths, which are relative to the repository's top level, only those. Errors:
/// git fails.
pub(crate) fn names_between<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    a: &str,
    b: &str,
    paths: &[String],
) -> Result<Vec<u8>, OrchestratorError> {
    let mut args = vec!["--name-only", "-z", "--no-renames", "--no-ext-diff", a, b, "--"];
    let literal = top_literal(paths);
    args.extend(literal.iter().map(String::as_str));
    git_diff(host, cwd, &args)
}

/// The NUL-separated names in out, the empty ones left out, a byte that is not UTF-8 replaced by U+FFFD.
pub(crate) fn nul_separated(out: &[u8]) -> Vec<String> {
    out.split(|&b| b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect()
}

/// The NUL-separated paths git printed in out, verbatim, the empty ones left out. Errors: one that is not UTF-8.
pub(crate) fn utf8_paths(out: &[u8]) -> Result<Vec<String>, OrchestratorError> {
    out.split(|&b| b == 0).filter(|p| !p.is_empty()).map(utf8_path).collect()
}

/// A path git printed verbatim, as text. Errors: it is not UTF-8.
fn utf8_path(bytes: &[u8]) -> Result<String, OrchestratorError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        OrchestratorError(format!("git printed a path that is not UTF-8: {:?}", String::from_utf8_lossy(bytes)))
    })
}

/// The files of a `git diff --numstat -z` out. -z gives each entry as `added<TAB>removed<TAB>path`, or for a rename
/// `added<TAB>removed<TAB>` and then the old and new paths as fields of their own; a binary file counts "-". The list
/// ends with an empty field.
fn numstat(out: &[u8]) -> Result<Vec<ChangedFile>, OrchestratorError> {
    let fields: Vec<&[u8]> = out.split(|&b| b == 0).collect();
    let bad = || OrchestratorError(format!("git diff --numstat printed {:?}", String::from_utf8_lossy(out)));
    let count = |n: &[u8]| -> Result<u64, OrchestratorError> {
        std::str::from_utf8(n).ok().and_then(decimal_int).and_then(|n| u64::try_from(n).ok()).ok_or_else(bad)
    };
    let mut files = vec![];
    let mut i = 0;
    while i < fields.len() && !fields[i].is_empty() {
        let mut parts = fields[i].splitn(3, |&b| b == b'\t');
        let (added, removed, binary, path) = match (parts.next(), parts.next(), parts.next()) {
            (Some(b"-"), Some(b"-"), Some(p)) => (0, 0, true, p),
            (Some(a), Some(r), Some(p)) => (count(a)?, count(r)?, false, p),
            _ => return Err(bad()),
        };
        let (base_path, path) = if path.is_empty() {
            let (old, new) = (fields.get(i + 1).ok_or_else(bad)?, fields.get(i + 2).ok_or_else(bad)?);
            i += 3;
            (utf8_path(old)?, utf8_path(new)?)
        } else {
            i += 1;
            (utf8_path(path)?, utf8_path(path)?)
        };
        files.push(ChangedFile { base_path, path, added, removed, binary });
    }
    Ok(files)
}

/// gh pr view's JSON of json_fields, comma-separated, for the pull request at url, and the text it came as. Errors:
/// as gh_json's, and GhError::Unusable, with gh not run, for a url that begins with `-`, which gh would take for a
/// flag (`--web`): a run's saved state names it, and serve's GET /pr-states asks for it unasked.
fn pr_view<H: Host + ?Sized>(host: &H, cwd: &str, url: &str, json_fields: &str) -> Result<(Value, String), GhError> {
    if url.starts_with('-') {
        return Err(GhError::Unusable(OrchestratorError(format!("{url:?} is no pull request's URL"))));
    }
    gh_json(host, cwd, &["pr", "view", url, "--json", json_fields], &format!("gh pr view {url}"))
}

/// A GraphQL variable as gh_graphql passes it to gh.
enum Var<'a> {
    /// A string, passed as it is (`gh api -f`): `-F` would read a value starting with `@` from a file, and take
    /// `true` or a number for that JSON type.
    Text(&'a str),
    /// An integer, as its decimal digits (`gh api -F`).
    Int(&'a str),
}

/// The JSON gh printed for query, a GraphQL query or mutation sent to GitHub at gh_host with gh in cwd, with vars,
/// each a variable's name and value, and the text it came as; what names the call in an error. Errors: as gh_json's.
fn gh_graphql<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    gh_host: &str,
    query: &str,
    vars: &[(&str, Var)],
    what: &str,
) -> Result<(Value, String), GhError> {
    let mut fields = vec![("-f", format!("query={query}"))];
    for (name, var) in vars {
        fields.push(match var {
            Var::Text(text) => ("-f", format!("{name}={text}")),
            Var::Int(n) => ("-F", format!("{name}={n}")),
        });
    }
    let mut args = vec!["api", "--hostname", gh_host, "graphql"];
    for (flag, field) in &fields {
        args.extend([*flag, field.as_str()]);
    }
    gh_json(host, cwd, &args, what)
}

/// The JSON that gh, given args in cwd, printed, and the text it came as; what names the command in an error about
/// what it printed. Errors: as gh_out's, and GhError::Failed when it prints what is no JSON.
fn gh_json<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str], what: &str) -> Result<(Value, String), GhError> {
    parsed_json(gh_out(host, cwd, args)?, what)
}

/// out, what the gh command what printed, as JSON, and out again. Errors: GhError::Failed when it is no JSON.
fn parsed_json(out: String, what: &str) -> Result<(Value, String), GhError> {
    match serde_json::from_str::<Value>(&out) {
        Ok(json) => Ok((json, out)),
        Err(e) => Err(GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {e}", out.trim())))),
    }
}

/// What gh, given args in cwd, printed on stdout. Errors: GhError::Unusable when gh is missing or logged out,
/// GhError::Failed when it fails otherwise.
fn gh_out<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<String, GhError> {
    let proc = host.gh_run(cwd, args).map_err(GhError::Failed)?;
    gh_printed(host, &gh_argv(cwd, args), proc)
}

/// What gh printed on stdout, proc being argv, a gh command, run on host; an error names argv (command_text). Errors:
/// as gh_out's.
fn gh_printed<H: Host + ?Sized>(host: &H, argv: &[&str], proc: Completed) -> Result<String, GhError> {
    if GH_UNUSABLE_STATUS.contains(&proc.status) {
        let said = if proc.stderr.is_empty() { &proc.stdout } else { &proc.stderr };
        return Err(GhError::Unusable(OrchestratorError(format!(
            "{} failed with status {}: {}",
            command_text(argv),
            proc.status,
            said.trim()
        ))));
    }
    checked(host, argv, proc).map_err(GhError::Failed)
}

/// The full name of the ref that holds origin's branch in a clone, as Host::fetch last fetched it. Its short name,
/// `origin/<branch>`, may be a tag's or a local branch's too, so that is for messages only.
pub fn tracking_ref(branch: &str) -> String {
    format!("refs/remotes/{REMOTE}/{branch}")
}

/// The files that conflict when origin's head branch is merged into its base, fetched into the checkout at cwd, as git
/// merge-tree finds them without touching the working tree, sorted; empty when they merge cleanly, or when git is too
/// old (before 2.38) to have merge-tree --write-tree. Errors: GhError::Failed when a fetch or git merge-tree fails
/// otherwise.
fn conflicting_files<H: Host + ?Sized>(host: &H, cwd: &str, base: &str, head: &str) -> Result<Vec<String>, GhError> {
    let (base, head) =
        (host.fetch(cwd, base).map_err(GhError::Failed)?, host.fetch(cwd, head).map_err(GhError::Failed)?);
    let args = ["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", &base, &head];
    let proc = host.git_run(cwd, &args, DEFAULT_TIMEOUT).map_err(GhError::Failed)?;
    match proc.status {
        0 | GIT_USAGE_STATUS => Ok(vec![]),
        // The merged tree's id, then each conflicting file.
        1 => {
            let mut files: Vec<String> = nul_separated(proc.stdout.as_bytes()).into_iter().skip(1).collect();
            files.sort();
            files.dedup();
            Ok(files)
        }
        _ => checked(host, &git_argv(cwd, &args), proc).map(|_| vec![]).map_err(GhError::Failed),
    }
}

/// How many lines of a failed GitHub Actions job's log FailedCheck::log keeps, from its end.
pub const FAILED_LOG_LINES: usize = 200;

/// The GraphQL query rollup_nodes sends: the check runs and statuses of commit $oid of $owner/$repo, each node in
/// the shape gh pr view gives a pull request's statusCheckRollup, so that check reads both, with a status's
/// description, which gh pr view leaves out. The first 100 only, as GitHub pages the rest; a commit with more is
/// judged by those.
const COMMIT_CHECKS_QUERY: &str = "query($owner: String!, $repo: String!, $oid: GitObjectID!) { \
     repository(owner: $owner, name: $repo) { object(oid: $oid) { ... on Commit { statusCheckRollup { \
     contexts(first: 100) { nodes { __typename \
     ... on CheckRun { name status conclusion detailsUrl } \
     ... on StatusContext { context state targetUrl description } } } } } } } }";

/// The check runs and statuses on commit, the merge commit of the pull request at url, as GitHub's GraphQL API gives
/// them through gh; empty while none has reported. Errors: as rollup_nodes', and GhError::Failed for a node that is not
/// a check.
fn commit_checks<H: Host + ?Sized>(host: &H, cwd: &str, url: &str, commit: &str) -> Result<Vec<Check>, GhError> {
    let nodes = rollup_nodes(host, cwd, url, commit, "its merge commit")?;
    nodes.iter().map(check).collect::<Result<_, _>>().map_err(|why| {
        GhError::Failed(OrchestratorError(format!("gh api graphql for the checks of {commit} printed {why}")))
    })
}

/// The nodes of commit's statusCheckRollup, a commit of the pull request at url, named to the human as whose says
/// ("its merge commit"), from one COMMIT_CHECKS_QUERY through gh; empty while no check has reported on it. Each is a
/// CheckRun or a StatusContext as check reads them, unchecked. Errors: as gh_json's, GhError::Unusable for a url that
/// is not https://HOST/OWNER/REPO/pull/N, and GhError::Failed for a reply that is not the commit's checks.
fn rollup_nodes<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    url: &str,
    commit: &str,
    whose: &str,
) -> Result<Vec<Value>, GhError> {
    let Some((gh_host, owner, repo, _)) = pr_repo(url) else {
        return Err(not_a_pr_url(url, &format!("the checks of {whose}")));
    };
    let what = format!("gh api graphql for the checks of {commit}");
    let vars = [("owner", Var::Text(owner)), ("repo", Var::Text(repo)), ("oid", Var::Text(commit))];
    let (reply, out) = gh_graphql(host, cwd, gh_host, COMMIT_CHECKS_QUERY, &vars, &what)?;
    let parsed = (|| {
        let object = subscript(subscript(subscript(&reply, "data")?, "repository")?, "object")?;
        match subscript(object, "statusCheckRollup")? {
            Value::Null => Ok(vec![]),
            rollup => match subscript(subscript(rollup, "contexts")?, "nodes")? {
                Value::Array(nodes) => Ok(nodes.clone()),
                other => Err(format!("{} where an array of checks belongs", other.kind())),
            },
        }
    })();
    parsed.map_err(|why| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim()))))
}

/// The repository, as HOST/OWNER/REPO, and the run and job ids of a GitHub Actions job's page at url,
/// https://HOST/OWNER/REPO/actions/runs/RUN/job/JOB; None for a URL of another shape.
fn actions_job(url: &str) -> Option<(String, &str, &str)> {
    let parts: Vec<&str> = url.strip_prefix("https://")?.split(['?', '#']).next()?.split('/').collect();
    let number = |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit());
    match parts[..] {
        [gh_host, owner, repo, "actions", "runs", run, "job", job]
            if [gh_host, owner, repo].iter().all(|part| !part.is_empty()) && number(run) && number(job) =>
        {
            Some((format!("{gh_host}/{owner}/{repo}"), run, job))
        }
        _ => None,
    }
}

/// The end of log, a job's failed steps' log: its last FAILED_LOG_LINES lines, with a first line saying how many
/// were cut when there were more.
fn log_tail(log: &str) -> String {
    let lines: Vec<&str> = log.trim_end().lines().collect();
    let cut = lines.len().saturating_sub(FAILED_LOG_LINES);
    let tail = lines[cut..].join("\n");
    if cut == 0 {
        tail
    } else {
        format!("({cut} earlier lines left out)\n{tail}")
    }
}

/// The GitHub host, owner, repository and number of the pull request at url, https://HOST/OWNER/REPO/pull/N; None
/// for a url of another shape.
fn pr_repo(url: &str) -> Option<(&str, &str, &str, &str)> {
    repo_page(url, "pull")
}

/// The GitHub host, owner, repository and number of the page at url, https://HOST/OWNER/REPO/KIND/N, KIND as given
/// ("pull", "issues"); None for a url of another shape.
fn repo_page<'u>(url: &'u str, kind: &str) -> Option<(&'u str, &'u str, &'u str, &'u str)> {
    let parts: Vec<&str> = url.strip_prefix("https://")?.split('/').collect();
    match parts[..] {
        [gh_host, owner, repo, page, n]
            if page == kind
                && [gh_host, owner, repo, n].iter().all(|part| !part.is_empty())
                && n.bytes().all(|b| b.is_ascii_digit()) =>
        {
            Some((gh_host, owner, repo, n))
        }
        _ => None,
    }
}

/// The error of a call about url, which is not a pull request's URL, so that what, worded for the error, cannot be
/// asked of gh.
fn not_a_pr_url(url: &str, what: &str) -> GhError {
    GhError::Unusable(OrchestratorError(format!(
        "{url} is not a pull request's URL, https://HOST/OWNER/REPO/pull/N, so {what} cannot be asked for"
    )))
}

/// The GraphQL query Host::review_threads sends: the review threads of pull request $number of $owner/$repo, and of
/// each the comments ReviewThread keeps. The last 100 threads only, the newest, and the last 100 comments of each, as
/// GitHub pages the rest; a pull request with more is judged by those.
const REVIEW_THREADS_QUERY: &str = "query($owner: String!, $repo: String!, $number: Int!) { \
     repository(owner: $owner, name: $repo) { pullRequest(number: $number) { reviewThreads(last: 100) { nodes { \
     id isResolved path line comments(last: 100) { totalCount nodes { id replyTo { id } author { __typename login } body diffHunk } } \
     } } } } }";

/// The GraphQL mutation Host::reply_to_thread sends: body posted in review thread $thread, the reply's id asked back.
const REPLY_MUTATION: &str = "mutation($thread: ID!, $body: String!) { \
     addPullRequestReviewThreadReply(input: {pullRequestReviewThreadId: $thread, body: $body}) { comment { id } } }";

/// A review thread as review_thread_nodes reads it, with, by comment, its author's login when review_threads is to ask
/// that user's permission, else None.
type ThreadToAsk = (ReviewThread, Vec<Option<String>>);

/// The unresolved threads in reply, REVIEW_THREADS_QUERY's, each with, by comment, its author's login when that is a
/// user, read as read_review_thread reads them, with bots the bot accounts named. A thread with no comment is left out.
/// Errors: reply is not the query's, saying why.
fn review_thread_nodes(reply: &Value, bots: &[String]) -> Result<Vec<ThreadToAsk>, String> {
    let pr = subscript(subscript(subscript(reply, "data")?, "repository")?, "pullRequest")?;
    let Value::Array(nodes) = subscript(subscript(pr, "reviewThreads")?, "nodes")? else {
        return Err("reviewThreads.nodes is not an array".to_string());
    };
    let threads = nodes.iter().map(|node| read_review_thread(node, bots));
    threads.filter_map(Result::transpose).collect()
}

/// The review thread node, one of REVIEW_THREADS_QUERY's reviewThreads.nodes, with, by comment, its author's login
/// when that is a user; None when it is resolved or holds no comment. A comment is heeded when its author is a bot
/// account named in bots (named_bot) and it opens the thread: it is the first read, the thread holds no comment older
/// than those read, and GitHub gives it no replyTo, as it gives every reply
/// (https://docs.github.com/en/rest/pulls/comments, "replies to replies are not supported"). Every other comment is
/// left unheeded, for review_threads to ask of a user. Errors: node is not such a node, saying why.
fn read_review_thread(node: &Value, bots: &[String]) -> Result<Option<ThreadToAsk>, String> {
    let Some(resolved) = subscript(node, "isResolved")?.as_bool() else {
        return Err("isResolved is not a boolean".to_string());
    };
    if resolved {
        return Ok(None);
    }
    let line = match subscript(node, "line")? {
        Value::Null => None,
        line => Some(line.as_u64().ok_or_else(|| format!("line is {}, not a line number", line.kind()))?),
    };
    let Value::Array(comment_nodes) = subscript(subscript(node, "comments")?, "nodes")? else {
        return Err("comments.nodes is not an array".to_string());
    };
    let Some(total) = subscript(subscript(node, "comments")?, "totalCount")?.as_u64() else {
        return Err("comments.totalCount is not a number".to_string());
    };
    // Whether the comments read begin at the thread's first, so that the first of them opens the thread.
    let from_the_first = total <= comment_nodes.len() as u64;
    let read = comment_nodes.iter().enumerate().map(|(i, c)| read_review_comment(c, from_the_first && i == 0, bots));
    let (comments, users) = read.collect::<Result<Vec<_>, _>>()?.into_iter().unzip();
    let Some(first) = comment_nodes.first() else { return Ok(None) };
    let thread = ReviewThread {
        id: text(node, "id")?.to_string(),
        path: text(node, "path")?.to_string(),
        line,
        diff_hunk: text(first, "diffHunk")?.to_string(),
        comments,
    };
    Ok(Some((thread, users)))
}

/// The review comment node, one of REVIEW_THREADS_QUERY's comments.nodes, heeded as read_review_thread says, first
/// being whether it is the thread's first comment; with it, its author's login when that is a user, else None.
/// Errors: node is not such a node, saying why.
fn read_review_comment(node: &Value, first: bool, bots: &[String]) -> Result<(ReviewComment, Option<String>), String> {
    // A reply GitHub still links to the comment it answers, even when that one is no longer read (deleted), opens
    // nothing.
    let replies = !subscript(node, "replyTo")?.is_null();
    let opens = first && !replies;
    let (author, user, heeded) = match subscript(node, "author")? {
        Value::Null => (None, None, false),
        author => {
            let login = text(author, "login")?.to_string();
            let kind = text(author, "__typename")?;
            let heeded = kind == "Bot" && opens && named_bot(&login, bots);
            (Some(login.clone()), (kind == "User").then_some(login), heeded)
        }
    };
    let comment =
        ReviewComment { id: text(node, "id")?.to_string(), author, body: text(node, "body")?.to_string(), heeded };
    Ok((comment, user))
}

/// The jq program Host::issue has gh apply to each page of an issue's comments, GitHub's REST array of them: per
/// comment, oldest first, one line of compact JSON, {"login", "type", "body"}, its author's login and account type
/// (User, Bot, Organization, Mannequin) null for a deleted account.
const ISSUE_COMMENTS_JQ: &str = ".[] | {login: .user.login, type: .user.type, body} | tojson";

/// The issue in reply, `gh issue view`'s JSON of number, title, body, author, state and url, its default_branch
/// blank, no comments and its body not by_writer yet; with it, the login of the user whose permission decides whether
/// the body is by a writer: None for a bot (author.is_bot) or an author GitHub names none for, who write nothing.
/// Errors: reply is not that, saying why.
fn read_issue(reply: &Value) -> Result<(Issue, Option<String>), String> {
    let number = subscript(reply, "number")?;
    let number = number.as_u64().ok_or_else(|| format!("number is {}, not an issue number", number.kind()))?;
    let state = text(reply, "state")?;
    if !["OPEN", "CLOSED"].contains(&state) {
        return Err(format!("state is {state:?}, not OPEN or CLOSED"));
    }
    // The issue's author is {"login", "is_bot", ...}, or null.
    let (author, user) = match subscript(reply, "author")? {
        Value::Null => (None, None),
        author => {
            let login = text(author, "login")?.to_string();
            let bot = author.get("is_bot").and_then(Value::as_bool).unwrap_or(false);
            (Some(login.clone()), (!bot).then_some(login))
        }
    };
    let body = optional_text(reply, "body")?.unwrap_or_default().to_string();
    let issue = Issue {
        number,
        title: text(reply, "title")?.to_string(),
        url: text(reply, "url")?.to_string(),
        open: state == "OPEN",
        body: IssueText { author, body, by_writer: false },
        comments: vec![],
        default_branch: String::new(),
    };
    Ok((issue, user))
}

/// The fields Host::labelled_issues asks gh issue list for.
const LISTED_ISSUE_FIELDS: &str = "number,url,createdAt,blockedBy,closedByPullRequestsReferences";

/// The issue in node, one of gh issue list's LISTED_ISSUE_FIELDS: blockedBy is {"nodes": [{"url", "state", ...}],
/// "totalCount"}, closedByPullRequestsReferences [{"url", ...}]. Errors: node is not that, saying why.
fn read_listed_issue(node: &Value) -> Result<ListedIssue, String> {
    let number = subscript(node, "number")?;
    let number = number.as_u64().ok_or_else(|| format!("number is {}, not an issue number", number.kind()))?;
    let list = |value: &'_ Value, what: &str| match value {
        Value::Array(items) => Ok(items.to_vec()),
        other => Err(format!("issue #{number}'s {what} is {}, not an array", other.kind())),
    };
    let blockers = list(subscript(subscript(node, "blockedBy")?, "nodes")?, "blockedBy.nodes")?;
    let blocked_by = blockers
        .iter()
        .map(|b| {
            let state = text(b, "state")?;
            if !["OPEN", "CLOSED"].contains(&state) {
                return Err(format!("issue #{number}'s blocker's state is {state:?}, not OPEN or CLOSED"));
            }
            Ok(BlockingIssue { url: text(b, "url")?.to_string(), open: state == "OPEN" })
        })
        .collect::<Result<_, String>>()?;
    let prs = list(subscript(node, "closedByPullRequestsReferences")?, "closedByPullRequestsReferences")?;
    let closing_prs = prs.iter().map(|pr| text(pr, "url").map(String::from)).collect::<Result<_, _>>()?;
    Ok(ListedIssue {
        number,
        url: text(node, "url")?.to_string(),
        created_at: text(node, "createdAt")?.to_string(),
        blocked_by,
        closing_prs,
    })
}

/// The comment in line, one line ISSUE_COMMENTS_JQ prints, not by_writer yet; with it, the login of the user whose
/// permission decides whether it is by a writer: None unless its author's account type is User. Errors: line is not
/// that, saying why.
fn read_issue_comment(line: &str) -> Result<(IssueText, Option<String>), String> {
    let node: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
    let author = optional_text(&node, "login")?.map(String::from);
    let kind = optional_text(&node, "type")?;
    let user = author.clone().filter(|_| kind == Some("User"));
    let body = optional_text(&node, "body")?.unwrap_or_default().to_string();
    Ok((IssueText { author, body, by_writer: false }, user))
}

/// Whether login, a bot account's as GitHub's GraphQL API gives it (the app's slug, such as
/// copilot-pull-request-reviewer), is one of bots: compared without regard to ASCII case, as GitHub compares logins,
/// and with a trailing "[bot]", which GitHub's REST API and web pages add, left off either side.
/// Surrounding whitespace in a name of bots is ignored too.
fn named_bot(login: &str, bots: &[String]) -> bool {
    let bare = |l: &str| {
        let l = l.trim().to_ascii_lowercase();
        l.strip_suffix("[bot]").map(str::to_string).unwrap_or(l)
    };
    bots.iter().any(|bot| bare(bot) == bare(login))
}

/// Set each flag of flags to whether its login is a user with admin, maintain or write on OWNER/REPO at gh_host
/// (user_writes), asking gh in cwd once per login; a flag whose login is None, no user's, is left as it is. Errors: as
/// user_writes'.
fn mark_writers<'a, H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    gh_host: &str,
    owner: &str,
    repo: &str,
    flags: impl IntoIterator<Item = (&'a mut bool, Option<String>)>,
) -> Result<(), GhError> {
    let mut writers: HashMap<String, bool> = HashMap::new();
    for (flag, user) in flags {
        let Some(login) = user else { continue };
        *flag = match writers.get(&login) {
            Some(&writes) => writes,
            None => {
                let writes = user_writes(host, cwd, gh_host, owner, repo, &login)?;
                writers.insert(login, writes);
                writes
            }
        };
    }
    Ok(())
}

/// Whether the user login has admin, maintain or write on OWNER/REPO at gh_host, as GitHub's REST API gives their
/// permission through gh in cwd: `permission` admin or write (maintain reads as write there), or `role_name` admin,
/// maintain or write. A login that is not one GitHub could have, or that GitHub does not know (HTTP 404), does not
/// write. Errors: as gh_json's.
fn user_writes<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    gh_host: &str,
    owner: &str,
    repo: &str,
    login: &str,
) -> Result<bool, GhError> {
    // A login is letters, digits, hyphens and, for an Enterprise Managed User (handle_shortcode), underscores; anything
    // else could change the path asked.
    if login.is_empty() || !login.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return Ok(false);
    }
    let path = format!("repos/{owner}/{repo}/collaborators/{login}/permission");
    let args = ["api", "--hostname", gh_host, &path];
    let what = format!("gh api {path}");
    let (reply, out) = match gh_json(host, cwd, &args, &what) {
        Err(GhError::Failed(e)) if e.0.contains("HTTP 404") => return Ok(false),
        other => other?,
    };
    let parsed = (|| {
        let permission = optional_text(&reply, "permission")?;
        let role = reply.get("role_name").and_then(Value::as_str);
        Ok::<_, String>(
            matches!(permission, Some("admin" | "write")) || matches!(role, Some("admin" | "maintain" | "write")),
        )
    })();
    parsed.map_err(|why| GhError::Failed(OrchestratorError(format!("{what} printed {:?}: {why}", out.trim()))))
}

/// The checks in nodes, an array of check runs and statuses as GitHub's statusCheckRollup gives them (CheckOutcome
/// says how each is judged). Errors: nodes is no array, or one of them is not such a node, saying why.
fn checks(nodes: &Value) -> Result<Vec<Check>, String> {
    let Some(nodes) = nodes.as_array() else {
        return Err(format!("{} where an array of checks belongs", nodes.kind()));
    };
    nodes.iter().map(check).collect()
}

/// One node of checks'.
fn check(node: &Value) -> Result<Check, String> {
    use CheckOutcome::{Failed, Passed, Pending};
    let (name, outcome, url) = match text(node, "__typename")? {
        "CheckRun" => {
            let completed = text(node, "status")? == "COMPLETED";
            let outcome = match optional_text(node, "conclusion")? {
                _ if !completed => Pending,
                Some("SUCCESS" | "NEUTRAL" | "SKIPPED") => Passed,
                _ => Failed,
            };
            (text(node, "name")?, outcome, optional_text(node, "detailsUrl")?)
        }
        "StatusContext" => {
            let outcome = match text(node, "state")? {
                "SUCCESS" => Passed,
                "PENDING" | "EXPECTED" => Pending,
                "FAILURE" | "ERROR" => Failed,
                other => return Err(format!("a status in state {other:?}")),
            };
            (text(node, "context")?, outcome, optional_text(node, "targetUrl")?)
        }
        other => return Err(format!("a check of type {other:?}")),
    };
    Ok(Check { name: name.to_string(), outcome, url: url.filter(|url| !url.is_empty()).map(String::from) })
}

/// The string at key of value, an object. Errors: as subscript's, or the entry is no string, naming its type.
fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    optional_text(value, key)?.ok_or_else(|| format!("{key} is null, not a string"))
}

/// As text, but None for a null entry.
fn optional_text<'a>(value: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match subscript(value, key)? {
        Value::Null => Ok(None),
        Value::String(text) => Ok(Some(text)),
        other => Err(format!("{key} is {}, not a string", other.kind())),
    }
}

/// A pull request's base and head branches, in that order.
type BaseAndHead<'a> = (&'a str, &'a str);

/// A watched pull request as gh pr view's fields pr give it (Host::watched_pr), without what is read apart: a merged
/// one's checks are left empty, for its merge commit's, and a conflicting one's files empty, with its base and head
/// branches given beside it for them. None for a state, or a mergeable, it does not know, or an open one's headRefOid
/// that is no commit id; an error names a field that does not read.
fn read_watched_pr(pr: &Value) -> Result<Option<(WatchedPr, Option<BaseAndHead<'_>>)>, String> {
    let Some(state) = subscript(pr, "state")?.as_str() else { return Ok(None) };
    match state {
        "OPEN" => {
            let mergeable = subscript(pr, "mergeable")?.as_str();
            let known = ["MERGEABLE", "CONFLICTING", "UNKNOWN"];
            let Some(mergeable) = mergeable.filter(|m| known.contains(m)) else { return Ok(None) };
            let Some(head) = subscript(pr, "headRefOid")?.as_str().filter(|c| is_commit_id(c)) else {
                return Ok(None);
            };
            let head = head.to_string();
            let checks = checks(subscript(pr, "statusCheckRollup")?)?;
            if mergeable != "CONFLICTING" {
                return Ok(Some((WatchedPr::Open { head, conflicting: None, checks }, None)));
            }
            let branches = (branch_name(pr, "baseRefName")?, branch_name(pr, "headRefName")?);
            Ok(Some((WatchedPr::Open { head, conflicting: Some(vec![]), checks }, Some(branches))))
        }
        "MERGED" => {
            let commit = subscript(subscript(pr, "mergeCommit")?, "oid")?;
            let Some(commit) = commit.as_str().filter(|c| is_commit_id(c)) else { return Ok(None) };
            let Some(at) = subscript(pr, "mergedAt")?.as_str() else { return Ok(None) };
            let merged_at = epoch_seconds(at).map_err(|e| format!("mergedAt {at:?}: {e}"))?;
            Ok(Some((WatchedPr::Merged { commit: commit.to_string(), merged_at, checks: vec![] }, None)))
        }
        "CLOSED" => Ok(Some((WatchedPr::Closed, None))),
        _ => Ok(None),
    }
}

/// What a view of the pull request at url gave, out being what gh printed: the fields parsed found, or the error
/// naming out when parsing it failed (Err, saying why) or found it not a pull request's (None).
fn pr_fields<T>(url: &str, out: &str, parsed: Result<Option<T>, String>) -> Result<T, GhError> {
    let printed = format!("{:?}", out.trim());
    match parsed {
        Ok(Some(fields)) => Ok(fields),
        Ok(None) => Err(GhError::Failed(OrchestratorError(format!(
            "gh pr view {url} printed {printed}, not a pull request's state"
        )))),
        Err(why) => Err(GhError::Failed(OrchestratorError(format!("gh pr view {url} printed {printed}: {why}")))),
    }
}

/// The branch name at key of pr, a JSON object, one git can be given as an argument (is_branch_name). Errors: as
/// subscript's, and a value that is no such name, naming key.
fn branch_name<'a>(pr: &'a Value, key: &str) -> Result<&'a str, String> {
    subscript(pr, key)?.as_str().filter(|name| is_branch_name(name)).ok_or_else(|| format!("{key:?} is no branch name"))
}

/// The entry key of value, a JSON object. Errors: an object without key, naming it, or a value that is no object,
/// naming its type.
fn subscript<'a>(value: &'a Value, key: &str) -> Result<&'a Value, String> {
    match value {
        Value::Object(map) => map.get(key).ok_or_else(|| format!("{key:?} is missing")),
        other => Err(format!("{} where an object with {key:?} belongs", other.kind())),
    }
}

/// The seconds a command printed, out, as decimal_int reads them; what names what printed them. Errors: out is no
/// whole number.
fn seconds(out: &str, what: &str) -> Result<i64, OrchestratorError> {
    let text = out.trim();
    decimal_int(text).ok_or_else(|| OrchestratorError(format!("{what} printed {text:?}, not a time")))
}

/// text as a whole number in base 10, blanks around it (what char::is_whitespace takes) allowed: an optional sign,
/// and ASCII digits with single underscores between them; None for anything else, or a number beyond 64 bits.
fn decimal_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let well_formed = !digits.is_empty()
        && !digits.starts_with('_')
        && !digits.ends_with('_')
        && !digits.contains("__")
        && digits.bytes().all(|b| b.is_ascii_digit() || b == b'_');
    if !well_formed {
        return None;
    }
    text.replace('_', "").parse().ok()
}

#[cfg(test)]
pub(crate) mod tests;
