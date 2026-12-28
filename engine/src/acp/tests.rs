//! The ACP backend against a fake agent: a shell script that speaks enough of the protocol for each job, put in a
//! test's bin directory under a harness's program name, first on the agents' PATH (AcpAgents::in_environment).

use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::agents::Activity;
use crate::harness::Adapter;
use crate::host::fake::FakeHost;
use crate::host::tests::{assert_scrubbed, environment, put, read, tool, with_git_variables};
use crate::test_support::{ended, eventually, TempDir};
use crate::timestamp::iso_utc;

/// The fake ACP agent. It writes its environment to `env` beside it, and appends to `log` beside it its argv (`argv …`)
/// and each message it gets (`<method> <line>`; a reply to its own request as ` <line>`). It answers `initialize` with
/// the agentCapabilities in `caps.json` beside it (`{}` without one) and the result fields in `info.json` (after a
/// comma; none without one), or not at all where `mute` is beside it, and then reports the login kind in `login` beside
/// it in an `_auth/status_update`, as codex-acp does (nothing without one); and `session/new`, `session/load` and
/// `session/resume` with session `s-1` plus the result fields in `opened.json` (each after a comma; none without one);
/// `session/load` and `session/resume` with an error where `refuse` is beside it. A prompt's text decides its answer:
/// ASK asks a permission (request 900, offering allow and deny) and answers end_turn once it is given, UPDATE sends a
/// session update (an agent_message_chunk) and answers end_turn, LIMITED sends that update and answers with the error
/// in `limit.json` beside it, and WORKED and THOUGHT do so after a tool_call and an agent_thought_chunk update too, READ
/// asks to read a file (request 901) and answers end_turn once refused, FAIL answers with an error, EXIT exits, HANG answers only a `session/cancel`, with stop
/// reason cancelled and the usage below, DEAF never answers, SLOW answers end_turn with HANG's usage after the seconds
/// in `slow` beside it (at once without one), FORK starts a `sleep` that holds its output, its pid in `forked` beside
/// it, and answers end_turn; CANCELLED, MAXTOKENS and REFUSAL answer with that stop reason, PARTIAL with a usage of no
/// kind the engine counts, NOCACHE with input and output tokens alone (1 and 2); anything else answers end_turn with
/// usage 10/20/30/40.
///
/// On a loaded machine its answers, and its log of what it gets, can come after the engine's KILL_SETTLE_MS wait for
/// them has ended: the reading thread still records such an answer's usage, after that wait. A test that reads them
/// once a wait is up waits for them with `eventually` (todo 151).
const FAKE_AGENT: &str = r#"#!/bin/sh
here=$(dirname "$0")
log="$here/log"
echo "argv $*" >> "$log"
env > "$here/env"
caps=$(cat "$here/caps.json" 2>/dev/null || echo '{}')
opened=$(cat "$here/opened.json" 2>/dev/null)
info=$(cat "$here/info.json" 2>/dev/null)
reply() { printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$1" "$2"; }
refuse() { printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"%s"}}\n' "$1" "$2"; }
# Read messages until the reply to this agent's request $1.
await() {
  while IFS= read -r answer; do
    echo " $answer" >> "$log"
    case "$answer" in *"\"id\":$1,"*) return ;; esac
  done
}
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  method=$(printf '%s' "$line" | sed -n 's/^{[^{]*"method":"\([^"]*\)".*/\1/p')
  echo "$method $line" >> "$log"
  case "$method" in
  initialize)
    [ -e "$here/mute" ] || reply "$id" "{\"protocolVersion\":1,\"agentCapabilities\":$caps$info}"
    if [ -e "$here/login" ]; then
      printf '{"jsonrpc":"2.0","method":"_auth/status_update","params":{"authStatus":{"kind":"%s","label":"x"}}}\n' "$(cat "$here/login")"
    fi ;;
  session/new) reply "$id" "{\"sessionId\":\"s-1\"$opened}" ;;
  session/load|session/resume)
    if [ -e "$here/refuse" ]; then refuse "$id" "no such session"; else reply "$id" "{\"x\":0$opened}"; fi ;;
  session/set_mode|session/set_model) reply "$id" '{}' ;;
  session/set_config_option) reply "$id" '{"configOptions":[]}' ;;
  session/cancel)
    if [ -e "$here/hung.$$" ]; then
      reply "$(cat "$here/hung.$$")" '{"stopReason":"cancelled","usage":{"inputTokens":10,"outputTokens":20,"totalTokens":30}}'
      rm "$here/hung.$$"
    fi ;;
  session/prompt)
    case "$line" in
    *ASK*)
      printf '{"jsonrpc":"2.0","id":900,"method":"session/request_permission","params":{"sessionId":"s-1","toolCall":{"toolCallId":"t1"},"options":[{"optionId":"allow","name":"Allow","kind":"allow_once"},{"optionId":"deny","name":"Deny","kind":"reject_once"}]}}\n'
      await 900
      reply "$id" '{"stopReason":"end_turn"}' ;;
    *UPDATE*)
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"hi"}}}}\n'
      reply "$id" '{"stopReason":"end_turn"}' ;;
    *READ*)
      printf '{"jsonrpc":"2.0","id":901,"method":"fs/read_text_file","params":{"path":"/etc/hosts"}}\n'
      await 901
      reply "$id" '{"stopReason":"end_turn"}' ;;
    *LIMITED*|*WORKED*|*THOUGHT*)
      case "$line" in
      *THOUGHT*)
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"hm"}}}}\n' ;;
      *WORKED*)
        printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"tool_call","toolCallId":"t1"}}}\n' ;;
      esac
      printf '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"limit"}}}}\n'
      printf '{"jsonrpc":"2.0","id":%s,"error":%s}\n' "$id" "$(cat "$here/limit.json")" ;;
    *FAIL*) refuse "$id" "not logged in" ;;
    *EXIT*) exit 0 ;;
    *HANG*) echo "$id" > "$here/hung.$$" ;;
    *DEAF*) ;;
    *FORK*)
      sleep 30 &
      echo $! > "$here/forked"
      reply "$id" '{"stopReason":"end_turn"}' ;;
    *CANCELLED*) reply "$id" '{"stopReason":"cancelled"}' ;;
    *MAXTOKENS*) reply "$id" '{"stopReason":"max_tokens"}' ;;
    *REFUSAL*) reply "$id" '{"stopReason":"refusal"}' ;;
    *PARTIAL*) reply "$id" '{"stopReason":"end_turn","usage":{"totalTokens":5}}' ;;
    *SLOW*)
      sleep "$(cat "$here/slow")"
      reply "$id" '{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":20,"totalTokens":30}}' ;;
    *NOCACHE*) reply "$id" '{"stopReason":"end_turn","usage":{"inputTokens":1,"outputTokens":2}}' ;;
    *) reply "$id" '{"stopReason":"end_turn","usage":{"inputTokens":10,"outputTokens":20,"cachedReadTokens":30,"cachedWriteTokens":40,"totalTokens":100}}' ;;
    esac ;;
  esac
done
"#;

/// The log lines a human was told.
#[derive(Default)]
struct Heard(Mutex<Vec<String>>);

impl Human for Heard {
    fn notify(&self, _title: &str, _body: &str) {}
    fn log(&self, line: &str) {
        self.0.lock().unwrap().push(line.to_string());
    }
}

impl Heard {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

/// A test's ACP run, its run directory made, with the fake agent as agy and as opencode in its bin directory.
struct Fixture {
    tmp: TempDir,
    run: RunState,
    /// The run's Ctrl-C, which a `stop` on its socket raises.
    interrupt: Interrupt,
}

impl Fixture {
    fn new() -> Fixture {
        // In /tmp, so that the run's socket fits in its run directory: under a TMPDIR as long as Jenkins's it would
        // fall back to /tmp/octoflow-<uid>/ (socket_path), outside the test's temporary directory.
        let tmp = TempDir::for_sockets();
        let mut run = RunState::new("20261120-000000-abcd", "a task", &tmp.join("project"));
        run.backend = Backend::Acp;
        std::fs::create_dir_all(run.dir()).expect("the run directory");
        for program in ["agy", "opencode"] {
            tool(&tmp.join("bin"), program, FAKE_AGENT);
        }
        Fixture { tmp, run, interrupt: Interrupt::new() }
    }

    fn bin(&self) -> String {
        self.tmp.join("bin")
    }

    /// The run's agents, started in this process's environment with the bin directory first on PATH and
    /// with_git_variables set.
    fn agents<'h>(&self, human: &'h dyn Human) -> AcpAgents<'h> {
        AcpAgents::in_environment(
            human,
            &self.interrupt,
            environment(Some(&self.bin()), &with_git_variables()).into_iter(),
        )
    }

    /// Give the fake agent's file of this name the text.
    fn put(&self, name: &str, text: &str) {
        put(&format!("{}/{name}", self.bin()), text);
    }

    /// What the fake agents logged.
    fn log(&self) -> String {
        read(&format!("{}/log", self.bin()))
    }

    /// The methods the fake agents were asked, in order.
    fn methods(&self) -> Vec<String> {
        let log = self.log();
        let methods = log.lines().filter_map(|l| l.split_once(" {").map(|(m, _)| m.to_string()));
        methods.filter(|m| !m.is_empty()).collect()
    }

    /// How many times the fake agents were asked method.
    fn asked(&self, method: &str) -> usize {
        self.methods().iter().filter(|m| *m == method).count()
    }

    /// Whether the run's usage file has been written.
    fn usage_written(&self) -> bool {
        std::path::Path::new(&usage_file(&self.run)).exists()
    }

    /// How many usages of session s-1 the run's usage file holds: 0 before the file is written.
    fn s1_usages(&self) -> usize {
        let path = usage_file(&self.run);
        match std::fs::read_to_string(&path) {
            Ok(log) => session_usage(&log, "s-1").len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => panic!("{path}: {e}"),
        }
    }
}

fn launch(harness: &str) -> AgentLaunch<'_> {
    AgentLaunch { label: "Builder", harness, permission_mode: None, model: None, session: None, extra_dir: None }
}

/// The launch of opencode under bypassPermissions, a mode it starts under (its mode build).
fn opencode_launch() -> AgentLaunch<'static> {
    AgentLaunch { permission_mode: Some("bypassPermissions"), ..launch("opencode") }
}

/// opencode 2.0.24's session config option of its modes, as `opened.json` gives it after a comma, on build.
const OPENCODE_MODES: &str = r#"{"id":"mode","category":"mode","type":"select","currentValue":"build","options":[{"value":"build","name":"build"},{"value":"plan","name":"plan"}]}"#;

fn activity(agents: &AcpAgents, run: &RunState) -> Option<Activity> {
    agents.find(run, "builder").expect("find").map(|seen| seen.activity)
}

/// The time, in seconds since the epoch.
fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).expect("a time after the epoch").as_secs_f64()
}

#[test]
fn a_start_initializes_the_agent_and_opens_a_session_whose_id_find_tells_before_any_prompt() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);

    let started = agents.start(&f.run, "builder", &launch("agy")).expect("start");

    let no_default = "agy's session offers no mode default, its equivalent of --permission-mode default; starting it \
                      without one";
    assert_eq!(
        started,
        Started { asking: false, unpassed: vec![no_default.to_string()], model_said: LaunchedModel::Given }
    );
    assert_eq!(f.methods(), ["initialize", "session/new"]);
    let cwd = format!(r#""params":{{"cwd":"{}","#, f.run.work_dir());
    assert!(f.log().contains(&cwd), "{}", f.log());
    let seen = agents.find(&f.run, "builder").expect("find").expect("an agent");
    assert_eq!(seen, Seen { activity: Activity::Idle, session: Some("s-1".to_string()) });
    assert!(agents.wait_ready(&f.run, "builder", 0).expect("wait_ready"));
}

#[test]
fn a_prompt_is_taken_as_sent_works_until_answered_and_its_usage_is_recorded_as_of_its_sending() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "HANG").expect("prompt");
    assert!(agents.wait_taken(&f.run, "builder", 0).expect("wait_taken"));
    assert_eq!(activity(&agents, &f.run), Some(Activity::Working));
    let before = now();
    agents.prompt(&f.run, "builder", "build it").expect("prompt");
    assert!(eventually(|| f.usage_written()));
    let after = now();

    let usage = session_usage(&read(&usage_file(&f.run)), "s-1");
    assert_eq!(usage.len(), 1, "{usage:?}");
    assert_eq!(usage[0].tokens, Some(Tokens { input: 10, output: 20, cache_read: 30, cache_write: 40 }));
    assert!(usage[0].when >= before && usage[0].when <= after, "{usage:?} not in {before}..{after}");
    assert!(session_usage(&read(&usage_file(&f.run)), "s-2").is_empty());
    // The prompt that hangs still keeps it working.
    assert_eq!(activity(&agents, &f.run), Some(Activity::Working));
}

#[test]
fn an_answered_prompt_leaves_the_agent_idle() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "build it").expect("prompt");

    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle) && f.usage_written()));
}

#[test]
fn a_permission_the_agent_asks_for_blocks_it_until_answered() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    assert_eq!(agents.answer("builder", 1, "allow"), Err(CommandError::NoRequest), "no permission is asked yet");

    agents.prompt(&f.run, "builder", "ASK").expect("prompt");

    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));
    assert!(!agents.wait_ready(&f.run, "builder", 0).expect("wait_ready"));
    agents.answer("builder", 1, "allow").expect("answer");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));
    let answer = r#" {"jsonrpc":"2.0","id":900,"result":{"outcome":{"outcome":"selected","optionId":"allow"}}}"#;
    assert!(f.log().contains(answer), "{}", f.log());
    assert!(agents.wait_ready(&f.run, "builder", 0).expect("wait_ready"));
}

#[test]
fn a_request_the_engine_does_not_offer_is_refused_as_no_such_method() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "READ").expect("prompt");

    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));
    assert!(f.log().contains(r#""id":901,"error":{"code":-32601,"#), "{}", f.log());
}

#[test]
fn an_agent_that_exits_is_found_gone() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "EXIT").expect("prompt");

    assert!(eventually(|| activity(&agents, &f.run).is_none()));
    assert!(!agents.wait_taken(&f.run, "builder", 0).expect("wait_taken"));
    assert_eq!(agents.place(&f.run).expect("place"), None);
}

#[test]
fn an_agent_that_answers_a_prompt_with_an_error_is_told_to_the_human_and_found_gone() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "FAIL").expect("prompt");

    // The find that tells the error finds the agent gone, not idle.
    assert!(eventually(|| {
        let seen = activity(&agents, &f.run);
        !human.lines().is_empty() && seen.is_none()
    }));
    assert_eq!(human.lines(), ["[builder] agy failed: not logged in"]);
}

#[test]
fn a_saved_session_is_loaded_where_the_agent_can_load_one() {
    let f = Fixture::new();
    f.put("caps.json", r#"{"loadSession":true,"sessionCapabilities":{"resume":{}}}"#);
    let human = Heard::default();
    let agents = f.agents(&human);

    agents.start(&f.run, "builder", &AgentLaunch { session: Some("s-9"), ..launch("agy") }).expect("start");

    assert_eq!(f.methods(), ["initialize", "session/load"]);
    assert!(f.log().contains(r#""mcpServers":[],"sessionId":"s-9"}"#), "{}", f.log());
    assert_eq!(agents.find(&f.run, "builder").expect("find").and_then(|s| s.session), Some("s-9".to_string()));
}

#[test]
fn a_saved_session_is_resumed_where_the_agent_can_resume_but_not_load_one() {
    let f = Fixture::new();
    f.put("caps.json", r#"{"loadSession":false,"sessionCapabilities":{"resume":{}}}"#);
    let human = Heard::default();
    let agents = f.agents(&human);

    agents.start(&f.run, "builder", &AgentLaunch { session: Some("s-9"), ..launch("agy") }).expect("start");

    assert_eq!(f.methods(), ["initialize", "session/resume"]);
}

#[test]
fn a_saved_session_is_refused_where_the_agent_can_neither_load_nor_resume_one_or_refuses_it() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let resumed = AgentLaunch { session: Some("s-9"), ..launch("agy") };

    let neither = agents.start(&f.run, "builder", &resumed);
    f.put("caps.json", r#"{"loadSession":true}"#);
    f.put("refuse", "");
    let refused = agents.start(&f.run, "builder", &resumed);

    assert!(
        matches!(&neither, Err(AgentError::Refused(e)) if e.0 == "agy can neither load nor resume a session over ACP"),
        "{neither:?}"
    );
    assert!(
        matches!(&refused, Err(AgentError::Refused(e)) if e.0 == "agy session/load: no such session"),
        "{refused:?}"
    );
}

#[test]
fn a_permission_mode_the_session_offers_is_set_once_it_is_open_unless_it_is_already_current() {
    let f = Fixture::new();
    let modes = r#","modes":{"currentModeId":"default","availableModes":[{"id":"default"},{"id":"accept-edits"}]}"#;
    f.put("opened.json", modes);
    let human = Heard::default();
    let agents = f.agents(&human);
    let accept_edits = AgentLaunch { permission_mode: Some("acceptEdits"), ..launch("agy") };

    let default = agents.start(&f.run, "builder", &launch("agy")).expect("start");
    let set = agents.start(&f.run, "builder", &accept_edits).expect("start");

    assert_eq!((default.unpassed, set.unpassed), (vec![], vec![]));
    assert_eq!(f.methods(), ["initialize", "session/new", "initialize", "session/new", "session/set_mode"]);
    assert!(f.log().contains(r#""params":{"sessionId":"s-1","modeId":"accept-edits"}"#), "{}", f.log());
}

#[test]
fn bypass_is_passed_at_launch_and_a_mode_the_session_lacks_is_reported_unpassed() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let mode = |harness, mode| AgentLaunch { permission_mode: Some(mode), ..launch(harness) };

    let bypass = agents.start(&f.run, "builder", &mode("agy", "bypassPermissions")).expect("start");
    let not_offered = agents.start(&f.run, "builder", &mode("agy", "plan")).expect("start");

    assert_eq!(bypass.unpassed, Vec::<String>::new());
    assert!(f.log().contains("argv acp --dangerously-skip-permissions\n"), "{}", f.log());
    let no_plan =
        "agy's session offers no mode plan, its equivalent of --permission-mode plan; starting it without one";
    assert_eq!(not_offered.unpassed, [no_plan]);
    assert_eq!(f.asked("session/set_mode"), 0, "{:?}", f.methods());
}

#[test]
fn opencode_is_refused_under_plan_when_its_session_offers_no_plan_but_runs_on_under_bypass() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let plan = AgentLaunch { permission_mode: Some("plan"), ..launch("opencode") };

    let planned = agents.start(&f.run, "builder", &plan);
    let bypassed = agents.start(&f.run, "builder", &opencode_launch()).expect("start");

    let refusal = "opencode's session offers no mode plan, its equivalent of --permission-mode plan, and its own \
                   mode acts without asking";
    assert!(matches!(&planned, Err(AgentError::Failed(e)) if e.0 == refusal), "{planned:?}");
    let no_build = "opencode's session offers no mode build, its equivalent of --permission-mode bypassPermissions; \
                    starting it without one";
    assert_eq!(bypassed.unpassed, [no_build]);
}

#[test]
fn a_mode_is_set_by_the_session_s_mode_config_option_where_it_has_one() {
    let f = Fixture::new();
    f.put("opened.json", &format!(r#","configOptions":[{OPENCODE_MODES}]"#));
    let human = Heard::default();
    let agents = f.agents(&human);
    let plan = AgentLaunch { permission_mode: Some("plan"), ..launch("opencode") };

    let current = agents.start(&f.run, "builder", &opencode_launch()).expect("start");
    let set = agents.start(&f.run, "builder", &plan).expect("start");

    assert_eq!((current.unpassed, set.unpassed), (vec![], vec![]));
    assert!(f.log().contains(r#""params":{"sessionId":"s-1","configId":"mode","value":"plan"}"#), "{}", f.log());
    assert_eq!(f.asked("session/set_config_option"), 1, "{:?}", f.methods());
    assert_eq!(f.asked("session/set_mode"), 0, "{:?}", f.methods());
}

#[test]
fn opencode_is_refused_under_default_and_accept_edits_before_it_starts() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);

    for mode in [None, Some("default"), Some("acceptEdits")] {
        let started = agents.start(&f.run, "builder", &AgentLaunch { permission_mode: mode, ..launch("opencode") });

        let named = mode.unwrap_or("default");
        let refusal = format!(
            "opencode cannot run under --permission-mode {named} in a run the app starts: none of its modes asks \
             before it acts; start the run under plan or bypassPermissions, or give the role another agent"
        );
        assert!(matches!(&started, Err(AgentError::Failed(e)) if e.0 == refusal), "{mode:?}: {started:?}");
    }
    assert!(!std::path::Path::new(&format!("{}/log", f.bin())).exists(), "an agent started");
}

#[test]
fn a_run_with_a_role_no_agent_can_start_for_is_refused_when_it_opens() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    f.run.next_harnesses.insert("build".into(), "claude".into());
    f.run.next_harnesses.insert("review".into(), "opencode".into());

    f.run.permission_mode = Some("plan".into());
    let planned = agents.open(&mut f.run, &human);
    f.run.permission_mode = None;
    let defaulted = agents.open(&mut f.run, &human);
    f.run.next_harnesses.insert("review".into(), "pi".into());
    f.run.permission_mode = Some("plan".into());
    let pi = agents.open(&mut f.run, &human);

    assert!(matches!(planned, Ok(false)), "{planned:?}");
    let refusal = "the Reviewer's opencode cannot run under --permission-mode default in a run the app starts: none \
                   of its modes asks before it acts; start the run under plan or bypassPermissions, or give the role \
                   another agent";
    assert!(matches!(&defaulted, Err(AgentError::Failed(e)) if e.0 == refusal), "{defaulted:?}");
    let refusal = "the Reviewer's pi cannot run in a run the app starts: the app does not offer it yet";
    assert!(matches!(&pi, Err(AgentError::Failed(e)) if e.0 == refusal), "{pi:?}");
}

/// A role whose steps are behind the run, never to start again, is not checked: a resume that changes the mode to
/// one its harness cannot run under opens (cross-review 265). A role a verdict step ahead loops back to is checked.
#[test]
fn a_run_opens_whatever_the_harness_of_a_role_it_has_finished_with() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    f.run.next_harnesses.insert("spec".into(), "opencode".into());
    f.run.next_harnesses.insert("build".into(), "claude".into());

    let at = |phase: &str, f: &mut Fixture| {
        f.run.phase = phase.to_string();
        agents.open(&mut f.run, &human).map_err(|e| e.to_string())
    };

    for phase in ["build", "quality", "review", "publish", "done"] {
        assert_eq!(at(phase, &mut f), Ok(false), "{phase}");
    }
    assert!(at("spec", &mut f).is_err_and(|e| e.starts_with("the Spec Collector's opencode cannot run")));
    f.run.next_harnesses.insert("build".into(), "opencode".into());
    assert!(at("review", &mut f).is_err_and(|e| e.starts_with("the Builder's opencode cannot run")));
}

/// The model z, which no fixture's session offers, as taken instead of the one the session names, if any.
fn z_unoffered(taken: Option<&str>) -> LaunchedModel {
    LaunchedModel::Unoffered(UnofferedModel { asked: "z".to_string(), taken: taken.map(String::from) })
}

#[test]
fn a_model_the_launch_cannot_pass_is_set_where_the_session_offers_it_and_reported_unoffered_where_not() {
    let f = Fixture::new();
    let opened = |current: &str| {
        let models = format!(r#""models":{{{current}"availableModels":[{{"modelId":"a"}},{{"modelId":"b"}}]}}"#);
        format!(r#","modes":{{"currentModeId":"default","availableModes":[{{"id":"default"}}]}},{models}"#)
    };
    f.put("opened.json", &opened(r#""currentModelId":"a","#));
    let human = Heard::default();
    let agents = f.agents(&human);
    let model = |model| AgentLaunch { model: Some(model), ..launch("agy") };

    let offered = agents.start(&f.run, "builder", &model("b")).expect("start");
    let not_offered = agents.start(&f.run, "builder", &model("z")).expect("start");
    f.put("opened.json", &opened(""));
    let unnamed = agents.start(&f.run, "builder", &model("z")).expect("start");
    f.put("opened.json", &opened(r#""currentModelId":"z","#));
    let on_it = agents.start(&f.run, "builder", &model("z")).expect("start");
    f.put("opened.json", r#","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]}"#);
    let unlisted = agents.start(&f.run, "builder", &model("z")).expect("start");
    f.put(
        "opened.json",
        r#","modes":{"currentModeId":"default","availableModes":[{"id":"default"}]},"models":{"currentModelId":"a"}"#,
    );
    let current_unlisted = agents.start(&f.run, "builder", &model("z")).expect("start");

    assert_eq!((offered.unpassed, offered.model_said), (vec![], LaunchedModel::Given));
    assert!(f.log().contains(r#""params":{"sessionId":"s-1","modelId":"b"}"#), "{}", f.log());
    assert_eq!(not_offered.unpassed, ["agy offers no model z; starting it on a"]);
    assert_eq!(not_offered.model_said, z_unoffered(Some("a")));
    assert_eq!(unnamed.unpassed, ["agy offers no model z; starting it on its own"]);
    assert_eq!(unnamed.model_said, z_unoffered(None));
    assert_eq!((on_it.unpassed, on_it.model_said), (vec![], LaunchedModel::Given));
    assert_eq!(unlisted.unpassed, ["agy's session names no models, so it may not run on z"]);
    assert_eq!(unlisted.model_said, LaunchedModel::Unknown);
    assert_eq!(current_unlisted.unpassed, ["agy offers no model z; starting it on a"]);
    assert_eq!(current_unlisted.model_said, z_unoffered(Some("a")));
    assert_eq!(f.asked("session/set_model"), 1, "{:?}", f.methods());
}

#[test]
fn a_model_is_set_by_the_session_s_model_config_option_where_it_has_one() {
    let f = Fixture::new();
    let options = r#"[{"group":"g","name":"G","options":[{"value":"a","name":"A"},{"value":"b","name":"B"}]}]"#;
    let model_option =
        format!(r#"{{"id":"m","category":"model","type":"select","currentValue":"a","options":{options}}}"#);
    let effort = r#"{"id":"effort","category":"thought_level","type":"select","currentValue":"b","options":[]}"#;
    f.put("opened.json", &format!(r#","configOptions":[{effort},{model_option},{OPENCODE_MODES}]"#));
    let human = Heard::default();
    let agents = f.agents(&human);
    let model = |model| AgentLaunch { model: Some(model), ..opencode_launch() };

    let current = agents.start(&f.run, "builder", &model("a")).expect("start");
    let offered = agents.start(&f.run, "builder", &model("b")).expect("start");
    let not_offered = agents.start(&f.run, "builder", &model("z")).expect("start");

    assert_eq!((current.unpassed, offered.unpassed), (vec![], vec![]));
    assert_eq!((current.model_said, offered.model_said), (LaunchedModel::Given, LaunchedModel::Given));
    assert_eq!(not_offered.unpassed, ["opencode offers no model z; starting it on a"]);
    assert_eq!(not_offered.model_said, z_unoffered(Some("a")));
    assert!(f.log().contains(r#""params":{"sessionId":"s-1","configId":"m","value":"b"}"#), "{}", f.log());
    assert_eq!(f.asked("session/set_config_option"), 1, "{:?}", f.methods());
    assert_eq!(f.asked("session/set_model"), 0, "{:?}", f.methods());
}

#[test]
fn opencode_s_grant_is_a_root_of_its_session_and_agy_s_a_flag() {
    let f = Fixture::new();
    f.put("caps.json", r#"{"sessionCapabilities":{"additionalDirectories":{}}}"#);
    f.put("opened.json", &format!(r#","configOptions":[{OPENCODE_MODES}]"#));
    let human = Heard::default();
    let agents = f.agents(&human);

    let opencode = AgentLaunch { extra_dir: Some("/runs"), ..opencode_launch() };
    let opencode = agents.start(&f.run, "builder", &opencode).expect("start");
    agents.start(&f.run, "builder", &AgentLaunch { extra_dir: Some("/runs"), ..launch("agy") }).expect("start");

    let log = f.log();
    let roots = |line: &&str| line.contains(r#""additionalDirectories":["/runs"]"#);
    let news: Vec<&str> = log.lines().filter(|l| l.starts_with("session/new ")).collect();
    assert_eq!(news.iter().map(roots).collect::<Vec<_>>(), [true, false], "{log}");
    assert!(log.contains("argv acp\n"), "{log}");
    assert!(log.contains("argv acp --add-dir /runs\n"), "{log}");
    assert_eq!(opencode.unpassed, Vec::<String>::new());
}

#[test]
fn a_session_root_is_granted_again_to_a_resumed_session_and_reported_unpassed_where_the_agent_takes_none() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let granted = AgentLaunch { extra_dir: Some("/runs"), ..opencode_launch() };

    let unoffered = agents.start(&f.run, "builder", &granted).expect("start");
    f.put("caps.json", r#"{"loadSession":true,"sessionCapabilities":{"additionalDirectories":{}}}"#);
    agents.start(&f.run, "builder", &AgentLaunch { session: Some("s-0"), ..granted }).expect("start");

    let log = f.log();
    let new = log.lines().find(|l| l.starts_with("session/new ")).expect("a session/new");
    assert!(!new.contains("additionalDirectories"), "{log}");
    let load = r#""params":{"cwd":"#;
    let loaded = log.lines().find(|l| l.starts_with("session/load ")).expect("a session/load");
    assert!(
        loaded.contains(load) && loaded.contains(r#""additionalDirectories":["/runs"],"sessionId":"s-0"}"#),
        "{log}"
    );
    let ungranted = "opencode cannot be granted /runs; it may ask before each write there";
    assert_eq!(unoffered.unpassed[0], ungranted);
}

#[test]
fn a_harness_without_an_acp_launch_is_refused_saying_the_app_does_not_offer_it_yet() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);

    let started = agents.start(&f.run, "builder", &launch("pi"));

    assert!(
        matches!(&started, Err(AgentError::Failed(e))
            if e.0 == "pi cannot run in a run the app starts: the app does not offer it yet"),
        "{started:?}"
    );
}

#[test]
fn a_new_start_of_a_role_kills_its_agent_before_and_end_kills_them_all() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.start(&f.run, "reviewer", &launch("agy")).expect("start");

    assert_eq!(agents.place(&f.run).expect("place"), Some("2 ACP agents".to_string()));
    agents.end(&f.run).expect("end");

    assert_eq!(agents.place(&f.run).expect("place"), None);
    assert!(agents.find(&f.run, "builder").expect("find").is_none());
}

/// A prompt still pending when its agent is ended or started again, or the run's agents settle before its tokens are
/// counted, is given time to be answered, then cancelled, so that the usage its answer carries is recorded
/// (cross-review 257 F7). SLOW answers a tenth of SETTLE_MS after its prompt, so that its answer lands inside the end's
/// first wait on a loaded machine (todo 155); a test thread held up longer than that before the end sees it answered
/// already, and that case then checks nothing of the wait. HANG cannot answer before the cancel, so its cases check
/// the wait on every run, but it must answer within the SETTLE_MS the cancel leaves it, which this test does not
/// bound (TODO.md).
#[test]
fn the_usage_of_a_prompt_pending_at_an_end_a_restart_or_a_settle_is_recorded() {
    let f = Fixture::new();
    f.put("slow", &Duration::from_millis(SETTLE_MS / 10).as_secs_f64().to_string());
    let human = Heard::default();
    let agents = f.agents(&human);
    let pending_at = |text: &str, ending: &dyn Fn()| {
        agents.start(&f.run, "builder", &launch("agy")).expect("start");
        agents.prompt(&f.run, "builder", text).expect("prompt");
        ending();
    };
    let end = || agents.end(&f.run).expect("end");
    let restart = || drop(agents.start(&f.run, "builder", &launch("agy")).expect("start again"));
    let settle = || agents.settle(&f.run);

    for (n, (text, ending)) in
        [("SLOW", &end as &dyn Fn()), ("HANG", &end), ("HANG", &restart), ("SLOW", &settle)].into_iter().enumerate()
    {
        pending_at(text, ending);
        assert_eq!(f.s1_usages(), n + 1, "{text} at ending {n}");
    }
    agents.prompt(&f.run, "builder", "HANG").expect("prompt");
    settle();
    assert_eq!(f.s1_usages(), 5, "HANG at a settle");
    assert_eq!(activity(&agents, &f.run), Some(Activity::Idle), "a settled agent runs on");
}

/// An agent that answers neither its prompt nor the cancel is waited for once: the run's end that follows its settle
/// kills it at once. A settle once the run's Ctrl-C is raised cancels it at once, without SETTLE_MS's wait for its
/// prompt, and waits KILL_SETTLE_MS for the cancel's answer.
#[test]
fn an_agent_settled_once_is_not_waited_for_again_until_the_ctrl_c() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "DEAF").expect("prompt");
    agents.settle(&f.run);

    let ending = Instant::now();
    agents.end(&f.run).expect("end");
    assert!(ending.elapsed() < Duration::from_millis(SETTLE_MS / 2), "{:?}", ending.elapsed());

    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "DEAF").expect("prompt");
    let cancels = || f.log().matches("session/cancel ").count();
    let cancelled_before = cancels();
    f.interrupt.raise();
    let settling = Instant::now();
    agents.settle(&f.run);
    let waited = settling.elapsed();
    assert!(Duration::from_millis(KILL_SETTLE_MS) <= waited, "{waited:?}");
    assert!(waited < Duration::from_millis(KILL_SETTLE_MS + SETTLE_MS / 2), "{waited:?}");
    assert!(eventually(|| cancels() == cancelled_before + 1), "{}", f.log());
}

/// A cancel, as at a run's failure, cancels the prompt an agent has pending at once, without SETTLE_MS's wait for it,
/// and records the usage the cancel's answer carries; an agent that answers neither is waited for KILL_SETTLE_MS, and
/// no longer (todo 117). Its usage is recorded by the time cancel returns, unless the fake agent answered too late
/// for its wait (FAKE_AGENT).
#[test]
fn a_cancel_ends_a_pending_prompt_at_once_and_waits_at_most_kill_settle_ms() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let cancels = || f.log().matches("session/cancel ").count();

    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "HANG").expect("prompt");
    let stopping = Instant::now();
    agents.cancel(&f.run);
    let waited = stopping.elapsed();
    assert!(waited < Duration::from_millis(SETTLE_MS / 2), "{waited:?}");
    assert!(f.s1_usages() == 1 || Duration::from_millis(KILL_SETTLE_MS) <= waited, "{waited:?}");
    assert!(eventually(|| f.s1_usages() == 1 && cancels() == 1), "{}", f.log());

    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "DEAF").expect("prompt");
    let stopping = Instant::now();
    agents.cancel(&f.run);
    let waited = stopping.elapsed();
    assert!(Duration::from_millis(KILL_SETTLE_MS) <= waited, "{waited:?}");
    assert!(waited < Duration::from_millis(KILL_SETTLE_MS + SETTLE_MS / 2), "{waited:?}");
    assert!(eventually(|| cancels() == 2), "{}", f.log());
}

/// A Ctrl-C raised while a settle waits for the answers to its cancels gives the agents KILL_SETTLE_MS from then, not
/// nothing: what they answer in it is recorded before the run's end kills them (cross-review 311, round 2).
#[test]
fn a_ctrl_c_during_the_wait_for_the_cancels_still_gives_the_agents_kill_settle_ms() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "DEAF").expect("prompt");
    let raised_after = Duration::from_millis(SETTLE_MS + SETTLE_MS / 4);
    let interrupt = f.interrupt.clone();
    let raising = std::thread::spawn(move || {
        std::thread::sleep(raised_after);
        interrupt.raise();
    });

    let settling = Instant::now();
    agents.settle(&f.run);

    let waited = settling.elapsed();
    raising.join().unwrap();
    assert!(raised_after + Duration::from_millis(KILL_SETTLE_MS) <= waited, "{waited:?}");
}

/// Agents settled at a Ctrl-C with prompts pending, as an interrupted run settles them before its release, are
/// cancelled, and the usage their answers carry is recorded; the wait for one that never answers ends once
/// KILL_SETTLE_MS is up, not SETTLE_MS later (cross-review 275 F5). A message from the human to a stopped agent is
/// refused: nothing would cancel its prompt (cross-review 311 F2). The DEAF agent's wait covers the HANG one's answer
/// too, so that the settle waits for an answer before returning is checked by the cancel test, which has one agent.
#[test]
fn agents_settled_at_a_ctrl_c_are_cancelled_and_the_usage_of_their_answers_recorded() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    for (role, text) in [("builder", "HANG"), ("reviewer", "DEAF")] {
        agents.start(&f.run, role, &launch("agy")).expect("start");
        agents.prompt(&f.run, role, text).expect("prompt");
    }
    f.interrupt.raise();

    let settling = Instant::now();
    agents.settle(&f.run);

    let waited = settling.elapsed();
    assert!(Duration::from_millis(KILL_SETTLE_MS) <= waited, "{waited:?}");
    assert!(waited < Duration::from_millis(KILL_SETTLE_MS + SETTLE_MS / 2), "{waited:?}");
    let cancels = || f.log().matches("session/cancel ").count();
    assert!(eventually(|| cancels() == 2 && f.s1_usages() == 1), "the cancels, and HANG's answer: {}", f.log());
    agents.await_human(&f.run, "builder", Waiting::Idle);
    assert_eq!(agents.message("builder", "go on"), Err(CommandError::NotWaiting));
}

#[test]
fn a_run_binds_to_acp_and_a_herdr_run_is_not_opened() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let mut herdr = RunState::new("20261120-000000-abcd", "a task", &f.tmp.join("project"));

    let refused = agents.open(&mut herdr, &human);
    let opened = agents.open(&mut f.run, &human);
    agents.bind(&mut herdr);

    assert!(matches!(refused, Err(AgentError::Failed(_))), "{refused:?}");
    assert!(matches!(opened, Ok(false)), "{opened:?}");
    assert_eq!(herdr.backend, Backend::Acp);
}

#[test]
fn session_usage_passes_over_lines_that_do_not_read() {
    let log = [
        r#"{"session":"s","when":1.5,"tokens":{"input":1,"output":2,"cache_read":3,"cache_write":4}}"#,
        "not json",
        r#"{"session":"s","when":2.0,"tokens":{"input":1}}"#,
        r#"{"session":"s","when":2.5,"tokens":null}"#,
        r#"{"session":"t","when":3.0,"tokens":{"input":1,"output":2,"cache_read":3,"cache_write":4}}"#,
    ]
    .join("\n");

    let usage = session_usage(&log, "s");

    let tokens = Some(Tokens { input: 1, output: 2, cache_read: 3, cache_write: 4 });
    assert_eq!(usage, [Usage { when: 1.5, tokens }, Usage { when: 2.5, tokens: None }]);
}

#[test]
fn an_agent_starts_without_the_git_pathspec_switches_and_hears_the_signals_the_engine_blocks() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    let terminate: nix::sys::signal::SigSet = crate::interrupt::SIGNALS.into_iter().collect();

    // agy logs the signals it was started with blocked, as /proc has them, and then runs the fake agent: a shell
    // clears its mask as it starts, so the fake agent cannot tell.
    tool(&f.bin(), "fake-agent", FAKE_AGENT);
    let bin = f.bin();
    let logs_mask = format!(
        "#!/usr/bin/env -S awk -f\nBEGIN {{\n  while ((getline l < \"/proc/self/status\") > 0) if (l ~ /^SigBlk:/) print l >> \"{bin}/log\"\n  close(\"{bin}/log\")\n  exit system(\"exec {bin}/fake-agent\")\n}}\n"
    );
    tool(&bin, "agy", &logs_mask);
    // Started from a thread that blocks the signals, as every thread of the engine does (crate::interrupt::by_signals).
    terminate.thread_block().expect("blocking the signals");
    let started = agents.start(&f.run, "builder", &launch("agy"));
    terminate.thread_unblock().expect("unblocking the signals");

    started.expect("start");
    assert_scrubbed(&read(&format!("{}/env", f.bin())));
    let blocked = f.log().lines().find_map(|l| l.strip_prefix("SigBlk:").map(|mask| mask.trim().to_string()));
    let blocked = u64::from_str_radix(blocked.as_deref().expect("a SigBlk line"), 16).expect("a hex mask");
    for signal in crate::interrupt::SIGNALS {
        assert_eq!(blocked & (1 << (signal as u64 - 1)), 0, "{signal} is blocked: {blocked:x}");
    }
}

#[test]
fn ending_an_agent_kills_what_it_started_too() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "FORK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));

    agents.end(&f.run).expect("end");

    assert!(ended(&format!("{}/forked", f.bin())), "the agent's sleep outlived it");
}

#[test]
fn an_agent_that_stops_for_another_reason_than_end_turn_is_idle_and_not_failed() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    for reason in ["CANCELLED", "MAXTOKENS", "REFUSAL"] {
        agents.prompt(&f.run, "builder", reason).expect("prompt");
        assert!(
            eventually(|| f.log().contains(reason) && activity(&agents, &f.run) == Some(Activity::Idle)),
            "{reason}"
        );
    }

    assert_eq!(human.lines(), Vec::<String>::new());
}

#[test]
fn a_usage_without_input_or_output_tokens_is_not_recorded_and_one_without_cache_counts_counts_them_0() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "PARTIAL").expect("prompt");
    agents.prompt(&f.run, "builder", "NOCACHE").expect("prompt");

    assert!(eventually(|| f.usage_written() && activity(&agents, &f.run) == Some(Activity::Idle)));
    let usage = session_usage(&read(&usage_file(&f.run)), "s-1");
    let tokens: Vec<Option<Tokens>> = usage.into_iter().map(|u| u.tokens).collect();
    assert_eq!(tokens, [Some(Tokens { input: 1, output: 2, cache_read: 0, cache_write: 0 })]);
}

/// probe of harness kind's fake agent, in the fixture's environment, given timeout and stopping.
fn probed(f: &Fixture, kind: &str, timeout: Duration, stopping: &Interrupt) -> Result<SelfReport, OrchestratorError> {
    let data_home = f.tmp.join("data");
    let env =
        environment(Some(&f.bin()), &[with_git_variables().as_slice(), &[("XDG_DATA_HOME", &data_home)]].concat());
    probe(harness(kind).unwrap(), &env, &f.tmp.join("project"), timeout, stopping)
}

#[test]
fn a_probe_reports_what_the_agent_says_of_itself() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
    let long = Duration::from_secs(30);

    let unnamed = probed(&f, "opencode", long, &Interrupt::new()).expect("an answer");
    f.put("info.json", r#","agentInfo":{"name":"agy","version":"1.5.11"}"#);
    let named = probed(&f, "agy", long, &Interrupt::new()).expect("an answer");
    f.put("info.json", r#","agentInfo":{"name":"agy"}"#);
    let unversioned = probed(&f, "agy", long, &Interrupt::new()).expect("an answer");
    let refused = probed(&f, "pi", long, &Interrupt::new()).expect_err("pi has no ACP launch");
    let uninstalled = probed(&f, "codex", long, &Interrupt::new()).expect_err("codex's adapter is not installed");

    assert_eq!((unnamed.identity.as_str(), named.identity.as_str()), ("answers over ACP", "agy 1.5.11"));
    assert_eq!(unversioned.identity, "agy");
    assert_eq!((unnamed.login, named.login), (None, None));
    assert_eq!(f.methods(), ["initialize", "initialize", "initialize"]);
    assert!(f.log().contains("argv acp\n"), "{}", f.log());
    assert_eq!(refused.0, "pi has no ACP launch");
    let not_installed =
        "codex's ACP adapter is not installed: install it from the app's setup dialog (Settings…, Check setup…)";
    assert_eq!(uninstalled.0, not_installed);
}

#[test]
fn a_probe_waits_for_the_login_an_agent_declares_it_reports() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
    let reports = r#"{"_meta":{"authStatus":{}}}"#;

    f.put("login", "account");
    let undeclared = probed(&f, "agy", Duration::from_secs(30), &Interrupt::new()).expect("an answer");
    f.put("caps.json", reports);
    let declared = probed(&f, "agy", Duration::from_secs(30), &Interrupt::new()).expect("an answer");
    std::fs::remove_file(format!("{}/login", f.bin())).expect("no login reported");
    let started = std::time::Instant::now();
    let silent = probed(&f, "agy", Duration::from_secs(1), &Interrupt::new()).expect("an answer");

    assert_eq!(undeclared.login, None, "an agent that does not declare it reports a login is not waited for");
    assert_eq!(declared.login.as_deref(), Some("account"));
    assert_eq!((silent.identity.as_str(), silent.login), ("answers over ACP", None));
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
}

#[test]
fn an_adapter_s_agent_is_its_installed_adapter_run_by_its_node() {
    for adapter in Adapter::ALL {
        let f = Fixture::new();
        std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
        let installs = Installs::in_environment(adapter, vec![("XDG_DATA_HOME".into(), f.tmp.join("data").into())]);
        // A Node that is the fake agent, run from the bin directory, where it logs.
        let installed = installs.install_fake(&format!("#!/bin/sh\nexec {}/agy \"$@\"\n", f.bin()));

        let answer = probed(&f, adapter.harness(), Duration::from_secs(30), &Interrupt::new()).expect("an answer");

        assert_eq!(answer.identity, "answers over ACP");
        assert!(f.log().contains(&format!("argv {}\n", installed.script)), "{adapter:?}: {}", f.log());
    }
}

#[test]
fn codex_s_adapter_starts_without_the_variables_that_would_choose_its_codex_mode_or_login() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
    let data_home = f.tmp.join("data");
    let installs = Installs::in_environment(Adapter::Codex, vec![("XDG_DATA_HOME".into(), data_home.clone().into())]);
    installs.install_fake(&format!("#!/bin/sh\nexec {}/agy \"$@\"\n", f.bin()));
    let withheld = ["CODEX_PATH", "INITIAL_AGENT_MODE", "DEFAULT_AUTH_REQUEST"];
    let user = [("XDG_DATA_HOME", data_home.as_str()), ("CODEX_HOME", "/codex-home")];
    let set: Vec<(&str, &str)> = withheld.iter().map(|w| (*w, "set")).chain(user).collect();
    let env = environment(Some(&f.bin()), &set);

    probe(harness("codex").unwrap(), &env, &f.tmp.join("project"), Duration::from_secs(30), &Interrupt::new())
        .expect("an answer");

    let started = read(&format!("{}/env", f.bin()));
    for name in withheld {
        assert!(!started.lines().any(|l| l.starts_with(&format!("{name}="))), "{name} reached it:\n{started}");
    }
    assert!(started.lines().any(|l| l == "CODEX_HOME=/codex-home"), "{started}");
}

#[test]
fn a_probe_fails_for_an_agent_that_is_missing_exits_or_does_not_answer_and_stops_when_interrupted() {
    let f = Fixture::new();
    std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
    f.put("mute", "");

    let silent = probed(&f, "agy", Duration::from_secs(1), &Interrupt::new()).expect_err("no answer");
    let stopping = Interrupt::new();
    let raiser = stopping.clone();
    let raise = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        raiser.raise();
    });
    let started = std::time::Instant::now();
    let interrupted = probed(&f, "agy", Duration::from_secs(30), &stopping).expect_err("interrupted");
    raise.join().unwrap();
    tool(&f.bin(), "opencode", "#!/bin/sh\nexit 0\n");
    let exited = probed(&f, "opencode", Duration::from_secs(30), &Interrupt::new()).expect_err("exited");
    // The bin directory alone on PATH, so that no agy installed on this machine is found.
    let only_bin = [(OsString::from("PATH"), OsString::from(f.bin()))];
    std::fs::remove_file(format!("{}/agy", f.bin())).expect("agy removed");
    let missing =
        probe(harness("agy").unwrap(), &only_bin, &f.tmp.join("project"), Duration::from_secs(30), &Interrupt::new())
            .expect_err("missing");

    assert_eq!(silent.0, "agy initialize: no answer within 1s");
    assert_eq!(interrupted.0, "interrupted");
    assert!(started.elapsed() < Duration::from_secs(10), "{:?}", started.elapsed());
    assert_eq!(exited.0, "opencode initialize: it exited");
    assert!(missing.0.starts_with("cannot start agy: "), "{}", missing.0);
}

#[test]
fn a_request_of_an_agent_that_has_exited_fails_as_exited_also_when_it_cannot_be_written_to() {
    let tmp = TempDir::new();
    let records = Records {
        stderr: "/dev/null",
        usage: "/dev/null",
        group: "/dev/null",
        journal: Arc::new(Journal::open("/dev/null").expect("a journal")),
    };
    let connection = Connection::spawn(
        "/bin/sh",
        &["-c".to_string(), "exit 0".to_string()],
        std::iter::empty(),
        &tmp.path(),
        records,
    )
    .expect("sh starts");
    // Gone before the request is written, so the write meets a closed pipe.
    assert!(eventually(|| connection.activity().is_none()), "sh exited");

    let failure = connection.request("initialize", json!({}), Duration::from_secs(5)).expect_err("no answer");

    assert!(matches!(failure, Failure::Exited), "{failure:?}");
}

/// The run's journal of the builder, each line read, with `at` taken out after it is checked to be a time.
fn journal(f: &Fixture) -> Vec<Value> {
    let text = read(&format!("{}/builder.events.jsonl", f.run.dir()));
    let lines = text.lines().map(|l| serde_json::from_str::<Value>(l).expect("a JSON line"));
    lines
        .map(|mut line| {
            if let Some(at) = line.as_object_mut().and_then(|o| o.remove("at")) {
                assert!(crate::timestamp::epoch_time(at.as_str().expect("a text")).is_ok(), "{at}");
            }
            line
        })
        .collect()
}

#[test]
fn the_journal_records_the_session_prompts_updates_permissions_answers_turn_ends_and_the_exit() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    agents.prompt(&f.run, "builder", "UPDATE").expect("prompt");
    assert!(eventually(|| journal(&f).len() == 5));
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));
    agents.answer("builder", 1, "deny").expect("answer");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));
    agents.prompt(&f.run, "builder", "FAIL").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run).is_none()));
    agents.end(&f.run).expect("end");

    let options = json!([
        {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
        {"optionId": "deny", "name": "Deny", "kind": "reject_once"},
    ]);
    let update = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
    assert_eq!(
        journal(&f),
        [
            json!({"journal": 1}),
            json!({"seq": 1, "kind": "session", "session": "s-1", "harness": "agy", "resumed": false}),
            json!({"seq": 2, "kind": "prompt", "text": "UPDATE", "from": "orchestrator"}),
            json!({"seq": 3, "kind": "update", "update": update}),
            json!({"seq": 4, "kind": "turn_end", "stopReason": "end_turn"}),
            json!({"seq": 5, "kind": "prompt", "text": "ASK", "from": "orchestrator"}),
            json!({"seq": 6, "kind": "permission", "request": 1, "toolCall": {"toolCallId": "t1"}, "options": options}),
            json!({"seq": 7, "kind": "answered", "request": 1, "option": "deny", "by": "human"}),
            json!({"seq": 8, "kind": "turn_end", "stopReason": "end_turn"}),
            json!({"seq": 9, "kind": "prompt", "text": "FAIL", "from": "orchestrator"}),
            json!({"seq": 10, "kind": "exited", "error": "not logged in"}),
        ]
    );
}

#[test]
fn a_resumed_role_s_journal_goes_on_numbering_and_its_reopened_session_is_journaled_before_the_agent_answers() {
    let f = Fixture::new();
    f.put("caps.json", r#"{"loadSession":true}"#);
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));
    drop(agents);

    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &AgentLaunch { session: Some("s-1"), ..launch("agy") }).expect("start");
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));

    let lines = journal(&f);
    let kinds: Vec<&str> = lines.iter().filter_map(|l| l["kind"].as_str()).collect();
    assert_eq!(kinds, ["session", "prompt", "permission", "exited", "session", "prompt", "permission"]);
    let seqs: Vec<u64> = lines.iter().filter_map(|l| l["seq"].as_u64()).collect();
    assert_eq!(seqs, [1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(lines[5]["resumed"], true);
    assert_eq!(lines[7]["request"], 2);
    // Request 1 was the session before's: this connection never had it.
    assert_eq!(agents.answer("builder", 1, "allow"), Err(CommandError::NoRequest));
}

#[test]
fn the_first_answer_to_a_permission_wins_and_an_option_it_does_not_offer_is_refused() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));

    let bad = agents.answer("builder", 1, "maybe");
    let first = agents.answer("builder", 1, "allow");
    let second = agents.answer("builder", 1, "deny");
    let nobody = agents.answer("reviewer", 1, "allow");

    assert_eq!(bad, Err(CommandError::BadOption));
    assert_eq!(first, Ok(()));
    assert_eq!(second, Err(CommandError::AlreadyAnswered { option: "allow".into(), by: "human".into() }));
    assert_eq!(nobody, Err(CommandError::NoAgent));
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));
    assert_eq!(f.log().matches(r#""id":900,"result""#).count(), 1, "{}", f.log());
}

#[test]
fn stop_cancels_each_permission_and_each_prompt_pending_then_raises_the_interrupt() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.start(&f.run, "reviewer", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    agents.prompt(&f.run, "reviewer", "HANG").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));

    agents.stop();

    assert!(f.interrupt.is_raised());
    let cancelled = r#" {"jsonrpc":"2.0","id":900,"result":{"outcome":{"outcome":"cancelled"}}}"#;
    assert!(eventually(|| f.log().contains(cancelled)), "{}", f.log());
    let cancel = r#"session/cancel {"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"s-1"}}"#;
    assert!(eventually(|| f.log().contains(cancel)), "{}", f.log());
    let answered = journal(&f).into_iter().find(|l| l["kind"] == "answered").expect("an answered line");
    assert_eq!((&answered["option"], &answered["by"]), (&json!("cancelled"), &json!("stop")));
    assert_eq!(
        agents.answer("builder", 1, "allow"),
        Err(CommandError::AlreadyAnswered { option: "cancelled".into(), by: "stop".into() })
    );
}

#[test]
fn an_open_run_listens_on_its_socket_whose_stop_raises_the_interrupt_and_closes_it_when_dropped() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.open(&mut f.run, &human).expect("open");
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "ASK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Blocked)));

    let answered = ask(&f.run.dir(), &json!({"answer": {"role": "builder", "request": 1, "option": "allow"}}));
    let stopped = ask(&f.run.dir(), &json!({"stop": {}}));

    assert_eq!((answered, stopped), (Ok(json!({})), Ok(json!({}))));
    assert!(eventually(|| f.interrupt.is_raised()));
    drop(agents);
    assert!(matches!(ask(&f.run.dir(), &json!({"stop": {}})), Err(SocketError::Unreachable(_))));
}

#[test]
fn an_agent_s_group_is_recorded_and_one_an_earlier_orchestrator_left_is_ended_before_the_role_starts_again() {
    let f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "FORK").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle)));
    let record: Value = serde_json::from_str(&read(&format!("{}/builder.acp.group", f.run.dir()))).expect("JSON");
    assert!(record["pgid"].as_i64().is_some() && record["started"].as_str().is_some(), "{record}");
    // As a SIGKILLed orchestrator leaves it: the agent and its group run on.
    std::mem::forget(agents);

    let agents = f.agents(&human);
    agents.start(&f.run, "builder", &launch("agy")).expect("start");

    assert!(ended(&format!("{}/forked", f.bin())), "the earlier agent's sleep outlived the new start");
    assert_eq!(human.lines(), ["[builder] ended the agent an earlier orchestrator of the run left"]);
}

/// A role's turn that ends while the run waits on the human's message to its agent ends the wait: the app must not
/// go on offering a message box, or a dialog, for an agent the run no longer waits on (cross-review 403 F1).
#[test]
fn a_wait_on_the_human_ended_with_its_turn_is_journaled_once_and_refuses_a_message() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.open(&mut f.run, &human).expect("open");
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.end_human_wait(&f.run, "builder");
    agents.await_human(&f.run, "builder", Waiting::Idle);

    agents.end_human_wait(&f.run, "builder");
    agents.end_human_wait(&f.run, "builder");
    agents.end_human_wait(&f.run, "reviewer");

    assert_eq!(agents.message("builder", "go on"), Err(CommandError::NotWaiting));
    let kinds: Vec<Value> =
        journal(&f).iter().map(|l| l["kind"].clone()).filter(|k| k.is_string() && k != "session").collect();
    assert_eq!(kinds, [json!("waiting"), json!("wait_ended")], "one end, after the wait it ends");
}

#[test]
fn a_message_is_refused_until_the_run_waits_on_the_human_and_then_sent_once_as_the_human_s_prompt() {
    let mut f = Fixture::new();
    let human = Heard::default();
    let agents = f.agents(&human);
    agents.open(&mut f.run, &human).expect("open");
    agents.start(&f.run, "builder", &launch("agy")).expect("start");
    agents.prompt(&f.run, "builder", "HANG").expect("prompt");

    // Working, and then idle but not waited on: no message reaches it.
    agents.await_human(&f.run, "builder", Waiting::Interview);
    let working = agents.message("builder", "use 10");
    let nobody = agents.message("reviewer", "use 10");
    assert_eq!((working, nobody), (Err(CommandError::NotWaiting), Err(CommandError::NoAgent)));
    agents.start(&f.run, "builder", &launch("agy")).expect("start again");
    assert_eq!(agents.message("builder", "use 10"), Err(CommandError::NotWaiting));

    agents.await_human(&f.run, "builder", Waiting::Blocked);
    agents.await_human(&f.run, "builder", Waiting::Blocked);
    let sent = ask(&f.run.dir(), &json!({"message": {"role": "builder", "text": "use 10"}}));
    assert_eq!(sent, Ok(json!({})));
    assert!(eventually(|| activity(&agents, &f.run) == Some(Activity::Idle) && f.usage_written()));
    let again = ask(&f.run.dir(), &json!({"message": {"role": "builder", "text": "use 10"}}));
    assert!(matches!(&again, Err(SocketError::Refused { code, .. }) if code == "not_waiting"), "{again:?}");

    let lines = journal(&f);
    let waiting: Vec<&Value> = lines.iter().filter(|l| l["kind"] == "waiting").collect();
    assert_eq!(waiting.len(), 1, "one waiting line until the next prompt: {lines:?}");
    assert_eq!(waiting[0]["why"], "blocked");
    let last_prompt = lines.iter().rev().find(|l| l["kind"] == "prompt").expect("a prompt");
    assert_eq!((&last_prompt["text"], &last_prompt["from"]), (&json!("use 10"), &json!("human")));
    assert_eq!(f.log().matches("use 10").count(), 1, "{}", f.log());
}

#[test]
fn a_journal_line_cut_mid_character_costs_only_that_line_of_the_waits() {
    let tmp = TempDir::new();
    let run = RunState::new("20261124-120000-a1b2c3", "t", &tmp.path());
    std::fs::create_dir_all(run.dir()).unwrap();
    let line = |at: &str, kind: &str| format!(r#"{{"seq":1,"at":"{at}","kind":"{kind}","request":1}}"#).into_bytes();
    let mut text = br#"{"journal":1}"#.to_vec();
    for part in [
        b"\n".to_vec(),
        line("2026-11-24T12:00:10+00:00", "permission"),
        b"\n{\"seq\":2,\"kind\":\"update\",\"text\":\"\xe2\x80\n".to_vec(),
        line("2026-11-24T12:00:25+00:00", "answered"),
        b"\n".to_vec(),
    ] {
        text.extend(part);
    }
    std::fs::write(format!("{}/{}", run.dir(), journal_name("build")), text).unwrap();
    let from = crate::timestamp::epoch_seconds("2026-11-24T12:00:00+00:00").unwrap();

    assert_eq!(waited_seconds(&run, "build", from, from + 60), Ok(15));
    assert_eq!(waited_seconds(&run, "review", from, from + 60), Ok(0));
}

#[test]
fn a_journal_that_is_there_but_cannot_be_read_is_an_error_not_a_turn_without_waits() {
    let tmp = TempDir::new();
    let run = RunState::new("20261124-120000-a1b2c3", "t", &tmp.path());
    let path = format!("{}/{}", run.dir(), journal_name("build"));
    std::fs::create_dir_all(&path).unwrap();

    let err = waited_seconds(&run, "build", 0, 60).unwrap_err();

    assert!(err.0.starts_with(&format!("cannot read {path}: ")), "{}", err.0);
}

/// claude-agent-acp 0.101.0's answer to a prompt that ran into a rate limit.
const CLAUDE_LIMIT: &str =
    r#"{"code":-32603,"message":"You've hit your 5-hour limit","data":{"errorKind":"rate_limit"}}"#;

/// codex-acp 2.5.0's answer to a prompt that ran into the subscription's usage limit.
const CODEX_LIMIT: &str = r#"{"code":-32603,"message":"Internal error","data":{"message":"You've hit your usage limit","codexErrorInfo":"usageLimitExceeded"}}"#;

/// The run's agents, with the fake agent as adapter's, answering LIMITED and WORKED with the error limit, started as
/// the builder.
fn limited_agents<'h>(f: &Fixture, human: &'h Heard, adapter: Adapter, limit: &str) -> AcpAgents<'h> {
    f.put("limit.json", limit);
    std::fs::create_dir_all(f.tmp.join("project")).expect("the project");
    let data_home: OsString = f.tmp.join("data").into();
    let installs = Installs::in_environment(adapter, vec![("XDG_DATA_HOME".into(), data_home.clone())]);
    installs.install_fake(&format!("#!/bin/sh\nexec {}/agy \"$@\"\n", f.bin()));
    let mut env = environment(Some(&f.bin()), &[]);
    env.retain(|(name, _)| name != "XDG_DATA_HOME");
    env.push(("XDG_DATA_HOME".into(), data_home));
    let agents = AcpAgents::in_environment(human, &f.interrupt, env.into_iter());
    agents.start(&f.run, "builder", &launch(adapter.harness())).expect("start");
    agents
}

/// Send the builder text, and wait until it has answered it.
fn answered(agents: &AcpAgents, f: &Fixture, text: &str) {
    agents.prompt(&f.run, "builder", text).expect("prompt");
    assert!(eventually(|| activity(agents, &f.run) == Some(Activity::Idle)), "{text} is not answered");
}

/// A host whose claude session s-1 logged a rate limit now, as error api_error, that resets at resets_at.
fn logged_limit(api_error: &str, resets_at: i64) -> FakeHost {
    let host = FakeHost::default();
    let line = json!({
        "type": "assistant", "timestamp": iso_utc(now() as i64 + 1), "isSidechain": false, "error": "rate_limit",
        "apiError": api_error, "quotaLimits": {"resetsAt": resets_at},
    });
    host.state().session_logs.insert(("claude".into(), "s-1".into()), line.to_string());
    host
}

/// A host whose codex session s-1 logged now that a prompt was refused for a usage limit that resets at resets_at.
fn codex_logged_limit(resets_at: i64) -> FakeHost {
    let host = FakeHost::default();
    let line = |payload: Value| {
        json!({"timestamp": iso_utc(now() as i64 + 1), "type": "event_msg", "payload": payload}).to_string()
    };
    let windows = json!({"primary": {"used_percent": 100.0, "resets_at": resets_at}});
    let log = [
        line(json!({"type": "token_count", "rate_limits": windows})),
        line(json!({"type": "task_complete", "error": {"codex_error_info": "usage_limit_exceeded"}})),
    ];
    host.state().session_logs.insert(("codex".into(), "s-1".into()), log.join("\n"));
    host
}

/// The builder's limit, which resets at 1_791_003_600 by its harness's log; worked as UsageLimit::worked says.
fn reached(worked: bool) -> LimitStanding {
    LimitStanding::Reached(UsageLimit { resets_at: Some(1_791_003_600), refused_at: 0, worked })
}

/// standing with the time of its refusal, which the test's clock decides, as 0.
fn undated(standing: LimitStanding) -> LimitStanding {
    match standing {
        LimitStanding::Reached(limit) => LimitStanding::Reached(UsageLimit { refused_at: 0, ..limit }),
        other => other,
    }
}

#[test]
fn a_claude_agent_s_limit_is_told_with_its_log_s_reset_and_the_session_goes_on() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Claude, CLAUDE_LIMIT);
    let standing = |text: &str| {
        answered(&agents, &f, text);
        let host = logged_limit("usage_limit_reached", 1_791_003_600);
        undated(agents.usage_limit(&f.run, &host, "builder", Activity::Idle).expect("usage_limit"))
    };

    assert_eq!(standing("LIMITED"), reached(true), "its first");
    assert_eq!(standing("LIMITED"), reached(false), "still standing");
    assert_eq!(standing("WORKED"), reached(true), "after a tool call");
    assert_eq!(standing("THOUGHT"), reached(true), "after a thought");
    assert_eq!(standing("go on"), LimitStanding::Clear, "the last prompt ran into no limit");
    // Not worked on this prompt, but on the one before it, since the last limit.
    assert_eq!(standing("LIMITED"), reached(true));

    assert_eq!(f.asked("session/new"), 1);
    assert_eq!(human.lines(), [""; 0]);
    let journal = journal(&f);
    let ends: Vec<&Value> = journal.iter().filter(|e| e["kind"] == "turn_end").map(|e| &e["stopReason"]).collect();
    assert_eq!(ends, ["usage_limit", "usage_limit", "usage_limit", "usage_limit", "end_turn", "usage_limit"]);
    assert!(!journal.iter().any(|e| e["kind"] == "exited"), "{journal:?}");
}

#[test]
fn a_limit_s_refusal_is_dated_by_when_its_prompt_was_sent_in_milliseconds() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Codex, CODEX_LIMIT);
    let millis = || (now() * 1000.0) as i64;

    let asked = millis();
    answered(&agents, &f, "LIMITED");
    let told = millis();

    let host = codex_logged_limit(1_791_003_600);
    let standing = agents.usage_limit(&f.run, &host, "builder", Activity::Idle).expect("usage_limit");
    let LimitStanding::Reached(limit) = standing else { panic!("no limit: {standing:?}") };
    assert!((asked..=told).contains(&limit.refused_at), "{asked} {} {told}", limit.refused_at);
}

#[test]
fn a_limited_agent_prompted_again_is_unsettled_until_it_works_or_stops() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Claude, CLAUDE_LIMIT);
    let host = FakeHost::default();
    let standing = || agents.usage_limit(&f.run, &host, "builder", Activity::Idle).expect("usage_limit");
    assert_eq!(standing(), LimitStanding::Clear, "never limited");

    answered(&agents, &f, "LIMITED");
    agents.prompt(&f.run, "builder", "DEAF").expect("prompt");

    assert_eq!(standing(), LimitStanding::Unsettled);
}

#[test]
fn a_limited_prompt_s_tokens_are_recorded_as_unknown() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Codex, CODEX_LIMIT);

    answered(&agents, &f, "WORKED");
    answered(&agents, &f, "go on");

    let usage = session_usage(&read(&usage_file(&f.run)), "s-1");
    assert_eq!(usage.iter().map(|u| u.tokens.is_some()).collect::<Vec<_>>(), [false, true]);
}

#[test]
fn a_session_no_answer_of_which_gave_its_tokens_has_no_known_usage() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Codex, CODEX_LIMIT);
    let host = FakeHost::default();
    let recorded = || {
        host.write(&usage_file(&f.run), &read(&usage_file(&f.run)), false).expect("the usage file");
        agents.session_usage(&f.run, &host, "codex", "s-1").expect("session_usage").map(|usage| usage.len())
    };

    answered(&agents, &f, "LIMITED");
    answered(&agents, &f, "UPDATE");
    assert_eq!(recorded(), None);

    answered(&agents, &f, "go on");
    assert_eq!(recorded(), Some(2));
}

#[test]
fn a_limit_without_a_line_in_a_log_that_can_be_read_is_told_once_the_log_had_its_time() {
    let adapters = [(Adapter::Claude, CLAUDE_LIMIT), (Adapter::Codex, CODEX_LIMIT)];
    for ((adapter, error), unreadable) in adapters.into_iter().flat_map(|a| [(a, false), (a, true)]) {
        let (f, human) = (Fixture::new(), Heard::default());
        let kind = adapter.harness();
        let agents = limited_agents(&f, &human, adapter, error);
        let host = FakeHost::default();
        host.state().session_logs_error = unreadable.then(|| "cat: Permission denied".to_string());
        let standing = || agents.usage_limit(&f.run, &host, "builder", Activity::Idle).expect("usage_limit");

        let asked = Instant::now();
        answered(&agents, &f, "LIMITED");

        let told = LimitStanding::Reached(UsageLimit { resets_at: None, refused_at: 0, worked: true });
        assert!(eventually(|| match standing() {
            LimitStanding::Unsettled => false,
            other => undated(other) == told,
        }));
        assert!(asked.elapsed() >= Duration::from_millis(LIMIT_LOG_MS), "{:?}", asked.elapsed());
        let why = format!("[builder] cannot read {kind}'s session log for its limit's reset: cat: Permission denied");
        assert_eq!(human.lines().contains(&why), unreadable, "{kind}");
    }
}

#[test]
fn a_claude_agent_refused_for_another_rate_limit_fails_as_with_any_error() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Claude, CLAUDE_LIMIT);

    answered(&agents, &f, "LIMITED");
    let host = logged_limit("rate_limited", 0);

    assert_eq!(agents.usage_limit(&f.run, &host, "builder", Activity::Idle), Ok(LimitStanding::Clear));
    assert_eq!(activity(&agents, &f.run), None);
    assert_eq!(human.lines(), ["[builder] claude failed: You've hit your 5-hour limit"]);
    assert_eq!(journal(&f).last().map(|e| e["kind"].clone()), Some("exited".into()));
}

#[test]
fn a_codex_agent_s_usage_limit_is_told_with_its_log_s_reset_and_its_other_errors_fail_it() {
    let (f, human) = (Fixture::new(), Heard::default());
    let agents = limited_agents(&f, &human, Adapter::Codex, CODEX_LIMIT);

    answered(&agents, &f, "LIMITED");
    let host = codex_logged_limit(1_791_003_600);
    let limit = agents.usage_limit(&f.run, &host, "builder", Activity::Idle).expect("usage_limit");
    assert_eq!(undated(limit), reached(true));

    f.put("limit.json", &CODEX_LIMIT.replace("usageLimitExceeded", "serverOverloaded"));
    agents.prompt(&f.run, "builder", "LIMITED").expect("prompt");
    assert!(eventually(|| activity(&agents, &f.run).is_none()));
    assert_eq!(human.lines(), ["[builder] codex failed: Internal error"]);
}
