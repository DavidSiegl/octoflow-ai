//! `doctor`: what a run needs, checked before the first run fails on it (check_setup), and reported (report_checks).

use super::{Local, Target};
use crate::acp::SelfReport;
use crate::acp_adapter::Installs;
use crate::constants::{DEFAULT_HARNESS, EXIT_ERROR, GITLEAKS_INSTALL, NETWORK_TIMEOUT, REMOTE};
use crate::error::OrchestratorError;
use crate::harness::Adapter;
use crate::harness::{AcpProgram, Harness, HARNESSES};
use crate::herdr::ProcessHerdr;
use crate::host::{checked, decoded, Completed, ExecError, Host, ProcessHost, DEFAULT_TIMEOUT};
use crate::local_gate::{self, ProjectRelease};
use crate::origin_urls::url_shown;
use std::cmp::Ordering;
use std::ffi::OsString;

mod codex_hook;

/// The oldest herdr a run works with, by the numbers its --version prints.
pub const HERDR_MIN_VERSION: [u64; 2] = [0, 9];
/// The oldest git a run works with, by the numbers its --version prints.
pub const GIT_MIN_VERSION: [u64; 2] = [2, 36];

/// A version as it is written, such as 0.9 for [0, 9].
pub fn dotted(version: &[u64]) -> String {
    version.iter().map(u64::to_string).collect::<Vec<_>>().join(".")
}

/// How much a failed Check matters, as docs/usage.md's "Requirements in detail" lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// No run starts without it.
    Required,
    /// No run opens its pull request without it.
    NeededForPr,
    /// Only some runs need it.
    Optional,
}

impl Level {
    /// The level's name, in lower case with hyphens.
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Required => "required",
            Level::NeededForPr => "needed-for-pr",
            Level::Optional => "optional",
        }
    }
}

/// One thing a run needs, as check_setup found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    /// What was checked, such as "herdr" or "codex integration".
    pub name: String,
    pub level: Level,
    pub ok: bool,
    /// What was found, such as a version or a path; when not ok, why, or for a skipped check the check it needs.
    pub detail: String,
    /// A command to run or one sentence; empty when ok; for a skipped check, a pointer to its cause.
    pub fix: String,
}

/// A requirement a probe found unmet, or could not check: what it found, and the fix that replaces the check's own,
/// when it has one.
#[derive(Debug)]
struct Unmet {
    detail: String,
    fix: Option<String>,
}

impl Unmet {
    fn new(detail: impl Into<String>) -> Unmet {
        Unmet { detail: detail.into(), fix: None }
    }

    fn with_fix(detail: impl Into<String>, fix: &str) -> Unmet {
        Unmet { detail: detail.into(), fix: Some(fix.to_string()) }
    }
}

impl From<OrchestratorError> for Unmet {
    fn from(e: OrchestratorError) -> Unmet {
        Unmet::new(e.0)
    }
}

/// What a probe gives: the detail of a requirement met.
type Probed = Result<String, Unmet>;

/// Print a line for each check by say, `ok`, `missing`, or `warn` for an Optional one that failed, then its name and
/// detail, with its fix on an indented line under it when it has one. Returns the exit status: 0 when every Required
/// and NeededForPr check is ok, EXIT_ERROR otherwise.
pub fn report_checks(checks: &[Check], say: &dyn Fn(&str)) -> i32 {
    for c in checks {
        let word = if c.ok {
            "ok"
        } else if c.level == Level::Optional {
            "warn"
        } else {
            "missing"
        };
        say(&format!("{word:<8}{}: {}", c.name, c.detail));
        if !c.fix.is_empty() {
            say(&format!("{:<8}fix: {}", "", c.fix));
        }
    }
    if checks.iter().all(|c| c.ok || c.level == Level::Optional) {
        0
    } else {
        EXIT_ERROR
    }
}

/// Print check_setup's checks where the agents run, this machine or the herdr machine target names, and of the project
/// at its cwd when it has one, as report_checks does; then, with setup_gate, set the project up for the local quality
/// gate there (local_gate::set_up), pinned at pin_gate's version when given, the current directory standing for a cwd
/// not given, printing a line for each file written or kept, one for each of init's notes (SetUpReport::notes) and that
/// a run's gate reads the files once they are committed and on the base branch. Returns report_checks' exit status.
/// Errors: the setup fails, as for a cwd in no git checkout, after the checks are printed; the interrupt, once local's
/// is raised, for which nothing more is printed.
pub(super) fn doctor_command(
    local: &Local,
    target: &Target,
    setup_gate: bool,
    pin_gate: Option<&str>,
) -> Result<i32, OrchestratorError> {
    let herdr = (local.herdr)(target.machine.as_deref());
    let checks = check_setup(local.host, &herdr, target.cwd.as_deref(), local.in_herdr_pane);
    if local.interrupt.is_raised() {
        return Err(OrchestratorError::new("interrupted"));
    }
    let say = |line: &str| (local.stdout)(&format!("{line}\n"));
    let status = report_checks(&checks, &say);
    if !setup_gate {
        return Ok(status);
    }
    let set_up = (|| {
        // The agents' host, as check_setup reaches it.
        let agents = match herdr.machine() {
            Some(_) => local.host.over_ssh(&herdr.ssh_target()?),
            None => local.host.clone(),
        };
        let cwd = match &target.cwd {
            Some(cwd) => cwd.clone(),
            None => (local.cwd)()?,
        };
        local_gate::set_up(&agents, &cwd, pin_gate)
    })()
    .map_err(|e| OrchestratorError(format!("setting up the local quality gate: {e}")))?;
    for file in &set_up.files {
        match file.written {
            true => say(&format!("{:<8}{}", "wrote", file.path)),
            false => say(&format!("{:<8}{}: already there", "kept", file.path)),
        }
    }
    for note in &set_up.notes {
        say(&format!("{:<8}{note}", "note"));
    }
    say("--quality-gate local reads these from a run's base commit: commit them, and push them to the base branch, for a \
         run to be judged by them.");
    Ok(status)
}

/// A Check of each thing a run needs, in this order: herdr, reaching herdr, with herdr's machine herdr on that machine,
/// the shell herdr's panes start (crate::herdr::pane_shell), each harness's CLI, offering the flags a run may start it
/// with (takes_its_flags), and herdr integration, and after Codex's, where it has both, whether it trusts the hook the
/// integration adds (codex_hook), then git, gh, gitleaks, with cwd the project's git checkout, its origin and whether
/// that is on GitHub, and the local quality gate, with the release that judges the project.
///
/// host runs commands on this machine, where the orchestrator runs and whose herdr a run drives. Without a machine the
/// agents run here too, and herdr is reached from a herdr pane, which in_herdr_pane says this process is in. With one,
/// this herdr must find the machine saved and enabled, and every later check runs on its SSH target, through a Host
/// that starts commands as host does (ProcessHost::over_ssh). cwd is the project's directory where the agents
/// run, a leading ~ meaning the home directory there, as for a run; without it the project is not checked.
///
/// Only reads: it installs, logs in and writes nothing, but for the local quality gate's cache directory, which the
/// check of the gate makes as a run's preflight does, and what Codex writes of its own when it is asked about the hook.
/// A check that fails, or cannot run or times out, has ok false and the error as its detail. A check that needs an
/// earlier one that failed is skipped: ok false, with a detail naming that one. So one failure does not stop the rest,
/// and nothing is an error.
pub fn check_setup(host: &ProcessHost, herdr: &ProcessHerdr, cwd: Option<&str>, in_herdr_pane: bool) -> Vec<Check> {
    let mut checks: Vec<Check> = Vec::new();
    let install_herdr =
        format!("install herdr {} or later, or update it with `herdr update`", dotted(&HERDR_MIN_VERSION));
    let mut found = check(&mut checks, "herdr", Level::Required, &install_herdr, None, "", &mut || {
        tool_version(host, "herdr", &HERDR_MIN_VERSION)
    });
    let (reach_host, reach) = reach_herdr(host, herdr, &found, in_herdr_pane);
    checks.push(reach.clone());
    // On a machine every check needs reaching it; reach_host is only used once it is.
    let machine = herdr.machine();
    let on_machine = machine.map(|_| reach);
    let agents = reach_host.as_ref().unwrap_or(host);
    if let Some(machine) = machine {
        let name = format!("herdr on {machine}");
        found = check(&mut checks, &name, Level::Required, &install_herdr, on_machine.as_ref(), "", &mut || {
            tool_version(agents, "herdr", &HERDR_MIN_VERSION)
        });
    }
    let fix = "set [terminal] default_shell in herdr's config.toml to a POSIX shell or fish, then run `herdr server \
               reload-config`";
    check(&mut checks, "pane shell", Level::Required, fix, on_machine.as_ref(), "", &mut || {
        Ok(crate::herdr::pane_shell(agents)?)
    });
    let mut integrations = IntegrationStatus::new(agents);
    for h in &HARNESSES {
        let Harness { kind, integration, .. } = h;
        let (level, note) = harness_level(kind);
        let fix = format!("install the {kind} CLI where the agents run");
        // Whether the CLI is there, also when its check fails for a flag.
        let mut installed = false;
        check(&mut checks, &format!("{kind} CLI"), level, &fix, on_machine.as_ref(), &note, &mut || {
            let path = on_path(agents, kind)?;
            installed = true;
            takes_its_flags(agents, h)?;
            Ok(path)
        });
        let fix = format!("herdr integration install {integration}");
        let integrated =
            check(&mut checks, &format!("{kind} integration"), level, &fix, Some(&found), &note, &mut || {
                integrations.current(integration)
            });
        // Of the harnesses, only Codex asks about a hook, and herdr reports it idle while it does.
        if *kind == "codex" && installed && integrated.ok {
            check(&mut checks, "codex hook", level, "", None, &note, &mut || {
                codex_hook::herdr_hook_trusted(agents, cwd)
            });
        }
    }
    check_tools(&mut checks, agents, on_machine.as_ref(), cwd);
    checks
}

/// check_setup for the desktop app's runs over ACP (crate::acp), which run on this machine and need no herdr: for each
/// harness, at the level check_setup gives its CLI, that its ACP program is there, its command on host's PATH or its
/// adapter installed in env's data directory (crate::acp_adapter), that it answers `initialize`, as answers says, given
/// the harness (crate::acp::probe is the real one; a harness the app cannot run yet is answered as not), and that an
/// adapter's agent is logged in, as its answer's reported login and env tell (Installs::logged_in); then git, gh,
/// gitleaks, with cwd the project's checkout and origin, and the local quality gate, as check_setup checks them. env
/// is the environment the app's runs start their agents in. Makes no error, as check_setup; it changes nothing itself,
/// but answers may start each agent, which may write its own state.
pub fn check_acp_setup(
    host: &ProcessHost,
    env: &[(OsString, OsString)],
    cwd: Option<&str>,
    answers: &dyn Fn(&'static Harness) -> Result<SelfReport, OrchestratorError>,
) -> Vec<Check> {
    let mut checks: Vec<Check> = Vec::new();
    for h in &HARNESSES {
        let (level, note) = harness_level(h.kind);
        let program = h.acp_launch("default", None, None).map(|how| how.program);
        let installs = match program {
            Some(AcpProgram::Adapter(adapter)) => Some(Installs::in_environment(adapter, env.to_vec())),
            _ => None,
        };
        // Installing the CLI of a harness the app cannot run yet would not make its check pass.
        let fix = match program {
            Some(AcpProgram::OnPath(name)) => format!("install the {name} CLI"),
            Some(AcpProgram::Adapter(adapter)) => install_fix(adapter),
            None => unrunnable_fix(h, installs.as_ref()),
        };
        check(&mut checks, &format!("{} over ACP", h.kind), level, &fix, None, &note, &mut || {
            let path = match (program, &installs) {
                (Some(AcpProgram::Adapter(adapter)), Some(installs)) => match installs.installed() {
                    Some(installed) => installed.script,
                    None => return Err(Unmet::new(format!("{}'s ACP adapter is not installed", adapter.harness()))),
                },
                (Some(AcpProgram::OnPath(name)), _) => on_path(host, name)?,
                _ => on_path(host, h.kind)?,
            };
            let answer = answers(h).map_err(|e| Unmet::with_fix(e.0, &unrunnable_fix(h, installs.as_ref())))?;
            if let Some(installs) = &installs {
                installs.logged_in(answer.login.as_deref()).map_err(|e| Unmet::with_fix(e.detail, &e.fix))?;
            }
            Ok(format!("{path}: {}", answer.identity))
        });
    }
    check_tools(&mut checks, host, None, cwd);
    checks
}

/// The fix of an ACP check whose adapter is not installed.
fn install_fix(adapter: Adapter) -> String {
    format!("install {}'s ACP adapter with this dialog's button", adapter.harness())
}

/// The level of the checks of harness kind's CLI, and the note a failed one gets: Required for DEFAULT_HARNESS, which
/// a role runs in unless the workflow names another, and Optional for any other, which only some roles run in.
fn harness_level(kind: &str) -> (Level, String) {
    if kind == DEFAULT_HARNESS {
        (Level::Required, String::new())
    } else {
        (Level::Optional, format!("needed only for a role that runs in {kind}"))
    }
}

/// The fix of a harness h that does not answer over ACP: for one without an ACP launch, which the app cannot run yet,
/// what stands in for its install, whether its CLI is installed or not; for the others, whose program is there, to
/// make it answer: its adapter as installed in installs, given for a harness whose program is an adapter.
fn unrunnable_fix(h: &Harness, installs: Option<&Installs>) -> String {
    let Some(how) = h.acp_launch("default", None, None) else {
        return format!("run its roles in another harness: the app does not run {} yet", h.kind);
    };
    match (how.program, installs.and_then(Installs::installed)) {
        (AcpProgram::OnPath(name), _) => {
            format!("update the {} CLI, or check that `{name} {}` starts", h.kind, how.args.join(" "))
        }
        (AcpProgram::Adapter(_), Some(installed)) => {
            format!("check that `{} {}` starts", installed.node, installed.script)
        }
        (AcpProgram::Adapter(adapter), None) => install_fix(adapter),
    }
}

/// Add to checks the Checks every run needs whatever runs its agents, made on agents, the host they run on, each
/// skipped when on_machine, the Check of reaching that host, is given and not ok: git, gh, gitleaks, with cwd the
/// project's checkout, its origin and whether that is on GitHub, and the local quality gate, with the release that
/// judges the project.
fn check_tools(checks: &mut Vec<Check>, agents: &ProcessHost, on_machine: Option<&Check>, cwd: Option<&str>) {
    let fix = format!("install git {} or later", dotted(&GIT_MIN_VERSION));
    let git = check(checks, "git", Level::Required, &fix, on_machine, "", &mut || {
        tool_version(agents, "git", &GIT_MIN_VERSION)
    });
    let fix = "install gh (https://cli.github.com)";
    let gh = check(checks, "gh", Level::NeededForPr, fix, on_machine, "", &mut || gh_logged_in(agents));
    let level = Level::NeededForPr;
    let gitleaks = check(checks, "gitleaks", level, GITLEAKS_INSTALL, on_machine, "", &mut || {
        agents.gitleaks_problem().map_or_else(|| Ok("`gitleaks git` runs".to_string()), |p| Err(Unmet::new(p)))
    });
    // The project's checkout's Check, when cwd is given.
    let mut top = None;
    if let Some(cwd) = cwd {
        let fix = "choose a git checkout as the project (--cwd), or make one with git clone or git init";
        let checkout =
            check(checks, "git checkout", Level::NeededForPr, fix, Some(&git), "", &mut || top_level(agents, cwd));
        let fix = format!("git remote add {REMOTE} <url>");
        // Origin's URL as git gives it, with any login in it, so shown by url_shown alone; empty until its check reads
        // it.
        let mut url = String::new();
        let origin = check(checks, "origin", Level::NeededForPr, &fix, Some(&checkout), "", &mut || {
            url = agents.git(&checkout.detail, &["remote", "get-url", REMOTE])?.trim().to_string();
            Ok(url_shown(&url))
        });
        // What a run that opens a pull request checks before its first turn (Workflow::check_origin_on_github).
        let fix = format!("point {REMOTE} at a GitHub repository, or run with --no-pr");
        let needs = if gh.ok { &origin } else { &gh };
        let note = "a run without --no-pr refuses to start";
        check(checks, "origin on GitHub", Level::Optional, &fix, Some(needs), note, &mut || {
            let page = agents.github_repository(&url).map_err(|e| {
                let fix = "see what gh says and run doctor again, or run with --no-pr";
                Unmet::with_fix(OrchestratorError::from(e).0, fix)
            })?;
            page.ok_or_else(|| Unmet::new(format!("gh finds no GitHub repository at {}", origin.detail)))
        });
        top = Some(checkout);
    }
    // What a run with --quality-gate local checks before its interview (Workflow::check_before_interview's gitleaks and
    // local_gate::preflight), so the check cannot ask for less or more, and which release would judge the project. The
    // release is read first, so that a check failing for a tool still names it; a pin every run refuses fails the
    // check before the tools are asked after, one fix at a time. It asks nothing else of a checkout, so a project not
    // given, or not a checkout, does not skip it.
    let fix = "install or fix what it names where the agents run (docs/quality-gate.md, \"The local gate\")";
    let note = "needed only for --quality-gate local";
    check(checks, "local quality gate", Level::Optional, fix, on_machine, note, &mut || {
        let judged = judging_release(agents, top.as_ref().filter(|c| c.ok).map(|c| c.detail.as_str()))?;
        if !gitleaks.ok {
            let detail = format!("{}, and the gate scans each snapshot for secrets with it; {judged}", gitleaks.detail);
            return Err(Unmet::with_fix(detail, GITLEAKS_INSTALL));
        }
        local_gate::preflight(agents).map_err(|e| Unmet::new(format!("{}; {judged}", e.0)))?;
        Ok(format!("gitleaks, and all the gate's preflight asks for, are ready; {judged}"))
    });
}

/// Which octoflow-gate release judges the runs of the project whose checkout's top level is top on host, as the
/// checkout's ci/gate.pin reads now, worded for the local quality gate's check; with no top, which would judge a
/// project. Unmet: the pin cannot be read; it fails every gated run (ProjectRelease::Refused); it names a release newer
/// than the built-in one, whose report this octoflow may not read.
fn judging_release(host: &dyn Host, top: Option<&str>) -> Probed {
    let (built_in, _) = local_gate::parse_pin(local_gate::BUILT_IN_PIN)?;
    let Some(top) = top else {
        return Ok(format!(
            "a project is judged by octoflow-gate {built_in}, built in, unless its ci/gate.pin pins another"
        ));
    };
    // A run reads the pin from its base commit, which for a run that is to push
    // its branch is one origin's base branch holds, so what doctor tells to do with it counts once pushed.
    let follow = "delete ci/gate.pin, and commit and push that, to follow it";
    let held = |v: &str| format!("the checkout's ci/gate.pin holds its runs at octoflow-gate {v}");
    match local_gate::project_release(host, top)? {
        ProjectRelease::BuiltIn => {
            Ok(format!("the checkout has no ci/gate.pin, so octoflow-gate {built_in}, built in, judges its runs"))
        }
        ProjectRelease::Pinned(v, Some(Ordering::Less)) => {
            Ok(format!("{}, older than the built-in {built_in}: {follow}", held(&v)))
        }
        ProjectRelease::Pinned(v, Some(Ordering::Greater)) => Err(Unmet::with_fix(
            format!("{}, newer than the built-in {built_in}, whose report this octoflow may not read", held(&v)),
            &format!("update octoflow, or {follow}"),
        )),
        ProjectRelease::Pinned(v, _) => Ok(format!("{} (built in: {built_in})", held(&v))),
        ProjectRelease::Refused(why) => Err(Unmet::with_fix(
            why,
            "write a `<version> <sha256>` line of 0.7.0 or later, or delete ci/gate.pin to follow the built-in \
             release, and commit and push that",
        )),
    }
}

/// Add to checks, and return, the Check of probe, named name at level, with fix its fix when the probe brings none;
/// or, when needs is given and not ok, a Check skipped for it, probe not run. note is added to the detail of a Check
/// that is not ok.
fn check(
    checks: &mut Vec<Check>,
    name: &str,
    level: Level,
    fix: &str,
    needs: Option<&Check>,
    note: &str,
    probe: &mut dyn FnMut() -> Probed,
) -> Check {
    let mut c = match needs {
        Some(needs) if !needs.ok => skipped(name, level, needs),
        _ => match probe() {
            Ok(detail) => Check { name: name.to_string(), level, ok: true, detail, fix: String::new() },
            Err(unmet) => Check {
                name: name.to_string(),
                level,
                ok: false,
                detail: unmet.detail,
                fix: unmet.fix.unwrap_or_else(|| fix.to_string()),
            },
        },
    };
    if !c.ok && !note.is_empty() {
        c.detail = format!("{}; {note}", c.detail);
    }
    checks.push(c.clone());
    c
}

/// The Check of name, skipped because needs is not ok: not ok itself, its fix pointing at needs.
fn skipped(name: &str, level: Level, needs: &Check) -> Check {
    Check {
        name: name.to_string(),
        level,
        ok: false,
        detail: format!("skipped: needs {}", needs.name),
        fix: format!("fix {} first", needs.name),
    }
}

/// The Host the agents run on, None when it cannot be reached, and the Check of reaching herdr: as connect needs it,
/// from a herdr pane without herdr's machine; with one, the machine saved and enabled, and its SSH target answering
/// non-interactive SSH, which is skipped when local_herdr, the Check of herdr here, is not ok. Always Required.
fn reach_herdr(
    host: &ProcessHost,
    herdr: &ProcessHerdr,
    local_herdr: &Check,
    in_herdr_pane: bool,
) -> (Option<ProcessHost>, Check) {
    let name = "reaching herdr";
    let reached =
        |ok: bool, detail: String, fix: String| Check { name: name.into(), level: Level::Required, ok, detail, fix };
    let Some(machine) = herdr.machine() else {
        let check = match in_herdr_pane {
            true => reached(true, "inside a herdr pane".into(), String::new()),
            false => {
                let fix = "run from a herdr pane, or choose a herdr machine (--machine)";
                reached(false, "not inside a herdr pane".into(), fix.into())
            }
        };
        return (Some(host.clone()), check);
    };
    if !local_herdr.ok {
        return (None, skipped(name, Level::Required, local_herdr));
    }
    let remote = herdr.ssh_target().map_err(OrchestratorError::from).and_then(|target| {
        let remote = host.over_ssh(&target);
        remote.check(&["true"], None, DEFAULT_TIMEOUT)?;
        Ok((remote, target))
    });
    match remote {
        Ok((remote, target)) => {
            (Some(remote), reached(true, format!("herdr machine {machine}, over SSH to {target}"), String::new()))
        }
        Err(e) => {
            let fix = format!("save herdr machine {machine} and enable it, with non-interactive SSH to its target");
            (None, reached(false, e.0, fix))
        }
    }
}

/// Where command is on host's PATH. Unmet: it is not there.
fn on_path(host: &dyn Host, command: &str) -> Probed {
    let proc = host.run(&["sh", "-c", "command -v -- \"$1\"", "_", command], None, DEFAULT_TIMEOUT)?;
    let path = proc.stdout.trim();
    if proc.status != 0 || path.is_empty() {
        return Err(Unmet::new(format!("{command} is not on PATH")));
    }
    Ok(path.to_string())
}

/// argv's exit status and output, as host.run gives them, run within timeout seconds once on_path finds argv[0] on
/// host's PATH. Unmet as on_path's when it does not, or argv[0] is gone by the time it is started; and with the error
/// for any other failure to look it up or run it. Looking it up first through `sh -c` keeps the answer the same
/// whatever login shell an SSH command runs in (csh exits 1 for a missing command, not 127) and whatever status the
/// tool itself exits with.
fn run_tool(host: &dyn Host, argv: &[&str], timeout: u64) -> Result<Completed, Unmet> {
    on_path(host, argv[0])?;
    run_found(host, argv, timeout)
}

/// run_tool's run of argv, for an argv[0] on_path has already found.
fn run_found(host: &dyn Host, argv: &[&str], timeout: u64) -> Result<Completed, Unmet> {
    match host.exec(argv, None, timeout) {
        Err(ExecError::NotFound(_)) => Err(Unmet::new(format!("{} is not on PATH", argv[0]))),
        Err(ExecError::TimedOut(e) | ExecError::Failed(e)) => Err(e.into()),
        Ok(exec) => Ok(decoded(exec)?),
    }
}

/// What `command --version` prints, once command is on host's PATH and the first version number it prints is
/// minimum or later. Unmet: it is missing, prints no version or an older one, or fails.
fn tool_version(host: &dyn Host, command: &str, minimum: &[u64]) -> Probed {
    let argv = [command, "--version"];
    let said = checked(host, &argv, run_tool(host, &argv, DEFAULT_TIMEOUT)?)?.trim().to_string();
    let Some(number) = version_number(&said) else {
        return Err(Unmet::new(format!("{command} --version prints no version number: {said:?}")));
    };
    let parts: Vec<u64> = number.split('.').map(|n| n.parse().unwrap_or(u64::MAX)).collect();
    if parts.as_slice() < minimum {
        return Err(Unmet::new(format!("{command} {number} is older than {}", dotted(minimum))));
    }
    Ok(said)
}

/// The session id doctor puts in a resumed flag set (Harness::launch_flag_sets): no session of anyone's, and never
/// passed to a harness, since doctor only reads its help.
const PROBED_SESSION: &str = "octoflow-doctor";

/// That h's CLI, which on_path found on host's PATH, offers every flag a run may start it with: each argument starting
/// with `-` of each of Harness::launch_flag_sets is an option the help of the command that set starts lists, as
/// help_lists reads it. That help is what `<kind> --help` prints, or `<kind> <subcommand> --help` for a set that
/// starts with a subcommand (codex's `resume`), on stdout and stderr together (agy prints its help on stderr), its
/// colour codes left out; each is read once. A subcommand's help must be its own, as help_is_of reads it: clap takes
/// an unknown word for a prompt and prints the top-level help. A flag's value is not checked. Unmet, with the fix of
/// updating the CLI, naming the help command and the first line it printed when it exits non-zero, the subcommand
/// when its help is not its own, or the flag and the help command at the first flag a help does not list; and with
/// the error for a help that times out or cannot be started.
fn takes_its_flags(host: &dyn Host, h: &Harness) -> Result<(), Unmet> {
    let kind = h.kind;
    let fix = format!("update the {kind} CLI where the agents run, or octoflow if {kind} is already current");
    let mut helps: Vec<(Vec<&str>, String)> = Vec::new();
    let sets = h.launch_flag_sets(PROBED_SESSION);
    for flags in &sets {
        let subcommand = flags.first().map(String::as_str).filter(|word| !word.starts_with('-'));
        let argv: Vec<&str> = std::iter::once(kind).chain(subcommand).chain(["--help"]).collect();
        let help = match helps.iter().position(|(read, _)| *read == argv) {
            Some(i) => &helps[i].1,
            None => {
                helps.push((argv.clone(), read_help(host, &argv, subcommand, &fix)?));
                &helps[helps.len() - 1].1
            }
        };
        if let Some(flag) = flags.iter().find(|word| word.starts_with('-') && !help_lists(help, word)) {
            let detail = format!("`{}` lists no {flag}, a flag a run passes {kind}", argv.join(" "));
            return Err(Unmet::with_fix(detail, &fix));
        }
    }
    Ok(())
}

/// The help argv prints, `<kind> --help` or `<kind> <subcommand> --help` as takes_its_flags builds it: stdout and
/// stderr together, its colour codes left out. Unmet with fix: argv exits non-zero, naming it, its status and the first
/// line it printed; or, with subcommand given, what it prints is not that subcommand's help, as help_is_of reads it;
/// or, without fix, the error of a help that times out or cannot be started.
fn read_help(host: &dyn Host, argv: &[&str], subcommand: Option<&str>, fix: &str) -> Result<String, Unmet> {
    let kind = argv[0];
    let proc = run_found(host, argv, DEFAULT_TIMEOUT)?;
    if proc.status != 0 {
        let said = [proc.stderr.as_str(), proc.stdout.as_str()]
            .iter()
            .find_map(|out| out.lines().map(str::trim).find(|l| !l.is_empty()))
            .map(|l| format!(": {l}"))
            .unwrap_or_default();
        let detail = format!("{kind}'s help cannot be read: `{}` exits {}{said}", argv.join(" "), proc.status);
        return Err(Unmet::with_fix(detail, fix));
    }
    let help = without_colour(&format!("{}\n{}", proc.stdout, proc.stderr));
    if let Some(word) = subcommand {
        if !help_is_of(&help, &[kind, word]) {
            let detail = format!("`{}` prints no help of {kind} {word}, which a run resumes with", argv.join(" "));
            return Err(Unmet::with_fix(detail, fix));
        }
    }
    Ok(help)
}

/// The deepest a help's option line is indented, in columns: clap's long-only options sit at 6, every help recorded
/// in engine/tests/data/help/ puts the rest at 2, and its descriptions start at 10 (codex) or deeper.
const OPTION_INDENT_MAX: usize = 8;

/// Whether help, what a CLI's `--help` prints, lists flag as an option: whether one of its lines, indented no deeper
/// than OPTION_INDENT_MAX columns, starts with a run of words each starting with `-`, and one of those words, less a
/// trailing comma and anything from an `=` on, is flag. So `-r, --resume [value]`, `--session, -s string` and
/// `--mode   Set the mode` list theirs, while a flag only named in another's description, also at the start of a
/// wrapped description line, or one a listed flag merely begins with (`--session` of `--session-id`), is not listed.
fn help_lists(help: &str, flag: &str) -> bool {
    help.lines().filter(|line| line.len() - line.trim_start().len() <= OPTION_INDENT_MAX).any(|line| {
        line.split_whitespace()
            .take_while(|word| word.starts_with('-'))
            .any(|word| word.trim_end_matches(',').split('=').next() == Some(flag))
    })
}

/// Whether help is the help of the command of words, such as `["codex", "resume"]`: whether one of its lines starts
/// with those words, after a `Usage:` word where it has one, as clap's `Usage: codex resume [OPTIONS]` does.
fn help_is_of(help: &str, words: &[&str]) -> bool {
    help.lines().any(|line| {
        let mut said = line.split_whitespace().peekable();
        said.next_if(|word| word.eq_ignore_ascii_case("usage:"));
        words.iter().all(|word| said.next() == Some(*word))
    })
}

/// text without its ANSI CSI sequences (ESC `[`, parameter and intermediate bytes, a final byte from `@` to `~`), the
/// colour and bold codes a CLI prints when CLICOLOR_FORCE or FORCE_COLOR is set, even into a pipe. An unfinished
/// sequence at the end is dropped.
fn without_colour(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        } else {
            plain.push(c);
        }
    }
    plain
}

/// The first version number in text, the first match of `\d+(?:\.\d+)+`: ASCII digits, then one or more groups of
/// a dot and digits.
fn version_number(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let digits_from = |i: usize| bytes[i..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut i = 0;
    while i < bytes.len() {
        let n = digits_from(i);
        if n == 0 {
            i += 1;
            continue;
        }
        let mut end = i + n;
        while end + 1 < bytes.len() && bytes[end] == b'.' && bytes[end + 1].is_ascii_digit() {
            end += 1 + digits_from(end + 1);
        }
        if end > i + n {
            return Some(&text[i..end]);
        }
        // A number without a dot after it is no version; one of its own digits cannot start one either.
        i += n;
    }
    None
}

/// The states `herdr integration status` gives the integrations on a host, asked once, when first needed.
struct IntegrationStatus<'h> {
    host: &'h dyn Host,
    /// By integration name (Harness::integration); or why herdr could not be asked; None until asked.
    states: Option<Result<Vec<(String, String)>, String>>,
}

impl<'h> IntegrationStatus<'h> {
    fn new(host: &'h dyn Host) -> IntegrationStatus<'h> {
        IntegrationStatus { host, states: None }
    }

    /// The state of the integration of the name when it is current, such as "current (v10)". Unmet: it is in any
    /// other, or not listed, and with herdr's fix when herdr cannot be asked.
    fn current(&mut self, name: &str) -> Probed {
        let host = self.host;
        let states = self.states.get_or_insert_with(|| {
            host.check(&["herdr", "integration", "status"], None, DEFAULT_TIMEOUT)
                .map(|listing| integration_states(&listing))
                .map_err(|e| e.0)
        });
        let states = states.as_ref().map_err(|e| {
            Unmet::with_fix(
                e.clone(),
                "update herdr with `herdr update`, then check that `herdr integration status` runs",
            )
        })?;
        let Some((_, state)) = states.iter().find(|(n, _)| n == name) else {
            return Err(Unmet::new(format!("herdr integration status does not list {name}")));
        };
        if !state.starts_with("current") {
            return Err(Unmet::new(state.clone()));
        }
        Ok(state.clone())
    }
}

/// Each integration's state, by its name, from `herdr integration status`, whose lines read
/// `<name>: current (vN) (<path>)`, `<name>: not installed (<path>)` or the like for another state, and a name may
/// carry a note, as `letta (experimental): ...`. The state is what follows the colon, the path left out. A name listed
/// twice has its last state. A line is read as the pattern `(\S+)[^:]*: (.*?)(?: \([^()]*\))?` reads it, a blank
/// (`\S`'s complement) being what char::is_whitespace takes.
pub fn integration_states(listing: &str) -> Vec<(String, String)> {
    let mut states: Vec<(String, String)> = Vec::new();
    for line in listing.lines() {
        let line = line.trim();
        let Some((name, state)) = integration_line(line) else { continue };
        match states.iter_mut().find(|(n, _)| *n == name) {
            Some(entry) => entry.1 = state,
            None => states.push((name, state)),
        }
    }
    states
}

/// The name and state one stripped line of `herdr integration status` gives, as integration_states reads it; None
/// for a line in no such form.
fn integration_line(line: &str) -> Option<(String, String)> {
    // The name is the longest run of non-blanks at the start after which the first colon is followed by a space.
    let run = line.char_indices().find(|&(_, c)| c.is_whitespace()).map_or(line.len(), |(i, _)| i);
    let ends = line[..run].char_indices().map(|(i, c)| i + c.len_utf8()).rev();
    for end in ends {
        let rest = &line[end..];
        let Some(colon) = rest.find(':') else { continue };
        if rest[colon + 1..].starts_with(' ') {
            let state = &rest[colon + 2..];
            return Some((line[..end].to_string(), without_path(state).to_string()));
        }
    }
    None
}

/// state without a last ` (<path>)`, a parenthesis holding no parenthesis that ends it.
fn without_path(state: &str) -> &str {
    let Some(inner) = state.strip_suffix(')') else { return state };
    match inner.rfind(['(', ')']) {
        Some(open) if inner[open..].starts_with('(') && inner[..open].ends_with(' ') => &state[..open - 1],
        _ => state,
    }
}

/// That gh is on host's PATH and logged in. Unmet with the fix for what is not.
fn gh_logged_in(host: &dyn Host) -> Probed {
    let proc = run_tool(host, &["gh", "auth", "status"], NETWORK_TIMEOUT)?;
    if proc.status != 0 {
        let said = Some(proc.stderr.trim()).filter(|s| !s.is_empty()).unwrap_or_else(|| proc.stdout.trim());
        let said: Vec<&str> = said.lines().take(4).map(str::trim).collect();
        let said = said.join(" ");
        let detail = if said.is_empty() { String::new() } else { format!(": {said}") };
        return Err(Unmet::with_fix(format!("gh auth status fails{detail}"), "gh auth login"));
    }
    Ok("logged in".to_string())
}

/// The top level of the git checkout cwd is in on host, a leading ~ in cwd being host's home as Host::resolve_dir
/// reads it. Unmet: cwd is no directory there, or in no checkout.
fn top_level(host: &dyn Host, cwd: &str) -> Probed {
    let path = host.resolve_dir(cwd)?;
    let proc = host.git_run(&path, &["rev-parse", "--show-toplevel"], DEFAULT_TIMEOUT)?;
    if proc.status != 0 {
        let first = proc.stderr.trim().lines().next().map(|l| format!(": {l}")).unwrap_or_default();
        return Err(Unmet::new(format!("{cwd} is not in a git checkout{first}")));
    }
    Ok(proc.stdout.trim().to_string())
}

#[cfg(test)]
mod tests;
