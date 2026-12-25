//! The run's Agents in the Workflow tests: the fixture's FakeHerdr answers each call, but those a test replaces.

use std::cell::RefCell;
use std::rc::Rc;

use crate::agents::{Activity, AgentError, AgentLaunch, Agents, LimitStanding, RunPlaces, Seen, Started, Waiting};
use crate::error::OrchestratorError;
use crate::harness::Usage;
use crate::herdr::fake::FakeHerdr;
use crate::host::Host;
use crate::human::Human;
use crate::state::{AgentRecord, RunState};

/// A replacement for Agents::start; it gets the call's arguments.
type Start = dyn Fn(&RunState, &str, &AgentLaunch) -> Result<Started, AgentError>;
/// A replacement for Agents::find.
type Find = dyn Fn(&RunState, &str) -> Result<Option<Seen>, AgentError>;
/// A replacement for Agents::usage_limit.
type Limit = dyn Fn(&RunState, &str) -> LimitStanding;
/// A replacement for Agents::await_human.
type AwaitHuman = dyn Fn(&RunState, &str, Waiting);
/// A replacement for Agents::end_human_wait.
type EndHumanWait = dyn Fn(&RunState, &str);
/// A replacement for Agents::settle or Agents::cancel, the calls a run's end makes of its agents.
type Ending = dyn Fn(&RunState);
/// A replacement for Agents::waited_seconds.
type WaitedSeconds = dyn Fn(&RunState, &str, i64, i64) -> Result<Option<i64>, OrchestratorError>;

/// The Agents a Fixture gives its Workflow. Every call goes to the fixture's FakeHerdr, which plays the roles'
/// scripts, until a test replaces it with replace_start and the like; a replacement then answers every later call of
/// it, and one set again supersedes it. A replacement that wants the herdr's own answer asks the fixture's herdr.
/// A replacement must not be set while the Workflow is in that very call.
pub(crate) struct FakeAgents {
    /// The fake that answers every call not replaced, and plays the roles' scripts.
    herdr: Rc<FakeHerdr>,
    /// What answers Agents::start; None: the herdr.
    start: RefCell<Option<Box<Start>>>,
    /// What answers Agents::find; None: the herdr.
    find: RefCell<Option<Box<Find>>>,
    /// What answers Agents::usage_limit; None: the herdr.
    usage_limit: RefCell<Option<Box<Limit>>>,
    /// What answers Agents::await_human; None: the herdr.
    await_human: RefCell<Option<Box<AwaitHuman>>>,
    /// What answers Agents::end_human_wait; None: the herdr.
    end_human_wait: RefCell<Option<Box<EndHumanWait>>>,
    /// What answers Agents::settle; None: the herdr.
    settle: RefCell<Option<Box<Ending>>>,
    /// What answers Agents::cancel; None: the herdr.
    cancel: RefCell<Option<Box<Ending>>>,
    /// What answers Agents::waited_seconds; None: the herdr.
    waited_seconds: RefCell<Option<Box<WaitedSeconds>>>,
}

impl FakeAgents {
    /// herdr as the run's agents, no call replaced.
    pub fn new(herdr: Rc<FakeHerdr>) -> FakeAgents {
        FakeAgents {
            herdr,
            start: RefCell::default(),
            find: RefCell::default(),
            usage_limit: RefCell::default(),
            await_human: RefCell::default(),
            end_human_wait: RefCell::default(),
            settle: RefCell::default(),
            cancel: RefCell::default(),
            waited_seconds: RefCell::default(),
        }
    }

    /// Answer Agents::start with f: to vary what a harness's session says of its model (Started::model_said).
    pub fn replace_start(&self, f: impl Fn(&RunState, &str, &AgentLaunch) -> Result<Started, AgentError> + 'static) {
        *self.start.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::find with f, in place of the herdr's: to have something happen between two of a turn's looks.
    pub fn replace_find(&self, f: impl Fn(&RunState, &str) -> Result<Option<Seen>, AgentError> + 'static) {
        *self.find.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::usage_limit with f, in place of the herdr's, which reads the host's session log: an agent stopped
    /// at its usage limit.
    pub fn replace_usage_limit(&self, f: impl Fn(&RunState, &str) -> LimitStanding + 'static) {
        *self.usage_limit.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::await_human with f, in place of the herdr's, which does nothing.
    pub fn replace_await_human(&self, f: impl Fn(&RunState, &str, Waiting) + 'static) {
        *self.await_human.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::end_human_wait with f, in place of the herdr's, which does nothing.
    pub fn replace_end_human_wait(&self, f: impl Fn(&RunState, &str) + 'static) {
        *self.end_human_wait.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::settle with f, in place of the herdr's, which does nothing.
    pub fn replace_settle(&self, f: impl Fn(&RunState) + 'static) {
        *self.settle.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::cancel with f, in place of the herdr's, which does nothing.
    pub fn replace_cancel(&self, f: impl Fn(&RunState) + 'static) {
        *self.cancel.borrow_mut() = Some(Box::new(f));
    }

    /// Answer Agents::waited_seconds with f, in place of the herdr's None: the waits an ACP agent's journal records.
    pub fn replace_waited_seconds(
        &self,
        f: impl Fn(&RunState, &str, i64, i64) -> Result<Option<i64>, OrchestratorError> + 'static,
    ) {
        *self.waited_seconds.borrow_mut() = Some(Box::new(f));
    }
}

impl RunPlaces for FakeAgents {
    fn place(&self, run: &RunState) -> Result<Option<String>, AgentError> {
        self.herdr.place(run)
    }
    fn end(&self, run: &RunState) -> Result<(), AgentError> {
        self.herdr.end(run)
    }
}

impl Agents for FakeAgents {
    fn bind(&self, run: &mut RunState) {
        self.herdr.bind(run)
    }
    fn open(&self, run: &mut RunState, human: &dyn Human) -> Result<bool, AgentError> {
        self.herdr.open(run, human)
    }
    fn close(&self, run: &RunState, human: &dyn Human) {
        self.herdr.close(run, human)
    }
    fn close_unless_inside(&self, run: &RunState, human: &dyn Human) -> Option<String> {
        self.herdr.close_unless_inside(run, human)
    }
    fn vacate(&self, run: &mut RunState, human: &dyn Human) -> Result<(), AgentError> {
        self.herdr.vacate(run, human)
    }
    fn next_record(&self, run: &RunState, role: &str, order: &[String], kind: &str) -> Result<AgentRecord, AgentError> {
        self.herdr.next_record(run, role, order, kind)
    }
    fn start(&self, run: &RunState, role: &str, launch: &AgentLaunch) -> Result<Started, AgentError> {
        match &*self.start.borrow() {
            Some(f) => f(run, role, launch),
            None => self.herdr.start(run, role, launch),
        }
    }
    fn wait_ready(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError> {
        self.herdr.wait_ready(run, role, seconds)
    }
    fn find(&self, run: &RunState, role: &str) -> Result<Option<Seen>, AgentError> {
        match &*self.find.borrow() {
            Some(f) => f(run, role),
            None => self.herdr.find(run, role),
        }
    }
    fn usage_limit(
        &self,
        run: &RunState,
        host: &dyn Host,
        role: &str,
        activity: Activity,
    ) -> Result<LimitStanding, AgentError> {
        match &*self.usage_limit.borrow() {
            Some(f) => Ok(f(run, role)),
            None => self.herdr.usage_limit(run, host, role, activity),
        }
    }
    fn prompt(&self, run: &RunState, role: &str, text: &str) -> Result<bool, AgentError> {
        self.herdr.prompt(run, role, text)
    }
    fn wait_taken(&self, run: &RunState, role: &str, seconds: u64) -> Result<bool, AgentError> {
        self.herdr.wait_taken(run, role, seconds)
    }
    fn show(&self, run: &RunState, role: &str) -> Result<(), AgentError> {
        self.herdr.show(run, role)
    }
    fn await_human(&self, run: &RunState, role: &str, why: Waiting) {
        match &*self.await_human.borrow() {
            Some(f) => f(run, role, why),
            None => self.herdr.await_human(run, role, why),
        }
    }
    fn end_human_wait(&self, run: &RunState, role: &str) {
        match &*self.end_human_wait.borrow() {
            Some(f) => f(run, role),
            None => self.herdr.end_human_wait(run, role),
        }
    }
    fn whereabouts(&self, run: &RunState, role: &str) -> String {
        self.herdr.whereabouts(run, role)
    }
    fn settle(&self, run: &RunState) {
        match &*self.settle.borrow() {
            Some(f) => f(run),
            None => self.herdr.settle(run),
        }
    }
    fn cancel(&self, run: &RunState) {
        match &*self.cancel.borrow() {
            Some(f) => f(run),
            None => self.herdr.cancel(run),
        }
    }
    fn session_usage(
        &self,
        run: &RunState,
        host: &dyn Host,
        kind: &str,
        session: &str,
    ) -> Result<Option<Vec<Usage>>, OrchestratorError> {
        self.herdr.session_usage(run, host, kind, session)
    }
    fn waited_seconds(&self, run: &RunState, role: &str, from: i64, to: i64) -> Result<Option<i64>, OrchestratorError> {
        match &*self.waited_seconds.borrow() {
            Some(f) => f(run, role, from, to),
            None => self.herdr.waited_seconds(run, role, from, to),
        }
    }
}
