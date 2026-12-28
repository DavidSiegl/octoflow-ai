//! The agent harnesses a role can run in (HARNESS_NAMES, herdr's `--kind`): how each harness's agent starts, resumes a
//! saved session and is granted a directory ([`Harness::launch`]), and where and how it records the tokens a session
//! used, and the usage limit it stopped at ([`SessionLog`], [`Harness::session_usage`], [`Harness::rate_limit`],
//! [`Harness::standing_limit`]). opencode takes its model and granted directory from its config instead of its
//! arguments (Config::OpencodeEnv). A harness that speaks the Agent Client Protocol also has an ACP launch
//! ([`Harness::acp_launch`]), for the ACP backend (crate::acp).
//!
//! Everything a harness differs in, its permission, resume and directory arguments and its session logs, is one row
//! per harness, in [`HARNESSES`], so that adding a harness is adding a row.

use std::collections::HashSet;

use indexmap::IndexMap;

use crate::constants::HARNESS_NAMES;
use crate::error::OrchestratorError;
use serde_json::Value;

/// How each role's agent starts: the permission mode, and by role its model and its harness. A role missing from
/// models starts on its harness's default model, and one missing from harnesses in DEFAULT_HARNESS.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentSettings {
    /// --permission-mode as given, in Claude Code's names; None passes none to any harness.
    pub permission_mode: Option<String>,
    /// By role, the model its agent starts on.
    pub models: IndexMap<String, String>,
    /// By role, the harness its agent starts in, one of HARNESS_NAMES.
    pub harnesses: IndexMap<String, String>,
}

/// What the engine knows of one agent harness: how its agent starts (the arguments, and the environment its pane's
/// shell exports first), and its session log.
#[derive(Debug, PartialEq, Eq)]
pub struct Harness {
    /// Its name, as herdr's --kind and HARNESS_NAMES have it.
    pub kind: &'static str,
    /// The herdr integration that reports its agent's state, as `herdr integration install` and `status` name it;
    /// without it herdr cannot tell a finished turn from a dialog waiting for an answer.
    pub integration: &'static str,
    /// How it takes --permission-mode, which is in Claude Code's names.
    permissions: Permissions,
    /// How it resumes a saved session.
    pub(crate) resume: Resume,
    /// How it takes the model its agent starts on and a directory it is granted outside its working directory. A
    /// worktree run's handoff files are in the project's run directory, not the worktree.
    config: Config,
    /// Where and how it logs a session; None when it keeps no log the engine reads. Which of the session's tokens and
    /// limits the engine reads there: logs_usage, logs_limits, logs_standing_limits.
    pub session_log: Option<SessionLog>,
    /// How its agent starts speaking the Agent Client Protocol; None when the engine starts none of it that way.
    acp: Option<Acp>,
}

/// How a harness's agent starts as an ACP agent: its program, given these arguments, speaks ACP on its stdin and stdout.
#[derive(Debug, PartialEq, Eq)]
struct Acp {
    /// What its agent is started as.
    program: AcpProgram,
    /// The arguments that make the program speak ACP: its subcommand.
    args: &'static [&'static str],
    /// The equivalent of each Claude Code permission mode it has one of; a mode not listed has none.
    modes: &'static [(&'static str, AcpMode)],
    /// The flag before a directory it is granted at launch; None when it has none, and the directory is granted as an
    /// additional root of its session instead, where the agent offers that (AcpLaunch::extra_dir).
    add_dir: Option<&'static str>,
}

/// An ACP agent's equivalent of a permission mode.
#[derive(Debug, PartialEq, Eq)]
enum AcpMode {
    /// The mode of this id, among the modes its session offers: a value of its session config option of category
    /// `mode`, or else one of its session modes.
    Id(&'static str),
    /// These launch arguments, as agy's bypass, which none of its session modes is.
    Args(&'static [&'static str]),
    /// None: the app starts no agent of the harness under this permission mode, since every mode the harness has would
    /// act where the permission mode asks first.
    Refused,
}

/// An agent the app runs over ACP through an adapter it installs (crate::acp_adapter, which holds each one's pins and
/// installs it), a Node program that brings its agent's own binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Adapter {
    Claude,
    Codex,
}

impl Adapter {
    /// Every adapter, in HARNESSES' order of their harnesses.
    pub const ALL: [Adapter; 2] = [Adapter::Claude, Adapter::Codex];

    /// The harness whose agent this adapter is, as HARNESSES names it; also what /setup and POST /setup/adapter call
    /// the adapter.
    pub fn harness(self) -> &'static str {
        match self {
            Adapter::Claude => "claude",
            Adapter::Codex => "codex",
        }
    }

    /// The adapter named name, as harness gives it; None for any other name.
    pub fn named(name: &str) -> Option<Adapter> {
        Adapter::ALL.into_iter().find(|a| a.harness() == name)
    }
}

/// The program that speaks ACP for a harness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcpProgram {
    /// The program of this name, found on PATH: the harness's own CLI.
    OnPath(&'static str),
    /// This ACP adapter, as the desktop app installs it (crate::acp_adapter): its Node runs its script, which the
    /// launch's arguments follow. It brings its own agent, so the harness's CLI need not be installed.
    Adapter(Adapter),
}

/// How a role's agent starts as an ACP agent (Harness::acp_launch).
#[derive(Debug, PartialEq, Eq)]
pub struct AcpLaunch {
    /// The program, which crate::acp resolves to a path to start.
    pub program: AcpProgram,
    /// Its arguments.
    pub args: Vec<String>,
    /// What becomes of the permission mode.
    pub mode: ModeSetting,
    /// The model to set once its session is open; None for the agent's own. No ACP agent takes one at launch.
    pub model: Option<String>,
    /// The directory to grant as an additional root of its session (ACP's `additionalDirectories`), which args do not
    /// grant; None when they do, or there is none.
    pub extra_dir: Option<String>,
}

/// What an ACP launch does with the run's permission mode.
#[derive(Debug, PartialEq, Eq)]
pub enum ModeSetting {
    /// Its equivalent is the mode of this id (AcpMode::Id), set once the session is open if the session offers it.
    Set(&'static str),
    /// Its equivalent is in the launch's arguments.
    Launched,
    /// The harness has no equivalent of it.
    NoEquivalent,
    /// The agent must not start under it (AcpMode::Refused).
    Refused,
}

/// How a harness takes --permission-mode.
#[derive(Debug, PartialEq, Eq)]
enum Permissions {
    /// As `--permission-mode <mode>`, every mode as it is named: Claude Code's own.
    AsNamed,
    /// By its own arguments for each mode it has an equivalent of; a mode not listed has none, and is not passed.
    Equivalents(&'static [(&'static str, &'static [&'static str])]),
}

/// How a harness resumes a saved session: by this word before the session id.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Resume {
    /// A flag, after the permission arguments.
    Flag(&'static str),
    /// A subcommand, which has to come before every other argument: codex's `resume`.
    Subcommand(&'static str),
}

/// The permission modes whose codex arguments select a sandbox that writes.
const CODEX_WRITING_MODES: [&str; 2] = ["acceptEdits", "bypassPermissions"];

/// The key of codex's config that lists the directories its workspace-write sandbox may write to beside the workspace.
const CODEX_WRITABLE_ROOTS: &str = "sandbox_workspace_write.writable_roots";

/// How a harness takes the model its agent starts on and a directory it is granted.
#[derive(Debug, PartialEq, Eq)]
enum Config {
    /// By flags: `--model` before the model, and add_dir before the directory; add_dir None when the harness has no
    /// such flag.
    Flags { add_dir: Option<&'static str> },
    /// The model by `--model`, and the directory by `--add-dir` under a permission mode of CODEX_WRITING_MODES. codex
    /// 0.179.0 exits on that flag when its sandbox is read-only, as under plan, and without a mode in a directory it
    /// has not been told to trust; so under any other mode the directory is codex's config of its workspace-write
    /// sandbox's writable roots, in place of any the human's own config names, which a read-only sandbox ignores, codex
    /// asking before it writes.
    CodexOverride,
    /// By opencode's JSON config in OPENCODE_CONFIG_CONTENT: opencode 2.0.24's TUI has no `--model` and no flag that
    /// grants a directory, and asks before writing outside its working directory. Only a `--standalone` opencode
    /// reads the variable; without that flag the TUI joins opencode's background service, whose config was read when
    /// the service started.
    OpencodeEnv,
}

impl Config {
    /// The arguments that grant an agent started under permission_mode the directory dir; None when no argument does:
    /// the harness has no flag for it, or takes the grant from its environment (OpencodeEnv).
    fn grant_args(&self, dir: &str, permission_mode: Option<&str>) -> Option<[String; 2]> {
        match self {
            Config::Flags { add_dir } => add_dir.map(|flag| [flag.to_string(), dir.to_string()]),
            Config::CodexOverride if permission_mode.is_some_and(|mode| CODEX_WRITING_MODES.contains(&mode)) => {
                Some(["--add-dir".to_string(), dir.to_string()])
            }
            // A JSON string is a TOML one.
            Config::CodexOverride => Some(["-c".to_string(), format!("{CODEX_WRITABLE_ROOTS}=[{}]", Value::from(dir))]),
            Config::OpencodeEnv => None,
        }
    }
}

/// How a role's agent starts in a harness.
#[derive(Debug, PartialEq, Eq)]
pub struct Launch {
    /// Its arguments, after herdr's `--`.
    pub args: Vec<String>,
    /// The environment variables, as (name, value), this harness needs beside those every agent gets; its pane's shell
    /// exports them before it starts (Herdr::export).
    pub env: Vec<(String, String)>,
}

/// Where a harness keeps the log of a session, and how it writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionLog {
    /// A glob relative to the home directory of the machine the agents run on, `{session}` standing for the session
    /// id the agents' backend knows (crate::host::Host::session_log finds it).
    pub glob: &'static str,
    /// Where the log is instead for an agent that has the harness's own directory moved: the environment variable that
    /// names that directory, and the glob relative to it, as glob; None for a harness the engine knows no such
    /// variable of.
    pub moved: Option<(&'static str, &'static str)>,
    /// How it is written.
    pub format: LogFormat,
}

/// How a session log is written, one JSON object a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFormat {
    /// Claude Code's: `{"type": "assistant", "timestamp", "message": {"id", "usage": {"input_tokens",
    /// "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"}}}`, one line per content block of
    /// an answer, each with the whole answer's usage.
    ClaudeCode,
    /// pi's: `{"timestamp", "message": {"role": "assistant", "usage": {"input", "output", "cacheRead",
    /// "cacheWrite"}}}`, one line per answer.
    Pi,
    /// Codex's: `{"timestamp", "type": "event_msg", "payload": {"type", ...}}` for each event of a turn, beside lines
    /// of other types. CodexEvent has the events the engine reads, which are a limit's alone.
    Codex,
}

/// The permission modes, by Claude Code's names as `run --permission-mode` takes them, that each harness's row maps to
/// its own flags (Permissions), in the order the app offers them. `run` takes any name, passing claude any as it is; a
/// run started from serve takes only these.
pub const PERMISSION_MODES: [&str; 4] = ["default", "acceptEdits", "plan", "bypassPermissions"];

/// Every harness a role can run in, in HARNESS_NAMES' order.
pub const HARNESSES: [Harness; 5] = [
    Harness {
        kind: "agy",
        integration: "antigravity-cli",
        // agy 1.5.5 starts in its default mode, asking before each shell command though not before an edit, when given
        // no --mode; it has no --mode default.
        permissions: Permissions::Equivalents(&[
            ("default", &[]),
            ("acceptEdits", &["--mode", "accept-edits"]),
            ("bypassPermissions", &["--dangerously-skip-permissions"]),
            ("plan", &["--mode", "plan"]),
        ]),
        resume: Resume::Flag("--conversation"),
        config: Config::Flags { add_dir: Some("--add-dir") },
        // Its conversations are SQLite databases of protobuf rows with no published schema (GitHub issue #124).
        session_log: None,
        // agy 1.5.6's session modes, from the herdr-free spike (.scratch/herdr-gui-decoupling/proposal.md); bypass is
        // no mode of its, only the flag.
        acp: Some(Acp {
            program: AcpProgram::OnPath("agy"),
            args: &["acp"],
            modes: &[
                ("default", AcpMode::Id("default")),
                ("acceptEdits", AcpMode::Id("accept-edits")),
                ("bypassPermissions", AcpMode::Args(&["--dangerously-skip-permissions"])),
                ("plan", AcpMode::Id("plan")),
            ],
            add_dir: Some("--add-dir"),
        }),
    },
    Harness {
        kind: "claude",
        integration: "claude",
        permissions: Permissions::AsNamed,
        resume: Resume::Flag("--resume"),
        config: Config::Flags { add_dir: Some("--add-dir") },
        session_log: Some(SessionLog {
            glob: ".claude/projects/*/{session}.jsonl",
            moved: Some(("CLAUDE_CONFIG_DIR", "projects/*/{session}.jsonl")),
            format: LogFormat::ClaudeCode,
        }),
        // Through its adapter, 0.101.0 (crate::acp_adapter), whose session modes are Claude Code's own: `default`
        // (which it names Manual), acceptEdits, plan, bypassPermissions, and auto. It takes no flags; its session's
        // model is a config option, and a directory it is granted is a session root (`additionalDirectories`).
        acp: Some(Acp {
            program: AcpProgram::Adapter(Adapter::Claude),
            args: &[],
            modes: &[
                ("default", AcpMode::Id("default")),
                ("acceptEdits", AcpMode::Id("acceptEdits")),
                ("bypassPermissions", AcpMode::Id("bypassPermissions")),
                ("plan", AcpMode::Id("plan")),
            ],
            add_dir: None,
        }),
    },
    Harness {
        kind: "codex",
        integration: "codex",
        // Codex asks before acting by default, so its default needs no flag. acceptEdits is what the old full-auto
        // flag stood for until codex-cli 0.160.1, which refuses that flag; `codex` and `codex resume` both take these.
        permissions: Permissions::Equivalents(&[
            ("default", &[]),
            ("acceptEdits", &["--sandbox", "workspace-write", "--ask-for-approval", "on-request"]),
            ("bypassPermissions", &["--dangerously-bypass-approvals-and-sandbox"]),
            ("plan", &["--sandbox", "read-only"]),
        ]),
        resume: Resume::Subcommand("resume"),
        config: Config::CodexOverride,
        session_log: Some(SessionLog {
            glob: ".codex/sessions/*/*/*/rollout-*-{session}.jsonl",
            moved: Some(("CODEX_HOME", "sessions/*/*/*/rollout-*-{session}.jsonl")),
            format: LogFormat::Codex,
        }),
        // Through its adapter, 2.5.0 (crate::acp_adapter), whose session modes herdr-gui-decoupling ticket 08 found:
        // read-only (asks before an edit or the network), workspace-write (edits the workspace, asks outside it),
        // agent (asks only for what it judges unsafe, its own default, which no permission mode maps to), and
        // agent-full-access. plan is read-only, as the CLI's `--sandbox read-only`. It takes no flags; its model is
        // set over ACP, and a directory it is granted is a session root (`additionalDirectories`).
        acp: Some(Acp {
            program: AcpProgram::Adapter(Adapter::Codex),
            args: &[],
            modes: &[
                ("default", AcpMode::Id("read-only")),
                ("acceptEdits", AcpMode::Id("workspace-write")),
                ("bypassPermissions", AcpMode::Id("agent-full-access")),
                ("plan", AcpMode::Id("read-only")),
            ],
            add_dir: None,
        }),
    },
    Harness {
        kind: "opencode",
        integration: "opencode",
        permissions: Permissions::Equivalents(&[]),
        resume: Resume::Flag("--session"),
        config: Config::OpencodeEnv,
        session_log: None,
        // `opencode acp` 2.0.24 offers two modes, as its session config option of category `mode`: build, which runs
        // bash as its own config says (unasked, by default), and plan, which edits nothing. Neither asks before it
        // acts as `default` and `acceptEdits` do, so it does not start under those (the user's ruling, 2026-11-21).
        // It takes no flags and ignores OPENCODE_CONFIG_CONTENT, so its model and grant go over ACP: a session config
        // option and a session root.
        acp: Some(Acp {
            program: AcpProgram::OnPath("opencode"),
            args: &["acp"],
            modes: &[
                ("default", AcpMode::Refused),
                ("acceptEdits", AcpMode::Refused),
                ("bypassPermissions", AcpMode::Id("build")),
                ("plan", AcpMode::Id("plan")),
            ],
            add_dir: None,
        }),
    },
    Harness {
        kind: "pi",
        integration: "pi",
        permissions: Permissions::Equivalents(&[]),
        resume: Resume::Flag("--session"),
        // pi asks before no tool call, inside its working directory or outside it, so it needs no grant.
        config: Config::Flags { add_dir: None },
        session_log: Some(SessionLog {
            glob: ".pi/agent/sessions/*/*_{session}.jsonl",
            moved: None,
            format: LogFormat::Pi,
        }),
        // pi speaks no ACP.
        acp: None,
    },
];

/// Harnesses this orchestrator once took, as (name, the name of the harness that replaced it): a saved run or workflow
/// file can still name one.
const REPLACED: [(&str, &str); 1] = [("gemini", "agy")];

/// The name of the harness that replaced the one named name, which this orchestrator once took (GitHub issue #125);
/// None for any other name.
pub fn replaced_by(name: &str) -> Option<&'static str> {
    REPLACED.iter().find(|(old, _)| *old == name).map(|(_, new)| *new)
}

/// The harness named name. Errors: name is not one of HARNESS_NAMES, as a saved run's state.json or a workflow file
/// can name; for a name in REPLACED, the message names the harness that replaced it.
pub fn harness(name: &str) -> Result<&'static Harness, OrchestratorError> {
    HARNESSES.iter().find(|h| h.kind == name).ok_or_else(|| {
        OrchestratorError(match replaced_by(name) {
            Some(new) => {
                format!("agent {name} is not a harness this orchestrator supports any more; {new} replaced it")
            }
            None => format!(
                "agent {name} is not a harness this orchestrator supports; it takes {}",
                HARNESS_NAMES.join(", ")
            ),
        })
    })
}

impl Harness {
    /// The harness's arguments for a --permission-mode, or None when it has no equivalent of mode.
    pub fn permission_args(&self, mode: &str) -> Option<Vec<String>> {
        match self.permissions {
            Permissions::AsNamed => Some(vec!["--permission-mode".to_string(), mode.to_string()]),
            Permissions::Equivalents(table) => {
                table.iter().find(|(m, _)| *m == mode).map(|(_, args)| args.iter().map(|a| a.to_string()).collect())
            }
        }
    }

    /// How a role's agent starts in this harness: with permission_mode's equivalent (none when the harness has none),
    /// into session if given one, on model if given one, and with access to extra_dir, and to every file under it,
    /// where the harness can grant it. An empty string is none.
    ///
    /// opencode's grant is a pattern, in which it reads `*` and `?` as wildcards and `\` as `/`, with no escape for
    /// them; so an extra_dir holding any of them gets no grant, rather than one that also reaches other directories.
    /// opencode then asks in its pane before each write there, and the run's blocked-agent notice points the human
    /// at it.
    pub fn launch(
        &self,
        permission_mode: Option<&str>,
        model: Option<&str>,
        session: Option<&str>,
        extra_dir: Option<&str>,
    ) -> Launch {
        fn given(value: Option<&str>) -> Option<&str> {
            value.filter(|v| !v.is_empty())
        }
        let (permission_mode, model) = (given(permission_mode), given(model));
        let (session, extra_dir) = (given(session), given(extra_dir));
        let mut args = permission_mode.and_then(|mode| self.permission_args(mode)).unwrap_or_default();
        if let Some(session) = session {
            match self.resume {
                Resume::Flag(flag) => args.extend([flag.to_string(), session.to_string()]),
                Resume::Subcommand(word) => {
                    args.splice(0..0, [word.to_string(), session.to_string()]);
                }
            }
        }
        let mut env = vec![];
        match self.config {
            Config::Flags { .. } | Config::CodexOverride => {
                if let Some(model) = model {
                    args.extend(["--model".to_string(), model.to_string()]);
                }
                if let Some(dir) = extra_dir {
                    args.extend(self.config.grant_args(dir, permission_mode).into_iter().flatten());
                }
            }
            Config::OpencodeEnv => {
                if let Some(config) = opencode_config(model, extra_dir) {
                    args.push("--standalone".to_string());
                    // A backslash as \u005c, not \\, which fish's single quotes would read as one (Herdr::export).
                    env.push((OPENCODE_CONFIG.to_string(), config.replace(r"\\", r"\u005c")));
                }
            }
        }
        Launch { args, env }
    }

    /// Each distinct argument list launch gives a run's agent of this harness under no permission mode and under each
    /// of PERMISSION_MODES, fresh and resumed into session, with no model and no directory granted, whose values are
    /// a run's own: the flags `doctor` checks the harness's CLI takes. In that order, each once.
    pub fn launch_flag_sets(&self, session: &str) -> Vec<Vec<String>> {
        let modes = std::iter::once(None).chain(PERMISSION_MODES.map(Some));
        let mut sets: Vec<Vec<String>> = Vec::new();
        for mode in modes {
            for session in [None, Some(session)] {
                let args = self.launch(mode, None, session, None).args;
                if !sets.contains(&args) {
                    sets.push(args);
                }
            }
        }
        sets
    }

    /// The log's sentence for an agent of this harness started without mode, a permission mode it has no equivalent of.
    pub fn without_mode(&self, mode: &str) -> String {
        format!("{} has no equivalent of --permission-mode {mode}; starting it without one", self.kind)
    }

    /// How a role's agent starts in this harness as an ACP agent, with permission_mode's equivalent, on model if given
    /// one, and with access to extra_dir and every file under it where the harness can grant it, as launch's; None for
    /// a harness the engine starts no ACP agent of. An empty model or extra_dir is none. permission_mode is in Claude
    /// Code's names; an ACP run always has one, `default` when the human gave none, so that no agent starts in a
    /// harness's own looser default where the harness has an equivalent of `default`. One without starts in its own, and
    /// its launch says so (ModeSetting::NoEquivalent); one the harness's row refuses is not to start (ModeSetting::Refused).
    pub fn acp_launch(&self, permission_mode: &str, model: Option<&str>, extra_dir: Option<&str>) -> Option<AcpLaunch> {
        let acp = self.acp.as_ref()?;
        let (model, extra_dir) = (model.filter(|m| !m.is_empty()), extra_dir.filter(|d| !d.is_empty()));
        let mut launch = AcpLaunch {
            program: acp.program,
            args: acp.args.iter().map(|a| a.to_string()).collect(),
            mode: ModeSetting::NoEquivalent,
            model: model.map(String::from),
            extra_dir: None,
        };
        match acp.modes.iter().find(|(m, _)| *m == permission_mode).map(|(_, equivalent)| equivalent) {
            Some(AcpMode::Id(id)) => launch.mode = ModeSetting::Set(id),
            Some(AcpMode::Args(args)) => {
                launch.args.extend(args.iter().map(|a| a.to_string()));
                launch.mode = ModeSetting::Launched;
            }
            Some(AcpMode::Refused) => launch.mode = ModeSetting::Refused,
            None => {}
        }
        match (extra_dir, acp.add_dir) {
            (Some(dir), Some(flag)) => launch.args.extend([flag.to_string(), dir.to_string()]),
            (dir, None) => launch.extra_dir = dir.map(String::from),
            (None, Some(_)) => {}
        }
        Some(launch)
    }

    /// The token usage this harness's session log, as its SessionLog finds it, records for each answer of the model,
    /// oldest first; none for a harness whose log the engine reads no usage from (logs_usage). log is the file as it is
    /// on disk, each line read as JSON with each lone surrogate as U+FFFD (without_lone_surrogates), as each byte that
    /// is not UTF-8 is too. A line that is not a record of an answer, or whose counts are not all integers, is skipped;
    /// so is a rate limit's, which Claude Code writes as an answer that used no tokens. Claude Code writes one line per
    /// content block of an answer, each with the answer's usage, so each answer counts once, at its first line that
    /// names its usage and time.
    pub fn session_usage(&self, log: &[u8]) -> Vec<Usage> {
        let Some(SessionLog { format, .. }) = self.session_log else { return vec![] };
        // The ids of the Claude Code answers counted so far.
        let mut seen = HashSet::new();
        let mut out = vec![];
        for line in log.split(|b| *b == b'\n') {
            let Some(usage) = answer_usage(format, &String::from_utf8_lossy(line), &mut seen) else { continue };
            out.push(usage);
        }
        out
    }

    /// Whether the engine reads token usage from this harness's session log; without, the tokens of its turns in herdr
    /// are "unknown" (docs/design.md, Token usage).
    pub fn logs_usage(&self) -> bool {
        matches!(self.session_log, Some(SessionLog { format: LogFormat::ClaudeCode | LogFormat::Pi, .. }))
    }

    /// Whether the engine reads the limit a prompt was refused for from this harness's session log; rate_limit finds
    /// none in another's.
    pub fn logs_limits(&self) -> bool {
        matches!(self.session_log, Some(SessionLog { format: LogFormat::ClaudeCode | LogFormat::Codex, .. }))
    }

    /// Whether the engine tells from this harness's session log alone, with no refusal to go by, that a limit holds
    /// its agent; standing_limit finds none in another's.
    pub fn logs_standing_limits(&self) -> bool {
        matches!(self.session_log, Some(SessionLog { format: LogFormat::ClaudeCode, .. }))
    }

    /// The usage limit of the human's subscription that ends this harness's session log, log as session_usage takes
    /// it: the session's last prompt ran into it, and neither a prompt nor an answer to the session's own agent came
    /// after it, a subagent's lines not counting. By the order of the log's lines, not their times. None for a log that
    /// ends otherwise, in another refusal for too many requests among them.
    pub fn standing_limit(&self, log: &[u8]) -> Option<UsageLimit> {
        if !self.logs_standing_limits() {
            return None;
        }
        let mut backwards =
            log.rsplit(|b| *b == b'\n').filter_map(|line| ClaudeLine::read(&String::from_utf8_lossy(line)));
        let Some(ClaudeLine::Notice(Some(limit))) = backwards.next() else { return None };
        let worked = backwards.find_map(|line| match line {
            ClaudeLine::Answer => Some(true),
            ClaudeLine::Notice(Some(earlier)) if earlier.of_subscription => Some(false),
            ClaudeLine::Prompt | ClaudeLine::Notice(_) => None,
        });
        limit.of_subscription.then(|| UsageLimit {
            resets_at: limit.resets_at,
            refused_at: limit.logged_at,
            worked: worked.unwrap_or(true),
        })
    }

    /// The last rate limit that this harness's session log, log as session_usage takes it, records as ending an answer
    /// to the session's own agent at since (seconds since the epoch), to the millisecond, or later; None where it
    /// records none, a harness whose log the engine reads no limits from (logs_limits) among them. A subagent's limit
    /// is passed over: its agent goes on. Codex logs no limit but the subscription's.
    pub fn rate_limit(&self, log: &[u8], since: f64) -> Option<RateLimit> {
        match self.session_log?.format {
            LogFormat::ClaudeCode => {
                log.rsplit(|b| *b == b'\n').find_map(|line| claude_rate_limit(&String::from_utf8_lossy(line), since))
            }
            LogFormat::Codex => codex_rate_limit(log, since),
            LogFormat::Pi => None,
        }
    }
}

/// A rate limit a harness recorded in its session log (Harness::rate_limit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RateLimit {
    /// Whether it is the usage limit of the human's subscription, rather than another refusal for too many requests.
    pub of_subscription: bool,
    /// When it resets, in seconds since the epoch; None when the log does not say.
    pub resets_at: Option<i64>,
    /// When the harness logged it, in milliseconds since the epoch.
    pub logged_at: i64,
}

/// The usage limit of the human's subscription that a role's agent stopped at (Agents::usage_limit).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageLimit {
    /// When it resets, in seconds since the epoch, as the agent's harness said, which may be past; None when it did
    /// not say.
    pub resets_at: Option<i64>,
    /// Which refusal this is, two prompts' never being the same: when the agent was refused, in milliseconds since the
    /// epoch on the agents' machine, or over ACP, when the prompt it refused was sent.
    pub refused_at: i64,
    /// False when the agent had not got to work since the limit it stopped at before, which is then still standing;
    /// true for another limit, and for its first.
    pub worked: bool,
}

/// A line of a Claude Code session log that belongs to the conversation of the session's own agent.
enum ClaudeLine {
    /// Something said to the model: a prompt, or a tool's result.
    Prompt,
    /// The model's answer, or a part of it.
    Answer,
    /// What Claude Code itself wrote in the model's place, with the rate limit it tells of; None for any other notice,
    /// such as another error.
    Notice(Option<RateLimit>),
}

impl ClaudeLine {
    /// line as such; None for a line of a subagent, of Claude Code's own bookkeeping, a command it carries out itself
    /// among them, or that is not JSON.
    fn read(line: &str) -> Option<ClaudeLine> {
        let entry: Value = serde_json::from_str(&without_lone_surrogates(line)).ok()?;
        if of_subagent(&entry) {
            return None;
        }
        match entry.get("type")?.as_str()? {
            "user" => (!local_command(&entry)).then_some(ClaudeLine::Prompt),
            "assistant" => Some(match claude_refusal(&entry) {
                None if entry.pointer("/message/model").and_then(Value::as_str) != Some("<synthetic>") => {
                    ClaudeLine::Answer
                }
                refusal => ClaudeLine::Notice(refusal),
            }),
            _ => None,
        }
    }
}

/// Whether entry, a `user` line of a Claude Code session log, is of a command Claude Code carries out itself, such as
/// `/clear`, which is not said to the model. Claude Code 2.1.352 starts such a line's text with one of these tags, and
/// that of a skill's command, which is a prompt, with `<command-message>`.
fn local_command(entry: &Value) -> bool {
    let content = entry.pointer("/message/content");
    let text = content.and_then(Value::as_str).or_else(|| content?.pointer("/0/text")?.as_str()).unwrap_or_default();
    ["<command-name>", "<local-command-"].iter().any(|tag| text.trim_start().starts_with(tag))
}

/// Whether entry, a line of a Claude Code session log, is a subagent's.
fn of_subagent(entry: &Value) -> bool {
    entry.get("isSidechain").and_then(Value::as_bool) == Some(true)
}

/// The rate limit that entry, a line of a Claude Code session log, records, a subagent's too; None for any other line.
/// Claude Code 2.1.332 to 2.1.352 write one as an assistant line of their own, with `error` `rate_limit`, `apiError`
/// naming which limit, and the reset in `quotaLimits`.
fn claude_refusal(entry: &Value) -> Option<RateLimit> {
    let is = |key: &str, text: &str| entry.get(key).and_then(Value::as_str) == Some(text);
    if !is("type", "assistant") || !is("error", "rate_limit") {
        return None;
    }
    Some(RateLimit {
        of_subscription: is("apiError", "usage_limit_reached"),
        resets_at: entry.pointer("/quotaLimits/resetsAt").and_then(Value::as_i64),
        logged_at: log_time(entry)?,
    })
}

/// The `timestamp` of entry, a line of a session log, in milliseconds since the epoch; None for a line without one.
fn log_time(entry: &Value) -> Option<i64> {
    let when = crate::timestamp::epoch_time(entry.get("timestamp")?.as_str()?).ok()?;
    Some((when * 1000.0).round() as i64)
}

/// The rate limit that line of a Claude Code session log records at since or later, as Harness::rate_limit gives it;
/// None for any other line.
fn claude_rate_limit(line: &str, since: f64) -> Option<RateLimit> {
    // Most lines are none, and a long session has many.
    if !line.contains("rate_limit") {
        return None;
    }
    let entry: Value = serde_json::from_str(&without_lone_surrogates(line)).ok()?;
    claude_refusal(&entry).filter(|limit| !of_subagent(&entry) && limit.logged_at >= log_millisecond(since))
}

/// The time since, in seconds since the epoch, as a session log would give it, in milliseconds: the log's times are cut
/// to the millisecond, so a refusal in the one its prompt was sent in would read as before the prompt.
fn log_millisecond(since: f64) -> i64 {
    (since * 1000.0).floor() as i64
}

/// An event of a Codex session log that tells of a usage limit, as codex-cli 0.165.0, which the pinned codex-acp runs,
/// and 0.179.0 write it.
enum CodexEvent {
    /// `token_count`: how much of the subscription's limits is used, written after an answer, and after a refusal that
    /// said so. The windows are those of one limit, which after an answer need not be the one its model is under.
    Windows {
        /// When the window used up resets, in seconds since the epoch, the later one's of two; None when none is used
        /// up, or when it has no reset, or when the limit reached is not one that a window's reset ends.
        reset: Option<i64>,
        /// The tokens the session has used, as codex gives them, null before its first answer. Each answer changes
        /// them, and a refusal does not.
        used: Value,
    },
    /// `task_complete` of a prompt that was refused for the subscription's usage limit.
    Refused,
}

impl CodexEvent {
    /// line as such, with when it was logged, in milliseconds since the epoch; None for any other line.
    fn read(line: &str) -> Option<(i64, CodexEvent)> {
        // Most lines are neither, and a long session has many.
        if !line.contains("token_count") && !line.contains("usage_limit_exceeded") {
            return None;
        }
        let entry: Value = serde_json::from_str(&without_lone_surrogates(line)).ok()?;
        if entry.get("type")?.as_str()? != "event_msg" {
            return None;
        }
        let payload = entry.get("payload")?;
        let event = match payload.get("type")?.as_str()? {
            "token_count" => CodexEvent::Windows {
                reset: payload.get("rate_limits").and_then(codex_reset),
                used: payload.get("info").cloned().unwrap_or_default(),
            },
            "task_complete" if payload.pointer("/error/codex_error_info")? == "usage_limit_exceeded" => {
                CodexEvent::Refused
            }
            _ => return None,
        };
        Some((log_time(&entry)?, event))
    }
}

/// The reset CodexEvent::Windows names, from the `rate_limits` of its line.
fn codex_reset(limits: &Value) -> Option<i64> {
    // A workspace's credits or cap (`workspace_owner_credits_depleted` and the like) come back when someone buys or
    // raises them.
    let reached = limits.get("rate_limit_reached_type").and_then(Value::as_str);
    if reached.is_some_and(|kind| kind.starts_with("workspace_")) {
        return None;
    }
    ["primary", "secondary"]
        .iter()
        .filter_map(|window| limits.get(window))
        .filter(|window| window.get("used_percent").and_then(Value::as_f64).is_some_and(|used| used >= 100.0))
        .filter_map(|window| window.get("resets_at")?.as_i64())
        .max()
}

/// The last limit that log, a Codex session log, records at since or later, as Harness::rate_limit gives it.
fn codex_rate_limit(log: &[u8], since: f64) -> Option<RateLimit> {
    let of_prompt = |logged_at: i64| logged_at >= log_millisecond(since);
    let mut backwards = log.rsplit(|b| *b == b'\n').filter_map(|line| CodexEvent::read(&String::from_utf8_lossy(line)));
    let logged_at = backwards
        .by_ref()
        .take_while(|(at, _)| of_prompt(*at))
        .find_map(|(at, event)| matches!(event, CodexEvent::Refused).then_some(at))?;

    // A refusal need not say how much is used. The count before it is then an earlier prompt's, which may no longer
    // hold, or an answer's, which may be of another limit.
    let resets_at = match backwards.next() {
        Some((at, CodexEvent::Windows { reset, used })) if of_prompt(at) => {
            let used_before = backwards.find_map(|(_, event)| match event {
                CodexEvent::Windows { used, .. } => Some(used),
                CodexEvent::Refused => None,
            });
            reset.filter(|_| used == used_before.unwrap_or_default())
        }
        _ => None,
    };
    Some(RateLimit { of_subscription: true, resets_at, logged_at })
}

/// The variable opencode reads a JSON config from, over its config files.
const OPENCODE_CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

/// opencode's config, as JSON, with model and a grant of extra_dir and every file under it (Harness::launch says which
/// directories get none); None when it has neither.
fn opencode_config(model: Option<&str>, extra_dir: Option<&str>) -> Option<String> {
    let mut config = serde_json::Map::new();
    if let Some(model) = model {
        config.insert("model".to_string(), model.into());
    }
    if let Some(dir) = extra_dir.filter(|d| !d.contains(['*', '?', '\\'])) {
        let grant = serde_json::json!({ "external_directory": { format!("{dir}/*"): "allow" } });
        config.insert("permission".to_string(), grant);
    }
    (!config.is_empty()).then(|| Value::Object(config).to_string())
}

/// The tokens of one answer of the model, as a session log records them, or of one prompt of an ACP agent
/// (crate::acp::session_usage).
#[derive(Clone, Debug, PartialEq)]
pub struct Usage {
    /// When it was written, in seconds since the epoch, with the fraction of a second the log gives.
    pub when: f64,
    /// Its tokens, by kind; None when the agent did not say how many it used.
    pub tokens: Option<Tokens>,
}

/// Token counts, by kind, as metrics.json writes them. A count is whatever integer the log holds; sums saturate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tokens {
    /// Input tokens not read from the cache: Claude Code's input_tokens, pi's input.
    pub input: i64,
    /// Output tokens: Claude Code's output_tokens, pi's output.
    pub output: i64,
    /// Input tokens read from the cache: Claude Code's cache_read_input_tokens, pi's cacheRead; 0 when not logged.
    pub cache_read: i64,
    /// Input tokens written to the cache: Claude Code's cache_creation_input_tokens, pi's cacheWrite; 0 when not
    /// logged.
    pub cache_write: i64,
}

impl Tokens {
    /// The counts as metrics.json and state.json write them: `{"input", "output", "cache_read", "cache_write"}`.
    pub fn to_json(self) -> Value {
        serde_json::json!({
            "input": self.input,
            "output": self.output,
            "cache_read": self.cache_read,
            "cache_write": self.cache_write,
        })
    }

    /// These counts and other's, added.
    pub fn plus(self, other: Tokens) -> Tokens {
        Tokens {
            input: self.input.saturating_add(other.input),
            output: self.output.saturating_add(other.output),
            cache_read: self.cache_read.saturating_add(other.cache_read),
            cache_write: self.cache_write.saturating_add(other.cache_write),
        }
    }
}

/// A Claude Code message id as session_usage tells ids apart: a number equal to another is the same id, true being 1
/// and false 0, and a missing id the same as null.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum MessageId {
    None,
    Str(String),
    /// A whole number, whether it was written as an int, a float or a bool.
    Int(i128),
    /// The bits of any other float; one JSON reads is never NaN, and -0.0 is Int(0).
    Float(u64),
}

impl MessageId {
    /// The id value is; None for a list or an object, which is no id: the line it is on is not counted.
    fn of(value: Option<&Value>) -> Option<MessageId> {
        Some(match value {
            None | Some(Value::Null) => MessageId::None,
            Some(Value::String(s)) => MessageId::Str(s.clone()),
            Some(Value::Bool(b)) => MessageId::Int(i128::from(*b)),
            Some(Value::Number(n)) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
                (Some(i), _, _) => MessageId::Int(i.into()),
                (None, Some(u), _) => MessageId::Int(u.into()),
                (None, None, Some(x)) if x.fract() == 0.0 && x.abs() < 1e38 => MessageId::Int(x as i128),
                (None, None, x) => MessageId::Float(x.unwrap_or(f64::NAN).to_bits()),
            },
            Some(Value::Array(_) | Value::Object(_)) => return None,
        })
    }
}

/// The usage one line of a session log in format records, as session_usage reads it: None for a line that is not a
/// record of an answer, which session_usage skips. seen holds the ids of the Claude Code answers counted so far, and
/// gains this line's before its counts are read, so a line whose counts are unreadable still marks its id as seen.
fn answer_usage(format: LogFormat, line: &str, seen: &mut HashSet<MessageId>) -> Option<Usage> {
    // Each step in this order: a step that fails skips the line, and the steps before it have had their effect on
    // seen.
    let record: Value = serde_json::from_str(&without_lone_surrogates(line)).ok()?;
    let entry = record.as_object()?;
    let message = entry.get("message")?.as_object()?;
    let usage = message.get("usage")?;
    let when = crate::timestamp::epoch_time(entry.get("timestamp")?.as_str()?).ok()?;
    let keys = match format {
        LogFormat::ClaudeCode => {
            if entry.get("type").and_then(Value::as_str) != Some("assistant") || claude_refusal(&record).is_some() {
                return None;
            }
            if !seen.insert(MessageId::of(message.get("id"))?) {
                return None;
            }
            ["input_tokens", "output_tokens", "cache_read_input_tokens", "cache_creation_input_tokens"]
        }
        LogFormat::Pi => {
            if message.get("role").and_then(Value::as_str) != Some("assistant") {
                return None;
            }
            ["input", "output", "cacheRead", "cacheWrite"]
        }
        LogFormat::Codex => return None,
    };
    // The input and output counts must be there, and the cache counts are 0 when they are not; each is an int, not a
    // bool or a float.
    let usage = usage.as_object()?;
    let (input, output) = (usage.get(keys[0])?, usage.get(keys[1])?);
    let cache = |key: &str| usage.get(key).map_or(Some(0), Value::as_i64);
    let tokens = Tokens {
        input: input.as_i64()?,
        output: output.as_i64()?,
        cache_read: cache(keys[2])?,
        cache_write: cache(keys[3])?,
    };
    Some(Usage { when, tokens: Some(tokens) })
}

/// JSON text with each lone surrogate escape in its strings (\\ud800 to \\udfff, not half of a high-low pair) made
/// \\ufffd: a session log that JSON.stringify wrote from a string cut in the middle of a pair holds them, and
/// serde_json refuses them. Text that is not JSON is left so, for the parser to refuse.
fn without_lone_surrogates(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("\\u") {
        return text.into();
    }
    // The code unit of the \\uXXXX escape at byte i of text, if one is there.
    let escape = |i: usize| -> Option<u32> {
        let hex = text.get(i..i + 6)?.strip_prefix("\\u")?;
        hex.bytes().all(|b| b.is_ascii_hexdigit()).then(|| u32::from_str_radix(hex, 16).ok())?
    };
    let bytes = text.as_bytes();
    let (mut out, mut copied, mut i, mut in_string) = (String::new(), 0, 0, false);
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                in_string = !in_string;
                i += 1;
            }
            b'\\' if in_string => match escape(i) {
                Some(0xD800..=0xDBFF) if matches!(escape(i + 6), Some(0xDC00..=0xDFFF)) => i += 12,
                Some(0xD800..=0xDFFF) => {
                    out.push_str(&text[copied..i]);
                    out.push_str("\\ufffd");
                    i += 6;
                    copied = i;
                }
                _ => i += 2,
            },
            _ => i += 1,
        }
    }
    if copied == 0 {
        return text.into();
    }
    out.push_str(&text[copied..]);
    out.into()
}

#[cfg(test)]
mod tests;
