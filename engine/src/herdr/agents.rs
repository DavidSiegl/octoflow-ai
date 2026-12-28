//! herdr as the agent backend: every Herdr is an Agents, and every Workspaces a RunPlaces. A run's agents run in a
//! herdr workspace of its own, one pane per role, laid out as next_record says; the run's state keeps the workspace,
//! its root pane, the server it is in, and each agent's herdr name and pane.

use super::{workspace_label, Agent, Direction, Herdr, HerdrError, Workspaces};
use crate::agents::{
    Activity, AgentError, AgentLaunch, Agents, LaunchedModel, LimitStanding, RunPlaces, Seen, Started, Waiting,
};
use crate::env::COMMITS_AS_MADE;
use crate::error::OrchestratorError;
use crate::harness::{harness, Usage};
use crate::host::Host;
use crate::human::Human;
use crate::state::{AgentRecord, Backend, RunState};

/// How many of a session log's last lines are read for the limit it ends with (Agents::usage_limit), since a long
/// session's log is megabytes and an idle agent's is read at each poll: well above the few lines of bookkeeping that
/// follow a limit, and enough to find the limit before it, where the agent has not worked since.
const LIMIT_LOG_LINES: u32 = 100;

impl From<HerdrError> for AgentError {
    /// herdr's own errors, with a code, are refusals; the rest are failures.
    fn from(e: HerdrError) -> AgentError {
        match e {
            HerdrError::Herdr { .. } => AgentError::Refused(e.into()),
            HerdrError::Unreached(e) | HerdrError::Failed(e) => AgentError::Failed(e),
        }
    }
}

impl<H: Herdr + ?Sized> Agents for H {
    fn bind(&self, run: &mut RunState) {
        run.herdr_server = self.server();
    }

    /// The run's workspace is kept only in the server the run saved, and only when that is the one this Herdr reaches
    /// (keeps_saved_workspace); a new one is opened in the server reached, which the run then saves.
    fn open(&self, run: &mut RunState, human: &dyn Human) -> Result<bool, AgentError> {
        if run.backend != Backend::Herdr {
            return Err(AgentError::Failed(OrchestratorError(format!(
                "run {} runs its agents over ACP, not in herdr; the desktop app drives it",
                run.run_id
            ))));
        }
        if keeps_saved_workspace(self, run, human)? {
            human.log(&format!("run {} resumes in herdr workspace {}", run.run_id, run.workspace_id));
            // A run that saved no server, from before runs saved one, saves the one it is now found in.
            if run.herdr_server.is_none() && self.server().is_some() {
                run.herdr_server = self.server();
                return Ok(true);
            }
            return Ok(false);
        }
        let label = workspace_label(&run.run_id, &run.task);
        let (workspace, root) = self.create_workspace(run.work_dir(), &label)?;
        (run.workspace_id, run.root_pane) = (workspace, root);
        run.herdr_server = self.server();
        human.log(&format!("run {} in herdr workspace {}", run.run_id, run.workspace_id));
        Ok(true)
    }

    fn close(&self, run: &RunState, human: &dyn Human) {
        if let Err(e) = self.end(run) {
            human.log(&format!("could not close herdr workspace {}: {e}", run.workspace_id));
        }
    }

    fn close_unless_inside(&self, run: &RunState, human: &dyn Human) -> Option<String> {
        // Left open too when it cannot be told: a stray workspace costs less than the orchestrator.
        if runs_inside(self, run).unwrap_or(true) {
            return Some(tell_left_open(run, human));
        }
        // A resume that failed again finds the workspace its run saved closed already. One that cannot be looked up is
        // closed all the same, which logs why it cannot be.
        if !matches!(self.place(run), Ok(None)) {
            self.close(run, human);
        }
        None
    }

    /// In the workspace left open, the agents' panes are closed, but for the orchestrator's own. herdr finds a role's
    /// agent by its name in the whole server, so one that still runs after that, its pane not closed or moved to another
    /// workspace, would be given the turns meant for the new one.
    fn vacate(&self, run: &mut RunState, human: &dyn Human) -> Result<(), AgentError> {
        if runs_inside(self, run)? {
            tell_left_open(run, human);
            let own = self.own_pane();
            for agent in run.agents.values_mut() {
                let pane = std::mem::take(&mut agent.pane);
                if pane.is_empty() || own.as_ref() == Some(&pane) {
                    continue;
                }
                if let Err(e) = self.close_pane(&pane) {
                    human.log(&format!("could not close pane {pane} of {}: {e}", agent.name));
                }
            }
            run.workspace_id.clear();
            run.root_pane.clear();
        }
        if !run.workspace_id.is_empty() {
            self.close(run, human);
            return Ok(());
        }
        // Also for a workspace an earlier call left, whose agent may run still.
        for agent in run.agents.values() {
            if self.agent(&agent.name)?.is_some() {
                return Err(AgentError::Failed(OrchestratorError(format!(
                    "agent {} of the run still runs, in a herdr workspace the run has left; have it exit, and resume \
                     the run from a pane it does not run in",
                    agent.name
                ))));
            }
        }
        Ok(())
    }

    /// The layout: the first role of order in the root pane, the second to the right of it, each further one below
    /// the one before. A role whose neighbour's pane is gone is split off any pane of the run that is left.
    fn next_record(
        &self,
        run: &RunState,
        role: &str,
        order: &[String],
        harness: &str,
    ) -> Result<AgentRecord, AgentError> {
        let name = format!("{role}-{}", run.key());
        let i = order.iter().position(|r| r == role).unwrap_or(0);
        let pane_of = |r: &str| run.agents.get(r).map(|a| a.pane.clone()).filter(|p| !p.is_empty());
        let old = pane_of(role).unwrap_or_else(|| if i == 0 { run.root_pane.clone() } else { String::new() });
        if !old.is_empty() && self.pane_exists(&old)? {
            return Ok(AgentRecord::new(&name, &old, harness));
        }
        let (parent, direction) = if i >= 2 {
            (pane_of(&order[i - 1]).unwrap_or_default(), Direction::Down)
        } else {
            (run.root_pane.clone(), Direction::Right)
        };
        let mut survivors = vec![parent, run.root_pane.clone()];
        survivors.extend(run.agents.values().map(|a| a.pane.clone()));
        let mut tried = vec![];
        for pane in survivors {
            if pane.is_empty() || pane == old || tried.contains(&pane) {
                continue;
            }
            if self.pane_exists(&pane)? {
                let split = self.split(&pane, direction, run.work_dir())?;
                return Ok(AgentRecord::new(&name, &split, harness));
            }
            tried.push(pane);
        }
        Err(AgentError::Failed(OrchestratorError(format!(
            "no pane of run {} is left in herdr workspace {}",
            run.run_id, run.workspace_id
        ))))
    }

    /// herdr's `agent start` passes the agent arguments only, and the pane's shell is the herdr server's child, not this
    /// process's: so COMMITS_AS_MADE and the environment the harness's launch needs are exported in that shell first.
    fn start(&self, run: &RunState, role: &str, launch: &AgentLaunch) -> Result<Started, AgentError> {
        let (name, pane) = (agent_name(run, role), pane(run, role));
        let h = harness(launch.harness)?;
        self.rename_pane(pane, launch.label)?;
        let args = h.launch(launch.permission_mode, launch.model, launch.session, launch.extra_dir);
        let (variable, value) = COMMITS_AS_MADE;
        self.export(pane, &[vec![(variable.to_string(), value.to_string())], args.env].concat())?;
        // What the harness said before it gave up is only in the pane.
        let started = self.start_agent(name, pane, h.kind, &args.args).map_err(|e| match e {
            HerdrError::Herdr { code, message } if code == "timeout" => {
                HerdrError::Herdr { code, message: format!("{message}; see pane {pane}") }
            }
            e => e,
        });
        let asking = !started?;
        let mode = launch.permission_mode.filter(|m| !m.is_empty());
        let unpassed = mode.filter(|mode| h.permission_args(mode).is_none()).map(|mode| h.without_mode(mode));
        // herdr reports nothing of the model a harness took from its flag, so the launch's is taken as given.
        Ok(Started { asking, unpassed: unpassed.into_iter().collect(), model_said: LaunchedModel::Given })
    }

    fn wait_ready(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError> {
        wait_for(self, agent_name(run, role), seconds, &["idle", "done"], true)
    }

    fn find(&self, run: &RunState, role: &str) -> Result<Option<Seen>, AgentError> {
        Ok(self.agent(agent_name(run, role))?.map(seen))
    }

    fn usage_limit(
        &self,
        run: &RunState,
        host: &dyn Host,
        role: &str,
        activity: Activity,
    ) -> Result<LimitStanding, AgentError> {
        let kind = run.harness(role);
        let h = harness(kind)?;
        let Some(session) =
            run.agents.get(role).and_then(|a| a.session.as_deref()).filter(|_| h.logs_standing_limits())
        else {
            return Ok(LimitStanding::Clear);
        };
        Ok(match activity {
            Activity::Working | Activity::Unknown => LimitStanding::Unsettled,
            // It asks the human something, which a refused prompt does not get to.
            Activity::Blocked => LimitStanding::Clear,
            Activity::Idle => {
                // Asked again at the next poll, so an error told here would be told at each.
                let log = host.session_log(kind, session, Some(LIMIT_LOG_LINES)).ok().flatten();
                log.and_then(|log| h.standing_limit(&log)).map_or(LimitStanding::Clear, LimitStanding::Reached)
            }
        })
    }

    fn prompt(&self, run: &RunState, role: &str, text: &str) -> Result<bool, AgentError> {
        match Herdr::prompt(self, agent_name(run, role), text) {
            Ok(()) => Ok(true),
            Err(e) if has_exited(&e) => Ok(false),
            // Refused so too while an agent that has just quit is still on record, not only for one that is blocked.
            Err(e) if e.code() == Some("agent_not_ready") && self.find(run, role)?.is_none() => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Taken once herdr reports the agent working or blocked; idle and done do not count, since an agent shows them
    /// before taking a prompt too.
    fn wait_taken(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError> {
        wait_for(self, agent_name(run, role), seconds, &["working", "blocked"], false)
    }

    fn show(&self, run: &RunState, role: &str) -> Result<(), AgentError> {
        Ok(self.focus(agent_name(run, role))?)
    }

    /// The human types into the agent's pane, which needs nothing of herdr.
    fn await_human(&self, _run: &RunState, _role: &str, _why: Waiting) {}

    fn end_human_wait(&self, _run: &RunState, _role: &str) {}

    fn whereabouts(&self, run: &RunState, role: &str) -> String {
        format!("pane {}", pane(run, role))
    }

    fn settle(&self, _run: &RunState) {}

    fn cancel(&self, _run: &RunState) {}

    fn session_usage(
        &self,
        _run: &RunState,
        host: &dyn Host,
        kind: &str,
        session: &str,
    ) -> Result<Option<Vec<Usage>>, OrchestratorError> {
        let Some(h) = harness(kind).ok().filter(|h| h.logs_usage()) else { return Ok(None) };
        Ok(host.session_log(kind, session, None)?.map(|log| h.session_usage(&log)))
    }

    fn waited_seconds(
        &self,
        _run: &RunState,
        _role: &str,
        _from: i64,
        _to: i64,
    ) -> Result<Option<i64>, OrchestratorError> {
        Ok(None)
    }
}

impl<W: Workspaces + ?Sized> RunPlaces for W {
    /// The workspace in the herdr server the run saved.
    fn place(&self, run: &RunState) -> Result<Option<String>, AgentError> {
        let workspace = run.workspace_id.as_str();
        if workspace.is_empty() || !self.workspace_exists(workspace, run.herdr_server.as_ref())? {
            return Ok(None);
        }
        Ok(Some(format!("workspace {workspace}")))
    }

    fn end(&self, run: &RunState) -> Result<(), AgentError> {
        if run.workspace_id.is_empty() {
            return Ok(());
        }
        Ok(self.close_workspace(&run.workspace_id, run.herdr_server.as_ref())?)
    }
}

/// Whether this orchestrator runs in the run's workspace, so that closing it would end the orchestrator: the workspace
/// of its pane has the id the run saved, in the herdr server the run saved, as each server numbers its own. The pane's
/// server is taken to be the one herdr reaches, as it is unless the human points the command in the pane at another.
/// Errors: herdr cannot be asked whether it reaches the run's server.
fn runs_inside<H: Herdr + ?Sized>(herdr: &H, run: &RunState) -> Result<bool, HerdrError> {
    if herdr.own_workspace().is_none_or(|own| own != run.workspace_id) {
        return Ok(false);
    }
    run.herdr_server.as_ref().map_or(Ok(true), |saved| herdr.reaches(saved))
}

/// Tell human in a log line that the run's workspace stays open around this orchestrator; gives it as the line names it,
/// "herdr workspace w1".
fn tell_left_open(run: &RunState, human: &dyn Human) -> String {
    let place = format!("herdr workspace {}", run.workspace_id);
    human.log(&format!("leaving {place} open, as this orchestrator runs in it"));
    place
}

/// Whether the run resumes in the workspace it saved: true when that workspace still exists in the herdr server the run
/// saved, and that server is the one herdr reaches (Herdr::reaches); a run that saved no server looks in the one herdr
/// reaches. False for a run with no workspace yet. When false for a run that had one, its agents' panes are cleared, as
/// a new workspace is to be opened, and a workspace still open in another server is closed there, since the engine
/// could give its panes no command; a close that fails is only logged. Errors: herdr cannot be asked whether the
/// server is reached or the workspace exists.
fn keeps_saved_workspace<H: Herdr + ?Sized>(
    herdr: &H,
    run: &mut RunState,
    human: &dyn Human,
) -> Result<bool, HerdrError> {
    if run.workspace_id.is_empty() {
        return Ok(false);
    }
    let saved = run.herdr_server.as_ref();
    let elsewhere = match saved {
        Some(saved) => !herdr.reaches(saved)?,
        None => false,
    };
    let exists = herdr.workspace_exists(&run.workspace_id, saved)?;
    if exists && !elsewhere {
        return Ok(true);
    }
    if exists {
        human.log(&format!(
            "herdr workspace {} is in another herdr server than this one; closing it there and opening a new one here",
            run.workspace_id
        ));
        // A workspace left open is only a stray one; the run goes on without it.
        if let Err(e) = herdr.close_workspace(&run.workspace_id, saved) {
            human.log(&format!("cannot close herdr workspace {}: {e}", run.workspace_id));
        }
    } else {
        human.log(&format!("herdr workspace {} is gone; opening a new one", run.workspace_id));
    }
    // The handoff files are the whole contract between roles, so a new workspace loses nothing a role needs; its panes
    // went with the old one.
    for agent in run.agents.values_mut() {
        agent.pane.clear();
    }
    Ok(false)
}

/// Wait at most seconds for herdr's agent name to show one of statuses: true once it does, false when the time runs out
/// first, and exited when the agent has exited (has_exited).
fn wait_for<H: Herdr + ?Sized>(
    herdr: &H,
    name: &str,
    seconds: u64,
    statuses: &[&str],
    exited: bool,
) -> Result<bool, AgentError> {
    match herdr.wait(name, Some(seconds * 1000), statuses) {
        Ok(_) => Ok(true),
        Err(e) if has_exited(&e) => Ok(exited),
        Err(e) if e.code() == Some("timeout") => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Whether e, a command's on an agent, says that the agent has exited: agent_not_found, or agent_not_running for one
/// that has just quit, whose record herdr still has.
fn has_exited(e: &HerdrError) -> bool {
    matches!(e.code(), Some("agent_not_found" | "agent_not_running"))
}

/// The herdr name of the role's agent; "" before it has one.
fn agent_name<'r>(run: &'r RunState, role: &str) -> &'r str {
    run.agents.get(role).map_or("", |a| &a.name)
}

/// The pane of the role's agent; "" before it has one, or once its workspace was found gone.
fn pane<'r>(run: &'r RunState, role: &str) -> &'r str {
    run.agents.get(role).map_or("", |a| &a.pane)
}

/// herdr's record of an agent as the backend reports it: idle and done are both Idle.
fn seen(agent: Agent) -> Seen {
    let activity = match agent.status.as_str() {
        "working" => Activity::Working,
        "blocked" => Activity::Blocked,
        "idle" | "done" => Activity::Idle,
        _ => Activity::Unknown,
    };
    Seen { activity, session: agent.session.filter(|s| !s.is_empty()) }
}
