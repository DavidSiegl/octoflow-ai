//! What serve offers for starting a run and what it is asked to start: [`offered_workflows`], GET /workflows'
//! answer; [`RunRequest`], POST /run's body, and the `run` command it is; [`StartWait`], how long POST /run waits for
//! the run; and [`Started`], how the wait ended. ProjectRuns::start starts it.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::cli::args::task_arg;
use crate::constants::{DEFAULT_HARNESS, HARNESS_NAMES};
use crate::env::ConfigDir;
use crate::error::OrchestratorError;
use crate::harness::{harness, PERMISSION_MODES};
use crate::interrupt::Interrupt;
use crate::json::Object;
use crate::pipeline::Pipeline;
use crate::prompts::Prompts;
use crate::state::LOCAL_GATE;
use crate::workflow_file::{named_workflow, workflow_names};

/// How long POST /run waits for the run it started to save its state.json: checking every `every`, for at most
/// `limit` in all.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartWait {
    /// Between two looks at the run's state.json and its pane.
    pub every: Duration,
    /// From the run's start, after which serve answers that it is not yet listed.
    pub limit: Duration,
}

impl StartWait {
    /// The answer look gives, asked at once and then every `every`, or Unlisted once `limit` has passed, or stopping
    /// is raised, without one. look answers None for "not yet".
    pub fn until(&self, stopping: &Interrupt, mut look: impl FnMut() -> Option<Started>) -> Started {
        let deadline = Instant::now() + self.limit;
        loop {
            if let Some(answer) = look() {
                return answer;
            }
            if stopping.is_raised() || Instant::now() >= deadline {
                return Started::Unlisted;
            }
            stopping.sleep(self.every);
        }
    }
}

/// serve's wait for a run it starts (the app-start-runs spec's Decision 5: 30 seconds).
pub const START_WAIT: StartWait = StartWait { every: Duration::from_millis(500), limit: Duration::from_secs(30) };

/// How a started run's wait ended (ProjectRuns::start).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Started {
    /// The run saved its state.json: it is among the project's runs. For a resume (ProjectRuns::resume): saved it
    /// anew, having taken the run up.
    Listed,
    /// `run` exited without saving one, as it does on an error before it claims the run (an unknown workflow, a role
    /// the workflow lacks, a refused run id): where its last lines were and what they said, as "its pane showed:\n…"
    /// or "its log ends:\n…".
    Exited(String),
    /// StartWait's limit passed with neither: it may still save one.
    Unlisted,
}

/// Where a run POST /run is asked to start takes its task from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskSource {
    /// The task itself: run's argument. Never blank.
    Text(String),
    /// --issue, the number of a GitHub issue, from 1: `run` reads the task from it, and refuses one it cannot take.
    Issue(u64),
}

impl TaskSource {
    /// The one of "task" and "issue" that body gives. Errors: it gives both or neither, or one of another shape than
    /// RunRequest::parse says.
    fn read(body: &Body) -> Result<TaskSource, String> {
        match (body.text("task")?, body.given("issue")) {
            (Some(task), None) => Ok(TaskSource::Text(task_arg(&task).map_err(|why| format!("task: {why}"))?)),
            (None, Some(issue)) => {
                let number = issue.as_u64().filter(|&n| n > 0);
                Ok(TaskSource::Issue(number.ok_or("issue must be a whole number from 1")?))
            }
            (None, None) => Err("task or issue must be given: what to build".into()),
            (Some(_), Some(_)) => Err("task cannot be given with issue: the issue is the task".into()),
        }
    }
}

/// A run POST /run is asked to start: its body, as RunRequest::parse reads it, each field `run`'s flag or argument
/// of the same meaning. An unset one is left to `run`'s default.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRequest {
    /// What to build.
    pub task: TaskSource,
    /// --workflow; None for run's default.
    pub workflow: Option<String>,
    /// --agent, a harness kind (crate::harness::harness).
    pub agent: Option<String>,
    /// --model.
    pub model: Option<String>,
    /// Each --role-agent, (role, kind), in the body's order; kind a harness kind.
    pub role_agents: Vec<(String, String)>,
    /// Each --role-model, (role, model), in the body's order.
    pub role_models: Vec<(String, String)>,
    /// --permission-mode, one of PERMISSION_MODES.
    pub permission_mode: Option<String>,
    /// --no-pr.
    pub no_pr: bool,
    /// --worktree.
    pub worktree: bool,
    /// --quality-gate local.
    pub quality_gate: bool,
    /// Whether the run watches its pull request until merged and built: Some(true) is --watch-pr, Some(false)
    /// --no-watch-pr, None the workflow's watch_pr. Never Some(true) with no_pr.
    pub watch_pr: Option<bool>,
    /// Whether the run answers its pull request's review threads: Some(true) is --answer-reviews, Some(false)
    /// --no-answer-reviews, None the workflow's answer_reviews. Never Some(true) with no_pr or a watch_pr of
    /// Some(false).
    pub answer_reviews: Option<bool>,
}

/// The body's fields, as the doc comment of RunRequest::parse gives them.
const FIELDS: [&str; 13] = [
    "task",
    "issue",
    "workflow",
    "agent",
    "model",
    "role_agents",
    "role_models",
    "permission_mode",
    "no_pr",
    "worktree",
    "quality_gate",
    "watch_pr",
    "answer_reviews",
];

/// POST /run's body as its fields, all of them among FIELDS and free of NULs, each read as one kind of setting. A
/// field that is null counts as left out. Every reader's error names the field, in words a client can show.
struct Body(Object);

impl Body {
    /// Errors: bytes are not a JSON object, or it has a field not in FIELDS, or a NUL in a string.
    fn read(bytes: &[u8]) -> Result<Body, String> {
        let fields = super::json_object(bytes).ok_or("the body must be a JSON object")?;
        if let Some(unknown) = fields.keys().find(|k| !FIELDS.contains(&k.as_str())) {
            return Err(format!("unknown field {unknown:?}; the fields are {}", FIELDS.join(", ")));
        }
        if fields.values().any(json_holds_nul) {
            return Err("the body's strings must hold no NUL character, which no command's argument can".to_string());
        }
        Ok(Body(fields))
    }

    /// The field name as it came; None when it is left out.
    fn given(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|v| !v.is_null())
    }

    /// The text of the field name, never empty; None when it is left out. Errors: it is anything else.
    fn text(&self, name: &str) -> Result<Option<String>, String> {
        match self.given(name) {
            None => Ok(None),
            Some(Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
            Some(_) => Err(format!("{name} must be a string that is not empty")),
        }
    }

    /// Whether the field name is true; None when it is left out. Errors: it is not a boolean.
    fn choice(&self, name: &str) -> Result<Option<bool>, String> {
        match self.given(name) {
            None => Ok(None),
            Some(Value::Bool(b)) => Ok(Some(*b)),
            Some(_) => Err(format!("{name} must be true or false")),
        }
    }

    /// The (role, setting) pairs of the field name, in its order; none when it is left out. Errors: it is not an object
    /// of role to a string that is not empty.
    fn by_role(&self, name: &str) -> Result<Vec<(String, String)>, String> {
        let Some(field) = self.given(name) else { return Ok(vec![]) };
        let shape = || format!("{name} must be an object of role to a string that is not empty");
        // A role with `=` would split elsewhere than its own end in --role-agent's and --role-model's ROLE=VALUE.
        let role_ok = |role: &str| !role.is_empty() && !role.contains('=');
        let pairs = field.as_object().ok_or_else(shape)?;
        pairs
            .iter()
            .map(|(role, v)| match v.as_str() {
                Some(v) if role_ok(role) && !v.is_empty() => Ok((role.clone(), v.to_string())),
                _ => Err(shape()),
            })
            .collect()
    }
}

impl RunRequest {
    /// The run body asks for: a JSON object with either "task", a string that is not blank (task_arg), or "issue", a
    /// whole number from 1, and any of "workflow", "agent" and "model", each a string that is not empty, "agent" a
    /// harness kind; "role_agents" and "role_models", each an object of role to harness kind or to model, each role and
    /// model not empty and a role without `=`; "permission_mode", one of PERMISSION_MODES; "no_pr", "worktree",
    /// "quality_gate", "watch_pr" and "answer_reviews", each a boolean, watch_pr not true with no_pr true, as a run
    /// without a pull request has none to watch, and answer_reviews not true with no_pr true or watch_pr false, as only
    /// a run that watches its pull request answers its reviews (one whose workflow does not watch is `run`'s to
    /// refuse); null for any of them is leaving it out. Errors: why the body is not so, in words a client can show,
    /// naming the first field that is wrong in FIELDS' order; for a kind that is not a harness, the refusal of
    /// crate::harness::harness, as the CLI's --agent gives it, after the field and the role for one of role_agents
    /// (`role_agents build: agent vim is not a harness …`).
    pub fn parse(body: &[u8]) -> Result<RunRequest, String> {
        let body = Body::read(body)?;
        let task = TaskSource::read(&body)?;
        let workflow = body.text("workflow")?;
        let agent = body.text("agent")?;
        if let Some(kind) = &agent {
            harness(kind).map_err(|e| e.0)?;
        }
        let model = body.text("model")?;
        let role_agents = body.by_role("role_agents")?;
        for (role, kind) in &role_agents {
            harness(kind).map_err(|e| format!("role_agents {role}: {}", e.0))?;
        }
        let role_models = body.by_role("role_models")?;
        let permission_mode = match body.given("permission_mode") {
            None => None,
            Some(Value::String(mode)) if PERMISSION_MODES.contains(&mode.as_str()) => Some(mode.clone()),
            Some(_) => return Err(format!("permission_mode must be one of {}", PERMISSION_MODES.join(", "))),
        };
        let no_pr = body.choice("no_pr")?.unwrap_or(false);
        let worktree = body.choice("worktree")?.unwrap_or(false);
        let quality_gate = body.choice("quality_gate")?.unwrap_or(false);
        let watch_pr = body.choice("watch_pr")?;
        if no_pr && watch_pr == Some(true) {
            return Err("watch_pr cannot be true with no_pr: a run without a pull request has none to watch".into());
        }
        let answer_reviews = body.choice("answer_reviews")?;
        let unanswerable = if no_pr {
            Some("no_pr: a run without a pull request has no reviews to answer")
        } else if watch_pr == Some(false) {
            Some("watch_pr false: only a run that watches its pull request answers its reviews")
        } else {
            None
        };
        if let (Some(true), Some(why)) = (answer_reviews, unanswerable) {
            return Err(format!("answer_reviews cannot be true with {why}"));
        }
        Ok(RunRequest {
            task,
            workflow,
            agent,
            model,
            role_agents,
            role_models,
            permission_mode,
            no_pr,
            worktree,
            quality_gate,
            watch_pr,
            answer_reviews,
        })
    }

    /// The command that starts the run in the project target names, as program, the orchestrator's binary, takes it:
    /// `program run --run-id=RUN_ID`, then target (`--machine` and `--cwd`, as target_args gives them), the request's
    /// flags, each as one `--flag=value` word so that a value starting with `-` stays a value, and last `--` and the
    /// task, or `--issue=N`.
    pub fn argv(&self, program: &str, run_id: &str, target: &[String]) -> Vec<String> {
        let mut argv = vec![program.to_string(), "run".to_string(), format!("--run-id={run_id}")];
        argv.extend(target.iter().cloned());
        let flags = [
            ("workflow", &self.workflow),
            ("agent", &self.agent),
            ("model", &self.model),
            ("permission-mode", &self.permission_mode),
        ];
        for (name, given) in flags {
            argv.extend(given.as_ref().map(|setting| format!("--{name}={setting}")));
        }
        argv.extend(self.role_agents.iter().map(|(role, kind)| format!("--role-agent={role}={kind}")));
        argv.extend(self.role_models.iter().map(|(role, model)| format!("--role-model={role}={model}")));
        let gate = format!("--quality-gate={LOCAL_GATE}");
        let switches = [
            (self.no_pr, "--no-pr"),
            (self.worktree, "--worktree"),
            (self.quality_gate, gate.as_str()),
            (self.watch_pr == Some(true), "--watch-pr"),
            (self.watch_pr == Some(false), "--no-watch-pr"),
            (self.answer_reviews == Some(true), "--answer-reviews"),
            (self.answer_reviews == Some(false), "--no-answer-reviews"),
        ];
        for (on, flag) in switches {
            if on {
                argv.push(flag.to_string());
            }
        }
        match &self.task {
            TaskSource::Text(task) => argv.extend(["--".to_string(), task.clone()]),
            TaskSource::Issue(number) => argv.push(format!("--issue={number}")),
        }
        argv
    }
}

/// What GET /workflows answers: {"workflows", "agents", "permission_modes"}. workflows is each workflow
/// `run --workflow` offers from config (workflow_names), in that order, as
/// {"name", "description", "watch_pr", "answer_reviews", "roles"}, watch_pr whether its runs watch their pull request
/// unless the run says otherwise (Pipeline::watch_pr), answer_reviews whether those that watch answer its reviews
/// unless the run says otherwise (Pipeline::answer_reviews), roles being each of its roles in pane order as {"role",
/// "label", "agent", "model"}: the harness the role runs in unless the run names another, its workflow's or
/// DEFAULT_HARNESS, and its workflow's model, null for the harness's own; one that does not load, as a workflow file
/// may not, is {"name", "error"} instead, its error as `run --workflow` would give it (named_workflow). agents is
/// HARNESS_NAMES, permission_modes PERMISSION_MODES. The workflows are worded by the built-in prompts, which change no
/// role, harness or model. Errors: the workflows directory cannot be listed.
pub fn offered_workflows(config: &ConfigDir) -> Result<Value, OrchestratorError> {
    let built_in = Prompts::default();
    let mut workflows = vec![];
    for name in workflow_names(config)? {
        let entry = match named_workflow(config, &name, &built_in) {
            Ok(pipeline) => json!({
                "name": name,
                "description": pipeline.description(),
                "watch_pr": pipeline.watch_pr(),
                "answer_reviews": pipeline.answer_reviews(),
                "roles": roles(&pipeline),
            }),
            Err(e) => json!({"name": name, "error": e.0}),
        };
        workflows.push(entry);
    }
    Ok(json!({"workflows": workflows, "agents": HARNESS_NAMES, "permission_modes": PERMISSION_MODES}))
}

/// pipeline's roles, as offered_workflows gives them.
fn roles(pipeline: &Pipeline) -> Vec<Value> {
    pipeline
        .roles()
        .iter()
        .map(|(role, label)| {
            let agent = pipeline.agents().get(role).map_or(DEFAULT_HARNESS, String::as_str);
            json!({"role": role, "label": label, "agent": agent, "model": pipeline.models().get(role)})
        })
        .collect()
}

fn holds_nul(text: &str) -> bool {
    text.contains('\0')
}

/// Whether a string of json, or a key of an object in it, holds a NUL.
fn json_holds_nul(json: &Value) -> bool {
    match json {
        Value::String(s) => holds_nul(s),
        Value::Array(items) => items.iter().any(json_holds_nul),
        Value::Object(fields) => fields.iter().any(|(k, v)| holds_nul(k) || json_holds_nul(v)),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
