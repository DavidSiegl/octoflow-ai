//! The harnesses' launch arguments, held to harness.json's tables (engine/tests/oracle/), which hold every harness,
//! permission mode, model, session and directory, and the token usage of sample session logs.

use super::*;
use crate::constants::DEFAULT_HARNESS;
use crate::json::Object;
use crate::test_support::{oracle, unhex};

/// The harness harness.json has no cases of: agy, which replaced gemini (GitHub issue #125). Each comparison with
/// harness.json leaves it out, and DROPPED; agy_takes_ticket_01_s_flags tests agy.
const UNRECORDED: &str = "agy";
/// The harness harness.json records and this engine no longer offers, as UNRECORDED replaced it.
const DROPPED: &str = "gemini";

/// The cases harness.json holds of kind.
fn cases(kind: &str) -> Vec<Vec<Value>> {
    let recorded = oracle("harness.json");
    let cases = recorded.get(kind).and_then(Value::as_array).unwrap_or_else(|| panic!("harness.json has no {kind}"));
    cases.iter().map(|case| case.as_array().cloned().unwrap()).collect()
}

/// A string or null of the oracle as an Option.
fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// A list of strings of the oracle.
fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
}

#[test]
fn every_harness_s_tables_are_harness_json_s() {
    let recorded = oracle("harness.json");
    let constants = recorded.get("constants").unwrap();
    let kinds: Vec<&str> = HARNESSES.iter().map(|h| h.kind).collect();
    assert_eq!(kinds, HARNESS_NAMES);
    let mut recorded_kinds = strings(constants.get("AGENT_KINDS").unwrap());
    recorded_kinds.retain(|k| k != DROPPED);
    assert_eq!(recorded_kinds, kinds.iter().filter(|k| **k != UNRECORDED).copied().collect::<Vec<_>>());
    assert_eq!(constants.get("DEFAULT_AGENT").and_then(Value::as_str), Some(DEFAULT_HARNESS));
    // The four tables harness.json records, as the rows here make them.
    let (mut permissions, mut resume, mut add_dir, mut logs) =
        (Object::new(), Object::new(), Object::new(), Object::new());
    for h in HARNESSES.iter().filter(|h| h.kind != UNRECORDED) {
        if let Permissions::Equivalents(table) = h.permissions {
            let mut modes = Object::new();
            for (mode, args) in table {
                modes.insert(mode.to_string(), Value::Array(args.iter().map(|a| Value::from(*a)).collect()));
            }
            permissions.insert(h.kind.into(), Value::Object(modes));
        }
        let (Resume::Flag(word) | Resume::Subcommand(word)) = h.resume;
        resume.insert(h.kind.into(), Value::from(word));
        if let Config::Flags { add_dir: Some(flag) } = h.config {
            add_dir.insert(h.kind.into(), Value::from(flag));
        }
        // Codex's log is read for its limits since, and was for nothing when the table was recorded.
        if let Some(log) = h.session_log.filter(|_| h.kind != "codex") {
            logs.insert(h.kind.into(), Value::from(log.glob));
        }
    }
    // harness.json's table of the name, without its DROPPED row.
    let table_of = |name: &str| {
        let mut table = constants.get(name).and_then(Value::as_object).cloned().unwrap();
        table.remove(DROPPED);
        Value::Object(table)
    };
    assert_eq!(table_of("PERMISSION_ARGS"), Value::Object(permissions));
    assert_eq!(table_of("RESUME_ARGS"), Value::Object(resume));
    // Codex takes a directory as config now (codex_is_granted_a_directory_by_its_config_unless_its_sandbox_writes).
    let mut recorded_add_dir = table_of("ADD_DIR_ARGS");
    assert_eq!(recorded_add_dir.as_object_mut().unwrap().remove("codex"), Some(Value::from("--add-dir")));
    assert_eq!(recorded_add_dir, Value::Object(add_dir));
    assert_eq!(table_of("SESSION_LOGS"), Value::Object(logs));
    // Only codex resumes by a subcommand, and its arguments start with it (launch below).
    assert!(HARNESSES.iter().all(|h| matches!(h.resume, Resume::Subcommand(_)) == (h.kind == "codex")));
}

#[test]
fn each_mode_s_arguments_in_each_harness_are_harness_json_s() {
    let cases = cases("permission_args");
    assert_eq!(cases.len(), 5 * 7);
    for case in cases.iter().filter(|case| case[0] != DROPPED) {
        let [kind, mode, expected] = &case[..] else { panic!("{case:?}") };
        let (kind, mode) = (kind.as_str().unwrap(), mode.as_str().unwrap());
        let expected = (!expected.is_null()).then(|| strings(expected));
        assert_eq!(harness(kind).unwrap().permission_args(mode), expected, "{kind} {mode}");
    }
}

#[test]
fn the_launch_of_every_combination_is_harness_json_s() {
    // opencode's is left out (opencode_takes_its_model_and_grant_as_config): harness.json passes it --model, which
    // opencode 2.0.24's TUI does not take. So is codex's with a directory granted
    // (codex_is_granted_a_directory_by_its_config_unless_its_sandbox_writes).
    let cases = cases("launch_args");
    assert_eq!(cases.len(), 5 * 9 * 3 * 3 * 3);
    for case in cases.iter().filter(|case| case[0] != "opencode" && case[0] != DROPPED) {
        let [kind, mode, model, session, extra, expected] = &case[..] else { panic!("{case:?}") };
        if kind == "codex" && text(extra).is_some_and(|dir| !dir.is_empty()) {
            continue;
        }
        let h = harness(kind.as_str().unwrap()).unwrap();
        let launch = h.launch(text(mode), text(model), text(session), text(extra));
        assert_eq!(launch, Launch { args: strings(expected), env: vec![] }, "{case:?}");
    }
}

#[test]
fn codex_is_granted_a_directory_by_its_config_unless_its_sandbox_writes() {
    let h = harness("codex").unwrap();
    let config = |json: &str| ["-c".to_string(), format!("sandbox_workspace_write.writable_roots=[{json}]")];
    for mode in [None, Some("default"), Some("acceptEdits"), Some("plan"), Some("bypassPermissions")] {
        for (dir, json) in [("/proj/r", r#""/proj/r""#), ("/a b/\"ü\"", r#""/a b/\"ü\"""#)] {
            let mut args = h.launch(mode, Some("m"), Some("s-1"), None).args;
            // Where the sandbox writes, the flag, which adds to the human's own writable roots.
            args.extend(match mode {
                Some("acceptEdits" | "bypassPermissions") => ["--add-dir".to_string(), dir.to_string()],
                _ => config(json),
            });
            assert_eq!(h.launch(mode, Some("m"), Some("s-1"), Some(dir)).args, args, "{mode:?}");
        }
    }
}

#[test]
fn opencode_takes_its_model_and_grant_as_config() {
    let h = harness("opencode").unwrap();
    let d = "/proj/.octoflow-ai/runs/r";
    // A launch with args, its config exported as the JSON json when given one.
    let launch = |args: &[&str], json: Option<&str>| Launch {
        args: args.iter().map(|a| a.to_string()).collect(),
        env: json.map(|j| ("OPENCODE_CONFIG_CONTENT".to_string(), j.to_string())).into_iter().collect(),
    };
    let grant = r#""permission":{"external_directory":{"/proj/.octoflow-ai/runs/r/*":"allow"}}"#;
    let cases = [
        (None, None, None, launch(&[], None)),
        (Some(""), Some(""), Some(""), launch(&[], None)),
        // No `\\` in the value, which fish would read as an escape.
        (Some(r#"a\b"c"#), None, None, launch(&["--standalone"], Some(r#"{"model":"a\u005cb\"c"}"#))),
        (None, Some("s-1"), None, launch(&["--session", "s-1"], None)),
        (Some("big-pickle"), None, None, launch(&["--standalone"], Some(r#"{"model":"big-pickle"}"#))),
        (None, None, Some(d), launch(&["--standalone"], Some(&format!("{{{grant}}}")))),
        (
            Some("m"),
            Some("s-1"),
            Some(d),
            launch(&["--session", "s-1", "--standalone"], Some(&format!(r#"{{"model":"m",{grant}}}"#))),
        ),
    ];
    for (model, session, extra, expected) in cases {
        // opencode has no equivalent of any permission mode, so none changes its launch.
        for mode in [None, Some("acceptEdits"), Some("bypassPermissions")] {
            assert_eq!(h.launch(mode, model, session, extra), expected, "{mode:?} {model:?} {session:?} {extra:?}");
        }
    }
}

#[test]
fn opencode_grants_no_run_directory_its_matcher_would_read_as_more_than_itself() {
    // opencode 2.0.24 reads `*` and `?` in a grant as wildcards, and `\` as `/`, so each would widen or move it.
    let h = harness("opencode").unwrap();
    for dir in ["/p*/.octoflow-ai/runs/r", "/p?/.octoflow-ai/runs/r", r"/p\q/.octoflow-ai/runs/r"] {
        let expected = Launch {
            args: vec!["--standalone".to_string()],
            env: vec![("OPENCODE_CONFIG_CONTENT".to_string(), r#"{"model":"m"}"#.to_string())],
        };
        assert_eq!(h.launch(None, Some("m"), None, Some(dir)), expected, "{dir}");
    }
    // Other characters it takes as they are.
    let launch = h.launch(None, None, None, Some("/p[1]{a,b}+/r"));
    assert_eq!(launch.env[0].1, r#"{"permission":{"external_directory":{"/p[1]{a,b}+/r/*":"allow"}}}"#);
}

#[test]
fn the_launch_is_the_same_each_time() {
    // A launch must not change the table it reads its arguments from.
    for h in &HARNESSES {
        let first = h.launch(Some("acceptEdits"), Some("m"), None, Some("/run"));
        assert_eq!(h.launch(Some("acceptEdits"), Some("m"), None, Some("/run")), first, "{}", h.kind);
    }
}

#[test]
fn the_run_directory_is_granted_where_the_harness_can() {
    // The launch half, for the harnesses that take a flag; the Workflow half is in workflow/tests/harnesses.rs, and
    // codex's and opencode's grants in codex_is_granted_a_directory_by_its_config_unless_its_sandbox_writes and
    // opencode_takes_its_model_and_grant_as_config.
    let d = "/proj/.octoflow-ai/runs/r";
    let grants: [(&str, &[&str]); 3] = [("agy", &["--add-dir", d]), ("claude", &["--add-dir", d]), ("pi", &[])];
    for (kind, grant) in grants {
        let h = harness(kind).unwrap();
        for (mode, model, session) in [(None, None, None), (Some("acceptEdits"), Some("m"), Some("s1"))] {
            let mut expected = h.launch(mode, model, session, None);
            expected.args.extend(grant.iter().map(|g| g.to_string()));
            assert_eq!(h.launch(mode, model, session, Some(d)), expected, "{kind}");
        }
        assert_eq!(h.launch(None, None, None, None), Launch { args: vec![], env: vec![] });
    }
}

#[test]
fn an_unknown_harness_is_refused_naming_those_there_are() {
    assert_eq!(
        harness("cursor").unwrap_err().0,
        "agent cursor is not a harness this orchestrator supports; it takes agy, claude, codex, opencode, pi"
    );
}

#[test]
fn gemini_is_refused_naming_agy_which_replaced_it() {
    assert_eq!(
        harness("gemini").unwrap_err().0,
        "agent gemini is not a harness this orchestrator supports any more; agy replaced it"
    );
}

#[test]
fn agy_takes_ticket_01_s_flags() {
    // The flags agy 1.5.5's --help gives, tried together by hand (GitHub issue #124).
    let h = harness("agy").unwrap();
    let args = |mode| h.launch(mode, Some("m"), Some("c-1"), Some("/run")).args;
    let rest = ["--conversation", "c-1", "--model", "m", "--add-dir", "/run"];
    let cases: [(Option<&str>, &[&str]); 6] = [
        (None, &[]),
        (Some("default"), &[]),
        (Some("acceptEdits"), &["--mode", "accept-edits"]),
        (Some("bypassPermissions"), &["--dangerously-skip-permissions"]),
        (Some("plan"), &["--mode", "plan"]),
        // A mode agy has no equivalent of is not passed.
        (Some("auto"), &[]),
    ];
    for (mode, permission) in cases {
        let expected: Vec<String> = permission.iter().chain(&rest).map(|a| a.to_string()).collect();
        assert_eq!(args(mode), expected, "{mode:?}");
    }
    assert_eq!(h.launch(None, None, None, None), Launch { args: vec![], env: vec![] });
    assert_eq!(h.session_log, None);
}

#[test]
fn the_flag_sets_doctor_checks_are_each_distinct_launch_without_a_model_or_grant() {
    let sets = |kind: &str| -> Vec<String> {
        harness(kind).unwrap().launch_flag_sets("s").iter().map(|a| a.join(" ")).collect()
    };
    let codex_accept = "--sandbox workspace-write --ask-for-approval on-request";
    assert_eq!(
        sets("codex"),
        [
            String::new(),
            "resume s".into(),
            codex_accept.into(),
            format!("resume s {codex_accept}"),
            "--sandbox read-only".into(),
            "resume s --sandbox read-only".into(),
            "--dangerously-bypass-approvals-and-sandbox".into(),
            "resume s --dangerously-bypass-approvals-and-sandbox".into(),
        ]
    );
    assert_eq!(
        sets("claude"),
        [
            "",
            "--resume s",
            "--permission-mode default",
            "--permission-mode default --resume s",
            "--permission-mode acceptEdits",
            "--permission-mode acceptEdits --resume s",
            "--permission-mode plan",
            "--permission-mode plan --resume s",
            "--permission-mode bypassPermissions",
            "--permission-mode bypassPermissions --resume s",
        ]
    );
    // pi and opencode have no permission flags; opencode's model and grant would be config, not flags.
    assert_eq!(sets("pi"), ["", "--session s"]);
    assert_eq!(sets("opencode"), ["", "--session s"]);
}

#[test]
fn every_session_log_reads_as_harness_json_records() {
    let cases = cases("session_usage");
    assert!(cases.len() >= 13);
    for case in cases {
        let [kind, name, log, expected] = &case[..] else { panic!("{case:?}") };
        if name == "times in each form" {
            // Forms of a time this engine does not all read; the ones it reads are
            // a_time_is_read_only_with_its_offset's.
            continue;
        }
        let usage = harness(kind.as_str().unwrap()).unwrap().session_usage(&unhex(log.as_str().unwrap()));
        let usage: Vec<Value> = usage
            .into_iter()
            .map(|u| Value::Array(vec![Value::from(u.when), u.tokens.expect("its tokens").to_json()]))
            .collect();
        assert_eq!(&Value::Array(usage), expected, "{} {}", kind, name);
    }
}

#[test]
fn a_time_is_read_only_with_its_offset() {
    let line = |n: u32, at: &str| {
        format!(
            r#"{{"type": "assistant", "timestamp": "{at}", "message": {{"id": "m{n}", "usage": {{"input_tokens": {n}, "output_tokens": {n}}}}}}}"#
        )
    };
    let times = [
        "2026-10-03T04:00:01.000Z",
        "2026-10-03T04:00:02.000+00:00",
        "2026-10-03T04:00:03.000+02:00",
        "2026-10-03T04:00:07.123456789Z",
        "20261003T040009Z",
        "2026-10-03T24:00:00Z",
        "2026-10-03T04:00:13+00",
        "2026-10-03T04:00:14",
    ];
    let log: Vec<String> = times.iter().zip(1..).map(|(at, n)| line(n, at)).collect();
    let usage = harness("claude").unwrap().session_usage((log.join("\n") + "\n").as_bytes());
    let read: Vec<(f64, i64)> = usage.iter().map(|u| (u.when, u.tokens.expect("its tokens").input)).collect();
    // Hour 24 and a time without an offset are not read; the line is skipped.
    let want = [(1_791_000_001.0, 1), (1_791_000_002.0, 2), (1_790_992_803.0, 3), (1_791_000_007.123456, 4)];
    assert_eq!(read[..4], want);
    assert_eq!(read[4..], [(1_791_000_009.0, 5), (1_791_000_013.0, 7)]);
}

/// A line of a Claude Code session log that records a rate limit at `at`, as Claude Code 2.1.352 writes it, trimmed,
/// but for the fields given, a JSON object's, which take the place of its own.
fn limit_line(at: &str, fields: Value) -> String {
    let mut line = serde_json::json!({
        "type": "assistant", "timestamp": at, "isSidechain": false, "error": "rate_limit",
        "apiError": "usage_limit_reached", "isApiErrorMessage": true, "apiErrorStatus": 429,
        "quotaLimits": {"status": "rejected", "resetsAt": 1_791_003_600, "rateLimitType": "five_hour"},
        "message": {"model": "<synthetic>", "role": "assistant", "content": [{"type": "text", "text": "You've hit"}]},
    });
    line.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    line.to_string()
}

#[test]
fn a_limit_logged_in_the_millisecond_its_prompt_was_sent_is_that_prompt_s() {
    // The log cuts a time to the millisecond, so this one reads as before a prompt sent within it.
    let log = limit_line("2026-10-03T04:00:01.834Z", serde_json::json!({}));
    let since = |sent: f64| harness("claude").unwrap().rate_limit(log.as_bytes(), sent).is_some();

    assert!(since(1_791_000_001.834_9));
    assert!(since(1_791_000_001.834));
    assert!(!since(1_791_000_001.835));
}

#[test]
fn a_claude_log_s_last_limit_since_a_time_is_read_with_its_reset() {
    let claude = harness("claude").unwrap();
    // 2026-10-03T04:00:00Z is 1_791_000_000.
    let read = |lines: &[String]| claude.rate_limit((lines.join("\n") + "\n").as_bytes(), 1_791_000_000.0);
    let limit = |fields: Value| limit_line("2026-10-03T04:00:01.500Z", fields);
    let known = RateLimit { of_subscription: true, resets_at: Some(1_791_003_600), logged_at: 1_791_000_001_500 };

    assert_eq!(read(&[limit(serde_json::json!({}))]), Some(known));
    let later = limit(serde_json::json!({"quotaLimits": {"resetsAt": 1_791_007_200}}));
    let last = Some(RateLimit { resets_at: Some(1_791_007_200), ..known });
    assert_eq!(read(&[limit(serde_json::json!({})), later, "{\"cut".to_string()]), last);
    let no_reset = Some(RateLimit { resets_at: None, ..known });
    assert_eq!(read(&[limit(serde_json::json!({"quotaLimits": null}))]), no_reset);
    let other = Some(RateLimit { of_subscription: false, resets_at: None, ..known });
    assert_eq!(read(&[limit(serde_json::json!({"apiError": "overloaded", "quotaLimits": null}))]), other);

    assert_eq!(read(&[limit_line("2026-10-03T03:59:59.900Z", serde_json::json!({}))]), None, "an earlier prompt's");
    assert_eq!(read(&[limit(serde_json::json!({"isSidechain": true}))]), None, "a subagent's");
    assert_eq!(read(&[limit(serde_json::json!({"error": "server_error"}))]), None);
    assert_eq!(read(&[limit(serde_json::json!({"type": "user"}))]), None);
    assert_eq!(read(&[]), None);
    let log = limit(serde_json::json!({}));
    assert_eq!(harness("codex").unwrap().rate_limit(log.as_bytes(), 0.0), None);
    assert_eq!(harness("pi").unwrap().rate_limit(log.as_bytes(), 0.0), None);
}

/// A line of a Claude Code session log of kind type, `user` or `assistant`, but for the fields given, as limit_line's.
fn said(kind: &str, fields: Value) -> String {
    let mut line = serde_json::json!({
        "type": kind, "timestamp": "2026-10-03T04:00:00.000Z", "isSidechain": false,
        "message": {"id": "m1", "model": "claude-opus-5-6", "role": kind,
            "usage": {"input_tokens": 1, "output_tokens": 2}},
    });
    line.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    line.to_string()
}

#[test]
fn a_claude_session_stands_at_a_usage_limit_only_while_its_log_ends_with_one() {
    let none = || serde_json::json!({});
    let limit = |fields: Value| limit_line("2026-10-03T04:00:01.500Z", fields);
    let (prompt, answer) = (said("user", none()), said("assistant", none()));
    let standing = |lines: &[&String]| {
        let log: String = lines.iter().map(|line| format!("{line}\n")).collect();
        harness("claude").unwrap().standing_limit(log.as_bytes())
    };
    let found =
        |resets_at: Option<i64>, worked: bool| Some(UsageLimit { resets_at, refused_at: 1_791_000_001_500, worked });
    let reset = Some(1_791_003_600);

    // Claude Code's bookkeeping goes on after the limit, and a line may be only half written.
    let (kept, cut) = (r#"{"type":"last-prompt"}"#.to_string(), "{\"type".to_string());
    assert_eq!(standing(&[&prompt, &answer, &prompt, &limit(none()), &kept, &cut]), found(reset, true));
    assert_eq!(standing(&[&limit(none())]), found(reset, true), "the first prompt's");
    let unnamed = limit(serde_json::json!({"quotaLimits": null}));
    assert_eq!(standing(&[&prompt, &unnamed]), found(None, true));

    // Tried again: an error of another kind on the way is no work.
    let error = said("assistant", serde_json::json!({"error": "server_error", "message": {"model": "<synthetic>"}}));
    assert_eq!(standing(&[&answer, &limit(none()), &prompt, &limit(none())]), found(reset, false));
    assert_eq!(standing(&[&limit(none()), &prompt, &error, &prompt, &limit(none())]), found(reset, false));
    assert_eq!(standing(&[&limit(none()), &prompt, &answer, &limit(none())]), found(reset, true));

    assert_eq!(standing(&[&limit(none()), &prompt]), None, "before the latest prompt");
    assert_eq!(standing(&[&limit(none()), &answer]), None, "worked on since");
    let of_subagent = limit(serde_json::json!({"isSidechain": true}));
    assert_eq!(standing(&[&prompt, &answer, &of_subagent]), None, "a subagent's");
    assert_eq!(standing(&[&prompt, &limit(none()), &of_subagent]), found(reset, true), "a subagent's after its own");
    for local in ["<command-name>/model</command-name>", "<local-command-caveat>Caveat"] {
        for content in [serde_json::json!(local), serde_json::json!([{"type": "text", "text": local}])] {
            let command = said("user", serde_json::json!({"message": {"role": "user", "content": content}}));
            assert_eq!(standing(&[&prompt, &limit(none()), &command]), found(reset, true), "{command}");
        }
    }
    let skill = serde_json::json!({"message": {"content": "<command-message>lead</command-message>"}});
    assert_eq!(standing(&[&limit(none()), &said("user", skill)]), None, "a skill's command is a prompt");
    let other = limit(serde_json::json!({"apiError": "overloaded"}));
    assert_eq!(standing(&[&prompt, &other]), None, "a 429 that is no usage limit");
    assert_eq!(standing(&[&limit(none()), &prompt, &other]), None, "nor one after a usage limit");
    assert_eq!(standing(&[]), None);

    for other in ["codex", "pi", "agy", "opencode"] {
        assert!(!harness(other).unwrap().logs_standing_limits(), "{other}");
        assert_eq!(harness(other).unwrap().standing_limit(limit(none()).as_bytes()), None, "{other}");
    }
}

#[test]
fn a_limit_s_line_is_no_answer_of_the_model() {
    let usage = serde_json::json!({"message": {"id": "synthetic", "model": "<synthetic>", "role": "assistant",
        "usage": {"input_tokens": 0, "output_tokens": 0}}});
    let log = [said("assistant", serde_json::json!({})), limit_line("2026-10-03T04:00:01.500Z", usage)].join("\n");

    let counted = harness("claude").unwrap().session_usage(log.as_bytes());

    let tokens: Vec<Tokens> = counted.iter().map(|u| u.tokens.expect("its tokens")).collect();
    assert_eq!(tokens, [Tokens { input: 1, output: 2, cache_read: 0, cache_write: 0 }]);
}

#[test]
fn a_harness_whose_log_is_read_for_no_usage_gives_none() {
    let log = concat!(
        r#"{"type": "assistant", "timestamp": "2026-10-28T12:00:00Z", "#,
        r#""message": {"id": "a", "usage": {"input_tokens": 1, "output_tokens": 1}}}"#
    )
    .as_bytes();
    for other in ["codex", "agy"] {
        assert!(!harness(other).unwrap().logs_usage(), "{other}");
        assert!(harness(other).unwrap().session_usage(log).is_empty(), "{other}");
    }
    assert_eq!(harness("claude").unwrap().session_usage(log).len(), 1);
}

/// A line of a Codex session log for the event payload at `at`.
fn codex_line(at: &str, payload: Value) -> String {
    serde_json::json!({"timestamp": at, "ordinal": 9, "type": "event_msg", "payload": payload}).to_string()
}

/// The `token_count` codex-cli 0.165.0 and 0.179.0 log after a refusal, but for the fields of its `rate_limits` given,
/// which take the place of its own.
fn windows(at: &str, fields: Value) -> String {
    windows_after(at, Value::Null, fields)
}

/// As windows, in a session whose answers have used the tokens info tells of.
fn windows_after(at: &str, info: Value, fields: Value) -> String {
    let mut limits = serde_json::json!({
        "limit_id": "codex", "limit_name": null,
        "primary": {"used_percent": 100.0, "window_minutes": 300, "resets_at": 1_791_003_600},
        "secondary": {"used_percent": 41.0, "window_minutes": 10080, "resets_at": 1_791_400_000},
        "credits": null, "plan_type": null, "rate_limit_reached_type": "rate_limit_reached",
    });
    limits.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
    codex_line(at, serde_json::json!({"type": "token_count", "info": info, "rate_limits": limits}))
}

/// The `task_complete` codex-cli 0.165.0 and 0.179.0 log for a prompt that ended in the error named.
fn ended_in(at: &str, error: &str) -> String {
    let error = serde_json::json!({"message": "You’ve hit your usage limit.", "codex_error_info": error});
    codex_line(at, serde_json::json!({"type": "task_complete", "last_agent_message": null, "error": error}))
}

/// What codex's rate_limit reads in a log of lines for a prompt sent at 2026-10-03T04:00:00Z, 1_791_000_000.
fn codex_limit(lines: &[String]) -> Option<RateLimit> {
    harness("codex").unwrap().rate_limit((lines.join("\n") + "\n").as_bytes(), 1_791_000_000.0)
}

/// The refusal of the prompt codex_limit reads for, as codex logs it at 04:00:01.508.
fn refused() -> String {
    ended_in("2026-10-03T04:00:01.508Z", "usage_limit_exceeded")
}

/// The limit of refused, with its reset.
fn codex_refusal(resets_at: Option<i64>) -> Option<RateLimit> {
    Some(RateLimit { of_subscription: true, resets_at, logged_at: 1_791_000_001_508 })
}

#[test]
fn a_codex_limit_resets_when_its_used_up_window_does_the_later_one_of_two() {
    let read = |fields: Value| codex_limit(&[windows("2026-10-03T04:00:01.500Z", fields), refused()]);

    assert_eq!(read(serde_json::json!({})), codex_refusal(Some(1_791_003_600)));
    assert_eq!(read(serde_json::json!({"rate_limit_reached_type": null})), codex_refusal(Some(1_791_003_600)));
    let weekly = serde_json::json!({"used_percent": 104.5, "resets_at": 1_791_400_000});
    assert_eq!(read(serde_json::json!({"secondary": weekly})), codex_refusal(Some(1_791_400_000)));
    assert_eq!(read(serde_json::json!({"primary": null, "secondary": weekly})), codex_refusal(Some(1_791_400_000)));
    let first = serde_json::json!({"used_percent": 99.9, "resets_at": 1_791_003_600});
    assert_eq!(read(serde_json::json!({"primary": first, "secondary": weekly})), codex_refusal(Some(1_791_400_000)));
}

#[test]
fn a_codex_limit_whose_log_names_no_window_that_ends_it_has_no_reset() {
    let read = |fields: Value| codex_limit(&[windows("2026-10-03T04:00:01.500Z", fields), refused()]);

    assert_eq!(read(serde_json::json!({"primary": {"used_percent": 99.0, "resets_at": 1}})), codex_refusal(None));
    assert_eq!(read(serde_json::json!({"primary": {"used_percent": 100.0}})), codex_refusal(None));
    assert_eq!(read(serde_json::json!({"primary": null, "secondary": null})), codex_refusal(None));
    for kind in ["owner_credits_depleted", "member_usage_limit_reached"] {
        let reached = serde_json::json!({"rate_limit_reached_type": format!("workspace_{kind}")});
        assert_eq!(read(reached), codex_refusal(None), "{kind}");
    }
    assert_eq!(codex_limit(&[refused()]), codex_refusal(None));
    let no_limits = codex_line("2026-10-03T04:00:01.500Z", serde_json::json!({"type": "token_count"}));
    assert_eq!(codex_limit(&[no_limits, refused()]), codex_refusal(None));
}

#[test]
fn a_codex_limit_is_read_from_the_lines_of_its_own_prompt() {
    let used_up = |at: &str| windows(at, serde_json::json!({}));
    let earlier = "2026-10-03T03:59:59.900Z";

    // The last count before the refusal is the refusal's, and one after it is not.
    let before = windows("2026-10-03T04:00:01.000Z", serde_json::json!({"primary": {"used_percent": 98.0}}));
    let after = windows("2026-10-03T04:00:02.000Z", serde_json::json!({"primary": null}));
    let log = [before.clone(), used_up("2026-10-03T04:00:01.500Z"), refused(), after, "{\"cut".to_string()];
    assert_eq!(codex_limit(&log), codex_refusal(Some(1_791_003_600)));
    assert_eq!(codex_limit(&[used_up("2026-10-03T04:00:00.500Z"), before, refused()]), codex_refusal(None));

    assert_eq!(codex_limit(&[used_up(earlier), ended_in(earlier, "usage_limit_exceeded")]), None);
    assert_eq!(codex_limit(&[used_up(earlier), refused()]), codex_refusal(None), "an earlier prompt's count");
    // In the millisecond the prompt was sent in, which the log cuts its times to.
    let log = [ended_in("2026-10-03T04:00:01.834Z", "usage_limit_exceeded")].join("");
    assert!(harness("codex").unwrap().rate_limit(log.as_bytes(), 1_791_000_001.834_9).is_some());
}

#[test]
fn a_codex_limit_takes_no_reset_from_the_count_of_an_answer_before_it() {
    let used = |tokens: i64| serde_json::json!({"total_token_usage": {"total_tokens": tokens}});
    let count = |at: &str, tokens: i64| windows_after(at, used(tokens), serde_json::json!({}));
    let (first, second) = ("2026-10-03T04:00:00.500Z", "2026-10-03T04:00:01.500Z");

    // A refusal that says nothing of the windows, such as a compaction's, after an answer whose count may be of another
    // limit than the one refused for.
    assert_eq!(codex_limit(&[count(first, 10), refused()]), codex_refusal(None), "the session's first answer");
    assert_eq!(codex_limit(&[count(first, 10), count(second, 25), refused()]), codex_refusal(None));

    let its_own = codex_refusal(Some(1_791_003_600));
    assert_eq!(codex_limit(&[count(first, 10), count(second, 10), refused()]), its_own);
    let earlier = "2026-10-03T03:59:59.900Z";
    assert_eq!(codex_limit(&[count(earlier, 10), count(second, 10), refused()]), its_own, "answered a prompt before");
    let refused_before = ended_in(earlier, "usage_limit_exceeded");
    assert_eq!(codex_limit(&[count(earlier, 10), refused_before, count(second, 10), refused()]), its_own);
}

#[test]
fn a_codex_limit_is_read_from_the_lines_codex_wrote_at_one() {
    // The end of the log codex-cli 0.179.0 wrote against a server that refused it, without the ids and the plan's
    // advertisement. The prompt was sent at 2026-12-28T17:53:29Z.
    let log = concat!(
        r#"{"timestamp":"2026-12-28T17:53:30.213Z","ordinal":9,"type":"event_msg","payload":{"type":"token_count","#,
        r#""info":null,"rate_limits":{"limit_id":"codex","limit_name":null,"primary":{"used_percent":100.0,"#,
        r#""window_minutes":300,"resets_at":1798487607},"secondary":{"used_percent":41.0,"window_minutes":10080,"#,
        r#""resets_at":1798887607},"credits":null,"individual_limit":null,"spend_control_reached":null,"#,
        r#""plan_type":null,"rate_limit_reached_type":"rate_limit_reached"}}}"#,
        "\n",
        r#"{"timestamp":"2026-12-28T17:53:30.221Z","ordinal":10,"type":"event_msg","payload":{"type":"task_complete","#,
        r#""last_agent_message":null,"error":{"message":"You’ve hit your usage limit. Try again at 8:53 PM.","#,
        r#""codex_error_info":"usage_limit_exceeded"},"started_at":1798480409,"completed_at":1798480410,"#,
        r#""duration_ms":229}}"#,
        "\n",
    );
    let limit = harness("codex").unwrap().rate_limit(log.as_bytes(), 1_798_480_409.0);

    let logged_at = 1_798_480_410_221;
    assert_eq!(limit, Some(RateLimit { of_subscription: true, resets_at: Some(1_798_487_607), logged_at }));
}

#[test]
fn a_codex_prompt_that_was_not_refused_for_the_usage_limit_has_none() {
    let count = windows("2026-10-03T04:00:01.500Z", serde_json::json!({}));
    let done = codex_line("2026-10-03T04:00:01.508Z", serde_json::json!({"type": "task_complete", "error": null}));
    // Text that quotes the refusal is not one.
    let quoted = serde_json::json!({"timestamp": "2026-10-03T04:00:01.600Z", "type": "response_item",
        "payload": {"type": "task_complete", "error": {"codex_error_info": "usage_limit_exceeded"}}});

    assert_eq!(codex_limit(std::slice::from_ref(&count)), None);
    assert_eq!(codex_limit(&[count.clone(), done]), None);
    assert_eq!(codex_limit(&[count.clone(), ended_in("2026-10-03T04:00:01.508Z", "server_overloaded")]), None);
    assert_eq!(codex_limit(&[count, quoted.to_string()]), None);
    assert_eq!(codex_limit(&[]), None);
}

#[test]
fn codex_launches_as_its_installed_adapter_with_each_mode_set_over_acp_and_its_grant_a_session_root() {
    let codex = harness("codex").unwrap();
    let modes = [
        ("default", "read-only"),
        ("acceptEdits", "workspace-write"),
        ("bypassPermissions", "agent-full-access"),
        ("plan", "read-only"),
    ];
    for (mode, id) in modes {
        let launch = codex.acp_launch(mode, Some("gpt-6[high]"), Some("/runs")).unwrap();
        let expected = AcpLaunch {
            program: AcpProgram::Adapter(Adapter::Codex),
            args: vec![],
            mode: ModeSetting::Set(id),
            model: Some("gpt-6[high]".to_string()),
            extra_dir: Some("/runs".to_string()),
        };
        assert_eq!(launch, expected, "{mode}");
    }
}

#[test]
fn opencode_launches_over_acp_under_plan_and_bypass_and_is_refused_under_the_modes_that_ask_first() {
    let opencode = harness("opencode").unwrap();
    let modes = [
        ("default", ModeSetting::Refused),
        ("acceptEdits", ModeSetting::Refused),
        ("bypassPermissions", ModeSetting::Set("build")),
        ("plan", ModeSetting::Set("plan")),
    ];
    for (mode, setting) in modes {
        assert_eq!(opencode.acp_launch(mode, None, None).unwrap().mode, setting, "{mode}");
    }
}
