//! The state a run starts from: a new run's, from run's flags (new_state), and a stopped run's, from its saved state
//! and resume's flags (resumed_state), each with its workflow.

use indexmap::IndexMap;

use super::args::{ResumeArgs, RunArgs, Settings};
use super::resume_check::resume_gate;
use super::Connected;
use crate::constants::{
    DEFAULT_MAX_QUALITY_ROUNDS, DEFAULT_MAX_ROUNDS, DEFAULT_MAX_WATCH_FIXES, DEFAULT_TURN_TIMEOUT, WORKTREES_DIR,
};
use crate::error::OrchestratorError;
use crate::harness::harness;
use crate::host::{Issue, IssueText};
use crate::json::Object;
use crate::pipeline::{Pipeline, DONE, QUALITY};
use crate::prompts::{load_prompts, Prompts};
use crate::runs::ThisMachine;
use crate::spec_file::SpecFile;
use crate::state::LOCAL_GATE;
use crate::state::{find_run, run_dir, PushOnly, QualityGate, RunState, SavedRun, SourceIssue};
use crate::workflow::{check_gate_mid_run, turn_quality_gate_off, turn_quality_gate_on};
use crate::workflow_file::{load_workflow_file, named_workflow};

/// A new run's state from run's flags, and its workflow, for the project at cwd; with spec, run --spec's file, or with
/// --issue-as-spec, the run starts at the step after the contract step. Its task, and with --issue the issue, are
/// flagged_task's, asked last.
/// Its prompts are the prompt files' as they are now (load_prompts), and it is bound to world's agent backend
/// (Agents::bind).
///
/// Errors: as load_prompts; the workflow cannot be found or loaded, or with spec has no step to start at; no run id
/// can be made; a --role-model or --role-agent names a role the workflow lacks; as watches_pr; as flagged_task.
pub fn new_state(
    args: &RunArgs,
    cwd: &str,
    spec: Option<&SpecFile>,
    world: &Connected,
) -> Result<(RunState, Pipeline), OrchestratorError> {
    let prompts = load_prompts(world.config)?;
    let pipeline = flagged_workflow(args, &prompts, world)?;
    let first = if spec.is_some() || args.issue_as_spec { pipeline.seeded_start()? } else { &pipeline.steps()[0] };
    let run_id = match &args.run_id {
        Some(id) => given_run_id(id, cwd, world)?,
        None => new_run_id(world.with.clocks.wall(), &world.with.clocks.zone())?,
    };
    let mut state = RunState::new(&run_id, "", cwd);
    state.machine = args.target.machine.clone();
    world.with.agents.bind(&mut state);
    state.phase = first.id.clone();
    state.workflow = pipeline.name().to_string();
    state.prompt_overrides = prompts.overrides();
    let s = &args.settings;
    state.max_rounds = s.max_rounds.map_or(DEFAULT_MAX_ROUNDS, saturating_u32);
    state.turn_timeout = s.timeout.map_or(DEFAULT_TURN_TIMEOUT, |t| t.max(0).unsigned_abs());
    state.permission_mode = s.permission_mode.clone();
    state.models = merged(pipeline.models(), role_models(s, pipeline.roles())?);
    state.next_harnesses = merged(pipeline.agents(), role_agents(s, pipeline.roles())?);
    state.pull_request = !args.no_pr;
    state.watch_pr = watches_pr(args, &pipeline)?;
    state.answer_reviews = answers_reviews(args, &pipeline, state.watch_pr)?;
    state.review_bots = if args.starts.review_bots.is_empty() {
        pipeline.review_bots().to_vec()
    } else {
        args.starts.review_bots.clone()
    };
    // Its path from the start, so round 0 creates the worktree there.
    state.worktree = args.starts.worktree.then(|| format!("{cwd}/{WORKTREES_DIR}/{}", state.key()));
    state.quality_gate = if args.starts.quality_gate { QualityGate::local() } else { QualityGate::Never };
    state.max_quality_rounds = s.max_quality_rounds.map_or(DEFAULT_MAX_QUALITY_ROUNDS, saturating_u32);
    state.max_watch_fixes = s.max_watch_fixes.map_or(DEFAULT_MAX_WATCH_FIXES, saturating_u32);
    // Last, so that a flag refused above is refused before --issue asks gh anything.
    (state.task, state.issue) = flagged_task(args, cwd, spec, world)?;
    Ok((state, pipeline))
}

/// The task of a new run of args for the project at cwd, and the issue it was taken from: the task given; else, with
/// spec, run --spec's file, its title (SpecFile::task); else, with --issue, the issue as world's host reads it in cwd
/// (issue_task). Errors: the issue cannot be read, or is refused (issue_task), naming it.
fn flagged_task(
    args: &RunArgs,
    cwd: &str,
    spec: Option<&SpecFile>,
    world: &Connected,
) -> Result<(String, Option<SourceIssue>), OrchestratorError> {
    // parse_args leaves the task out only with --spec or --issue, and refuses --issue with either of the others.
    let (Some(n), None, None) = (args.issue, &args.task, spec) else {
        let task = args.task.clone().or_else(|| spec.map(SpecFile::task)).unwrap_or_default();
        return Ok((task, None));
    };
    let unread = |e| OrchestratorError(format!("could not read issue #{n}: {}", OrchestratorError::from(e).0));
    let issue = world.with.host.issue(cwd, n).map_err(unread)?;
    let task = issue_task(&issue)?;
    let source = SourceIssue {
        number: issue.number,
        url: issue.url,
        default_branch: issue.default_branch,
        unknown: Object::new(),
    };
    Ok((task, Some(source)))
}

/// The task of a run of issue: when its author writes to the repository (IssueText::by_writer), `Issue #N: <title>`,
/// the title without control or bidirectional formatting characters, which would make a terminal show other text than
/// the agents read, then its body; otherwise `Issue #N` alone, since a title its author could edit at any time is no
/// writer's text. Then each comment by a writer, oldest first, under a line naming its author. Blank texts are left
/// out. Errors: the issue is closed; it has no writer's text: its author does not write, and no writer's comment is
/// other than blank.
pub(super) fn issue_task(issue: &Issue) -> Result<String, OrchestratorError> {
    let (n, url) = (issue.number, &issue.url);
    if !issue.open {
        return Err(OrchestratorError(format!("issue #{n} ({url}) is closed; reopen it to run it")));
    }
    let said = |text: &&IssueText| text.by_writer && !text.body.trim().is_empty();
    let comments: Vec<&IssueText> = issue.comments.iter().filter(said).collect();
    if !issue.body.by_writer && comments.is_empty() {
        let by = issue.body.author.as_deref().map_or("an account GitHub no longer names".into(), |a| format!("@{a}"));
        return Err(OrchestratorError(format!(
            "issue #{n} ({url}) has no text by anyone with write access to its repository: it was opened by {by}, \
             and no writer has commented on it; a writer's comment saying what to build lets it run"
        )));
    }
    let mut parts = vec![format!("Issue #{n}")];
    if issue.body.by_writer {
        let title: String = issue.title.chars().filter(|&c| !c.is_control() && !is_bidi_format(c)).collect();
        parts[0] = format!("Issue #{n}: {}", title.trim());
    }
    if said(&&issue.body) {
        parts.push(issue.body.body.trim().to_string());
    }
    for comment in comments {
        let by = comment.author.as_deref().unwrap_or("?");
        parts.push(format!("Comment by @{by}:\n\n{}", comment.body.trim()));
    }
    Ok(parts.join("\n\n"))
}

/// Whether c is one of Unicode's bidirectional formatting characters: the embeddings, overrides and isolates, and
/// the marks (https://www.unicode.org/reports/tr9/#Explicit_Directional_Formatting_Characters).
fn is_bidi_format(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{061c}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whether a run of args, of workflow pipeline, watches its pull request: --watch-pr or the workflow's watch_pr asks
/// it to, --no-watch-pr does not stop it, and it opens one (parse_args refuses --watch-pr with --no-pr). Errors:
/// --max-watch-fixes is given to a run that will not watch, which run and drain refuse before they change anything.
pub(super) fn watches_pr(args: &RunArgs, pipeline: &Pipeline) -> Result<bool, OrchestratorError> {
    let starts = &args.starts;
    let watches = !args.no_pr && !starts.no_watch_pr && (starts.watch_pr || pipeline.watch_pr());
    if watches || args.settings.max_watch_fixes.is_none() {
        return Ok(watches);
    }
    let remedy = if args.no_pr {
        ", and a --no-pr run opens none"
    } else {
        ": give --watch-pr, or a workflow with watch_pr = true"
    };
    Err(OrchestratorError(format!("--max-watch-fixes applies only to a run that watches its pull request{remedy}")))
}

/// Whether a run of args, of workflow pipeline, answers its pull request's review threads, watches saying whether it
/// watches that pull request (watches_pr): --answer-reviews or the workflow's answer_reviews asks it to, and
/// --no-answer-reviews does not stop it. Errors: --answer-reviews is given to a run that will not watch, which run and
/// drain refuse before they change anything.
pub(super) fn answers_reviews(args: &RunArgs, pipeline: &Pipeline, watches: bool) -> Result<bool, OrchestratorError> {
    let starts = &args.starts;
    if !watches && starts.answer_reviews {
        let remedy = if args.no_pr {
            ", and a --no-pr run opens none"
        } else {
            ": give --watch-pr, or a workflow with watch_pr = true"
        };
        return Err(OrchestratorError(format!(
            "--answer-reviews applies only to a run that watches its pull request{remedy}"
        )));
    }
    Ok(watches && !starts.no_answer_reviews && (starts.answer_reviews || pipeline.answer_reviews()))
}

/// The workflow run's --workflow-file or --workflow names, worded by prompts.
pub(super) fn flagged_workflow(
    args: &RunArgs,
    prompts: &Prompts,
    world: &Connected,
) -> Result<Pipeline, OrchestratorError> {
    match &args.starts.workflow_file {
        Some(path) => load_workflow_file(path, prompts),
        None => named_workflow(world.config, &args.starts.workflow, prompts),
    }
}

/// The file serve's POST /run starts a detached run with its output appended to (crate::host::spawn_detached), in the
/// run's directory, which serve makes for it before the run starts.
pub const START_LOG: &str = "run.log";

/// id, run --run-id's, once no run of the project at cwd has it: its directory is not there, or holds the START_LOG
/// that serve made it for and no state.json yet, as for the run serve is starting. Errors: it is otherwise, or that
/// cannot be told.
fn given_run_id(id: &str, cwd: &str, world: &Connected) -> Result<String, OrchestratorError> {
    let dir = run_dir(cwd, id);
    let host = world.with.host;
    let starting = || -> Result<bool, OrchestratorError> {
        Ok(host.exists(&format!("{dir}/{START_LOG}"))? && !host.exists(&format!("{dir}/state.json"))?)
    };
    if host.exists(&dir)? && !starting()? {
        return Err(OrchestratorError(format!("{dir} exists already; a new run needs an id of its own")));
    }
    Ok(id.to_string())
}

/// A new run's id: the time wall (seconds since the epoch) names in zone, the machine's (Clocks::zone), and six random
/// hex digits, as 20261029-142233-a1b2c3. Errors: the system's random bytes cannot be read, or wall is beyond the
/// year 9999. serve's POST /run makes its runs' ids so too, and run --run-id takes only ids of this format
/// (args::run_id_arg).
pub(crate) fn new_run_id(wall: f64, zone: &jiff::tz::TimeZone) -> Result<String, OrchestratorError> {
    let bytes: [u8; 3] = crate::env::random_bytes()
        .map_err(|e| OrchestratorError(format!("cannot read /dev/urandom for a run id: {e}")))?;
    let at = jiff::Timestamp::from_second(wall.floor() as i64)
        .map_err(|e| OrchestratorError(format!("cannot name a run by the time {wall}: {e}")))?;
    let time = at.to_zoned(zone.clone()).strftime("%Y%m%d-%H%M%S").to_string();
    let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(format!("{time}-{key}"))
}

/// The state of the run args.run_ref names among cwd's runs and its workflow, as resumable_state finds them, with the
/// quality gate turned on or off as args asks (turn_quality_gate_on and _off); a done run's as resumable_state gives
/// it. Where its agents run stays what it saved: Agents::open moves it only when it opens a new place. Changes nothing
/// on disk but the gate's job --no-quality-gate stops (turn_quality_gate_off), which stays stopped even when the resume
/// fails later, before the run is saved; a resume after that judges the round again.
///
/// A run a release before 0.72.0 started on a Jenkins quality job goes on with the local gate, its human told which
/// job it leaves, once host passes check_gate_mid_run, as for a run that gets the gate on resume; a quality build it
/// had in flight is dropped, and its quality round judged again locally.
///
/// Errors: the run cannot be resumed (resumable_state), a Jenkins run fails check_gate_mid_run, or its gate cannot be
/// switched.
pub fn resumed_state(
    args: &ResumeArgs,
    cwd: &str,
    world: &Connected,
) -> Result<(RunState, Pipeline), OrchestratorError> {
    let w = &world.with;
    let runs = w.host.run_states(cwd)?;
    let (mut state, pipeline) = resumable_state(&runs, args, cwd, w.machine)?;
    if state.phase == DONE {
        return Ok((state, pipeline));
    }
    // A build kept in ci means a Jenkins job, even one named `local`, as a release before 0.63.0 took it.
    let jenkins = !state.ci.is_empty();
    let legacy_job = match &state.quality_gate {
        QualityGate::On(job) if job != LOCAL_GATE || jenkins => Some(job.clone()),
        _ => None,
    };
    if let Some(job) = legacy_job {
        w.human.log(&format!(
            "run {}: the Jenkins quality gate was removed in 0.72.0, so the local gate replaces job {job}",
            state.run_id
        ));
        state.quality_gate = QualityGate::local();
        if !args.no_quality_gate {
            check_gate_mid_run(&state, w.host)?;
        }
    }
    state.ci = Object::new();
    if args.quality_gate {
        turn_quality_gate_on(&mut state, &pipeline, w.host, w.human)?;
    } else if args.no_quality_gate {
        turn_quality_gate_off(&mut state, &pipeline, w.host, w.human)?;
    }
    Ok((state, pipeline))
}

/// The saved state of the run to resume among runs, as Host::run_states read them, with resume's settings flags
/// applied and its machine the one args names, but a done run's as it saved it; and its workflow, from the definition
/// and prompts it saved.
///
/// Errors: no run or several match args.run_ref; resume_gate's, with args' --acp and --force; it is past the round
/// limit it would have; a --role-model or --role-agent names a role its workflow lacks; its quality round limit
/// does not hold (resume_quality_limit); --no-pr is given for a run it does not apply to (resume_without_pr);
/// --watch-pr is given for a --no-pr run; or --max-watch-fixes or --answer-reviews for a run that does not watch its
/// pull request.
pub fn resumable_state(
    runs: &[SavedRun],
    args: &ResumeArgs,
    cwd: &str,
    machine: ThisMachine,
) -> Result<(RunState, Pipeline), OrchestratorError> {
    let run = find_run(runs, &args.run_ref, cwd)?;
    let (state, pipeline) = resume_gate(run, args.target.acp, args.force, machine)?;
    let mut state = state.clone();
    // A done run's record keeps what it ran with: its resume only finishes its ending (Workflow::run).
    if state.phase == DONE {
        return Ok((state, pipeline));
    }
    let s = &args.settings;
    if let Some(n) = s.max_rounds {
        state.max_rounds = saturating_u32(n);
    }
    if let Some(t) = s.timeout {
        state.turn_timeout = t.max(0).unsigned_abs();
    }
    if let Some(mode) = s.permission_mode.as_ref().filter(|m| !m.is_empty()) {
        state.permission_mode = Some(mode.clone());
    }
    // Taken up by each role's next agent; one still running keeps the model it was started on (AgentRecord::model).
    state.models = merged(&state.models, role_models(s, pipeline.roles())?);
    // Taken up by each role's next agent; one still running keeps its harness. Refused before any turn runs when a
    // role's is one this orchestrator no longer takes, as a run saved by an earlier release can name.
    state.next_harnesses = merged(&state.next_harnesses, role_agents(s, pipeline.roles())?);
    let unknown = state.next_harnesses.iter().find_map(|(role, name)| harness(name).err().map(|e| (role, e)));
    if let Some((role, e)) = unknown {
        return Err(OrchestratorError(format!(
            "run {}: role {role}: {}; resume it with --role-agent {role}=KIND",
            state.run_id, e.0
        )));
    }
    if state.phase != DONE && state.max_rounds < state.round {
        return Err(OrchestratorError(format!(
            "run {} is already in round {}; --max-rounds {} is too low",
            state.run_id, state.round, state.max_rounds
        )));
    }
    resume_quality_limit(&mut state, &pipeline, args)?;
    if args.no_pr {
        resume_without_pr(&mut state)?;
    }
    resume_watch(&mut state, args)?;
    // The herdr this resume addresses: the saved one may name the same herdr reached another way.
    state.machine = args.target.machine.clone();
    Ok((state, pipeline))
}

/// Apply resume's --no-pr to state: the run ends with its branch pushed and no pull request (RunState::push_only).
/// Errors: the run was started with --no-pr, so it has no branch to push, or its pull request is already open.
fn resume_without_pr(state: &mut RunState) -> Result<(), OrchestratorError> {
    if !state.pull_request {
        return Err(OrchestratorError(format!(
            "run {} was started with --no-pr, so it opens no pull request and leaves its change uncommitted; resume it \
             without --no-pr",
            state.run_id
        )));
    }
    if let Some(url) = state.pr_url.as_deref().filter(|url| !url.is_empty()) {
        return Err(OrchestratorError(format!(
            "run {} has already opened {url}, so --no-pr does not apply",
            state.run_id
        )));
    }
    state.push_only.get_or_insert(PushOnly::Asked);
    // What a publish that failed to open the pull request found of it.
    state.conflicts.clear();
    Ok(())
}

/// Apply resume's watch flags to state: --watch-pr and --no-watch-pr, the latter, as --no-pr, also ending its
/// answering of reviews and its watch's stage; --answer-reviews and --no-answer-reviews; --review-bot, given, replacing
/// the saved bots; and --max-watch-fixes. Errors: --watch-pr for a run that opens no pull request; --answer-reviews or
/// --max-watch-fixes for a run that does not watch its pull request, with the flags applied.
fn resume_watch(state: &mut RunState, args: &ResumeArgs) -> Result<(), OrchestratorError> {
    if args.watch_pr {
        if !state.opens_pull_request() {
            return Err(OrchestratorError(format!(
                "run {} is a --no-pr run, so it has no pull request to watch",
                state.run_id
            )));
        }
        state.watch_pr = true;
    } else if args.no_watch_pr || args.no_pr {
        state.watch_pr = false;
        state.answer_reviews = false;
        state.watch = None;
    }
    if args.answer_reviews {
        if !state.watch_pr {
            return Err(OrchestratorError(format!(
                "run {} does not watch its pull request, so --answer-reviews does not apply; add --watch-pr",
                state.run_id
            )));
        }
        state.answer_reviews = true;
    } else if args.no_answer_reviews {
        state.answer_reviews = false;
    }
    if !args.review_bots.is_empty() {
        state.review_bots = args.review_bots.clone();
    }
    if let Some(n) = args.settings.max_watch_fixes {
        if !state.watch_pr {
            return Err(OrchestratorError(format!(
                "run {} does not watch its pull request, so --max-watch-fixes does not apply; add --watch-pr",
                state.run_id
            )));
        }
        state.max_watch_fixes = saturating_u32(n);
    }
    Ok(())
}

/// Apply resume's --max-quality-rounds to state, of workflow pipeline, and check the limit, given or saved, against
/// where the run is. Errors: the flag is given to a run without the quality gate, unless args turn it on; or the run
/// is already past the limit.
fn resume_quality_limit(state: &mut RunState, pipeline: &Pipeline, args: &ResumeArgs) -> Result<(), OrchestratorError> {
    if let Some(n) = args.settings.max_quality_rounds {
        if !state.quality_gate.is_on() && !args.quality_gate {
            return Err(OrchestratorError(format!(
                "run {} has no quality gate, so --max-quality-rounds does not apply",
                state.run_id
            )));
        }
        state.max_quality_rounds = saturating_u32(n);
    }
    let (q, limit) = (state.quality_round, state.max_quality_rounds);
    // In quality, round q is analysed whatever the limit; in the gated step with q >= 1, it is answering quality round
    // q, and only a round q + 1 would judge that answer.
    let in_gated = pipeline.gated().is_some_and(|g| g.id == state.phase);
    if (state.phase == QUALITY && limit < q) || (in_gated && q >= 1 && limit <= q) {
        return Err(OrchestratorError(format!(
            "run {} is already in quality round {q} of its {} phase; --max-quality-rounds {limit} is too low",
            state.run_id, state.phase
        )));
    }
    Ok(())
}

/// The model each of roles (role to label) starts with by the flags: --role-model's, else the default workflow's
/// --ROLE-model, else --model; a role with none is left out, keeping its workflow's, or its harness's.
///
/// Errors: a --role-model names a role not among roles.
fn role_models(s: &Settings, roles: &IndexMap<String, String>) -> Result<IndexMap<String, String>, OrchestratorError> {
    let named = named_roles("--role-model", &s.role_model, roles)?;
    let label = |role: &str| s.label_models.iter().find(|(r, _)| r == role).map(|(_, m)| m.as_str());
    Ok(roles
        .keys()
        .filter_map(|role| {
            let model = [named.get(role).map(String::as_str), label(role), s.model.as_deref()]
                .into_iter()
                .flatten()
                .find(|m| !m.is_empty())?;
            Some((role.clone(), model.to_string()))
        })
        .collect())
}

/// The harness each of roles runs in by the flags, each one of HARNESS_NAMES as the parser takes them: --role-agent's,
/// else --agent's; a role with none is left out,
/// keeping its workflow's, or the saved one. Errors: a --role-agent names a role not among roles.
fn role_agents(s: &Settings, roles: &IndexMap<String, String>) -> Result<IndexMap<String, String>, OrchestratorError> {
    let named = named_roles("--role-agent", &s.role_agent, roles)?;
    Ok(roles
        .keys()
        .filter_map(|role| named.get(role).cloned().or_else(|| s.agent.clone()).map(|kind| (role.clone(), kind)))
        .collect())
}

/// flag's ROLE=VALUE pairs by role, a later pair for a role replacing an earlier one. Errors: a role not among roles,
/// naming the first by name and the roles there are.
fn named_roles(
    flag: &str,
    pairs: &[(String, String)],
    roles: &IndexMap<String, String>,
) -> Result<IndexMap<String, String>, OrchestratorError> {
    let named: IndexMap<String, String> = pairs.iter().map(|(r, v)| (r.clone(), v.clone())).collect();
    if let Some(unknown) = named.keys().filter(|r| !roles.contains_key(*r)).min() {
        let roles: Vec<&str> = roles.keys().map(String::as_str).collect();
        return Err(OrchestratorError(format!(
            "{flag} names role {unknown}, which the workflow does not have; its roles are {}",
            roles.join(", ")
        )));
    }
    Ok(named)
}

/// base with each of over's entries put in, a key of base keeping its place.
fn merged(base: &IndexMap<String, String>, over: IndexMap<String, String>) -> IndexMap<String, String> {
    let mut out = base.clone();
    out.extend(over);
    out
}

/// n as a u32, the nearest one for an n out of its range.
fn saturating_u32(n: i64) -> u32 {
    u32::try_from(n.max(0)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
