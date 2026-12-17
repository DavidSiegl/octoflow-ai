//! The command line, on clap: the subcommands with their flags, and the checks a flag's parser cannot make
//! (check_flag_values, check_spec_args).
//!
//! The flags come in groups that several subcommands share: [`Target`] (where the
//! project is), [`Settings`] (how a run goes, which resume may change) and [`Starts`] (what a run is started with).

use std::ffi::OsString;

use clap::builder::PossibleValuesParser;
use clap::error::ErrorKind;
use clap::{Arg, ArgAction, ArgGroup, ArgMatches};

use crate::cli::doctor::{dotted, GIT_MIN_VERSION, HERDR_MIN_VERSION};
use crate::cli::drain::{
    DRAIN_DIR, SPEC_DONE, SPEC_FOR_HUMAN, SPEC_IN_REVIEW, SPEC_READY, TICKET_RESOLVED, TICKET_WONTFIX,
};
use crate::cli::listing::RUN_RECORD_VERSION;
use crate::constants::{
    CLOSED_BRANCH_GRACE, DEFAULT_HARNESS, DEFAULT_MAX_QUALITY_ROUNDS, DEFAULT_MAX_ROUNDS, DEFAULT_MAX_WATCH_FIXES,
    DEFAULT_TURN_TIMEOUT, EXIT_ERROR, EXIT_WAITING, HARNESS_NAMES, METRICS_FILE, PROGRAM, REMOTE, ROLE_LABELS,
};
use crate::env::ConfigDir;
use crate::harness::harness;
use crate::state::LOCAL_GATE;
use crate::workflow_file::workflow_names;
use crate::workflow_file::WORKFLOWS;

/// What the command line asks for: one subcommand and its flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// `run`: start a run of a workflow for a task.
    Run(RunArgs),
    /// `resume`: go on with a run whose orchestrator has stopped.
    Resume(ResumeArgs),
    /// A command about the runs of the project at the Target, which starts none.
    Runs(Target, RunsCommand),
    /// `workflows`: list the workflows, or print the one named, a name or a file's path, as a workflow file.
    Workflows(Option<String>),
    /// `drain`: run each ready spec in a directory, or a ready spec's ready tickets, one after another.
    Drain(DrainArgs),
    /// `refresh`: clear a resolved conflict from the pull request of the run named, by its id or key, or of every
    /// finished run with one when None.
    Refresh(Target, Option<String>),
    /// `doctor`: check what a run needs where the agents run, and the project at the Target's cwd when it has one.
    Doctor {
        target: Target,
        /// --setup-gate: then write what the local quality gate reads into the project (crate::local_gate::set_up).
        setup_gate: bool,
        /// --pin-gate's version, which --setup-gate pins the project at; None: it pins none.
        pin_gate: Option<String>,
    },
    /// `close`: clean up after the finished, failed or stale run run_ref names, by its id or key, or after every such
    /// run of the project when None (--all); with dry_run, only say what closing would do.
    Close { target: Target, run_ref: Option<String>, dry_run: bool },
    /// `forget`: delete the directory of the closed run run_ref names, by its id or key, or of every closed run of the
    /// project when None (--all), keeping their metrics, but not of one whose branch prune has yet to delete; with
    /// dry_run, only say what would go.
    Forget { target: Target, run_ref: Option<String>, dry_run: bool },
    /// `serve`: serve the runs of any project, and start new ones, over HTTP on 127.0.0.1, also answering origins,
    /// given with --origin, in their order; its runs start by run_program, the hidden --run-program, when given
    /// (crate::serve::RunServer::start). until_stdin_closes, the hidden --until-stdin-closes, also stops it when its
    /// standard input reaches its end (crate::serve::serve_command).
    Serve { origins: Vec<String>, run_program: Option<String>, until_stdin_closes: bool },
}

/// A command about a project's runs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunsCommand {
    /// `list`: each run's line; with json, one JSON document of run records instead, each with its pull request's
    /// state from gh when pr_state.
    List { json: bool, pr_state: bool },
    /// `metrics`: the metrics.json of each run that is done, a line each.
    Metrics,
    /// `show`: one run in full, by its id or key.
    Show(String),
    /// `prune`: delete the branches of runs whose pull request is done; with dry_run, only say what would go.
    Prune { dry_run: bool },
}

/// Where the project is and its agents run: `--machine`, `--cwd` and the hidden `--acp`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    /// The saved herdr machine the agents run on; None for this one. Never empty: an empty --machine is none.
    pub machine: Option<String>,
    /// The project directory, on the machine if there is one; None for the current directory.
    pub cwd: Option<String>,
    /// True for `--acp`: the agents run over ACP, as children of this process (crate::acp), not in herdr. Only serve
    /// passes it, for the runs the desktop app starts; it is not in `--help`, and never comes with machine.
    pub acp: bool,
}

/// How a run goes, as run and resume take them. Each is None when not given: run then takes the default, and resume
/// keeps what the run was started with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// --max-rounds: review rounds before giving up.
    pub max_rounds: Option<i64>,
    /// --timeout: seconds a turn may take; 0 or less for no limit.
    pub timeout: Option<i64>,
    /// --permission-mode, in Claude Code's names, as given; Some("") when given empty.
    pub permission_mode: Option<String>,
    /// --model: the model of every role.
    pub model: Option<String>,
    /// --spec-model, --build-model and --review-model, by the role of ROLE_LABELS they name.
    pub label_models: Vec<(String, String)>,
    /// Each --role-model ROLE=MODEL, in order.
    pub role_model: Vec<(String, String)>,
    /// --agent: the harness of every role, one of HARNESS_NAMES.
    pub agent: Option<String>,
    /// Each --role-agent ROLE=KIND, in order, KIND one of HARNESS_NAMES.
    pub role_agent: Vec<(String, String)>,
    /// --max-quality-rounds: analyses per round with the quality gate.
    pub max_quality_rounds: Option<i64>,
    /// --max-watch-fixes: fix rounds the watch of a --watch-pr run may take (RunState::max_watch_fixes).
    pub max_watch_fixes: Option<i64>,
}

/// What a new run is started with, which a resumed one keeps: its workflow, where it works and its quality gate.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Starts {
    /// --workflow: a built-in workflow's name or a workflow file's in the configuration directory; "default" unless
    /// given, and unused when workflow_file is given.
    pub workflow: String,
    /// --workflow-file: the path of a workflow file on this machine.
    pub workflow_file: Option<String>,
    /// --worktree: build in a git worktree of the run's own.
    pub worktree: bool,
    /// --quality-gate local: the run's Builder turns are judged by the local quality gate (crate::local_gate).
    pub quality_gate: bool,
    /// --watch-pr: once its pull request is open, the run watches it until it is merged and its merge commit's checks
    /// pass (RunState::watch_pr), whatever the workflow's watch_pr says.
    pub watch_pr: bool,
    /// --no-watch-pr: the run does not watch its pull request, whatever the workflow's watch_pr says. With neither
    /// flag, the workflow's watch_pr decides.
    pub no_watch_pr: bool,
    /// --answer-reviews: a run that watches its pull request also answers its review threads
    /// (RunState::answer_reviews), whatever the workflow's answer_reviews says.
    pub answer_reviews: bool,
    /// --no-answer-reviews: the run answers no review thread, whatever the workflow's answer_reviews says. With
    /// neither flag, the workflow's answer_reviews decides.
    pub no_answer_reviews: bool,
    /// --review-bot, each one given, in order: the bots whose review threads the run answers
    /// (RunState::review_bots) in place of the workflow's review_bots; empty leaves those.
    pub review_bots: Vec<String>,
}

/// `run`'s flags and arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunArgs {
    /// Where the project is.
    pub target: Target,
    /// How the run goes, each unset one at its default.
    pub settings: Settings,
    /// What the run is started with.
    pub starts: Starts,
    /// What to build, never blank; None only with spec, whose title is then the task, or with issue, which is then the
    /// task.
    pub task: Option<String>,
    /// --spec: the spec file, on this machine, that the run starts from instead of an interview.
    pub spec: Option<String>,
    /// --issue: the number of the GitHub issue the run's task is taken from (start::issue_task), never given with task
    /// or spec.
    pub issue: Option<u64>,
    /// --issue-as-spec, hidden, given only with issue: the issue's task is also the spec the run starts from, as with
    /// --spec, so that it skips the interview; drain's, for a run of an issue (drain::issues).
    pub issue_as_spec: bool,
    /// --no-pr: leave the change uncommitted instead of opening a pull request.
    pub no_pr: bool,
    /// --run-id, hidden: the id the run takes instead of a new one, in new_run_id's format (run_id_arg checks it), as
    /// serve's POST /run gives it so that it can wait for that run; None for a new one.
    pub run_id: Option<String>,
}

/// `drain`'s flags and arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrainArgs {
    /// The flags each run drain starts is given, as run --spec runs its spec: their task, spec and issue None, and
    /// no_pr false, since each run opens a pull request.
    pub run: RunArgs,
    /// What drain runs.
    pub backlog: DrainBacklog,
    /// --dry-run: print what would change and run, and write, run and delete nothing.
    pub dry_run: bool,
    /// -j/--jobs: the most runs drain keeps going at once, at least 1; above 1 only with run's --worktree
    /// (check_flag_values).
    pub jobs: usize,
}

/// What a drain runs: the specs in a directory or the issues with a label, never both in one drain, since neither
/// ever waits on the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DrainBacklog {
    /// DIR: the directory of specs, on this machine, each DIR/<slug>/spec.md with its tickets (drain::queue);
    /// DRAIN_DIR unless given.
    Specs(String),
    /// --issues LABEL: the open issues with this label of the repository gh finds in the project (drain::issues).
    Issues(String),
}

/// `resume`'s flags and arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumeArgs {
    /// Where the project is, and the machine this resume addresses, which the run then saves.
    pub target: Target,
    /// The run's settings this resume changes; each unset one keeps the saved one.
    pub settings: Settings,
    /// The run's id, or the key at its end.
    pub run_ref: String,
    /// --force: take over a run that still looks alive.
    pub force: bool,
    /// --quality-gate local: turn the run's gate on.
    pub quality_gate: bool,
    /// --no-quality-gate: turn the run's gate off for good.
    pub no_quality_gate: bool,
    /// --watch-pr: have the run watch its pull request, as run --watch-pr does.
    pub watch_pr: bool,
    /// --no-watch-pr: have the run stop watching its pull request, or not start.
    pub no_watch_pr: bool,
    /// --no-pr: end the run with its branch pushed and no pull request. Unlike run's (RunArgs::no_pr), which leaves
    /// the change uncommitted.
    pub no_pr: bool,
    /// --answer-reviews: have the run's watch answer review threads, as run --answer-reviews does.
    pub answer_reviews: bool,
    /// --no-answer-reviews: have the run's watch stop answering review threads.
    pub no_answer_reviews: bool,
    /// --review-bot, each one given, in order: the bots the run's watch answers in place of the saved ones; empty
    /// keeps those.
    pub review_bots: Vec<String>,
}

impl Command {
    /// Where the project is, as the human gave it; None for workflows and serve, which take no --machine or --cwd.
    pub fn target(&self) -> Option<&Target> {
        match self {
            Command::Run(a) => Some(&a.target),
            Command::Resume(a) => Some(&a.target),
            Command::Drain(a) => Some(&a.run.target),
            Command::Runs(target, _)
            | Command::Refresh(target, _)
            | Command::Close { target, .. }
            | Command::Forget { target, .. }
            | Command::Doctor { target, .. } => Some(target),
            Command::Workflows(_) | Command::Serve { .. } => None,
        }
    }

    /// Whether the command was given --dry-run: it says what it would do and changes nothing.
    pub fn dry_run(&self) -> bool {
        match self {
            Command::Drain(a) => a.dry_run,
            Command::Close { dry_run, .. }
            | Command::Forget { dry_run, .. }
            | Command::Runs(_, RunsCommand::Prune { dry_run }) => *dry_run,
            _ => false,
        }
    }

    /// The run's settings as the flags give them; None for a command that starts no run.
    pub fn settings(&self) -> Option<&Settings> {
        match self {
            Command::Run(a) => Some(&a.settings),
            Command::Resume(a) => Some(&a.settings),
            Command::Drain(a) => Some(&a.run.settings),
            _ => None,
        }
    }
}

impl RunArgs {
    /// The command line, after the program's name, that parse_args reads back as these args: `run`, then each flag
    /// that is set, each with its value as one `--flag=value` word so that a value starting with `-` stays a value
    /// (--acp among them, unlike Target::flags), then `--` and the task when there is one. A flag at its default is
    /// left out, except --workflow, given unless --workflow-file is.
    pub fn argv(&self) -> Vec<String> {
        let mut argv = vec!["run".to_string()];
        let mut valued = |name: &str, operand: Option<String>| {
            argv.extend(operand.map(|operand| format!("--{name}={operand}")));
        };
        let (t, s, st) = (&self.target, &self.settings, &self.starts);
        valued("machine", t.machine.clone());
        valued("cwd", t.cwd.clone());
        valued("max-rounds", s.max_rounds.map(|n| n.to_string()));
        valued("timeout", s.timeout.map(|n| n.to_string()));
        valued("permission-mode", s.permission_mode.clone());
        valued("model", s.model.clone());
        for (role, model) in &s.label_models {
            valued(&format!("{role}-model"), Some(model.clone()));
        }
        for (role, model) in &s.role_model {
            valued("role-model", Some(format!("{role}={model}")));
        }
        valued("agent", s.agent.clone());
        for (role, kind) in &s.role_agent {
            valued("role-agent", Some(format!("{role}={kind}")));
        }
        valued("max-quality-rounds", s.max_quality_rounds.map(|n| n.to_string()));
        valued("max-watch-fixes", s.max_watch_fixes.map(|n| n.to_string()));
        valued("workflow", st.workflow_file.is_none().then(|| st.workflow.clone()));
        valued("workflow-file", st.workflow_file.clone());
        valued("quality-gate", st.quality_gate.then(|| LOCAL_GATE.to_string()));
        valued("spec", self.spec.clone());
        valued("issue", self.issue.map(|n| n.to_string()));
        valued("run-id", self.run_id.clone());
        let switches = [
            (self.issue_as_spec, "--issue-as-spec"),
            (t.acp, "--acp"),
            (st.worktree, "--worktree"),
            (st.watch_pr, "--watch-pr"),
            (st.no_watch_pr, "--no-watch-pr"),
            (self.no_pr, "--no-pr"),
        ];
        argv.extend(switches.into_iter().filter(|(on, _)| *on).map(|(_, flag)| flag.to_string()));
        if let Some(task) = &self.task {
            argv.extend(["--".to_string(), task.clone()]);
        }
        argv
    }
}

impl Target {
    /// The --machine and --cwd flags as the human gave them, to repeat in a command the human is told to run; never
    /// --acp, which is serve's, not the human's.
    pub fn flags(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(machine) = &self.machine {
            out.extend(["--machine".to_string(), machine.clone()]);
        }
        if let Some(cwd) = &self.cwd {
            out.extend(["--cwd".to_string(), cwd.clone()]);
        }
        out
    }
}

/// What the human wrote after the program's name, read: the Command, or the clap error that ends the program instead.
///
/// The error is a usage error (exit status 2, its text naming the problem, for clap's print), or the help a --help
/// or the version a --version asked for (exit status 0). The usage error and the help name the program as
/// super::program_name does, the version as PROGRAM. config is where the workflow files that --workflow offers
/// are.
pub fn parse_args(argv: impl IntoIterator<Item = OsString>, config: &ConfigDir) -> Result<Command, clap::Error> {
    let mut p = parser(config);
    let matches = p.try_get_matches_from_mut(std::iter::once(OsString::from(super::program_name())).chain(argv))?;
    let command = match matches.subcommand() {
        Some(("run", m)) => Command::Run(RunArgs {
            target: target(m),
            settings: settings(m),
            starts: starts(m),
            task: string(m, "task"),
            spec: string(m, "spec"),
            issue: m.get_one::<u64>("issue").copied(),
            issue_as_spec: m.get_flag("issue-as-spec"),
            no_pr: m.get_flag("no-pr"),
            run_id: string(m, "run-id"),
        }),
        Some(("drain", m)) => Command::Drain(DrainArgs {
            run: RunArgs {
                target: target(m),
                settings: settings(m),
                starts: starts(m),
                task: None,
                spec: None,
                issue: None,
                issue_as_spec: false,
                no_pr: false,
                run_id: None,
            },
            backlog: match string(m, "issues") {
                Some(label) => DrainBacklog::Issues(label),
                None => DrainBacklog::Specs(string(m, "dir").unwrap_or_else(|| DRAIN_DIR.to_string())),
            },
            dry_run: m.get_flag("dry-run"),
            jobs: m.get_one::<usize>("jobs").copied().unwrap_or(1),
        }),
        Some(("refresh", m)) => Command::Refresh(target(m), string(m, "run_ref")),
        Some(("doctor", m)) => Command::Doctor {
            target: target(m),
            setup_gate: m.get_flag("setup-gate"),
            pin_gate: m.get_one::<String>("pin-gate").cloned(),
        },
        Some(("resume", m)) => Command::Resume(ResumeArgs {
            target: target(m),
            settings: settings(m),
            run_ref: string(m, "run_ref").unwrap_or_default(),
            force: m.get_flag("force"),
            quality_gate: m.contains_id("quality-gate"),
            no_quality_gate: m.get_flag("no-quality-gate"),
            watch_pr: m.get_flag("watch-pr"),
            no_watch_pr: m.get_flag("no-watch-pr"),
            no_pr: m.get_flag("no-pr"),
            answer_reviews: m.get_flag("answer-reviews"),
            no_answer_reviews: m.get_flag("no-answer-reviews"),
            review_bots: review_bots(m),
        }),
        Some(("list", m)) => {
            Command::Runs(target(m), RunsCommand::List { json: m.get_flag("json"), pr_state: m.get_flag("pr-state") })
        }
        Some(("metrics", m)) => Command::Runs(target(m), RunsCommand::Metrics),
        Some(("show", m)) => Command::Runs(target(m), RunsCommand::Show(string(m, "run_ref").unwrap_or_default())),
        Some(("prune", m)) => Command::Runs(target(m), RunsCommand::Prune { dry_run: m.get_flag("dry-run") }),
        Some(("close", m)) => {
            Command::Close { target: target(m), run_ref: string(m, "run_ref"), dry_run: m.get_flag("dry-run") }
        }
        Some(("forget", m)) => {
            Command::Forget { target: target(m), run_ref: string(m, "run_ref"), dry_run: m.get_flag("dry-run") }
        }
        Some(("workflows", m)) => Command::Workflows(string(m, "workflow")),
        Some(("serve", m)) => Command::Serve {
            origins: m.get_many::<String>("origin").into_iter().flatten().cloned().collect(),
            run_program: string(m, "run-program"),
            until_stdin_closes: m.get_flag("until-stdin-closes"),
        },
        _ => unreachable!("clap requires one of the subcommands parser defines"),
    };
    // The errors below are the subcommand's, so that each shows its usage, as clap's own do, not the program's.
    let sub = matches.subcommand_name().and_then(|name| p.find_subcommand_mut(name));
    let sub = sub.expect("clap matched one of the subcommands parser defines");
    check_spec_args(&matches, sub)?;
    if let Command::Runs(_, RunsCommand::List { json: false, pr_state: true }) = command {
        return Err(sub.error(ErrorKind::MissingRequiredArgument, "--pr-state needs --json"));
    }
    check_flag_values(&command, sub)?;
    Ok(command)
}

/// The program's parser: its subcommands with their flags and help.
pub fn parser(config: &ConfigDir) -> clap::Command {
    let run = clap::Command::new("run")
        .about("Run the handoff workflow for a task")
        .args(target_args())
        .args(settings_args())
        .args(starts_args(config))
        .arg(Arg::new("task").value_parser(task_arg).help(
            "What to build, as you would tell the Spec Collector; optional with --spec, which then takes the \
             spec's title, and not given with --issue, whose issue is the task",
        ))
        // Run only: a resumed run already has its spec.
        .arg(Arg::new("spec").long("spec").value_name("FILE").help(
            "Skip the interview: copy the spec at FILE, on this machine, into the run as the first step's file, and \
             start at the step after it. Needs a workflow whose first step writes the spec, as default's does",
        ))
        // Run only: a resumed run already has its task.
        .arg(
            Arg::new("issue")
                .long("issue")
                .value_name("N")
                .value_parser(clap::value_parser!(u64).range(1..))
                .conflicts_with_all(["task", "spec"])
                .help(
                    "Take the task from issue N of the repository gh finds here: its title and body if its author \
                     has write access, then the comments of those who have, oldest first. A closed issue is \
                     refused, and so is one whose author has no write access until a writer comments on it. The \
                     pull request says it closes the issue",
                ),
        )
        // Not resume's --no-pr, which pushes the branch: a resumed run may already be on it, its change committed.
        .arg(Arg::new("no-pr").long("no-pr").action(ArgAction::SetTrue).conflicts_with("watch-pr").help(
            "Leave the change uncommitted in the working tree and the workspace open, instead of opening a pull \
             request",
        ))
        // Hidden: serve's, so that it knows the id of the run it starts (crate::serve, POST /run).
        .arg(Arg::new("run-id").long("run-id").value_name("ID").value_parser(run_id_arg).hide(true))
        // Hidden: drain's, for a run of an issue (RunArgs::issue_as_spec).
        .arg(Arg::new("issue-as-spec").long("issue-as-spec").action(ArgAction::SetTrue).hide(true));
    let resume = clap::Command::new("resume")
        .about("Continue a run whose orchestrator has stopped")
        .long_about(
            "Continue a run whose orchestrator has stopped. A settings flag overrides what the run was started \
             with; an unset one keeps it, not the default shown.",
        )
        .args(target_args())
        .args(settings_args())
        .arg(run_ref_arg().required(true))
        .arg(Arg::new("force").long("force").action(ArgAction::SetTrue).help("Take over a run that still looks alive"))
        // Hidden and refused by check_spec_args: a resumed run keeps its spec, and an abbreviation of --spec-model
        // must not be taken for it.
        .arg(Arg::new("spec").long("spec").num_args(0..=1).default_missing_value("").hide(true))
        .arg(quality_gate_arg().conflicts_with("no-quality-gate").help(
            "Turn the local quality gate on, as run --quality-gate local has it, for a run started without it; \
                 a Builder report not yet judged is judged before the Reviewer starts, and otherwise the gate starts \
                 at the Builder's next turn. A run started on the Jenkins gate, removed in 0.72.0, resumes on the \
                 local gate without it",
        ))
        .arg(Arg::new("no-quality-gate").long("no-quality-gate").action(ArgAction::SetTrue).help(
            "Turn the run's quality gate off for good; an analysis under way is dropped, and the Reviewer is told \
             what the gate last found",
        ))
        .arg(watch_pr_arg().conflicts_with("no-watch-pr"))
        .arg(
            Arg::new("no-watch-pr")
                .long("no-watch-pr")
                .action(ArgAction::SetTrue)
                .help("Stop watching the run's pull request, or never start: a run in its watch ends done"),
        )
        .arg(
            Arg::new("no-pr")
                .long("no-pr")
                .action(ArgAction::SetTrue)
                .conflicts_with_all(["watch-pr", "answer-reviews"])
                .help(
                    "End the run with its branch pushed and no pull request, as when gh cannot open one for its origin; \
                     later resumes keep to it. Refused for a run whose pull request is open, or started with --no-pr",
                ),
        )
        .arg(answer_reviews_arg().conflicts_with("no-answer-reviews"))
        .arg(Arg::new("no-answer-reviews").long("no-answer-reviews").action(ArgAction::SetTrue).help(
            "Stop answering the pull request's review threads: a review round not yet pushed is given up, one \
                     pushed still posts its replies",
        ))
        .arg(review_bot_arg());
    let list = clap::Command::new("list")
        .about("List the runs in the project directory")
        .long_about("List the runs in the project directory: each run's id, phase, round and outcome, and its task.")
        .args(target_args())
        .arg(Arg::new("json").long("json").action(ArgAction::SetTrue).help(format!(
            "Print one JSON document instead, {{\"version\": {RUN_RECORD_VERSION}, \"runs\": [...]}}, with a record \
             of each run's state"
        )))
        .arg(
            Arg::new("pr-state")
                .long("pr-state")
                .action(ArgAction::SetTrue)
                .help("With --json, ask gh for the state of each run's pull request, one call per run"),
        );
    let metrics = clap::Command::new("metrics")
        .about("Print the metrics of every run that is done, a JSON line each")
        .long_about(format!(
            "Print the {METRICS_FILE} of every run in the project directory that is done, one JSON object per line, \
             oldest run first, for jq or a spreadsheet: its outcome, roles, turns with their times and tokens, and \
             quality rounds. A run that is not done has none and is left out."
        ))
        .args(target_args());
    let show = clap::Command::new("show")
        .about("Print one run in full: its state, files and last review")
        .long_about(
            "Print one run: its line as list shows it and its whole task, its workflow, branch, issue and pull request, \
             each role's agent, the files in its run directory, and the last review.",
        )
        .args(target_args())
        .arg(run_ref_arg().required(true));
    let prune = clap::Command::new("prune")
        .about("Delete the branches of runs whose pull request is done")
        .long_about(format!(
            "Delete the branch of each run whose pull request is merged, or closed for {} days, locally and on \
             {REMOTE}, and print what became of each. A branch with commits its pull request lacks, or one checked \
             out, is kept. Every run that opens a pull request does this first, except for branches kept before.",
            CLOSED_BRANCH_GRACE / 86400
        ))
        .args(target_args())
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Print what would be deleted, and delete nothing"),
        );
    let close = clap::Command::new("close")
        .about("Clean up after a finished or failed run, or all of them: workspace, worktree and branch")
        .long_about(
            "Clean up after a run that is finished, failed or stale, and record it in the run's state, so that \
             resume refuses it. Closes the run's herdr workspace and deletes its local refs. A failed or stale \
             --worktree run also loses its worktree, uncommitted changes included, which are listed first, and its \
             branch, unless that has commits beyond the run's base. A finished run keeps its worktree; an in-place \
             run keeps its checkout and branch. A running run is refused. With --all, every run of the project in \
             turn: a running run, or one whose state cannot be read, is skipped and named, one already closed is \
             counted, and a run that fails to close does not stop the others but makes the exit status 1. Run \
             directories stay, so list and show still show closed runs until forget deletes them.",
        )
        .args(target_args())
        .arg(run_ref_arg())
        .arg(
            Arg::new("all")
                .long("all")
                .action(ArgAction::SetTrue)
                .help("Every finished, failed and stale run; a running one, the desktop app's too, is skipped"),
        )
        .group(ArgGroup::new("runs").args(["run_ref", "all"]).required(true))
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Print what closing would do, the worktree's uncommitted files included, and change nothing"),
        );
    let forget = clap::Command::new("forget")
        .about("Delete a closed run's directory, or every closed run's, keeping their metrics")
        .long_about(
            "Delete the run directory of a closed run, so that list, show and the app no longer show it. Its line of \
             metrics is kept first, in .octoflow-ai/metrics-archive.jsonl, so metrics prints the same as before. A \
             run that is not closed is refused: close it first. So is a closed run whose branch and worktree prune \
             has yet to delete, as its state is how prune finds them: run prune after its pull request is merged or \
             closed. With --all, every closed run in turn: a run refused alone is counted and left, one whose state \
             cannot be read is skipped and named, and a run whose directory cannot be deleted does not stop the \
             others but makes the exit status 1.",
        )
        .args(target_args())
        .arg(run_ref_arg())
        .arg(Arg::new("all").long("all").action(ArgAction::SetTrue).help("Every closed run"))
        .group(ArgGroup::new("runs").args(["run_ref", "all"]).required(true))
        .arg(
            Arg::new("dry-run")
                .long("dry-run")
                .action(ArgAction::SetTrue)
                .help("Print which run directories would be deleted, and delete nothing"),
        );
    let workflows = clap::Command::new("workflows")
        .about("List the workflows, or print one as a workflow file")
        .long_about(format!(
            "Without WORKFLOW, list the workflows `run --workflow` offers: the built-in ones and the workflow files \
             in {}. With it, print that workflow, or the file at that path, as a workflow file, a starting point \
             for your own.",
            config.workflows_dir()
        ))
        .arg(Arg::new("workflow").value_name("WORKFLOW").help("A workflow's name, or a file's path"));
    let drain = clap::Command::new("drain")
        .about("Run every ready spec in a directory, or every issue with a label, one pull request each")
        .long_about(format!(
            "Run each DIR/<slug>/spec.md whose header says {SPEC_READY} and whose blockers are {SPEC_DONE}, one after \
             another, as run --spec runs it, and record each in the spec's header: {SPEC_IN_REVIEW} with its pull \
             request, or {SPEC_FOR_HUMAN}, which stops the drain. First it marks {SPEC_DONE} each spec whose pull \
             request has merged, and refreshes the runs of {SPEC_IN_REVIEW} and {SPEC_FOR_HUMAN} specs as the refresh \
             command does, moving a {SPEC_FOR_HUMAN} spec whose approved pull request no longer conflicts to \
             {SPEC_IN_REVIEW}. Exits 0 once no spec is {SPEC_READY}, and {EXIT_WAITING} when the ones left have \
             blockers that are not {SPEC_DONE}. A {SPEC_READY} spec with tickets, DIR/<slug>/issues/<NN>-<name>.md, \
             is not run itself: each of its {SPEC_READY} tickets is, in number order, once the tickets on its Blocked \
             by: line are {TICKET_RESOLVED}, moving as a spec does but to `{TICKET_RESOLVED} (PR #<n> merged)`; the \
             spec is marked {SPEC_DONE} once each ticket is {TICKET_RESOLVED} or {TICKET_WONTFIX}. A ticket whose \
             blockers cannot be read, form a cycle of tickets, or include a {TICKET_WONTFIX} one, is held for the \
             human, as is a spec blocked by a {TICKET_WONTFIX} spec or with a ticket drain cannot read (its status \
             missing or unknown, say), with its tickets; drain runs the rest and then exits {EXIT_ERROR}, and \
             --dry-run, which lists them too, exits {EXIT_ERROR} as well. A status is \
             read by its first word. With --watch-pr, each run watches its pull request until it is merged and \
             built before the next spec takes its place. With --jobs N above 1 and --worktree, up to N runs go at once, each \
             started once what it waits for is done; once one stops the drain, none more starts, and drain waits for \
             those running and records them. With --issues LABEL, it runs the open issues with that label instead, \
             recording nothing on them: GitHub and the runs are their record; it exits as it does for specs."
        ))
        .args(target_args())
        .args(settings_args())
        .args(starts_args(config))
        .arg(
            Arg::new("dir")
                .value_name("DIR")
                .help(format!("The directory of specs, on this machine; default {DRAIN_DIR}")),
        )
        .arg(
            Arg::new("issues")
                .long("issues")
                .value_name("LABEL")
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .conflicts_with("dir")
                .help(
                    "Run the open issues with LABEL of the repository gh finds here instead of specs, oldest first, \
                     each as run --issue takes it but as its spec, with no interview, its pull request closing it. \
                     An issue GitHub marks blocked by an open issue waits; one with a run that is not closed, or \
                     with an open pull request that closes it, is skipped; one with a failed run stops drain until \
                     that run is closed or forgotten. Writes nothing on any issue",
                ),
        )
        .arg(Arg::new("dry-run").long("dry-run").action(ArgAction::SetTrue).help(
            "Print the changes to the specs' and tickets' status and the specs, tickets or issues it would run, in \
             order, and write, run and delete nothing; with --jobs above 1, also those it would start at once",
        ))
        .arg(
            Arg::new("jobs")
                .short('j')
                .long("jobs")
                .value_name("N")
                .value_parser(clap::builder::RangedU64ValueParser::<usize>::new().range(1..))
                .default_value("1")
                .help(
                    "Runs to keep going at once, each starting as soon as what it waits for is done; above 1 needs \
                     --worktree, gives the runs no terminal input and prefixes each line a run prints with [<slug>]",
                ),
        )
        // Hidden and refused by check_spec_args, as for resume.
        .arg(Arg::new("spec").long("spec").num_args(0..=1).default_missing_value("").hide(true));
    let refresh = clap::Command::new("refresh")
        .about("Clear a resolved conflict from a run's pull request")
        .long_about(format!(
            "For a finished run whose pull request was opened as a draft over conflicts with its base, ask gh whether \
             it merges cleanly now. If it does, remove the conflict warning from its description, keeping every \
             other edit, mark it ready for review if the run approved or finished, and forget the conflicts in the \
             run's state; a pull request merged or closed only has its run's conflicts forgotten. Without RUN, every \
             finished run with a pull request and conflicts. Prints a line per run. Exit status 0 when each conflict \
             is cleared or forgotten, {EXIT_WAITING} when a pull request still conflicts or GitHub has not computed \
             whether it does."
        ))
        .args(target_args())
        .arg(run_ref_arg().help(format!("{RUN_REF_HELP}; default: every such run")));
    let doctor = clap::Command::new("doctor")
        .about("Check what a run needs, and say what to run for each that is missing")
        .long_about(format!(
            "Check what a run needs where the agents run, on this machine or with --machine on that one: herdr {} or \
             later and a way to reach it, each harness's CLI, taking the flags of each permission mode a run \
             maps for it, fresh and resumed, where that CLI refuses an unknown flag even when asked its version, \
             and its herdr integration, git {} or later, gh logged in, gitleaks, and with --cwd a git checkout \
             with an {REMOTE}, on GitHub for a run that opens a pull request, then what --quality-gate local \
             needs and which gate release judges the project. Prints a \
             line each, ok, missing, or warn for one only some runs need, with a fix under each that is not ok. \
             Installs nothing and writes nothing into the project, unless --setup-gate asks it to write the local \
             quality gate's files there; checking the gate makes the gate's cache directory, as a gated run does. Exit status 0 when nothing is missing and any setup succeeded, {EXIT_ERROR} otherwise.",
            dotted(&HERDR_MIN_VERSION),
            dotted(&GIT_MIN_VERSION)
        ))
        .args(target_args())
        .arg(Arg::new("setup-gate").long("setup-gate").action(ArgAction::SetTrue).help(
            "After the checks, write at the project's top level what --quality-gate local reads, where missing: a \
             gate.toml whose test commands are guessed from the project's kind, and with --pin-gate ci/gate.pin. A \
             file already there is kept. Without a pin a run is judged by the gate release built into the octoflow \
             that started its first quality round. Nothing is committed: a run's gate reads them from its base commit",
        ))
        .arg(
            Arg::new("pin-gate")
                .long("pin-gate")
                .value_name("VERSION")
                .requires("setup-gate")
                .help(
                    "With --setup-gate, also write ci/gate.pin, holding the project at octoflow-gate VERSION, 0.7.0 \
                     or later, however octoflow is updated; deleting the file makes it follow octoflow's built-in \
                     release again. A VERSION other than the built-in one has its sha256 fetched from its GitHub \
                     release",
                ),
        );
    let serve = clap::Command::new("serve")
        .about("Serve the runs of any project over HTTP on 127.0.0.1, and start new ones, for the desktop app")
        .long_about(
            "Serve the runs of any project on this machine: the run records list --json prints, each run's files \
             and their contents, and a stream of events as they change; message a run's agents and answer what they \
             ask; and start or resume a run, in the background, its agents over ACP. Prints one JSON line, {\"url\": ..., \"token\": ...}, then serves on a \
             free port of 127.0.0.1 until SIGINT or SIGTERM, and exits 0. Every request needs the token.",
        )
        .arg(Arg::new("origin").long("origin").value_name("ORIGIN").action(ArgAction::Append).help(
            "Also answer requests from this origin, such as the desktop app's webview, tauri://localhost; repeatable",
        ))
        // The desktop app's: its AppImage file, while the app runs from the AppImage's mount.
        .arg(
            Arg::new("run-program")
                .long("run-program")
                .value_name("PATH")
                .value_parser(clap::builder::NonEmptyStringValueParser::new())
                .hide(true),
        )
        // The desktop app's: the pipe it gives as standard input ends when the app does, however the app ends.
        .arg(Arg::new("until-stdin-closes").long("until-stdin-closes").action(ArgAction::SetTrue).hide(true));
    clap::Command::new(PROGRAM)
        .about(
            "Role-based handoff between agent sessions in herdr, each role in the harness of its choice; by default \
             Spec Collector -> Builder -> Reviewer, all in Claude Code.",
        )
        .version(crate::VERSION)
        // Help wraps to the terminal's width, but no wider: longer lines are hard to read.
        .max_term_width(100)
        .subcommand_required(true)
        .arg_required_else_help(true)
        // An unambiguous abbreviation of a long flag names that flag.
        .infer_long_args(true)
        // The last of a flag given twice counts, where clap would refuse it.
        .subcommands(
            [run, resume, list, metrics, show, prune, drain, close, forget, refresh, workflows, doctor, serve]
                .map(|c| c.args_override_self(true)),
        )
}

/// What a RUN argument takes.
const RUN_REF_HELP: &str = "The run id, or the six-character key at its end";

/// The RUN argument of every command that takes one, optional unless the command requires it. A blank one, empty or
/// only whitespace, is a usage error; whether any other names a run is the command's to find out.
fn run_ref_arg() -> Arg {
    Arg::new("run_ref").value_name("RUN").help(RUN_REF_HELP).value_parser(|text: &str| {
        if text.trim().is_empty() {
            Err("it is blank; give the run id, or the six-character key at its end")
        } else {
            Ok(text.to_string())
        }
    })
}

/// --machine, --cwd and the hidden --acp (Target::acp).
fn target_args() -> Vec<Arg> {
    vec![
        Arg::new("machine").long("machine").help("Saved herdr machine to run the agents on"),
        Arg::new("cwd").long("cwd").help("Project directory (on the machine, if --machine is given)"),
        Arg::new("acp").long("acp").action(ArgAction::SetTrue).conflicts_with("machine").hide(true),
    ]
}

/// The flags of Settings.
fn settings_args() -> Vec<Arg> {
    let number = || clap::value_parser!(i64);
    let mut args = vec![
        Arg::new("max-rounds")
            .long("max-rounds")
            .value_parser(number())
            .allow_negative_numbers(true)
            .help(format!("Review rounds before giving up (default {DEFAULT_MAX_ROUNDS})")),
        Arg::new("timeout").long("timeout").value_parser(number()).allow_negative_numbers(true).help(format!(
            "Seconds a Builder or Reviewer turn may take, 0 or less for no limit (default {DEFAULT_TURN_TIMEOUT})"
        )),
        Arg::new("permission-mode").long("permission-mode").help(
            "Permission mode for every role, by Claude Code's names, e.g. auto or acceptEdits. claude takes any as \
             it is. agy gets nothing for default, --mode accept-edits for acceptEdits, \
             --dangerously-skip-permissions for bypassPermissions and --mode plan for plan; codex nothing for \
             default, --sandbox workspace-write --ask-for-approval on-request for acceptEdits, --dangerously-bypass-approvals-and-sandbox for bypassPermissions \
             and --sandbox read-only for plan. Any other mode, and every mode for opencode and pi, is not passed, \
             and the log says so",
        ),
        Arg::new("model")
            .long("model")
            .help("Model for every role, passed to its harness as --model, e.g. sonnet or claude-opus-5-5"),
    ];
    for (role, label) in ROLE_LABELS {
        args.push(
            Arg::new(format!("{role}-model"))
                .long(format!("{role}-model"))
                .value_name("MODEL")
                .help(format!("Model for the {label}; overrides --model")),
        );
    }
    args.extend([
        Arg::new("role-model")
            .long("role-model")
            .value_name("ROLE=MODEL")
            .action(ArgAction::Append)
            .value_parser(role_model_arg)
            .help(
                "Model for one role of the workflow, by its key; overrides --model and the workflow's own model for \
                 it; repeatable",
            ),
        Arg::new("agent").long("agent").value_name("KIND").value_parser(agent_arg).help(
            format!(
                "Agent harness for every role, one of {}; overrides the agent key of a role in the workflow file \
                 (default {DEFAULT_HARNESS}). Each harness a run uses needs its CLI on PATH and its herdr \
                 integration (`octoflow doctor` names it) where the agents run",
                HARNESS_NAMES.join(", ")
            ),
        ),
        Arg::new("role-agent")
            .long("role-agent")
            .value_name("ROLE=KIND")
            .action(ArgAction::Append)
            .value_parser(role_agent_arg)
            .help("Agent harness for one role of the workflow, by its key; overrides --agent; repeatable"),
        Arg::new("max-quality-rounds")
            .long("max-quality-rounds")
            .value_name("N")
            .value_parser(number())
            .allow_negative_numbers(true)
            .help(format!(
                "With --quality-gate: quality gate analyses per review round before the Reviewer gets the change anyway \
                 (default {DEFAULT_MAX_QUALITY_ROUNDS})"
            )),
        Arg::new("max-watch-fixes")
            .long("max-watch-fixes")
            .value_name("N")
            .value_parser(number())
            .allow_negative_numbers(true)
            .help(format!(
                "With --watch-pr: times the watch has the Builder fix a failing check or a conflict with the base, \
                 or answer review threads (--answer-reviews), committing and pushing on top, before such a cause \
                 fails the run; 0 fails it at the first (default {DEFAULT_MAX_WATCH_FIXES})"
            )),
    ]);
    args
}

/// The Starts in m.
fn starts(m: &ArgMatches) -> Starts {
    Starts {
        workflow: string(m, "workflow").unwrap_or_else(|| "default".to_string()),
        workflow_file: string(m, "workflow-file"),
        worktree: m.get_flag("worktree"),
        quality_gate: m.contains_id("quality-gate"),
        watch_pr: m.get_flag("watch-pr"),
        no_watch_pr: m.get_flag("no-watch-pr"),
        answer_reviews: m.get_flag("answer-reviews"),
        no_answer_reviews: m.get_flag("no-answer-reviews"),
        review_bots: review_bots(m),
    }
}

/// The --review-bot logins in m, in the order given.
fn review_bots(m: &ArgMatches) -> Vec<String> {
    m.get_many::<String>("review-bot").into_iter().flatten().cloned().collect()
}

/// The flags of Starts. --workflow offers the workflows in config, or the built-in ones where that cannot be listed,
/// as the workflows command then says why.
fn starts_args(config: &ConfigDir) -> Vec<Arg> {
    let offered = workflow_names(config).unwrap_or_else(|_| WORKFLOWS.iter().map(|n| n.to_string()).collect());
    let workflows_dir = config.workflows_dir();
    vec![
        Arg::new("workflow")
            .long("workflow")
            .value_parser(PossibleValuesParser::new(offered))
            .conflicts_with("workflow-file")
            .help(format!(
                "The roles and handoffs the run goes through: a built-in workflow or one in {workflows_dir} \
                 (default default); see the workflows command. With --spec, and for drain, its first step must write \
                 the spec"
            )),
        Arg::new("workflow-file")
            .long("workflow-file")
            .value_name("FILE")
            .help("Like --workflow, for the workflow file at FILE, on this machine"),
        Arg::new("worktree").long("worktree").action(ArgAction::SetTrue).help(
            "Build in a git worktree of the run's own, .octoflow-ai/worktrees/<key>, from origin's version of the \
             checked-out branch, instead of in the checkout itself, which then need not be clean and stays free to \
             use. Needs a branch checked out and an origin. The worktree is removed once the pull request is open; \
             when the run fails, or for run --no-pr, it stays",
        ),
        quality_gate_arg().help(
            "After each Builder turn, have the quality gate, octoflow-gate, judge the change and send the findings \
             back to the Builder: `local`, the only value since the Jenkins gate was removed in 0.72.0, runs the \
             release the run's base pins in ci/gate.pin here, on Linux x86_64, as you and with no sandbox",
        ),
        watch_pr_arg().conflicts_with("no-watch-pr"),
        Arg::new("no-watch-pr")
            .long("no-watch-pr")
            .action(ArgAction::SetTrue)
            .help("Do not watch the pull request, though the workflow's watch_pr = true asks to"),
        answer_reviews_arg().conflicts_with("no-answer-reviews"),
        Arg::new("no-answer-reviews")
            .long("no-answer-reviews")
            .action(ArgAction::SetTrue)
            .help("Do not answer review threads, though the workflow's answer_reviews = true asks to"),
        review_bot_arg(),
    ]
}

/// The --review-bot flag of run, drain and resume.
fn review_bot_arg() -> Arg {
    Arg::new("review-bot")
        .long("review-bot")
        .value_name("LOGIN")
        .action(ArgAction::Append)
        .value_parser(bot_login_arg)
        .help(
            "For a run that answers reviews (--answer-reviews): also answer review threads the bot LOGIN opened, the \
             comment that opens one counted as a writer's, though not the bot's replies. LOGIN is as GitHub's GraphQL \
             API names it, the app's slug, such as copilot-pull-request-reviewer; a trailing [bot], as GitHub's pages \
             show it, is ignored. No bot's comment counts unless named. Repeat for more bots; given, the flags \
             replace the workflow's review_bots, or for resume the run's. Saved with the run even while it does not \
             answer reviews, for a resume --answer-reviews",
        )
}

/// The --answer-reviews flag of run, drain and resume.
fn answer_reviews_arg() -> Arg {
    Arg::new("answer-reviews").long("answer-reviews").action(ArgAction::SetTrue).help(
        "With --watch-pr: also answer the pull request's unresolved review threads where someone with write access \
         to the repository commented since the run last replied. The Builder fixes, declines or asks in each, in a \
         review round that counts toward --max-watch-fixes, and sees only the comments of people with write \
         access; the run pushes what changed, then replies in each thread, naming the run and round, and never \
         resolves one",
    )
}

/// The --watch-pr flag of run, drain and resume.
fn watch_pr_arg() -> Arg {
    Arg::new("watch-pr").long("watch-pr").action(ArgAction::SetTrue).help(
        "Once the pull request is open, keep the run going until it is merged and its merge commit's checks pass, \
         looking every minute, and end it done then. A failing check or a conflict with the base the Builder fixes, \
         in a worktree of its own, up to --max-watch-fixes times; past that, or when the pull request is closed \
         unmerged or the merge commit's checks fail, the run fails. A failed watch is resumed with resume",
    )
}

/// The --quality-gate flag of run, drain and resume, whose one value is LOCAL_GATE. Any other is a usage error worded
/// for both a typo and an old Jenkins job name, which nothing tells apart: it quotes the value as unknown and names
/// the release that removed the Jenkins gate.
fn quality_gate_arg() -> Arg {
    Arg::new("quality-gate").long("quality-gate").value_name("GATE").value_parser(|text: &str| {
        if text == LOCAL_GATE {
            Ok(text.to_string())
        } else {
            Err(format!(
                "unknown quality gate {text:?}: {LOCAL_GATE} is the only one (the Jenkins gate, which took a job \
                 name, was removed in 0.72.0)"
            ))
        }
    })
}

/// A run's task, unchanged. Errors: it is blank, empty or only whitespace, so the agents would have nothing to build;
/// worded to follow the name of the argument or field it was given as.
pub fn task_arg(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("it is blank; say what to build".to_string());
    }
    Ok(text.to_string())
}

/// A run id as new_run_id makes them: YYYYMMDD-HHMMSS-hhhhhh, digits and then six lowercase hex digits.
fn run_id_arg(text: &str) -> Result<String, String> {
    let parts: Vec<&str> = text.split('-').collect();
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    let hex = |s: &str| s.len() == 6 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    match parts[..] {
        [date, time, key] if digits(date, 8) && digits(time, 6) && hex(key) => Ok(text.to_string()),
        _ => Err(format!("expected a run id such as 20261029-142233-a1b2c3, not {text:?}")),
    }
}

/// A bot's login, unchanged. Errors: it is blank, empty or only whitespace, which names no bot.
fn bot_login_arg(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("it is blank; name a bot's login".to_string());
    }
    Ok(text.to_string())
}

/// ROLE=MODEL, each part non-empty.
fn role_model_arg(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((role, model)) if !role.is_empty() && !model.is_empty() => Ok((role.to_string(), model.to_string())),
        _ => Err(format!("expected ROLE=MODEL, not {text:?}")),
    }
}

/// KIND, a harness kind. Errors: crate::harness::harness's refusal, which names the kind that replaced a retired one.
fn agent_arg(kind: &str) -> Result<String, String> {
    harness(kind).map(|_| kind.to_string()).map_err(|e| e.0)
}

/// ROLE=KIND, ROLE non-empty and KIND a harness kind. Errors: not of that shape, or agent_arg's for KIND.
fn role_agent_arg(text: &str) -> Result<(String, String), String> {
    match text.split_once('=') {
        Some((role, kind)) if !role.is_empty() => Ok((role.to_string(), agent_arg(kind)?)),
        _ => Err(format!("expected ROLE=KIND, where KIND is one of {}; not {text:?}", HARNESS_NAMES.join(", "))),
    }
}

/// A usage error for a run with no task, --spec or --issue, or with --issue-as-spec but no --issue; or a resume or
/// drain given --spec. sub is the subcommand matches chose, whose usage the error shows.
fn check_spec_args(matches: &ArgMatches, sub: &mut clap::Command) -> Result<(), clap::Error> {
    match matches.subcommand() {
        Some(("run", m)) if !["task", "spec", "issue"].iter().any(|id| m.contains_id(id)) => {
            Err(sub.error(ErrorKind::MissingRequiredArgument, "a task, --spec FILE or --issue N is needed"))
        }
        Some(("run", m)) if m.get_flag("issue-as-spec") && !m.contains_id("issue") => {
            Err(sub.error(ErrorKind::MissingRequiredArgument, "--issue-as-spec needs --issue N"))
        }
        Some(("resume", m)) if m.contains_id("spec") => Err(sub.error(
            ErrorKind::MissingRequiredArgument,
            "unexpected argument '--spec' found; a resumed run keeps the spec it has",
        )),
        Some(("drain", m)) if m.contains_id("spec") => Err(sub.error(
            ErrorKind::MissingRequiredArgument,
            "unexpected argument '--spec' found; drain runs the specs in DIR",
        )),
        _ => Ok(()),
    }
}

/// A usage error for flag values the parser cannot rule out: --machine without --cwd, a drain's --jobs above 1
/// without --worktree, a --max-rounds or --max-quality-rounds below 1, a run or drain given --max-quality-rounds
/// without --quality-gate, and a resume given it with --no-quality-gate; a --max-watch-fixes below 0, or given with
/// --no-watch-pr; --answer-reviews given with --no-watch-pr. Whether a run or drain without --watch-pr watches is the
/// workflow's to say, so new_state checks --max-watch-fixes and --answer-reviews against it.
///
/// A flag command does not take is not checked. sub is command's subcommand, whose usage the error shows.
fn check_flag_values(command: &Command, sub: &mut clap::Command) -> Result<(), clap::Error> {
    let mut error = |message: &str| Err(sub.error(ErrorKind::ValueValidation, message));
    if command.target().is_some_and(|t| t.machine.is_some() && t.cwd.is_none()) {
        return error("--cwd is required with --machine");
    }
    // A run or drain watches when its workflow says so, which only new_state knows: taken here as watching.
    let (quality_gate, no_quality_gate, watch_pr, no_watch_pr) = match command {
        Command::Run(a) => (a.starts.quality_gate, false, true, a.starts.no_watch_pr),
        Command::Drain(a) => (a.run.starts.quality_gate, false, true, a.run.starts.no_watch_pr),
        Command::Resume(a) => (a.quality_gate, a.no_quality_gate, a.watch_pr, a.no_watch_pr),
        _ => (false, false, false, false),
    };
    let answer_reviews = match command {
        Command::Run(a) => a.starts.answer_reviews,
        Command::Drain(a) => a.run.starts.answer_reviews,
        Command::Resume(a) => a.answer_reviews,
        _ => false,
    };
    if answer_reviews && no_watch_pr {
        return error("--answer-reviews does not apply with --no-watch-pr");
    }
    // Two runs in one checkout would write over each other's files.
    if matches!(command, Command::Drain(a) if a.jobs > 1 && !a.run.starts.worktree) {
        return error("--jobs above 1 needs --worktree, so that each run has a checkout of its own");
    }
    let unset = Settings::default();
    let settings = command.settings().unwrap_or(&unset);
    if settings.max_rounds.is_some_and(|n| n < 1) {
        return error("--max-rounds must be at least 1");
    }
    let starts = matches!(command, Command::Run(_) | Command::Drain(_));
    let limits = [
        FlagLimit {
            flag: "--max-quality-rounds",
            n: settings.max_quality_rounds,
            least: 1,
            switch: "quality-gate",
            on: quality_gate,
            off: no_quality_gate,
        },
        FlagLimit {
            flag: "--max-watch-fixes",
            n: settings.max_watch_fixes,
            least: 0,
            switch: "watch-pr",
            on: watch_pr,
            off: no_watch_pr,
        },
    ];
    match limits.iter().find_map(|limit| limit.error(starts)) {
        Some(message) => error(&message),
        None => Ok(()),
    }
}

/// A limit flag as a command gave it, with the switch whose rounds it bounds.
struct FlagLimit {
    /// The flag, as typed: "--max-quality-rounds".
    flag: &'static str,
    /// Its value; None when it was not given.
    n: Option<i64>,
    /// The least value it takes.
    least: i64,
    /// The switch it bounds, without its leading "--": "quality-gate".
    switch: &'static str,
    /// Whether the command turns the switch on, or may: a run or drain is taken as watching (check_flag_values).
    on: bool,
    /// Whether the command was given the switch's --no- form.
    off: bool,
}

impl FlagLimit {
    /// The usage error of the limit, None when it has none: it is below its least value, or given to a run or drain
    /// (starts) without its switch, or given with the switch's --no- form; in both of those it has nothing to bound.
    fn error(&self, starts: bool) -> Option<String> {
        let (flag, switch) = (self.flag, self.switch);
        let n = self.n?;
        if n < self.least {
            Some(format!("{flag} must be at least {}", self.least))
        } else if starts && !self.on {
            Some(format!("{flag} needs --{switch}"))
        } else if self.off {
            Some(format!("{flag} does not apply with --no-{switch}"))
        } else {
            None
        }
    }
}

/// The value of the flag or argument id as given; None when it was not.
fn string(m: &ArgMatches, id: &str) -> Option<String> {
    m.get_one::<String>(id).cloned()
}

/// The Target in m.
fn target(m: &ArgMatches) -> Target {
    Target {
        machine: string(m, "machine").filter(|s| !s.is_empty()),
        cwd: string(m, "cwd").filter(|s| !s.is_empty()),
        acp: m.get_flag("acp"),
    }
}

/// The Settings in m.
fn settings(m: &ArgMatches) -> Settings {
    let pairs = |id: &str| m.get_many::<(String, String)>(id).map(|v| v.cloned().collect()).unwrap_or_default();
    Settings {
        max_rounds: m.get_one::<i64>("max-rounds").copied(),
        timeout: m.get_one::<i64>("timeout").copied(),
        permission_mode: string(m, "permission-mode"),
        model: string(m, "model"),
        label_models: ROLE_LABELS
            .iter()
            .filter_map(|(role, _)| string(m, &format!("{role}-model")).map(|model| (role.to_string(), model)))
            .collect(),
        role_model: pairs("role-model"),
        agent: string(m, "agent"),
        role_agent: pairs("role-agent"),
        max_quality_rounds: m.get_one::<i64>("max-quality-rounds").copied(),
        max_watch_fixes: m.get_one::<i64>("max-watch-fixes").copied(),
    }
}

#[cfg(test)]
mod tests;
