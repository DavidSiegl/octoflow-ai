//! FakeHost, the machine the Workflow tests run on: an in-memory filesystem and git checkout.

use std::cell::{RefCell, RefMut};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use indexmap::IndexMap;

use super::origin_urls::{ANY_SUBMODULE, SUBMODULES_CHECKED_OUT};
use super::{
    origin_read, ChangedFile, Completed, Exec, ExecError, FailedCheck, GhError, Host, Issue, ListedIssue, Published,
    PutBack, RestoreError, ReviewThread, RunFileText, Scanned, WatchedPr, GIT_STATUS_ARGS, ORIGIN_READ,
};
use crate::constants::{RUNS_DIR, WORKTREES_DIR};
use crate::error::OrchestratorError;
use crate::host::tests::FAKE_TOKEN;
use crate::origin_urls::OriginUrls;
use crate::quality::Leak;
use crate::state::{run_key, SavedRun};
use serde_json::Value;

pub(crate) mod memory_runs;

/// What a FakeHost's clock reads when the workflow's clock reads 0: far from it, so a time taken from the wrong clock
/// shows.
pub(crate) const HOST_EPOCH: i64 = 1_791_000_000;
/// The commit FakeHost::default's checkout is at, so the base of a run started on it, and the one origin's branches are
/// fetched at while FakeState::upstream is None. A full commit id, as state.json's base must be (RunState::base).
pub(crate) const BASE_COMMIT: &str = "abc1230000000000000000000000000000000000";
/// What origin's base branch moved on to, for FakeState::upstream in a test whose run saves it as its base or merged
/// base: a full commit id, as BASE_COMMIT is.
pub(crate) const UPSTREAM_COMMIT: &str = "fed9870000000000000000000000000000000000";
/// What `git merge-base` answers of two different commits, whichever they are; a full commit id, as BASE_COMMIT is.
pub(crate) const MERGE_BASE_COMMIT: &str = "ba5eba5e00000000000000000000000000000000";
/// FakeState::leaks' stand-in for the commit a scan is of.
pub(crate) const SCANNED: &str = "scanned";

/// The id of a commit made on parent: parent's, padded with zeros to 40 characters, its last four hex digits one
/// higher. So a commit on a full commit id has one too, and a run started on it can save it as its base.
pub(crate) fn commit_on(parent: &str) -> String {
    let padded = format!("{parent:0<40}");
    let (kept, last) = padded.split_at(padded.len() - 4);
    let n = u16::from_str_radix(last, 16).expect("a commit's id ends in hex digits");
    format!("{kept}{:04x}", n.wrapping_add(1))
}

/// One call of FakeHost::scan_secrets: its arguments but cwd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Scan {
    pub commit: String,
    pub base: String,
    /// What Scanned::Unpublished held; None for Scanned::SinceBase.
    pub published: Option<Published>,
    pub report_path: String,
}

/// One call of FakeHost::scan_text: its arguments but cwd.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TextScan {
    pub text: String,
    pub base: String,
    pub report_path: String,
}

/// What a test plays after each sleep of a FakeClock, given the time then.
type ClockHook = Box<dyn FnMut(f64)>;

/// Time that passes only when the workflow sleeps (crate::workflow::Clocks, which the Workflow tests' fixture
/// implements for it), or when a test moves it on; hooks play the world after each sleep, each given the time now.
#[derive(Default)]
pub(crate) struct FakeClock {
    now: FakeTime,
    hooks: RefCell<Vec<ClockHook>>,
    /// The machine's zone as the Clocks give it, as a test set it; None is UTC.
    zone: RefCell<Option<jiff::tz::TimeZone>>,
}

/// A FakeClock's time, shared with what moves it on from another thread's side of a seam, such as a fake server
/// behind crate::http::Http, which must be Send and Sync: seconds as an f64's bits.
#[derive(Clone, Debug, Default)]
pub(crate) struct FakeTime(Arc<AtomicU64>);

impl FakeTime {
    /// The time, in seconds.
    pub fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::SeqCst))
    }

    /// Set the time to seconds.
    pub fn set(&self, seconds: f64) {
        self.0.store(seconds.to_bits(), Ordering::SeqCst);
    }

    /// Let seconds pass, as a request that takes them does; one step, so that two threads' advances both count.
    pub fn advance(&self, seconds: f64) {
        let later = |bits: u64| Some((f64::from_bits(bits) + seconds).to_bits());
        // The closure always gives Some, so the update cannot fail.
        let _ = self.0.try_update(Ordering::SeqCst, Ordering::SeqCst, later);
    }
}

impl FakeClock {
    /// The time, in seconds.
    pub fn now(&self) -> f64 {
        self.now.get()
    }

    /// The machine's zone, UTC until set_zone.
    pub fn zone(&self) -> jiff::tz::TimeZone {
        self.zone.borrow().clone().unwrap_or(jiff::tz::TimeZone::UTC)
    }

    /// Make zone the machine's.
    pub fn set_zone(&self, zone: jiff::tz::TimeZone) {
        *self.zone.borrow_mut() = Some(zone);
    }

    /// The clock's time, for a fake that lets time pass without the workflow sleeping.
    pub fn time(&self) -> FakeTime {
        self.now.clone()
    }

    /// Let seconds pass without the workflow sleeping, as a test's own herdr wait or an agent's work does.
    pub fn advance(&self, seconds: f64) {
        self.now.advance(seconds);
    }

    /// Set the time to seconds.
    pub fn set(&self, seconds: f64) {
        self.now.set(seconds);
    }

    /// Run hook after every sleep.
    pub fn hook(&self, hook: impl FnMut(f64) + 'static) {
        self.hooks.borrow_mut().push(Box::new(hook));
    }

    /// Wait that many seconds: the time moves on, then each hook runs.
    pub fn sleep(&self, seconds: f64) {
        self.advance(seconds);
        let now = self.now();
        for hook in self.hooks.borrow_mut().iter_mut() {
            hook(now);
        }
    }
}

/// An in-memory filesystem and git checkout standing in for the machine the agents run on.
///
/// Files written outside .octoflow-ai/ count as uncommitted changes until a commit. Git is played at the level of
/// single commands (Host::git_run), so Host's own fetch, fast-forward and merge steps run on it; a process of any other
/// kind panics the test, unless FakeState::run_command answers it or FakeState::processes runs it. A test scripts it
/// through [`FakeHost::state`], whose fields say what each scripts.
pub(crate) struct FakeHost {
    state: RefCell<FakeState>,
}

/// A pull request as `gh pr view` answers for it.
#[derive(Clone, Debug)]
pub(crate) enum FakePr {
    /// What gh prints: Host's two views print the whole object.
    Prints(Value),
    /// gh fails so.
    Fails(Completed),
}

/// A pull request create_pr opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenedPr {
    pub base: String,
    pub head: String,
    pub title: String,
    pub body: String,
    pub draft: bool,
}

/// A reply reply_to_thread posted in a review thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PostedReply {
    pub url: String,
    pub thread: String,
    pub body: String,
    /// How many git pushes had been made when it was posted.
    pub pushes: usize,
}

/// An edit of a pull request: its body, or out of draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PrEdit {
    Body { url: String, body: String },
    Ready { url: String },
}

/// What a FakeHost holds and records.
pub(crate) struct FakeState {
    /// Each file's text, by path, in the order first written.
    pub files: IndexMap<String, String>,
    /// The commit HEAD is at; None outside a git repository with a commit.
    pub head: Option<String>,
    /// Every path written, in order.
    pub writes: Vec<String>,
    /// The top level of the checkout every directory is below; None: each directory is its checkout's top level.
    pub above: Option<String>,
    /// The paths, relative to the top level, of the project directories git lists in the checkout below it.
    pub nested: Vec<String>,
    /// The checked-out branch of /proj; "HEAD" for a detached one.
    pub branch: String,
    /// The paths of the uncommitted changes.
    pub changed: BTreeSet<String>,
    /// The paths of files git ignores, which only `git status --ignored` (GIT_STATUS_ARGS and `--ignored`) lists.
    pub ignored: BTreeSet<String>,
    /// The arguments of each git command but those that find projects (git_run), in order.
    pub git_calls: Vec<Vec<String>>,
    /// The directory and arguments of each command of git_calls, in order.
    pub git_log: Vec<(String, Vec<String>)>,
    /// The pull requests create_pr opened.
    pub prs: Vec<OpenedPr>,
    /// The commit origin's branch is at when HEAD lacks it; None when HEAD has it all.
    pub upstream: Option<String>,
    /// The stderr of a failing fetch, e.g. offline or no such branch on origin.
    pub fetch_error: Option<String>,
    /// How many more fetches fail with fetch_error, the ones after them succeeding; None: every one.
    pub fetch_failures_left: Option<u32>,
    /// How many more fetches run past their time and are killed, as a real host's exec reports it, before any that
    /// fail with fetch_error: a fetch that hangs on a network dropping its packets.
    pub fetch_hangs_left: u32,
    /// The local branch and origin's each have commits the other lacks.
    pub diverged: bool,
    /// `git merge-base` answers MERGE_BASE_COMMIT of equal commits too: for a run whose branch and origin's base are at
    /// different ones, which the fake's fetch gives as one.
    pub forked: bool,
    /// The files a merge of upstream conflicts in.
    pub conflicts: Vec<String>,
    /// A merge is in progress, as one that conflicted and was never aborted leaves it.
    pub merge_head: bool,
    /// The files of the index holding a conflict's opening marker no side of a merge has, on their line 1:
    /// `git diff --cached --check` against any commit flags it, and `git grep --cached` finds it.
    pub markers: Vec<String>,
    /// The merge commits `rev-list --first-parent --merges --parents <range>` lists, for the range merges_since..HEAD
    /// only (none for another): each the commit, then its parents, space-separated.
    pub merges: Vec<String>,
    /// The commit merges lists the merges since.
    pub merges_since: String,
    /// (parent, message) of each snapshot, whose commit is snap<n>.
    pub snapshots: Vec<(String, String)>,
    /// origin's branches, by name, with their commit: the branch FakeHost::new checks out, at its HEAD, as a base
    /// branch pushed and current; and those `push` created. `ls-remote` reads them.
    pub remote: IndexMap<String, String>,
    /// The branch origin's HEAD names, its default branch, which `ls-remote --symref origin HEAD` reads; None: it
    /// names none.
    pub origin_head: Option<String>,
    /// Each local branch's upstream, as `<remote> <remote ref>` (`origin refs/heads/main`), which `for-each-ref`
    /// reads and `config branch.<name>.merge` sets; a branch not here has none.
    pub upstream_config: HashMap<String, String>,
    /// The stderr of a failing `ls-remote` of origin, which reads remote; None reads it.
    pub list_remote_error: Option<String>,
    /// How many more `ls-remote`s fail with list_remote_error, the ones after them succeeding; None: every one.
    pub list_remote_failures_left: Option<u32>,
    /// The change from the base to a snapshot, as `git diff -U0` prints it.
    pub diff: String,
    /// The checkout has an origin at all.
    pub has_origin: bool,
    /// The seconds since each run's state.json was written, by run id; 0 for one not listed.
    pub ages: HashMap<String, u64>,
    /// The local branches by name, with their commit, as `rev-parse --verify refs/heads/<b>` reads them
    /// (FakeState::branch_commit): a commit does not move one, so a branch checked out and committed on is left out,
    /// and its commit is HEAD's from when it is checked out there (FakeState::enter_branch) until it is
    /// left (FakeState::leave_branch).
    pub branches: IndexMap<String, String>,
    /// The branches origin/<name> exists for.
    pub tracking: BTreeSet<String>,
    /// The linked worktrees' branches, by path, "HEAD" for a detached one; /proj has `branch` checked out. git in a
    /// worktree sees its own branch, and the changed files under its path as its own changes.
    pub worktrees: IndexMap<String, String>,
    /// The linked worktrees in worktrees whose directory was deleted by hand: git still lists them, as prunable, and
    /// `git worktree prune` forgets them.
    pub vanished_worktrees: BTreeSet<String>,
    /// (commit, of) pairs where commit is an ancestor of of.
    pub ancestors: HashSet<(String, String)>,
    /// By branch, the commits it has beyond the commit rev-list --count compares it to; one not listed has 0 when it
    /// is at that commit, and fails the test otherwise.
    pub ahead: HashMap<String, u64>,
    /// Commits this clone lacks.
    pub missing_commits: HashSet<String>,
    /// What `gh pr view` answers, by URL.
    pub pull_requests: HashMap<String, FakePr>,
    /// Each edit of a pull request, in order.
    pub pr_edits: Vec<PrEdit>,
    /// What watched_pr answers, by URL: each call takes the first answer while more than one is left, and the last
    /// answers every call from then on. A URL not here panics the test.
    pub watched: HashMap<String, VecDeque<Result<WatchedPr, GhError>>>,
    /// The URL of each watched_pr call, in order.
    pub watch_calls: Vec<String>,
    /// What failed_checks answers, by the head commit asked about; a commit not here has none.
    pub failed_checks: HashMap<String, Vec<FailedCheck>>,
    /// What issue answers, by issue number; a number not here panics the test.
    pub issues: HashMap<u64, Result<Issue, GhError>>,
    /// What labelled_issues answers, whatever the label: each call takes the first answer while more than one is
    /// left, and the last answers every call from then on; none panics the test.
    pub issue_lists: VecDeque<Result<Vec<ListedIssue>, GhError>>,
    /// The label of each labelled_issues call, in order.
    pub issue_list_calls: Vec<String>,
    /// What review_threads answers, whatever the URL: each call takes the first answer while more than one is left,
    /// and the last answers every call from then on; none answers no thread.
    pub review_threads: VecDeque<Result<Vec<ReviewThread>, GhError>>,
    /// The URL of each review_threads call, in order, with the bots it named.
    pub thread_calls: Vec<(String, Vec<String>)>,
    /// Each reply reply_to_thread posted, in order. The nth one's id is "reply-<n>".
    pub replies: Vec<PostedReply>,
    /// How many of the next reply_to_thread calls fail, with GhError::Failed, posting nothing.
    pub failing_replies: usize,
    /// The stderr of a failing `git worktree remove`.
    pub remove_error: Option<String>,
    /// The error of a `git worktree remove` that cannot be run to its end, as an interrupt or a timeout gives.
    pub remove_unrun: Option<String>,
    /// The arguments of each gh command, in order.
    pub gh_calls: Vec<Vec<String>>,
    /// origin's URL, while has_origin.
    pub origin_url: String,
    /// What github_repository answers, whatever the URL.
    pub github_repository: Result<Option<String>, GhError>,
    /// The URL of each github_repository call, in order.
    pub repositories_asked: Vec<String>,
    /// Every path written with keep_mtime.
    pub mtime_kept: Vec<String>,
    /// The workflow's clock, in seconds; the host's own time is HOST_EPOCH later: now() reads it, and write() stamps
    /// each file's mtime with it. None reads 0. A turn that takes time moves it on (workflow::fixture::taking).
    pub clock: Option<Rc<FakeClock>>,
    /// Each file's modification time, by path; a file put straight into files has none, so mtime() gives now.
    pub mtimes: HashMap<String, i64>,
    /// What scan_secrets finds: every scan finds them all, a Leak whose commit is SCANNED in the commit scanned.
    pub leaks: Vec<Leak>,
    /// Each scan, in order.
    pub scans: Vec<Scan>,
    /// What scan_text finds a secret: a text holding one of these has a Leak of rule "fake-secret" on each line that
    /// holds one, with no file or commit.
    pub secret_texts: Vec<String>,
    /// Each scan_text call, in order.
    pub text_scans: Vec<TextScan>,
    /// The error every scan_text call fails with, after recording its call, as when gitleaks cannot run; None scans.
    pub text_scan_error: Option<String>,
    /// gitleaks_problem, and so check_gitleaks, finds gitleaks missing, as on a machine without it.
    pub gitleaks_missing: bool,
    /// The text of each file in a commit, by (commit, path); file_at reads it, and records each read in file_reads.
    pub committed: HashMap<(String, String), String>,
    /// (commit, path) of each file_at.
    pub file_reads: Vec<(String, String)>,
    /// What changed_line_counts gives; None gives each file added_lines finds in diff, under its own path, with the
    /// lines it adds and none removed.
    pub line_counts: Option<Vec<ChangedFile>>,
    /// By snapshot: the text of each file changed then, by path, None for a deleted one; lock, locked_changes and
    /// restore play the locked files on it.
    pub trees: HashMap<String, BTreeMap<String, Option<String>>>,
    /// The local refs lock and store_snapshot made, with their snapshot.
    pub refs: IndexMap<String, String>,
    /// The error of a failing delete_refs, which then deletes nothing; None deletes.
    pub delete_refs_error: Option<String>,
    /// (ref, parent) of each store_snapshot that stored one, in order; its commit is stored<n> for the nth.
    pub stored: Vec<(String, String)>,
    /// The error every store_snapshot fails with, storing nothing; None stores.
    pub store_snapshot_error: Option<String>,
    /// Run directories, by path, that remove_run_dir fails to delete, leaving them whole.
    pub undeletable_run_dirs: BTreeSet<String>,
    /// (ref, paths) of each restore.
    pub restores: Vec<(String, Vec<String>)>,
    /// The files each tree object held, by path, tree<n> the nth: one per tree_snapshot, and one per restore_tree
    /// that changed anything, of the tree as it found it; those under its directory outside .octoflow-ai/, the one
    /// directory the fake plays as ignored.
    pub tree_snapshots: Vec<BTreeMap<String, String>>,
    /// What session_log reads, by (harness, session).
    pub session_logs: HashMap<(String, String), String>,
    /// The (harness, session) of each session_log call, in order.
    pub session_logs_read: Vec<(String, String)>,
    /// What each session_log fails with, when set.
    pub session_logs_error: Option<String>,
    /// Run before each write, given its path and text, when set: an error fails the write.
    pub before_write: Option<BeforeWrite>,
    /// Run after each write, given its path, once the file holds the text, when set: where a test stops the run
    /// right after a write, as a crash would (workflow::tests::crash_resume). A hook that unwinds is not put back.
    pub after_write: Option<AfterWrite>,
    /// Run before each rename, given its path and new path, when set, before the fake renames: a test's own step,
    /// such as changing the world meanwhile.
    pub before_rename: Option<BeforeRename>,
    /// Run before each read, given its path, when set, before the fake reads: a test's own step, such as another
    /// process finishing a file between two reads of it.
    pub before_read: Option<BeforeRead>,
    /// Run before each git command, given its directory and arguments, when set, before the fake plays it: a test's
    /// own step, such as failing remove_worktree's command.
    pub before_git: Option<BeforeGit>,
    /// What run_states answers instead, when set and it gives Some; run_state then finds its run among those.
    pub run_states_with: Option<RunStatesWith>,
    /// The real host a command the host runs other than git (Host::exec, so run, check and run_files) runs on, a
    /// process on this machine, when set: a ProcessHost,
    /// given the Interrupt that is to stop its commands. Such a command, run_files included, sees the machine's real
    /// files, while read, write and rename stay in `files` and git stays played: a file a test puts there is not one
    /// a real command finds. None: such a command panics the test.
    pub processes: Option<super::ProcessHost>,
    /// What a command the host runs other than git (Host::exec) gives in place of running, when set and it gives
    /// Some, given the host, its state released so that the hook may read and write files, and the command's argv: a
    /// test's stand-in for a program, such as the local quality gate's job. When it gives None, the command runs as
    /// processes says.
    pub run_command: Option<RunCommand>,
}

/// A test's hook on writes (FakeState::before_write).
pub(crate) type BeforeWrite = Box<dyn FnMut(&str, &str) -> Result<(), OrchestratorError>>;
/// A test's hook after writes (FakeState::after_write).
pub(crate) type AfterWrite = Box<dyn FnMut(&str)>;
/// A test's hook on renames (FakeState::before_rename).
pub(crate) type BeforeRename = Box<dyn FnMut(&str, &str)>;
/// A test's hook on reads (FakeState::before_read).
pub(crate) type BeforeRead = Box<dyn FnMut(&str)>;
/// A test's hook on git commands (FakeState::before_git).
pub(crate) type BeforeGit = Box<dyn FnMut(&str, &[&str])>;
/// A test's stand-in for the programs the host runs (FakeState::run_command).
pub(crate) type RunCommand = Box<dyn FnMut(&FakeHost, &[&str]) -> Option<Result<Exec, ExecError>>>;
/// A test's own run_states (FakeState::run_states_with).
pub(crate) type RunStatesWith = Box<dyn FnMut(&str) -> Option<Result<Vec<SavedRun>, OrchestratorError>>>;

impl FakeHost {
    /// A checkout of /proj at commit head (None: no repository with a commit), on branch.
    pub fn new(head: Option<&str>, branch: &str) -> FakeHost {
        FakeHost {
            state: RefCell::new(FakeState {
                files: IndexMap::new(),
                head: head.map(String::from),
                writes: vec![],
                above: None,
                nested: vec![],
                branch: branch.to_string(),
                changed: BTreeSet::new(),
                ignored: BTreeSet::new(),
                git_calls: vec![],
                git_log: vec![],
                prs: vec![],
                upstream: None,
                fetch_error: None,
                fetch_failures_left: None,
                fetch_hangs_left: 0,
                diverged: false,
                forked: false,
                conflicts: vec![],
                merge_head: false,
                markers: vec![],
                merges: vec![],
                merges_since: String::new(),
                snapshots: vec![],
                remote: [(branch, head)]
                    .into_iter()
                    .filter(|(b, _)| *b != "HEAD")
                    .filter_map(|(b, h)| Some((b.to_string(), h?.to_string())))
                    .collect(),
                origin_head: Some("main".to_string()),
                upstream_config: HashMap::new(),
                list_remote_error: None,
                list_remote_failures_left: None,
                diff: String::new(),
                has_origin: true,
                ages: HashMap::new(),
                branches: IndexMap::new(),
                tracking: BTreeSet::new(),
                worktrees: IndexMap::new(),
                vanished_worktrees: BTreeSet::new(),
                ancestors: HashSet::new(),
                ahead: HashMap::new(),
                missing_commits: HashSet::new(),
                pull_requests: HashMap::new(),
                pr_edits: vec![],
                watched: HashMap::new(),
                watch_calls: vec![],
                failed_checks: HashMap::new(),
                issues: HashMap::new(),
                issue_lists: VecDeque::new(),
                issue_list_calls: vec![],
                review_threads: VecDeque::new(),
                thread_calls: vec![],
                replies: vec![],
                failing_replies: 0,
                remove_error: None,
                remove_unrun: None,
                gh_calls: vec![],
                origin_url: "git@github.com:o/r.git".to_string(),
                github_repository: Ok(Some("https://github.com/o/r".to_string())),
                repositories_asked: vec![],
                mtime_kept: vec![],
                clock: None,
                mtimes: HashMap::new(),
                leaks: vec![],
                scans: vec![],
                secret_texts: vec![],
                text_scans: vec![],
                text_scan_error: None,
                gitleaks_missing: false,
                committed: HashMap::new(),
                file_reads: vec![],
                line_counts: None,
                trees: HashMap::new(),
                refs: IndexMap::new(),
                delete_refs_error: None,
                stored: vec![],
                store_snapshot_error: None,
                undeletable_run_dirs: BTreeSet::new(),
                restores: vec![],
                tree_snapshots: vec![],
                session_logs: HashMap::new(),
                session_logs_read: vec![],
                session_logs_error: None,
                before_write: None,
                after_write: None,
                before_rename: None,
                before_read: None,
                before_git: None,
                run_states_with: None,
                processes: None,
                run_command: None,
            }),
        }
    }

    /// What the host holds and records, to script it or look at it; dropped before the next call on the host.
    pub fn state(&self) -> RefMut<'_, FakeState> {
        self.state.borrow_mut()
    }

    /// Delete a file of the working tree, as an agent may.
    pub fn delete(&self, path: &str) {
        let mut s = self.state();
        s.files.shift_remove(path);
        s.changed.insert(path.to_string());
    }

    /// The runs of the project at cwd as run_states gives them, or, with only, as run_state gives the run of that
    /// directory: the test's own (FakeState::run_states_with) when its hook answers, only's run among them found by the
    /// run id its state names; else the real host's when FakeState::processes is set; else those `files` holds.
    fn runs(&self, cwd: &str, only: Option<&str>) -> Result<Vec<SavedRun>, OrchestratorError> {
        let hook = self.state().run_states_with.take();
        if let Some(mut hook) = hook {
            let answer = hook(cwd);
            self.state().run_states_with = Some(hook);
            if let Some(answer) = answer {
                return Ok(answer?.into_iter().filter(|run| only.is_none_or(|id| run.shown().run_id == id)).collect());
            }
        }
        let s = self.state();
        match (&s.processes, only) {
            (Some(real), None) => real.run_states(cwd),
            (Some(real), Some(run_id)) => Ok(real.run_state(cwd, run_id)?.into_iter().collect()),
            (None, _) => {
                let age = |dir: &str| s.ages.get(dir).copied().unwrap_or(0);
                Ok(memory_runs::run_states(&s.files, age, cwd, only))
            }
        }
    }
}

impl Default for FakeHost {
    fn default() -> FakeHost {
        FakeHost::new(Some(BASE_COMMIT), "main")
    }
}

impl FakeState {
    /// The changed files in the worktree at cwd, or else in the checkout: those outside every worktree.
    fn changed_in(&self, cwd: &str) -> BTreeSet<String> {
        if self.worktrees.contains_key(cwd) {
            return self.changed.iter().filter(|p| p.starts_with(&format!("{cwd}/"))).cloned().collect();
        }
        let outside = |p: &&String| !self.worktrees.keys().any(|w| p.starts_with(&format!("{w}/")));
        self.changed.iter().filter(outside).cloned().collect()
    }

    fn now(&self) -> i64 {
        HOST_EPOCH + self.clock.as_ref().map_or(0, |clock| clock.now() as i64)
    }

    /// Snapshot what is changed under cwd: snap<n>, which trees then holds.
    fn snapshot(&mut self, cwd: &str, parent: &str, message: &str) -> String {
        self.snapshots.push((parent.to_string(), message.to_string()));
        let sha = format!("snap{}", self.snapshots.len());
        let tree = self.changed_in(cwd).into_iter().map(|p| (p.clone(), self.files.get(&p).cloned())).collect();
        self.trees.insert(sha.clone(), tree);
        sha
    }

    /// The files under cwd but its .octoflow-ai directory, by path: what tree_snapshot holds.
    fn files_in(&self, cwd: &str) -> BTreeMap<String, String> {
        let (inside, ignored) = (format!("{cwd}/"), format!("{cwd}/.octoflow-ai/"));
        let held = |p: &str| p.starts_with(&inside) && !p.starts_with(&ignored);
        self.files.iter().filter(|(p, _)| held(p)).map(|(p, text)| (p.to_string(), text.clone())).collect()
    }

    /// The tree a lock stored under git_ref.
    fn locked_tree(&self, git_ref: &str) -> &BTreeMap<String, Option<String>> {
        let sha = self.refs.get(git_ref).unwrap_or_else(|| panic!("FakeHost has no lock {git_ref}"));
        &self.trees[sha]
    }

    /// A git command in a linked worktree at cwd, or None for one played as in the checkout.
    fn git_in_worktree(&mut self, cwd: &str, args: &[&str]) -> Option<Completed> {
        match args {
            ["symbolic-ref", "--quiet", "HEAD"] => {
                let branch = self.worktrees.get(cwd)?;
                Some(if branch == "HEAD" { status(1) } else { ok(&format!("refs/heads/{branch}\n")) })
            }
            // Points HEAD at the branch it is on, for the log's sake.
            ["-c", _, "symbolic-ref", "-m", _, "HEAD", at] => {
                let branch = self.worktrees.get(cwd)?;
                (at.strip_prefix("refs/heads/") == Some(branch)).then(|| ok(""))
            }
            ["switch", "-c", name, _] => {
                self.worktrees.insert(cwd.to_string(), name.to_string());
                Some(ok(""))
            }
            ["switch", "--quiet", "--detach"] => {
                if let Some(branch) = self.worktrees.get(cwd).cloned() {
                    self.leave_branch(&branch);
                }
                self.worktrees.insert(cwd.to_string(), "HEAD".to_string());
                Some(ok(""))
            }
            args if args == GIT_STATUS_ARGS => Some(ok(&porcelain(&self.changed_in(cwd)))),
            [status @ .., "--ignored"] if status == GIT_STATUS_ARGS => {
                // Relative to cwd, as git lists them.
                let inside = format!("{cwd}/");
                let ignored = self.ignored.iter().filter_map(|p| p.strip_prefix(&inside));
                let listed: String = ignored.map(|p| format!("!! {p}\n")).collect();
                Some(ok(&(porcelain(&self.changed_in(cwd)) + &listed)))
            }
            ["commit", "--quiet", "-m", _, "-m", _, trailers @ ..] if trailer_args(trailers) => {
                self.commit(cwd);
                Some(ok(""))
            }
            ["reset", "--quiet", "--hard", commit] => {
                let changed = self.changed_in(cwd);
                self.changed.retain(|p| !changed.contains(p));
                self.merge_head = false;
                self.head = Some(commit.to_string());
                Some(ok(""))
            }
            _ => None,
        }
    }

    /// A commit in cwd, the checkout or a linked worktree, of every change there, concluding a merge in progress.
    fn commit(&mut self, cwd: &str) {
        let changed = self.changed_in(cwd);
        self.changed.retain(|p| !changed.contains(p));
        self.merge_head = false;
        self.commit_head();
    }

    /// HEAD moved on by a commit, which holds the one it was made on and all that one held.
    fn commit_head(&mut self) {
        let Some(parent) = self.head.take() else { return };
        let made = commit_on(&parent);
        let held: Vec<String> =
            self.ancestors.iter().filter(|(_, of)| *of == parent).map(|(commit, _)| commit.clone()).collect();
        self.ancestors.extend(held.into_iter().chain([parent]).map(|commit| (commit, made.clone())));
        self.head = Some(made);
    }

    /// A git command, played on what the state holds.
    fn git(&mut self, cwd: &str, args: &[&str]) -> Completed {
        if self.worktrees.contains_key(cwd) {
            if let Some(done) = self.git_in_worktree(cwd, args) {
                return done;
            }
        }
        match args {
            ["rev-parse", "--show-toplevel"] => return ok(&format!("{cwd}\n")),
            ["rev-parse", ..] => return self.git_rev_parse(args),
            ["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory", ..] => {
                return ok(&self.nested.iter().map(|p| format!("{p}/.octoflow-ai/\0")).collect::<String>());
            }
            ["symbolic-ref", "--quiet", "HEAD"] if self.branch == "HEAD" => return status(1),
            ["symbolic-ref", "--quiet", "HEAD"] => return ok(&format!("refs/heads/{}\n", self.branch)),
            args if args == GIT_STATUS_ARGS => return ok(&porcelain(&self.changed_in(cwd))),
            ["switch", "--quiet", name] if self.worktrees.values().any(|held| held == name) => {
                // As git: a branch a linked worktree has checked out cannot be checked out here too.
                let (path, _) = self.worktrees.iter().find(|(_, held)| held == name).unwrap_or_else(|| unreachable!());
                return Completed::new(128, "", &format!("fatal: '{name}' is already used by worktree at '{path}'"));
            }
            ["switch", "-c", name, _] | ["switch", "--quiet", name] => {
                let left = std::mem::replace(&mut self.branch, name.to_string());
                self.leave_branch(&left);
                self.enter_branch(name);
            }
            ["commit", "--quiet", "-m", _, "-m", _, trailers @ ..] if trailer_args(trailers) => self.commit(cwd),
            ["worktree", ..] => return self.git_worktree(args),
            // A HEAD log is there, and no commit was made off a branch.
            ["reflog", "exists", "HEAD"] => return ok(""),
            ["-c", _, "-c", _, "log", "--no-decorate", "--walk-reflogs", ..] => return ok(""),
            ["fetch", "--quiet", "--no-tags", "origin", _]
                if self.fetch_error.is_some() && fails(&mut self.fetch_failures_left) =>
            {
                return Completed::new(128, "", self.fetch_error.as_deref().unwrap_or_default());
            }
            ["merge-base", "--is-ancestor", commit, of] => return self.git_is_ancestor(commit, of),
            ["merge-base", a, b] => {
                let common = if a == b && !self.forked { *a } else { MERGE_BASE_COMMIT };
                return ok(&format!("{common}\n"));
            }
            ["merge", ..] => return self.git_merge(cwd, args),
            // They word the message by their input, which is not modelled.
            ["fmt-merge-msg"] | ["stripspace", "--strip-comments"] => return ok("Merge of origin's branch\n"),
            ["-c", "core.quotePath=false", "diff", "--no-relative", "--submodule=short", "--name-only", "-z", "--diff-filter=U"] =>
            {
                if !self.merge_head {
                    return ok("");
                }
                return ok(&self.conflicts.iter().map(|f| format!("{f}\0")).collect::<String>());
            }
            ["-c", "core.quotePath=false", "diff", "--no-relative", "--cached", "--find-renames", "--check", _] => {
                let flagged: String =
                    self.markers.iter().map(|f| format!("{f}:1: leftover conflict marker\n")).collect();
                return Completed::new(if flagged.is_empty() { 0 } else { 2 }, &flagged, "");
            }
            ["-c", "core.quotePath=false", "grep", "--cached", "--full-name", "-n", "-z", "-I", "-E", _] => {
                let found: String = self.markers.iter().map(|f| format!("{f}\x001\x00<<<<<<< HEAD\n")).collect();
                return Completed::new(if found.is_empty() { 1 } else { 0 }, &found, "");
            }
            ["push", ..] => return self.git_push(args),
            // What gives a worktree the absolute path of a relative origin (origin_urls::worktree_push_setting).
            ["-c", setting, "push", ..] if setting.starts_with("remote.origin.pushurl=") => {
                return self.git_push(&args[2..]);
            }
            ["-c", setting, "remote", "get-url", "--push", "--all", "origin"] => {
                let url = setting.strip_prefix("remote.origin.pushurl=").unwrap_or_else(|| unplayed(args));
                return ok(&format!("{url}\n"));
            }
            ["ls-remote", ..] => return self.git_ls_remote(args),
            ["remote", "get-url", "origin" | "--all", ..] | ["remote", "get-url", "--push", ..] => {
                if !self.has_origin {
                    return Completed::new(2, "", "error: No such remote 'origin'");
                }
                return ok(&format!("{}\n", self.origin_url));
            }
            ["update-ref", "-d", git_ref] => {
                let b = git_ref.strip_prefix("refs/remotes/origin/").unwrap_or(git_ref);
                self.tracking.remove(b);
            }
            ["rev-list", "--first-parent", "--merges", "--parents", range] => {
                if *range != format!("{}..HEAD", self.merges_since) {
                    return ok("");
                }
                return ok(&self.merges.iter().map(|m| format!("{m}\n")).collect::<String>());
            }
            // One file for any pair of commits, also for a commit and itself, where git lists none.
            ["diff-tree", .., _, _] => return ok("fixed.py\0"),
            ["rev-list", "--count", commits] => {
                let (start, branch) = commits.split_once("..refs/heads/").unwrap_or_default();
                let at_start = (self.branch_commit(branch) == Some(start)).then_some(&0);
                let n = self.ahead.get(branch).or(at_start);
                let n = n.unwrap_or_else(|| panic!("FakeHost has no ahead for {branch}"));
                return ok(&format!("{n}\n"));
            }
            ["branch", "--quiet", "--force", b, commit] | ["branch", "--quiet", "--track", b, commit] => {
                let commit = commit.strip_suffix("^{commit}").unwrap_or(commit);
                self.branches.insert(b.to_string(), commit.to_string());
            }
            ["for-each-ref", "--format=%(upstream:remotename) %(upstream:remoteref)", git_ref] => {
                let b = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
                return ok(&self.upstream_config.get(b).map(|u| format!("{u}\n")).unwrap_or_default());
            }
            [.., "config", "--null", "--list"] if !self.has_origin => return ok(""),
            [.., "config", "--null", "--list"] => return ok(&format!("remote.origin.url\n{}\0", self.origin_url)),
            ["config", "--get", "branch.autoSetupRebase"] => return status(1),
            // The remote is always origin; the upstream counts as set once its ref is.
            ["config", key, "origin"] if key.starts_with("branch.") && key.ends_with(".remote") => {}
            ["config", key, git_ref] if key.starts_with("branch.") && key.ends_with(".merge") => {
                let b = &key["branch.".len()..key.len() - ".merge".len()];
                self.upstream_config.insert(b.to_string(), format!("origin {git_ref}"));
            }
            ["branch", "--quiet", "-D", b] => {
                // As git: a branch a worktree has checked out, one whose directory is gone but not yet pruned too.
                if let Some((path, _)) = self.worktrees.iter().find(|(_, held)| held.as_str() == *b) {
                    return Completed::new(
                        1,
                        "",
                        &format!("error: cannot delete branch '{b}' used by worktree at '{path}'"),
                    );
                }
                self.branches.shift_remove(*b);
            }
            // What a fetch brings is set up in the state beforehand (upstream, missing_commits), not fetched.
            ["fetch", "--quiet", "--no-tags", "origin", _] => {}
            // The index is not modelled: commit takes every change.
            ["add", "--all"] => {}
            _ => unplayed(args),
        }
        ok("")
    }

    /// Keep the commit of branch b, which the checkout or a linked worktree has checked out and leaves.
    fn leave_branch(&mut self, b: &str) {
        if let (true, None, Some(head)) = (b != "HEAD", self.branches.get(b), &self.head) {
            self.branches.insert(b.to_string(), head.clone());
        }
    }

    /// Have branch b, which the checkout or a linked worktree checked out, follow HEAD's commits when it is at HEAD's.
    fn enter_branch(&mut self, b: &str) {
        if self.branches.get(b) == self.head.as_ref() {
            self.branches.shift_remove(b);
        }
    }

    /// The commit refs/heads/b names, as both `rev-parse --verify`s read it: what branches holds, else HEAD's for a
    /// branch checked out in the checkout or a linked worktree (whose commits move HEAD too) that branches does not
    /// hold, as the run's branch is once `switch -c` made it; None for no such branch. A detached checkout or
    /// worktree, whose branch reads "HEAD", is no branch.
    fn branch_commit(&self, b: &str) -> Option<&str> {
        if let Some(commit) = self.branches.get(b) {
            return Some(commit);
        }
        let checked_out = b != "HEAD" && (b == self.branch || self.worktrees.values().any(|w| w == b));
        checked_out.then_some(self.head.as_deref()).flatten()
    }

    /// `git rev-parse` in the checkout: whether a merge is in progress, a local branch's
    /// commit, quietly or failing as git does for no such branch, whether this clone has a commit, or the commit
    /// another ref names: for a ref of origin's upstream, or BASE_COMMIT while there is none, else played as the ref's
    /// own name.
    fn git_rev_parse(&self, args: &[&str]) -> Completed {
        match args {
            ["rev-parse", "--show-cdup", "--show-toplevel"] => ok(&match &self.above {
                Some(top) => format!("../\n{top}\n"),
                None => "\n/proj\n".to_string(),
            }),
            ["rev-parse", "-q", "--verify", "MERGE_HEAD"] => status(if self.merge_head { 0 } else { 1 }),
            ["rev-parse", "-q", "--verify", git_ref] if git_ref.starts_with("refs/heads/") => {
                match self.branch_commit(&git_ref["refs/heads/".len()..]) {
                    Some(commit) => ok(&format!("{commit}\n")),
                    None => status(1),
                }
            }
            ["rev-parse", "--verify", git_ref] if git_ref.starts_with("refs/heads/") => {
                match self.branch_commit(&git_ref["refs/heads/".len()..]) {
                    Some(commit) => ok(&format!("{commit}\n")),
                    None => Completed::new(128, "", "fatal: Needed a single revision"),
                }
            }
            ["rev-parse", "-q", "--verify", object] if object.ends_with("^{commit}") => {
                let commit = &object[..object.len() - "^{commit}".len()];
                status(if self.missing_commits.contains(commit) { 1 } else { 0 })
            }
            ["rev-parse", "--verify", object] if object.ends_with("^{commit}") => {
                let named = &object[..object.len() - "^{commit}".len()];
                let commit = match named.strip_prefix("refs/remotes/").unwrap_or(named).strip_prefix("origin/") {
                    // A branch the run pushed is where that left it; any other is taken for the base.
                    Some(b) if self.tracking.contains(b) => self.remote.get(b).map_or(BASE_COMMIT, String::as_str),
                    Some(_) => self.upstream.as_deref().unwrap_or(BASE_COMMIT),
                    None => named,
                };
                ok(&format!("{commit}\n"))
            }
            _ => unplayed(args),
        }
    }

    /// `git merge-base --is-ancestor commit of`: HEAD is an ancestor of anything unless the branches diverged;
    /// anything is one of HEAD unless they diverged or there is an upstream to merge; else commit is one of of when
    /// ancestors says so, or they are the same commit, a branch in full (refs/heads/b) being the commit it names.
    fn git_is_ancestor(&self, commit: &str, of: &str) -> Completed {
        let named = |c| str::strip_prefix(c, "refs/heads/").and_then(|b| self.branch_commit(b)).unwrap_or(c);
        let (commit, of) = (named(commit), named(of));
        let is = match (commit, of) {
            ("HEAD", _) => !self.diverged,
            (_, "HEAD") => self.upstream.is_none() && !self.diverged,
            _ => commit == of || self.ancestors.contains(&(commit.to_string(), of.to_string())),
        };
        status(if is { 0 } else { 1 })
    }

    /// `git merge` of upstream in cwd: a fast-forward to upstream, which fails once the branches diverged; a merge,
    /// which stops with a merge in progress and the conflicted files under cwd changed when there are conflicts; or
    /// the abort of a merge in progress.
    fn git_merge(&mut self, cwd: &str, args: &[&str]) -> Completed {
        match args {
            ["merge", "--ff-only", "--quiet", _] => {
                if self.diverged {
                    return Completed::new(128, "", "fatal: Not possible to fast-forward, aborting.");
                }
                if let Some(upstream) = self.upstream.take() {
                    // A later fetch gives BASE_COMMIT again, which the branch goes on holding.
                    self.ancestors.insert((BASE_COMMIT.to_string(), upstream.clone()));
                    self.head = Some(upstream);
                }
            }
            ["merge", "--no-log", "--quiet", "-m", _, _] => {
                if let Some(first) = self.conflicts.first() {
                    let said = format!("CONFLICT (content): Merge conflict in {first}");
                    self.merge_head = true;
                    self.changed.extend(self.conflicted_paths(cwd));
                    return Completed::new(1, &said, "");
                }
                let upstream = self.upstream.take();
                self.head = Some(format!("merge-{}", upstream.as_deref().unwrap_or("None")));
            }
            ["merge", "--abort"] => {
                self.merge_head = false;
                for f in self.conflicted_paths(cwd) {
                    self.changed.remove(&f);
                }
            }
            _ => unplayed(args),
        }
        ok("")
    }

    /// The paths of the files a merge of upstream conflicts in, in cwd, the checkout or a linked worktree.
    fn conflicted_paths(&self, cwd: &str) -> Vec<String> {
        self.conflicts.iter().map(|f| format!("{cwd}/{f}")).collect()
    }

    /// `git worktree`: a detached worktree added, or one with a branch checked out; one removed, with the changes under it, which fails with remove_error
    /// when that is set; the vanished ones forgotten; or the porcelain list of the checkout and each linked worktree, a
    /// vanished one marked prunable.
    fn git_worktree(&mut self, args: &[&str]) -> Completed {
        match args {
            ["worktree", "add", "--detach", path, _] => {
                self.worktrees.insert(path.to_string(), "HEAD".to_string());
            }
            ["worktree", "add", "--quiet", path, branch] => {
                self.worktrees.insert(path.to_string(), branch.to_string());
                self.enter_branch(branch);
            }
            ["worktree", "remove", path] | ["worktree", "remove", "--force", path] => {
                if let Some(error) = &self.remove_error {
                    return Completed::new(128, "", error);
                }
                if let Some(branch) = self.worktrees.shift_remove(*path) {
                    self.leave_branch(&branch);
                }
                let inside = |p: &String| p.starts_with(&format!("{path}/"));
                self.changed.retain(|p| !inside(p));
                self.ignored.retain(|p| !inside(p));
            }
            ["worktree", "prune"] => {
                let vanished = std::mem::take(&mut self.vanished_worktrees);
                for path in &vanished {
                    self.worktrees.shift_remove(path);
                }
            }
            ["worktree", "list", "--porcelain"] => {
                let mut trees = vec![("/proj".to_string(), self.branch.clone())];
                trees.extend(self.worktrees.iter().map(|(p, b)| (p.to_string(), b.clone())));
                let listed: String = trees
                    .iter()
                    .map(|(path, b)| {
                        let head = if b == "HEAD" { "detached".to_string() } else { format!("branch refs/heads/{b}") };
                        let prunable = if self.vanished_worktrees.contains(path) { "prunable gone\n" } else { "" };
                        format!("worktree {path}\nHEAD {}\n{head}\n{prunable}\n", "0".repeat(40))
                    })
                    .collect();
                return ok(&listed);
            }
            _ => unplayed(args),
        }
        ok("")
    }

    /// `git push` to origin: a commit, as `<commit>^{commit}`, to a branch in full, which remote then holds at that
    /// commit, with a tracking branch; or the delete of a branch from remote, which drops its tracking branch too. With
    /// a lease, as the delete always has, either fails unless remote has the branch at the commit the lease names
    /// ("None" for no branch).
    fn git_push(&mut self, args: &[&str]) -> Completed {
        if let Some((git_ref, commit)) =
            args.iter().find_map(|arg| arg.strip_prefix("--force-with-lease=")?.split_once(':'))
        {
            let b = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
            if self.remote.get(b).map_or("None", String::as_str) != commit {
                return Completed::new(1, "", &format!(" ! [rejected]        {b} (stale info)"));
            }
        }
        let args: Vec<&str> = args.iter().filter(|arg| !arg.starts_with("--force-with-lease=")).copied().collect();
        match args[..] {
            ["push", "--quiet", "--no-follow-tags", "origin", refspec] => {
                let (commit, b) = refspec
                    .split_once("^{commit}:refs/heads/")
                    .unwrap_or_else(|| panic!("FakeHost plays no push of {refspec}"));
                self.remote.insert(b.to_string(), commit.to_string());
                self.tracking.insert(b.to_string());
            }
            ["push", "--quiet", "--no-follow-tags", "origin", "--delete", git_ref] => {
                let b = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
                self.remote.shift_remove(b);
                self.tracking.remove(b);
            }
            _ => unplayed(&args),
        }
        ok("")
    }

    /// `git ls-remote` of all origin's branches, of the one a ref names, nothing when remote has none, or of the branch
    /// origin's HEAD names (origin_head); it fails with list_remote_error when that is set.
    fn git_ls_remote(&mut self, args: &[&str]) -> Completed {
        if let Some(error) = self.list_remote_error.as_deref().filter(|_| fails(&mut self.list_remote_failures_left)) {
            return Completed::new(128, "", error);
        }
        match args {
            ["ls-remote", "--heads", "--tags", "origin"] => {
                ok(&self.remote.iter().map(|(b, c)| format!("{c}\trefs/heads/{b}\n")).collect::<String>())
            }
            ["ls-remote", "origin", git_ref] => {
                let b = git_ref.strip_prefix("refs/heads/").unwrap_or(git_ref);
                ok(&self.remote.get(b).map(|c| format!("{c}\t{git_ref}\n")).unwrap_or_default())
            }
            ["ls-remote", "--symref", "origin", "HEAD"] => match &self.origin_head {
                Some(b) => {
                    ok(&format!("ref: refs/heads/{b}\tHEAD\n{}\tHEAD\n", self.remote.get(b).map_or("c0", |c| c)))
                }
                None => ok(""),
            },
            _ => unplayed(args),
        }
    }
}

impl Host for FakeHost {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError> {
        // Played as git: a read of origin, git in a script (Host::fetch and the ls-remotes), and the git commands
        // that read their standard input or tell what may be shown of a failure (origin_urls::hiding_logins).
        // No checkout has a submodule.
        let submodules = match argv {
            ["sh", "-c", script, ..] if script.ends_with(ANY_SUBMODULE) => Some("none\n"),
            ["sh", "-c", SUBMODULES_CHECKED_OUT, ..] => Some(""),
            _ => None,
        };
        if let Some(printed) = submodules {
            return Ok(Exec { command: argv.join(" "), status: 0, stdout: printed.into(), stderr: vec![] });
        }
        let git = match argv {
            ["sh", "-c", ORIGIN_READ, "_", cwd, args @ ..] => Some((*cwd, args)),
            ["git", "-C", cwd, args @ ..]
                if matches!(
                    args,
                    ["fmt-merge-msg"]
                        | ["stripspace", ..]
                        | [.., "config", "--null", "--list"]
                        | ["remote", "get-url", ..]
                        | ["-c", _, "remote", "get-url", ..]
                ) =>
            {
                Some((*cwd, args))
            }
            _ => None,
        };
        if let Some((cwd, args)) = git {
            if let ["fetch", ..] = args {
                let mut s = self.state();
                if s.fetch_hangs_left > 0 {
                    s.fetch_hangs_left -= 1;
                    let owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                    s.git_calls.push(owned.clone());
                    s.git_log.push((cwd.to_string(), owned));
                    let why = format!("{}: timed out after {timeout} seconds", argv.join(" "));
                    return Err(ExecError::TimedOut(OrchestratorError(why)));
                }
            }
            let proc = self.git_run(cwd, args, timeout)?;
            let command = argv.join(" ");
            return Ok(Exec {
                command,
                status: proc.status,
                stdout: proc.stdout.into_bytes(),
                stderr: proc.stderr.into_bytes(),
            });
        }
        // Run with the host's state released, as before_write is.
        let hook = self.state().run_command.take();
        if let Some(mut hook) = hook {
            let answered = hook(self, argv);
            self.state().run_command = Some(hook);
            if let Some(answered) = answered {
                return answered;
            }
        }
        // Cloned, so that the command runs with the fake's state released.
        let Some(host) = self.state().processes.clone() else { panic!("FakeHost ran a real process: {argv:?}") };
        host.exec(argv, stdin, timeout)
    }

    fn read(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        // Run with the host's state released, as before_write is.
        let hook = self.state().before_read.take();
        if let Some(mut hook) = hook {
            hook(path);
            self.state().before_read = Some(hook);
        }
        Ok(self.state().files.get(path).cloned())
    }

    fn read_inside(&self, run_dir: &str, name: &str, lines: Option<u32>) -> Result<RunFileText, OrchestratorError> {
        memory_runs::read_inside(self, run_dir, name, lines)
    }

    /// write of the file's text in `files` with text at its end, as one write.
    fn append(&self, path: &str, text: &str) -> Result<(), OrchestratorError> {
        let old = self.read(path)?.unwrap_or_default();
        self.write(path, &format!("{old}{text}"), false)
    }

    /// write of text, unless exists finds something at path.
    fn create_new(&self, path: &str, text: &str) -> Result<bool, OrchestratorError> {
        if self.exists(path)? {
            return Ok(false);
        }
        self.write(path, text, false).map(|()| true)
    }

    /// The file's mtime set to the clock's now, if there is one at path.
    fn touch(&self, path: &str) -> Result<(), OrchestratorError> {
        let mut s = self.state();
        if s.files.contains_key(path) {
            let now = s.now();
            s.mtimes.insert(path.to_string(), now);
        }
        Ok(())
    }

    /// Whether a file is at path, or under it as its directory: a fake holds files only.
    fn exists(&self, path: &str) -> Result<bool, OrchestratorError> {
        let s = self.state();
        let under = format!("{}/", path.trim_end_matches('/'));
        Ok(s.files.contains_key(path) || s.files.keys().any(|p| p.starts_with(&under)))
    }

    /// The path as given: a fake's paths are absolute already,
    /// and none is a link.
    fn resolve_dir(&self, path: &str) -> Result<String, OrchestratorError> {
        Ok(path.to_string())
    }

    fn write(&self, path: &str, text: &str, keep_mtime: bool) -> Result<(), OrchestratorError> {
        // Run with the host's state released, so that the hook may read or write the host itself.
        let hook = self.state().before_write.take();
        if let Some(mut hook) = hook {
            let allowed = hook(path, text);
            self.state().before_write = Some(hook);
            allowed?;
        }
        let mut s = self.state();
        s.writes.push(path.to_string());
        if keep_mtime {
            s.mtime_kept.push(path.to_string());
        } else {
            let now = s.now();
            s.mtimes.insert(path.to_string(), now);
        }
        s.files.insert(path.to_string(), text.to_string());
        let orchestrator_file =
            path.starts_with("/proj/.octoflow-ai/") && !path.starts_with(&format!("/proj/{WORKTREES_DIR}/"));
        if !orchestrator_file {
            s.changed.insert(path.to_string());
        }
        drop(s);
        // Run with the host's state released, as before_write is.
        let hook = self.state().after_write.take();
        if let Some(mut hook) = hook {
            hook(path);
            self.state().after_write = Some(hook);
        }
        Ok(())
    }

    fn rename(&self, path: &str, new_path: &str) -> Result<(), OrchestratorError> {
        // Run with the host's state released, as before_write is.
        let hook = self.state().before_rename.take();
        if let Some(mut hook) = hook {
            hook(path, new_path);
            self.state().before_rename = Some(hook);
        }
        let mut s = self.state();
        let text = s.files.shift_remove(path).unwrap_or_else(|| panic!("FakeHost has no {path} to rename"));
        s.files.insert(new_path.to_string(), text);
        if let Some(mtime) = s.mtimes.remove(path) {
            s.mtimes.insert(new_path.to_string(), mtime);
        }
        Ok(())
    }

    fn remove(&self, path: &str) -> Result<(), OrchestratorError> {
        let mut s = self.state();
        s.files.shift_remove(path);
        s.mtimes.remove(path);
        Ok(())
    }

    fn now(&self) -> Result<i64, OrchestratorError> {
        Ok(self.state().now())
    }

    fn mtime(&self, path: &str) -> Result<i64, OrchestratorError> {
        let s = self.state();
        Ok(s.mtimes.get(path).copied().unwrap_or_else(|| s.now()))
    }

    fn git_head(&self, _cwd: &str) -> Result<Option<String>, OrchestratorError> {
        Ok(self.state().head.clone())
    }

    fn git_run(&self, cwd: &str, args: &[&str], _timeout: u64) -> Result<Completed, OrchestratorError> {
        // Run with the host's state released, as before_write is.
        let hook = self.state().before_git.take();
        if let Some(mut hook) = hook {
            hook(cwd, args);
            self.state().before_git = Some(hook);
        }
        let mut s = self.state();
        let owned: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        if let (Some(error), ["worktree", "remove", ..]) = (&s.remove_unrun, args) {
            return Err(OrchestratorError::new(error));
        }
        // Finding which project a directory is in (crate::project_dir) is no step of a run.
        if !matches!(args, ["rev-parse", "--show-cdup", ..] | ["ls-files", "-z", "--others", "--ignored", ..]) {
            s.git_calls.push(owned.clone());
            s.git_log.push((cwd.to_string(), owned));
        }
        Ok(s.git(cwd, args))
    }

    fn git_run_verbatim(
        &self,
        cwd: &str,
        args: &[&str],
        timeout: u64,
    ) -> Result<Completed<Vec<u8>>, OrchestratorError> {
        let proc = self.git_run(cwd, args, timeout)?;
        Ok(Completed { status: proc.status, stdout: proc.stdout.into_bytes(), stderr: proc.stderr })
    }

    fn snapshot(&self, cwd: &str, parent: &str, message: &str) -> Result<String, OrchestratorError> {
        Ok(self.state().snapshot(cwd, parent, message))
    }

    /// Recorded in stored, apart from snapshot's record, its commit stored<n> holding nothing lock's could read.
    fn store_snapshot(
        &self,
        _cwd: &str,
        parent: &str,
        git_ref: &str,
        _message: &str,
    ) -> Result<String, OrchestratorError> {
        let mut s = self.state();
        if let Some(error) = &s.store_snapshot_error {
            return Err(OrchestratorError(error.clone()));
        }
        s.stored.push((git_ref.to_string(), parent.to_string()));
        let sha = format!("stored{}", s.stored.len());
        s.refs.insert(git_ref.to_string(), sha.clone());
        Ok(sha)
    }

    fn lock(&self, cwd: &str, base: &str, git_ref: &str) -> Result<Vec<String>, OrchestratorError> {
        let mut s = self.state();
        let sha = s.snapshot(cwd, base, &format!("locked files, {git_ref}"));
        s.refs.insert(git_ref.to_string(), sha.clone());
        let prefix = format!("{cwd}/");
        Ok(s.trees[&sha].keys().map(|p| p.strip_prefix(&prefix).unwrap_or(p).to_string()).collect())
    }

    fn locked_changes(
        &self,
        cwd: &str,
        git_ref: &str,
        paths: &[String],
    ) -> Result<(Vec<String>, String), OrchestratorError> {
        let s = self.state();
        let tree = s.locked_tree(git_ref);
        let shown = |text: Option<&String>| text.map_or("None".to_string(), String::clone);
        let mut differ = vec![];
        let mut diff = String::new();
        for p in paths {
            let path = format!("{cwd}/{p}");
            let (was, is) = (tree.get(&path).cloned().flatten(), s.files.get(&path));
            if was.as_ref() != is {
                diff.push_str(&format!("--- {p}: {}\n+++ {p}: {}\n", shown(was.as_ref()), shown(is)));
                differ.push(p.clone());
            }
        }
        Ok((differ, diff))
    }

    fn restore(&self, cwd: &str, git_ref: &str, paths: &[String]) -> Result<(), OrchestratorError> {
        let mut s = self.state();
        s.restores.push((git_ref.to_string(), paths.to_vec()));
        let tree = s.locked_tree(git_ref).clone();
        for p in paths {
            let path = format!("{cwd}/{p}");
            match tree.get(&path).cloned().flatten() {
                None => {
                    s.files.shift_remove(&path);
                }
                Some(text) => {
                    s.files.insert(path, text);
                }
            }
        }
        Ok(())
    }

    /// tree<n>, which tree_snapshots then holds; Some always, the fake playing every directory as in a repository.
    fn tree_snapshot(&self, cwd: &str) -> Result<Option<String>, OrchestratorError> {
        let mut s = self.state();
        let files = s.files_in(cwd);
        s.tree_snapshots.push(files);
        Ok(Some(format!("tree{}", s.tree_snapshots.len())))
    }

    /// What it changed is one PutBack, cwd its top level, whose tree as found tree_snapshots then holds too.
    fn restore_tree(&self, cwd: &str, tree: &str) -> Result<Vec<PutBack>, RestoreError> {
        let mut s = self.state();
        let n: usize = tree.strip_prefix("tree").and_then(|n| n.parse().ok()).unwrap_or(0);
        let held =
            s.tree_snapshots.get(n.wrapping_sub(1)).unwrap_or_else(|| panic!("FakeHost has no tree {tree}")).clone();
        let found = s.files_in(cwd);
        let keys: BTreeSet<&String> = held.keys().chain(found.keys()).collect();
        let differ: Vec<&String> = keys.into_iter().filter(|p| held.get(*p) != found.get(*p)).collect();
        if differ.is_empty() {
            return Ok(vec![]);
        }
        let relative = |p: &&String| p[cwd.len() + 1..].to_string();
        let paths: Vec<String> = differ.iter().map(relative).collect();
        let absent: HashSet<String> = differ.iter().filter(|p| !found.contains_key(**p)).map(relative).collect();
        for path in found.keys().filter(|p| !held.contains_key(*p)) {
            s.files.shift_remove(path);
        }
        for (path, text) in held {
            s.files.insert(path, text);
        }
        s.tree_snapshots.push(found);
        Ok(vec![PutBack::new(cwd, &format!("tree{}", s.tree_snapshots.len()), &paths, &absent)])
    }

    fn refs(&self, _cwd: &str, prefix: &str) -> Result<Vec<String>, OrchestratorError> {
        Ok(self.state().refs.keys().filter(|r| r.starts_with(prefix)).map(String::from).collect())
    }

    fn delete_refs(&self, _cwd: &str, prefix: &str) -> Result<bool, OrchestratorError> {
        let mut s = self.state();
        if let Some(error) = &s.delete_refs_error {
            return Err(OrchestratorError(error.clone()));
        }
        let before = s.refs.len();
        s.refs.retain(|r, _| !r.starts_with(prefix));
        Ok(s.refs.len() < before)
    }

    fn file_at(&self, _cwd: &str, commit: &str, path: &str) -> Result<Option<Vec<u8>>, OrchestratorError> {
        let mut s = self.state();
        s.file_reads.push((commit.to_string(), path.to_string()));
        Ok(s.committed.get(&(commit.to_string(), path.to_string())).map(|text| text.clone().into_bytes()))
    }

    fn changed_line_counts(
        &self,
        _cwd: &str,
        _base: &str,
        _commit: &str,
    ) -> Result<Vec<ChangedFile>, OrchestratorError> {
        let s = self.state();
        if let Some(counts) = &s.line_counts {
            return Ok(counts.clone());
        }
        let added = crate::patch::added_lines(s.diff.as_bytes())?;
        Ok(added
            .iter()
            .map(|(path, lines)| ChangedFile {
                base_path: path.to_string(),
                path: path.to_string(),
                added: lines.len() as u64,
                removed: 0,
                binary: false,
            })
            .collect())
    }

    fn gitleaks_problem(&self) -> Option<String> {
        self.state().gitleaks_missing.then(|| "gitleaks cannot be started (not found)".to_string())
    }

    /// What remote holds, as `ls-remote` lists it: this clone has each commit.
    fn published(&self, cwd: &str, _commit: &str, origin: &OriginUrls) -> Result<Published, OrchestratorError> {
        let listed = origin_read(self, cwd, &["ls-remote", "--heads", "--tags", "origin"], None)?;
        let tips = listed.lines().filter_map(|line| Some(line.split_once('\t')?.0.to_string())).collect();
        Ok(Published { urls: origin.clone(), tips, not_fetched: None })
    }

    fn scan_secrets(
        &self,
        _cwd: &str,
        commit: &str,
        base: &str,
        scanned: Scanned<'_>,
        report_path: &str,
    ) -> Result<Vec<Leak>, OrchestratorError> {
        let mut s = self.state();
        s.scans.push(Scan {
            commit: commit.to_string(),
            base: base.to_string(),
            published: match scanned {
                Scanned::Unpublished(published) => Some(published.clone()),
                Scanned::SinceBase => None,
            },
            report_path: report_path.to_string(),
        });
        if !s.leaks.is_empty() {
            // As a gitleaks run without --redact would write it: the report is the one place the secret may be.
            let report: Vec<String> = s
                .leaks
                .iter()
                .map(|leak| {
                    let file = Value::from(leak.file.as_str()).to_string();
                    format!("{{\"Secret\": \"{FAKE_TOKEN}\", \"File\": {file}}}")
                })
                .collect();
            s.files.insert(report_path.to_string(), format!("[{}]", report.join(", ")));
        }
        Ok(s.leaks
            .iter()
            .map(|leak| {
                let commit = if leak.commit == SCANNED { commit.to_string() } else { leak.commit.clone() };
                Leak { commit, ..leak.clone() }
            })
            .collect())
    }

    fn scan_text(&self, _cwd: &str, text: &str, base: &str, report_path: &str) -> Result<Vec<Leak>, OrchestratorError> {
        let mut s = self.state();
        s.text_scans.push(TextScan { text: text.into(), base: base.into(), report_path: report_path.into() });
        if let Some(error) = &s.text_scan_error {
            return Err(OrchestratorError(error.clone()));
        }
        let lines = text.lines().zip(1..).filter(|(line, _)| s.secret_texts.iter().any(|secret| line.contains(secret)));
        let leaks: Vec<Leak> = lines
            .map(|(_, line)| Leak {
                rule: "fake-secret".into(),
                file: String::new(),
                line,
                commit: String::new(),
                fingerprint: format!(":fake-secret:{line}"),
            })
            .collect();
        s.files.insert(
            report_path.to_string(),
            format!("[{}]", vec!["{\"Secret\": \"REDACTED\"}"; leaks.len()].join(", ")),
        );
        Ok(leaks)
    }

    /// The path as given, as resolve_dir's; no path is taken for missing.
    fn physical_dir(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        Ok(Some(path.to_string()))
    }

    /// The paths as given, as physical_dir's.
    fn physical_dirs(&self, paths: &[&str]) -> Result<Vec<String>, OrchestratorError> {
        Ok(paths.iter().map(|path| path.to_string()).collect())
    }

    /// None: no rebase or bisect is modelled.
    fn branches_in_progress(&self, trees: &[&str]) -> Result<Vec<Vec<String>>, OrchestratorError> {
        Ok(vec![vec![]; trees.len()])
    }

    /// The vanished worktree that holds branch, until `git worktree prune` forgets it.
    fn gone_worktree_holding(&self, _cwd: &str, branch: &str) -> Result<Option<String>, OrchestratorError> {
        let s = self.state();
        Ok(s.vanished_worktrees.iter().find(|p| s.worktrees.get(*p).is_some_and(|held| held == branch)).cloned())
    }

    /// The run directories in `files`.
    fn other_runs_with_key(&self, cwd: &str, run_id: &str) -> Result<Vec<String>, OrchestratorError> {
        let s = self.state();
        let runs = format!("{cwd}/{RUNS_DIR}/");
        let ids = s.files.keys().filter_map(|path| path.strip_prefix(&runs)?.split_once('/').map(|(id, _)| id));
        let others: BTreeSet<&str> = ids.filter(|id| *id != run_id && run_key(id) == run_key(run_id)).collect();
        Ok(others.into_iter().map(String::from).collect())
    }

    fn worktree_at(&self, _cwd: &str, path: &str) -> Result<Option<String>, OrchestratorError> {
        let s = self.state();
        Ok((s.worktrees.contains_key(path) && !s.vanished_worktrees.contains(path)).then(|| path.to_string()))
    }

    fn gh_run(&self, _cwd: &str, args: &[&str]) -> Result<Completed, OrchestratorError> {
        let mut s = self.state();
        s.gh_calls.push(args.iter().map(|a| a.to_string()).collect());
        match args {
            ["pr", "view", url, "--json", "state,headRefOid,closedAt" | "state,isDraft,mergeable,body"] => {
                match s.pull_requests.get(*url).unwrap_or_else(|| panic!("FakeHost has no pull request {url}")) {
                    FakePr::Prints(pr) => Ok(ok(&pr.to_string())),
                    FakePr::Fails(proc) => Ok(proc.clone()),
                }
            }
            _ => panic!("FakeHost got an unscripted gh command: {args:?}"),
        }
    }

    fn github_repository(&self, origin_url: &str) -> Result<Option<String>, GhError> {
        let mut s = self.state();
        s.repositories_asked.push(origin_url.to_string());
        s.github_repository.clone()
    }

    fn create_pr(
        &self,
        _cwd: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
        draft: bool,
    ) -> Result<String, OrchestratorError> {
        let opened = OpenedPr { base: base.into(), head: head.into(), title: title.into(), body: body.into(), draft };
        self.state().prs.push(opened);
        Ok("https://github.com/o/r/pull/7".to_string())
    }

    /// branch checked out in a worktree at path, as the `git worktree add` that ends the real one, which git_calls
    /// records: the fetch and the local branch's move to origin's before it are not played.
    fn add_branch_worktree(&self, cwd: &str, path: &str, branch: &str) -> Result<(), OrchestratorError> {
        self.git(cwd, &["worktree", "add", "--quiet", path, branch]).map(drop)
    }

    /// What FakeState::failed_checks holds for head.
    fn failed_checks(&self, _cwd: &str, _url: &str, head: &str) -> Result<Vec<FailedCheck>, GhError> {
        Ok(self.state().failed_checks.get(head).cloned().unwrap_or_default())
    }

    fn watched_pr(&self, _cwd: &str, url: &str) -> Result<WatchedPr, GhError> {
        let mut s = self.state();
        s.watch_calls.push(url.to_string());
        let answers = s.watched.get_mut(url).unwrap_or_else(|| panic!("FakeHost watches no pull request {url}"));
        let answer = if answers.len() > 1 { answers.pop_front() } else { answers.front().cloned() };
        answer.unwrap_or_else(|| panic!("FakeHost has no answer left for {url}"))
    }

    /// What FakeState::issue_lists answers next, the call recorded in issue_list_calls.
    fn labelled_issues(&self, _cwd: &str, label: &str) -> Result<Vec<ListedIssue>, GhError> {
        let mut state = self.state();
        state.issue_list_calls.push(label.to_string());
        let lists = &mut state.issue_lists;
        let answer = if lists.len() > 1 { lists.pop_front() } else { lists.front().cloned() };
        answer.expect("FakeHost has an issue list for labelled_issues")
    }

    /// What FakeState::issues holds for number.
    fn issue(&self, _cwd: &str, number: u64) -> Result<Issue, GhError> {
        self.state().issues.get(&number).cloned().unwrap_or_else(|| panic!("FakeHost has no issue {number}"))
    }

    /// What FakeState::review_threads answers.
    fn review_threads(&self, _cwd: &str, url: &str, bots: &[String]) -> Result<Vec<ReviewThread>, GhError> {
        let mut s = self.state();
        s.thread_calls.push((url.to_string(), bots.to_vec()));
        let answers = &mut s.review_threads;
        let answer = if answers.len() > 1 { answers.pop_front() } else { answers.front().cloned() };
        answer.unwrap_or(Ok(vec![]))
    }

    /// Records the reply in FakeState::replies, or fails as FakeState::failing_replies says.
    fn reply_to_thread(&self, _cwd: &str, url: &str, thread: &str, body: &str) -> Result<String, GhError> {
        let mut s = self.state();
        if s.failing_replies > 0 {
            s.failing_replies -= 1;
            return Err(GhError::Failed(OrchestratorError("HTTP 502".into())));
        }
        let pushes = s.git_calls.iter().filter(|call| call[0] == "push").count();
        s.replies.push(PostedReply { url: url.into(), thread: thread.into(), body: body.into(), pushes });
        Ok(format!("reply-{}", s.replies.len()))
    }

    fn edit_pr_body(&self, _cwd: &str, url: &str, body: &str) -> Result<(), OrchestratorError> {
        self.state().pr_edits.push(PrEdit::Body { url: url.into(), body: body.into() });
        Ok(())
    }

    fn mark_pr_ready(&self, _cwd: &str, url: &str) -> Result<(), OrchestratorError> {
        self.state().pr_edits.push(PrEdit::Ready { url: url.into() });
        Ok(())
    }

    fn run_states(&self, cwd: &str) -> Result<Vec<SavedRun>, OrchestratorError> {
        self.runs(cwd, None)
    }

    /// The real host's records when FakeState::processes is set; else the run directories' metrics.json in `files`,
    /// with the archive's, as the real host gives them.
    fn run_metrics(&self, cwd: &str) -> Result<Vec<Value>, OrchestratorError> {
        let real = self.state().processes.clone();
        if let Some(real) = real {
            return real.run_metrics(cwd);
        }
        let live = memory_runs::live_metrics(&self.state().files, cwd)?;
        super::saved_runs::with_archived_metrics(self, cwd, live)
    }

    /// The real host's deletion when FakeState::processes is set; else drops the files under the run directory from
    /// `files`, or fails for one of undeletable_run_dirs.
    fn remove_run_dir(&self, cwd: &str, run_id: &str) -> Result<(), OrchestratorError> {
        let real = self.state().processes.clone();
        if let Some(real) = real {
            return real.remove_run_dir(cwd, run_id);
        }
        crate::paths::plain_name(run_id)?;
        let dir = crate::state::run_dir(cwd, run_id);
        let mut s = self.state();
        if s.undeletable_run_dirs.contains(&dir) {
            return Err(OrchestratorError(format!("could not delete {dir}: rm: Permission denied")));
        }
        let under = format!("{dir}/");
        let gone: Vec<String> = s.files.keys().filter(|path| path.starts_with(&under)).map(String::from).collect();
        for path in gone {
            s.files.shift_remove(&path);
        }
        Ok(())
    }

    fn run_state(&self, cwd: &str, run_id: &str) -> Result<Option<SavedRun>, OrchestratorError> {
        Ok(self.runs(cwd, Some(run_id))?.into_iter().next())
    }

    /// The real host's when FakeState::processes is set; else none, as `files` names paths by UTF-8 text.
    fn run_dirs_not_utf8(&self, cwd: &str) -> Result<Vec<String>, OrchestratorError> {
        let real = self.state().processes.clone();
        match real {
            Some(real) => real.run_dirs_not_utf8(cwd),
            None => Ok(vec![]),
        }
    }

    /// The real host's listing when FakeState::processes is set; else the files of run_dir in `files`, as the real
    /// one lists them, by their `mtimes`, a file put straight into files at time 0.
    fn run_files(&self, run_dir: &str) -> Result<Vec<super::RunFile>, OrchestratorError> {
        let s = self.state();
        if let Some(real) = &s.processes {
            return real.run_files(run_dir);
        }
        Ok(memory_runs::run_files(&s.files, |path| s.mtimes.get(path).copied().unwrap_or(0), run_dir))
    }

    fn session_log(&self, name: &str, session: &str, lines: Option<u32>) -> Result<Option<Vec<u8>>, OrchestratorError> {
        let mut s = self.state();
        s.session_logs_read.push((name.to_string(), session.to_string()));
        if let Some(error) = &s.session_logs_error {
            return Err(OrchestratorError(error.clone()));
        }
        let log = s.session_logs.get(&(name.to_string(), session.to_string()));
        Ok(log.map(|log| {
            let kept: Vec<&str> = log.split_inclusive('\n').collect();
            let first = lines.map_or(0, |n| kept.len().saturating_sub(n as usize));
            kept[first..].concat().into_bytes()
        }))
    }
}

/// Whether args, a commit's arguments after its two messages, are `--trailer <trailer>` pairs.
fn trailer_args(args: &[&str]) -> bool {
    args.chunks(2).all(|pair| matches!(pair, ["--trailer", _]))
}

/// Whether a scripted failure happens now, given how many more are left (None: every one), counting this one off.
fn fails(left: &mut Option<u32>) -> bool {
    match left {
        Some(0) => false,
        Some(n) => {
            *n -= 1;
            true
        }
        None => true,
    }
}

/// Fails the test on a git command FakeState plays no arm for, so a flag changed in Host is not played as success.
fn unplayed(args: &[&str]) -> ! {
    panic!("FakeHost got an unplayed git command: {args:?}")
}

/// A command that exited with status 0, having printed stdout.
fn ok(stdout: &str) -> Completed {
    Completed::new(0, stdout, "")
}

/// A command that exited with status, printing nothing.
fn status(status: i32) -> Completed {
    Completed::new(status, "", "")
}

/// `git status` (GIT_STATUS_ARGS) of changed, each an untracked file.
fn porcelain(changed: &BTreeSet<String>) -> String {
    changed.iter().map(|p| format!("?? {p}\n")).collect()
}

#[cfg(test)]
mod tests;
