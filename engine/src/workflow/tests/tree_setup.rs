//! The setup command of a project's octoflow.toml, run in each worktree the engine makes: on the fixture's fakes, the
//! job played by FakeState::run_command, and, for what it does to a real tree, on real git and processes. The files
//! .worktreeinclude lists, copied there before it: on real git and processes.
//!
//! Not here: octoflow.toml read (crate::project_file's tests), which files .worktreeinclude lists
//! (crate::worktree_include's) and a job started, stopped and found again (crate::host_job's).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;

use super::proofs::{proving_on, Unscanned};
use super::worktree::{worktree_run, WORKTREE};
use super::*;
use crate::constants::{SETUP_POLL_SECONDS, SETUP_TIMEOUT, STALE_SECONDS, WORKTREES_DIR};
use crate::host::fake::MERGE_BASE_COMMIT;
use crate::host::tests::{FakeSsh, Repo};
use crate::host::{CheckOutcome, Exec, FailedCheck, ProcessHost, WatchedPr};
use crate::host_job::tests::InterruptedLaunch;
use crate::interrupt::Interrupt;
use crate::pipeline::WATCH;
use crate::state::{FixCause, WatchFix, WatchStage};

/// The pull request's head commit in fixing's run.
const PUSHED: &str = "f00d000000000000000000000000000000000000";

/// What the setups a fixture's host plays did, in order.
#[derive(Default)]
struct Setups {
    /// How each next setup ends: its exit status, or None for one that runs until it is stopped. One started with none
    /// left exits 0.
    ends: VecDeque<Option<&'static str>>,
    /// (tree, command) of each setup started.
    started: Vec<(String, String)>,
    /// The agents herdr had started when each setup started.
    agents_before: Vec<usize>,
    stops: usize,
}

/// Have f's host commit an octoflow.toml naming command at commit, and play each setup as ends says.
fn set_up_by(f: &Fixture, commit: &str, command: &str, ends: &[Option<&'static str>]) -> Rc<RefCell<Setups>> {
    let setups = Rc::new(RefCell::new(Setups { ends: ends.iter().copied().collect(), ..Setups::default() }));
    commit_file(f, commit, &format!("[worktree]\nsetup = \"{command}\"\n"));
    let (played, herdr) = (Rc::clone(&setups), Rc::clone(&f.herdr));
    f.host.state().run_command = Some(Box::new(move |host, argv| {
        let mut setups = played.borrow_mut();
        let exits = |status: i32, stdout: &str| {
            let command = argv.join(" ");
            Some(Ok(Exec { command, status, stdout: stdout.as_bytes().to_vec(), stderr: vec![] }))
        };
        match argv {
            ["sh", "-c", script, "_", _] if script.contains("job-$k") => {
                exits(0, &format!("{}\n", setups.started.len() + 1))
            }
            ["sh", "-c", _, "_", _log, "sh", "-c", _, _name, dir, tree, command] => {
                setups.started.push((tree.to_string(), command.to_string()));
                let agents = herdr.state().calls.iter().filter(|c| matches!(c, Call::Start { .. })).count();
                setups.agents_before.push(agents);
                if let Some(status) = setups.ends.pop_front().unwrap_or(Some("0")) {
                    host.state().files.insert(format!("{dir}/exit"), format!("{status}\n"));
                }
                exits(0, "4242\n")
            }
            ["sh", "-c", script, "_", "4242"] if script.starts_with("kill -0") => exits(0, ""),
            ["sh", "-c", _, "_", "4242", _name, "tracked" | "left"] => {
                setups.stops += 1;
                exits(0, "")
            }
            ["tail", ..] => exits(0, "npm error code ENOENT\n"),
            _ => None,
        }
    }));
    setups
}

/// Have f's host hold text as octoflow.toml in commit.
fn commit_file(f: &Fixture, commit: &str, text: &str) {
    f.host.state().committed.insert((commit.to_string(), "octoflow.toml".to_string()), text.to_string());
}

/// A new worktree run approved in round 1, whose base, origin's main, names the setup command npm ci.
fn run_with_setup(ends: &[Option<&'static str>]) -> (Fixture, Rc<RefCell<Setups>>) {
    let f = worktree_run(Rc::new(FakeHost::default()), None);
    let setups = set_up_by(&f, BASE_COMMIT, "npm ci", ends);
    (f, setups)
}

/// The path of the run's kth setup's output.
fn output(f: &Fixture, k: usize) -> String {
    format!("{}/job-{k}/job.log", f.state.setup_dir())
}

/// The fixture's run as its state.json has it, resumed on the same world.
fn resumed(mut f: Fixture) -> Fixture {
    f.state = RunState::from_saved(&f.saved()).unwrap();
    f.interrupt.catch();
    f
}

#[test]
fn a_worktree_run_is_set_up_once_before_any_agent_starts() {
    let (f, setups) = run_with_setup(&[]);
    // Neither an uncommitted edit in the checkout nor one in the tree is what runs.
    f.put("/proj/octoflow.toml", "[worktree]\nsetup = \"uncommitted\"\n");
    f.put(&format!("{WORKTREE}/octoflow.toml"), "[worktree]\nsetup = \"the run's\"\n");

    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));

    assert_eq!(setups.borrow().started, [(WORKTREE.to_string(), "npm ci".to_string())]);
    assert_eq!(setups.borrow().agents_before, [0]);
    assert!(!f.saved().contains_key("setup_owed"));
    let lines = f.told.lines();
    let said = format!("setting up worktree {WORKTREE} with `npm ci`; its output goes to {}", output(&f, 1));
    assert!(lines.contains(&said), "{lines:?}");
    assert!(lines.contains(&format!("set up worktree {WORKTREE} in 0s")), "{lines:?}");
}

#[test]
fn a_setup_that_fails_or_dies_fails_the_run_before_any_agent() {
    for (end, why) in [("1", "exited with status 1"), ("", "ended without an exit status, as when it is killed")] {
        let (f, setups) = run_with_setup(&[Some(end)]);
        let e = failure(f.workflow(RunSettings::default()).run());
        let want = format!(
            "setting up worktree {WORKTREE}: `npm ci` {why}. It took 0s; its output is in {}; it ends:\nnpm error code ENOENT",
            output(&f, 1)
        );
        assert_eq!(e, want);
        assert!(f.herdr.state().calls.is_empty());
        // What it left running in the background is stopped.
        assert_eq!(setups.borrow().stops, 1);

        // The setup is still owed, so a resume runs it again, and then goes on.
        let f = resumed(f);
        assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
        assert_eq!(setups.borrow().started.len(), 2);
    }
}

#[test]
fn a_setup_that_leaves_changes_fails_the_run_naming_the_first_files() {
    let (f, _) = run_with_setup(&[]);
    for k in 10..22 {
        f.host.state().changed.insert(format!("{WORKTREE}/dist/{k}.js"));
    }
    let e = failure(f.workflow(RunSettings::default()).run());
    // The fake's status lists each file by its whole path; the test on real git below reads git's own.
    let left = "left changes git would commit into the run's change, in";
    assert!(e.contains(&format!("`npm ci` {left} {WORKTREE}/dist/10.js, ")), "{e}");
    assert!(e.contains("/dist/19.js and 2 more; have git ignore them. It took 0s; its output is in "), "{e}");
    assert!(e.ends_with("npm error code ENOENT"), "{e}");
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn a_setup_past_its_limit_is_stopped_and_the_run_never_looked_stale_meanwhile() {
    let (f, setups) = run_with_setup(&[None]);
    let beats = Rc::new(RefCell::new(vec![]));
    let (clock, written) = (Rc::clone(&f.clock), Rc::clone(&beats));
    f.host.state().before_write = Some(Box::new(move |path, _| {
        if path.ends_with("state.json") {
            written.borrow_mut().push(clock.now());
        }
        Ok(())
    }));

    let e = failure(f.workflow(RunSettings::default()).run());

    assert!(
        e.contains(
            "`npm ci` did not finish within 30 minutes, after which it is stopped. It took 30m 00s; its output is in "
        ),
        "{e}"
    );
    assert_eq!(setups.borrow().stops, 1);
    let took = f.clock.now();
    assert!(took >= SETUP_TIMEOUT as f64 && took <= (SETUP_TIMEOUT + SETUP_POLL_SECONDS) as f64, "{took}");
    let most = beats.borrow().windows(2).map(|w| w[1] - w[0]).fold(0.0, f64::max);
    assert!(SETUP_TIMEOUT > STALE_SECONDS && most < STALE_SECONDS as f64 / 2.0, "{most}");
}

#[test]
fn a_ctrl_c_stops_the_setup_and_the_resume_runs_it_again() {
    let (f, setups) = run_with_setup(&[None]);
    let interrupt = f.interrupt.clone();
    let raised = std::cell::Cell::new(false);
    f.clock.hook(move |_| {
        if !raised.replace(true) {
            interrupt.raise();
        }
    });
    assert_eq!(f.workflow(RunSettings::default()).run(), Err(Stopped::Interrupted));
    assert_eq!(setups.borrow().stops, 1);
    assert_eq!(text(&f.saved(), "setup_owed").as_deref(), Some(BASE_COMMIT));

    let f = resumed(f);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(setups.borrow().started.len(), 2);
    assert!(!f.saved().contains_key("setup_owed"));
}

#[test]
fn a_resume_stops_the_setup_a_killed_engine_left_before_it_runs_it_again() {
    let (mut f, setups) = run_with_setup(&[]);
    let mut state = saved_run("spec", 0, &[]);
    (state.worktree, state.pull_request, state.setup_owed) = (Some(WORKTREE.into()), true, Some(BASE_COMMIT.into()));
    f.state = state;
    f.host.state().worktrees.insert(WORKTREE.into(), "HEAD".into());
    f.put(&format!("{}/job-1/group", f.state.setup_dir()), "4242");
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!((setups.borrow().stops, setups.borrow().started.len()), (1, 1));
}

#[test]
fn a_tree_whose_setup_finished_or_an_earlier_version_made_is_not_set_up_by_a_resume() {
    // Neither state holds setup_owed: a finished setup leaves none, and an earlier version saved none.
    let (mut f, setups) = run_with_setup(&[]);
    let mut state = saved_run("spec", 0, &[]);
    (state.worktree, state.pull_request) = (Some(WORKTREE.into()), true);
    f.state = state;
    f.host.state().worktrees.insert(WORKTREE.into(), "HEAD".into());
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(setups.borrow().started.is_empty());
}

#[test]
fn an_invalid_file_fails_the_run_before_its_worktree_is_made() {
    let f = worktree_run(Rc::new(FakeHost::default()), None);
    commit_file(&f, BASE_COMMIT, "[worktree]\nsetup = 1\n");
    let e = failure(f.workflow(RunSettings::default()).run());
    assert_eq!(e, "octoflow.toml at abc123000000, the run's base: [worktree]: setup must be a string");
    assert!(f.host.state().worktrees.is_empty() && f.herdr.state().calls.is_empty());
}

#[test]
fn a_run_in_the_checkout_and_the_gates_checkout_are_not_set_up() {
    // The gate judges a snapshot in a checkout of its own; a setup's job is none its fake plays, so one would fail.
    let f = gated_building(approved(), vec![]);
    for commit in ["main", BASE_COMMIT, "snap1"] {
        commit_file(&f, commit, "[worktree]\nsetup = \"npm ci\"\n");
    }
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert_eq!(f.gate.borrow().jobs.len(), 1);
    let asked = |path: &str| path == "octoflow.toml" || path == ".worktreeinclude";
    assert!(!f.host.state().file_reads.iter().any(|(_, path)| asked(path)));
}

/// A run in the checkout, on base BASE_COMMIT, resumed in fix round 1 of its watch, for a failed check, before or, with
/// tree, after the round's worktree was made.
fn fixing(tree: bool) -> Fixture {
    let (url, head, branch) = ("https://github.com/o/r/pull/7", PUSHED, "orchestrator/rate-a1b2c3");
    let mut state = saved_run(WATCH, 1, FULL);
    (state.pull_request, state.watch_pr, state.watch) = (true, true, Some(WatchStage::Fixing));
    (state.verdict, state.pr_url) = (Some(APPROVE.into()), Some(url.into()));
    (state.base_branch, state.branch) = (Some("main".into()), Some(branch.into()));
    let round = serde_json::json!({
        "head": head, "cause": FixCause::Checks(vec!["build".into()]), "quality_round_before": 0, "ended": null,
    });
    state.watch_fixes = vec![serde_json::from_value::<WatchFix>(round).unwrap()];
    let path = format!("/proj/{WORKTREES_DIR}/{}", state.key());
    let host = Rc::new(FakeHost::new(Some(head), "main"));
    if tree {
        state.worktree = Some(path.clone());
        host.state().worktrees.insert(path.clone(), branch.into());
    }
    host.state().remote.insert(state.branch.clone().unwrap(), head.into());
    let dir = state.dir();
    let f = Fixture::resume(host, state, vec![], &[], &[]);
    f.play(
        "build",
        vec![Box::new(move |_, _, host| {
            host.write(&format!("{path}/fixed.py"), "fix", false).unwrap();
            host.write(&format!("{dir}/watch-fix-1.md"), "fixed", false).unwrap();
            "done".to_string()
        })],
    );
    let failed = FailedCheck { name: "build".into(), url: None, description: None, log: None };
    f.host.state().failed_checks.insert(head.into(), vec![failed]);
    let check = |outcome| crate::host::Check { name: "build".into(), outcome, url: None };
    let looks = [
        WatchedPr::Open { head: head.into(), checks: vec![check(CheckOutcome::Failed)], conflicting: None },
        WatchedPr::Merged { commit: "beef".into(), merged_at: 0, checks: vec![check(CheckOutcome::Passed)] },
    ];
    f.host.state().forked = true;
    f.host.state().watched.insert(url.into(), looks.into_iter().map(Ok).collect());
    f
}

#[test]
fn a_fix_rounds_new_worktree_is_set_up_as_a_merged_commit_asks_before_its_agent_opens() {
    let f = fixing(false);
    let setups = set_up_by(&f, MERGE_BASE_COMMIT, "npm ci", &[]);
    // The run's own branch asks for another, as does its recorded base, which origin's base may not hold.
    commit_file(&f, PUSHED, "[worktree]\nsetup = \"the run's\"\n");
    commit_file(&f, BASE_COMMIT, "[worktree]\nsetup = \"never merged\"\n");
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let tree = format!("/proj/{WORKTREES_DIR}/{}", f.state.key());
    assert_eq!(setups.borrow().started, [(tree, "npm ci".to_string())]);
    assert_eq!(setups.borrow().agents_before, [0]);
}

#[test]
fn a_fix_rounds_worktree_still_there_is_set_up_only_if_its_setup_was_left_unfinished() {
    for owed in [None, Some(BASE_COMMIT.to_string())] {
        let mut f = fixing(true);
        f.state.setup_owed = owed.clone();
        // The setup left unfinished could not succeed; the pull request's branch has its correction since.
        let setups = set_up_by(&f, MERGE_BASE_COMMIT, "npm ci", &[]);
        commit_file(&f, BASE_COMMIT, "[worktree]\nsetpu = \"npm ci\"\n");
        assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
        let ran: Vec<String> = setups.borrow().started.iter().map(|(_, command)| command.clone()).collect();
        assert_eq!(ran, if owed.is_some() { vec!["npm ci"] } else { vec![] }, "{owed:?}");
    }
}

#[test]
fn a_dropped_fix_rounds_setup_is_stopped_before_its_worktree_is_removed() {
    let mut f = fixing(true);
    f.state.setup_owed = Some(BASE_COMMIT.into());
    let setups = set_up_by(&f, BASE_COMMIT, "npm ci", &[]);
    f.put(&format!("{}/job-1/group", f.state.setup_dir()), "4242");
    // Merged while no orchestrator ran, so the round answers nothing any more.
    f.host.state().watched.values_mut().for_each(|looks| drop(looks.pop_front()));
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!((setups.borrow().stops, setups.borrow().started.len()), (1, 0));
    assert!(f.host.state().worktrees.is_empty());
}

/// run_with_setup, origin's main moving on to the commit UPSTREAM_COMMIT during the interview, which names the setup command
/// npm ci --later.
fn run_whose_base_moves(ends: &[Option<&'static str>]) -> (Fixture, Rc<RefCell<Setups>>) {
    let mut spec = spec_turn();
    let moving: Turn = Box::new(move |prompt, state, host| {
        host.state().upstream = Some(UPSTREAM_COMMIT.into());
        spec(prompt, state, host)
    });
    let script = vec![("spec", vec![moving]), ("review", vec![review_turn(1, APPROVE)])];
    let f = worktree_run(Rc::new(FakeHost::default()), Some(script));
    let setups = set_up_by(&f, BASE_COMMIT, "npm ci", ends);
    commit_file(&f, UPSTREAM_COMMIT, "[worktree]\nsetup = \"npm ci --later\"\n");
    (f, setups)
}

#[test]
fn a_tree_moved_to_a_later_base_after_the_interview_is_set_up_again_as_that_base_asks() {
    let (f, setups) = run_whose_base_moves(&[]);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let tree = WORKTREE.to_string();
    assert_eq!(setups.borrow().started, [(tree.clone(), "npm ci".into()), (tree, "npm ci --later".to_string())]);
    // The Spec Collector was there, the Builder not yet.
    assert_eq!(setups.borrow().agents_before, [0, 1]);
}

#[test]
fn a_resume_finishes_the_setup_that_failed_on_a_later_base() {
    let (f, setups) = run_whose_base_moves(&[Some("0"), Some("1")]);
    let e = failure(f.workflow(RunSettings::default()).run());
    assert!(e.contains("`npm ci --later` exited with status 1"), "{e}");
    assert_eq!(text(&f.saved(), "setup_owed").as_deref(), Some(UPSTREAM_COMMIT));

    let f = resumed(f);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let ran: Vec<String> = setups.borrow().started.iter().map(|(_, command)| command.clone()).collect();
    assert_eq!(ran, ["npm ci", "npm ci --later", "npm ci --later"]);
}

/// Call body with a Workflow of a worktree run of repo on host, whose worktree, its path given, is made and owed the
/// setup of repo's main, and with what it told the human.
fn with_a_real_tree(
    repo: &Repo,
    host: &dyn Host,
    interrupt: &Interrupt,
    body: impl FnOnce(&mut crate::workflow::Workflow, &str, &Told),
) {
    if repo.git(&["remote"]).is_empty() {
        give_origin(repo);
    }
    let worktree = format!("{}/{WORKTREES_DIR}/a1b2c3", repo.path);
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    state.worktree = Some(worktree.clone());
    proving_on(&Unscanned(host), interrupt, state, |wf, told| {
        wf.claim().unwrap();
        wf.open_worktree().unwrap();
        body(wf, &worktree, told);
    });
}

#[test]
fn on_real_git_the_command_runs_in_the_tree_and_what_it_leaves_unignored_fails_it() {
    let interrupt = Interrupt::new();
    let file = "[worktree]\nsetup = \"pwd -P > where; mkdir deps && touch deps/a; cat\"\n";
    let ignoring = [("octoflow.toml", file), (".gitignore", "where\ndeps/\n")];
    let repo = Repo::with_host(&ignoring, ProcessHost::local(&interrupt));
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, _| {
        assert_eq!(wf.state().setup_owed, repo.base);
        wf.set_up_tree().unwrap();
        let there = std::fs::canonicalize(tree).unwrap().display().to_string();
        assert_eq!(std::fs::read_to_string(format!("{tree}/where")).unwrap().trim(), there);
        assert_eq!(wf.state().setup_owed, None);
    });

    let file = "[worktree]\nsetup = \"echo more >> a.txt; mkdir deps && touch deps/a\"\n";
    let repo = Repo::with_host(&[("octoflow.toml", file), ("a.txt", "a\n")], ProcessHost::local(&interrupt));
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, _, _| {
        let e = wf.set_up_tree().unwrap_err().to_string();
        assert!(e.contains("in a.txt, deps/a; have git ignore them"), "{e}");
        assert!(e.ends_with("; it printed nothing"), "{e}");
        assert_eq!(wf.state().setup_owed, repo.base);
    });
}

/// Give repo a bare origin that has all its branches and tags.
pub(super) fn give_origin(repo: &Repo) {
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
    repo.git(&["remote", "add", "origin", &origin]);
}

/// Give repo a tag and a local branch named origin/main, and its origin a tag named main, all at commit: names that
/// origin's main is told from by its full name alone.
pub(super) fn impostors(repo: &Repo, commit: &str) {
    repo.git(&["tag", "origin/main", commit]);
    repo.git(&["branch", "--quiet", "--no-track", "origin/main", commit]);
    repo.git(&["push", "--quiet", "origin", &format!("{commit}:refs/tags/main")]);
}

/// An octoflow.toml whose setup adds the line said to the file made, for each time it runs.
fn saying(said: &str) -> String {
    format!("[worktree]\nsetup = \"echo {said} >> made\"\n")
}

/// The lines the setups in tree added to made.
fn made(tree: &str) -> Vec<String> {
    let text = std::fs::read_to_string(format!("{tree}/made")).unwrap_or_default();
    text.lines().map(str::to_string).collect()
}

#[test]
fn on_real_git_a_tree_is_set_up_as_origins_base_asks_and_again_only_once_that_moved() {
    let interrupt = Interrupt::new();
    // Each with what happens during the interview, and what ran after it.
    for (moves, ran) in [(true, vec!["first", "later"]), (false, vec!["first"])] {
        let files = [("octoflow.toml", &*saying("first")), (".gitignore", "made\n")];
        let repo = Repo::with_host(&files, ProcessHost::local(&interrupt));
        give_origin(&repo);
        repo.git(&["switch", "--quiet", "-c", "elsewhere"]);
        impostors(&repo, &repo.commit(&[("octoflow.toml", &saying("impostor"))], "never merged"));
        repo.git(&["switch", "--quiet", "main"]);
        with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, _| {
            wf.set_up_tree().unwrap();
            assert_eq!(made(tree), ["first"]);
            // A commit made in the tree is no move of the base.
            repo.host.git(tree, &["commit", "--quiet", "--allow-empty", "-m", "of the interview"]).unwrap();
            let mut base = repo.base().to_string();
            if moves {
                base = repo.commit(&[("octoflow.toml", &saying("later"))], "later");
                repo.git(&["push", "--quiet", "origin", "refs/heads/main"]);
            }
            wf.switch_to_branch().unwrap();
            assert_eq!(made(tree), ran);
            assert_eq!(repo.host.git_head(tree).unwrap(), Some(base));
            assert_eq!(wf.state().setup_owed, None);
        });
    }
}

#[test]
fn on_real_git_a_tree_is_set_up_as_its_base_was_made_whatever_replaces_it_in_the_clone() {
    let interrupt = Interrupt::new();
    let files = [("octoflow.toml", &*saying("made")), (".gitignore", "made\n")];
    let repo = Repo::with_host(&files, ProcessHost::local(&interrupt));
    give_origin(&repo);
    let other = repo.commit(&[("octoflow.toml", &saying("other"))], "other");
    repo.git(&["reset", "--quiet", "--hard", repo.base()]);
    repo.git(&["replace", repo.base(), &other]);
    repo.put(".git/info/grafts", &format!("{}\n", repo.base()));
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, _| {
        wf.set_up_tree().unwrap();
        assert_eq!(made(tree), ["made"]);
    });
}

#[test]
fn on_real_git_a_fix_rounds_tree_is_set_up_as_the_newest_merged_commit_its_branch_holds_asks() {
    let interrupt = Interrupt::new();
    let files = [("octoflow.toml", &*saying("merged")), (".gitignore", "made\n")];
    let repo = Repo::with_host(&files, ProcessHost::local(&interrupt));
    let branch = "orchestrator/rate-a1b2c3";
    give_origin(&repo);
    // The run's change, which names a command of its own.
    repo.git(&["switch", "--quiet", "-c", branch]);
    let head = repo.commit(&[("octoflow.toml", &saying("changed"))], "the change");
    repo.git(&["push", "--quiet", "origin", branch]);
    repo.git(&["switch", "--quiet", "main"]);
    // The base went on without it, and the checkout's own went further still.
    repo.commit(&[("octoflow.toml", &saying("newer"))], "newer");
    repo.git(&["push", "--quiet", "origin", "main"]);
    let unpushed = repo.commit(&[("octoflow.toml", &saying("unpushed"))], "unpushed");
    // Were it taken for origin's base, the change would decide the command.
    impostors(&repo, &head);
    repo.git(&["update-ref", "refs/remotes/origin/main", &head]);

    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.base_branch, state.branch) = (Some(unpushed), Some("main".into()), Some(branch.into()));
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, _| {
        wf.claim().unwrap();
        wf.open_fix_tree(&head).unwrap();
        let tree = wf.state().work_dir().to_string();
        assert_eq!(repo.host.git_head(&tree).unwrap(), Some(head.clone()));
        assert_eq!(made(&tree), ["merged"]);
    });
}

#[test]
fn what_the_first_setup_made_and_a_later_base_no_longer_ignores_fails_the_run() {
    let interrupt = Interrupt::new();
    let files = [("octoflow.toml", &*saying("first")), (".gitignore", "made\n")];
    let repo = Repo::with_host(&files, ProcessHost::local(&interrupt));
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, _| {
        wf.set_up_tree().unwrap();
        let later = repo.commit(&[("octoflow.toml", ""), (".gitignore", "")], "no setup");
        repo.git(&["push", "--quiet", "origin", "main"]);

        let e = wf.switch_to_branch().unwrap_err().to_string();
        assert!(e.contains("holds changes git would commit into the run's change, in made, which"), "{e}");
        assert_eq!(wf.state().setup_owed, Some(later));

        // As a resume does: it finds the file again, until the human removed it.
        assert!(wf.set_up_tree().is_err());
        std::fs::remove_file(format!("{tree}/made")).unwrap();
        wf.set_up_tree().unwrap();
        assert_eq!(wf.state().setup_owed, None);
    });
}

#[test]
fn a_failed_setup_leaves_nothing_running() {
    let interrupt = Interrupt::new();
    let file = "[worktree]\nsetup = \"sleep 300 & echo $! > child; exit 1\"\n";
    let repo = Repo::with_host(&[("octoflow.toml", file)], ProcessHost::local(&interrupt));
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, _| {
        let e = wf.set_up_tree().unwrap_err().to_string();
        assert!(e.contains("exited with status 1"), "{e}");
        let child = std::fs::read_to_string(format!("{tree}/child")).unwrap();
        assert!(!crate::host_job::tests::alive(&child));
    });
}

/// A ProcessHost on which each command fails says true of fails, as all do once the connection to it drops.
struct Failing<'a> {
    host: &'a ProcessHost,
    fails: &'a dyn Fn(&[&str]) -> bool,
}

impl Host for Failing<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(
        &self,
        argv: &[&str],
        stdin: Option<&[u8]>,
        timeout: u64,
    ) -> Result<crate::host::Exec, crate::host::ExecError> {
        self.host.exec(if (self.fails)(argv) { &["false"] } else { argv }, stdin, timeout)
    }
}

/// Whether argv stops a job this engine started.
fn stops_a_job(argv: &[&str]) -> bool {
    argv.last() == Some(&"tracked")
}

/// The error of a set_up_tree by command, with host failing where fails says so, asserted to end by naming the process
/// group left running; body, given the Workflow and the tree, looks at the rest.
fn unstopped(command: &str, fails: &dyn Fn(&[&str]) -> bool, body: impl FnOnce(&str, &ProcessHost, &RunState, &str)) {
    let interrupt = Interrupt::new();
    let file = format!("[worktree]\nsetup = \"{command}\"\n");
    let repo = Repo::with_host(&[("octoflow.toml", &*file)], ProcessHost::local(&interrupt));
    with_a_real_tree(&repo, &Failing { host: &repo.host, fails }, &interrupt, |wf, tree, _| {
        let e = wf.set_up_tree().unwrap_err().to_string();
        assert!(e.contains("\nWhat the setup left running in process group "), "{e}");
        assert!(e.ends_with("): stop it before a resume."), "{e}");
        body(&e, &repo.host, wf.state(), tree);
    });
}

/// Wait up to 10 s for the process whose pid is in tree's file child to be gone.
fn until_child_gone(tree: &str) {
    let child = std::fs::read_to_string(format!("{tree}/child")).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while crate::host_job::tests::alive(&child) {
        assert!(std::time::Instant::now() < deadline, "{child} still runs");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn a_failed_setup_ends_what_it_left_running_even_where_the_engine_cannot_and_the_error_names_the_group() {
    unstopped("sleep 300 & echo $! > child; exit 1", &stops_a_job, |e, _, _, tree| {
        assert!(e.contains("exited with status 1. It took "), "{e}");
        until_child_gone(tree);
    });
}

#[test]
fn a_setups_error_keeps_why_it_failed_and_the_group_when_the_host_fails_from_then_on() {
    // The log's end cannot be read either.
    let lost = |argv: &[&str]| stops_a_job(argv) || argv[0] == "tail";
    unstopped("echo said; exit 1", &lost, |e, _, _, _| {
        assert!(e.contains("`echo said; exit 1` exited with status 1. It took "), "{e}");
        assert!(e.contains("; its end could not be read: "), "{e}");
    });
    // The command succeeded, and what it changed cannot be asked.
    let lost = |argv: &[&str]| stops_a_job(argv) || argv.contains(&"status");
    unstopped("true", &lost, |e, _, _, _| assert!(e.contains("status") && !e.contains("exited with"), "{e}"));
}

#[test]
fn a_ctrl_c_during_the_failing_stop_of_a_failed_setup_leaves_its_group_in_the_log() {
    let interrupt = Interrupt::new();
    let repo =
        Repo::with_host(&[("octoflow.toml", "[worktree]\nsetup = \"exit 1\"\n")], ProcessHost::local(&interrupt));
    let fails = |argv: &[&str]| {
        let stops = stops_a_job(argv);
        if stops {
            interrupt.raise();
        }
        stops
    };
    with_a_real_tree(&repo, &Failing { host: &repo.host, fails: &fails }, &interrupt, |wf, _, told| {
        wf.set_up_tree().unwrap_err();
        assert!(interrupt.is_raised());
        let said = "could not stop what the setup left running in process group ";
        let group = told.lines().iter().find_map(|l| Some(l.split_once(said)?.1.split_once(':')?.0.to_string()));
        assert!(group.is_some_and(|g| g.parse::<u32>().is_ok()), "{:?}", told.lines());
    });
}

#[test]
fn a_setup_past_its_limit_that_cannot_be_stopped_is_named_and_stopped_by_its_record() {
    unstopped("sleep 300 & echo $! > child; wait", &stops_a_job, |e, host, state, tree| {
        assert!(e.contains("did not finish within 30 minutes"), "{e}");
        // As a resume does first.
        crate::host_job::stop_left(host, &state.setup_dir()).unwrap();
        until_child_gone(tree);
    });
}

#[test]
fn a_ctrl_c_as_the_setup_command_is_started_leaves_nothing_running_and_a_resume_sets_the_tree_up() {
    let interrupt = Interrupt::new();
    let file = "[worktree]\nsetup = \"echo $$ > child; [ -e go ] || sleep 300\"\n";
    let repo =
        Repo::with_host(&[("octoflow.toml", file), (".gitignore", "child\ngo\n")], ProcessHost::local(&interrupt));
    let child = format!("{}/{WORKTREES_DIR}/a1b2c3/child", repo.path);
    let host =
        InterruptedLaunch { host: &repo.host, interrupt: &interrupt, written: child.clone(), group: None.into() };
    with_a_real_tree(&repo, &host, &interrupt, |wf, tree, _| {
        wf.set_up_tree().unwrap_err();
        assert!(interrupt.is_raised());
        assert!(!crate::host_job::tests::alive(&std::fs::read_to_string(&child).unwrap()));
        assert_eq!(wf.state().setup_owed, repo.base);

        interrupt.catch();
        std::fs::write(format!("{tree}/go"), "").unwrap();
        wf.set_up_tree().unwrap();
        assert_eq!(wf.state().setup_owed, None);
    });
}

#[test]
fn a_ctrl_c_as_the_setup_command_is_started_where_it_cannot_be_stopped_says_in_the_log_that_it_may_run_on() {
    let interrupt = Interrupt::new();
    let repo = Repo::with_host(&[("octoflow.toml", "[worktree]\nsetup = \"true\"\n")], ProcessHost::local(&interrupt));
    let fails = |argv: &[&str]| {
        let launches = argv.get(2).is_some_and(|script| script.contains("setsid"));
        if launches {
            interrupt.raise();
        }
        launches || argv.iter().any(|arg| arg.ends_with("/called-off"))
    };
    with_a_real_tree(&repo, &Failing { host: &repo.host, fails: &fails }, &interrupt, |wf, _, told| {
        wf.set_up_tree().unwrap_err();
        assert!(interrupt.is_raised());
        let said = format!("The job of {}/job-1 may run on, as it could not be stopped: ", wf.state().setup_dir());
        assert!(told.lines().iter().any(|line| line.starts_with(&said)), "{:?}", told.lines());
    });
}

#[test]
fn a_run_on_another_machine_is_set_up_there() {
    let ssh = FakeSsh::new(&[]);
    let file = "[worktree]\nsetup = \"echo over-ssh > made\"\n";
    let repo = Repo::new(&[("octoflow.toml", file), (".gitignore", "made\n")]);
    with_a_real_tree(&repo, &ssh.host, &Interrupt::new(), |wf, tree, _| {
        wf.set_up_tree().unwrap();
        assert_eq!(std::fs::read_to_string(format!("{tree}/made")).unwrap(), "over-ssh\n");
    });
    // The launch went to remote-host, by ssh.
    let launched = |call: &Vec<String>| {
        call[call.len() - 2] == "remote-host" && call[call.len() - 1].contains("echo over-ssh > made")
    };
    assert!(ssh.calls().iter().any(launched));
}

/// The permission bits of the file or directory at path.
fn mode(path: &str) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The lines told since the start that name a copy.
fn copies(told: &Told) -> Vec<String> {
    told.lines().into_iter().filter(|line| line.contains("cop")).collect()
}

#[test]
fn listed_files_are_copied_with_their_modes_before_the_command_and_again_by_a_resume() {
    let interrupt = Interrupt::new();
    // The command fails on its first run, after the copy, as one interrupted then does.
    let file = "[worktree]\nsetup = \"cat .env secrets/key > seen; mkdir tried\"\n";
    let base = [
        ("octoflow.toml", file),
        (".gitignore", ".env\nsecrets/\nseen\ntried/\n"),
        (".worktreeinclude", ".env\nsecrets/\nmissing\n"),
    ];
    let repo = Repo::with_host(&base, ProcessHost::local(&interrupt));
    repo.put(".env", "TOKEN=first\n");
    repo.put("secrets/key", "sesame\n");
    // Read-only, so that a copy over an earlier one cannot write into it.
    for (name, bits) in [(".env", 0o640), ("secrets/key", 0o444)] {
        std::fs::set_permissions(format!("{}/{name}", repo.path), Permissions::from_mode(bits)).unwrap();
    }
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, told| {
        std::fs::create_dir(format!("{tree}/tried")).unwrap();
        let e = wf.set_up_tree().unwrap_err().to_string();
        assert!(e.contains("mkdir tried` exited with status 1"), "{e}");
        let read = |name: &str| std::fs::read_to_string(format!("{tree}/{name}")).unwrap();
        assert_eq!(read("seen"), "TOKEN=first\nsesame\n");
        assert_eq!([".env", "secrets/key"].map(|name| mode(&format!("{tree}/{name}"))), [0o640, 0o444]);
        // Whatever a directory of the checkout kept from others, the tree does.
        assert_eq!(mode(tree) & 0o077, 0);
        assert_eq!(wf.state().setup_owed, repo.base);

        repo.put(".env", "TOKEN=second\n");
        std::fs::remove_dir(format!("{tree}/tried")).unwrap();
        wf.set_up_tree().unwrap();
        assert_eq!(read("seen"), "TOKEN=second\nsesame\n");
        assert_eq!(wf.state().setup_owed, None);

        let lines = copies(told);
        let list = format!("{}/job-1/files", wf.state().setup_dir());
        assert!(
            lines.iter().any(|l| l.ends_with(&format!(": 2, all listed in {list}: .env, secrets/key"))),
            "{lines:?}"
        );
        assert_eq!(std::fs::read_to_string(list).unwrap(), ".env\0secrets/key\0");
        let all = told.lines().join("\n");
        assert!(!all.contains("TOKEN") && !all.contains("sesame"), "{all}");

        // Nothing of them is in what the run would commit, and they go with the worktree.
        assert_eq!(crate::host::git_status(&repo.host, tree).unwrap(), "");
        repo.host.remove_worktree(&repo.path, tree, false).unwrap();
        assert!(!std::path::Path::new(tree).exists());
        assert_eq!(std::fs::read_to_string(format!("{}/secrets/key", repo.path)).unwrap(), "sesame\n");
    });
}

#[test]
fn a_listed_file_that_cannot_be_copied_fails_the_setup_before_its_command() {
    let interrupt = Interrupt::new();
    let base = [
        ("octoflow.toml", "[worktree]\nsetup = \"touch ran\"\n"),
        (".gitignore", "*.env\nran\n"),
        (".worktreeinclude", "*.env\n"),
    ];
    let repo = Repo::with_host(&base, ProcessHost::local(&interrupt));
    repo.put("a.env", "TOKEN\n");
    repo.put("b.env", "TOKEN\n");
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, told| {
        // Not by its mode, since the tests may run as root, who reads any file.
        std::fs::create_dir_all(format!("{tree}/a.env/taken")).unwrap();
        let e = wf.set_up_tree().unwrap_err().to_string();
        assert!(e.contains("the copy of the files .worktreeinclude lists exited with status 1. It took "), "{e}");
        assert!(e.contains("a.env") && !e.contains("TOKEN"), "{e}");
        assert!(!std::path::Path::new(&format!("{tree}/ran")).exists());
        assert_eq!(wf.state().setup_owed, repo.base);
        assert!(!copies(told).iter().any(|line| line.starts_with("files copied")));
    });
}

#[test]
fn a_file_an_earlier_base_had_copied_and_a_later_one_no_longer_ignores_fails_the_run() {
    let interrupt = Interrupt::new();
    // Neither base names a command.
    let base = [(".gitignore", ".env\n"), (".worktreeinclude", ".env\n")];
    let repo = Repo::with_host(&base, ProcessHost::local(&interrupt));
    repo.put(".env", "TOKEN\n");
    with_a_real_tree(&repo, &repo.host, &interrupt, |wf, tree, told| {
        wf.set_up_tree().unwrap();
        assert!(std::path::Path::new(&format!("{tree}/.env")).exists());
        repo.put(".gitignore", "");
        repo.git(&["commit", "--quiet", "-m", "ignores nothing", "--", ".gitignore"]);
        repo.git(&["push", "--quiet", "origin", "main"]);
        // The checkout still ignores it, by a rule of its own.
        repo.put(".gitignore", ".env\n");

        let e = wf.switch_to_branch().unwrap_err().to_string();
        assert!(e.contains("holds changes git would commit into the run's change, in .env, which"), "{e}");
        let list = format!("{}/job-2/left-out", wf.state().setup_dir());
        let left_out = format!("or a submodule is in the way: 1, all listed in {list}: .env");
        assert!(copies(told).iter().any(|line| line.ends_with(&left_out)), "{:?}", told.lines());
        assert_eq!(std::fs::read_to_string(list).unwrap(), ".env\0");
    });
}

#[test]
fn a_fix_rounds_tree_gets_the_files_but_none_through_a_link_its_branch_holds() {
    let interrupt = Interrupt::new();
    let base = [(".gitignore", ".env\n"), (".worktreeinclude", ".env\n")];
    let repo = Repo::with_host(&base, ProcessHost::local(&interrupt));
    let branch = "orchestrator/rate-a1b2c3";
    give_origin(&repo);
    repo.git(&["switch", "--quiet", "-c", branch]);
    std::os::unix::fs::symlink(&repo.outside, format!("{}/config", repo.path)).unwrap();
    let head = repo.commit(&[(".worktreeinclude", "")], "a link, and no patterns");
    repo.git(&["push", "--quiet", "origin", branch]);
    repo.git(&["switch", "--quiet", "main"]);
    repo.put(".env", "a\n");
    repo.put("config/.env", "b\n");

    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.base_branch, state.branch) = (repo.base.clone(), Some("main".into()), Some(branch.into()));
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, told| {
        wf.claim().unwrap();
        wf.open_fix_tree(&head).unwrap();
        let tree = wf.state().work_dir().to_string();
        assert_eq!(std::fs::read_to_string(format!("{tree}/.env")).unwrap(), "a\n");
        assert!(!std::path::Path::new(&format!("{}/.env", repo.outside)).exists());
        assert!(
            copies(told).iter().any(|line| line.starts_with("not copied") && line.ends_with(": config/.env")),
            "{:?}",
            told.lines()
        );
    });
}

#[test]
fn a_run_on_another_machine_gets_the_files_of_the_checkout_there() {
    let ssh = FakeSsh::new(&[]);
    let repo = Repo::new(&[(".gitignore", ".env\n"), (".worktreeinclude", ".env\n")]);
    repo.put(".env", "there\n");
    with_a_real_tree(&repo, &ssh.host, &Interrupt::new(), |wf, tree, _| {
        wf.set_up_tree().unwrap();
        assert_eq!(std::fs::read_to_string(format!("{tree}/.env")).unwrap(), "there\n");
    });
    let copied = |call: &Vec<String>| call[call.len() - 2] == "remote-host" && call[call.len() - 1].contains("cp -pP");
    assert!(ssh.calls().iter().any(copied));
}
