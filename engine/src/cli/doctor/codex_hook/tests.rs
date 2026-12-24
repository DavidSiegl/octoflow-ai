//! herdr_hook_trusted with real sh and processes, on a fake codex that answers as codex 0.179.0 does.

use super::*;
use crate::host::tests::{environment, tool, FakeSsh};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::test_support::{ended, TempDir};

/// The hook herdr's integration adds, as codex 0.179.0 lists it, less the fields nothing reads.
const HERDRS: &str = r#"{"eventName":"sessionStart","command":"bash '/home/u/.codex/herdr-agent-state.sh' session","sourcePath":"/home/u/.codex/hooks.json","enabled":true,"trustStatus":"STATUS"}"#;
/// Another hook of the user's, which Codex would ask about too.
const ANOTHER: &str = r#"{"eventName":"stop","command":"notify-send done","enabled":true,"trustStatus":"untrusted"}"#;

/// Codex's answer that lists hooks for one directory.
fn listing(hooks: &[&str]) -> String {
    format!(
        r#"{{"id":"octoflow-hooks","result":{{"data":[{{"cwd":"/proj","hooks":[{}],"warnings":[],"errors":[]}}]}}}}"#,
        hooks.join(",")
    )
}

/// herdr's hook at the trust status.
fn herdrs(status: &str) -> String {
    HERDRS.replace("STATUS", status)
}

/// A fake codex in dir's bin/ that writes its arguments to dir's `args` and its pid to `pid`, and then does body.
fn codex(dir: &TempDir, body: &str) {
    let (args, pid) = (dir.join("args"), dir.join("pid"));
    let script = format!("#!/bin/sh\necho \"$@\" > '{args}'; echo $$ > '{pid}'\n{body}\n");
    tool(&dir.join("bin"), "codex", &script);
}

/// The body of a codex that answers `hooks/list` with line, writes the messages it was given to dir's `asked`, and
/// ends when its stdin closes.
fn answering(dir: &TempDir, line: &str) -> String {
    let (answer, asked) = (dir.join("answer"), dir.join("asked"));
    std::fs::write(&answer, format!("{line}\n")).unwrap();
    format!(
        "while IFS= read -r message; do\nprintf '%s\\n' \"$message\" >> '{asked}'\n\
         case $message in *hooks/list*) cat '{answer}' ;; *'\"initialize\"'*) echo '{{\"id\":\"octoflow-initialize\"}}' ;; \
         esac\ndone"
    )
}

/// This machine, with dir's bin/ first on its PATH.
fn here(dir: &TempDir) -> ProcessHost {
    ProcessHost::in_environment(environment(Some(&dir.join("bin")), &[]).into_iter(), &Interrupt::new())
}

/// What a codex that answers with line has herdr_hook_trusted say, asked about a directory of its own.
fn told(line: &str) -> Result<String, Unmet> {
    let dir = TempDir::new();
    codex(&dir, &answering(&dir, line));
    let probed = herdr_hook_trusted(&here(&dir), Some(&dir.path()));
    assert!(ended(&dir.join("pid")), "codex runs on");
    probed
}

/// The detail of an unreadable trust, for a codex that does body and has two tenths of a second to answer; codex has
/// ended.
fn unreadable(body: &str) -> String {
    let dir = TempDir::new();
    codex(&dir, body);
    let unmet = trusted_within(&here(&dir), None, 2).unwrap_err();
    assert!(ended(&dir.join("pid")), "codex runs on after: {body}");
    let said = unmet.detail.strip_prefix("whether Codex trusts the hook herdr's integration adds could not be read: ");
    said.unwrap_or_else(|| panic!("{unmet:?}")).to_string()
}

#[test]
fn a_trusted_or_managed_hook_passes_whatever_the_other_hooks_are() {
    for status in ["trusted", "managed"] {
        let said = told(&listing(&[ANOTHER, &herdrs(status)])).unwrap();
        assert_eq!(said, "Codex trusts the hook herdr's integration adds");
    }
}

#[test]
fn an_untrusted_or_changed_hook_is_told_apart_with_the_same_fix() {
    for (status, why) in
        [("untrusted", "Codex does not trust the hook"), ("modified", "the hook herdr's integration adds has changed")]
    {
        let unmet = told(&listing(&[&herdrs(status)])).unwrap_err();
        assert!(unmet.detail.starts_with(why), "{unmet:?}");
        assert_eq!(unmet.fix.as_deref(), Some("open `codex` in the project where the agents run and trust the hook"));
    }
}

#[test]
fn an_answer_no_trust_can_be_read_from_says_why() {
    let unknown = r#"{"error":{"code":-32600,"message":"Invalid request: unknown variant `hooks/list`, expected one of `initialize`, `thread/start`"},"id":"octoflow-hooks"}"#;
    for (line, why) in [
        (unknown, "Codex refuses `hooks/list`: Invalid request: unknown variant `hooks/list`"),
        (&listing(&[ANOTHER]), "Codex lists no such hook"),
        (&listing(&[&herdrs("pending")]), "Codex gives it the trust status `pending`, which octoflow does not know"),
        (r#"{"id":"octoflow-hooks"}"#, "`codex app-server` answers `hooks/list` with neither a result nor an error"),
    ] {
        let detail = told(line).unwrap_err().detail;
        assert!(detail.ends_with(&format!("could not be read: {why}")), "{detail}");
    }
}

#[test]
fn a_codex_that_ends_without_an_answer_is_quoted() {
    let said = unreadable("echo starting >&2; echo 'error: no such command' >&2; exit 2");
    assert_eq!(said, "`codex app-server` ended without an answer: error: no such command");
}

#[test]
fn a_codex_that_does_not_answer_is_ended_also_when_it_ignores_its_stdin_and_sigterm() {
    // The last writes an answer it never finishes.
    let bodies = [
        "cat > /dev/null",
        "exec sleep 600",
        "trap '' TERM; exec sleep 600",
        "printf '\"octoflow-hooks\"'; cat > /dev/null",
    ];
    // At once, as each takes the check's patience with a codex that does not end.
    std::thread::scope(|scope| {
        for body in bodies {
            scope.spawn(move || {
                assert_eq!(unreadable(body), "`codex app-server` did not answer `hooks/list` in time", "{body}");
            });
        }
    });
}

#[test]
fn a_codex_that_its_npm_wrapper_cannot_end_is_ended_with_the_wrapper() {
    let dir = TempDir::new();
    // npm's wrapper passes SIGTERM on to the codex it started, and waits for that one to end.
    let real = dir.join("real");
    codex(
        &dir,
        &format!(
            "(trap '' TERM; exec sleep 600) & real=$!; echo $real > '{real}'\n\
             trap 'kill $real' TERM\nwhile kill -0 $real; do wait $real; done"
        ),
    );
    trusted_within(&here(&dir), None, 2).unwrap_err();
    assert!(ended(&dir.join("pid")), "the wrapper runs on");
    assert!(ended(&real), "the codex behind the wrapper runs on");
}

#[test]
fn codex_is_asked_for_the_projects_hooks_or_without_one_for_those_where_it_runs() {
    let dir = TempDir::new();
    codex(&dir, &answering(&dir, &listing(&[&herdrs("trusted")])));
    let project = std::fs::canonicalize(dir.path()).unwrap();
    for (given, want) in [(Some(dir.path()), json!([project])), (None, json!([]))] {
        herdr_hook_trusted(&here(&dir), given.as_deref()).unwrap();
        let asked = std::fs::read_to_string(dir.join("asked")).unwrap();
        let last: Value = serde_json::from_str(asked.lines().last().unwrap()).unwrap();
        assert_eq!((&last["method"], &last["params"]["cwds"]), (&json!("hooks/list"), &want));
    }
    assert_eq!(std::fs::read_to_string(dir.join("args")).unwrap(), "app-server\n");
}

#[test]
fn a_codex_on_another_machine_is_asked_and_ended_there() {
    let ssh = FakeSsh::new(&[]);
    codex(&ssh.dir, &answering(&ssh.dir, &listing(&[&herdrs("untrusted")])));
    assert!(herdr_hook_trusted(&ssh.host, None).is_err_and(|unmet| unmet.detail.starts_with("Codex does not trust")));
    assert!(ended(&ssh.dir.join("pid")));
    codex(&ssh.dir, "exec sleep 600");
    assert!(trusted_within(&ssh.host, None, 2).is_err());
    assert!(ended(&ssh.dir.join("pid")));
}
