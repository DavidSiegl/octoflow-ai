//! herdr as the engine drives it: its commands, lookups and child environment on a ProcessHerdr whose commands a
//! closure answers; real processes for what only they show; every herdr command the e2e scenarios recorded; and the
//! FakeHerdr the Workflow tests run on.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use super::fake::{resumed_session, Call, FakeHerdr, Turn};
use super::*;
use crate::agents::{Activity, AgentLaunch, LimitStanding};
use crate::harness::{harness, UsageLimit};
use crate::host::fake::{FakeHost, BASE_COMMIT};
use crate::host::tests::{assert_scrubbed, environment, tool, with_git_variables};
use crate::host::Host;
use crate::state::{AgentRecord, RunState};
use crate::test_support::{ended, hearing_sigint, raise_once_written, recorded_state, recordings, until_told, TempDir};

/// Each command a ProcessHerdr ran, with the limit on its process.
type Commands = Arc<Mutex<Vec<(Vec<String>, Option<Duration>)>>>;

/// A ProcessHerdr forwarding to machine whose every command exits with status, printing stdout and stderr, and what
/// it ran.
fn answering(machine: Option<&str>, status: i32, stdout: &str, stderr: &str) -> (ProcessHerdr, Commands) {
    let ran: Commands = Arc::default();
    let (seen, stdout, stderr) = (ran.clone(), stdout.as_bytes().to_vec(), stderr.as_bytes().to_vec());
    let herdr = ProcessHerdr::with_runner(machine, move |argv, limit| {
        seen.lock().unwrap().push((argv.to_vec(), limit));
        Ok((status, stdout.clone(), stderr.clone()))
    });
    (herdr, ran)
}

/// What herdr prints for a command whose result is result, a JSON object.
fn result(result: &str) -> String {
    format!("{{\"id\": \"cli:x\", \"result\": {result}}}")
}

/// What herdr prints on stderr for an error of code.
fn error(code: &str, message: &str) -> String {
    format!("{{\"error\": {{\"code\": \"{code}\", \"message\": \"{message}\"}}}}")
}

/// The argv and limit of the last command run.
fn last(ran: &Commands) -> (Vec<String>, Option<Duration>) {
    ran.lock().unwrap().last().cloned().expect("a command ran")
}

/// The address of the agent named name in the server the console's own environment reaches.
fn address(name: &str) -> AgentAddress {
    AgentAddress { name: name.to_string(), server: None }
}

fn argv(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

// -- Commands --------------------------------------------------------------------------------------------------------

#[test]
fn call_returns_result_and_forwards_machine() {
    let (herdr, ran) =
        answering(Some("remote"), 0, &result(r#"{"agent": {"agent": "claude", "agent_status": "idle"}}"#), "");
    assert_eq!(herdr.agent("build-x").map(|a| a.map(|a| a.status)), Ok(Some("idle".to_string())));
    assert_eq!(last(&ran).0, argv(&["herdr", "--machine", "remote", "agent", "get", "build-x"]));
    assert_eq!(herdr.machine(), Some("remote"));
    // An empty machine is none.
    let (herdr, ran) = answering(Some(""), 0, &result("{}"), "");
    herdr.focus("x").unwrap();
    assert_eq!(last(&ran).0, argv(&["herdr", "agent", "focus", "x"]));
    assert_eq!(herdr.machine(), None);
}

#[test]
fn prompt_does_not_wait() {
    let (herdr, ran) = answering(None, 0, &result(r#"{"type": "agent_prompted"}"#), "");
    herdr.prompt("spec-x", "hi").unwrap();
    assert_eq!(last(&ran), (argv(&["herdr", "agent", "prompt", "spec-x", "hi"]), Some(Duration::from_secs(120))));
}

#[test]
fn error_json_raises_with_code() {
    let (herdr, _) = answering(None, 1, "", &error("agent_blocked", "waiting"));
    let e = herdr.call(&["agent", "prompt", "x", "y"]).unwrap_err();
    assert_eq!(e.code(), Some("agent_blocked"));
    assert_eq!(e.to_string(), "herdr agent_blocked: waiting");
    assert_eq!(OrchestratorError::from(e).0, "herdr agent_blocked: waiting");
    // On stdout, when stderr holds none.
    let (herdr, _) = answering(None, 1, &error("server_unavailable", "down"), "warning: x");
    assert_eq!(herdr.focus("x").unwrap_err().code(), Some("server_unavailable"));
}

#[test]
fn plain_text_error() {
    let (herdr, _) = answering(None, 2, "", "unknown flag\n");
    assert_eq!(herdr.call(&["agent", "bogus"]).unwrap_err().to_string(), "herdr exit_2: unknown flag");
    let (herdr, _) = answering(None, -9, " killed ", "");
    assert_eq!(herdr.call(&["agent", "bogus"]).unwrap_err().code(), Some("exit_-9"));
    // An error object whose code is no string is still shown, and matches no code the engine asks for.
    let (herdr, _) = answering(None, 1, "", r#"{"error": {"code": 5, "message": ["m"]}}"#);
    assert_eq!(herdr.focus("x").unwrap_err().to_string(), r#"herdr 5: ["m"]"#);
    // An error answer without its code or message is plain text.
    let (herdr, _) = answering(None, 1, "", r#"{"error": {"code": "c"}}"#);
    assert_eq!(herdr.focus("x").unwrap_err().code(), Some("exit_1"));
}

#[test]
fn agent_is_none_after_exit() {
    let (herdr, _) = answering(None, 1, "", &error("agent_not_found", "gone"));
    assert_eq!(herdr.agent("spec-x"), Ok(None));
}

#[test]
fn start_agent_passes_the_harness_args_after_separator() {
    let (herdr, ran) = answering(None, 0, &result("{}"), "");
    assert_eq!(herdr.start_agent("build-x", "w1:p2", "claude", &argv(&["--permission-mode", "auto"])), Ok(true));
    let (args, limit) = last(&ran);
    assert_eq!(args[args.iter().position(|a| a == "--kind").unwrap() + 1], "claude");
    assert_eq!(args[args.len() - 3..], argv(&["--", "--permission-mode", "auto"]));
    assert_eq!(limit, Some(Duration::from_secs(120)));
    herdr.start_agent("review-x", "w1:p3", "codex", &[]).unwrap();
    assert_eq!(
        last(&ran).0,
        argv(&["herdr", "agent", "start", "review-x", "--kind", "codex", "--pane", "w1:p3", "--timeout", "60000"])
    );
}

/// A ProcessHerdr whose panes' shell, pid 7, has the process group foreground in the foreground, and whose shell
/// prints the line export waits for when printed, else never; and what it ran.
fn exporting(foreground: u64, printed: bool) -> (ProcessHerdr, Commands) {
    exporting_after(&[], foreground, printed)
}

/// As exporting, the first `pane process-info` answers each giving one process group of busy in the foreground
/// in turn, as a shell still running its startup files does; and looking again every 20 ms for 300 ms.
fn exporting_after(busy: &[u64], foreground: u64, printed: bool) -> (ProcessHerdr, Commands) {
    let ran: Commands = Arc::default();
    let seen = ran.clone();
    let busy = Mutex::new(VecDeque::from(busy.to_vec()));
    let mut herdr = ProcessHerdr::with_runner(None, move |argv, limit| {
        seen.lock().unwrap().push((argv.to_vec(), limit));
        Ok(match argv[1..3].join(" ").as_str() {
            "pane process-info" => {
                let group = busy.lock().unwrap().pop_front().unwrap_or(foreground);
                let info = format!(r#"{{"process_info": {{"shell_pid": 7, "foreground_process_group_id": {group}}}}}"#);
                (0, result(&info).into_bytes(), vec![])
            }
            "pane wait-output" if !printed => (1, vec![], error("timeout", "timed out").into_bytes()),
            "pane wait-output" => (0, result("{}").into_bytes(), vec![]),
            _ => (0, vec![], vec![]),
        })
    });
    herdr.shell_ready = Poll { limit: Duration::from_millis(300), every: Duration::from_millis(20) };
    (herdr, ran)
}

#[test]
fn export_types_a_line_that_gives_a_shell_back_each_value_then_waits_for_it_to_run() {
    let (herdr, ran) = exporting(7, true);
    let vars = [("A", r#"{"p":"/it's/a dir/*"}"#), ("B", r"\'$HOME `x`"), ("C", "")];
    herdr.export("w1:p2", &vars.map(|(n, v)| (n.to_string(), v.to_string()))).unwrap();
    let ran = ran.lock().unwrap().clone();
    let commands: Vec<&[String]> = ran.iter().map(|(args, _)| &args[..4]).collect();
    assert_eq!(
        commands,
        [
            &argv(&["herdr", "pane", "process-info", "--pane"])[..],
            &argv(&["herdr", "pane", "run", "w1:p2"])[..],
            &argv(&["herdr", "pane", "wait-output", "w1:p2"])[..],
        ]
    );
    // The shell, given the typed line, sets each variable and prints the line the wait matches, which the typed
    // line, echoed on the screen, does not match.
    let typed = &ran[1].0[4];
    let line = format!("{typed}; printf '<%s>' \"$A\" \"$B\" \"$C\"");
    let out = std::process::Command::new("sh").args(["-c", &line]).output().unwrap();
    let printed = String::from_utf8(out.stdout).unwrap();
    let (marker, values) = printed.split_once('\n').unwrap();
    assert_eq!(values, r#"<{"p":"/it's/a dir/*"}><\'$HOME `x`><>"#);
    let wait = &ran[2].0;
    let pattern = &wait[wait.iter().position(|a| a == "--regex").unwrap() + 1];
    // The pattern is that whole line alone, and nothing in it is a regex's but `.`-free text and the anchors.
    assert_eq!(*pattern, format!("(?m)^{marker}$"));
    assert!(marker.chars().all(|c| c.is_ascii_alphanumeric() || " :".contains(c)), "{marker:?}");
    assert!(!typed.lines().any(|line| line == marker), "{typed:?}");
}

#[test]
fn export_types_nothing_into_a_pane_whose_shell_is_not_at_its_prompt() {
    let (herdr, ran) = exporting(9, true);
    let e = herdr.export("w1:p2", &[("A".to_string(), "a".to_string())]).unwrap_err();
    assert_eq!(e.to_string(), "cannot type into pane w1:p2: its shell is not at its prompt");
    let ran = ran.lock().unwrap();
    assert!(ran.len() > 1, "{ran:?}");
    assert!(ran.iter().all(|(args, _)| args[1..3] == argv(&["pane", "process-info"])), "{ran:?}");
}

#[test]
fn export_waits_for_a_new_panes_shell_to_reach_its_prompt() {
    let (herdr, ran) = exporting_after(&[11, 12], 7, true);
    herdr.export("w1:p2", &[("A".to_string(), "a".to_string())]).unwrap();
    let ran = ran.lock().unwrap();
    let commands: Vec<String> = ran.iter().map(|(args, _)| args[1..3].join(" ")).collect();
    assert_eq!(
        commands,
        ["pane process-info"; 3].into_iter().chain(["pane run", "pane wait-output"]).collect::<Vec<_>>()
    );
}

#[test]
fn export_refuses_an_answer_without_the_shells_pid() {
    let herdr = ProcessHerdr::with_runner(None, |_, _| Ok((0, result(r#"{"process_info": {}}"#).into_bytes(), vec![])));
    let e = herdr.export("w1:p2", &[("A".to_string(), "a".to_string())]).unwrap_err();
    assert_eq!(e.code(), Some("bad_response"));
}

#[test]
fn export_fails_when_the_shell_does_not_run_the_line() {
    let (herdr, _) = exporting(7, false);
    let vars = [("A".to_string(), "a".to_string()), ("B".to_string(), "b".to_string())];
    let e = herdr.export("w1:p2", &vars).unwrap_err();
    assert_eq!(e.to_string(), "the shell in pane w1:p2 did not run the export of A, B typed into it");
}

#[test]
fn export_refuses_a_control_character_without_asking_herdr() {
    let (herdr, ran) = exporting(7, true);
    for value in ["a\u{15}b", "a\u{7f}b", "a\nb"] {
        let e = herdr.export("w1:p2", &[("A".to_string(), "ok".to_string()), ("B".to_string(), value.to_string())]);
        let message = e.unwrap_err().to_string();
        assert_eq!(message, "cannot type B into pane w1:p2: its value has a control character", "{value:?}");
    }
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn start_agent_blocked_at_startup() {
    let (herdr, _) = answering(None, 1, "", &error("agent_not_ready", "blocked during startup"));
    assert_eq!(herdr.start_agent("spec-x", "w1:p1", "claude", &[]), Ok(false));
    let (herdr, _) = answering(None, 1, "", &error("pane_not_found", "no pane"));
    assert_eq!(herdr.start_agent("spec-x", "w1:p1", "claude", &[]).unwrap_err().code(), Some("pane_not_found"));
}

#[test]
fn wait_passes_each_until() {
    let (herdr, ran) = answering(None, 0, &result(r#"{"agent": {"agent_status": "idle"}}"#), "");
    assert_eq!(herdr.wait("x", Some(1000), &["working", "idle"]), Ok("idle".to_string()));
    let (args, limit) = last(&ran);
    let expected = ["herdr", "agent", "wait", "x", "--timeout", "1000", "--until", "working", "--until", "idle"];
    assert_eq!(args, argv(&expected));
    assert_eq!(limit, Some(Duration::from_secs(61)));
    // A time that is not whole seconds bounds the process as precisely.
    herdr.wait("x", Some(1500), &[]).unwrap();
    assert_eq!(last(&ran).1, Some(Duration::from_millis(61_500)));
}

#[test]
fn unbounded_wait_has_no_process_limit() {
    let (herdr, ran) = answering(None, 0, &result(r#"{"agent": {"agent_status": "idle"}}"#), "");
    herdr.wait("x", None, &["idle"]).unwrap();
    let (args, limit) = last(&ran);
    assert!(!args.contains(&"--timeout".to_string()));
    assert_eq!(limit, None);
}

#[test]
fn ssh_target_by_label() {
    let profiles = r#"[{"id": "5d45", "label": "remote", "target": "remote-host", "enabled": true}]"#;
    let (herdr, ran) = answering(Some("remote"), 0, profiles, "");
    assert_eq!(herdr.ssh_target(), Ok("remote-host".to_string()));
    // Machine management is local; forwarding it would be rejected by herdr.
    assert_eq!(last(&ran), (argv(&["herdr", "machine", "list", "--json"]), Some(Duration::from_secs(120))));
    let (herdr, _) = answering(Some("5d45"), 0, profiles, "");
    assert_eq!(herdr.ssh_target(), Ok("remote-host".to_string()));
}

#[test]
fn ssh_target_unknown_machine() {
    let (herdr, _) = answering(Some("nope"), 0, "[]", "");
    assert_eq!(herdr.ssh_target().unwrap_err().to_string(), "no saved herdr machine named nope");
    let (herdr, _) = answering(Some("nope"), 0, r#"[{"label": 5, "id": "x"}]"#, "");
    assert_eq!(herdr.ssh_target().unwrap_err().code(), None);
}

#[test]
fn ssh_target_without_a_machine_asks_nothing() {
    let (herdr, ran) = answering(None, 0, "[]", "");
    assert_eq!(herdr.ssh_target().unwrap_err().to_string(), "no herdr machine chosen, so none to reach");
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn ssh_target_of_a_disabled_or_unreadable_machine() {
    let (herdr, _) = answering(Some("box"), 0, r#"[{"label": "box", "target": "t", "enabled": false}]"#, "");
    assert_eq!(herdr.ssh_target().unwrap_err().to_string(), "herdr machine box is disabled");
    for printed in ["{}", "nonsense", r#"["box"]"#, r#"[{"label": "box", "enabled": true}]"#] {
        let (herdr, _) = answering(Some("box"), 0, printed, "");
        let e = herdr.ssh_target().unwrap_err();
        assert_eq!(e.code(), Some("bad_response"), "{printed}");
        assert!(e.to_string().starts_with("herdr bad_response: machine list: "), "{e}");
    }
}

#[test]
fn missing_binary() {
    let herdr = ProcessHerdr::with_runner(None, |_, _| Err(ProcessError::Start(std::io::ErrorKind::NotFound.into())));
    let e = herdr.call(&["agent", "list"]).unwrap_err();
    assert_eq!((e.code(), e.to_string()), (None, "herdr is not on PATH".to_string()));
    assert!(matches!(e, HerdrError::Unreached(_)), "{e:?}");
    // And on a real PATH without it.
    let d = TempDir::new();
    let vars = environment(None, &[("PATH", &d.path())]);
    let e = ProcessHerdr::in_environment(None, vars.into_iter(), &Interrupt::new()).focus("x").unwrap_err();
    assert_eq!(e.to_string(), "herdr is not on PATH");
}

#[test]
fn a_herdr_that_cannot_be_run_or_read_names_the_command() {
    let denied = || Err(ProcessError::Start(std::io::ErrorKind::PermissionDenied.into()));
    let herdr = ProcessHerdr::with_runner(None, move |_, _| denied());
    assert!(herdr.focus("x").unwrap_err().to_string().starts_with("herdr agent focus x: "));
    // A prompt's text stays out of the error.
    let e = herdr.prompt("spec-x", "a long prompt").unwrap_err().to_string();
    assert!(e.starts_with("herdr agent prompt spec-x: ") && !e.contains("long"), "{e}");
    assert!(matches!(herdr.focus("x").unwrap_err(), HerdrError::Unreached(_)));
    let herdr = ProcessHerdr::with_runner(None, |_, _| Err(ProcessError::Io(std::io::ErrorKind::BrokenPipe.into())));
    assert!(matches!(herdr.focus("x").unwrap_err(), HerdrError::Unreached(_)));
    // herdr ran and printed: reached, though what it printed cannot be read.
    let herdr = ProcessHerdr::with_runner(None, |_, _| Ok((0, b"\xff".to_vec(), vec![])));
    let e = herdr.focus("x").unwrap_err();
    assert!(e.to_string().starts_with("herdr agent focus x: printed what is not UTF-8"), "{e}");
    assert!(matches!(e, HerdrError::Failed(_)), "{e:?}");
    // A text herdr would take for its own option is refused without running herdr.
    let e = herdr.prompt("spec-x", "--help").unwrap_err();
    assert!(matches!(e, HerdrError::Failed(_)), "{e:?}");
}

#[test]
fn an_answer_that_is_no_result_is_a_bad_response() {
    for (printed, why) in [
        ("not json", "agent focus: "),
        (r#"{"id": "cli:x"}"#, "agent focus: \"result\""),
        ("[1]", "agent focus: the answer is not an object: [1]"),
    ] {
        let (herdr, _) = answering(None, 0, printed, "");
        let e = herdr.focus("x").unwrap_err();
        assert_eq!(e.code(), Some("bad_response"));
        assert!(e.to_string().starts_with(&format!("herdr bad_response: {why}")), "{e}");
    }
    // A result without what the command gives.
    let (herdr, _) = answering(None, 0, &result("{}"), "");
    let e = herdr.agent("x").unwrap_err();
    assert_eq!(e.to_string(), "herdr bad_response: agent get: no agent.agent_status in the answer");
    assert_eq!(herdr.wait("x", None, &[]).unwrap_err().code(), Some("bad_response"));
    assert_eq!(herdr.split("p", Direction::Down, "/proj").unwrap_err().code(), Some("bad_response"));
    let e = herdr.create_workspace("/proj", "l").unwrap_err();
    assert_eq!(e.to_string(), "herdr bad_response: workspace create: no workspace.workspace_id in the answer");
}

#[test]
fn a_command_that_does_not_return_is_a_timeout() {
    let d = TempDir::new();
    tool(&d.path(), "herdr", "#!/bin/sh\nsleep 5\n");
    let list = |machine: Option<&str>| {
        let herdr =
            ProcessHerdr::in_environment(machine, environment(Some(&d.path()), &[]).into_iter(), &Interrupt::new());
        herdr.call_within(&["agent", "list"], Some(Duration::from_millis(200))).unwrap_err()
    };
    let e = list(None);
    let expected = (Some("timeout"), "herdr timeout: herdr agent list did not return".to_string());
    assert_eq!((e.code(), e.to_string()), expected);
    // The error names the first three words herdr was given, the machine's among them.
    let e = list(Some("box"));
    assert_eq!(e.to_string(), "herdr timeout: herdr --machine box agent did not return");
}

#[test]
fn an_unbounded_wait_runs_the_cli_as_long_as_it_takes() {
    let d = TempDir::new();
    let answer = result(r#"{"agent": {"agent_status": "done"}}"#);
    tool(&d.path(), "herdr", &format!("#!/bin/sh\nsleep 0.2\necho '{answer}'\n"));
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &Interrupt::new());
    assert_eq!(herdr.wait("x", None, &["done"]), Ok("done".to_string()));
}

#[test]
fn the_ctrl_c_ends_an_unbounded_wait() {
    let d = TempDir::new();
    let (pid, interrupt) = (d.join("pid"), Interrupt::new());
    tool(&d.path(), "herdr", &format!("#!/bin/sh\necho $$ > '{pid}'\nexec sleep 600\n"));
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &interrupt);
    let raising = raise_once_written(&pid, &interrupt);
    let e = herdr.wait("x", None, &["done"]).unwrap_err();
    raising.join().unwrap();
    assert_eq!((e.code(), e.to_string()), (None, "herdr agent wait x: interrupted".to_string()));
    assert!(ended(&pid), "herdr agent wait outlived the Ctrl-C");
}

#[test]
fn a_prompt_herdr_delivered_before_the_ctrl_c_fails() {
    // herdr carries out the prompt and exits 0 at the SIGINT: the engine must not go on to record it as sent, as a
    // Ctrl-C during herdr's prompt records nothing (FakeHerdrState::interrupt plays the same).
    let d = TempDir::new();
    let (delivered, interrupt) = (d.join("delivered"), Interrupt::new());
    // Never told to go on: only the Ctrl-C ends it.
    let script =
        hearing_sigint(&format!("trap 'exit 0' INT\necho \"$4\" > '{delivered}'\n{}\n", until_told(&d.join("go"))));
    tool(&d.path(), "herdr", &script);
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &interrupt);
    let raising = raise_once_written(&delivered, &interrupt);
    let e = herdr.prompt("build-x", "write report-1.md").unwrap_err();
    raising.join().unwrap();
    assert_eq!(e.to_string(), "herdr agent prompt build-x: interrupted");
    assert_eq!(std::fs::read_to_string(&delivered).unwrap(), "write report-1.md\n");
}

#[test]
fn the_other_commands_and_their_answers() {
    let answer =
        r#"{"workspace": {"workspace_id": "w1"}, "root_pane": {"pane_id": "w1:p1"}, "pane": {"pane_id": "w1:p2"}}"#;
    let (herdr, ran) = answering(Some("box"), 0, &result(answer), "");
    let with = |words: &[&str]| argv(&[&["herdr", "--machine", "box"][..], words].concat());
    assert_eq!(herdr.create_workspace("/proj", "a1b2c3 task"), Ok(("w1".to_string(), "w1:p1".to_string())));
    assert_eq!(last(&ran).0, with(&["workspace", "create", "--cwd", "/proj", "--label", "a1b2c3 task", "--no-focus"]));
    assert_eq!(herdr.split("w1:p1", Direction::Right, "/proj"), Ok("w1:p2".to_string()));
    assert_eq!(last(&ran).0, with(&["pane", "split", "w1:p1", "--direction", "right", "--cwd", "/proj", "--no-focus"]));
    herdr.split("w1:p2", Direction::Down, "/wt").unwrap();
    assert_eq!(last(&ran).0[7], "down");
    herdr.rename_pane("w1:p2", "Builder").unwrap();
    assert_eq!(last(&ran).0, with(&["pane", "rename", "w1:p2", "Builder"]));
    herdr.close_pane("w1:p2").unwrap();
    assert_eq!(last(&ran).0, with(&["pane", "close", "w1:p2"]));
    herdr.close_workspace("w1", None).unwrap();
    assert_eq!(last(&ran).0, with(&["workspace", "close", "w1"]));
    herdr.notify("Run finished: APPROVE", "the task").unwrap();
    let expected = ["notification", "show", "Run finished: APPROVE", "--body", "the task", "--sound", "request"];
    assert_eq!(last(&ran).0, with(&expected));
    assert!(format!("{herdr:?}").contains("box"));
}

#[test]
fn the_console_reads_the_agent_s_text_and_types_into_it() {
    let (herdr, ran) = answering(Some("box"), 0, "line 1\nline 2\n", "");
    let with = |words: &[&str]| argv(&[&["herdr", "--machine", "box"][..], words].concat());
    assert_eq!(AgentConsole::read(&herdr, &address("build-x"), 200), Ok("line 1\nline 2\n".to_string()));
    let read = with(&["agent", "read", "build-x", "--source", "recent", "--lines", "200"]);
    assert_eq!(last(&ran), (read, Some(Duration::from_secs(CALL_LIMIT_SECONDS))));
    let (herdr, ran) = answering(Some("box"), 0, &result("{}"), "");
    herdr.submit(&address("build-x"), "yes, per client").unwrap();
    assert_eq!(last(&ran).0, with(&["agent", "prompt", "build-x", "yes, per client"]));
    herdr.send_keys(&address("build-x"), &["esc", "ctrl+c"]).unwrap();
    assert_eq!(last(&ran).0, with(&["agent", "send-keys", "build-x", "esc", "ctrl+c"]));
}

#[test]
fn the_console_refuses_what_herdr_would_take_for_its_own_option() {
    let (herdr, ran) = answering(None, 0, &result("{}"), "");
    // herdr takes --session, --remote and --handoff out of its whole argv, and has no -- to stop it.
    let refused = herdr.submit(&address("build-x"), "--session").unwrap_err();
    assert!(refused.to_string().contains("a prompt cannot start with --"), "{refused}");
    let refused = herdr.send_keys(&address("build-x"), &["esc", "--remote=box"]).unwrap_err();
    assert!(refused.to_string().contains("a key cannot start with --"), "{refused}");
    assert_eq!(herdr.prompt("spec-x", "--help").unwrap_err().code(), None);
    assert!(ran.lock().unwrap().is_empty(), "herdr was asked");
    // What herdr takes as it is still goes to it, positionally.
    herdr.submit(&address("build-x"), "- one\n- two").unwrap();
    assert_eq!(last(&ran).0, argv(&["herdr", "agent", "prompt", "build-x", "- one\n- two"]));
    herdr.prompt("spec-x", "---\ntitle: x\n---").unwrap();
    assert_eq!(last(&ran).0, argv(&["herdr", "agent", "prompt", "spec-x", "---\ntitle: x\n---"]));
    herdr.send_keys(&address("build-x"), &["-", "--"]).unwrap();
    assert_eq!(last(&ran).0, argv(&["herdr", "agent", "send-keys", "build-x", "-", "--"]));
}

#[test]
fn the_console_names_herdr_s_errors() {
    let (herdr, _) = answering(None, 1, "", &error("agent_not_found", "no agent build-x"));
    assert_eq!(AgentConsole::read(&herdr, &address("build-x"), 10).unwrap_err().code(), Some("agent_not_found"));
    let (herdr, _) = answering(None, 1, "", &error("agent_blocked", "the agent is blocked"));
    assert_eq!(herdr.submit(&address("build-x"), "go").unwrap_err().code(), Some("agent_blocked"));
}

/// The HERDR_ variables, sorted, as NAME=value, of the environment in which each of a console's commands to agent runs
/// herdr, the console being a ProcessHerdr forwarding to machine in an environment of set's HERDR_ variables; every
/// command must run herdr in the same one.
fn herdr_variables_of_console_commands(
    machine: Option<&str>,
    set: &[(&str, &str)],
    agent: &AgentAddress,
) -> Vec<String> {
    herdr_variables_of_commands(machine, set, 3, &|herdr| {
        AgentConsole::read(herdr, agent, 5).unwrap();
        herdr.submit(agent, "go").unwrap();
        herdr.send_keys(agent, &["enter"]).unwrap();
    })
}

/// The HERDR_ variables, sorted, as NAME=value, of the environment in which each herdr command commands runs on a
/// ProcessHerdr forwarding to machine in an environment of set's HERDR_ variables; commands must run herdr exactly n
/// times, every time in the same environment.
fn herdr_variables_of_commands(
    machine: Option<&str>,
    set: &[(&str, &str)],
    n: usize,
    commands: &dyn Fn(&ProcessHerdr),
) -> Vec<String> {
    let d = TempDir::new();
    let env = d.join("env");
    let record = format!("env | grep '^HERDR_' | sort | tr '\\n' ' ' >> '{env}'; echo >> '{env}'");
    let script = format!("#!/bin/sh\n{record}\necho '{{\"result\": {{}}}}'\n");
    tool(&d.path(), "herdr", &script);
    // Only set's: the test may run in a herdr pane, which has its own.
    let mut vars = environment(Some(&d.path()), &[]);
    vars.retain(|(k, _)| !k.to_string_lossy().starts_with("HERDR_"));
    vars.extend(set.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
    let herdr = ProcessHerdr::in_environment(machine, vars.into_iter(), &Interrupt::new());
    commands(&herdr);
    let text = std::fs::read_to_string(env).unwrap();
    let ran: Vec<&str> = text.lines().collect();
    assert_eq!(ran.len(), n, "{text}");
    assert!(ran.iter().all(|c| *c == ran[0]), "{text}");
    ran[0].split_whitespace().map(String::from).collect()
}

#[test]
fn the_console_reaches_an_agent_in_the_server_its_run_saved() {
    let saved: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap();
    let agent = AgentAddress { name: "build-x".to_string(), server: Some(saved) };
    // serve in another server's pane: its socket path is removed, and the run's session set.
    let pane = [("HERDR_SOCKET_PATH", "/other/herdr.sock"), ("HERDR_SESSION", "other")];
    assert_eq!(herdr_variables_of_console_commands(None, &pane, &agent), ["HERDR_SESSION=work"]);
    // A run that reached the default session is reached there from inside a named one.
    let default = AgentAddress { name: "build-x".to_string(), server: HerdrServer::of_environment(&[]) };
    assert!(herdr_variables_of_console_commands(None, &pane, &default).is_empty());
    // A run saved before runs saved their server is reached in serve's own.
    let unsaved = address("build-x");
    let own = ["HERDR_SESSION=other", "HERDR_SOCKET_PATH=/other/herdr.sock"];
    assert_eq!(herdr_variables_of_console_commands(None, &pane, &unsaved), own);
    // Forwarded to a machine, whose herdr serves the agent, the environment stays serve's.
    assert_eq!(herdr_variables_of_console_commands(Some("box"), &pane, &agent), own);
}

#[test]
fn a_run_s_workspace_is_reached_in_the_server_its_run_saved() {
    let saved: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap();
    let pane = [("HERDR_SOCKET_PATH", "/other/herdr.sock"), ("HERDR_SESSION", "other")];
    let variables = |machine: Option<&str>, server: Option<&HerdrServer>| {
        herdr_variables_of_commands(machine, &pane, 2, &|herdr| {
            herdr.workspace_exists("w1", server).unwrap();
            herdr.close_workspace("w1", server).unwrap();
        })
    };
    assert_eq!(variables(None, Some(&saved)), ["HERDR_SESSION=work"]);
    let own = ["HERDR_SESSION=other", "HERDR_SOCKET_PATH=/other/herdr.sock"];
    assert_eq!(variables(None, None), own);
    // Forwarded to a machine, whose herdr picks its own server.
    assert_eq!(variables(Some("box"), Some(&saved)), own);
}

#[test]
fn the_server_herdr_reaches_is_its_environment_s() {
    let vars = |set: &[(&str, &str)]| -> Vec<(OsString, OsString)> {
        set.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
    };
    let server = |machine: Option<&str>, set: &[(&str, &str)]| {
        ProcessHerdr::in_environment(machine, vars(set).into_iter(), &Interrupt::new()).server()
    };
    let pane = [("HERDR_SOCKET_PATH", "/s/herdr.sock"), ("HERDR_ENV", "1"), ("HERDR_SESSION", "work")];
    let json = |s: HerdrServer| serde_json::to_string(&s).unwrap();
    let saved = r#"{"HERDR_SOCKET_PATH":"/s/herdr.sock","HERDR_SESSION":"work"}"#;
    assert_eq!(server(None, &pane).map(json).as_deref(), Some(saved));
    let saved = r#"{"HERDR_SOCKET_PATH":null,"HERDR_SESSION":null}"#;
    assert_eq!(server(None, &[("PATH", "/bin")]).map(json).as_deref(), Some(saved));
    // Forwarded to a machine, no server of this machine is reached.
    assert_eq!(server(Some("box"), &pane), None);
    // Nor one state.json could name.
    use std::os::unix::ffi::OsStringExt;
    let odd = vec![(OsString::from("HERDR_SESSION"), OsString::from_vec(b"w\xff".to_vec()))];
    assert_eq!(HerdrServer::of_environment(&odd), None);
}

#[test]
fn the_workspace_herdr_s_client_runs_in_is_its_pane_s() {
    let own = |machine: Option<&str>, set: &[(&str, &str)]| {
        let vars: Vec<_> = set.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect();
        let herdr = ProcessHerdr::in_environment(machine, vars.into_iter(), &Interrupt::new());
        (herdr.own_workspace(), herdr.own_pane())
    };
    let pane = [("HERDR_ENV", "1"), ("HERDR_WORKSPACE_ID", "w2F"), ("HERDR_PANE_ID", "w2F:p3")];
    assert_eq!(own(None, &pane), (Some("w2F".to_string()), Some("w2F:p3".to_string())));
    assert_eq!(own(None, &[("PATH", "/bin")]), (None, None));
    // The pane is this machine's, the run's workspaces the herdr machine's.
    assert_eq!(own(Some("box"), &pane), (None, None));
}

#[test]
fn one_herdr_server_named_two_ways_is_reached_by_either() {
    // A herdr that resolves the socket as herdr 0.9.1 does: HERDR_SOCKET_PATH, else the session's, else the default.
    let d = TempDir::new();
    let script = r#"#!/bin/sh
if [ -n "${HERDR_SOCKET_PATH+x}" ]; then s=$HERDR_SOCKET_PATH
elif [ -n "${HERDR_SESSION+x}" ]; then s=/h/sessions/$HERDR_SESSION/herdr.sock
else s=/h/herdr.sock; fi
echo 'status: not running'; echo "socket: $s"
"#;
    tool(&d.path(), "herdr", script);
    let herdr = |machine: Option<&str>, set: &[(&str, &str)]| {
        let mut vars = environment(Some(&d.path()), &[]);
        vars.retain(|(k, _)| !k.to_string_lossy().starts_with("HERDR_"));
        vars.extend(set.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
        ProcessHerdr::in_environment(machine, vars.into_iter(), &Interrupt::new())
    };
    let default = HerdrServer::of_environment(&[]).unwrap();
    let work: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "work"}"#).unwrap();
    // A pane of the default server names it by its socket.
    let pane = herdr(None, &[("HERDR_SOCKET_PATH", "/h/herdr.sock")]);
    assert!(pane.reaches(&default).unwrap());
    assert!(!pane.reaches(&work).unwrap());
    assert!(herdr(None, &[("HERDR_SESSION", "work")]).reaches(&work).unwrap());
    // Forwarded to a machine, whose herdr picks its own server, any is reached, without asking herdr.
    let (forwarded, ran) = answering(Some("box"), 1, "", "");
    assert!(forwarded.reaches(&work).unwrap());
    assert!(ran.lock().unwrap().is_empty());
    // Named as the environment names it, without asking herdr.
    let (plain, ran) = answering(None, 1, "", "");
    assert!(plain.reaches(&default).unwrap());
    assert!(ran.lock().unwrap().is_empty());
    // An answer without its socket line.
    let (odd, _) = answering(None, 0, "status: running\n", "");
    assert_eq!(odd.reaches(&work).unwrap_err().code(), Some("bad_response"));
}

// -- Lookups ---------------------------------------------------------------------------------------------------------

#[test]
fn agent_record() {
    let record = r#"{"agent": {"agent": "claude", "agent_status": "idle", "agent_session": {"value": "abc"}}}"#;
    let (herdr, _) = answering(None, 0, &result(record), "");
    let expected = Agent { status: "idle".to_string(), session: Some("abc".to_string()) };
    assert_eq!(herdr.agent("spec-x"), Ok(Some(expected)));
    // No session yet, an empty one, or one herdr reports as no string.
    for record in [
        r#"{"agent": {"agent_status": "working"}}"#,
        r#"{"agent": {"agent_status": "working", "agent_session": null}}"#,
        r#"{"agent": {"agent_status": "working", "agent_session": {"value": ""}}}"#,
        r#"{"agent": {"agent_status": "working", "agent_session": {"value": 5}}}"#,
    ] {
        let (herdr, _) = answering(None, 0, &result(record), "");
        assert_eq!(herdr.agent("x").unwrap().unwrap().session, None, "{record}");
    }
}

#[test]
fn an_agent_that_has_just_quit_is_none() {
    // herdr 0.9.1's records of a claude whose folder-trust question was refused, and of a codex that failed to start.
    for quit in
        [r#"{"agent": {"agent_status": "idle", "launch_pending": true}}"#, r#"{"agent": {"agent_status": "idle"}}"#]
    {
        let (mut herdr, ran) = answering(None, 0, &result(quit), "");
        herdr.shell_ready = Poll { limit: Duration::from_millis(50), every: Duration::from_millis(20) };
        assert_eq!(herdr.agent("build-x"), Ok(None), "{quit}");
        assert!(ran.lock().unwrap().len() > 1, "herdr is given time to free the name");
    }
    // One still starting, whose harness herdr has yet to find, and those it has found.
    for record in [
        r#"{"agent": {"agent_status": "unknown", "launch_pending": true}}"#,
        r#"{"agent": {"agent": "claude", "agent_status": "idle", "launch_pending": true}}"#,
        r#"{"agent": {"agent": "claude", "agent_status": "idle"}}"#,
    ] {
        let (herdr, _) = answering(None, 0, &result(record), "");
        assert!(herdr.agent("build-x").unwrap().is_some(), "{record}");
    }
}

#[test]
fn workspace_and_pane_exist() {
    let (herdr, ran) = answering(None, 0, &result("{}"), "");
    assert_eq!(herdr.workspace_exists("wA", None), Ok(true));
    assert_eq!(last(&ran).0, argv(&["herdr", "workspace", "get", "wA"]));
    assert_eq!(herdr.pane_exists("wA:p1"), Ok(true));
    assert_eq!(last(&ran).0, argv(&["herdr", "pane", "get", "wA:p1"]));
}

#[test]
fn workspace_and_pane_gone() {
    let (herdr, _) = answering(None, 1, "", &error("workspace_not_found", "x"));
    assert_eq!(herdr.workspace_exists("wA", None), Ok(false));
    let (herdr, _) = answering(None, 1, "", &error("pane_not_found", "x"));
    assert_eq!(herdr.pane_exists("wA:p1"), Ok(false));
    assert_eq!(herdr.close_pane("wA:p1"), Ok(()));
}

#[test]
fn a_server_that_is_not_running_holds_no_workspace() {
    let saved: HerdrServer = serde_json::from_str(r#"{"HERDR_SESSION": "octoflow"}"#).unwrap();
    let (herdr, _) = answering(None, 1, "", &error("server_not_running", "no herdr server is running at /s.sock"));
    assert_eq!(herdr.workspace_exists("wA", Some(&saved)), Ok(false));
}

#[test]
fn other_errors_raise() {
    let (herdr, _) = answering(None, 1, "", &error("server_unavailable", "x"));
    assert_eq!(herdr.pane_exists("wA:p1").unwrap_err().code(), Some("server_unavailable"));
    assert_eq!(herdr.workspace_exists("wA", None).unwrap_err().code(), Some("server_unavailable"));
    assert_eq!(herdr.agent("x").unwrap_err().code(), Some("server_unavailable"));
}

// -- The child environment -------------------------------------------------------------------------------------------

#[test]
fn herdr_gets_no_pathspec_switches() {
    let d = TempDir::new();
    let env = d.join("env");
    tool(&d.path(), "herdr", &format!("#!/bin/sh\nenv > '{env}'\necho '{{\"result\": {{}}}}'\n"));
    let vars = environment(Some(&d.path()), &with_git_variables());
    ProcessHerdr::in_environment(None, vars.into_iter(), &Interrupt::new()).focus("x").unwrap();
    assert_scrubbed(&std::fs::read_to_string(env).unwrap());
}

// -- What the e2e scenarios recorded ---------------------------------------------------------------------------------

/// Give herdr the method call that makes the recorded command args (without --machine); None for a command that is
/// not one of ProcessHerdr's (the doctor's --version and integration status). Its answer is not looked at.
fn replay(herdr: &ProcessHerdr, args: &[String]) -> Option<()> {
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let after = |flag: &str| a.iter().position(|w| *w == flag).map(|i| a[i + 1]);
    match a[..] {
        ["workspace", "create", ..] => drop(herdr.create_workspace(after("--cwd")?, after("--label")?)),
        ["pane", "split", pane, ..] => {
            let direction = if after("--direction")? == "right" { Direction::Right } else { Direction::Down };
            drop(herdr.split(pane, direction, after("--cwd")?));
        }
        ["pane", "rename", pane, label] => drop(herdr.rename_pane(pane, label)),
        ["agent", "start", name, ..] => {
            let rest = a.iter().position(|w| *w == "--").map_or(vec![], |i| args[i + 1..].to_vec());
            drop(herdr.start_agent(name, after("--pane")?, after("--kind")?, &rest));
        }
        ["agent", "prompt", name, text] => drop(herdr.prompt(name, text)),
        ["agent", "wait", name, ..] => {
            let until: Vec<&str> =
                a.iter().enumerate().filter(|(_, w)| **w == "--until").map(|(i, _)| a[i + 1]).collect();
            drop(herdr.wait(name, after("--timeout").map(|t| t.parse().unwrap()), &until));
        }
        ["agent", "get", name] => drop(herdr.agent(name)),
        ["pane", "get", pane] => drop(herdr.pane_exists(pane)),
        ["workspace", "get", workspace] => drop(herdr.workspace_exists(workspace, None)),
        ["agent", "focus", name] => drop(herdr.focus(name)),
        ["workspace", "close", workspace] => drop(herdr.close_workspace(workspace, None)),
        ["notification", "show", title, ..] => drop(herdr.notify(title, after("--body")?)),
        ["machine", "list", "--json"] => drop(herdr.ssh_target()),
        _ => return None,
    }
    Some(())
}

#[test]
fn every_recorded_herdr_command_is_the_one_processherdr_gives() {
    let mut replayed = 0;
    for (scenario, recording) in recordings() {
        for events in recording.get("events").and_then(Value::as_object).unwrap().values() {
            for event in events.as_array().unwrap() {
                let Some(args) = event.get("herdr").and_then(Value::as_array) else { continue };
                let args: Vec<String> = args.iter().map(|a| a.as_str().unwrap().to_string()).collect();
                let (machine, command) = match &args[..] {
                    [flag, machine, rest @ ..] if flag == "--machine" => (Some(machine.as_str()), rest.to_vec()),
                    // Never forwarded, and asked only by a herdr with a machine (ProcessHerdr::ssh_target).
                    [machine, list, ..] if machine == "machine" && list == "list" => (Some("box"), args.clone()),
                    _ => (None, args.clone()),
                };
                let (herdr, ran) = answering(machine, 0, &result("{}"), "");
                if replay(&herdr, &command).is_none() {
                    continue;
                }
                let first = ran.lock().unwrap().first().cloned().unwrap().0;
                assert_eq!(first[1..], args[..], "{scenario}");
                replayed += 1;
            }
        }
    }
    assert!(replayed > 900, "{replayed} commands replayed");
}

#[test]
fn every_recorded_agent_starts_with_the_launch_arguments_of_its_run() {
    let mut starts = 0;
    for (scenario, recording) in recordings() {
        // The run's state as last saved before each command, across the scenario's invocations in order.
        let mut state: Option<RunState> = None;
        let events = recording.get("events").and_then(Value::as_object).unwrap();
        let mut invocations: Vec<(u32, &Value)> = events.iter().map(|(n, e)| (n.parse().unwrap(), e)).collect();
        invocations.sort_by_key(|(n, _)| *n);
        for event in invocations.iter().flat_map(|(_, e)| e.as_array().unwrap()) {
            if let Some(saved) = event.get("state").and_then(|s| s.get("saved")).and_then(Value::as_object) {
                state = Some(recorded_state(saved));
                continue;
            }
            let Some(args) = event.get("herdr").and_then(Value::as_array) else { continue };
            let args: Vec<&str> = args.iter().map(|a| a.as_str().unwrap()).collect();
            let args = if args[0] == "--machine" { &args[2..] } else { &args[..] };
            let ["agent", "start", name, "--kind", kind, "--pane", _, "--timeout", _, rest @ ..] = args else {
                continue;
            };
            let s = state.as_ref().unwrap_or_else(|| panic!("{scenario}: {name} starts before the run is saved"));
            let role = name.split('-').next().unwrap();
            let given: Vec<String> = rest.iter().skip(1).map(|a| a.to_string()).collect();
            // The session it resumes, when it does, is its role's agent's as last saved.
            let session = resumed_session(kind, &given);
            if let Some(session) = &session {
                assert_eq!(s.agents.get(role).and_then(|a| a.session.as_ref()), Some(session), "{scenario} {name}");
            }
            let extra_dir = s.worktree.is_some().then(|| s.dir());
            let expected = harness(kind).unwrap().launch(
                s.permission_mode.as_deref(),
                s.models.get(role).map(String::as_str),
                session.as_deref(),
                extra_dir.as_deref(),
            );
            assert_eq!(given, expected.args, "{scenario} {name}");
            starts += 1;
        }
    }
    assert!(starts > 100, "{starts} starts checked");
}

// -- FakeHerdr -------------------------------------------------------------------------------------------------------

/// A turn that writes text to the path path_of gives for the run, then shows status.
fn writes(path_of: fn(&RunState) -> String, text: &'static str, status: &'static str) -> Turn {
    Box::new(move |_, run, host| {
        host.write(&path_of(run), text, false).unwrap();
        status.to_string()
    })
}

#[test]
fn fakeherdr_plays_each_role_s_scripted_turns() {
    let host = Rc::new(FakeHost::new(Some(BASE_COMMIT), "main"));
    let run = RunState::new("20260929-120000-a1b2c3", "add a rate limiter", "/proj");
    let spec: Turn = writes(|s| s.spec_path(), "# Spec", "done");
    let prompts = Rc::new(std::cell::RefCell::new(vec![]));
    let seen = prompts.clone();
    let build: Turn = Box::new(move |prompt, _, _| {
        seen.borrow_mut().push(prompt.to_string());
        "idle".to_string()
    });
    let herdr = FakeHerdr::new(host.clone(), run.clone(), vec![("spec", vec![spec]), ("build", vec![build])]);

    let (workspace, root) = herdr.create_workspace("/proj", "a1b2c3 task").unwrap();
    assert_eq!((workspace.as_str(), root.as_str()), ("w1", "w1:p1"));
    assert!(herdr.workspace_exists("w1", None).unwrap() && herdr.pane_exists("w1:p1").unwrap());
    let pane = herdr.split(&root, Direction::Right, "/proj").unwrap();
    assert_eq!(pane, "w1:p2");
    herdr.rename_pane(&pane, "Builder").unwrap();

    assert_eq!(herdr.start_agent("spec-a1b2c3", &root, "claude", &[]), Ok(true));
    assert_eq!(herdr.agent("spec-a1b2c3").map(|a| a.map(|a| a.status)), Ok(Some("idle".to_string())));
    herdr.prompt("spec-a1b2c3", "You are the Spec Collector").unwrap();
    assert_eq!(host.read(&run.spec_path()).unwrap().as_deref(), Some("# Spec"));
    assert_eq!(herdr.wait("spec-a1b2c3", Some(5000), &["working", "blocked"]), Ok("working".to_string()));
    assert_eq!(herdr.wait("spec-a1b2c3", None, &["done"]), Ok("done".to_string()));
    assert_eq!(herdr.agent("spec-a1b2c3").unwrap().unwrap().status, "done");

    // A role blocked at its start, an agent that drops its prompt, and one resumed into a session it lost.
    herdr.state().blocked_at_start.insert("build".to_string());
    herdr.state().dropped.insert("build".to_string(), 1);
    let resume = argv(&["resume", "s-1", "--sandbox", "workspace-write", "--ask-for-approval", "on-request"]);
    assert_eq!(herdr.start_agent("build-a1b2c3", &pane, "codex", &resume), Ok(false));
    assert_eq!(herdr.agent("build-a1b2c3").unwrap().unwrap().session.as_deref(), Some("s-1"));
    herdr.prompt("build-a1b2c3", "first").unwrap();
    let e = herdr.wait("build-a1b2c3", Some(1000), &["working"]).unwrap_err();
    assert_eq!(e.code(), Some("timeout"));
    herdr.prompt("build-a1b2c3", "second").unwrap();
    assert_eq!(*prompts.borrow(), ["second"]);
    herdr.state().lost_sessions.insert("s-gone".to_string());
    assert_eq!(herdr.start_agent("review-a1b2c3", "w1:p3", "pi", &argv(&["--session", "s-gone"])), Ok(true));
    assert_eq!(herdr.agent("review-a1b2c3").map(|a| a.map(|a| a.status)), Ok(None));
    let e = herdr.wait("review-a1b2c3", Some(1000), &["working"]).unwrap_err();
    assert_eq!(e.code(), Some("agent_not_found"));

    // Once the run's state.json is saved, a turn sees the state as the Workflow saved it.
    let mut saved = run.clone();
    saved.worktree = Some("/proj/.octoflow-ai/worktrees/a1b2c3".to_string());
    host.write(&format!("{}/state.json", run.dir()), &saved.to_text(), false).unwrap();
    let worktree: Turn = Box::new(|_, run, _| run.worktree.clone().unwrap_or_default());
    herdr.state().script.insert("review".to_string(), [worktree].into());
    assert_eq!(herdr.start_agent("review-b", "w1:p4", "claude", &[]), Ok(true));
    herdr.prompt("review-b", "review").unwrap();
    assert_eq!(
        herdr.agent("review-b").map(|a| a.map(|a| a.status)),
        Ok(Some("/proj/.octoflow-ai/worktrees/a1b2c3".to_string()))
    );

    herdr.focus("build-a1b2c3").unwrap();
    herdr.close_workspace("w1", None).unwrap();
    assert!(!herdr.workspace_exists("w1", None).unwrap());
    let s = herdr.state();
    let start = |name: &str, pane: &str, args: Vec<String>| Call::Start { name: name.into(), pane: pane.into(), args };
    let prompt = |name: &str| Call::Prompt { name: name.into() };
    assert_eq!(
        s.calls,
        [
            Call::Workspace { label: "a1b2c3 task".into() },
            Call::Split { pane: "w1:p1".into(), direction: Direction::Right },
            Call::Rename { pane: "w1:p2".into(), label: "Builder".into() },
            start("spec-a1b2c3", "w1:p1", vec![]),
            prompt("spec-a1b2c3"),
            start("build-a1b2c3", "w1:p2", resume),
            prompt("build-a1b2c3"),
            prompt("build-a1b2c3"),
            start("review-a1b2c3", "w1:p3", argv(&["--session", "s-gone"])),
            start("review-b", "w1:p4", vec![]),
            prompt("review-b"),
            Call::Focus { name: "build-a1b2c3".into() },
            Call::Close { workspace: "w1".into() },
        ]
    );
    assert_eq!(s.kinds.iter().map(|(_, k)| k.as_str()).collect::<Vec<_>>(), ["claude", "codex", "pi", "claude"]);
    assert_eq!(s.sessions.get("spec-a1b2c3").map(String::as_str), Some("session-4"));
    assert_eq!(s.waits, [vec!["done".to_string()]]);
    assert_eq!(s.deliveries.len(), 3);
    assert_eq!(s.prompts.len(), 4);
    assert_eq!(s.cwds, [("workspace".to_string(), "/proj".to_string()), ("split".to_string(), "/proj".to_string())]);
    assert_eq!(s.panes, 2);
    assert!(s.script.values().all(|turns| turns.is_empty()));
    assert_eq!(s.run.run_id, run.run_id);
}

/// The line Claude Code logs for a usage limit that resets at 1_791_003_600, trimmed.
const LIMIT_LINE: &str = r#"{"type": "assistant", "timestamp": "2026-10-03T04:00:01.500Z", "error": "rate_limit", "apiError": "usage_limit_reached", "quotaLimits": {"resetsAt": 1791003600}}"#;

/// How a builder of harness kind in session s-1 stands to its usage limit, showing activity, on host.
fn builder_s_limit(host: &FakeHost, kind: &str, activity: Activity) -> LimitStanding {
    let mut run = RunState::new("20260929-120000-a1b2c3", "add a rate limiter", "/proj");
    let mut agent = AgentRecord::new("build-a1b2c3", "w1:p2", kind);
    agent.session = Some("s-1".to_string());
    run.agents.insert("build".to_string(), agent);
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), run.clone(), vec![]);
    crate::agents::Agents::usage_limit(&herdr, &run, host, "build", activity).expect("usage_limit")
}

/// A host whose claude and pi sessions s-1 each logged LIMIT_LINE last.
fn limited_host() -> FakeHost {
    let host = FakeHost::default();
    for kind in ["claude", "pi"] {
        let log = format!("{LIMIT_LINE}\n");
        host.state().session_logs.insert((kind.to_string(), "s-1".to_string()), log);
    }
    host
}

#[test]
fn only_an_idle_claude_agent_s_log_is_read_for_its_usage_limit() {
    let host = limited_host();
    let reached = LimitStanding::Reached(UsageLimit {
        resets_at: Some(1_791_003_600),
        refused_at: 1_791_000_001_500,
        worked: true,
    });

    assert_eq!(builder_s_limit(&host, "claude", Activity::Working), LimitStanding::Unsettled);
    assert_eq!(builder_s_limit(&host, "claude", Activity::Unknown), LimitStanding::Unsettled);
    assert_eq!(builder_s_limit(&host, "claude", Activity::Blocked), LimitStanding::Clear);
    for other in ["codex", "pi", "agy", "opencode"] {
        for activity in [Activity::Idle, Activity::Working] {
            assert_eq!(builder_s_limit(&host, other, activity), LimitStanding::Clear, "{other}");
        }
    }
    assert_eq!(host.state().session_logs_read, []);

    assert_eq!(builder_s_limit(&host, "claude", Activity::Idle), reached);
    assert_eq!(host.state().session_logs_read, [("claude".to_string(), "s-1".to_string())]);
}

#[test]
fn a_codex_session_s_usage_is_unknown_though_its_log_is_there() {
    let host = FakeHost::default();
    host.state().session_logs.insert(("codex".to_string(), "s-1".to_string()), format!("{LIMIT_LINE}\n"));
    let run = RunState::new("20260823-000000-a1b2c3", "t", "/proj");
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), run.clone(), vec![]);

    let usage = crate::agents::Agents::session_usage(&herdr, &run, &host, "codex", "s-1");

    assert_eq!(usage.expect("session_usage"), None);
    assert_eq!(host.state().session_logs_read, []);
}

#[test]
fn a_claude_agent_whose_log_is_missing_or_cannot_be_read_stands_at_no_limit() {
    assert_eq!(builder_s_limit(&FakeHost::default(), "claude", Activity::Idle), LimitStanding::Clear);

    let host = limited_host();
    host.state().session_logs_error = Some("cat: Permission denied".to_string());
    assert_eq!(builder_s_limit(&host, "claude", Activity::Idle), LimitStanding::Clear);
}

#[test]
fn a_resumed_session_is_read_in_each_harness_s_syntax() {
    for (kind, args, session) in [
        ("claude", vec!["--permission-mode", "plan", "--resume", "s"], Some("s")),
        ("codex", vec!["resume", "s", "--sandbox", "workspace-write", "--ask-for-approval", "on-request"], Some("s")),
        ("codex", vec!["--sandbox", "workspace-write", "resume", "s"], None),
        ("agy", vec!["--conversation", "s"], Some("s")),
        ("opencode", vec!["--session", "s"], Some("s")),
        ("pi", vec!["--model", "m"], None),
        ("pi", vec!["--session"], None),
    ] {
        assert_eq!(resumed_session(kind, &argv(&args)).as_deref(), session, "{kind} {args:?}");
    }
}

#[test]
fn errors_and_directions_as_herdr_takes_them() {
    let unreached = HerdrError::Unreached(OrchestratorError::new("herdr is not on PATH"));
    assert_eq!((unreached.code(), unreached.to_string()), (None, "herdr is not on PATH".to_string()));
    assert_eq!(OrchestratorError::from(unreached).0, "herdr is not on PATH");
    assert_eq!((Direction::Right.as_str(), Direction::Down.as_str()), ("right", "down"));
}

// -- pane_shell: the shell herdr's panes start, read by its script in a real sh -------------------------------------

/// pane_shell on this machine, in the environment with set added, HERDR_CONFIG_PATH unset unless set has it.
fn pane_shell_with(set: &[(&str, &str)]) -> Result<String, OrchestratorError> {
    let mut vars = environment(None, set);
    if !set.iter().any(|(name, _)| *name == "HERDR_CONFIG_PATH") {
        vars.retain(|(k, _)| k != "HERDR_CONFIG_PATH");
    }
    pane_shell(&crate::host::ProcessHost::in_environment(vars.into_iter(), &Interrupt::new()))
}

#[test]
fn pane_shell_is_shell_without_herdrs_config() {
    let home = TempDir::new();
    assert_eq!(pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/usr/bin/zsh")]).unwrap(), "/usr/bin/zsh ($SHELL)");
    let refused = pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/usr/bin/pwsh")]).unwrap_err();
    assert_eq!(
        refused.0,
        "herdr's panes start /usr/bin/pwsh ($SHELL), which cannot run the lines a run types: they need a POSIX shell \
         (sh, bash, zsh, dash, ksh) or fish"
    );
    assert_eq!(pane_shell_with(&[("HOME", &home.path()), ("SHELL", "")]).unwrap(), "/bin/sh (herdr's default)");
}

#[test]
fn pane_shell_is_herdrs_default_shell_where_its_config_sets_one() {
    let home = TempDir::new();
    let config = format!("{}/.config/herdr/config.toml", home.path());
    std::fs::create_dir_all(format!("{}/.config/herdr", home.path())).unwrap();
    std::fs::write(&config, "onboarding = false\n[terminal]\ndefault_shell = \"nu\"\n").unwrap();
    let refused = pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/bin/bash")]).unwrap_err();
    assert!(
        refused.0.starts_with(&format!("herdr's panes start nu ([terminal] default_shell in {config}), ")),
        "{refused}"
    );
    // Empty, it leaves $SHELL to pick.
    std::fs::write(&config, "[terminal]\ndefault_shell = \"\"\n").unwrap();
    assert_eq!(pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/bin/bash")]).unwrap(), "/bin/bash ($SHELL)");
    // HERDR_CONFIG_PATH names the file in place of ~/.config/herdr/config.toml.
    let elsewhere = home.join("herdr.toml");
    std::fs::write(&elsewhere, "[terminal]\ndefault_shell = \"/usr/bin/fish\"\n").unwrap();
    let set = [("HOME", home.path()), ("SHELL", "/bin/bash".into()), ("HERDR_CONFIG_PATH", elsewhere.clone())];
    let set: Vec<(&str, &str)> = set.iter().map(|(k, v)| (*k, v.as_str())).collect();
    assert_eq!(pane_shell_with(&set).unwrap(), format!("/usr/bin/fish ([terminal] default_shell in {elsewhere})"));
}

#[test]
fn pane_shell_names_a_config_it_cannot_read() {
    let home = TempDir::new();
    let config = format!("{}/.config/herdr/config.toml", home.path());
    std::fs::create_dir_all(format!("{}/.config/herdr", home.path())).unwrap();
    std::fs::write(&config, "[terminal\n").unwrap();
    let e = pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/bin/bash")]).unwrap_err();
    assert!(e.0.starts_with(&format!("herdr's {config} is not TOML: ")), "{e}");
    // A directory where the file would be: cat fails.
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    assert!(pane_shell_with(&[("HOME", &home.path()), ("SHELL", "/bin/bash")]).is_err());
}

#[test]
fn herdr_does_not_open_a_run_whose_agents_run_over_acp() {
    let (herdr, ran) = answering(None, 0, "", "");
    let mut run = RunState::new("20261120-000000-abcd", "a task", "/project");
    run.backend = crate::state::Backend::Acp;
    let told = crate::workflow::fixture::Told::default();

    let opened = crate::agents::Agents::open(&herdr, &mut run, &told);

    let refusal = "run 20261120-000000-abcd runs its agents over ACP, not in herdr; the desktop app drives it";
    assert!(matches!(&opened, Err(crate::agents::AgentError::Failed(e)) if e.0 == refusal), "{opened:?}");
    assert!(ran.lock().unwrap().is_empty());
}

#[test]
fn an_agent_that_does_not_come_up_in_time_is_reported_with_its_pane() {
    let herdr = ProcessHerdr::with_runner(None, |argv, _| {
        let late = error("timeout", "timed out waiting for agent startup").into_bytes();
        let at_its_prompt = r#"{"process_info": {"shell_pid": 7, "foreground_process_group_id": 7}}"#;
        Ok(match argv[1..3].join(" ").as_str() {
            "agent start" => (1, vec![], late),
            "pane process-info" => (0, result(at_its_prompt).into_bytes(), vec![]),
            _ => (0, result("{}").into_bytes(), vec![]),
        })
    });
    let mut run = RunState::new("20260929-120000-a1b2c3", "a task", "/proj");
    run.agents.insert("build".into(), AgentRecord::new("build-a1b2c3", "w1:p2", "codex"));
    let launch = AgentLaunch {
        label: "Builder",
        harness: "codex",
        permission_mode: None,
        model: None,
        session: None,
        extra_dir: None,
    };
    let refused = crate::agents::Agents::start(&herdr, &run, "build", &launch).unwrap_err();
    assert_eq!(refused.to_string(), "herdr timeout: timed out waiting for agent startup; see pane w1:p2");
}
