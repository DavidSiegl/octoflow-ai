//! FakeHerdr, the herdr the Workflow tests run on: each role's agent played by a script of turns.

use std::cell::{RefCell, RefMut};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;

use super::{Agent, Direction, Herdr, HerdrError, HerdrServer, Workspaces};
use crate::error::OrchestratorError;
use crate::harness::{harness, Resume};
use crate::host::fake::FakeHost;
use crate::host::Host;
use crate::interrupt::Interrupt;
use crate::state::RunState;

/// One turn of a role's agent: given the prompt it was sent, the run's state and the host, it may write files, as an
/// agent writes its handoff file, or have the host's clock write them later, and gives the status the agent shows
/// afterwards.
pub(crate) type Turn = Box<dyn FnMut(&str, &RunState, &Rc<FakeHost>) -> String>;

/// herdr played in memory: each agent prompted plays its role's next turn from the script at once. An agent's role is
/// its name up to the first `-`, as the engine names agents `<role>-<key>`.
pub(crate) struct FakeHerdr {
    /// The machine the turns write to.
    host: Rc<FakeHost>,
    /// What it holds and records (FakeHerdrState), behind a RefCell as the trait's methods take &self.
    state: RefCell<FakeHerdrState>,
}

/// A command FakeHerdr was given, as it records it in calls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Call {
    Workspace { label: String },
    Split { pane: String, direction: Direction },
    Rename { pane: String, label: String },
    Export { pane: String, vars: Vec<(String, String)> },
    Start { name: String, pane: String, args: Vec<String> },
    Prompt { name: String },
    Focus { name: String },
    ClosePane { pane: String },
    Close { workspace: String },
}

/// What a FakeHerdr holds and records.
pub(crate) struct FakeHerdrState {
    /// The run's state as a turn is given it while the host holds no state.json of the run: the test's. Once it holds
    /// one, a turn is given that: the Workflow's state as the run last saved it (its claim, and each phase and step),
    /// its worktree included, but behind the live state by whatever changed since, as the Workflow saves a turn's
    /// prompted marker only after the prompt. A test whose turn needs to read or change the live state needs the
    /// Workflow's own state handed to the fake.
    pub run: RunState,
    /// By role, its agent's turns still to play, in order.
    pub script: HashMap<String, VecDeque<Turn>>,
    /// Every command that changes something or shows the human something, in order.
    pub calls: Vec<Call>,
    /// How many panes were made, the root pane of each workspace included.
    pub panes: usize,
    /// The status of each agent alive, by name; an agent that has exited has none.
    pub statuses: HashMap<String, String>,
    /// The session each agent runs in, by name.
    pub sessions: HashMap<String, String>,
    /// Sessions a harness cannot resume: an agent started into one exits at once.
    pub lost_sessions: HashSet<String>,
    /// (name, kind) of each agent started, in order.
    pub kinds: Vec<(String, String)>,
    /// The workspaces open in the fake's own server (server).
    pub workspaces: HashSet<String>,
    /// The workspaces open in other herdr servers of this machine, each with its server.
    pub foreign_workspaces: HashSet<(HerdrServer, String)>,
    /// The panes open.
    pub live_panes: HashSet<String>,
    /// By name, the pane each agent was last started in: closing it ends the agent.
    pub agent_panes: HashMap<String, String>,
    /// The until of each wait but a delivery check's.
    pub waits: Vec<Vec<String>>,
    /// (name, timeout_ms) of each wait for an agent to take a prompt: a wait until working.
    pub deliveries: Vec<(String, Option<u64>)>,
    /// By role, how many of its next prompts its agent drops: it stays as it was and writes nothing.
    pub dropped: HashMap<String, u32>,
    /// (name, text) of each prompt sent, dropped or not.
    pub prompts: Vec<(String, String)>,
    /// By name, whether the agent took its last prompt.
    pub taken: HashMap<String, bool>,
    /// Roles whose agent is blocked on a startup dialog when it starts.
    pub blocked_at_start: HashSet<String>,
    /// ("workspace" or "split", cwd) of each workspace created and pane split.
    pub cwds: Vec<(String, String)>,
    /// What every wait does instead of the above, when set, given (name, timeout_ms, until): a test's own wait.
    pub wait_with: Option<WaitWith>,
    /// The error close_workspace and close_pane fail with, when set.
    pub close_error: Option<HerdrError>,
    /// The error reaches fails with, when set.
    pub reaches_error: Option<HerdrError>,
    /// The error agent, the look-up of an agent by name, fails with, when set.
    pub agent_error: Option<HerdrError>,
    /// Run before each command calls records, given it, when set: what a test does before the fake's own focus,
    /// workspace or other command.
    pub before_call: Option<BeforeCall>,
    /// The run's Ctrl-C, when set: one a turn raises fails the prompt that played it, so that nothing after the
    /// prompt runs, as ProcessHerdr's prompt fails when the
    /// Ctrl-C comes while it runs, even once herdr has delivered it.
    pub interrupt: Option<Interrupt>,
    /// Run first by every prompt, given (name, text), when set: an error it gives is the prompt's, which then plays
    /// nothing; a test's own herdr prompt, such as a real ProcessHerdr's.
    pub prompt_with: Option<PromptWith>,
    /// What server answers: the herdr server the fake stands for. None, as for a herdr machine, unless a test sets it.
    pub server: Option<HerdrServer>,
    /// Other names of the fake's server, each naming it another way, as herdr resolves them (Herdr::reaches).
    pub aliases: Vec<HerdrServer>,
    /// What own_workspace answers: the workspace of the pane the orchestrator runs in. None unless a test sets it.
    pub own_workspace: Option<String>,
    /// What own_pane answers: the pane the orchestrator runs in. None unless a test sets it.
    pub own_pane: Option<String>,
    /// (workspace, server) of each Workspaces call, in order, the server being the one the call reached: the one it
    /// was given, else server's.
    pub reached: Vec<(String, Option<HerdrServer>)>,
}

/// A test's own wait (FakeHerdrState::wait_with).
pub(crate) type WaitWith = Box<dyn FnMut(&str, Option<u64>, &[&str]) -> Result<String, HerdrError>>;
/// A test's prompt (FakeHerdrState::prompt_with).
pub(crate) type PromptWith = Box<dyn FnMut(&str, &str) -> Result<(), HerdrError>>;
/// A test's hook on commands (FakeHerdrState::before_call).
pub(crate) type BeforeCall = Box<dyn FnMut(&Call)>;

impl FakeHerdr {
    /// herdr playing each role's agent from script, turn by turn, on host, each turn given run.
    pub fn new(host: Rc<FakeHost>, run: RunState, script: Vec<(&str, Vec<Turn>)>) -> FakeHerdr {
        let script = script.into_iter().map(|(role, turns)| (role.to_string(), VecDeque::from(turns))).collect();
        FakeHerdr {
            host,
            state: RefCell::new(FakeHerdrState {
                run,
                script,
                calls: vec![],
                panes: 0,
                statuses: HashMap::new(),
                sessions: HashMap::new(),
                lost_sessions: HashSet::new(),
                kinds: vec![],
                workspaces: HashSet::new(),
                foreign_workspaces: HashSet::new(),
                live_panes: HashSet::new(),
                agent_panes: HashMap::new(),
                waits: vec![],
                deliveries: vec![],
                dropped: HashMap::new(),
                prompts: vec![],
                taken: HashMap::new(),
                blocked_at_start: HashSet::new(),
                cwds: vec![],
                wait_with: None,
                close_error: None,
                reaches_error: None,
                agent_error: None,
                before_call: None,
                interrupt: None,
                prompt_with: None,
                server: None,
                aliases: vec![],
                own_workspace: None,
                own_pane: None,
                reached: vec![],
            }),
        }
    }

    /// The wait the fake plays when no wait_with is set: a wait until working (a delivery check) answers whether
    /// the agent took its last prompt, timing out when it did not and failing with agent_not_found for an agent that
    /// has exited; any other wait is recorded in waits and answers done. For a test's wait_with that changes the
    /// fake and then waits as it does.
    pub fn own_wait(&self, name: &str, timeout_ms: Option<u64>, until: &[&str]) -> Result<String, HerdrError> {
        let mut s = self.state();
        if until.contains(&"working") {
            // A taken prompt had the agent working, whatever it shows now.
            s.deliveries.push((name.to_string(), timeout_ms));
            if !s.statuses.contains_key(name) {
                return Err(HerdrError::new("agent_not_found", format!("agent target {name} not found")));
            }
            if !s.taken.get(name).copied().unwrap_or(false) {
                return Err(HerdrError::new("timeout", format!("agent {name} did not reach {until:?}")));
            }
            return Ok("working".to_string());
        }
        s.waits.push(until.iter().map(|u| u.to_string()).collect());
        Ok("done".to_string())
    }

    /// What the fake holds and records, to script it or look at it; dropped before the next command it is given.
    pub fn state(&self) -> RefMut<'_, FakeHerdrState> {
        self.state.borrow_mut()
    }

    /// Record call in calls, after running the test's before_call on it with the fake's state released, so that the
    /// hook may read the fake or the host itself.
    fn record(&self, call: Call) {
        let hook = self.state().before_call.take();
        if let Some(mut hook) = hook {
            hook(&call);
            self.state().before_call = Some(hook);
        }
        self.state().calls.push(call);
    }

    /// Record call, which closes a pane or a workspace, and give the state to close it in. Errors: the test's
    /// close_error.
    fn closing(&self, call: Call) -> Result<RefMut<'_, FakeHerdrState>, HerdrError> {
        self.record(call);
        let s = self.state();
        match s.close_error.clone() {
            Some(e) => Err(e),
            None => Ok(s),
        }
    }

    /// Record in reached that a call about workspace reached server, or the fake's own when None.
    fn reach(&self, workspace: &str, server: Option<&HerdrServer>) {
        let mut s = self.state();
        let reached = server.cloned().or_else(|| s.server.clone());
        s.reached.push((workspace.to_string(), reached));
    }
}

impl FakeHerdrState {
    /// Whether server, None meaning the fake's own, is the fake's server: any is, for a fake standing for a herdr
    /// machine (server None), as a forwarded command reaches the machine's whatever server it is given.
    fn is_own(&self, server: Option<&HerdrServer>) -> bool {
        match (server, &self.server) {
            (None, _) | (_, None) => true,
            (Some(other), Some(own)) => other == own || self.aliases.contains(other),
        }
    }

    /// A new pane of workspace.
    fn pane(&mut self, workspace: &str) -> String {
        self.panes += 1;
        let pane = format!("{workspace}:p{}", self.panes);
        self.live_panes.insert(pane.clone());
        pane
    }

    /// End each pane that ends says goes, and the agent in it.
    fn end_panes(&mut self, ends: impl Fn(&str) -> bool) {
        self.live_panes.retain(|pane| !ends(pane));
        let ended: Vec<String> =
            self.agent_panes.iter().filter(|(_, pane)| ends(pane)).map(|(name, _)| name.clone()).collect();
        for name in ended {
            self.agent_panes.remove(&name);
            self.statuses.remove(&name);
        }
    }
}

/// The role of the agent named name.
fn role(name: &str) -> &str {
    name.split('-').next().unwrap_or(name)
}

/// The session a harness's arguments resume, as each harness takes them; None for a fresh one.
pub(crate) fn resumed_session(kind: &str, args: &[String]) -> Option<String> {
    match harness(kind).expect("a harness of HARNESS_NAMES").resume {
        Resume::Subcommand(word) => (args.first().map(String::as_str) == Some(word)).then(|| args.get(1).cloned())?,
        Resume::Flag(flag) => args.get(args.iter().position(|a| a == flag)? + 1).cloned(),
    }
}

impl Herdr for FakeHerdr {
    fn create_workspace(&self, cwd: &str, label: &str) -> Result<(String, String), HerdrError> {
        self.record(Call::Workspace { label: label.to_string() });
        let mut s = self.state();
        s.cwds.push(("workspace".to_string(), cwd.to_string()));
        // w1, unless it is open.
        let workspace = (1..).map(|n| format!("w{n}")).find(|w| !s.workspaces.contains(w)).expect("a free number");
        s.workspaces.insert(workspace.clone());
        let root = s.pane(&workspace);
        Ok((workspace, root))
    }

    fn split(&self, pane: &str, direction: Direction, cwd: &str) -> Result<String, HerdrError> {
        self.record(Call::Split { pane: pane.to_string(), direction });
        let mut s = self.state();
        s.cwds.push(("split".to_string(), cwd.to_string()));
        let workspace = pane.split(':').next().unwrap_or(pane);
        Ok(s.pane(workspace))
    }

    fn rename_pane(&self, pane: &str, label: &str) -> Result<(), HerdrError> {
        self.record(Call::Rename { pane: pane.to_string(), label: label.to_string() });
        Ok(())
    }

    fn export(&self, pane: &str, vars: &[(String, String)]) -> Result<(), HerdrError> {
        super::typable(pane, vars)?;
        self.record(Call::Export { pane: pane.to_string(), vars: vars.to_vec() });
        Ok(())
    }

    fn start_agent(&self, name: &str, pane: &str, kind: &str, args: &[String]) -> Result<bool, HerdrError> {
        self.record(Call::Start { name: name.to_string(), pane: pane.to_string(), args: args.to_vec() });
        let mut s = self.state();
        s.kinds.push((name.to_string(), kind.to_string()));
        let session = resumed_session(kind, args).unwrap_or_else(|| format!("session-{}", s.calls.len()));
        if s.lost_sessions.contains(&session) {
            return Ok(true);
        }
        s.statuses.insert(name.to_string(), "idle".to_string());
        s.agent_panes.insert(name.to_string(), pane.to_string());
        s.sessions.insert(name.to_string(), session);
        Ok(!s.blocked_at_start.contains(role(name)))
    }

    fn prompt(&self, name: &str, text: &str) -> Result<(), HerdrError> {
        self.record(Call::Prompt { name: name.to_string() });
        // Played with the fake's state released, as wait_with is.
        let prompt_with = self.state().prompt_with.take();
        if let Some(mut prompt) = prompt_with {
            let sent = prompt(name, text);
            self.state().prompt_with = Some(prompt);
            sent?;
        }
        let (mut turn, run) = {
            let mut s = self.state();
            s.prompts.push((name.to_string(), text.to_string()));
            if let Some(n) = s.dropped.get_mut(role(name)).filter(|n| **n > 0) {
                *n -= 1;
                s.taken.insert(name.to_string(), false);
                return Ok(());
            }
            s.taken.insert(name.to_string(), true);
            let turns = s.script.get_mut(role(name)).unwrap_or_else(|| panic!("no script for role {}", role(name)));
            let turn = turns.pop_front().unwrap_or_else(|| panic!("{name} was prompted after its last turn"));
            (turn, s.run.clone())
        };
        let saved = self.host.read(&format!("{}/state.json", run.dir())).expect("the fake host reads its files");
        let run = saved.map_or(run, |text| RunState::from_text(&text).expect("the run's state.json reads"));
        // Played with the fake's state released, so that a turn may script the fake itself.
        let status = turn(text, &run, &self.host);
        let mut s = self.state();
        if s.interrupt.as_ref().is_some_and(Interrupt::is_raised) {
            return Err(HerdrError::Failed(OrchestratorError(format!("herdr agent prompt {name}: interrupted"))));
        }
        s.statuses.insert(name.to_string(), status);
        Ok(())
    }

    fn wait(&self, name: &str, timeout_ms: Option<u64>, until: &[&str]) -> Result<String, HerdrError> {
        // Played with the fake's state released, so that the test's wait may script the fake itself.
        let wait_with = self.state().wait_with.take();
        if let Some(mut wait) = wait_with {
            let answer = wait(name, timeout_ms, until);
            self.state().wait_with = Some(wait);
            return answer;
        }
        self.own_wait(name, timeout_ms, until)
    }

    fn agent(&self, name: &str) -> Result<Option<Agent>, HerdrError> {
        let s = self.state();
        if let Some(e) = s.agent_error.clone() {
            return Err(e);
        }
        Ok(s.statuses.get(name).map(|status| Agent { status: status.clone(), session: s.sessions.get(name).cloned() }))
    }

    fn pane_exists(&self, pane: &str) -> Result<bool, HerdrError> {
        Ok(self.state().live_panes.contains(pane))
    }

    fn close_pane(&self, pane: &str) -> Result<(), HerdrError> {
        self.closing(Call::ClosePane { pane: pane.to_string() })?.end_panes(|p| p == pane);
        Ok(())
    }

    fn focus(&self, name: &str) -> Result<(), HerdrError> {
        self.record(Call::Focus { name: name.to_string() });
        Ok(())
    }

    fn server(&self) -> Option<HerdrServer> {
        self.state().server.clone()
    }

    fn reaches(&self, server: &HerdrServer) -> Result<bool, HerdrError> {
        let s = self.state();
        s.reaches_error.clone().map_or_else(|| Ok(s.is_own(Some(server))), Err)
    }

    fn own_workspace(&self) -> Option<String> {
        self.state().own_workspace.clone()
    }

    fn own_pane(&self) -> Option<String> {
        self.state().own_pane.clone()
    }
}

/// A call reaching the fake's own server finds workspaces, one reaching another server foreign_workspaces; each
/// call's server is recorded in reached.
impl Workspaces for FakeHerdr {
    fn workspace_exists(&self, workspace: &str, server: Option<&HerdrServer>) -> Result<bool, HerdrError> {
        self.reach(workspace, server);
        let s = self.state();
        Ok(match server.filter(|srv| !s.is_own(Some(srv))) {
            None => s.workspaces.contains(workspace),
            Some(srv) => s.foreign_workspaces.contains(&(srv.clone(), workspace.to_string())),
        })
    }

    fn close_workspace(&self, workspace: &str, server: Option<&HerdrServer>) -> Result<(), HerdrError> {
        self.reach(workspace, server);
        let mut s = self.closing(Call::Close { workspace: workspace.to_string() })?;
        match server.filter(|srv| !s.is_own(Some(srv))).cloned() {
            None => {
                let of_it = format!("{workspace}:");
                s.end_panes(|pane| pane.starts_with(&of_it));
                s.workspaces.remove(workspace)
            }
            Some(srv) => s.foreign_workspaces.remove(&(srv, workspace.to_string())),
        };
        Ok(())
    }
}
