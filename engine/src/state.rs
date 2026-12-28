//! RunState: what a run has done so far, saved as state.json in its run directory.

use std::collections::{BTreeMap, BTreeSet};

use indexmap::IndexMap;

use crate::constants::{
    DEFAULT_HARNESS, DEFAULT_MAX_QUALITY_ROUNDS, DEFAULT_MAX_ROUNDS, DEFAULT_MAX_WATCH_FIXES, DEFAULT_TURN_TIMEOUT,
    LOCAL_REFS_PREFIX, RUNS_DIR, SUCCEEDED, WORKTREES_DIR,
};
use crate::error::OrchestratorError;
use crate::git_names::{is_branch_name, is_commit_id};
use crate::herdr::HerdrServer;
use crate::json::Object;
use crate::origin_urls::OriginUrls;
use crate::pipeline::{Pipeline, DONE, QUALITY};
use crate::prompts::{saved_prompts, Prompts};
use crate::timestamp::{epoch_seconds, iso_utc};
use crate::workflow_file::run_pipeline;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The directory that holds what the run whose id is run_id writes, its state.json among it, in the project whose
/// checkout is at cwd.
pub fn run_dir(cwd: &str, run_id: &str) -> String {
    format!("{cwd}/{RUNS_DIR}/{run_id}")
}

/// How summary.md and `show` word the pull request of a run that had nothing to publish (RunState::nothing_to_publish);
/// the desktop app's run view (ui/src/components/RunDetail.tsx) says the same in a sentence of its own.
pub const NOTHING_TO_PUBLISH: &str = "none: the run changed nothing git tracks, so there was nothing to publish";

/// How summary.md and `show` word the pull request of a run that ended with its branch pushed alone
/// (PushOnly::Pushed).
pub const BRANCH_PUSHED_ONLY: &str = "none: the branch was pushed without one, as resume --no-pr asked";

/// What RunState::change_description makes of the commits between a run's base and where its own work starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EarlierCommits {
    /// There are none, or nothing is known of them: they are in the change like any other.
    Unmarked,
    /// They were in the checkout when the run was first started: the text names them, and says not to ask for them to
    /// be taken out because the spec does not name them.
    Vouched,
    /// The run changed nothing git tracks, so nothing is published: the change starts after them.
    LeftOut,
}

/// How far a run is that ends with its branch pushed and no pull request (RunState::push_only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushOnly {
    /// resume --no-pr asked for it, and publish has not pushed the branch since.
    Asked,
    /// publish pushed the branch, so the change is safe on origin though the run's worktree may be gone.
    Pushed,
}

/// What a run has done so far, saved as state.json in its run directory.
///
/// state.json is one line of JSON, an object: "format", STATE_FORMAT, then these fields in this order, then the fields
/// of unknown. Every field that is not an Option must be there, but verdicts, which a state saved by an earlier release
/// lacks, nothing_to_publish, base_owed, watch_pr, answer_reviews, tree_by_hand and refs_by_id, saved only when true,
/// start_commit, head_before_turns, origin_urls, merged_base, published_commit, push_only, issue, watch and setup_owed,
/// saved only when set, and review_bots, open_questions, max_watch_fixes, watch_fixes and brought_over, saved only when
/// not at their defaults; a missing Option is None. The engine's own records are typed (AgentRecord, TurnRecord, Owner,
/// QualityRound, Blocked, Restored, ProofRun, SourceIssue), each keeping the keys it does not know, so a record a later
/// release wrote is written back as it was read, and one that does not read as its type makes the whole state
/// unreadable (from_saved). ci, a dropped Jenkins build, and workflow_definition, which crate::workflow_file reads,
/// stay JSON.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunState {
    pub run_id: String,
    pub task: String,
    /// The project's checkout, which holds the run directory (dir) and .octoflow-ai/.gitignore, by its absolute path: a
    /// state.json with any other text here does not read (absolute_path). Empty only in a state SavedRun::shown gives
    /// of an unreadable run, when the checkout is not known.
    #[serde(deserialize_with = "absolute_path")]
    pub cwd: String,
    /// The backend the run's agents run in; saved only for an ACP run, which it makes one of ACP_STATE_FORMAT.
    #[serde(default, skip_serializing_if = "Backend::is_herdr")]
    pub backend: Backend,
    /// The herdr machine the agents run on; None for this one.
    pub machine: Option<String>,
    /// The herdr server of this machine the run's workspace and agents are in: the one the engine that started the run
    /// reached, saved with the run's first state before its workspace opens, which a resume from another server
    /// replaces once it opens a new workspace there (Agents::open). serve reaches the agents there, from whatever environment it runs in. None for a
    /// run on a machine, whose herdr serves it, and for one whose server could not be told
    /// (HerdrServer::of_environment): serve then reaches the server its own environment picks.
    pub herdr_server: Option<HerdrServer>,
    /// The current step's id, or quality, publish or done. main starts a run at its workflow's first step.
    pub phase: String,
    pub round: u32,
    pub workspace_id: String,
    /// The first role's pane, which the second role's pane is split from.
    pub root_pane: String,
    /// The commit the change is judged against: what the quality gate reads its settings from, and what the diff the
    /// reviewers read and the secret scans start at. Fixed before the first editing step (Workflow::goto); None before
    /// it, and in a project that is not a git repository. A resume that turns the quality gate on has it taken anew
    /// (base_owed), and a watch's fix rounds move it. start_commit may be later (Workflow::base_of_work_from).
    /// A full commit id, never empty: a state.json with any other text here does not read (optional_commit_id), so it
    /// can go to git as a revision as it is.
    #[serde(default, deserialize_with = "optional_commit_id")]
    pub base: Option<String>,
    /// True from a resume that turns the quality gate on for a run past round 0 (turn_quality_gate_on) until its
    /// Workflow has taken the base such a run has with the gate (Workflow::take_owed_base), which it does before any
    /// turn; base is the one it had without the gate till then. Saved only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub base_owed: bool,
    /// The commit the run's own work starts from: the one its branch was made at, or without a branch, HEAD when the
    /// first editing step began. It moves only when a resume takes a base it does not hold, to that
    /// (Workflow::take_owed_base), and is later than base in a gated run when the checkout held commits origin's base
    /// branch lacked, or for a run that is not to push, commits made since it was started. None before that, in a
    /// project that is not a git repository, and in a run saved before this field; read it through work_start. A full
    /// commit id, held to one as base is. Saved only when set.
    #[serde(default, deserialize_with = "optional_commit_id", skip_serializing_if = "Option::is_none")]
    pub start_commit: Option<String>,
    /// The commit HEAD was at, in the work dir, when the run was first started, or that its worktree was made at, when
    /// a resume in round 0 made that anew: the commits it holds are not the run's (RunView::earlier_commits), and one
    /// made since is not told from the run's, whoever made it. The base of a gated run that is not to push
    /// (Workflow::base_where_started). A start that a check refuses before this is taken (check_before_interview) does
    /// not count. None in a project that is not a git repository, and in a run whose first turn an engine without this
    /// field started. A full commit id, held to one as base is. Saved only when set.
    #[serde(default, deserialize_with = "optional_commit_id", skip_serializing_if = "Option::is_none")]
    pub head_before_turns: Option<String>,
    /// Origin's URLs in the project's checkout, by which the run reaches origin and no others (Workflow::hold_origin):
    /// those of its last start before it launched any agent. None for a run with neither pull_request nor a worktree,
    /// which reaches none, and until a resume takes those of its own time in a run saved before this field.
    /// Saved only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_urls: Option<OriginUrls>,
    /// The branch of origin's that the run starts from and its pull request targets, recorded before the first turn;
    /// None before that, and for a run that opens no pull request and has no worktree. A name git takes for a branch,
    /// never empty: a state.json with any other text here does not read (optional_branch_name), so it can go to git
    /// as an argument as it is.
    #[serde(default, deserialize_with = "optional_branch_name")]
    pub base_branch: Option<String>,
    /// The commit of origin's base branch that publish last merged into the run's branch, once that merge commit is
    /// made (Workflow::publish, Host::merge_upstream); None while publish has merged nothing in, as when the base had
    /// not moved, and for every run saved before this field. What the desktop app's Changes tab compares the run's
    /// change with, so that the base's own changes are not taken for the run's (crate::serve::changes). A full
    /// commit id, held to one as base is. Saved only when set.
    #[serde(default, deserialize_with = "optional_commit_id", skip_serializing_if = "Option::is_none")]
    pub merged_base: Option<String>,
    /// The commit publish pushed as the run's branch, which the pull request it then opened had as its head: by it a
    /// publish resumed before that was open tells what was taken off origin's branch since, and the watch, as by the
    /// heads of its fix rounds (WatchFix::pull_request_heads), that origin's branch was rewritten. None until that
    /// push, for a run that found nothing to publish, and for every run published before this field. A full commit id,
    /// held to one as base is. Saved only when set.
    #[serde(default, deserialize_with = "optional_commit_id", skip_serializing_if = "Option::is_none")]
    pub published_commit: Option<String>,
    /// The run's own branch, saved just before the run makes it, so that a branch of its name which is not saved here
    /// is not the run's (Workflow::switch_to_branch); None before that, and again once publish deleted it for a run
    /// with nothing to publish, which it does unless crate::run_branch::branch_fate keeps it. A name
    /// git takes for a branch, held to one as base_branch is.
    #[serde(default, deserialize_with = "optional_branch_name")]
    pub branch: Option<String>,
    pub pr_url: Option<String>,
    /// True once publish found that the run changed nothing git tracks, its working tree and HEAD as they were at
    /// work_start, and so opened no pull request though the run succeeded (Workflow::publish); summary.md and `show`
    /// word it as NOTHING_TO_PUBLISH. Saved only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nothing_to_publish: bool,
    /// Set once resume --no-pr had the run end with its branch pushed and no pull request, and kept by later resumes;
    /// None for a run that opens one. Only a run with pull_request has it: run --no-pr pushes nothing. Saved only when
    /// set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub push_only: Option<PushOnly>,
    /// The GitHub issue the run's task was taken from (`run --issue`); None for a run given its task or spec. Saved
    /// only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<SourceIssue>,
    /// Whether the run, once its pull request is open, watches it until it is merged and its merge commit's checks
    /// pass (Workflow::watch), as --watch-pr or the workflow's watch_pr asks (cli::start::watches_pr). Only a run that
    /// opens_pull_request has it. Saved only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub watch_pr: bool,
    /// Whether the watch also answers the pull request's unresolved review threads by its writers, in review rounds
    /// (FixCause::Review), as --answer-reviews or the workflow's answer_reviews asks (cli::start::answers_reviews).
    /// Only a run with watch_pr has it. Saved only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub answer_reviews: bool,
    /// The logins of the bot accounts whose comment opening a review thread the watch answers as it answers a
    /// writer's, without asking their permission (ReviewComment::heeded), as --review-bot or else the workflow's
    /// review_bots gives them; each as given, with or without a trailing "[bot]". Kept while answer_reviews is off, for
    /// a resume that turns it on. Empty heeds no bot. Saved only when not empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_bots: Vec<String>,
    /// Where the watch last found the pull request on its way: None before its first poll found it so, once it ended
    /// done, and outside phase watch. A watch that failed keeps the stage it last saw. Saved only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch: Option<WatchStage>,
    /// How many of the pull request's unresolved review threads hold a question the run asked that no writer has
    /// answered yet (WatchFix::questions), as the last look that read the threads found them: watch_words says the run
    /// waits on the human's answer in them in place of an open pull request's plain stage. 0 for a run that does not
    /// answer reviews and once a look finds the pull request merged; kept, as watch is, when the watch fails or a
    /// resume stops it (TODO.md). Saved only when not 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub open_questions: u32,
    /// How many fix rounds the watch may take (--max-watch-fixes), review rounds among them: a failing check, a
    /// conflict or a review thread to answer it finds once that many have ended fails the run. Saved only when not DEFAULT_MAX_WATCH_FIXES, which a state without it reads as.
    #[serde(default = "default_max_watch_fixes", skip_serializing_if = "is_default_max_watch_fixes")]
    pub max_watch_fixes: u32,
    /// The watch's fix rounds, in order, the kth one's files watch-fix-<k>*; the last one under way while its ended
    /// is None. Saved only when not empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub watch_fixes: Vec<WatchFix>,
    /// The run's verdict: CHANGES_REQUESTED from a verdict step's request for changes on, APPROVE once the last
    /// verdict step approved a round (Workflow::take_turn); so while a round is between verdict steps it is still the
    /// verdict of the round before. Every earlier verdict step approved that round too, except in round max_rounds,
    /// where a rejection goes on to a later human-paced step (Workflow::after_rejection). For a workflow without a
    /// verdict step, FINISHED or QUALITY_GATE_FAILED once its last step is done. None before either.
    pub verdict: Option<String>,
    /// Each verdict a verdict step gave, in the order given, a round's in the order of its verdict steps. Empty for a
    /// run saved by a release before there were these records, whose one verdict step's last verdict is verdict.
    #[serde(default)]
    pub verdicts: Vec<StepVerdict>,
    /// The files that conflicted with the base branch when the pull request was opened, as a draft; empty again once
    /// refresh found the pull request merging cleanly, merged or closed (refresh_conflict). Not empty only with a
    /// base_branch, the one publish merged to find them.
    pub conflicts: Vec<String>,
    /// The pull request, by URL, that refresh run by hand found open and merging cleanly, merged or closed when it
    /// emptied conflicts, and that no drain has taken up since: its spec, held back by the conflict, may go to review
    /// or be settled by the pull request's state, though conflicts no longer shows why it was held
    /// (crate::cli::drain::forget_cleared). None for a run whose conflicts no such refresh
    /// cleared, whose clearing a drain has taken up, or that a release before this field saved.
    pub conflict_cleared: Option<String>,
    pub error: Option<String>,
    /// Per role that has started an agent, its last one, in the order the roles first started theirs.
    pub agents: IndexMap<String, AgentRecord>,
    /// The last round the verdict steps' loops may take (RunSettings::max_rounds): the --max-rounds the run started
    /// or last resumed with, raised by one for each request for changes a human-paced verdict step gave in the last
    /// round, so it can be above the flag given. A resume's --max-rounds below the round the run is in is refused.
    pub max_rounds: u32,
    /// Seconds a turn may take; 0 for no limit (RunView::turn_timeout).
    pub turn_timeout: u64,
    /// As --permission-mode names it; each harness's agent gets its own equivalent (permission_args).
    pub permission_mode: Option<String>,
    pub models: IndexMap<String, String>,
    /// Per role: the harness its next agent starts in, which may differ from the one its agent runs in (harness).
    /// A role missing here runs in DEFAULT_HARNESS. Saved as "agent_kinds", the name earlier releases gave it.
    #[serde(rename = "agent_kinds")]
    pub next_harnesses: IndexMap<String, String>,
    /// Whether the run works on a branch of its own and ends by publishing it: in a pull request, or with push_only in
    /// the pushed branch alone. False for a run started with --no-pr.
    pub pull_request: bool,
    /// Basename of the handoff file whose prompt was delivered, so a resume does not prompt for it again.
    pub prompted: Option<String>,
    /// Basenames of the verdict files and review rounds' reports whose one retry was used, a report asked for again as
    /// the pull request lacked what it reported (Workflow::asks_again) among them, and the one whose retry turn is
    /// under way, so a resume neither grants a second retry nor sends the step's own prompt in place of the retry
    /// prompt.
    pub retried: Vec<String>,
    pub retrying: Option<String>,
    /// The orchestrator process driving the run; None while none does.
    pub owner: Option<Owner>,
    pub heartbeat_at: Option<String>,
    /// Whether the local gate judges the run's change, or did until resume turned it off; saved as the keys
    /// quality_job and quality_gate_disabled (SavedGate).
    #[serde(flatten)]
    pub quality_gate: QualityGate,
    pub max_quality_rounds: u32,
    /// The quality round the round is in: 0 until the Builder's first report, then q from quality round q on. A
    /// quality-fix turn that ends after resume --no-quality-gate leaves it one past the last quality round, which
    /// never runs.
    pub quality_round: u32,
    /// The octoflow-gate release, as a ci/gate.pin `<version> <sha256>` line, that judges the run's snapshots while
    /// its base has no ci/gate.pin: the crate::local_gate::BUILT_IN_PIN of the engine that started the run's first
    /// quality round, saved before that round's gate starts, so that an engine with another built-in pin, resuming
    /// the run, judges its later rounds by the same release. Saved for a run whose base has ci/gate.pin too, which
    /// never reads it (that pin judges), as whether the base has one is read only as the gate starts. None before the
    /// first quality round, and in a state.json saved by an engine that did not keep it, whose run takes the resuming
    /// engine's at its next quality round.
    pub built_in_gate_pin: Option<String>,
    /// Empty but in a state.json a release before 0.72.0 saved, which kept a Jenkins quality build in flight here; a
    /// resume drops it (cli::start::resumed_state). Still written, as those releases read no state.json without it.
    pub ci: Object,
    /// The name of the run's workflow.
    pub workflow: String,
    /// The workflow_definition of the run's workflow, built in or not, so that a resume runs the steps the run was
    /// started with, whatever the workflow's file or the resuming engine's built-in of its name says now. None only in
    /// a state.json saved by an engine that saved no definition for a built-in workflow, which resumes on the resuming
    /// engine's built-in of its name (crate::workflow_file::run_pipeline) and saves that from then on.
    pub workflow_definition: Option<Value>,
    /// Prompts::overrides of the prompts the run started with (load_prompts), so a resume does not depend on the
    /// prompt files either; empty for the built-in texts.
    pub prompt_overrides: IndexMap<String, String>,
    /// What prune did with branch once the pull request was done: "deleted", or "kept: <why>". Written by
    /// prune_branches, never by the run itself.
    pub branch_cleanup: Option<String>,
    /// A run --worktree run's own git worktree, by its absolute path, from the run's start on: round 0 creates it
    /// there. None for a run in the project's checkout, cwd. cwd stays the project, where the run directory is. Never
    /// empty: a state.json with text here that is no absolute path does not read (optional_absolute_path), so it can go
    /// to git as an argument as it is.
    #[serde(default, deserialize_with = "optional_absolute_path")]
    pub worktree: Option<String>,
    /// The base commit whose .worktreeinclude and octoflow.toml say what setup (crate::worktree_include,
    /// crate::project_file) has yet to finish in worktree, if only the look at what an earlier base's setup left
    /// there: from before the engine makes a tree there, or moves it to that commit, until all of it succeeded, so
    /// that a resume runs it again. One left by a fix round's tree that is gone says nothing: the next tree's replaces
    /// it. None for a tree that is set up or needs no setup, and in a state saved before there were setups. A full
    /// commit id, held to one as base is. Saved only when set.
    #[serde(default, deserialize_with = "optional_commit_id", skip_serializing_if = "Option::is_none")]
    pub setup_owed: Option<String>,
    /// True from a refusal that told the human to make the run's worktree themselves (Refusal::tree_by_hand) until the
    /// run has taken that tree up (Workflow::take_up_tree_by_hand) or made one itself: a tree there is owed its setup
    /// though setup_owed does not say so yet. Saved only when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tree_by_hand: bool,
    /// What the human had put in a worktree they made before its setup first ran, which setup_owed's setup therefore
    /// leaves alone: the changes git would commit, as git status words their paths, and the files .worktreeinclude
    /// lists. Kept until that setup succeeded, as a later try could not tell them from what an earlier one left. Saved
    /// only when not empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought_over: Vec<String>,
    /// What close did, one line such as "workspace closed; worktree deleted; branch deleted". Written by close_run,
    /// never by the run itself; a closed run is not resumed.
    pub closed: Option<String>,
    /// One record per handoff file, in the order the turns started (Workflow::turn_record). A turn's record opens
    /// when its prompt is delivered, or a quality analysis starts, and closes when its file is found.
    pub turns: Turns,
    /// One record per quality round judged, in order.
    pub quality_rounds: Vec<QualityRound>,
    /// The BLOCKED report the current turn waits on the human for; None otherwise.
    pub blocked: Option<Blocked>,
    /// Per locking step (Step::locks), by id: the paths its last turn locked, as Host::lock gives them. Their locked
    /// versions are in the commit at lock_ref(step id).
    pub locked: IndexMap<String, Vec<String>>,
    /// Whether the run's local refs are named by its whole id, which no other run of the project has, as every run's
    /// are since this field; false for one that an earlier release started, whose refs are named by its key
    /// (RunState::refs_prefix). Settled at the run's start, as the refs it made stay under their names. Saved only
    /// when true.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub refs_by_id: bool,
    /// One record per editing turn that changed locked files, in the order of the turns. The files were restored once
    /// the record was saved.
    pub restored: Vec<Restored>,
    /// One record per run of a proof the proof step (Pipeline::proof_step) wrote with a review that requested
    /// changes, in the order they ran. A proof first runs in the round that wrote it (Workflow::judge_proofs), then
    /// again in every later round until it does not fail or its file is gone (Workflow::rerun_proofs,
    /// Workflow::carried_proofs).
    pub proofs: Vec<ProofRun>,
    /// The fields of a state.json that this engine does not know, as they were read, in their order, so that a state
    /// a later release of the same format wrote keeps them through a save. to_json writes them, never over a field of
    /// the state's own.
    #[serde(skip)]
    pub unknown: Object,
}

/// The GitHub issue a run's task was taken from (RunState::issue), as it was when the run started. Saved with these
/// fields in this order, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceIssue {
    pub number: u64,
    /// Its page, https://HOST/OWNER/REPO/issues/N.
    pub url: String,
    /// Its repository's default branch: only a pull request into it closes the issue on merge (Issue::default_branch).
    pub default_branch: String,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// Where a watched pull request is on its way to merged and built (RunState::watch).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchStage {
    /// Open, with a check of its head still running.
    ChecksPending,
    /// Open, its checks passed, and not merged yet: a human's to merge.
    AwaitingMerge,
    /// Merged, with a check of its merge commit still running, or none reported yet.
    MergeBuilding,
    /// Open, and the Builder fixing a failing check or a conflict, or answering review threads, in the last of
    /// RunState::watch_fixes.
    Fixing,
}

impl WatchStage {
    /// The stage as `list`, `show` and the run's log word it.
    pub fn words(self) -> &'static str {
        match self {
            WatchStage::ChecksPending => "checks pending",
            WatchStage::AwaitingMerge => "waiting for the merge",
            WatchStage::MergeBuilding => "merge commit building",
            WatchStage::Fixing => "fixing",
        }
    }
}

/// One fix round of the watch (RunState::watch_fixes), as Workflow::watch records it when the round starts. Saved with
/// these fields in this order, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchFix {
    /// The pull request's head commit, whose failing checks, conflict or review threads the round answers. A full
    /// commit id, held to one as RunState::base is.
    #[serde(deserialize_with = "fix_round_head")]
    pub head: String,
    /// The failing checks, the conflict or the review threads head showed.
    pub cause: FixCause,
    /// The run's quality_round when the round started: the round's own quality rounds, with the gate, are the ones
    /// after it.
    pub quality_round_before: u32,
    /// How the round ended; None while it is under way.
    pub ended: Option<FixEnd>,
    /// For a review round, the pull request's head once the round's push went through, or head when it had nothing to
    /// push: from then on the round only posts its replies, and a look finding the pull request at either commit
    /// lets it go on. None before that, and for every other round. A full commit id, held to one as head is. Saved only
    /// when set.
    #[serde(default, deserialize_with = "fix_round_push", skip_serializing_if = "Option::is_none")]
    pub pushed: Option<String>,
    /// For a review round, the reply it posted to each thread: the thread's GraphQL node id -> the reply comment's,
    /// each entered as soon as gh says it was posted, so that no reply is posted twice. A reply answers the comments
    /// of its thread up to the one asked names. Saved only when not empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub replies: BTreeMap<String, String>,
    /// For a review round, the newest comment of each thread its threads file gave the Builder: the thread's GraphQL
    /// node id -> that comment's, entered when the file is written. A writer's comment after it and before the round's
    /// reply was not seen, so the thread waits for an answer again. Saved only when not empty.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asked: BTreeMap<String, String>,
    /// For a review round, how many times gh failed to post one of its replies; at MAX_REPLY_TRIES the round ends with
    /// the rest unposted. Saved only when not 0.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub reply_failures: u32,
    /// For a review round, the threads, by GraphQL node id, whose posted reply (replies) asks the reviewer a question
    /// (answered `question`), entered with the reply. Saved only when not empty.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub questions: BTreeSet<String>,
    /// The commits off the run's branch that an error of the round told the human how to take over, until the resume
    /// that finds whether they did (Workflow::settle_left_out). Saved only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left_out: Option<LeftOut>,
    /// The commits made in the round's worktree before the round that the run's branch did not have as it began, by
    /// full id: the round did not make them. Every other one made there counts as the round's, so all do in a round of
    /// a release that did not save this, which reads as none. None, saved as null, until the round began, its worktree
    /// ready for the first turn (Workflow::begin_fix_round). Saved only when None or not empty.
    #[serde(
        default = "none_made_before",
        deserialize_with = "commits_made_before",
        skip_serializing_if = "is_none_made_before"
    )]
    pub made_before: Option<BTreeSet<String>>,
    /// The commits, by full id, that errors told the human how to take over and that they took over: each the last one
    /// of a branch or a detached HEAD in the round's worktree, or of the run's branch before it was gone; and what such
    /// an error left unnamed (LeftOut::unnamed). They do not stop the round, nor does what they hold, but where a
    /// checkout or a rebase left the run's branch with what was taken over and it is gone. Once the human leaves a
    /// commit out, those of the stops before that one go to went_without, with what they hold. A release that did not
    /// save made_before has those from before the round here too. Saved only when not empty.
    #[serde(default, deserialize_with = "commits_off_branch", skip_serializing_if = "BTreeSet::is_empty")]
    pub known_off_branch: BTreeSet<String>,
    /// The commits the round made off the run's branch, or had on it before it was gone, by full id, that the human was
    /// told of when they left at least one of them out, or that the error left unnamed then: all of those, also one
    /// they took over then or before (TODO.md, "A commit taken over with a conflict resolved can be asked for again").
    /// They do not stop the round by themselves, but those the run's branch lacks are asked for again with a commit
    /// made on top of them, or where a checkout or a rebase left the run's branch with them and it is gone
    /// (Workflow::left_off). Saved only when not empty.
    #[serde(default, deserialize_with = "commits_off_branch", skip_serializing_if = "BTreeSet::is_empty")]
    pub went_without: BTreeSet<String>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

impl WatchFix {
    /// The commits the pull request had as its head by this round: the one it answers, and what it pushed.
    pub fn pull_request_heads(&self) -> impl Iterator<Item = &str> {
        let pushed_at_end = match &self.ended {
            Some(FixEnd::Pushed(commit)) => Some(commit),
            _ => None,
        };
        [Some(&self.head), self.pushed.as_ref(), pushed_at_end].into_iter().flatten().map(String::as_str)
    }
}

/// What a fix round told the human it left off the run's branch (WatchFix::left_out).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeftOut {
    /// The commits that errors named since the last resume that settled them, by full id: the last one on each other
    /// branch, or on none, and those the run's was left at, where it was gone; but not those that the error left
    /// unnamed. One that one error named and another left unnamed is here and in unnamed.
    #[serde(deserialize_with = "commits_off_branch")]
    pub commits: BTreeSet<String>,
    /// Of the commits the run's branch then lacked, those the round made in its worktree, or had on the run's branch
    /// when that went, by full id. The others that these places have are of what the round started a branch from, such
    /// as a newer base, from before the round, or settled before.
    #[serde(deserialize_with = "commits_off_branch")]
    pub made: BTreeSet<String>,
    /// Each such place that an error left unnamed -> the works by which it was: each commit made in the round's
    /// worktree, also before the round, that it has and another place, named or itself here, lacks, or what that commit
    /// was amended to, where that stands for it (Workflow::stands_for); whichever has its work in the files of the
    /// other place. Empty where that has all of those commits themselves. By full id. Saved only when not empty.
    #[serde(default, deserialize_with = "commits_unnamed", skip_serializing_if = "BTreeMap::is_empty")]
    pub unnamed: BTreeMap<String, BTreeSet<String>>,
    /// Each commit made in the round's worktree whose author, date and subject another commit has too that makes
    /// another change, or that git does not compare with it (a merge, or one beneath the other), by full id: a
    /// cherry-pick with a conflict resolved, which is known by these three, does not tell which of them it is of. The
    /// other one is another commit made there, or any that git had, by a ref or a log of any worktree, as an error was
    /// raised; at an error after the first since a resume settled one, none that the run's branch has or had, where the
    /// human's own picks are. All that were made there where git could not list what it had. Saved only when not empty.
    #[serde(default, deserialize_with = "commits_off_branch", skip_serializing_if = "BTreeSet::is_empty")]
    pub alike: BTreeSet<String>,
    /// The commit the run's branch was at when the human was first told, by full id: what it has beyond that came
    /// since.
    #[serde(deserialize_with = "branch_told_at")]
    pub branch_at: String,
}

/// How a fix round ended (WatchFix::ended). Saved as {"pushed": "<commit>"}, "changed_nothing", "answered" or
/// "dropped".
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixEnd {
    /// It pushed this commit, full id, held to one as WatchFix::head is, on top of head.
    Pushed(#[serde(deserialize_with = "fix_round_pushed_at_end")] String),
    /// Its turns changed nothing, so head still fails as it did.
    ChangedNothing,
    /// A review round whose turns changed nothing, as every thread was declined or asked about: it posted its replies
    /// and pushed nothing, which is no failure. It answered no check or conflict of head.
    Answered,
    /// It answered nothing: GitHub listed no failed check of head any more when it asked, or a resume gave it up as
    /// the pull request was no longer open at head. A later failure of head starts a round of its own.
    Dropped,
}

/// What a fix round of the watch answers (WatchFix::cause). Saved as {"checks": [...]}, {"conflict": [...]} or
/// {"review": [...]}.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FixCause {
    /// The head's checks that failed, by name.
    Checks(Vec<String>),
    /// A conflict with the base branch, in these files, sorted; empty where they could not be told.
    Conflict(Vec<String>),
    /// Review threads to answer (crate::host::ReviewThread), by GraphQL node id, in the order GitHub lists them; the
    /// round's files number them from 1 in this order.
    Review(Vec<String>),
}

impl FixCause {
    /// The cause as the run's log and errors word it: "failing check build", "failing checks build, test", "a conflict
    /// with the base in a.rs", "a conflict with the base", "1 review thread" or "3 review threads".
    pub fn words(&self) -> String {
        match self {
            FixCause::Checks(names) if names.len() == 1 => format!("failing check {}", names[0]),
            FixCause::Checks(names) => format!("failing checks {}", names.join(", ")),
            FixCause::Conflict(files) if files.is_empty() => "a conflict with the base".to_string(),
            FixCause::Conflict(files) => format!("a conflict with the base in {}", files.join(", ")),
            FixCause::Review(threads) => review_threads_words(threads.len()),
        }
    }
}

/// n review threads as the run's words count them: "1 review thread", "3 review threads".
pub fn review_threads_words(n: usize) -> String {
    match n {
        1 => "1 review thread".to_string(),
        n => format!("{n} review threads"),
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// How many times gh may fail to post a review round's replies, one look apart, before the round ends with them
/// unposted (WatchFix::reply_failures): a post GitHub refuses every time, to a thread deleted or locked since, would
/// otherwise hold the watch in the round for as long as the pull request is open.
pub const MAX_REPLY_TRIES: u32 = 10;

fn default_max_watch_fixes() -> u32 {
    DEFAULT_MAX_WATCH_FIXES
}

fn is_default_max_watch_fixes(n: &u32) -> bool {
    *n == DEFAULT_MAX_WATCH_FIXES
}

/// One verdict a verdict step gave (RunState::verdicts).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepVerdict {
    /// The round it judged.
    pub round: u32,
    /// The verdict step's id.
    pub step: String,
    /// APPROVE or CHANGES_REQUESTED, as its file's VERDICT line says.
    pub verdict: String,
}

/// A role's agent as the run started it (RunState::agents). Saved as {"name", "pane", "kind"}, "session" once known,
/// "unprompted" until the agent takes its first prompt, "past_startup" while that holds and the agent is past its
/// startup, "unoffered_model" while that is set, "model" once the agent was started, then the fields this engine does
/// not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRecord {
    /// The agent's herdr name, `<role>-<key>`.
    pub name: String,
    /// The herdr pane it runs in; empty once the run's workspace was found gone, until the role's next agent starts.
    pub pane: String,
    /// The harness it runs in, never empty; one of HARNESS_NAMES when this engine started it, though a run may hold a
    /// harness this engine no longer runs, which Workflow::next_harness refuses once the role's agent restarts.
    #[serde(rename = "kind", deserialize_with = "harness_name")]
    pub harness: String,
    /// The harness's session id, as herdr reports it; None until it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// How the agent started, while it has not yet taken a prompt from the run; None once it has. A resume that finds
    /// it alive with this set finishes its start and prompts it as that start would have. A record saved by an engine
    /// that did not keep it reads as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unprompted: Option<AgentStart>,
    /// True when the agent, still unprompted, is known to be past its startup: a file of its role was found written,
    /// as by a human working with it in its pane. Such an agent has a conversation a relaunch would lose, and a
    /// question it is blocked on is not a startup dialog. Always false once unprompted is None; saved only when true,
    /// so a record saved by an engine that did not keep it reads as false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub past_startup: bool,
    /// The model the agent asked its harness for (model) when its session did not offer it, and the model the agent
    /// runs on instead; None when it runs on the one it asked for, or it asked for none. A relaunch into the agent's
    /// session that asks the same model and does not say which it runs on keeps it (Workflow::start). Saved only when
    /// set, so a record saved by an engine that did not keep it reads as None.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unoffered_model: Option<UnofferedModel>,
    /// The role's model (RunState::models) when this agent was started, empty for none: the one it asked its harness
    /// for, which a resume that changes the role's model does not change for an agent still running. None for a record
    /// saved by an engine that did not keep it, or one not yet started (Workflow::start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// A model an agent was started on that its harness's session did not offer, so that it runs on another
/// (AgentRecord::unoffered_model, LaunchedModel::Unoffered).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnofferedModel {
    /// The model asked for, never empty.
    pub asked: String,
    /// The model the session runs on instead, as it named it; None when it named none.
    pub taken: Option<String>,
}

/// The model an agent ran on, and the one it was asked to run on when its harness's session did not offer that
/// (RunState::model_ran_on, and a TurnRecord's model and unoffered_model). Displays as summary.md, the pull request
/// and the Octoflow-Role trailer name it: "sonnet", "default" for none, "sonnet (opus not offered)", "default (o3 not
/// offered)".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelRanOn<'a> {
    /// The model it ran on; None for its harness's default, which is also what a session runs on that did not offer
    /// the model asked for and named no other.
    pub model: Option<&'a str>,
    /// The model asked for that its session did not offer; None when it ran on the one asked for, or none was asked.
    pub unoffered: Option<&'a str>,
}

impl std::fmt::Display for ModelRanOn<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.model.unwrap_or("default"))?;
        match self.unoffered {
            Some(asked) => write!(f, " ({asked} not offered)"),
            None => Ok(()),
        }
    }
}

/// How a role's agent came to run (AgentRecord::unprompted), which decides what its first prompt from the run is.
/// Saved in lowercase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStart {
    /// The role's first agent in this run.
    New,
    /// Relaunched into its saved agent session, after the one before exited.
    Resumed,
    /// Relaunched in a fresh session that has lost its earlier turns.
    Restarted,
}

/// The record of one handoff file's turn (RunState::turns), as Workflow::turn_record opens it and end_turn closes it.
/// Saved with every field, None as null (but waited_seconds, outside_wait_seconds and waiting_on, saved only when
/// known), in this order, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TurnRecord {
    /// The phase the turn was in: its step's id, or QUALITY for a quality analysis.
    pub step: String,
    /// The role whose turn it was; QUALITY for a quality analysis.
    pub role: String,
    /// The run's review round (RunState::round) when the turn started.
    pub round: u32,
    /// The quality round the turn answered or judged; 0 for a turn of a step the gate does not judge.
    pub quality_round: u32,
    /// The handoff file's basename: the file the turn wrote, or the name it was moved to once rejected or blocked.
    pub file: String,
    /// The harness the turn's agent ran in, never empty; None for a quality analysis, which runs no agent.
    #[serde(rename = "agent", deserialize_with = "optional_harness_name")]
    pub harness: Option<String>,
    /// The model the turn's agent ran on (RunState::model_ran_on): the one it was started on, which a resume that
    /// changes the role's model does not change, or when its session did not offer that one (unoffered_model), the
    /// one the session named instead. None for the harness's default, for a session that named none, and for a
    /// quality analysis.
    #[serde(deserialize_with = "Option::deserialize")]
    pub model: Option<String>,
    /// The model the turn's agent asked its harness for when it was not offered it, and so ran on model instead;
    /// None when it ran on the one it asked for, and in a record saved by an engine that did not keep it.
    #[serde(default)]
    pub unoffered_model: Option<String>,
    /// The agent's session for the whole turn; None when that is not known, as for a turn that ended in another
    /// session than it started in.
    #[serde(deserialize_with = "Option::deserialize")]
    pub session: Option<String>,
    /// The tokens of the turn, as crate::summary::turn_tokens gives them, which count_tokens counts once the run is
    /// done; null until then, and always for a quality analysis.
    pub tokens: Value,
    /// Whether the human paced the turn as much as its agent: a human-paced step's, or a blocked turn's wait for the
    /// human's answer and the rewrite after it.
    pub human_paced: bool,
    /// When the turn started, as iso_utc writes it; None when not known, as for a file written while no orchestrator
    /// had prompted for it.
    #[serde(deserialize_with = "Option::deserialize")]
    pub started_at: Option<String>,
    /// When its file was written (its mtime, never before started_at); None while the turn is under way.
    #[serde(deserialize_with = "Option::deserialize")]
    pub ended_at: Option<String>,
    /// ended_at less started_at, in seconds; None while either is not known.
    #[serde(deserialize_with = "Option::deserialize")]
    pub seconds: Option<i64>,
    /// Of seconds, how many the turn's agent spent waiting for the human's answer to a permission it asked for, as an
    /// ACP run's journal records them (crate::acp::waited_seconds says how a wait is measured). None, and so absent
    /// from state.json and metrics.json, for a turn of a herdr run, which records no such waits; for a quality
    /// analysis; while either end is not known; where the role's journal could not be read (the run's log says so);
    /// and in a record saved by an engine that did not keep it. The one field saved only when known, so that a record
    /// without it is written back as it was read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waited_seconds: Option<i64>,
    /// Of seconds, how many the turn waited on something outside the run, its waits closed so far summed: what its
    /// role reported waiting on (its waiting file, crate::workflow::turn's waiting_path), and its agent's usage limit,
    /// from the poll that finds the agent stopped at it to the one that finds it at work again, the tries between
    /// included (Workflow::poll_limit). A reported wait counts from the second poll in a row that finds it, as the
    /// human is told of it (Workflow::poll_wait says why), to the one that finds it gone, the turn's end, or the pass
    /// that finds its session not going on, so a wait withdrawn while no orchestrator watched counts until the next
    /// one looks. None, and so absent from state.json and metrics.json, for a turn that had none, and in a record
    /// saved by an engine that did not keep it. Measured apart from waited_seconds, so a permission asked while such a
    /// wait stood counts in both.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outside_wait_seconds: Option<i64>,
    /// The wait on something outside the run that stands on the turn now, not yet in outside_wait_seconds; None, and
    /// so absent, while none stands, and always once the turn has ended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_on: Option<StandingWait>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

impl AgentRecord {
    /// The record of an agent as name, in pane, in harness: its session not yet known, and no mark of a prompt it is
    /// owed (unprompted, past_startup), which Workflow::start sets on the record of an agent it starts.
    pub fn new(name: &str, pane: &str, harness: &str) -> AgentRecord {
        let (name, pane, harness) = (name.into(), pane.into(), harness.into());
        AgentRecord {
            name,
            pane,
            harness,
            session: None,
            unprompted: None,
            past_startup: false,
            unoffered_model: None,
            model: None,
            unknown: Object::new(),
        }
    }
}

/// Reads a harness's name, refusing an empty one: the engine never writes it, and a reader would take it for no
/// harness (a quality analysis's) and skip the turn's tokens.
fn harness_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let name = String::deserialize(d)?;
    if name.is_empty() {
        return Err(serde::de::Error::custom("an empty harness name"));
    }
    Ok(name)
}

/// harness_name's, for a field that is null when no harness ran; the field must be present.
fn optional_harness_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    #[derive(Deserialize)]
    struct Name(#[serde(deserialize_with = "harness_name")] String);
    Ok(Option::<Name>::deserialize(d)?.map(|Name(n)| n))
}

/// text, a value a run saved, when valid takes it. Errors: otherwise, saying that text is not kind, such as "a full
/// commit id".
fn held_to<E: serde::de::Error>(text: String, valid: fn(&str) -> bool, kind: &str) -> Result<String, E> {
    if !valid(&text) {
        return Err(E::custom(format!("{text:?} is not {kind}")));
    }
    Ok(text)
}

/// Reads a text field held_to valid, or null for none.
fn optional_held_to<'de, D>(d: D, valid: fn(&str) -> bool, kind: &str) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Option::<String>::deserialize(d)?.map(|text| held_to(text, valid, kind)).transpose()
}

/// The kind of text a saved commit is held_to.
const COMMIT_ID: &str = "a full commit id";

/// Reads a commit a run saved, or null for none, refusing text that is not a full commit id: the commit goes to git as
/// a revision ahead of any `--`, where text such as `--output=<path>` would be an option.
fn optional_commit_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    optional_held_to(d, is_commit_id, COMMIT_ID)
}

/// Reads a commit of a fix round's that is never null, refused as optional_commit_id refuses one. The error names field:
/// from_saved's names only the state's own, watch_fixes.
fn fix_round_commit<'de, D: serde::Deserializer<'de>>(d: D, field: &str) -> Result<String, D::Error> {
    String::deserialize(d)
        .and_then(|commit| held_to(commit, is_commit_id, COMMIT_ID))
        .map_err(|e| serde::de::Error::custom(format!("{field}: {e}")))
}

/// Reads WatchFix::head (fix_round_commit).
fn fix_round_head<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    fix_round_commit(d, "head")
}

/// Reads WatchFix::pushed, null as None, refused and named as fix_round_commit does.
fn fix_round_push<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    optional_commit_id(d).map_err(|e| serde::de::Error::custom(format!("pushed: {e}")))
}

/// Reads the commit of FixEnd::Pushed (fix_round_commit).
fn fix_round_pushed_at_end<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    fix_round_commit(d, "ended: pushed")
}

/// Reads commits a fix round saved as off the run's branch, each refused as fix_round_head refuses one.
fn commits_off_branch<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeSet<String>, D::Error> {
    all_commit_ids(BTreeSet::deserialize(d)?)
}

/// Reads WatchFix::made_before, null as None, each commit refused as commits_off_branch refuses one.
fn commits_made_before<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<BTreeSet<String>>, D::Error> {
    Option::deserialize(d)?.map(all_commit_ids).transpose()
}

/// Reads LeftOut::unnamed, each commit refused as commits_off_branch refuses one.
fn commits_unnamed<'de, D: serde::Deserializer<'de>>(d: D) -> Result<BTreeMap<String, BTreeSet<String>>, D::Error> {
    let unnamed: BTreeMap<String, BTreeSet<String>> = BTreeMap::deserialize(d)?;
    all_commit_ids(unnamed.iter().flat_map(|(at, by)| [at].into_iter().chain(by)).cloned().collect())?;
    Ok(unnamed)
}

/// commits, unless one is no full commit id.
fn all_commit_ids<E: serde::de::Error>(commits: BTreeSet<String>) -> Result<BTreeSet<String>, E> {
    let held: Result<_, E> = commits.into_iter().map(|c| held_to(c, is_commit_id, COMMIT_ID)).collect();
    held.map_err(|e| E::custom(format!("commits off the branch: {e}")))
}

/// WatchFix::made_before of a round saved without it.
fn none_made_before() -> Option<BTreeSet<String>> {
    Some(BTreeSet::new())
}

/// Whether WatchFix::made_before reads the same when it is not saved.
fn is_none_made_before(commits: &Option<BTreeSet<String>>) -> bool {
    *commits == none_made_before()
}

/// Reads LeftOut::branch_at (fix_round_commit).
fn branch_told_at<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    fix_round_commit(d, "branch_at")
}

/// Reads a branch a run saved, or null for none, refusing text git takes for no branch's name: the branch goes to git
/// as an argument, where text such as `--upload-pack=<command>` would be an option.
fn optional_branch_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    optional_held_to(d, is_branch_name, "a git branch name")
}

/// The kind of text a saved directory is held_to.
const ABSOLUTE_PATH: &str = "an absolute path";

/// Whether path is absolute on the project's machine, a Unix one, wherever this engine runs.
fn is_absolute_path(path: &str) -> bool {
    path.starts_with('/')
}

/// Reads a directory a run saved, refusing text that is not an absolute path: the directory goes to git and to the
/// desktop app's opener as an argument, where text that starts with `-` would be an option, and any other relative path
/// would be taken from the directory the reading process happens to run in.
fn absolute_path<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    held_to(String::deserialize(d)?, is_absolute_path, ABSOLUTE_PATH)
}

/// absolute_path's, for a field that is null for none.
fn optional_absolute_path<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    optional_held_to(d, is_absolute_path, ABSOLUTE_PATH)
}

/// A turn's wait on something outside the run while it stands (TurnRecord::waiting_on).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StandingWait {
    /// What the turn waits on: as the first line of the role's waiting file names it, or its agent's usage limit, with
    /// when it resets or is tried again in the local time of the orchestrator's machine.
    pub on: String,
    /// When the wait was first found standing, as iso_utc writes it.
    pub since: String,
}

/// The orchestrator process driving a run (RunState::owner), its run owner (GLOSSARY.md). Saved as {"host", "pid",
/// "started_at", "pid_started"}, pid_started only when known, then the fields this engine does not know. What is done
/// with it, its wording included, is crate::workflow's owner module's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    /// The name of the machine it runs on (ThisMachine::name); names can collide.
    pub host: String,
    /// Its process id on host.
    pub pid: u32,
    /// When it took the run, as iso_utc writes it.
    pub started_at: String,
    /// When its process started, as crate::host::start_time tells it on host: what tells it from a later process
    /// that took its pid (Owner::still_runs). None when its start could not be told, and in an owner an older release
    /// recorded, which only its heartbeat can tell alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid_started: Option<String>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// What failed one quality round (RunState::quality_rounds), as Workflow::quality records it once the round is
/// judged. Saved with these fields in this order, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityRound {
    /// The run's review round it was in.
    pub round: u32,
    /// Its number within that round, from 1.
    pub quality_round: u32,
    /// The gate word its quality file's GATE line holds.
    pub gate: String,
    /// GateFailures::conditions of the round: as read_report reads them from its build's quality.json, or
    /// gate_failures from its quality file where there is none, with the orchestrator's checks' added.
    pub conditions: Vec<String>,
    /// GateFailures::fingerprints of the round, from the same source. Fingerprints, never the findings' text, so that
    /// state.json stays far smaller than the quality files, though a round records one fingerprint per failing
    /// finding, without their limit.
    pub fingerprints_by_check: IndexMap<String, Vec<String>>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// A BLOCKED report a turn waits on the human for (RunState::blocked). Saved as {"file", "question", "k"}, then the
/// fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    /// The basename of the handoff file whose turn blocked.
    pub file: String,
    /// The question the report asks, as its BLOCKED line words it.
    pub question: String,
    /// How many times the turn has blocked, from 1: the report was moved to its k-th blocked name
    /// (Workflow::blocked_path).
    pub k: u32,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// What one editing turn changed in other steps' locked files (RunState::restored). Saved as {"round", "file",
/// "paths"}, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    /// The round of the turn.
    pub round: u32,
    /// The basename of the diff of those changes, in the run directory.
    pub file: String,
    /// The paths the turn changed, relative to the repository's top level, by the id of the step that locked them, in
    /// the order of RunState::locked.
    pub paths: IndexMap<String, Vec<String>>,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// One run of a proof (RunState::proofs). Saved as {"round", "written", "file", "finding", "demonstrated", "said"},
/// "moved" only when true, then the fields this engine does not know.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProofRun {
    /// The round it ran in.
    pub round: u32,
    /// The round whose proof step wrote the proof; equal to round for the proof's first run.
    pub written: u32,
    /// The proof's basename in RunState::proofs_dir(written).
    pub file: String,
    /// The finding it is for, the first number in its name (crate::proofs::proof_finding); None, saved as null, for a
    /// name without one.
    #[serde(deserialize_with = "Option::deserialize")]
    pub finding: Option<u64>,
    /// Whether it failed against the change, which demonstrates its finding.
    pub demonstrated: bool,
    /// How it exited (crate::proofs::proof_outcome) and, a line each below that, the last PROOF_TAIL_LINES lines it
    /// printed; or why it did not run.
    pub said: String,
    /// True means its file was gone from its directory when a rerun came to it, which is taken as the Builder having
    /// moved it into the project (PROOFS_NOTE): it was not run, and is carried no further. Saved only when true, so
    /// that a release before v0.58.4, which did not know it, reads the record, taking it for an erroring proof; a
    /// record without it is false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub moved: bool,
    /// The fields of the record this engine does not know, as read, written after its own.
    #[serde(flatten)]
    pub unknown: Object,
}

/// The run's ledger of turns (RunState::turns): its records in the order the turns started, at most one under way
/// per handoff file. Read as a slice; records are added, moved, ended and dropped only through the ledger's
/// operations, so that a file never has two turns under way. Saved as the list of its records.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Turns(Vec<TurnRecord>);

impl Turns {
    /// The record of the turn under way that writes file, a handoff file's basename; None when there is none.
    pub fn under_way(&self, file: &str) -> Option<&TurnRecord> {
        self.0.iter().find(|t| t.file == file && t.under_way())
    }

    /// under_way's record, to change.
    pub fn under_way_mut(&mut self, file: &str) -> Option<&mut TurnRecord> {
        self.0.iter_mut().find(|t| t.file == file && t.under_way())
    }

    /// Add record as the latest turn, unless a turn writing its file is under way already, which goes on instead.
    pub fn open(&mut self, record: TurnRecord) {
        if self.under_way(&record.file).is_none() {
            self.0.push(record);
        }
    }

    /// Have the latest record of file, under way or not, name to instead: the file was moved aside to to (rejected,
    /// or blocked), and the record of the turn that wrote it goes with it. Nothing when file has no record.
    pub fn moved(&mut self, file: &str, to: &str) {
        if let Some(t) = self.0.iter_mut().rev().find(|t| t.file == file) {
            to.clone_into(&mut t.file);
        }
    }

    /// Give each record, in order, the next of tokens (TurnRecord::tokens); records past the last of tokens keep
    /// theirs.
    pub fn set_tokens(&mut self, tokens: impl IntoIterator<Item = Value>) {
        for (turn, tokens) in self.0.iter_mut().zip(tokens) {
            turn.tokens = tokens;
        }
    }

    /// Drop the records of step's turns still under way, as of an analysis no file will ever close.
    pub fn drop_under_way(&mut self, step: &str) {
        self.0.retain(|t| t.step != step || !t.under_way());
    }
}

impl From<Vec<TurnRecord>> for Turns {
    fn from(records: Vec<TurnRecord>) -> Turns {
        Turns(records)
    }
}

impl std::ops::Deref for Turns {
    type Target = [TurnRecord];

    fn deref(&self) -> &[TurnRecord] {
        &self.0
    }
}

impl TurnRecord {
    /// When the turn started, in seconds since the epoch; None when not known. Errors: started_at is not a time.
    pub fn start(&self) -> Result<Option<i64>, OrchestratorError> {
        let Some(at) = self.started_at.as_deref() else { return Ok(None) };
        epoch_seconds(at)
            .map(Some)
            .map_err(|e| OrchestratorError(format!("the turn that wrote {} started at no time: {e}", self.file)))
    }

    /// Have the turn wait on on, something outside the run (StandingWait::on), or on nothing for None: a new
    /// wait starts now, a rewritten one takes on and keeps its start, and a withdrawn one ends now (end_wait). now
    /// gives the time, in seconds since the epoch, and is asked only by a new or withdrawn wait. Asking again for the
    /// wait that stands changes nothing. Errors: now's, which leave the record as it was, or end_wait's.
    pub fn wait(
        &mut self,
        on: Option<&str>,
        now: impl FnOnce() -> Result<i64, OrchestratorError>,
    ) -> Result<(), OrchestratorError> {
        match (on, &mut self.waiting_on) {
            (Some(on), Some(standing)) => {
                on.clone_into(&mut standing.on);
                Ok(())
            }
            (Some(on), None) => {
                self.waiting_on = Some(StandingWait { on: on.to_string(), since: iso_utc(now()?) });
                Ok(())
            }
            (None, Some(_)) => self.end_wait(now()?),
            (None, None) => Ok(()),
        }
    }

    /// Close the turn at ended (seconds since the epoch, not before its start): its standing wait ends then, it
    /// lasted from its start, and waited, the agent's waits for permission answers (waited_seconds). session is the
    /// role's agent's session now; one that is not the turn's record leaves its session unknown. Errors: start's, or
    /// end_wait's; the record is then left as it was, but for a wait already ended.
    pub fn end(&mut self, ended: i64, session: Option<&str>, waited: Option<i64>) -> Result<(), OrchestratorError> {
        let started = self.start()?;
        self.end_wait(ended)?;
        if self.session.as_deref() != session {
            self.session = None;
        }
        self.ended_at = Some(iso_utc(ended));
        self.seconds = started.map(|started| ended - started);
        self.waited_seconds = waited;
        Ok(())
    }

    /// End the turn's standing wait at `at`, in seconds since the epoch, adding the seconds since it started (none
    /// for an `at` before then) to outside_wait_seconds; nothing while none stands. Errors: its start is not a time,
    /// which leaves the wait standing.
    fn end_wait(&mut self, at: i64) -> Result<(), OrchestratorError> {
        let Some(wait) = &self.waiting_on else {
            return Ok(());
        };
        let since = epoch_seconds(&wait.since).map_err(|e| {
            OrchestratorError(format!("the wait of the turn that writes {} started at no time: {e}", self.file))
        })?;
        let total = self.outside_wait_seconds.unwrap_or(0) + (at - since).max(0);
        (self.outside_wait_seconds, self.waiting_on) = (Some(total), None);
        Ok(())
    }

    /// Whether the turn is under way: its file has not been found written.
    pub fn under_way(&self) -> bool {
        self.ended_at.is_none()
    }

    /// The model the turn's agent ran on, as model and unoffered_model record it; an empty model, which an earlier
    /// engine saved for a role given an empty one, counts as none. Meaningless for a quality analysis (no harness).
    pub fn model_ran_on(&self) -> ModelRanOn<'_> {
        ModelRanOn {
            model: self.model.as_deref().filter(|m| !m.is_empty()),
            unoffered: self.unoffered_model.as_deref(),
        }
    }
}

/// Whether verdicts, a run's (RunState::verdicts), came from more than one verdict step: whether what the run
/// publishes and lists names each verdict by its step (verdict_line, run_outcome), rather than giving the run's one
/// verdict, as for a workflow with one verdict step or a run saved without the records.
pub fn judged_by_several(verdicts: &[StepVerdict]) -> bool {
    verdicts.iter().any(|v| v.step != verdicts[0].step)
}

/// Where a run's agents run (crate::agents): the backend that starts them and reaches them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// In herdr panes (crate::herdr): every run the CLI starts.
    #[default]
    Herdr,
    /// As child processes of the run's orchestrator, over the Agent Client Protocol (crate::acp).
    Acp,
}

impl Backend {
    /// Whether this is herdr, which state.json does not name.
    fn is_herdr(&self) -> bool {
        *self == Backend::Herdr
    }
}

/// The format of an ACP run's state.json (Backend::Acp), first written by 0.92.16: STATE_FORMAT's fields and
/// `"backend": "acp"`. A release that reads only STATE_FORMAT refuses it (format_problem), rather than resume its
/// agents in herdr.
pub const ACP_STATE_FORMAT: u64 = 3;

/// The format of state.json this engine reads and writes for a herdr run, which its "format" field holds. A state.json written by a
/// release before STATE_FORMAT_SINCE has no format, and is refused rather than read (RunState::from_saved): it was
/// written in an earlier format no release reads any more.
pub const STATE_FORMAT: u64 = 2;

/// The release that first wrote STATE_FORMAT.
pub const STATE_FORMAT_SINCE: &str = "0.54.0";

/// A run id's key: its random suffix, the part after its last `-` (all of it without one).
pub fn run_key(run_id: &str) -> &str {
    run_id.rsplit('-').next().unwrap_or(run_id)
}

/// Where a run of run_id that names its refs by its key (RunState::refs_by_id) keeps them, `refs/orchestrator/<key>/`:
/// two runs of one key share it.
pub fn refs_prefix(run_id: &str) -> String {
    format!("{LOCAL_REFS_PREFIX}{}/", run_key(run_id))
}

impl RunState {
    /// A new run's state: every field but these at its default.
    pub fn new(run_id: &str, task: &str, cwd: &str) -> RunState {
        RunState {
            run_id: run_id.to_string(),
            task: task.to_string(),
            cwd: cwd.to_string(),
            backend: Backend::Herdr,
            machine: None,
            herdr_server: None,
            phase: "spec".to_string(),
            round: 0,
            workspace_id: String::new(),
            root_pane: String::new(),
            base: None,
            base_owed: false,
            start_commit: None,
            head_before_turns: None,
            origin_urls: None,
            base_branch: None,
            merged_base: None,
            published_commit: None,
            branch: None,
            pr_url: None,
            nothing_to_publish: false,
            push_only: None,
            issue: None,
            watch_pr: false,
            answer_reviews: false,
            review_bots: Vec::new(),
            watch: None,
            open_questions: 0,
            max_watch_fixes: DEFAULT_MAX_WATCH_FIXES,
            watch_fixes: Vec::new(),
            verdict: None,
            verdicts: Vec::new(),
            conflicts: Vec::new(),
            conflict_cleared: None,
            error: None,
            agents: IndexMap::new(),
            max_rounds: DEFAULT_MAX_ROUNDS,
            turn_timeout: DEFAULT_TURN_TIMEOUT,
            permission_mode: None,
            models: IndexMap::new(),
            next_harnesses: IndexMap::new(),
            pull_request: false,
            prompted: None,
            retried: Vec::new(),
            retrying: None,
            owner: None,
            heartbeat_at: None,
            quality_gate: QualityGate::Never,
            max_quality_rounds: DEFAULT_MAX_QUALITY_ROUNDS,
            quality_round: 0,
            built_in_gate_pin: None,
            ci: Object::new(),
            workflow: "default".to_string(),
            workflow_definition: None,
            prompt_overrides: IndexMap::new(),
            branch_cleanup: None,
            worktree: None,
            setup_owed: None,
            tree_by_hand: false,
            brought_over: Vec::new(),
            closed: None,
            turns: Turns::default(),
            quality_rounds: Vec::new(),
            blocked: None,
            locked: IndexMap::new(),
            refs_by_id: false,
            restored: Vec::new(),
            proofs: Vec::new(),
            unknown: Object::new(),
        }
    }

    /// The state a state.json's text holds. Errors: the text is not a JSON object, and as from_saved.
    pub fn from_text(text: &str) -> Result<RunState, OrchestratorError> {
        match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(saved)) => RunState::from_saved(&saved),
            Ok(_) => Err(OrchestratorError("a run state is a JSON object".into())),
            Err(e) => Err(OrchestratorError(format!("a run state that is not JSON: {e}"))),
        }
    }

    /// The state a saved state.json object holds. Errors, naming the run: format_problem's, and a field missing or
    /// holding a value of another type than its own, naming the field when it is there.
    pub fn from_saved(saved: &Object) -> Result<RunState, OrchestratorError> {
        if let Some(problem) = format_problem(saved) {
            return Err(OrchestratorError(problem));
        }
        let run_id = saved.get("run_id").and_then(Value::as_str).unwrap_or("?");
        let mut fields = saved.clone();
        fields.shift_remove("format");
        // serde passes over the fields RunState does not have; unknown keeps them, in their order.
        let mut state: RunState = serde_json::from_value(Value::Object(fields.clone())).map_err(|e| {
            // serde_json's error gives no path, and "missing field `file`" fits several records.
            let field = Self::unreadable_field(saved).map_or(String::new(), |key| format!("{key}: "));
            OrchestratorError(format!("run state {run_id} is invalid: {field}{e}"))
        })?;
        let known = blank_fields();
        state.unknown = fields.into_iter().filter(|(k, _)| !known.contains_key(k)).collect();
        Ok(state)
    }

    /// The first of saved's fields that does not read as RunState's field of its name, put alone over new's
    /// defaults; None when each does, as when a field is missing.
    fn unreadable_field(saved: &Object) -> Option<&str> {
        let blank = blank_fields();
        saved.iter().filter(|(key, _)| key.as_str() != "format" && blank.contains_key(*key)).find_map(|(key, value)| {
            let mut fields = blank.clone();
            fields.insert(key.clone(), value.clone());
            serde_json::from_value::<RunState>(Value::Object(fields)).is_err().then_some(key.as_str())
        })
    }

    /// The state of a saved state.json object that from_saved refuses, as far as it reads: each of its fields that
    /// reads as RunState's field of that name, every other field at new's defaults, cwd empty, and the fields RunState
    /// does not have in unknown. For showing a run of another format (SavedRun::shown), never for acting on it.
    fn from_readable_fields(saved: &Object) -> RunState {
        let mut fields = blank_fields();
        let known: std::collections::HashSet<String> = fields.keys().cloned().collect();
        fields.shift_remove("format");
        let reads = |fields: &Object| serde_json::from_value::<RunState>(Value::Object(fields.clone())).is_ok();
        // One field at a time, so a field that does not read leaves the others.
        for (key, value) in saved {
            if let Some(default) = fields.insert(key.clone(), value.clone()) {
                if !reads(&fields) {
                    fields.insert(key.clone(), default);
                }
            } else {
                fields.shift_remove(key);
            }
        }
        let cwd_reads = fields.get("cwd") == saved.get("cwd");
        let Ok(mut state) = serde_json::from_value::<RunState>(Value::Object(fields)) else {
            unreachable!("every field is new's or one that reads")
        };
        if !cwd_reads {
            // blank_fields' stand-in, which would name a directory the run is not in.
            state.cwd.clear();
        }
        state.unknown =
            saved.iter().filter(|(k, _)| !known.contains(k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect();
        state
    }

    /// The harness the role's agent runs in: its started agent's, else the one its next agent starts in
    /// (next_harnesses), else DEFAULT_HARNESS.
    pub fn harness(&self, role: &str) -> &str {
        match self.agents.get(role) {
            Some(agent) => &agent.harness,
            None => self.next_harnesses.get(role).map_or(DEFAULT_HARNESS, String::as_str),
        }
    }

    /// The model the role's agent runs on: the one it was started on (AgentRecord::model), or the role's (models) for
    /// a role with no started agent or one saved by an engine that did not keep it, an empty one counting as none;
    /// unless its session did not offer that one (AgentRecord::unoffered_model).
    pub fn model_ran_on(&self, role: &str) -> ModelRanOn<'_> {
        let agent = self.agents.get(role);
        if let Some(u) = agent.and_then(|a| a.unoffered_model.as_ref()) {
            return ModelRanOn { model: u.taken.as_deref(), unoffered: Some(&u.asked) };
        }
        let model = agent.and_then(|a| a.model.as_ref()).or_else(|| self.models.get(role));
        ModelRanOn { model: model.map(String::as_str).filter(|m| !m.is_empty()), unoffered: None }
    }

    /// Whether the run is done: phase DONE, though its orchestrator may still be ending it (crate::runs, health).
    pub fn done(&self) -> bool {
        self.phase == DONE
    }

    /// Whether the run's verdict counts as its success: one of SUCCEEDED. False without a verdict.
    pub fn succeeded(&self) -> bool {
        self.verdict.as_deref().is_some_and(|v| SUCCEEDED.contains(&v))
    }

    /// Whether the run is to end in a pull request, or has: not one started with --no-pr, nor one resumed with it.
    pub fn opens_pull_request(&self) -> bool {
        self.pull_request && self.push_only.is_none()
    }

    /// Whether the run's change is on origin as the run is to leave it: its pull request is open, or with push_only
    /// its branch pushed.
    pub fn published(&self) -> bool {
        self.pr_url.as_deref().is_some_and(|url| !url.is_empty()) || self.push_only == Some(PushOnly::Pushed)
    }

    /// The run's pull request as summary.md and `show` word it: its URL, or why a run that published has none; None
    /// for a run without one otherwise.
    pub fn pull_request_words(&self) -> Option<&str> {
        match self.pr_url.as_deref().filter(|url| !url.is_empty()) {
            Some(url) => Some(url),
            None if self.nothing_to_publish => Some(NOTHING_TO_PUBLISH),
            None if self.published() => Some(BRANCH_PUSHED_ONLY),
            None => None,
        }
    }

    /// The run's workflow, from the definition and prompts it saved, as resume and list take it. Errors: the saved
    /// prompts cannot be used (prompts), or the workflow cannot be loaded (run_pipeline).
    pub fn pipeline(&self) -> Result<Pipeline, OrchestratorError> {
        run_pipeline(&self.workflow, self.workflow_definition.as_ref(), &self.prompts()?)
    }

    /// Whether the run, of workflow pipeline, is in its quality loop or in the step the gate judges, where it has a
    /// quality round.
    pub fn in_quality(&self, pipeline: &Pipeline) -> bool {
        self.phase == QUALITY || pipeline.gated().is_some_and(|gated| gated.id == self.phase)
    }

    /// The state as state.json holds it: "format", then the fields in RunState's order, then the unknown ones.
    pub fn to_json(&self) -> Value {
        let mut saved = Object::new();
        let format = match self.backend {
            Backend::Herdr => STATE_FORMAT,
            Backend::Acp => ACP_STATE_FORMAT,
        };
        saved.insert("format".into(), Value::from(format));
        // A struct of strings, numbers and JSON values serializes as an object without fail.
        let Ok(Value::Object(fields)) = serde_json::to_value(self) else { unreachable!("a run state is an object") };
        saved.extend(fields);
        // Never over a field of its own, which a stale copy of the state's would otherwise replace.
        for (k, v) in &self.unknown {
            if !saved.contains_key(k) {
                saved.insert(k.clone(), v.clone());
            }
        }
        Value::Object(saved)
    }

    /// state.json's text: to_json on one line, and a newline. One line, because every release before
    /// STATE_FORMAT_SINCE reads a project's states a line each, and a run such a release saved is to be finished or
    /// closed with it (format_problem) in a project where this engine has saved runs too.
    pub fn to_text(&self) -> String {
        self.to_json().to_string() + "\n"
    }

    /// Record in verdicts that the verdict step of id step gave verdict in round, replacing a record of the same step
    /// and round, as a resume that takes that step's turn again gives. The run's verdict is left to the caller.
    pub fn record_verdict(&mut self, round: u32, step: &str, verdict: &str) {
        let given = StepVerdict { round, step: step.to_string(), verdict: verdict.to_string() };
        match self.verdicts.iter_mut().find(|v| v.round == round && v.step == step) {
            Some(earlier) => *earlier = given,
            None => self.verdicts.push(given),
        }
    }

    /// The prompts the run sends: those it started with (saved_prompts). Errors: saved_prompts', its prompt_overrides
    /// naming a prompt this orchestrator lacks or replacing one with a text it cannot fill in.
    pub fn prompts(&self) -> Result<Prompts, OrchestratorError> {
        saved_prompts(&self.prompt_overrides, &self.run_id)
    }

    /// The run id's random suffix, which names its agents and labels its workspace (run_key).
    pub fn key(&self) -> &str {
        run_key(&self.run_id)
    }

    /// What close recorded when it closed the run (closed), or None when the run is not closed: closed is unset or
    /// empty. An empty closed, which close never writes, is not closed; every reader that decides on closed asks this
    /// or is_closed rather than the field.
    pub fn closed_line(&self) -> Option<&str> {
        self.closed.as_deref().filter(|c| !c.is_empty())
    }

    /// Whether the desktop app manages the run: an ACP run (Backend::Acp), which only the app starts. The app drives
    /// it through serve, so the CLI closes, forgets, refreshes or resumes it only for serve (--acp;
    /// crate::cli::refuse_app_run), and a message about it sends the human to the app; only such a run can be stopped
    /// from outside, through its socket.
    pub fn app_managed(&self) -> bool {
        self.backend == Backend::Acp
    }

    /// Whether the run is closed, as closed_line says.
    pub fn is_closed(&self) -> bool {
        self.closed_line().is_some()
    }

    /// The run directory, in the project's checkout.
    pub fn dir(&self) -> String {
        run_dir(&self.cwd, &self.run_id)
    }

    /// Where the run's own git worktree goes in its project, given as cwd: made there by a --worktree run, or for a fix
    /// round of a run in the project's checkout. The run saves the path as worktree once it is to have one.
    pub fn own_worktree(&self, cwd: &str) -> String {
        format!("{cwd}/{WORKTREES_DIR}/{}", self.key())
    }

    /// Where the watch is (watch), as the run's log words it and `show` while the run is running
    /// (RunRecord::watch_words): the stage's words, for
    /// WatchStage::Fixing with what the round answers and its number, "fixing failing check build (round 2 of 3)", or
    /// "(round 3, past the limit of 1)" for a round a resume lowered --max-watch-fixes under; for an open pull request
    /// not being fixed, "waiting on your answer in 2 review threads" while open_questions stand. None outside a stage.
    pub fn watch_words(&self) -> Option<String> {
        match self.watch? {
            WatchStage::Fixing => {
                let (k, max) = (self.watch_fixes.len(), self.max_watch_fixes);
                let round = if k <= max as usize {
                    format!("round {k} of {max}")
                } else {
                    format!("round {k}, past the limit of {max}")
                };
                let cause = self.watch_fixes.last().map_or(String::new(), |fix| fix.cause.words());
                Some(format!("fixing {cause} ({round})"))
            }
            WatchStage::ChecksPending | WatchStage::AwaitingMerge if self.open_questions > 0 => {
                Some(format!("waiting on your answer in {}", review_threads_words(self.open_questions as usize)))
            }
            stage => Some(stage.words().to_string()),
        }
    }

    /// Where the agents work and the run's git steps run: its worktree, or else the project's checkout.
    pub fn work_dir(&self) -> &str {
        self.worktree.as_deref().unwrap_or(&self.cwd)
    }

    /// The commit that tells the run's own work from what was there before it: start_commit, or base in a run saved
    /// without one. None for a run without a base.
    pub fn work_start(&self) -> Option<&str> {
        let base = self.base.as_deref()?;
        Some(self.start_commit.as_deref().unwrap_or(base))
    }

    /// What a step's prompt tells the agent the change is: the diff against the base plus the untracked files, or for
    /// a project that is not a git repository (no base), the Builder's report. Both git commands carry the flag that
    /// stops the user's git config from hiding something from the agent, as `git_diff` (host.rs) does for the engine's
    /// own diffs: `--no-relative` against `diff.relative` in a work_dir below the top level, and
    /// `--untracked-files=all` against `status.showUntrackedFiles = no` (with `all`, the files in a new directory are
    /// listed one by one).
    ///
    /// The commits between the base and where the run's own work starts are part of it, as they are judged with it;
    /// earlier says what the text makes of them.
    pub fn change_description(&self, earlier: EarlierCommits) -> String {
        let since = |commit: &str| {
            format!(
                "`git diff --no-relative {commit}` in {}, plus the untracked files \
                 `git status --porcelain --untracked-files=all` lists",
                self.work_dir()
            )
        };
        match self.base.as_deref().zip(self.work_start()) {
            Some((_, start)) if earlier == EarlierCommits::LeftOut => since(start),
            Some((base, start)) if earlier == EarlierCommits::Vouched => format!(
                "{}; the commits `git log {base}..{start}` lists were there before this run and are published with its \
                 change, so read them as part of it, but do not ask for them to be taken out because the spec or the \
                 task does not name them",
                since(base)
            ),
            Some((base, _)) => since(base),
            None => format!("the files the Builder's report lists, in {} (not a git repository)", self.work_dir()),
        }
    }

    /// Where the proof step of round n writes its proofs (Pipeline::proof_step, Pipeline::proof_command).
    pub fn proofs_dir(&self, n: u32) -> String {
        format!("{}/proofs-{n}", self.dir())
    }

    /// Where the run keeps its local refs in the project's repository: its locks under locks_prefix and its rounds'
    /// snapshots under rounds_prefix. `refs/orchestrator/<run id>/`, or by the key in a run without refs_by_id, which
    /// may share it (crate::run_refs::shared_with). Nothing pushes them; the run's end in done deletes its locks
    /// (Workflow::clean_up_locks), and its close (cli::close::close_run) all of them.
    pub fn refs_prefix(&self) -> String {
        if self.refs_by_id {
            format!("{LOCAL_REFS_PREFIX}{}/", self.run_id)
        } else {
            refs_prefix(&self.run_id)
        }
    }

    /// Where the run keeps the commits of the files its steps locked, one ref per locking step (lock_ref).
    pub fn locks_prefix(&self) -> String {
        format!("{}locked/", self.refs_prefix())
    }

    /// Where the run keeps its rounds' snapshots, `<rounds_prefix><n>` for round n (round_ref).
    pub fn rounds_prefix(&self) -> String {
        format!("{}round/", self.refs_prefix())
    }

    /// The local ref of the commit that holds the files the step locked.
    pub fn lock_ref(&self, step_id: &str) -> String {
        format!("{}{step_id}", self.locks_prefix())
    }

    /// The local ref of round n's snapshot: the work dir as round n's last editing turn left it, committed on top of
    /// round n−1's snapshot, or of base for round 1 or where round n−1 has none (Workflow::save_round).
    pub fn round_ref(&self, n: u32) -> String {
        format!("{}{n}", self.rounds_prefix())
    }

    /// The default workflow's spec; the quality files below are every workflow's.
    pub fn spec_path(&self) -> String {
        format!("{}/spec.md", self.dir())
    }

    pub fn build_path(&self, n: u32) -> String {
        format!("{}/build-{n}.md", self.dir())
    }

    pub fn review_path(&self, n: u32) -> String {
        format!("{}/review-{n}.md", self.dir())
    }

    /// Where gitleaks' report on the scan named scan goes, of what a push would publish ("publish"), a snapshot
    /// ("snapshot") or a text to post ("pull-request"); each scan of that name replaces it.
    pub fn leaks_path(&self, scan: &str) -> String {
        format!("{}/leaks-{scan}.json", self.dir())
    }

    pub fn quality_path(&self, n: u32, q: u32) -> String {
        format!("{}/quality-{n}-{q}.md", self.dir())
    }

    /// Quality round q of round n, as a quality file's intro names it: "round 1, quality round 2 of 3".
    pub fn quality_place(&self, n: u32, q: u32) -> String {
        format!("round {n}, quality round {q} of {}", self.max_quality_rounds)
    }

    /// The directory the local gate keeps quality round q of round n's jobs in, one `job-<k>` directory per start
    /// holding that job's reports and judging settings among its files (crate::local_gate::start), beside the
    /// round's quality file.
    pub fn gate_dir(&self, n: u32, q: u32) -> String {
        format!("{}/gate-{n}-{q}", self.dir())
    }

    /// The directory the setup of the run's worktrees keeps its jobs in (crate::host_job), one `job-<k>` for each copy
    /// of files and each setup command started, with what it printed in job.log and, for a copy, the files' paths, each
    /// ended by a NUL, in `files`.
    pub fn setup_dir(&self) -> String {
        format!("{}/setup", self.dir())
    }

    /// The Builder's answer to quality-<n>-<q>.md.
    pub fn quality_build_path(&self, n: u32, q: u32) -> String {
        format!("{}/build-{n}-q{q}.md", self.dir())
    }

    /// The report of the Builder's turn in round n that answers quality round q, or none when q is 0.
    pub fn builder_report_path(&self, n: u32, q: u32) -> String {
        if q == 0 {
            self.build_path(n)
        } else {
            self.quality_build_path(n, q)
        }
    }

    /// The Builder's last report in round n, once its quality rounds are over: the one the Reviewer reads.
    pub fn last_report_path(&self, n: u32) -> String {
        self.builder_report_path(n, self.quality_round.saturating_sub(1))
    }
}

/// The --quality-gate name of the local gate (crate::local_gate), the only gate there is, as state.json's
/// quality_job keeps it (QualityGate::On). It lives here, with the state that saves it, rather than in local_gate,
/// which reaches the state through crate::host, so that the state would close a dependency cycle by importing it.
pub const LOCAL_GATE: &str = "local";

/// A run's quality gate: whether the local gate (crate::local_gate) judges its change in quality rounds, and whether it
/// did until resume turned it off. Changed only by run --quality-gate and by resume (crate::workflow's
/// turn_quality_gate_on and turn_quality_gate_off, cli::start::resumed_state's migration of a Jenkins job).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "SavedGate", into = "SavedGate")]
pub enum QualityGate {
    /// The run never had the gate.
    Never,
    /// The run has the gate, by the name state.json saves: LOCAL_GATE, or the Jenkins job a release before 0.72.0
    /// started the run on, which resume replaces with LOCAL_GATE unless the run is done (cli::start::resumed_state).
    /// An empty name saves as no release writes it, and reads back as TurnedOff (SavedGate).
    On(String),
    /// resume --no-quality-gate turned the gate off, for good; the quality files written until then stay the run's.
    TurnedOff,
}

impl QualityGate {
    /// The local gate, on: what run --quality-gate and resume --quality-gate give a run.
    pub fn local() -> QualityGate {
        QualityGate::On(LOCAL_GATE.to_string())
    }

    /// Whether the gate judges the run's change from here on. Every check of whether a run is gated asks this, so
    /// that they agree.
    pub fn is_on(&self) -> bool {
        matches!(self, QualityGate::On(_))
    }

    /// Whether the run has the gate or had it until resume turned it off: whether it may have quality files.
    pub fn ever_on(&self) -> bool {
        !matches!(self, QualityGate::Never)
    }
}

/// QualityGate as state.json keeps it, in the two keys every release since 0.72.0 writes. A pair no release writes,
/// left by a hand edit, reads as the gate turned off when quality_gate_disabled is true or quality_job is empty: the
/// run may have quality files, and none is judged.
#[derive(Serialize, Deserialize)]
struct SavedGate {
    /// The gate's name (QualityGate::On); null for a run without it.
    quality_job: Option<String>,
    /// True once resume --no-quality-gate turned the gate off; quality_job is null then.
    quality_gate_disabled: bool,
}

impl From<SavedGate> for QualityGate {
    fn from(saved: SavedGate) -> QualityGate {
        match saved.quality_job {
            _ if saved.quality_gate_disabled => QualityGate::TurnedOff,
            None => QualityGate::Never,
            Some(job) if job.is_empty() => QualityGate::TurnedOff,
            Some(job) => QualityGate::On(job),
        }
    }
}

impl From<QualityGate> for SavedGate {
    fn from(gate: QualityGate) -> SavedGate {
        let (quality_job, quality_gate_disabled) = match gate {
            QualityGate::Never => (None, false),
            QualityGate::On(job) => (Some(job), false),
            QualityGate::TurnedOff => (None, true),
        };
        SavedGate { quality_job, quality_gate_disabled }
    }
}

/// A run's state.json as read back (Host::run_states): its age, and either its RunState or why it cannot be read.
/// The commands that act on a run take state(), which refuses an unreadable one; list and show take shown(), which
/// shows one too. Not a Result of RunState and the problem: list would lose an unreadable run's task, phase and
/// round, which the desktop app types as never null (ui/src/api.ts).
#[derive(Clone, Debug, PartialEq)]
pub struct SavedRun {
    /// Seconds since the state.json was last written, by the clock of the host that wrote it.
    age: u64,
    /// The state as saved; for an unreadable run, as much of it as reads (RunState::from_readable_fields).
    state: RunState,
    /// Why the state cannot be read, and what to do with it; None for a readable one.
    problem: Option<String>,
    /// False when the state.json is not a JSON object with a run_id, or names another run than its directory's, as a
    /// copy of a run's directory does: no orchestrator of any release writes one, so none drives it (SavedRun::health).
    pub(crate) names_run: bool,
    /// True when the run directory, looked at as its state.json was read, lacked summary.md or metrics.json, which a
    /// done run's ending writes (crate::workflow's ending_left); false also when nobody looked (lacking_ending_file).
    lacks_ending_file: bool,
}

impl SavedRun {
    /// The run in the directory run_dir, a path whose last component is the directory's name, whose state.json,
    /// written age seconds ago, holds text. Unreadable when text is not UTF-8, not JSON, not an object with a run_id
    /// (a non-empty string), or one whose run_id is not the directory's name, the problem naming the file, and the run
    /// named by its directory, as far as the object reads; or when it is not of STATE_FORMAT or a field of it does not
    /// read (RunState::from_saved). So a run is always the one its directory is named for, which is what a command
    /// acting on it reads again.
    pub fn read(age: u64, run_dir: &str, text: &[u8]) -> SavedRun {
        let dir_name = run_dir.rsplit('/').next().unwrap_or(run_dir);
        // why is what is wrong with the file and what to do about it.
        let unreadable = |saved: &Object, why: String| {
            let mut state = RunState::from_readable_fields(saved);
            state.run_id = dir_name.to_string();
            let problem = format!("{run_dir}/state.json {why}");
            SavedRun { age, state, problem: Some(problem), names_run: false, lacks_ending_file: false }
        };
        let fix = format!("fix it, or remove {run_dir}");
        let Ok(text) = std::str::from_utf8(text) else {
            return unreadable(&Object::new(), format!("is not UTF-8 text; {fix}"));
        };
        let saved = match serde_json::from_str::<Value>(text) {
            Err(e) => return unreadable(&Object::new(), format!("is not JSON ({e}); {fix}")),
            Ok(Value::Object(saved))
                if saved.get("run_id").and_then(Value::as_str).is_some_and(|id| !id.is_empty()) =>
            {
                saved
            }
            Ok(saved) => {
                let fields = saved.as_object().cloned().unwrap_or_default();
                return unreadable(&fields, format!("is not a JSON object with a run_id; {fix}"));
            }
        };
        let named = saved.get("run_id").and_then(Value::as_str).unwrap_or_default();
        // Not "fix it": a copy given its directory's name would be a second run with run named's worktree and branch.
        if named != dir_name {
            return unreadable(
                &saved,
                format!(
                    "names run {named}, not {dir_name}, its directory's; name the directory {named} again if it was \
                     renamed, or remove {run_dir} if it is a copy"
                ),
            );
        }
        match RunState::from_saved(&saved) {
            Ok(state) => SavedRun { age, state, problem: None, names_run: true, lacks_ending_file: false },
            Err(e) => SavedRun {
                age,
                state: RunState::from_readable_fields(&saved),
                problem: Some(e.0),
                names_run: true,
                lacks_ending_file: false,
            },
        }
    }

    /// This run, its directory having lacked summary.md or metrics.json when its state.json was read, as lacks says;
    /// a run read gets false until then. Only a reader that looked at the directory, as Host::run_states does, sets it.
    pub fn lacking_ending_file(self, lacks: bool) -> SavedRun {
        SavedRun { lacks_ending_file: lacks, ..self }
    }

    /// Whether the run directory lacked summary.md or metrics.json, a file a done run's ending writes, when the
    /// state.json was read; false when the reader did not look (lacking_ending_file).
    pub fn lacks_ending_file(&self) -> bool {
        self.lacks_ending_file
    }

    /// Seconds since the state.json was last written, by the clock of the host that wrote it.
    pub fn age(&self) -> u64 {
        self.age
    }

    /// The run's state, for a command that acts on the run. Errors: the run is unreadable, saying why (problem).
    pub fn state(&self) -> Result<&RunState, OrchestratorError> {
        match &self.problem {
            None => Ok(&self.state),
            Some(problem) => Err(OrchestratorError(problem.clone())),
        }
    }

    /// The run's state as far as it reads, for what list and show print: for an unreadable run, each field of its
    /// state.json that reads as that field, the rest at RunState::new's defaults, cwd empty. Never to act on.
    pub fn shown(&self) -> &RunState {
        &self.state
    }

    /// Why the run's state cannot be read and what to do with it: for a state.json that is not UTF-8, not JSON, names
    /// no run or names another run than its directory's, naming the file (SavedRun::read); else naming the run,
    /// format_problem's text or the field from_saved could not read. None for a readable run.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }
}

/// The run of runs named by its full id, or else by its key (run_key), readable or not; cwd is the project, for the
/// error. Errors: none or several match.
pub fn find_run<'r>(runs: &'r [SavedRun], run_ref: &str, cwd: &str) -> Result<&'r SavedRun, OrchestratorError> {
    fn id(run: &SavedRun) -> &str {
        &run.state.run_id
    }
    let mut matches: Vec<_> = runs.iter().filter(|r| id(r) == run_ref).collect();
    if matches.is_empty() {
        matches = runs.iter().filter(|r| run_key(id(r)) == run_ref).collect();
    }
    match matches[..] {
        [] => Err(OrchestratorError(format!("no run {run_ref} under {cwd}/{RUNS_DIR}"))),
        [one] => Ok(one),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|r| id(r)).collect();
            Err(OrchestratorError(format!("{run_ref} matches several runs ({}); give the full run id", ids.join(", "))))
        }
    }
}

/// Every field of state.json, format included, each with a new run's value: all the fields RunState knows. They
/// read as a RunState, so cwd, which has no default, is a stand-in that reads: "/".
fn blank_fields() -> Object {
    let Value::Object(mut fields) = RunState::new("", "", "/").to_json() else {
        unreachable!("a run state is an object")
    };
    // The fields a state leaves out at their defaults: backend for a herdr run, nothing_to_publish, push_only,
    // base_owed, start_commit, head_before_turns, origin_urls, merged_base, published_commit, issue, watch_pr,
    // answer_reviews, review_bots, watch, open_questions, max_watch_fixes, watch_fixes, setup_owed, tree_by_hand,
    // brought_over and refs_by_id.
    fields.insert("backend".into(), Value::from("herdr"));
    fields.insert("nothing_to_publish".into(), Value::Bool(false));
    fields.insert("push_only".into(), Value::Null);
    fields.insert("issue".into(), Value::Null);
    fields.insert("base_owed".into(), Value::Bool(false));
    fields.insert("start_commit".into(), Value::Null);
    fields.insert("head_before_turns".into(), Value::Null);
    fields.insert("origin_urls".into(), Value::Null);
    fields.insert("merged_base".into(), Value::Null);
    fields.insert("published_commit".into(), Value::Null);
    fields.insert("watch_pr".into(), Value::Bool(false));
    fields.insert("answer_reviews".into(), Value::Bool(false));
    fields.insert("review_bots".into(), Value::Array(vec![]));
    fields.insert("watch".into(), Value::Null);
    fields.insert("open_questions".into(), Value::from(0));
    fields.insert("max_watch_fixes".into(), Value::from(DEFAULT_MAX_WATCH_FIXES));
    fields.insert("watch_fixes".into(), Value::Array(vec![]));
    fields.insert("setup_owed".into(), Value::Null);
    fields.insert("tree_by_hand".into(), Value::Bool(false));
    fields.insert("brought_over".into(), Value::Array(vec![]));
    fields.insert("refs_by_id".into(), Value::Bool(false));
    fields
}

/// Why this engine does not read the saved state.json object saved, naming its run and what to do with it: it has no
/// format, as every state a release before STATE_FORMAT_SINCE wrote, or another format than STATE_FORMAT and
/// ACP_STATE_FORMAT, or its format is not its backend's. None for a state this engine reads, whose fields may still be
/// wrong (from_saved).
pub fn format_problem(saved: &Object) -> Option<String> {
    let run_id = saved.get("run_id").and_then(Value::as_str).unwrap_or("?");
    let acp = saved.get("backend").and_then(Value::as_str) == Some("acp");
    match saved.get("format").map(|f| (f, f.as_u64())) {
        None => Some(format!(
            "run {run_id} was saved by an octoflow before {STATE_FORMAT_SINCE}; finish or close it with that release, \
             or remove {RUNS_DIR}/{run_id}"
        )),
        Some((_, Some(STATE_FORMAT))) if !acp => None,
        Some((_, Some(ACP_STATE_FORMAT))) if acp => None,
        Some((format, Some(STATE_FORMAT | ACP_STATE_FORMAT))) => Some(format!(
            "run {run_id} has state format {format} with another backend than that format's; state format \
             {STATE_FORMAT} is a herdr run's, {ACP_STATE_FORMAT} an ACP run's"
        )),
        Some((format, _)) => Some(format!(
            "run {run_id} has state format {format}, which this octoflow does not read; it reads formats \
             {STATE_FORMAT} and {ACP_STATE_FORMAT}"
        )),
    }
}

#[cfg(test)]
mod tests;
