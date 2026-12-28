//! Which commits a run's push is scanned for, on real git and with the real gitleaks: those origin lacks as it says
//! itself, whatever the clone's refs say; and a run whose origin cannot be asked.
//!
//! Not here: how origin is asked, and of which branches (crate::host::published's tests); a run whose origin's URLs
//! have changed (origin_changed.rs).

use std::cell::Cell;

use super::proofs::Unscanned;
use super::pull_request::BRANCH;
use super::tree_setup::give_origin;
use super::unpushed_commits::{approving, building, speccing};
use super::*;
use crate::herdr::fake::FakeHerdr;
use crate::host::fake::FakeClock;
use crate::host::tests::{put, read, tool, Repo};
use crate::host::{
    Check, CheckOutcome, Exec, ExecError, FailedCheck, GhError, ProcessHost, PushError, Scanned, WatchedPr,
};
use crate::interrupt::Interrupt;
use crate::package_index::PackageIndexes;
use crate::pipeline::DEFAULT_WORKFLOW;
use crate::pypi::fake::FakePyPI;
use crate::quality::Leak;
use crate::state::{FixEnd, PushOnly};
use crate::workflow::Collaborators;

/// A key that gitleaks' default rules find.
const PLANTED_KEY: &str = concat!("AKIA", "QX3TNM7P", "ZB4RKWLE");
const URL: &str = "https://github.com/o/r/pull/1";

/// The repository's Host, but for its scans, which are scanner's, and for what it asks of GitHub, where its pull request
/// 1 is opened (Unscanned) and, at the first look of a run that watches it, has a failed check at the head that failing names. A later look,
/// which a run comes to only once it pushed its fix, ends the run.
struct OnGitHub<'h> {
    host: Unscanned<'h>,
    scanner: &'h dyn Host,
    failing: Cell<Option<String>>,
    /// Whether a pull request can be opened.
    opens: bool,
}

impl Host for OnGitHub<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError> {
        self.host.exec(argv, stdin, timeout)
    }

    fn refuse_leaks(
        &self,
        cwd: &str,
        commit: &str,
        base: &str,
        scanned: Scanned<'_>,
        report_path: &str,
    ) -> Result<(), PushError> {
        self.scanner.refuse_leaks(cwd, commit, base, scanned, report_path)
    }

    fn check_gitleaks(&self, needed_for: &str) -> Result<(), OrchestratorError> {
        self.scanner.check_gitleaks(needed_for)
    }

    fn scan_text(&self, cwd: &str, text: &str, base: &str, report_path: &str) -> Result<Vec<Leak>, OrchestratorError> {
        self.scanner.scan_text(cwd, text, base, report_path)
    }

    fn github_repository(&self, origin_url: &str) -> Result<Option<String>, GhError> {
        self.host.github_repository(origin_url)
    }

    fn create_pr(
        &self,
        cwd: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, OrchestratorError> {
        if !self.opens {
            return Err(OrchestratorError("gh pr create did not answer".into()));
        }
        self.host.create_pr(cwd, base, head, title, body, draft)
    }

    fn watched_pr(&self, _cwd: &str, _url: &str) -> Result<WatchedPr, GhError> {
        let Some(head) = self.failing.take() else {
            return Err(GhError::Unusable(OrchestratorError("the fix was pushed".into())));
        };
        let check = Check { name: "tests".into(), outcome: CheckOutcome::Failed, url: None };
        Ok(WatchedPr::Open { head, conflicting: None, checks: vec![check] })
    }

    fn failed_checks(&self, _cwd: &str, _url: &str, _head: &str) -> Result<Vec<FailedCheck>, GhError> {
        Ok(vec![FailedCheck { name: "tests".into(), url: None, description: None, log: None }])
    }
}

/// How a run ended.
pub(super) struct Ended {
    pub(super) outcome: Result<Option<String>, Stopped>,
    pub(super) state: RunState,
    /// What the human was told.
    pub(super) told: Vec<String>,
}

/// run_scanned_by the real gitleaks, where a pull request can be opened.
fn run(repo: &Repo, state: RunState, script: Script, failing: &str) -> Ended {
    run_scanned_by(&repo.host, repo, state, script, failing, true)
}

/// Run state in repo's checkout to its end, its roles played by script, its pull request's failing head being failing;
/// empty for a pull request that cannot be read. The secret scans are scanner's: repo's own host's run the real
/// gitleaks, Unscanned's find nothing and start none. A pull request can be opened only if opens.
pub(super) fn run_scanned_by(
    scanner: &dyn Host,
    repo: &Repo,
    state: RunState,
    script: Script,
    failing: &str,
    opens: bool,
) -> Ended {
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), script);
    let told = Told::default();
    let path = format!("{}/state.json", state.dir());
    let with = Collaborators {
        host: &OnGitHub {
            host: Unscanned(&repo.host),
            scanner,
            failing: Cell::new(Some(failing.to_string()).filter(|head| !head.is_empty())),
            opens,
        },
        agents: &herdr,
        clocks: &FakeClock::default(),
        human: &told,
        interrupt: &Interrupt::new(),
        machine: crate::runs::ThisMachine::new("here", &crate::runs::pid_alive, &|_| None),
        indexes: &PackageIndexes::with_pypi(FakePyPI::from_json(Default::default())),
    };
    let settings = RunSettings { pipeline: Some(DEFAULT_WORKFLOW.clone()), ..RunSettings::default() };
    let outcome = crate::workflow::Workflow::new(with, state, settings).unwrap().run();
    let state = RunState::from_text(&read(&path)).expect("a saved run");
    Ended { outcome, state, told: told.lines() }
}

/// A repository with an origin that has its main, whose history holds a key where with_key.
pub(super) fn project(with_key: bool) -> Repo {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    if with_key {
        repo.commit(&[("old.py", &format!("key = {PLANTED_KEY}\n"))], "an old key");
        repo.git(&["rm", "--quiet", "old.py"]);
        repo.git(&["commit", "--quiet", "-m", "revoked"]);
    }
    give_origin(&repo);
    repo.git(&["fetch", "--quiet", "origin"]);
    repo
}

pub(super) fn new_run(repo: &Repo, in_worktree: bool) -> RunState {
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    if in_worktree {
        state.worktree = Some(state.own_worktree(&repo.path));
    }
    state
}

/// A run in repo's checkout that watches its pull request, of BRANCH into main.
fn watching(repo: &Repo) -> RunState {
    let mut state = new_run(repo, false);
    (state.phase, state.round, state.watch_pr) = ("watch".into(), 1, true);
    (state.pr_url, state.verdict) = (Some(URL.into()), Some(APPROVE.into()));
    (state.base_branch, state.branch) = (Some("main".into()), Some(BRANCH.into()));
    (state.base, state.start_commit) = (repo.base.clone(), repo.base.clone());
    state
}

/// The turns of a run whose Builder does work in the work dir.
pub(super) fn building_by(work: impl Fn(&str) + 'static) -> Script {
    vec![("spec", vec![speccing(|_| {})]), ("build", vec![building(work)]), ("review", vec![approving()])]
}

/// Commit a key in the working tree at cwd, and make git_ref at that commit.
fn commit_key_under(cwd: &str, git_ref: &str) {
    let host = ProcessHost::local(&Interrupt::new());
    put(&format!("{cwd}/cfg.py"), &format!("key = {PLANTED_KEY}\n"));
    host.git(cwd, &["add", "--all"]).unwrap();
    host.git(cwd, &["commit", "--quiet", "-m", "settings"]).unwrap();
    host.git(cwd, &["update-ref", git_ref, "HEAD"]).unwrap();
}

/// Assert that the run ended for the key in cfg.py, with origin's branches as they were, before.
fn assert_refused(repo: &Repo, ended: Ended, before: &str, case: &str) {
    let e = failure(ended.outcome);
    assert!(e.contains("gitleaks found 1 secret") && e.contains("cfg.py"), "{case}: {e}");
    assert_eq!(repo.git(&["ls-remote", "origin"]), before, "{case}");
}

#[test]
fn a_key_is_found_whatever_ref_of_origins_the_clone_has_at_its_commit() {
    for in_worktree in [false, true] {
        for name in ["any", "main"] {
            let repo = project(false);
            let before = repo.git(&["ls-remote", "origin"]);
            let git_ref = format!("refs/remotes/origin/{name}");
            let script = building_by(move |cwd| commit_key_under(cwd, &git_ref));
            // One that opens a pull request fetches the base between its scans, which puts a ref at main back.
            let state = RunState { push_only: Some(PushOnly::Asked), ..new_run(&repo, in_worktree) };
            let ended = run(&repo, state, script, "");
            assert_eq!((ended.state.phase.as_str(), &ended.state.pr_url), ("publish", &None), "{name}");
            assert_refused(&repo, ended, &before, &format!("{name}, in a worktree: {in_worktree}"));
        }
    }
}

#[test]
fn a_key_of_a_fix_round_is_found_whatever_ref_of_origins_the_clone_has_at_its_commit() {
    for name in ["any", BRANCH] {
        let repo = project(false);
        repo.git(&["switch", "--quiet", "-c", BRANCH]);
        let head = repo.commit(&[("b.txt", "b\n")], "the change");
        repo.git(&["push", "--quiet", "origin", BRANCH]);
        repo.git(&["switch", "--quiet", "main"]);
        let before = repo.git(&["ls-remote", "origin"]);
        let git_ref = format!("refs/remotes/origin/{name}");
        let fix: Turn = Box::new(move |_, state, _| {
            commit_key_under(&state.own_worktree(&state.cwd), &git_ref);
            put(&format!("{}/watch-fix-1.md", state.dir()), "fixed");
            "done".to_string()
        });
        let ended = run(&repo, watching(&repo), vec![("build", vec![fix])], &head);
        assert_eq!(ended.state.watch_fixes.len(), 1, "{name}: {:?}", ended.told);
        assert_refused(&repo, ended, &before, name);
    }
}

/// A fix round of a run whose branch is branch ends for a key in the history it started on, as origin's branch was
/// rewritten meanwhile; the fix has a key too when fix_holds_a_key. The human keeps the round's commit as the error
/// says, on the branch kept, and resumes, which drops the round. Returns the error, and the commits branch was at as
/// the round started, once it had ended, and after the resume.
fn dropped_after_a_rewrite(branch: &'static str, fix_holds_a_key: bool) -> (String, [String; 3]) {
    let repo = project(false);
    repo.git(&["switch", "--quiet", "-c", branch]);
    repo.commit(&[("old.py", &format!("key = {PLANTED_KEY}\n"))], "an old key");
    repo.git(&["rm", "--quiet", "old.py"]);
    repo.git(&["commit", "--quiet", "-m", "revoked"]);
    let commit_of = |name: &str| repo.git(&["rev-parse", name]).trim().to_string();
    let head = commit_of(branch);
    repo.git(&["push", "--quiet", "origin", branch]);
    repo.git(&["switch", "--quiet", "main"]);
    let rewritten = commit_of("main");
    let (origin, to) = (format!("{}/origin.git", repo.outside), rewritten.clone());
    let fix: Turn = Box::new(move |_, state, _| {
        let host = ProcessHost::local(&Interrupt::new());
        host.git(&origin, &["update-ref", &format!("refs/heads/{branch}"), &to]).unwrap();
        let fixed = if fix_holds_a_key { format!("key = {PLANTED_KEY}\n") } else { "fixed\n".to_string() };
        put(&format!("{}/fix.py", state.own_worktree(&state.cwd)), &fixed);
        put(&format!("{}/watch-fix-1.md", state.dir()), "fixed");
        "done".to_string()
    });
    // One round, so that the resume's look at the new head ends the run rather than takes another.
    let state = RunState { max_watch_fixes: 1, branch: Some(branch.into()), ..watching(&repo) };

    let ended = run(&repo, state, vec![("build", vec![fix])], &head);

    let e = failure(ended.outcome);
    assert!(e.contains("old.py") && e.contains("branch was rewritten or deleted since"), "{e}");
    assert_eq!(e.contains("fix.py"), fix_holds_a_key, "{e}");
    assert!(!e.contains("git rebase") && !e.contains("--amend") && !e.contains("pushes again"), "{e}");
    let fixed = commit_of(branch);
    // As pasted into a shell, with a name filled in.
    let keep =
        e.split('`').find(|quoted| quoted.starts_with("git branch ")).expect("a command").replace("<name>", "kept");
    repo.host.check(&["sh", "-c", &format!("cd '{}' && {keep}", repo.path)], None, 60).unwrap();
    let ended = run(&repo, ended.state, vec![], &rewritten);
    failure(ended.outcome);
    assert_eq!(ended.state.watch_fixes.len(), 1, "{:?}", ended.told);
    assert_eq!(ended.state.watch_fixes[0].ended, Some(FixEnd::Dropped), "{:?}", ended.told);
    assert_eq!(repo.git(&["diff", "--name-only", &head, "kept"]).trim(), "fix.py");
    let resumed = commit_of(branch);
    (e, [head, fixed, resumed])
}

#[test]
fn a_fix_round_whose_branch_was_rewritten_on_origin_ends_with_advice_that_keeps_the_fix_a_resume_drops() {
    for fix_holds_a_key in [false, true] {
        let (e, [head, _, resumed]) = dropped_after_a_rewrite(BRANCH, fix_holds_a_key);
        assert!(e.contains(&format!("moves {BRANCH} back to {head}")), "{e}");
        assert!(e.contains(&format!("`git branch <name> {BRANCH}`")), "{e}");
        assert_eq!(resumed, head);
    }
}

#[test]
fn a_fix_round_on_a_branch_the_run_did_not_make_ends_with_the_word_that_a_resume_leaves_that_branch() {
    // A name a shell would take apart.
    let branch = "mine;rate";
    let (e, [head, fixed, resumed]) = dropped_after_a_rewrite(branch, false);
    assert!(e.contains(&format!("leaves {branch}, which the run did not make, where it is")), "{e}");
    assert!(!e.contains(" back to "), "{e}");
    assert!(e.contains("`git branch <name> 'mine;rate'`"), "{e}");
    assert_ne!(fixed, head);
    assert_eq!(resumed, fixed);
}

#[test]
fn a_clean_change_is_pushed_though_origin_moved_on_and_its_history_holds_a_key() {
    let repo = project(true);
    let (origin, theirs) = (format!("{}/origin.git", repo.outside), format!("{}/theirs", repo.outside));
    repo.git(&["clone", "--quiet", &origin, &theirs]);
    let script = building_by(move |cwd| {
        let host = ProcessHost::local(&Interrupt::new());
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        host.git(&theirs, &[&author[..], &["commit", "--quiet", "--allow-empty", "-m", "theirs"]].concat()).unwrap();
        host.git(&theirs, &["push", "--quiet", "origin", "main"]).unwrap();
        put(&format!("{cwd}/mine.txt"), "mine\n");
    });
    let ended = run(&repo, new_run(&repo, false), script, "");
    assert_eq!(ended.outcome, verdict(APPROVE));
    assert_eq!(ended.state.pr_url.as_deref(), Some(URL));
}

/// A project whose checkout's main is ahead of origin's by commits, a key and its removal, that origin has on dev; and
/// the turns of a run there with a clean change.
fn project_on_dev() -> (Repo, Script) {
    let repo = project(false);
    repo.commit(&[("old.py", &format!("key = {PLANTED_KEY}\n"))], "an old key");
    repo.git(&["rm", "--quiet", "old.py"]);
    repo.git(&["commit", "--quiet", "-m", "revoked"]);
    repo.git(&["push", "--quiet", "origin", "main:dev"]);
    (repo, building_by(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n")))
}

#[test]
fn a_run_on_top_of_a_branch_origin_has_is_pushed_though_that_branch_holds_a_key() {
    let (repo, script) = project_on_dev();
    let ended = run(&repo, new_run(&repo, false), script, "");
    assert_eq!(ended.outcome, verdict(APPROVE));
    assert_eq!(ended.state.pr_url.as_deref(), Some(URL));
}

#[test]
fn a_key_only_a_deleted_branch_had_stops_the_push_with_advice_that_gets_the_run_to_its_pull_request() {
    let (repo, script) = project_on_dev();
    let started_on = repo.git(&["rev-parse", "main"]).trim().to_string();
    repo.host.git(&format!("{}/origin.git", repo.outside), &["update-ref", "-d", "refs/heads/dev"]).unwrap();
    let before = repo.git(&["ls-remote", "origin"]);

    let ended = run(&repo, new_run(&repo, false), script, "");

    let e = failure(ended.outcome);
    assert!(e.contains("gitleaks found 1 secret") && e.contains("old.py"), "{e}");
    assert_eq!(repo.git(&["ls-remote", "origin"]), before);
    let branch = ended.state.branch.clone().expect("the run's branch");
    assert!(e.contains(&format!("git rebase --onto <commit> {started_on} {branch}")), "{e}");
    assert!(!e.contains("git reset --soft"), "{e}");
    repo.git(&["rebase", "--quiet", "--onto", "origin/main", &started_on, &branch]);
    let ended = run(&repo, ended.state, vec![], "");
    assert_eq!(ended.outcome, verdict(APPROVE));
    assert_eq!(ended.state.pr_url.as_deref(), Some(URL));
}

#[test]
fn a_run_is_pushed_where_a_branch_it_does_not_follow_cannot_be_fetched_and_says_that_more_was_scanned() {
    let repo = project(false);
    repo.commit(&[("dev.txt", "dev\n")], "on dev");
    repo.git(&["push", "--quiet", "origin", "main:dev"]);
    let (origin, theirs) = (format!("{}/origin.git", repo.outside), format!("{}/theirs", repo.outside));
    repo.git(&["clone", "--quiet", &origin, &theirs]);
    let git = |cwd: &str, args: &[&str]| repo.host.git(cwd, args).unwrap().trim().to_string();
    git(&theirs, &["switch", "--quiet", "--detach", "origin/dev"]);
    put(&format!("{theirs}/later.txt"), "later\n");
    git(&theirs, &["add", "--all"]);
    let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
    git(&theirs, &[&author[..], &["commit", "--quiet", "-m", "later"]].concat());
    git(&theirs, &["push", "--quiet", "origin", "HEAD:refs/heads/new", ":refs/heads/dev"]);
    // origin lists new, and cannot send it: that commit's files are gone.
    let tree = git(&origin, &["rev-parse", "new^{tree}"]);
    std::fs::remove_file(format!("{origin}/objects/{}/{}", &tree[..2], &tree[2..])).unwrap();

    let ended = run(&repo, new_run(&repo, false), building_by(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n")), "");

    assert_eq!(ended.outcome, verdict(APPROVE), "{:?}", ended.told);
    assert_eq!(ended.state.pr_url.as_deref(), Some(URL));
    let said =
        "scanning more than the push would publish, so a secret found may be on origin already: could not fetch ";
    assert!(ended.told.iter().any(|line| line.starts_with(said)), "{:?}", ended.told);
}

/// What origin runs for a read of it, failing as an outage does for as many more reads as the file left says.
const FAILS_FOR_A_WHILE: &str = r#"#!/bin/sh
left=$(cat "$0.left")
[ "$left" -gt 0 ] || exec git-upload-pack "$@"
echo $((left - 1)) > "$0.left"
echo 'ssh: connect to host origin port 22: Connection timed out' >&2
exit 1
"#;

#[test]
fn an_outage_of_origin_at_the_push_is_waited_out_and_nothing_is_pushed_when_it_lasts() {
    for (failures, pushed) in [(2, true), (1000, false)] {
        let repo = project(false);
        let before = repo.git(&["ls-remote", "origin"]);
        let bin = format!("{}/bin", repo.outside);
        tool(&bin, "read", FAILS_FOR_A_WHILE);
        let script = building_by(move |cwd| {
            put(&format!("{bin}/read.left"), &failures.to_string());
            let host = ProcessHost::local(&Interrupt::new());
            host.git(cwd, &["config", "remote.origin.uploadpack", &format!("{bin}/read")]).unwrap();
            put(&format!("{cwd}/mine.txt"), "mine\n");
        });
        let ended = run(&repo, new_run(&repo, false), script, "");
        let waits = ended.told.iter().filter(|line| line.starts_with("origin unreachable, trying again in ")).count();
        repo.git(&["config", "--unset", "remote.origin.uploadpack"]);
        if pushed {
            assert_eq!((ended.outcome, waits), (verdict(APPROVE), 2));
            assert_eq!(ended.state.pr_url.as_deref(), Some(URL));
        } else {
            let e = failure(ended.outcome);
            assert!(e.starts_with("nothing was pushed: could not read which commits origin has: "), "{e}");
            assert!(e.contains("still unreachable after 4 tries"), "{e}");
            assert_eq!((waits, ended.state.phase.as_str()), (3, "publish"));
            assert_eq!(repo.git(&["ls-remote", "origin"]), before);
        }
    }
}
