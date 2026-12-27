//! The engine's defaults, intervals, names and exit statuses that no one part of it owns. A constant that belongs to
//! one part of the engine lives in that part's module instead.

/// PROJECT_DIR as a literal, for the names below and the prompts that concat! it into their text.
#[macro_export]
macro_rules! project_dir {
    () => {
        ".octoflow-ai"
    };
}
/// The engine's own directory in a project, relative to it: RUNS_DIR and WORKTREES_DIR are in it, and in a run's
/// working tree, PROOF_COPIES_DIR. A project of an engine from before the rename keeps it as crate::old_project_dir's
/// OLD_PROJECT_DIR until the engine moves it here.
pub const PROJECT_DIR: &str = project_dir!();
/// Where a project keeps its runs' directories, relative to it.
pub const RUNS_DIR: &str = concat!(project_dir!(), "/runs");
/// The run's state, RunState, in the run directory.
pub const STATE_FILE: &str = "state.json";
/// Written into the run directory whenever the run ends: what it did, and where its time went.
pub const SUMMARY_FILE: &str = "summary.md";
/// Written into the run directory when the run is done: crate::summary::run_metrics, for the metrics command.
pub const METRICS_FILE: &str = "metrics.json";
/// Where run --worktree puts each run's worktree, named by the run's key.
pub const WORKTREES_DIR: &str = concat!(project_dir!(), "/worktrees");

/// PROOF_COPIES_DIR as a literal, for the prompts that concat! it into their text.
#[macro_export]
macro_rules! proof_copies_dir {
    () => {
        concat!($crate::project_dir!(), "/proofs")
    };
}
/// Where, in a run's working tree, a proof is copied to for its run (Workflow._run_proof), under the round that wrote
/// it.
pub const PROOF_COPIES_DIR: &str = proof_copies_dir!();

/// Seconds a turn may take before it times out (--timeout's default).
pub const DEFAULT_TURN_TIMEOUT: u64 = 1800;
/// How many review rounds a run takes at most (--max-rounds's default).
pub const DEFAULT_MAX_ROUNDS: u32 = 3;
/// How long herdr waits for an agent to start, in milliseconds.
pub const AGENT_START_TIMEOUT_MS: u64 = 60_000;
/// Seconds between two looks at a turn's agent and handoff file.
pub const POLL_SECONDS: u64 = 3;
/// How long a Builder or Reviewer may sit idle without its handoff file before the human is told.
pub const STALL_SECONDS: u64 = 180;
/// The longest a turn waits for its agent's usage limit to reset, in seconds, before the run fails.
pub const LIMIT_WAIT_SECONDS: i64 = 6 * 3600;
/// How long, in seconds, a turn whose agent's usage limit names no reset still to come waits before each try of the
/// agent again: the first try's wait, the second's, and so on, the last for every later one.
pub const LIMIT_RETRY_SECONDS: [i64; 4] = [5 * 60, 10 * 60, 20 * 60, 30 * 60];
/// How long, in seconds, an agent prompted after its usage limit may go without working or stopping before its turn's
/// time runs again: a limit still standing is refused well within it, and an agent that hangs still times out.
pub const LIMIT_TRY_SECONDS: u64 = 120;
/// How long one attempt waits for an agent to take a prompt: herdr reports it working or blocked, or its handoff
/// file appears. An agent reported idle before its input takes text, as behind a startup dialog, drops the prompt.
pub const PROMPT_DELIVERY_SECONDS: u64 = 30;
/// A live orchestrator rewrites state.json at least this often, so `list` can tell a live run from a dead one.
pub const HEARTBEAT_SECONDS: u64 = 60;
/// A run whose state.json is older than this is stale, unless its orchestrator still runs on this machine as its owner
/// record tells (RunState::health). It exceeds a beat's interval plus the longest single call the orchestrator makes
/// between two beats (crate::workflow's LONGEST_UNBEATEN_CALL, beside the compile-time assertion that keeps it so), so
/// that no one call, hung to its limit, makes a live run look stale. Several such calls in a row, as a push's secret
/// scan and then the push, or a machine asleep, still can: on the orchestrator's own machine its owner record's start
/// time tells it alive regardless.
pub const STALE_SECONDS: u64 = 600;
/// git fetch, git push and gh talk to the network; everything else Host runs is local to the machine.
pub const NETWORK_TIMEOUT: u64 = 300;
/// Seconds gitleaks may take to scan what one push publishes, which is local work.
pub const GITLEAKS_TIMEOUT: u64 = 300;

/// The largest of values; 0 for none. For a constant that bounds several others.
pub(crate) const fn largest(values: &[u64]) -> u64 {
    let (mut i, mut most) = (0, 0);
    while i < values.len() {
        if values[i] > most {
            most = values[i];
        }
        i += 1;
    }
    most
}
/// A flag of `gitleaks git` by which its help tells a gitleaks that logs how many bytes it read, which alone shows a
/// text scanned in part (scan_text, host/scan.rs). gitleaks logs that from 8.21.4 and has the flag from 8.23.2, so the
/// flag proves the log, not the minimum GITLEAKS_INSTALL names: 8.23.2 and 8.23.3, which log it too, are let through.
pub const GITLEAKS_NEW_FLAG: &str = "--platform";
/// What the preflight tells a user whose machine lacks a gitleaks new enough (GITLEAKS_NEW_FLAG).
pub const GITLEAKS_INSTALL: &str = "install gitleaks 8.24 or later where the agents run \
    (https://github.com/gitleaks/gitleaks#installing; on Arch, `pacman -S gitleaks`)";
/// The comment that makes gitleaks skip its line. Spelled in two halves so that a change moving the line that holds
/// it is not refused by the push's own check for added allow comments (Host._allow_comments).
pub const GITLEAKS_ALLOW: &str = concat!("gitleaks", ":allow");
/// How many `[extend] path` steps gitleaks follows from its --config: the files one and two steps away are read, and
/// an [extend] in the second is not (maxExtendDepth in gitleaks' config/config.go; 8.30.1 checked). A gitleaks that
/// follows more steps finds no copy of the third file in Host._write_base_rules' directory, and fails to load.
pub const GITLEAKS_EXTEND_DEPTH: u32 = 2;
/// The namespace that marks a branch as a run's, locally and on origin; prune touches no branch outside it.
pub const BRANCH_PREFIX: &str = "orchestrator/";
/// The remote a run fetches from, pushes to and opens its pull request on.
pub const REMOTE: &str = "origin";
/// prune deletes a run's branch once its pull request is merged, or closed this long: time to reopen it. Seconds.
pub const CLOSED_BRANCH_GRACE: u64 = 14 * 24 * 3600;
/// GitHub rejects pull request bodies over 65536 characters; this leaves room for the frame. In characters.
pub const PR_SECTION_LIMIT: usize = 20_000;

/// The verdicts a verdict step's file starts with.
pub const APPROVE: &str = "APPROVE";
pub const CHANGES_REQUESTED: &str = "CHANGES_REQUESTED";
/// The outcomes of a run whose workflow has no verdict step, once its last step is done. FINISHED counts as
/// approved: the run did all it was asked to, though no agent judged the change. With the quality gate,
/// QUALITY_GATE_FAILED says it still failed after the last quality round, and no agent weighed that.
pub const FINISHED: &str = "FINISHED";
pub const QUALITY_GATE_FAILED: &str = "QUALITY_GATE_FAILED";
/// The outcomes that count as a run's success.
pub const SUCCEEDED: [&str; 2] = [APPROVE, FINISHED];
/// What the program's last line names in place of a verdict for a run that ended without one (cli::finish); never
/// a run's verdict, and never saved.
pub const NO_VERDICT: &str = "NO_VERDICT";
/// The first line of a report whose agent cannot go on without the human (parse_blocked).
pub const BLOCKED: &str = "BLOCKED:";
/// How a BLOCKED line with nothing after the colon shows its question.
pub const NO_QUESTION: &str = "(no question given)";

/// The quality gate. The rounds a run takes when it is given none. Its requests and the steps between its polls are
/// among the calls STALE_SECONDS outlasts (crate::workflow's LONGEST_UNBEATEN_CALL).
pub const DEFAULT_MAX_QUALITY_ROUNDS: u32 = 3;
/// Fix rounds a watched pull request may take (--max-watch-fixes) when none is given.
pub const DEFAULT_MAX_WATCH_FIXES: u32 = 3;
/// A workflow's max_files and max_lines when it sets none (Pipeline).
pub const DEFAULT_MAX_FILES: i64 = 15;
pub const DEFAULT_MAX_LINES: i64 = 600;
/// The workflow keys that hold them; a workflow file sets each to a whole number of at least 1.
pub const BUDGET_KEYS: [&str; 2] = ["max_files", "max_lines"];
/// Seconds each blocking step of a request to PyPI may take, to connect or to read, so one request can take it more
/// than once. What bounds the new-dependencies check as a whole is the quality round's deadline (SLOW_STEP_MARGIN).
pub const PYPI_TIMEOUT: u64 = 15;
/// The same for a request to crates.io.
pub const CRATES_IO_TIMEOUT: u64 = 15;
/// Seconds between two looks at the local gate's job.
pub const CI_POLL_SECONDS: u64 = 10;
/// Seconds between two looks at a job of a worktree's setup: shorter than the gate's, since the run waits on it before
/// its interview, and many take a few seconds.
pub const SETUP_POLL_SECONDS: u64 = 2;
/// How long the setup command of a run's worktree, or the copy of files into it, may take before it is stopped and the
/// run fails. Seconds.
pub const SETUP_TIMEOUT: u64 = 30 * 60;
/// How long one quality round may wait on the local gate's job before the run fails. Seconds.
pub const QUALITY_TIMEOUT: u64 = 1200;
/// git's switches for how it reads every pathspec, left out of the environment that crate::env::child_env gives, which
/// says who gets that: the engine's pathspecs are written in git's default syntax, and each switch changes what one
/// matches without an error, as under ICASE a `:(literal)` path such as top_literal's matches a file whose name differs
/// in case. The gate leaves them out of its own processes' environment for its own pathspecs, as tool_env says in
/// octoflow-gate, the release ci/gate.pin names.
pub const GIT_PATHSPEC_ENV: [&str; 4] =
    ["GIT_LITERAL_PATHSPECS", "GIT_GLOB_PATHSPECS", "GIT_NOGLOB_PATHSPECS", "GIT_ICASE_PATHSPECS"];
/// git's variables that name another repository than the one at a command's directory, or part of one, or that change
/// what a commit's history reads as, left out of the environment that crate::env::child_env gives, which says who gets
/// that: so the engine's git and an agent's work on the same files, commits and refs. Those of `git
/// rev-parse --local-env-vars`, but for GIT_CONFIG_PARAMETERS and GIT_CONFIG_COUNT, settings that may say how to reach
/// origin, and GIT_NO_REPLACE_OBJECTS, which crate::env::COMMITS_AS_MADE sets; and GIT_TEST_COMMIT_GRAPH, by which git
/// reads the commit-graph though core.commitGraph is off. Left out rather than set to a file that is empty: a clone
/// that is shallow has a `shallow` file of its own, which git must read. A script that needs one sets it itself.
pub const GIT_REPOSITORY_ENV: [&str; 13] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_PREFIX",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_SHALLOW_FILE",
    "GIT_GRAFT_FILE",
    "GIT_REPLACE_REF_BASE",
    "GIT_TEST_COMMIT_GRAPH",
];
/// A run's local refs are under a directory of their own here (crate::state::RunState::refs_prefix).
pub const LOCAL_REFS_PREFIX: &str = "refs/orchestrator/";
/// How many lines crate::host::last_lines keeps of a log it shows: herdr server's log, when it fails to start; the
/// local gate's output.
pub const CONSOLE_TAIL_LINES: usize = 60;

/// The default workflow's roles, key and label, in pane order. Each has its own --ROLE-model flag; another workflow's
/// roles take --model.
pub const ROLE_LABELS: [(&str, &str); 3] = [("spec", "Spec Collector"), ("build", "Builder"), ("review", "Reviewer")];

/// The agent harnesses a role can run in, by herdr's --kind, which is also the name of each one's CLI. Each needs
/// that CLI and its herdr integration (crate::harness::Harness::integration) where the agents run.
pub const HARNESS_NAMES: [&str; 5] = ["agy", "claude", "codex", "opencode", "pi"];
/// The harness of a role that names none.
pub const DEFAULT_HARNESS: &str = "claude";

/// The binary's name, as engine/Cargo.toml's `[[bin]]` gives it: what --version names, and the name cli::program_name
/// gives when the program was invoked by no file name.
pub const PROGRAM: &str = "octoflow";

/// The exit statuses of the orchestrator's commands, besides 0 for success.
pub const EXIT_ERROR: i32 = 1;
pub const EXIT_CHANGES_REQUESTED: i32 = 3;
/// Approved, but the pull request conflicts with its base, so it was opened as a draft.
pub const EXIT_CONFLICT: i32 = 4;
/// drain ran every spec and ticket it could, and some remain whose blockers are not finished, such as a pull request
/// still open.
pub const EXIT_WAITING: i32 = 5;
pub const EXIT_INTERRUPTED: i32 = 130;

#[cfg(test)]
mod tests;
