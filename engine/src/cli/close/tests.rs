//! close, through main's command on the CLI fixture: a FakeHost and a FakeHerdr whose workspace w1 is open, and on
//! a real repository with a worktree. That a closed run is not resumed is resumable_state's, in
//! engine/src/cli/start/tests.rs. That main connects to --machine's herdr is a check of target parsing here: the
//! fixture is the connection. A case that needs the workspace's close to fail, or the state saved meanwhile, scripts
//! the FakeHerdr: its close_error and its before_call.

use std::os::unix::fs::PermissionsExt;
use std::rc::Rc;

use indexmap::IndexMap;

use super::*;
use crate::cli::fixture::Cli;
use crate::cli::sweep::{Sweep, Sweeper};
use crate::cli::{Command, Target};
use crate::constants::{APPROVE, EXIT_ERROR, EXIT_INTERRUPTED, HEARTBEAT_SECONDS, STALE_SECONDS, WORKTREES_DIR};
use crate::herdr::fake::Call;
use crate::herdr::{HerdrError, HerdrServer};
use crate::host::fake::BASE_COMMIT;
use crate::host::tests::Repo;
use crate::host::{Host, GIT_STATUS_ARGS};
use crate::host_job::tests::{alive, until_written, WITH_A_CHILD};
use crate::json::object;
use crate::json::Object;
use crate::state::format_problem;
use crate::state::refs_prefix;
use crate::state::RunState;
use crate::test_support::resumable;
use crate::workflow::fixture::saved_run;
use serde_json::Value;

const CLOSE_ID: &str = "20261001-120000-a1b2c3";
const CLOSE_BRANCH: &str = "orchestrator/x-a1b2c3";

fn close_state() -> String {
    format!("/proj/.octoflow-ai/runs/{CLOSE_ID}/state.json")
}

fn worktree() -> String {
    format!("/proj/{WORKTREES_DIR}/a1b2c3")
}

/// The world of close's cases: the CLI fixture, workspace w1 open, no live pid.
struct Close {
    cli: Cli,
}

/// Fields put over add's defaults.
type Fields<'a> = &'a [(&'a str, Value)];

impl Close {
    fn new() -> Close {
        let mut cli = Cli::new();
        cli.f.herdr.state().workspaces.insert("w1".into());
        cli.f.pid_alive = Box::new(|_| false);
        Close { cli }
    }

    /// A run in workspace w1 that failed, a --worktree run unless worktree is false, whose worktree holds a.py
    /// uncommitted and whose branch is at its base, saved age seconds ago with fields; returns its saved state.
    fn add(&self, age: u64, worktree: bool, fields: Fields) -> Object {
        let mut state = RunState::new(CLOSE_ID, "a task", "/proj");
        state.phase = "build".into();
        state.round = 1;
        state.workspace_id = "w1".into();
        state.base = Some(BASE_COMMIT.into());
        state.base_branch = Some("main".into());
        state.branch = Some(CLOSE_BRANCH.into());
        state.error = Some("interrupted".into());
        state.worktree = worktree.then(self::worktree);
        let Value::Object(mut saved) = state.to_json() else { unreachable!("a state is saved as an object") };
        for (key, value) in fields {
            saved.insert(key.to_string(), value.clone());
        }
        let mut host = self.cli.f.host.state();
        host.files.insert(close_state(), format!("{}\n", Value::Object(saved.clone())));
        host.ages.insert(CLOSE_ID.into(), age);
        if worktree {
            host.worktrees.insert(self::worktree(), CLOSE_BRANCH.into());
            host.changed.insert(format!("{}/a.py", self::worktree()));
            host.branches.insert(CLOSE_BRANCH.to_string(), BASE_COMMIT.into());
        } else {
            host.branch = CLOSE_BRANCH.into();
            host.changed.insert("/proj/a.py".into());
        }
        host.ahead.insert(CLOSE_BRANCH.into(), 0);
        saved
    }

    /// main's close of run_ref (a1b2c3 by default) and more flags in /proj: its exit status and standard output.
    fn close(&self, more: &[&str]) -> (i32, String) {
        let mut argv = vec!["close", "--cwd", "/proj"];
        argv.extend(if more.is_empty() { &["a1b2c3"][..] } else { more });
        let status = self.cli.main(&argv);
        (status, self.cli.take_out())
    }

    /// The error close gives.
    fn error(&self) -> String {
        self.cli.error(&["close", "--cwd", "/proj", "a1b2c3"])
    }

    fn saved(&self) -> Object {
        self.cli.saved(CLOSE_ID).as_object().cloned().expect("an object")
    }

    fn closed(&self) -> Value {
        self.saved().get("closed").cloned().unwrap_or(Value::Null)
    }

    /// Everything of the project close might change: files, worktrees, branches and uncommitted changes.
    fn project(&self) -> String {
        let h = self.cli.f.host.state();
        format!("{:?}", (h.files.clone(), h.worktrees.clone(), h.branches.clone(), h.changed.clone()))
    }

    /// The git commands close ran that change a repository, as all but what it reads to decide do.
    fn changing_git_calls(&self) -> Vec<Vec<String>> {
        let reads = |args: &&Vec<String>| {
            args.as_slice() == GIT_STATUS_ARGS
                || matches!(args.get(..2), Some([a, b]) if a == "worktree" && b == "list")
                || matches!(args.first().map(String::as_str), Some("rev-parse" | "rev-list"))
        };
        self.cli.f.host.state().git_calls.iter().filter(|args| !reads(args)).cloned().collect()
    }

    fn calls(&self) -> Vec<Call> {
        self.cli.f.herdr.state().calls.clone()
    }

    fn assert_closed(&self, line: &str) {
        assert_eq!(self.closed(), Value::from(line));
        assert_eq!(self.cli.f.host.state().mtime_kept, [close_state()]);
    }
}

fn closing_w1() -> Vec<Call> {
    vec![Call::Close { workspace: "w1".into() }]
}

fn me() -> Value {
    Value::Object(object([
        ("host", Value::from("here")),
        ("pid", Value::from(4242)),
        ("started_at", Value::from("2026-09-30T07:00:00+00:00")),
    ]))
}

#[test]
fn the_workspace_is_told_and_closed_in_the_server_the_run_saved() {
    let c = Close::new();
    let pane: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap();
    c.cli.f.herdr.state().server = Some(pane);
    let saved = serde_json::json!({"HERDR_SOCKET_PATH": null, "HERDR_SESSION": "octoflow"});
    c.add(STALE_SECONDS + 1, true, &[("herdr_server", saved.clone())]);
    let run_s = serde_json::from_value::<HerdrServer>(saved).ok();
    // The run's workspace is open in its own server, not in the one close's environment reaches.
    c.cli.f.herdr.state().foreign_workspaces.insert((run_s.clone().unwrap(), "w1".into()));
    assert_eq!(c.close(&[]).0, 0);
    let reached = c.cli.f.herdr.state().reached.clone();
    assert_eq!(reached, [("w1".to_string(), run_s.clone()), ("w1".to_string(), run_s)]);
    assert_eq!(c.calls(), closing_w1());
}

#[test]
fn a_run_that_saved_no_server_is_closed_in_the_environment_s() {
    let c = Close::new();
    let pane: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap();
    c.cli.f.herdr.state().server = Some(pane.clone());
    c.add(STALE_SECONDS + 1, true, &[]);
    assert_eq!(c.close(&[]).0, 0);
    let reached = c.cli.f.herdr.state().reached.clone();
    assert_eq!(reached, [("w1".to_string(), Some(pane.clone())), ("w1".to_string(), Some(pane))]);
}

#[test]
fn the_sweep_gives_each_run_s_outcome() {
    let c = Close::new();
    c.add(STALE_SECONDS + 1, true, &[]);
    let out = |sweep| c.cli.with(|world| close_all(&Sweeper::of(world), world.places, "/proj", sweep).unwrap());
    // FakeHost's git status names a change by its whole path.
    let discarded = vec![format!("?? {}/a.py", worktree())];
    let preview = format!("close workspace w1; delete worktree {}; delete branch {CLOSE_BRANCH}", worktree());
    let closed = |done: String| {
        vec![RunClosed { run_id: CLOSE_ID.into(), outcome: Outcome::Closed { done, discarded: discarded.clone() } }]
    };
    assert_eq!(out(Sweep::DryRun), closed(preview));
    let done = "workspace closed; worktree deleted; branch deleted".to_string();
    assert_eq!(out(Sweep::Every), closed(done.clone()));
    assert_eq!(out(Sweep::Every), [RunClosed { run_id: CLOSE_ID.into(), outcome: Outcome::AlreadyClosed(done) }]);
}

#[test]
fn a_sweep_of_a_preview_closes_only_what_it_showed() {
    let c = Close::new();
    c.add(STALE_SECONDS + 1, true, &[]);
    let sweep = |sweep| c.cli.with(|world| close_all(&Sweeper::of(world), world.places, "/proj", sweep).unwrap());
    let preview = sweep(Sweep::DryRun);

    // Not in the preview, as a run the preview found running: not looked at.
    assert_eq!(sweep(Sweep::Given(&[])), []);
    assert_eq!(c.closed(), Value::Null);

    // Changed since: its worktree holds a change the preview did not show.
    let wt = worktree();
    c.cli.f.host.state().changed.insert(format!("{wt}/b.py"));
    let now = format!("close workspace w1; delete worktree {wt}; delete branch {CLOSE_BRANCH}");
    let skipped = format!("run {CLOSE_ID} changed since the preview: closing it would now {now}");
    assert_eq!(
        sweep(Sweep::Given(&preview)),
        [RunClosed { run_id: CLOSE_ID.into(), outcome: Outcome::Skipped(skipped) }]
    );
    assert_eq!(c.closed(), Value::Null);
    assert!(c.cli.f.host.state().worktrees.contains_key(&wt));

    // As previewed: closed.
    let preview = sweep(Sweep::DryRun);
    let Outcome::Closed { discarded, .. } = &preview[0].outcome else { panic!("{preview:?}") };
    let closed = sweep(Sweep::Given(&preview));
    let done = "workspace closed; worktree deleted; branch deleted".to_string();
    assert_eq!(
        closed,
        [RunClosed { run_id: CLOSE_ID.into(), outcome: Outcome::Closed { done, discarded: discarded.clone() } }]
    );
}

#[test]
fn a_sweep_s_close_that_fails_after_the_worktree_went_gives_what_went_with_it() {
    let c = Close::new();
    c.add(STALE_SECONDS + 1, true, &[locked()]);
    c.cli.f.host.state().delete_refs_error = Some("fatal: cannot lock ref".into());
    let runs = c.cli.with(|world| close_all(&Sweeper::of(world), world.places, "/proj", Sweep::Every).unwrap());
    let error = "could not delete the refs under refs/orchestrator/a1b2c3/: fatal: cannot lock ref".to_string();
    let discarded = vec![format!("?? {}/a.py", worktree())];
    assert_eq!(runs, [RunClosed { run_id: CLOSE_ID.into(), outcome: Outcome::Failed { error, discarded } }]);
}

#[test]
fn a_sweep_s_close_that_fails_with_the_worktree_still_there_discarded_nothing() {
    let c = Close::new();
    c.add(STALE_SECONDS + 1, true, &[]);
    c.cli.f.host.state().remove_error = Some("fatal: cannot remove a locked working tree".into());
    let runs = c.cli.with(|world| close_all(&Sweeper::of(world), world.places, "/proj", Sweep::Every).unwrap());
    let Outcome::Failed { error, discarded } = &runs[0].outcome else { panic!("{runs:?}") };
    assert!(error.contains("cannot remove a locked working tree"), "{error}");
    assert_eq!(discarded, &Vec::<String>::new());
}

#[test]
fn running_run_is_refused_untouched() {
    let c = Close::new();
    c.add(0, true, &[("error", Value::Null), ("owner", me())]);
    let before = c.project();
    assert_eq!(c.close(&[]), (EXIT_ERROR, String::new()));
    assert_eq!(
        c.error(),
        format!("run {CLOSE_ID} is still running (pid 4242 on here, beat 0s ago); stop it before closing it")
    );
    assert!(c.calls().is_empty());
    assert!(c.cli.f.host.state().git_calls.is_empty() && c.cli.f.host.state().writes.is_empty());
    assert_eq!(c.project(), before);
}

/// me() on host, its record saying its process started at "t0".
fn me_started(host: &str) -> Value {
    let Value::Object(mut owner) = me() else { unreachable!("me() is an object") };
    owner.insert("host".into(), Value::from(host));
    owner.insert("pid_started".into(), Value::from("t0"));
    Value::Object(owner)
}

impl Close {
    /// Make this machine's pid 4242 a live process that started at started, and no other pid a process's.
    fn pid_4242_started(&mut self, started: &'static str) {
        self.cli.f.pid_alive = Box::new(|pid| pid == 4242);
        self.cli.f.pid_started = Box::new(move |pid| (pid == 4242).then(|| started.to_string()));
    }
}

/// A1: a run whose heartbeat is late while its orchestrator, as its owner record names it, still runs here is a
/// running run to close, not a dead one: refused, by a dry run too, its worktree, branch and refs left.
#[test]
fn a_run_whose_heartbeat_is_late_while_its_orchestrator_still_runs_here_is_refused_untouched() {
    let mut c = Close::new();
    c.pid_4242_started("t0");
    c.add(STALE_SECONDS + 120, true, &[("error", Value::Null), ("owner", me_started("here")), locked()]);
    c.add_refs();
    let before = (c.project(), c.refs());
    let refused = format!(
        "run {CLOSE_ID} is still running (no heartbeat for 12m, but its orchestrator, pid 4242, is still running here); \
         stop it before closing it"
    );
    for more in [&["a1b2c3"][..], &["a1b2c3", "--dry-run"]] {
        assert_eq!(c.close(more), (EXIT_ERROR, String::new()), "{more:?}");
        assert_eq!(c.cli.error(&[&["close", "--cwd", "/proj"][..], more].concat()), refused, "{more:?}");
    }
    assert!(c.calls().is_empty() && c.cli.f.host.state().writes.is_empty());
    assert_eq!(c.changing_git_calls(), Vec::<Vec<String>>::new());
    assert_eq!((c.project(), c.refs()), before);
}

/// A3, and A1's run whose pid a later process took: a run whose heartbeat is late is closed as a dead one when its
/// orchestrator is not the process its owner record names on this machine, or is another machine's.
#[test]
fn a_late_run_whose_orchestrator_exited_or_runs_elsewhere_is_closed_as_a_dead_one() {
    // The process now holding pid 4242 started at that time; the owner's host.
    for (now_started, host) in [(None, "here"), (Some("t1"), "here"), (Some("t0"), "laptop")] {
        let mut c = Close::new();
        if let Some(started) = now_started {
            c.pid_4242_started(started);
        }
        c.add(STALE_SECONDS + 120, true, &[("error", Value::Null), ("owner", me_started(host)), locked()]);
        c.add_refs();
        assert_eq!(c.close(&[]).0, 0, "{now_started:?} {host}");
        assert_eq!(c.calls(), closing_w1());
        assert!(c.cli.f.host.state().worktrees.is_empty() && c.cli.f.host.state().branches.is_empty());
        assert_eq!(c.refs(), [OTHER_REF]);
        c.assert_closed("workspace closed; worktree deleted; branch deleted; refs deleted");
    }
}

#[test]
fn failed_worktree_run_loses_workspace_worktree_and_branch() {
    let c = Close::new();
    c.add(0, true, &[]);
    let (status, out) = c.close(&[]);
    assert_eq!(status, 0);
    let wt = worktree();
    assert_eq!(
        out,
        format!(
            "closed workspace w1\ndiscarding in {wt}:\n    ?? {wt}/a.py\ndeleted worktree {wt}\n\
             deleted branch {CLOSE_BRANCH}\nclosed run {CLOSE_ID}: workspace closed; worktree deleted; branch deleted\n"
        )
    );
    assert_eq!(c.calls(), closing_w1());
    {
        let h = c.cli.f.host.state();
        let removal = ("/proj".to_string(), ["worktree", "remove", "--force", &wt].map(String::from).to_vec());
        assert!(h.git_log.contains(&removal), "{:?}", h.git_log);
        assert!(h.worktrees.is_empty() && h.changed.is_empty() && h.branches.is_empty());
    }
    c.assert_closed("workspace closed; worktree deleted; branch deleted");
}

#[test]
fn a_clean_worktree_lists_nothing_to_discard() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.cli.f.host.state().changed.clear();
    assert!(!c.close(&[]).1.contains("discarding"));
}

#[test]
fn branch_with_commits_beyond_base_is_kept() {
    for (n, why) in [(1, "1 commit beyond the run's start"), (3, "3 commits beyond the run's start")] {
        let c = Close::new();
        c.add(0, true, &[]);
        c.cli.f.host.state().ahead.insert(CLOSE_BRANCH.into(), n);
        let (status, out) = c.close(&[]);
        assert_eq!(status, 0);
        assert!(out.contains(&format!("kept branch {CLOSE_BRANCH}: {why}\n")), "{out}");
        assert!(c.cli.f.host.state().branches.contains_key(CLOSE_BRANCH));
        assert!(c.cli.f.host.state().worktrees.is_empty());
        c.assert_closed(&format!("workspace closed; worktree deleted; branch kept: {why}"));
    }
}

#[test]
fn branch_of_a_run_without_a_base_is_kept() {
    let c = Close::new();
    c.add(0, true, &[("base", Value::Null)]);
    c.close(&[]);
    assert!(c.cli.f.host.state().branches.contains_key(CLOSE_BRANCH));
    c.assert_closed("workspace closed; worktree deleted; branch kept: the run has no base to compare it with");
}

#[test]
fn stale_runs_are_cleaned_up_as_failed_ones() {
    let cases: [(u64, Vec<(&str, Value)>); 2] = [
        (STALE_SECONDS + 1, vec![("error", Value::Null)]),
        (HEARTBEAT_SECONDS + 1, vec![("error", Value::Null), ("owner", me())]),
    ];
    for (age, fields) in cases {
        let c = Close::new();
        c.add(age, true, &fields);
        assert_eq!(c.close(&[]).0, 0);
        assert_eq!(c.calls(), closing_w1());
        assert!(c.cli.f.host.state().worktrees.is_empty() && c.cli.f.host.state().branches.is_empty());
        c.assert_closed("workspace closed; worktree deleted; branch deleted");
    }
}

#[test]
fn failed_in_place_run_only_loses_its_workspace() {
    let c = Close::new();
    c.add(0, false, &[]);
    assert_eq!(c.close(&[]), (0, format!("closed workspace w1\nclosed run {CLOSE_ID}: workspace closed\n")));
    assert_eq!(c.calls(), closing_w1());
    {
        let h = c.cli.f.host.state();
        assert!(h.git_calls.is_empty());
        assert_eq!(h.branch, CLOSE_BRANCH);
        assert_eq!(h.changed.iter().collect::<Vec<_>>(), ["/proj/a.py"]);
    }
    c.assert_closed("workspace closed");
}

#[test]
fn finished_no_pr_worktree_run_keeps_its_worktree() {
    let c = Close::new();
    c.add(0, true, &[("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE))]);
    let (status, out) = c.close(&[]);
    assert_eq!(status, 0);
    let wt = worktree();
    assert!(out.contains(&format!("worktree kept: {wt}")), "{out}");
    assert_eq!(c.calls(), closing_w1());
    {
        let h = c.cli.f.host.state();
        assert_eq!(h.worktrees.get(&wt).map(String::as_str), Some(CLOSE_BRANCH));
        assert_eq!(h.changed.iter().cloned().collect::<Vec<_>>(), [format!("{wt}/a.py")]);
        assert!(h.branches.contains_key(CLOSE_BRANCH));
    }
    c.assert_closed(&format!("workspace closed; worktree kept: {wt}"));
}

#[test]
fn finished_worktree_run_whose_worktree_went_with_its_pull_request() {
    let c = Close::new();
    let pr = ("pr_url", Value::from("https://github.com/o/r/pull/7"));
    c.add(0, true, &[("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE)), pr]);
    c.cli.f.host.state().worktrees = IndexMap::new();
    c.close(&[]);
    c.assert_closed("workspace closed");
}

#[test]
fn a_workspace_herdr_lacks_is_already_gone() {
    for workspace in ["w1", ""] {
        let c = Close::new();
        c.cli.f.herdr.state().workspaces.clear();
        c.add(0, true, &[("workspace_id", Value::from(workspace))]);
        let (status, out) = c.close(&[]);
        assert_eq!(status, 0);
        assert!(!out.contains("closed workspace"));
        assert!(c.calls().is_empty());
        c.assert_closed("workspace already gone; worktree deleted; branch deleted");
    }
}

#[test]
fn a_worktree_already_gone_still_has_its_branch_deleted() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.cli.f.host.state().worktrees = IndexMap::new();
    c.close(&[]);
    assert!(c.cli.f.host.state().branches.is_empty());
    c.assert_closed("workspace closed; worktree already gone; branch deleted");

    let c = Close::new();
    c.add(0, true, &[]);
    c.cli.f.host.state().worktrees = IndexMap::new();
    c.cli.f.host.state().branches = IndexMap::new();
    c.close(&[]);
    c.assert_closed("workspace closed; worktree already gone");
}

#[test]
fn close_of_one_run_and_its_dry_run_name_a_worktree_kept_as_not_its_own() {
    let c = Close::new();
    c.add(0, true, &[("worktree", Value::from("/elsewhere/mine"))]);
    {
        // The run's branch is still checked out in its own worktree, which its state no longer names.
        let mut h = c.cli.f.host.state();
        h.worktrees.insert("/elsewhere/mine".into(), "mine".into());
        h.changed.insert("/elsewhere/mine/b.py".into());
    }
    let before = c.project();
    let kept = format!("/elsewhere/mine (not the run's own, which goes at {WORKTREES_DIR}/a1b2c3)");
    let held = format!("checked out in {}", worktree());

    let (status, out) = c.close(&["a1b2c3", "--dry-run"]);

    let steps = format!("close workspace w1; keep worktree {kept}; keep branch {CLOSE_BRANCH}: {held}");
    assert_eq!((status, out), (0, format!("would close run {CLOSE_ID}: {steps}\n")));
    assert_eq!(c.project(), before);

    let (status, out) = c.close(&[]);

    let done = format!("workspace closed; worktree kept: {kept}; branch kept: {held}");
    let said = format!(
        "closed workspace w1\nkept worktree {kept}\nkept branch {CLOSE_BRANCH}: {held}\nclosed run {CLOSE_ID}: {done}\n"
    );
    assert_eq!((status, out), (0, said));
    assert_eq!(c.cli.f.host.state().worktrees.len(), 2);
    assert_eq!(c.cli.f.host.state().changed.len(), 2);
    c.assert_closed(&done);
}

#[test]
fn second_close_only_prints_the_record() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.close(&[]);
    c.cli.f.herdr.state().calls.clear();
    c.cli.f.host.state().git_calls.clear();
    let writes = c.cli.f.host.state().writes.clone();
    assert_eq!(
        c.close(&[]),
        (0, format!("run {CLOSE_ID} is already closed: workspace closed; worktree deleted; branch deleted\n"))
    );
    assert!(c.calls().is_empty() && c.cli.f.host.state().git_calls.is_empty());
    assert_eq!(c.cli.f.host.state().writes, writes);
}

#[test]
fn resume_of_a_closed_run_exits_1() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.close(&[]);
    for flags in [&[][..], &["--force"][..]] {
        let argv: Vec<&str> = ["resume", "--cwd", "/proj", "a1b2c3"].iter().chain(flags).copied().collect();
        assert_eq!(c.cli.main(&argv), EXIT_ERROR);
        assert!(c.cli.error(&argv).contains(&format!("run {CLOSE_ID} was closed; start a new run")));
    }
}

#[test]
fn state_saved_before_close_existed_loads_and_resumes() {
    let Value::Object(mut saved) = saved_run("build", 1, &["spec", "build"]).to_json() else { unreachable!() };
    saved.remove("closed");
    assert_eq!(resumable(&[], &saved).unwrap().closed, None);
}

#[test]
fn state_saved_meanwhile_is_not_overwritten() {
    let c = Close::new();
    c.add(0, true, &[]);
    // As the workspace closes.
    let host = Rc::clone(&c.cli.f.host);
    c.cli.f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::Close { .. }) {
            let text = host.state().files.get(&close_state()).cloned().unwrap();
            let Ok(Value::Object(mut saved)) = serde_json::from_str::<Value>(&text) else { unreachable!() };
            saved.insert("round".into(), Value::from(2));
            host.state().files.insert(close_state(), Value::Object(saved).to_string());
        }
    }));
    assert_eq!(c.close(&[]).0, EXIT_ERROR);
    let saved = c.saved();
    assert_eq!((saved.get("round"), saved.get("closed")), (Some(&Value::from(2)), Some(&Value::Null)));
}

#[test]
fn a_run_an_earlier_release_saved_is_left_to_that_release() {
    // Its state.json has no format: close says why (crate::state::format_problem) and touches nothing.
    let c = Close::new();
    let mut saved = c.add(0, true, &[]);
    saved.shift_remove("format");
    let text = format!("{}\n", Value::Object(saved));
    c.cli.f.host.state().files.insert(close_state(), text.clone());
    let problem = format_problem(&c.saved()).unwrap();
    assert_eq!(c.error(), problem);
    assert!(c.cli.f.herdr.state().calls.is_empty() && c.cli.f.host.state().git_calls.is_empty());
    assert_eq!(c.cli.f.host.state().files.get(&close_state()), Some(&text));
}

#[test]
fn the_error_of_a_state_saved_meanwhile_names_the_file() {
    let c = Close::new();
    c.add(0, true, &[]);
    let host = Rc::clone(&c.cli.f.host);
    c.cli.f.herdr.state().before_call = Some(Box::new(move |_| {
        let path = close_state();
        let text = host.state().files.get(&path).cloned().unwrap();
        host.state()
            .files
            .insert(path, text.replace("\"round\": 1", "\"round\": 2").replace("\"round\":1", "\"round\":2"));
    }));
    assert_eq!(c.error(), format!("{} changed while the run was closed; closed is not recorded", close_state()));
}

#[test]
fn herdr_failure_records_nothing() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.cli.f.herdr.state().close_error = Some(HerdrError::new("server_error", "herdr is down"));
    assert_eq!(c.close(&[]).0, EXIT_ERROR);
    assert!(c.error().contains("herdr is down"));
    assert_eq!(c.changing_git_calls(), Vec::<Vec<String>>::new());
    assert!(c.cli.f.host.state().writes.is_empty() && c.cli.f.host.state().worktrees.contains_key(&worktree()));
    assert_eq!(c.closed(), Value::Null);
}

#[test]
fn git_failure_records_nothing_and_a_second_close_finishes() {
    let c = Close::new();
    c.add(0, true, &[]);
    c.cli.f.host.state().remove_error = Some("fatal: cannot remove a locked working tree".into());
    assert_eq!(c.close(&[]).0, EXIT_ERROR);
    // A second close, which fails as the first did, the workspace gone with the first.
    assert!(c.error().contains("cannot remove a locked working tree"));
    assert!(c.cli.f.host.state().writes.is_empty());
    assert_eq!(c.closed(), Value::Null);
    assert!(c.cli.f.host.state().branches.contains_key(CLOSE_BRANCH));

    c.cli.f.host.state().remove_error = None;
    assert_eq!(c.close(&[]).0, 0);
    c.assert_closed("workspace already gone; worktree deleted; branch deleted");
}

const OTHER_REF: &str = "refs/orchestrator/d4e5f6/locked/tests";

/// What a run whose steps tests and build locked a file each saves as its locked.
fn locked() -> (&'static str, Value) {
    ("locked", serde_json::json!({"tests": ["tests/test_a.py"], "build": ["a.py"]}))
}

impl Close {
    /// Give the run two locked snapshots, and a run of another key one (OTHER_REF); the run's state must say it
    /// locked (locked()).
    fn add_refs(&self) {
        let refs = &mut self.cli.f.host.state().refs;
        for git_ref in ["refs/orchestrator/a1b2c3/locked/tests", "refs/orchestrator/a1b2c3/locked/build", OTHER_REF] {
            refs.insert(git_ref.to_string(), "snap1".to_string());
        }
    }

    fn refs(&self) -> Vec<String> {
        self.cli.f.host.state().refs.keys().map(String::from).collect()
    }
}

#[test]
fn every_closed_run_loses_its_refs_and_only_its() {
    let wt = worktree();
    let failed = [locked()];
    let not_failed = [("error", Value::Null), locked()];
    let finished =
        [("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE)), locked()];
    let discarded = "workspace closed; worktree deleted; branch deleted; refs deleted";
    let cases: [(u64, bool, Fields, String); 4] = [
        (0, true, &failed, discarded.into()),
        (0, false, &failed, "workspace closed; refs deleted".into()),
        (STALE_SECONDS + 1, true, &not_failed, discarded.into()),
        (0, true, &finished, format!("workspace closed; worktree kept: {wt}; refs deleted")),
    ];
    for (age, in_worktree, fields, line) in cases {
        let c = Close::new();
        c.add(age, in_worktree, fields);
        c.add_refs();
        let (status, out) = c.close(&[]);
        assert_eq!(status, 0);
        assert!(out.contains("deleted the refs under refs/orchestrator/a1b2c3/\n"), "{out}");
        assert!(out.ends_with(&format!("closed run {CLOSE_ID}: {line}\n")), "{out}");
        assert_eq!(c.refs(), [OTHER_REF]);
        c.assert_closed(&line);
    }
}

#[test]
fn failing_to_delete_the_refs_records_nothing_and_a_second_close_finishes() {
    let c = Close::new();
    c.add(0, false, &[locked()]);
    c.add_refs();
    c.cli.f.host.state().delete_refs_error = Some("fatal: cannot lock ref".into());
    assert_eq!(c.close(&[]).0, EXIT_ERROR);
    assert_eq!(c.error(), "could not delete the refs under refs/orchestrator/a1b2c3/: fatal: cannot lock ref");
    assert_eq!(c.closed(), Value::Null);
    assert_eq!(c.refs().len(), 3);

    c.cli.f.host.state().delete_refs_error = None;
    assert_eq!(c.close(&[]).0, 0);
    assert_eq!(c.refs(), [OTHER_REF]);
    c.assert_closed("workspace already gone; refs deleted");
}

#[test]
fn refs_a_failed_close_deleted_are_still_recorded_as_deleted() {
    // As after a close that deleted some or all of them and then failed.
    let c = Close::new();
    c.add(0, false, &[locked()]);
    assert_eq!(c.close(&[]).0, 0);
    c.assert_closed("workspace closed; refs deleted");
}

#[test]
fn refs_of_a_run_whose_first_lock_failed_are_deleted_too() {
    // Host::lock makes the ref before it can fail, and the run saves locked only once it has not.
    let c = Close::new();
    c.add(0, false, &[]);
    c.add_refs();
    assert_eq!(c.close(&[]).0, 0);
    assert_eq!(c.refs(), [OTHER_REF]);
    c.assert_closed("workspace closed; refs deleted");
}

#[test]
fn a_done_run_with_only_its_rounds_snapshots_has_them_deleted_and_its_preview_says_so() {
    // Its end in done deleted its locks' refs and kept its rounds' (Workflow::clean_up_locks); it saves no locked.
    let c = Close::new();
    c.add(0, false, &[("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE))]);
    {
        let refs = &mut c.cli.f.host.state().refs;
        for git_ref in ["refs/orchestrator/a1b2c3/round/1", "refs/orchestrator/a1b2c3/round/2", OTHER_REF] {
            refs.insert(git_ref.to_string(), "stored1".to_string());
        }
    }

    let (code, out) = c.close(&["a1b2c3", "--dry-run"]);
    assert_eq!(code, 0);
    assert_eq!(
        out,
        format!("would close run {CLOSE_ID}: close workspace w1; delete the refs under refs/orchestrator/a1b2c3/\n")
    );
    assert_eq!(c.refs().len(), 3);

    assert_eq!(c.close(&[]).0, 0);
    assert_eq!(c.refs(), [OTHER_REF]);
    c.assert_closed("workspace closed; refs deleted");
}

#[test]
fn a_done_run_still_ending_is_refused_untouched() {
    // Its orchestrator may be deleting its refs (Workflow::clean_up_locks) as close would.
    let c = Close::new();
    c.add(0, true, &[("phase", Value::from("done")), ("error", Value::Null), ("owner", me()), locked()]);
    c.add_refs();
    let before = c.project();
    assert_eq!(c.close(&[]), (EXIT_ERROR, String::new()));
    assert_eq!(
        c.error(),
        format!("run {CLOSE_ID} is still running (pid 4242 on here, beat 0s ago); stop it before closing it")
    );
    assert!(c.calls().is_empty());
    assert_eq!((c.project(), c.refs().len()), (before, 3));
}

#[test]
fn a_done_run_that_stopped_while_ending_closes_as_a_finished_one() {
    // RunState::health calls it stale; its worktree is still a --no-pr run's change.
    let c = Close::new();
    let ended = [("phase", Value::from("done")), ("error", Value::Null), ("owner", me()), locked()];
    c.add(STALE_SECONDS + 1, true, &ended);
    c.add_refs();
    assert_eq!(c.close(&[]).0, 0);
    c.assert_closed(&format!("workspace closed; worktree kept: {}; refs deleted", worktree()));
}

/// close_run of a1b2c3 on this machine's host, in a temporary directory that is no git repository, of a failed run
/// that locked what locked says: what close gives, and the run's saved closed after it, null when not recorded.
fn close_outside_a_repository(locked: &[(&str, Vec<String>)]) -> (Result<String, OrchestratorError>, Value) {
    let tmp = crate::test_support::TempDir::new();
    let host = crate::host::ProcessHost::local(&crate::interrupt::Interrupt::new());
    let mut state = RunState::new(CLOSE_ID, "x", &tmp.path());
    (state.phase, state.round, state.error) = ("build".into(), 1, Some("interrupted".into()));
    for (step, paths) in locked {
        state.locked.insert(step.to_string(), paths.clone());
    }
    let path = format!("{}/state.json", state.dir());
    host.write(&path, &state.to_text(), false).unwrap();
    let mut cli = Cli::new();
    cli.f.pid_alive = Box::new(|_| false);
    let closed = cli.with(|world| {
        close_run(&Sweeper { host: &host, ..Sweeper::of(world) }, world.places, &tmp.path(), "a1b2c3", false)
    });
    let saved = serde_json::from_str::<Value>(&host.read(&path).unwrap().unwrap()).unwrap();
    (closed, saved.get("closed").cloned().unwrap_or(Value::Null))
}

#[test]
fn close_all_leaves_out_a_run_directory_whose_name_is_not_utf_8_saying_so_once() {
    // Its name names no run, so neither the dry run nor the close reads it as one, and each says so by its bytes.
    use std::os::unix::ffi::OsStrExt;
    let tmp = crate::test_support::TempDir::new();
    let runs = format!("{}/{RUNS_DIR}", tmp.path());
    let odd = std::path::Path::new(&runs).join(std::ffi::OsStr::from_bytes(b"x\xff"));
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::write(odd.join("state.json"), RunState::new("x", "t", &tmp.path()).to_text()).unwrap();
    let host = crate::host::ProcessHost::local(&crate::interrupt::Interrupt::new());
    let skipped = format!("skipped: {runs}/x\\xff is not a run: its name is not UTF-8; rename or remove it\n");
    for (sweep, count) in [(Sweep::DryRun, "0 to close"), (Sweep::Every, "0 closed")] {
        let cli = Cli::new();
        let closed = cli.with(|world| {
            close_all(&Sweeper { host: &host, ..Sweeper::of(world) }, world.places, &tmp.path(), sweep).unwrap()
        });
        assert_eq!(closed, vec![]);
        assert_eq!(*cli.out.borrow(), format!("{skipped}{count}, 0 skipped, 0 already closed\n"));
    }
    assert!(odd.join("state.json").is_file());
}

#[test]
fn a_run_outside_a_git_repository_closes_without_git() {
    // A --no-pr run is how a directory that is no repository is run (Workflow's start check); it locked nothing.
    let (closed, saved) = close_outside_a_repository(&[]);
    assert_eq!(closed.unwrap(), "workspace already gone");
    assert_eq!(saved, Value::from("workspace already gone"));
}

#[test]
fn a_run_that_locked_in_a_directory_git_now_refuses_is_not_closed() {
    // Its refs are somewhere git cannot reach now, as in a checkout git calls of dubious ownership: closing it
    // would record refs deleted while they stay. Fixing git and closing again finishes.
    let (closed, saved) = close_outside_a_repository(&[("tests", vec!["tests/test_a.py".to_string()])]);
    let error = closed.unwrap_err().0;
    assert!(error.starts_with("could not delete the refs under refs/orchestrator/a1b2c3/: "), "{error}");
    assert_eq!(saved, Value::Null);
}

#[test]
fn on_a_machine() {
    let c = Close::new();
    c.add(0, true, &[]);
    assert_eq!(c.close(&["a1b2c3", "--machine", "m"]).0, 0);
    let target = Target { machine: Some("m".into()), cwd: Some("/proj".into()), acp: false };
    assert_eq!(c.cli.command(&["close", "--cwd", "/proj", "a1b2c3", "--machine", "m"]).target(), Some(&target));
}

#[test]
fn args() {
    let c = Cli::new();
    let target = Target { machine: Some("m".into()), cwd: Some("~/proj".into()), acp: false };
    assert_eq!(
        c.command(&["close", "a1b2c3", "--machine", "m", "--cwd", "~/proj"]),
        Command::Close { target, run_ref: Some("a1b2c3".into()), dry_run: false }
    );
    for argv in [&["close", "a1b2c3", "--machine", "m"][..], &["close"][..]] {
        let refused = crate::cli::parse_args(argv.iter().map(std::ffi::OsString::from), &c.config).unwrap_err();
        assert_eq!(refused.exit_code(), 2, "{argv:?}");
    }
}

// -- close in a real repository --------------------------------------------------------------------------------------

#[test]
fn close_on_real_git() {
    // A failed --worktree run: its dirty worktree is removed by force, and its branch, at base, deleted. The user's
    // status.showUntrackedFiles=no does not hide the new file from the list of what goes with the worktree.
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    repo.git(&["config", "status.showUntrackedFiles", "no"]);
    let base = repo.base().to_string();
    let wt = format!("{}/{WORKTREES_DIR}/a1b2c3", repo.path);
    repo.host.add_worktree(&repo.path, &wt, &base).unwrap();
    repo.host.git(&wt, &["switch", "--quiet", "-c", CLOSE_BRANCH]).unwrap();
    crate::host::tests::put(&format!("{wt}/app.py"), "changed\n");
    crate::host::tests::put(&format!("{wt}/new.py"), "new\n");
    let mut state = RunState::new(CLOSE_ID, "x", &repo.path);
    state.phase = "build".into();
    state.round = 1;
    state.workspace_id = "w1".into();
    state.base = Some(base);
    state.base_branch = Some("main".into());
    state.branch = Some(CLOSE_BRANCH.into());
    state.error = Some("interrupted".into());
    state.worktree = Some(wt.clone());
    state.locked.insert("tests".to_string(), vec!["app.py".to_string()]);
    let path = format!("{}/state.json", state.dir());
    repo.host.write(&path, &state.to_text(), false).unwrap();
    crate::host::tests::set_mtime(&path, 1_000_000_000);
    // The setup command its killed orchestrator left running there.
    let child = format!("{}/child", repo.outside);
    let dir = crate::host_job::next_dir(&repo.host, &state.setup_dir()).unwrap();
    crate::host_job::HostJob::start(&repo.host, &crate::interrupt::Interrupt::new(), &dir, WITH_A_CHILD, &[&child])
        .unwrap();
    until_written(&child);
    let other = "refs/orchestrator/d4e5f6/locked/tests";
    for git_ref in [state.lock_ref("tests").as_str(), other] {
        repo.git(&["update-ref", git_ref, state.base.as_deref().unwrap()]);
    }
    let mut cli = Cli::new();
    cli.f.pid_alive = Box::new(|_| false);
    let closed = cli
        .with(|world| {
            close_run(&Sweeper { host: &repo.host, ..Sweeper::of(world) }, world.places, &repo.path, "a1b2c3", false)
        })
        .unwrap();
    assert_eq!(closed, "workspace already gone; worktree deleted; branch deleted; refs deleted");
    assert!(!alive(&crate::host::tests::read(&child)));
    assert_eq!(repo.git(&["for-each-ref", "--format=%(refname)", "refs/orchestrator/"]), format!("{other}\n"));
    let out = cli.take_out();
    assert!(out.contains(&format!("discarding in {wt}:\n     M app.py\n    ?? new.py\n")), "{out}");
    assert!(!std::path::Path::new(&wt).exists());
    assert!(!repo.git(&["worktree", "list", "--porcelain"]).contains(&wt));
    assert_eq!(repo.host.branch_commit(&repo.path, CLOSE_BRANCH).unwrap(), None);
    let saved = serde_json::from_str::<Value>(&repo.host.read(&path).unwrap().unwrap()).unwrap();
    assert_eq!(saved.get("closed"), Some(&Value::from(closed.as_str())));
    assert_eq!(repo.host.mtime(&path).unwrap(), 1_000_000_000);
    assert!(cli.f.herdr.state().calls.is_empty());
}

/// A project on real git for the failed run CLOSE_ID, which save_run saves, its branch CLOSE_BRANCH at its base.
struct RealProject {
    repo: Repo,
}

impl RealProject {
    fn new() -> RealProject {
        let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
        repo.git(&["branch", CLOSE_BRANCH]);
        RealProject { repo }
    }

    /// A worktree of the project at path, on branch, with new.py uncommitted in it.
    fn add_worktree(&self, path: &str, branch: &str) {
        self.repo.git(&["worktree", "add", "--quiet", path, branch]);
        crate::host::tests::put(&format!("{path}/new.py"), "new\n");
    }

    /// Save the run as started in the project under the spelling cwd, with worktree as its own.
    fn save_run(&self, cwd: &str, worktree: &str) {
        self.save_run_as(CLOSE_ID, CLOSE_BRANCH, cwd, worktree);
    }

    /// save_run for the run run_id, whose saved branch is branch.
    fn save_run_as(&self, run_id: &str, branch: &str, cwd: &str, worktree: &str) {
        let mut state = RunState::new(run_id, "x", cwd);
        (state.phase, state.round, state.error) = ("build".into(), 1, Some("interrupted".into()));
        (state.base, state.branch) = (Some(self.repo.base().to_string()), Some(branch.into()));
        state.worktree = Some(worktree.to_string());
        self.repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
    }

    /// The outcome of the run in a sweep of the project given as cwd, and what the sweep printed.
    fn sweep(&self, cwd: &str, sweep: Sweep<RunClosed>) -> (Outcome, String) {
        let mut cli = Cli::new();
        cli.f.pid_alive = Box::new(|_| false);
        let mut runs = cli
            .with(|world| close_all(&Sweeper { host: &self.repo.host, ..Sweeper::of(world) }, world.places, cwd, sweep))
            .unwrap();
        assert_eq!(runs.len(), 1, "{runs:?}");
        (runs.remove(0).outcome, cli.take_out())
    }

    fn has_branch(&self) -> bool {
        self.repo.host.branch_commit(&self.repo.path, CLOSE_BRANCH).unwrap().is_some()
    }

    /// Close the run run_id, or preview it when dry_run says so: what it came to, and what was printed.
    fn close(&self, run_id: &str, dry_run: bool) -> (String, String) {
        let mut cli = Cli::new();
        cli.f.pid_alive = Box::new(|_| false);
        let done = cli
            .with(|world| {
                let sweeper = Sweeper { host: &self.repo.host, ..Sweeper::of(world) };
                close_run(&sweeper, world.places, &self.repo.path, run_id, dry_run)
            })
            .unwrap();
        (done, cli.take_out())
    }

    /// The names of the refs that the project's runs keep.
    fn refs(&self) -> Vec<String> {
        let listed = self.repo.git(&["for-each-ref", "--format=%(refname)", "refs/orchestrator/"]);
        listed.lines().map(str::to_string).collect()
    }
}

#[test]
fn a_worktree_that_is_not_the_run_s_own_is_kept_with_its_changes_and_the_run_closed() {
    // One made by hand and another run's, each on a branch of its own and on the closed run's.
    for by_hand in [true, false] {
        for holds_the_run_s_branch in [false, true] {
            let p = RealProject::new();
            let cwd = p.repo.path.as_str();
            let tree =
                if by_hand { format!("{}/mine", p.repo.outside) } else { format!("{cwd}/{WORKTREES_DIR}/d4e5f6") };
            p.repo.git(&["branch", "other"]);
            p.add_worktree(&tree, if holds_the_run_s_branch { CLOSE_BRANCH } else { "other" });
            p.save_run(cwd, &tree);
            let why = format!("{tree} (not the run's own, which goes at {WORKTREES_DIR}/a1b2c3)");
            let (would, did) = if holds_the_run_s_branch {
                let held = format!("checked out in {tree}");
                (format!("keep branch {CLOSE_BRANCH}: {held}"), format!("branch kept: {held}"))
            } else {
                (format!("delete branch {CLOSE_BRANCH}"), "branch deleted".to_string())
            };

            let (preview, out) = p.sweep(cwd, Sweep::DryRun);

            assert_eq!(preview, Outcome::Closed { done: format!("keep worktree {why}; {would}"), discarded: vec![] });
            assert!(!out.contains("discard"), "{out}");

            let (closed, out) = p.sweep(cwd, Sweep::Every);

            let done = format!("workspace already gone; worktree kept: {why}; {did}");
            assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
            assert!(out.contains(&format!("kept worktree {why}\n")), "{out}");
            assert_eq!(crate::host::tests::read(&format!("{tree}/new.py")), "new\n");
            assert!(p.repo.host.is_worktree(cwd, &tree).unwrap());
            assert_eq!(p.has_branch(), holds_the_run_s_branch);
        }
    }
}

#[test]
fn a_link_where_the_run_s_worktree_goes_does_not_make_the_worktree_it_leads_to_the_run_s() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let (tree, own) = (format!("{}/mine", p.repo.outside), format!("{cwd}/{WORKTREES_DIR}/a1b2c3"));
    p.add_worktree(&tree, CLOSE_BRANCH);
    std::fs::create_dir_all(format!("{cwd}/{WORKTREES_DIR}")).unwrap();
    std::os::unix::fs::symlink(&tree, &own).unwrap();
    p.save_run(cwd, &own);

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    assert!(matches!(&closed, Outcome::Closed { discarded, .. } if discarded.is_empty()), "{closed:?}");
    assert_eq!(crate::host::tests::read(&format!("{tree}/new.py")), "new\n");
}

#[test]
fn a_linked_worktrees_directory_does_not_make_the_worktrees_it_leads_to_the_run_s() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let tree = format!("{}/trees/a1b2c3", p.repo.outside);
    p.add_worktree(&tree, CLOSE_BRANCH);
    std::os::unix::fs::symlink(format!("{}/trees", p.repo.outside), format!("{cwd}/{WORKTREES_DIR}")).unwrap();
    p.save_run(cwd, &format!("{cwd}/{WORKTREES_DIR}/a1b2c3"));

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let why = format!("{WORKTREES_DIR}/a1b2c3 leads there through a symbolic link, so it may not be the run's own");
    let done = format!("workspace already gone; worktree kept: {tree} ({why}); branch kept: checked out in {tree}");
    assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
    assert_eq!(crate::host::tests::read(&format!("{tree}/new.py")), "new\n");
}

#[test]
fn a_branch_another_worktree_has_too_is_kept_when_the_run_s_own_goes() {
    // Listed by git before the run's own, and after it.
    for other in ["000000", "zzzzzz"] {
        let p = RealProject::new();
        let cwd = p.repo.path.as_str();
        let [own, other] = ["a1b2c3", other].map(|name| format!("{cwd}/{WORKTREES_DIR}/{name}"));
        p.add_worktree(&own, CLOSE_BRANCH);
        p.repo.git(&["worktree", "add", "--quiet", "--force", &other, CLOSE_BRANCH]);
        p.save_run(cwd, &own);
        let held = format!("checked out in {other}");

        let (preview, _) = p.sweep(cwd, Sweep::DryRun);
        let (closed, _) = p.sweep(cwd, Sweep::Every);

        let discarded = vec!["?? new.py".to_string()];
        let would = format!("delete worktree {own}; keep branch {CLOSE_BRANCH}: {held}");
        assert_eq!(preview, Outcome::Closed { done: would, discarded: discarded.clone() });
        let done = format!("workspace already gone; worktree deleted; branch kept: {held}");
        assert_eq!(closed, Outcome::Closed { done, discarded });
        assert!(!std::path::Path::new(&own).exists());
        assert!(p.has_branch());
    }
}

#[test]
fn a_run_whose_saved_worktree_leads_through_a_dangling_link_is_closed() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let link = format!("{}/link", p.repo.outside);
    std::os::unix::fs::symlink(format!("{}/moved-away", p.repo.outside), &link).unwrap();
    p.save_run(cwd, &format!("{link}/{WORKTREES_DIR}/a1b2c3"));

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let done = "workspace already gone; worktree already gone; branch deleted".to_string();
    assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
    assert!(!p.has_branch());
}

#[test]
fn a_run_whose_worktree_s_directory_was_deleted_is_closed_with_the_branch_git_holds_for_it_kept() {
    // The worktree itself, and the directory that .octoflow-ai/worktrees leads to.
    for linked in [false, true] {
        let p = RealProject::new();
        let cwd = p.repo.path.as_str();
        let trees = format!("{cwd}/{WORKTREES_DIR}");
        let real = if linked { format!("{}/trees", p.repo.outside) } else { trees.clone() };
        std::fs::create_dir_all(&real).unwrap();
        if linked {
            std::os::unix::fs::symlink(&real, &trees).unwrap();
        }
        p.add_worktree(&format!("{real}/a1b2c3"), CLOSE_BRANCH);
        p.save_run(cwd, &format!("{trees}/a1b2c3"));
        std::fs::remove_dir_all(&real).unwrap();

        let (closed, _) = p.sweep(cwd, Sweep::Every);

        let kept = format!("branch kept: git has it checked out in {real}/a1b2c3, which is gone");
        let done = format!("workspace already gone; worktree already gone; {kept}");
        assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
        assert!(p.has_branch());
    }
}

#[test]
fn a_run_whose_own_place_cannot_be_entered_is_closed_with_the_worktree_it_names_kept() {
    // .octoflow-ai/worktrees, and the run's own directory in it.
    for closed_dir in [WORKTREES_DIR.to_string(), format!("{WORKTREES_DIR}/a1b2c3")] {
        let p = RealProject::new();
        let cwd = p.repo.path.as_str();
        let mine = format!("{}/mine", p.repo.outside);
        p.add_worktree(&mine, CLOSE_BRANCH);
        p.save_run(cwd, &mine);
        std::fs::create_dir_all(format!("{cwd}/{WORKTREES_DIR}/a1b2c3")).unwrap();
        let closed_dir = format!("{cwd}/{closed_dir}");
        let set_mode = |mode| std::fs::set_permissions(&closed_dir, std::fs::Permissions::from_mode(mode)).unwrap();

        set_mode(0o000);
        let (closed, _) = p.sweep(cwd, Sweep::Every);
        // So that the project can be deleted.
        set_mode(0o755);

        let why = format!("not the run's own, which goes at {WORKTREES_DIR}/a1b2c3");
        let done = format!("workspace already gone; worktree kept: {mine} ({why}); branch kept: checked out in {mine}");
        assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
        assert_eq!(crate::host::tests::read(&format!("{mine}/new.py")), "new\n");
    }
}

#[test]
fn a_worktree_where_two_runs_of_one_key_would_each_have_theirs_is_kept() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let tree = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    p.add_worktree(&tree, CLOSE_BRANCH);
    p.save_run(cwd, &tree);
    let other = RunState::new("20261111-111111-a1b2c3", "x", cwd);
    // Without a state.json, so that the sweep has one run.
    std::fs::create_dir_all(other.dir()).unwrap();

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let kept = format!("{tree} (run {} has the same key, so it may be that run's)", other.run_id);
    let done = format!("workspace already gone; worktree kept: {kept}; branch kept: checked out in {tree}");
    assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
    assert_eq!(crate::host::tests::read(&format!("{tree}/new.py")), "new\n");
}

#[test]
fn a_branch_a_kept_worktree_bisects_is_kept_and_the_run_closed() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let tree = format!("{}/mine", p.repo.outside);
    p.add_worktree(&tree, CLOSE_BRANCH);
    p.repo.host.git(&tree, &["bisect", "start"]).unwrap();
    p.repo.host.git(&tree, &["switch", "--quiet", "--detach", "--ignore-other-worktrees"]).unwrap();
    p.save_run(cwd, &tree);
    let held = format!("checked out in {tree}");

    let (preview, _) = p.sweep(cwd, Sweep::DryRun);
    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let ends = |outcome: &Outcome, end: &str| matches!(outcome, Outcome::Closed { done, .. } if done.ends_with(end));
    assert!(ends(&preview, &format!("keep branch {CLOSE_BRANCH}: {held}")), "{preview:?}");
    assert!(ends(&closed, &format!("branch kept: {held}")), "{closed:?}");
    assert!(p.has_branch());
}

#[test]
fn a_run_s_own_worktree_goes_after_the_project_moved_and_left_a_link() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let tree = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    p.add_worktree(&tree, CLOSE_BRANCH);
    p.save_run(cwd, &tree);
    let moved = format!("{}/moved", p.repo.outside);
    std::fs::rename(cwd, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, cwd).unwrap();

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let done = "workspace already gone; worktree deleted; branch deleted".to_string();
    assert_eq!(closed, Outcome::Closed { done, discarded: vec!["?? new.py".to_string()] });
    assert!(!std::path::Path::new(&tree).exists());
    assert!(!p.has_branch());
}

#[test]
fn the_branch_of_a_run_whose_worktree_is_gone_is_kept_while_another_worktree_has_it() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let tree = format!("{}/mine", p.repo.outside);
    p.add_worktree(&tree, CLOSE_BRANCH);
    p.save_run(cwd, &format!("{cwd}/{WORKTREES_DIR}/a1b2c3"));

    let (closed, _) = p.sweep(cwd, Sweep::Every);

    let done = format!("workspace already gone; worktree already gone; branch kept: checked out in {tree}");
    assert_eq!(closed, Outcome::Closed { done, discarded: vec![] });
}

#[test]
fn a_run_s_own_worktree_goes_under_either_spelling_of_the_project_s_path() {
    // The path the run was started with, and the one close is given.
    for (started_by_link, closed_by_link) in [(true, true), (true, false), (false, true)] {
        let p = RealProject::new();
        let link = format!("{}/link", p.repo.outside);
        std::os::unix::fs::symlink(&p.repo.path, &link).unwrap();
        let spelled = |by_link: bool| if by_link { link.as_str() } else { p.repo.path.as_str() };
        let tree = format!("{}/{WORKTREES_DIR}/a1b2c3", spelled(started_by_link));
        p.add_worktree(&tree, CLOSE_BRANCH);
        p.save_run(spelled(started_by_link), &tree);

        let (closed, _) = p.sweep(spelled(closed_by_link), Sweep::Every);

        let done = "workspace already gone; worktree deleted; branch deleted".to_string();
        assert_eq!(closed, Outcome::Closed { done, discarded: vec!["?? new.py".to_string()] });
        assert!(!std::path::Path::new(&tree).exists());
        assert!(!p.has_branch());
    }
}

#[test]
fn on_real_git_a_branch_at_the_commit_the_runs_work_started_from_has_none_of_its_own() {
    // The base is a commit further back: the checkout held one origin's base branch lacked.
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let start = repo.commit(&[("app.py", "unpushed\n")], "unpushed");
    let mut state = RunState::new(CLOSE_ID, "x", &repo.path);
    (state.phase, state.round, state.error) = ("build".into(), 1, Some("interrupted".into()));
    (state.base, state.start_commit) = (repo.base.clone(), Some(start.clone()));
    state.branch = Some(CLOSE_BRANCH.into());
    repo.git(&["branch", "--quiet", CLOSE_BRANCH]);
    let mut cli = Cli::new();
    cli.f.pid_alive = Box::new(|_| false);
    let close = |state: &RunState| {
        repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
        cli.with(|world| {
            close_run(&Sweeper { host: &repo.host, ..Sweeper::of(world) }, world.places, &repo.path, "a1b2c3", false)
        })
        .unwrap()
    };

    // An in-place run's branch is the human's to sort out, whatever is on it.
    assert_eq!(close(&state), "workspace already gone");
    assert_eq!(repo.host.branch_commit(&repo.path, CLOSE_BRANCH).unwrap(), Some(start));

    state.worktree = Some(format!("{}/{WORKTREES_DIR}/a1b2c3", repo.path));
    assert_eq!(close(&state), "workspace already gone; worktree already gone; branch deleted");
    assert_eq!(repo.host.branch_commit(&repo.path, CLOSE_BRANCH).unwrap(), None);
}

// -- close --all ----------------------------------------------------------------------------------------------------

/// The five runs of the spec's project, in run id order: finished in place, failed in a worktree (CLOSE_ID's, with
/// a.py uncommitted), stale in place, running, and closed. Each but the closed one has a workspace of its own.
const FINISHED: &str = "20261001-110000-aaaaa1";
const STALE: &str = "20261001-130000-ccccc3";
const LIVE: &str = "20261001-140000-ddddd4";
const CLOSED: &str = "20261001-150000-eeeee5";

impl Close {
    /// Save an in-place run of id in workspace w-<id>, open in herdr, saved age seconds ago with fields over a failed
    /// run's.
    fn add_in_place(&self, id: &str, age: u64, fields: Fields) {
        let mut state = RunState::new(id, "a task", "/proj");
        (state.phase, state.round, state.error) = ("build".into(), 1, Some("interrupted".into()));
        state.workspace_id = format!("w-{id}");
        self.cli.f.herdr.state().workspaces.insert(state.workspace_id.clone());
        let Value::Object(mut saved) = state.to_json() else { unreachable!("a state is saved as an object") };
        for (key, value) in fields {
            saved.insert(key.to_string(), value.clone());
        }
        self.cli.save(&Value::Object(saved), age);
    }

    /// The five runs.
    fn project_of_five() -> Close {
        let c = Close::new();
        let finished = [("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE))];
        c.add_in_place(FINISHED, 0, &finished);
        c.add(0, true, &[]);
        c.add_in_place(STALE, STALE_SECONDS + 1, &[("error", Value::Null)]);
        c.add_in_place(LIVE, 0, &[("error", Value::Null), ("owner", me())]);
        c.add_in_place(CLOSED, 0, &[("closed", Value::from("workspace closed"))]);
        c
    }

    fn closed_of(&self, id: &str) -> Value {
        self.cli.saved(id).get("closed").cloned().unwrap_or(Value::Null)
    }
}

fn running_skipped() -> String {
    format!("skipped: run {LIVE} is still running (pid 4242 on here, beat 0s ago); stop it before closing it")
}

#[test]
fn close_all_closes_what_close_would_and_skips_the_running_run() {
    let c = Close::project_of_five();
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, 0);
    let wt = worktree();
    assert_eq!(
        out,
        format!(
            "closed workspace w-{FINISHED}\nclosed run {FINISHED}: workspace closed\n\
             closed workspace w1\ndiscarding in {wt}:\n    ?? {wt}/a.py\ndeleted worktree {wt}\n\
             deleted branch {CLOSE_BRANCH}\nclosed run {CLOSE_ID}: workspace closed; worktree deleted; branch deleted\n\
             closed workspace w-{STALE}\nclosed run {STALE}: workspace closed\n\
             {}\n\
             3 closed, 1 skipped, 1 already closed\n",
            running_skipped()
        )
    );
    for id in [FINISHED, STALE] {
        assert_eq!(c.closed_of(id), Value::from("workspace closed"));
    }
    assert_eq!(c.closed_of(CLOSE_ID), Value::from("workspace closed; worktree deleted; branch deleted"));
    assert_eq!((c.closed_of(LIVE), c.closed_of(CLOSED)), (Value::Null, Value::from("workspace closed")));
    assert!(c.cli.f.herdr.state().workspaces.contains(&format!("w-{LIVE}")));
}

#[test]
fn close_all_dry_run_says_what_each_would_lose_and_changes_nothing() {
    let c = Close::project_of_five();
    c.add_refs();
    let before = (c.project(), c.refs());
    let (status, out) = c.close(&["--all", "--dry-run"]);
    assert_eq!(status, 0);
    let wt = worktree();
    assert_eq!(
        out,
        format!(
            "would close run {FINISHED}: close workspace w-{FINISHED}\n\
             would discard in {wt}:\n    ?? {wt}/a.py\n\
             would close run {CLOSE_ID}: close workspace w1; delete worktree {wt}; delete branch {CLOSE_BRANCH}; \
             delete the refs under refs/orchestrator/a1b2c3/\n\
             would close run {STALE}: close workspace w-{STALE}\n\
             {}\n\
             3 to close, 1 skipped, 1 already closed\n",
            running_skipped()
        )
    );
    assert_eq!((c.project(), c.refs()), before);
    assert!(c.calls().is_empty() && c.cli.f.host.state().writes.is_empty());
    assert_eq!(c.changing_git_calls(), Vec::<Vec<String>>::new());
}

#[test]
fn a_dry_run_of_one_run_changes_nothing() {
    let c = Close::new();
    c.add(0, true, &[]);
    let before = c.project();
    let wt = worktree();
    assert_eq!(
        c.close(&["a1b2c3", "--dry-run"]),
        (
            0,
            format!(
                "would discard in {wt}:\n    ?? {wt}/a.py\n\
                 would close run {CLOSE_ID}: close workspace w1; delete worktree {wt}; delete branch {CLOSE_BRANCH}\n"
            )
        )
    );
    assert_eq!(c.project(), before);
    assert!(c.calls().is_empty() && c.cli.f.host.state().writes.is_empty());
    assert_eq!(c.changing_git_calls(), Vec::<Vec<String>>::new());
}

#[test]
fn one_failing_close_does_not_stop_the_others_and_fails_the_sweep() {
    let c = Close::project_of_five();
    c.cli.f.host.state().remove_error = Some("fatal: cannot remove a locked working tree".into());
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, EXIT_ERROR);
    assert!(out.contains(&format!("could not close run {CLOSE_ID}: ")), "{out}");
    assert!(out.contains("cannot remove a locked working tree"), "{out}");
    assert!(out.ends_with("2 closed, 1 skipped, 1 already closed, 1 failed\n"), "{out}");
    assert_eq!(c.closed_of(CLOSE_ID), Value::Null);
    for id in [FINISHED, STALE] {
        assert_eq!(c.closed_of(id), Value::from("workspace closed"));
    }
}

#[test]
fn a_run_that_started_running_since_the_sweep_began_is_skipped() {
    // As the first run's workspace closes, the stale run is resumed: its owner is this process, its beat now.
    let c = Close::project_of_five();
    let host = Rc::clone(&c.cli.f.host);
    let path = format!("/proj/.octoflow-ai/runs/{STALE}/state.json");
    c.cli.f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::Close { .. }) {
            let mut s = host.state();
            let text = s.files.get(&path).cloned().unwrap();
            let Ok(Value::Object(mut saved)) = serde_json::from_str::<Value>(&text) else { unreachable!() };
            saved.insert("owner".into(), me());
            s.files.insert(path.clone(), Value::Object(saved).to_string());
            s.ages.insert(STALE.into(), 0);
        }
    }));
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, 0);
    assert!(out.contains(&format!("skipped: run {STALE} is still running")), "{out}");
    assert!(out.ends_with("2 closed, 2 skipped, 1 already closed\n"), "{out}");
    assert_eq!(c.closed_of(STALE), Value::Null);
    assert!(c.cli.f.herdr.state().workspaces.contains(&format!("w-{STALE}")));
}

#[test]
fn ctrl_c_stops_the_sweep_between_runs_and_exits_interrupted() {
    // Raised at the sweep's first herdr call, which is the first run's: that run is closed in full, the next is not
    // touched.
    let c = Close::project_of_five();
    let interrupt = c.cli.f.interrupt.clone();
    c.cli.f.herdr.state().before_call = Some(Box::new(move |_| interrupt.raise()));
    assert_eq!(c.cli.main(&["close", "--cwd", "/proj", "--all"]), EXIT_INTERRUPTED);
    assert_eq!(c.closed_of(FINISHED), Value::from("workspace closed"));
    assert_eq!(c.closed_of(CLOSE_ID), Value::Null);
    assert!(c.cli.f.host.state().worktrees.contains_key(&worktree()));
}

#[test]
fn a_run_removed_since_the_sweep_began_is_skipped_not_failed() {
    // As the first run's workspace closes, the stale run's directory is removed, as prune or a human would.
    let c = Close::project_of_five();
    let host = Rc::clone(&c.cli.f.host);
    let path = format!("/proj/.octoflow-ai/runs/{STALE}/state.json");
    c.cli.f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::Close { .. }) {
            host.state().files.shift_remove(&path);
        }
    }));
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, 0, "{out}");
    assert!(
        out.contains(&format!(
            "skipped: run {STALE} is gone: its state.json was removed from /proj/.octoflow-ai/runs since the sweep \
             began\n"
        )),
        "{out}"
    );
    assert!(out.ends_with("2 closed, 2 skipped, 1 already closed\n"), "{out}");
    assert!(c.cli.f.herdr.state().workspaces.contains(&format!("w-{STALE}")));
}

#[test]
fn an_unreadable_run_is_skipped_and_named_not_failed() {
    let c = Close::new();
    let mut saved = c.add(0, true, &[]);
    saved.shift_remove("format");
    c.cli.f.host.state().files.insert(close_state(), format!("{}\n", Value::Object(saved)));
    let problem = format_problem(&c.saved()).unwrap();
    assert_eq!(c.close(&["--all"]), (0, format!("skipped: {problem}\n0 closed, 1 skipped, 0 already closed\n")));
    assert!(c.calls().is_empty() && c.cli.f.host.state().writes.is_empty());
}

#[test]
fn a_state_json_that_is_not_json_or_names_no_run_is_skipped_and_named_beside_a_run_that_closes() {
    // Either stopped every command that lists the runs, close --all closing nothing (cross-review 194 F1).
    let c = Close::new();
    c.add(1_000_000, false, &[]);
    {
        let files = &mut c.cli.f.host.state().files;
        files.insert("/proj/.octoflow-ai/runs/broken/state.json".into(), "{\"run_id\": \n".into());
        files.insert("/proj/.octoflow-ai/runs/nameless/state.json".into(), "{\"phase\": \"build\"}\n".into());
    }
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, 0, "{out}");
    assert!(out.contains("skipped: /proj/.octoflow-ai/runs/broken/state.json is not JSON ("), "{out}");
    let nameless = "skipped: /proj/.octoflow-ai/runs/nameless/state.json is not a JSON object with a run_id";
    assert!(out.contains(nameless), "{out}");
    assert!(out.ends_with("1 closed, 2 skipped, 0 already closed\n"), "{out}");
    // close names one by its directory, and refuses it with the same reason.
    let e = c.cli.error(&["close", "--cwd", "/proj", "broken"]);
    assert!(e.contains("/proj/.octoflow-ai/runs/broken/state.json is not JSON ("), "{e}");
    let e = c.cli.error(&["close", "--cwd", "/proj", "nameless"]);
    assert!(e.contains("/proj/.octoflow-ai/runs/nameless/state.json is not a JSON object with a run_id"), "{e}");
}

#[test]
fn a_copied_run_directory_is_skipped_as_unreadable_by_a_dry_run_and_the_close_alike() {
    // A copy of a run's directory names the run it was copied from: listed under that run's id, a dry run planned the
    // run twice where the close closed it once and found it already closed the second time (review 392).
    let c = Close::new();
    c.add(1_000_000, false, &[]);
    let copy = "20261001-130000-c0ffee";
    let text = c.cli.f.host.state().files[&close_state()].clone();
    c.cli.f.host.state().files.insert(format!("/proj/.octoflow-ai/runs/{copy}/state.json"), text);
    let problem = format!(
        "/proj/.octoflow-ai/runs/{copy}/state.json names run {CLOSE_ID}, not {copy}, its directory's; name the \
         directory {CLOSE_ID} again if it was renamed, or remove /proj/.octoflow-ai/runs/{copy} if it is a copy"
    );
    let (status, out) = c.close(&["--all", "--dry-run"]);
    assert_eq!(status, 0, "{out}");
    assert!(out.contains(&format!("would close run {CLOSE_ID}: ")), "{out}");
    assert!(out.contains(&format!("skipped: {problem}\n")), "{out}");
    assert!(out.ends_with("1 to close, 1 skipped, 0 already closed\n"), "{out}");
    let (status, out) = c.close(&["--all"]);
    assert_eq!(status, 0, "{out}");
    assert!(out.contains(&format!("closed run {CLOSE_ID}: ")), "{out}");
    assert!(out.contains(&format!("skipped: {problem}\n")), "{out}");
    assert!(out.ends_with("1 closed, 1 skipped, 0 already closed\n"), "{out}");
    // close names the copy by its directory, and refuses it with the same reason.
    let e = c.cli.error(&["close", "--cwd", "/proj", copy]);
    assert!(e.contains(&problem), "{e}");
}

#[test]
fn an_unreadable_run_that_says_closed_is_skipped_not_counted_as_closed() {
    // As a release after this one could save it: closed is only acted on in a state this engine reads.
    let c = Close::new();
    let mut saved = c.add(0, true, &[("closed", Value::from("workspace closed"))]);
    saved.shift_remove("format");
    c.cli.f.host.state().files.insert(close_state(), format!("{}\n", Value::Object(saved)));
    let problem = format_problem(&c.saved()).unwrap();
    assert_eq!(c.close(&["--all"]), (0, format!("skipped: {problem}\n0 closed, 1 skipped, 0 already closed\n")));
}

#[test]
fn all_and_a_run_exclude_each_other() {
    let c = Cli::new();
    let target = Target { machine: None, cwd: Some("/proj".into()), acp: false };
    assert_eq!(
        c.command(&["close", "--cwd", "/proj", "--all", "--dry-run"]),
        Command::Close { target, run_ref: None, dry_run: true }
    );
    for argv in [&["close", "--all", "a1b2c3"][..], &["close", "--dry-run"][..]] {
        let refused = crate::cli::parse_args(argv.iter().map(std::ffi::OsString::from), &c.config).unwrap_err();
        assert_eq!(refused.exit_code(), 2, "{argv:?}");
    }
}

/// The fields that make add's run the desktop app's (crate::state::Backend::Acp).
fn app_run() -> [(&'static str, Value); 2] {
    [("backend", Value::from("acp")), ("format", Value::from(crate::state::ACP_STATE_FORMAT))]
}

#[test]
fn the_cli_refuses_the_desktop_app_s_runs_without_acp_and_lets_them_through_with_it() {
    let c = Close::new();
    let refusal = |command: &str| {
        format!(
            "run {CLOSE_ID} is the desktop app's: its agents run over ACP, so manage it from the app; the CLI does not \
             {command} it"
        )
    };
    // Each command meets the next check it makes once let through: close closes, the others refuse the run for
    // what it is (open, failed, alive).
    let cases: [(&str, Fields, &str); 4] = [
        ("close", &[], "closed run"),
        ("forget", &[], "is not closed"),
        ("refresh", &[], "is not done"),
        ("resume", &[("error", Value::Null), ("owner", me())], "looks alive"),
    ];
    for (command, fields, let_through) in cases {
        let fields: Vec<_> = app_run().into_iter().chain(fields.iter().cloned()).collect();
        c.add(0, true, &fields);
        c.cli.f.herdr.state().calls.clear();
        let before = c.project();
        let argv = [command, "--cwd", "/proj", "a1b2c3"];

        assert_eq!(c.cli.main(&argv), EXIT_ERROR, "{command}");
        assert_eq!(c.cli.error(&argv), refusal(command));
        assert!(c.calls().is_empty(), "{command} asked herdr: {:?}", c.calls());
        assert_eq!(c.project(), before, "{command} changed the project");

        let with_acp = [&argv[..], &["--acp"]].concat();
        let said = match c.cli.ended(&with_acp) {
            Ok(_) => c.cli.take_out(),
            Err(crate::cli::Stop::Failed(e)) => e.0,
            Err(crate::cli::Stop::Interrupted(_) | crate::cli::Stop::InterruptedNoted) => {
                panic!("{command} --acp was interrupted")
            }
        };
        assert!(said.contains(let_through), "{command} --acp: {said}");
    }
}

#[test]
fn a_sweep_of_the_cli_skips_the_desktop_app_s_runs() {
    let c = Close::new();
    c.add(0, true, &app_run());
    let before = c.project();

    let (status, out) = c.close(&["--all"]);

    assert_eq!(status, 0);
    assert!(out.contains(&format!("skipped: run {CLOSE_ID} is the desktop app's")), "{out}");
    assert!(out.ends_with("0 closed, 1 skipped, 0 already closed\n"), "{out}");
    assert!(c.calls().is_empty());
    assert_eq!(c.project(), before);
}

/// A1: a sweep that may close the desktop app's runs (--acp, as serve's always may) stops none: its running run is
/// skipped as still running, as one that is not the app's is, by the dry run and the close alike, and keeps its
/// worktree and branch; only the finished run is closed.
#[test]
fn a_sweep_skips_a_running_desktop_app_run_as_still_running_and_stops_it_not() {
    let c = Close::new();
    let running = [("error", Value::Null), ("owner", me())];
    c.add(0, true, &[&app_run()[..], &running].concat());
    let finished = [("phase", Value::from("done")), ("error", Value::Null), ("verdict", Value::from(APPROVE))];
    c.add_in_place(FINISHED, 0, &finished);
    let (live_worktree, live_branch) = (format!("/proj/{WORKTREES_DIR}/ddddd4"), "orchestrator/ddddd4");
    let live_fields = [("worktree", Value::from(live_worktree.as_str())), ("branch", Value::from(live_branch))];
    c.add_in_place(LIVE, 0, &[&running[..], &live_fields].concat());
    {
        let mut h = c.cli.f.host.state();
        h.worktrees.insert(live_worktree.clone(), live_branch.into());
        h.changed.insert(format!("{live_worktree}/b.py"));
        h.branches.insert(live_branch.into(), BASE_COMMIT.into());
    }
    let still_running = |id: &str| {
        format!("skipped: run {id} is still running (pid 4242 on here, beat 0s ago); stop it before closing it")
    };

    for (more, counted) in [
        (&["--all", "--acp", "--dry-run"][..], "1 to close, 2 skipped, 0 already closed"),
        (&["--all", "--acp"], "1 closed, 2 skipped, 0 already closed"),
    ] {
        let (status, out) = c.close(more);
        assert_eq!(status, 0, "{more:?}: {out}");
        for id in [CLOSE_ID, LIVE] {
            assert!(out.contains(&still_running(id)), "{more:?}: {out}");
        }
        assert!(!out.contains("stopping run"), "{more:?}: {out}");
        assert!(out.ends_with(&format!("{counted}\n")), "{more:?}: {out}");
    }
    assert_eq!(c.closed_of(FINISHED), Value::from("workspace closed"));
    assert_eq!((c.closed_of(CLOSE_ID), c.closed_of(LIVE)), (Value::Null, Value::Null));
    assert_eq!(c.calls(), [Call::Close { workspace: format!("w-{FINISHED}") }]);
    let h = c.cli.f.host.state();
    for (worktree, branch) in [(worktree(), CLOSE_BRANCH), (live_worktree, live_branch)] {
        assert!(h.worktrees.contains_key(&worktree), "{worktree}: {:?}", h.worktrees);
        assert!(h.changed.iter().any(|path| path.starts_with(&worktree)), "{worktree}: {:?}", h.changed);
        assert!(h.branches.contains_key(branch), "{branch}: {:?}", h.branches);
    }
}

/// Each Outcome as serve's POST /close answers it, byte for byte, and read back as it was.
#[test]
fn a_closed_run_s_serde_form_is_serve_s_wire_form_both_ways() {
    let lines = || vec![" M app.py".to_string()];
    let cases = [
        (
            Outcome::Closed { done: "close workspace w1".into(), discarded: lines() },
            r#"{"run":"r1","outcome":"closed","detail":"close workspace w1","discarded":[" M app.py"]}"#,
        ),
        (
            Outcome::AlreadyClosed("workspace closed".into()),
            r#"{"run":"r1","outcome":"already closed","detail":"workspace closed","discarded":[]}"#,
        ),
        (
            Outcome::Skipped("it is running".into()),
            r#"{"run":"r1","outcome":"skipped","detail":"it is running","discarded":[]}"#,
        ),
        (
            Outcome::Failed { error: "no git".into(), discarded: lines() },
            r#"{"run":"r1","outcome":"failed","detail":"no git","discarded":[" M app.py"]}"#,
        ),
    ];
    for (outcome, wire) in cases {
        let run = RunClosed { run_id: "r1".into(), outcome };
        assert_eq!(serde_json::to_string(&run).unwrap(), wire);
        assert_eq!(serde_json::from_str::<RunClosed>(wire).unwrap(), run);
    }
}

/// A run as a POST /close body gives it back, without its outcome, reads as closed; a run of another shape does not
/// read.
#[test]
fn a_previewed_run_without_its_outcome_reads_as_closed() {
    let run: RunClosed = serde_json::from_str(r#"{"run":"r1","detail":"close workspace w1","discarded":[]}"#).unwrap();
    assert_eq!(run.outcome, Outcome::Closed { done: "close workspace w1".into(), discarded: vec![] });
    for wire in [
        r#"{"run":"r1","outcome":"gone","detail":"","discarded":[]}"#,
        r#"{"run":"r1","detail":""}"#,
        r#"{"run":"r1","detail":"","discarded":[1]}"#,
        r#"{"detail":"","discarded":[]}"#,
    ] {
        assert!(serde_json::from_str::<RunClosed>(wire).is_err(), "{wire}");
    }
}

#[test]
fn a_saved_branch_the_run_did_not_make_is_kept_and_close_says_why() {
    // At the run's base, checked out nowhere: one of the human's, and another run's.
    for branch in ["mine", "orchestrator/x-d4e5f6"] {
        let p = RealProject::new();
        let cwd = p.repo.path.as_str();
        let tree = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
        p.repo.git(&["branch", branch]);
        p.add_worktree(&tree, CLOSE_BRANCH);
        p.save_run_as(CLOSE_ID, branch, cwd, &tree);
        let why = "not one the run made, whose name ends with the run's key, a1b2c3";

        let (preview, _) = p.sweep(cwd, Sweep::DryRun);
        let (closed, out) = p.sweep(cwd, Sweep::Every);

        let discarded = vec!["?? new.py".to_string()];
        let would = format!("delete worktree {tree}; keep branch {branch}: {why}");
        assert_eq!(preview, Outcome::Closed { done: would, discarded: discarded.clone() });
        let done = format!("workspace already gone; worktree deleted; branch kept: {why}");
        assert_eq!(closed, Outcome::Closed { done, discarded });
        assert!(out.contains(&format!("kept branch {branch}: {why}\n")), "{out}");
        assert_eq!(p.repo.host.branch_commit(cwd, branch).unwrap().as_deref(), Some(p.repo.base()));
    }
}

#[test]
fn a_run_with_refs_of_its_own_loses_them_at_its_close_and_leaves_those_of_another_run_of_its_key() {
    // The other run named its refs by its id too, or by the key, as an earlier release had it.
    for refs_by_id in [true, false] {
        let p = RealProject::new();
        let cwd = p.repo.path.as_str();
        let gone = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
        let ids = [(CLOSE_ID, true), ("20261111-111111-a1b2c3", refs_by_id)];
        let [own, others] = ids.map(|(run_id, refs_by_id)| {
            p.save_run_as(run_id, CLOSE_BRANCH, cwd, &gone);
            let mut state = RunState::new(run_id, "x", cwd);
            state.refs_by_id = refs_by_id;
            let path = format!("{}/state.json", state.dir());
            let mut saved = RunState::from_text(&crate::host::tests::read(&path)).unwrap();
            saved.refs_by_id = refs_by_id;
            crate::host::tests::put(&path, &saved.to_text());
            let refs = [state.lock_ref("tests"), state.round_ref(1)];
            refs.iter().for_each(|r| drop(p.repo.git(&["update-ref", r, p.repo.base()])));
            refs
        });

        let (closed, _) = p.close(CLOSE_ID, false);

        assert!(closed.ends_with("refs deleted"), "{closed}");
        assert_eq!(p.refs(), others, "{own:?}");
    }
}

#[test]
fn the_refs_two_runs_of_one_key_share_go_with_the_last_of_them_to_be_closed() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let other = "20261111-111111-a1b2c3";
    let gone = format!("{cwd}/{WORKTREES_DIR}/a1b2c3");
    p.save_run(cwd, &gone);
    p.save_run_as(other, "orchestrator/y-a1b2c3", cwd, &gone);
    p.repo.git(&["branch", "orchestrator/y-a1b2c3"]);
    let shared = RunState::new(CLOSE_ID, "x", cwd).lock_ref("tests");
    assert_eq!(shared, RunState::new(other, "x", cwd).lock_ref("tests"));
    p.repo.git(&["update-ref", &shared, p.repo.base()]);
    let prefix = refs_prefix(CLOSE_ID);
    let why = format!("run {other}, which is not closed, has the same key");

    let (preview, _) = p.close(CLOSE_ID, true);
    let (closed, out) = p.close(CLOSE_ID, false);

    // The branch's name does not tell whose it is either, so it stays, whichever run is closed.
    let branch = format!("keep branch {CLOSE_BRANCH}: run {other} has the same key, so it may be that run's");
    assert!(preview.contains(&branch), "{preview}");
    assert!(preview.ends_with(&format!("keep the refs under {prefix}: {why}")), "{preview}");
    assert!(closed.ends_with(&format!("refs kept: {why}")), "{closed}");
    assert!(out.contains(&format!("kept the refs under {prefix}: {why}\n")), "{out}");
    assert_eq!(p.refs(), [shared]);

    let (closed, _) = p.close(other, false);

    assert!(closed.ends_with("refs deleted"), "{closed}");
    assert!(p.refs().is_empty());
    assert!(p.has_branch());
}

#[test]
fn a_sweep_closes_both_runs_of_one_key_as_its_preview_says() {
    let p = RealProject::new();
    let cwd = p.repo.path.as_str();
    let (other, gone) = ("20261111-111111-a1b2c3", format!("{cwd}/{WORKTREES_DIR}/a1b2c3"));
    p.save_run(cwd, &gone);
    p.save_run_as(other, "orchestrator/y-a1b2c3", cwd, &gone);
    p.repo.git(&["update-ref", &RunState::new(CLOSE_ID, "x", cwd).lock_ref("tests"), p.repo.base()]);
    let mut cli = Cli::new();
    cli.f.pid_alive = Box::new(|_| false);
    let sweep = |sweep| {
        cli.with(|world| close_all(&Sweeper { host: &p.repo.host, ..Sweeper::of(world) }, world.places, cwd, sweep))
            .unwrap()
    };
    let ends = |runs: &[RunClosed], ends: [&str; 2]| {
        assert_eq!(runs.len(), 2, "{runs:?}");
        for (run, end) in runs.iter().zip(ends) {
            assert!(matches!(&run.outcome, Outcome::Closed { done, .. } if done.ends_with(end)), "{run:?}");
        }
    };
    let why = format!("run {other}, which is not closed, has the same key");
    let prefix = refs_prefix(CLOSE_ID);

    let preview = sweep(Sweep::DryRun);
    ends(&preview, [&format!("keep the refs under {prefix}: {why}"), &format!("delete the refs under {prefix}")]);
    assert_eq!(p.refs().len(), 1);

    ends(&sweep(Sweep::Given(&preview)), [&format!("refs kept: {why}"), "refs deleted"]);
    assert!(p.refs().is_empty());
}
