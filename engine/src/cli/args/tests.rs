//! The command line: what parse_args reads, the usage errors of check_flag_values and check_spec_args, and the flags
//! each command's help names, held to the recorded set in engine/tests/oracle/cli.json. Cases that need main rather
//! than parse_args alone are crate::cli's tests.

use clap::error::ErrorKind;

use super::*;
use crate::json::ValueExt;
use crate::test_support::TempDir;
use serde_json::Value;

fn parse(argv: &[&str]) -> Result<Command, clap::Error> {
    parse_args(argv.iter().map(OsString::from), &ConfigDir::at("/nowhere"))
}

/// The usage error parse gives argv, as clap words it, with its exit status.
fn refused(argv: &[&str]) -> (String, i32) {
    match parse(argv) {
        Ok(command) => panic!("{argv:?} parsed: {command:?}"),
        Err(e) => (e.to_string(), e.exit_code()),
    }
}

fn run(argv: &[&str]) -> RunArgs {
    match parse(&[&["run"][..], argv].concat()) {
        Ok(Command::Run(args)) => args,
        other => panic!("{argv:?}: {other:?}"),
    }
}

fn resume(argv: &[&str]) -> ResumeArgs {
    match parse(&[&["resume"][..], argv].concat()) {
        Ok(Command::Resume(args)) => args,
        other => panic!("{argv:?}: {other:?}"),
    }
}

fn pair(a: &str, b: &str) -> (String, String) {
    (a.to_string(), b.to_string())
}

#[test]
fn a_run_with_nothing_but_its_task_has_every_flag_unset() {
    let args = run(&["--", "Add a subtract function"]);
    assert_eq!(args.task.as_deref(), Some("Add a subtract function"));
    assert_eq!((args.spec, args.no_pr, args.target), (None, false, Target::default()));
    assert_eq!(args.settings, Settings::default());
    let starts = Starts {
        workflow: "default".into(),
        workflow_file: None,
        worktree: false,
        quality_gate: false,
        watch_pr: false,
        no_watch_pr: false,
        answer_reviews: false,
        no_answer_reviews: false,
        review_bots: vec![],
    };
    assert_eq!(args.starts, starts);
}

#[test]
fn run_id_takes_only_an_id_of_new_run_ids_format_and_is_not_in_the_help() {
    assert_eq!(run(&["t"]).run_id, None);
    assert_eq!(run(&["--run-id", "20261103-142233-a1b2c3", "t"]).run_id.as_deref(), Some("20261103-142233-a1b2c3"));
    for bad in ["20261103-142233-A1B2C3", "20261103-142233-a1b2c", "2026110-142233-a1b2c3", "../x", "x", ""] {
        let (message, status) = refused(&["run", "--run-id", bad, "t"]);
        assert!(message.contains("expected a run id such as 20261029-142233-a1b2c3"), "{bad}: {message}");
        assert_eq!(status, 2, "{bad}");
    }
    let help = parse(&["run", "--help"]).unwrap_err().to_string();
    assert!(!help.contains("--run-id"), "{help}");
}

#[test]
fn every_flag_of_run() {
    let args = run(&[
        "--machine",
        "box",
        "--cwd",
        "/p",
        "--max-rounds",
        "4",
        "--timeout",
        "90",
        "--permission-mode",
        "plan",
        "--model",
        "m",
        "--spec-model",
        "s",
        "--review-model",
        "r",
        "--role-model",
        "build=b",
        "--role-model",
        "build=b2",
        "--agent",
        "codex",
        "--role-agent",
        "review=agy",
        "--max-quality-rounds",
        "2",
        "--workflow-file",
        "/w.toml",
        "--worktree",
        "--quality-gate",
        "local",
        "--spec",
        "/s.md",
        "--no-pr",
        "task",
    ]);
    assert_eq!(args.target, Target { machine: Some("box".into()), cwd: Some("/p".into()), acp: false });
    assert_eq!(args.target.flags(), ["--machine", "box", "--cwd", "/p"]);
    let s = &args.settings;
    assert_eq!((s.max_rounds, s.timeout, s.max_quality_rounds), (Some(4), Some(90), Some(2)));
    assert_eq!(
        (s.permission_mode.as_deref(), s.model.as_deref(), s.agent.as_deref()),
        (Some("plan"), Some("m"), Some("codex"))
    );
    assert_eq!(s.label_models, [pair("spec", "s"), pair("review", "r")]);
    assert_eq!(s.role_model, [pair("build", "b"), pair("build", "b2")]);
    assert_eq!(s.role_agent, [pair("review", "agy")]);
    assert_eq!((args.starts.workflow_file.as_deref(), args.starts.worktree), (Some("/w.toml"), true));
    assert!(args.starts.quality_gate);
    assert_eq!((args.spec.as_deref(), args.no_pr, args.task.as_deref()), (Some("/s.md"), true, Some("task")));
}

#[test]
fn a_runs_argv_parses_back_to_the_same_run() {
    let flagged = [
        "--machine",
        "box",
        "--cwd",
        "/p",
        "--max-rounds",
        "4",
        "--timeout",
        "-1",
        "--permission-mode",
        "",
        "--model=-m",
        "--build-model",
        "b",
        "--role-model",
        "build=b",
        "--role-model",
        "build=b2",
        "--agent",
        "codex",
        "--role-agent",
        "review=agy",
        "--max-quality-rounds",
        "2",
        "--max-watch-fixes",
        "0",
        "--workflow-file",
        "/w.toml",
        "--worktree",
        "--quality-gate",
        "local",
        "--watch-pr",
        "--spec",
        "/s.md",
        "--run-id",
        "20261029-142233-a1b2c3",
        "--",
        "-a task",
    ];
    let cases: [&[&str]; 4] =
        [&flagged, &["task"], &["--spec", "/s.md", "--no-pr", "--no-watch-pr", "--workflow", "quick"], &["--acp", "t"]];
    for argv in cases {
        let args = run(argv);
        let again = args.argv();
        assert_eq!(again[0], "run", "{argv:?}");
        assert_eq!(run(&again[1..].iter().map(String::as_str).collect::<Vec<_>>()), args, "{argv:?} gave {again:?}");
    }
}

#[test]
fn a_runs_argv_gives_each_value_in_the_word_of_its_flag() {
    let args = run(&["--cwd", "/p", "--max-rounds", "4", "--agent", "codex", "--spec", "/s.md", "--no-pr"]);
    let expected =
        ["run", "--cwd=/p", "--max-rounds=4", "--agent=codex", "--workflow=default", "--spec=/s.md", "--no-pr"];
    assert_eq!(args.argv(), expected);
}

#[test]
fn watch_pr_on_run_drain_and_resume() {
    assert!(run(&["--watch-pr", "t"]).starts.watch_pr);
    assert!(!run(&["t"]).starts.watch_pr);
    let starts = run(&["--no-watch-pr", "t"]).starts;
    assert_eq!((starts.watch_pr, starts.no_watch_pr), (false, true));
    // Whether the run watches, and so takes the limit, is its workflow's to say: new_state checks it.
    assert_eq!(run(&["--max-watch-fixes", "2", "t"]).settings.max_watch_fixes, Some(2));
    match parse(&["drain", "--watch-pr"]) {
        Ok(Command::Drain(args)) => assert!(args.run.starts.watch_pr),
        other => panic!("{other:?}"),
    }
    let args = resume(&["a1b2c3", "--watch-pr"]);
    assert_eq!((args.watch_pr, args.no_watch_pr), (true, false));
    let args = resume(&["a1b2c3", "--no-watch-pr"]);
    assert_eq!((args.watch_pr, args.no_watch_pr), (false, true));
    assert_eq!(run(&["--watch-pr", "--max-watch-fixes", "0", "t"]).settings.max_watch_fixes, Some(0));
    assert_eq!(resume(&["a1b2c3", "--max-watch-fixes", "5"]).settings.max_watch_fixes, Some(5));
}

#[test]
fn answer_reviews_on_run_drain_and_resume() {
    let starts = run(&["--watch-pr", "--answer-reviews", "t"]).starts;
    assert_eq!((starts.answer_reviews, starts.no_answer_reviews), (true, false));
    let starts = run(&["--no-answer-reviews", "t"]).starts;
    assert_eq!((starts.answer_reviews, starts.no_answer_reviews), (false, true));
    // Whether the run watches is its workflow's to say: new_state checks it.
    assert!(run(&["--answer-reviews", "t"]).starts.answer_reviews);
    match parse(&["drain", "--answer-reviews"]) {
        Ok(Command::Drain(args)) => assert!(args.run.starts.answer_reviews),
        other => panic!("{other:?}"),
    }
    let args = resume(&["a1b2c3", "--answer-reviews"]);
    assert_eq!((args.answer_reviews, args.no_answer_reviews), (true, false));
    let args = resume(&["a1b2c3", "--no-answer-reviews"]);
    assert_eq!((args.answer_reviews, args.no_answer_reviews), (false, true));
}

#[test]
fn review_bot_repeats_on_run_drain_and_resume_and_each_help_lists_it() {
    let bots = |given: &[&str]| given.iter().map(|b| b.to_string()).collect::<Vec<_>>();
    let starts =
        run(&["--review-bot", "copilot-pull-request-reviewer", "--review-bot", "coderabbitai[bot]", "t"]).starts;
    assert_eq!(starts.review_bots, bots(&["copilot-pull-request-reviewer", "coderabbitai[bot]"]));
    match parse(&["drain", "--review-bot", "a", "--review-bot", "b"]) {
        Ok(Command::Drain(args)) => assert_eq!(args.run.starts.review_bots, bots(&["a", "b"])),
        other => panic!("{other:?}"),
    }
    assert_eq!(resume(&["a1b2c3", "--review-bot", "a"]).review_bots, bots(&["a"]));
    assert!(resume(&["a1b2c3"]).review_bots.is_empty());
    for command in ["run", "drain", "resume"] {
        let help = parse(&[command, "--help"]).unwrap_err().to_string();
        assert!(help.contains("--review-bot <LOGIN>"), "{command}: {help}");
    }
}

#[test]
fn a_blank_review_bot_is_a_usage_error_on_run_drain_and_resume() {
    let commands: [&[&str]; 3] = [&["run", "t"], &["drain", "--dry-run"], &["resume", "a1b2c3"]];
    for command in commands {
        for login in ["", "  "] {
            let argv = [command, &["--review-bot", login]].concat();
            let (message, status) = refused(&argv);
            let why = format!("invalid value '{login}' for '--review-bot <LOGIN>': it is blank; name a bot's login");
            assert!(message.contains(&why), "{argv:?}: {message}");
            assert_eq!(status, 2, "{argv:?}");
        }
    }
}

#[test]
fn every_flag_of_resume() {
    let args = resume(&["a1b2c3", "--force", "--quality-gate", "local", "--max-rounds", "5"]);
    assert_eq!((args.run_ref.as_str(), args.force, args.quality_gate), ("a1b2c3", true, true));
    assert_eq!((args.no_quality_gate, args.settings.max_rounds), (false, Some(5)));
    assert!(resume(&["a1b2c3", "--no-quality-gate"]).no_quality_gate);
    // An abbreviation that names one flag is that flag.
    assert_eq!(resume(&["a1b2c3", "--max-r", "2"]).settings.max_rounds, Some(2));
}

#[test]
fn a_workflow_by_name_is_one_the_configuration_offers() {
    let d = TempDir::new();
    std::fs::create_dir_all(d.join("workflows")).unwrap();
    std::fs::write(d.join("workflows/mine.toml"), "").unwrap();
    let config = ConfigDir::at(&d.path());
    let parsed = parse_args(["run", "--workflow", "mine", "t"].map(OsString::from), &config);
    assert!(
        matches!(parsed, Ok(Command::Run(RunArgs { starts: Starts { ref workflow, .. }, .. })) if workflow == "mine")
    );
    let e = parse_args(["run", "--workflow", "theirs", "t"].map(OsString::from), &config).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::InvalidValue);
    // Where the directory cannot be listed, the built-in ones.
    std::fs::write(d.join("file"), "").unwrap();
    let config = ConfigDir::at(&d.join("file"));
    assert!(parse_args(["run", "--workflow", "default", "t"].map(OsString::from), &config).is_ok());
}

#[test]
fn usage_errors_exit_2_naming_the_problem() {
    let cases: &[(&[&str], &str)] = &[
        (&["run"], "a task, --spec FILE or --issue N is needed"),
        (&["resume", "a1b2c3", "--spec"], "unexpected argument '--spec' found; a resumed run keeps the spec it has"),
        (&["resume", "a1b2c3", "--spec", "x.md"], "a resumed run keeps the spec it has"),
        (&["run", "--machine", "box", "t"], "--cwd is required with --machine"),
        (&["resume", "a1b2c3", "--machine", "box", "--cwd", ""], "--cwd is required with --machine"),
        (&["run", "--max-rounds", "0", "t"], "--max-rounds must be at least 1"),
        (&["run", "--watch-pr", "--max-watch-fixes", "-1", "t"], "--max-watch-fixes must be at least 0"),
        (&["run", "--no-watch-pr", "--max-watch-fixes", "2", "t"], "does not apply with --no-watch-pr"),
        (&["drain", "--no-watch-pr", "--max-watch-fixes", "2", "dir"], "does not apply with --no-watch-pr"),
        (&["resume", "a1b2c3", "--no-watch-pr", "--max-watch-fixes", "2"], "does not apply with --no-watch-pr"),
        (&["run", "--no-watch-pr", "--answer-reviews", "t"], "--answer-reviews does not apply with --no-watch-pr"),
        (&["drain", "--no-watch-pr", "--answer-reviews", "dir"], "--answer-reviews does not apply with --no-watch-pr"),
        (
            &["resume", "a1b2c3", "--no-watch-pr", "--answer-reviews"],
            "--answer-reviews does not apply with --no-watch-pr",
        ),
        (&["run", "--answer-reviews", "--no-answer-reviews", "t"], "cannot be used with"),
        (&["run", "--issue", "1", "--spec", "x"], "'--issue <N>' cannot be used with '--spec <FILE>'"),
        (&["run", "--issue", "1", "task"], "'--issue <N>' cannot be used with '[task]'"),
        (&["run", "--issue", "0"], "--issue <N>"),
        (&["resume", "a1b2c3", "--max-rounds", "-1"], "--max-rounds must be at least 1"),
        (
            &["run", "--max-quality-rounds", "0", "--quality-gate", "local", "t"],
            "--max-quality-rounds must be at least 1",
        ),
        (&["run", "--max-quality-rounds", "2", "t"], "--max-quality-rounds needs --quality-gate"),
        (
            &["resume", "a1b2c3", "--max-quality-rounds", "2", "--no-quality-gate"],
            "does not apply with --no-quality-gate",
        ),
        (&["run", "--role-model", "build", "t"], "expected ROLE=MODEL, not \"build\""),
        (&["run", "--role-model", "=m", "t"], "expected ROLE=MODEL"),
        (
            &["run", "--role-agent", "build", "t"],
            "expected ROLE=KIND, where KIND is one of agy, claude, codex, opencode, pi; not \"build\"",
        ),
        (
            &["run", "--role-agent", "build=vim", "t"],
            "agent vim is not a harness this orchestrator supports; it takes agy, claude, codex, opencode, pi",
        ),
        (
            &["run", "--role-agent", "build=gemini", "t"],
            "agent gemini is not a harness this orchestrator supports any more; agy replaced it",
        ),
        (
            &["run", "--agent", "vim", "t"],
            "agent vim is not a harness this orchestrator supports; it takes agy, claude, codex, opencode, pi",
        ),
        (
            &["run", "--agent", "gemini", "t"],
            "agent gemini is not a harness this orchestrator supports any more; agy replaced it",
        ),
        (&["run", "--max-rounds", "two", "t"], "two"),
        (&["run", "--workflow", "default", "--workflow-file", "/w.toml", "t"], "--workflow-file"),
        (&["resume", "a1b2c3", "--quality-gate", "local", "--no-quality-gate"], "--no-quality-gate"),
        (&["run", "--no-pr", "--watch-pr", "t"], "--watch-pr"),
        (&["resume", "a1b2c3", "--watch-pr", "--no-watch-pr"], "--no-watch-pr"),
        (&["run", "--watch-pr", "--no-watch-pr", "t"], "--no-watch-pr"),
        (&["resume"], "RUN"),
        (&["list", "--pr-state"], "--pr-state needs --json"),
        (&["show"], "RUN"),
        (&["list", "--model", "sonnet"], "--model"),
    ];
    for (argv, why) in cases {
        let (message, status) = refused(argv);
        assert!(message.contains(why), "{argv:?}: {message}");
        assert_eq!(status, 2, "{argv:?}");
    }
}

#[test]
fn a_blank_task_is_a_usage_error_naming_it() {
    for blank in ["", "   ", "\t\n"] {
        for argv in [&["run", blank][..], &["run", "--", blank], &["run", "--spec", "/s.md", blank]] {
            let (message, status) = refused(argv);
            assert!(message.contains("for '[task]': it is blank; say what to build"), "{argv:?}: {message}");
            assert_eq!(status, 2, "{argv:?}");
        }
    }
}

#[test]
fn a_blank_run_is_a_usage_error_naming_it() {
    for command in ["show", "close", "forget", "resume", "refresh"] {
        for blank in ["", "  ", "\t\n"] {
            let (message, status) = refused(&[command, blank]);
            // clap writes a required argument as <RUN>, an optional one as [RUN].
            let why = "RUN: it is blank; give the run id, or the six-character key at its end";
            assert!(message.replace(['<', '>', '[', ']', '\''], "").contains(why), "{command} {blank:?}: {message}");
            assert_eq!(status, 2, "{command} {blank:?}");
        }
    }
}

#[test]
fn a_run_of_a_spec_needs_no_task() {
    let args = run(&["--spec", "/s.md"]);
    assert_eq!((args.spec.as_deref(), args.task), (Some("/s.md"), None));
}

#[test]
fn help_exits_0_and_no_arguments_print_it() {
    for argv in [&["--help"][..], &["run", "--help"], &["resume", "-h"]] {
        let e = parse(argv).unwrap_err();
        assert_eq!((e.kind(), e.exit_code()), (ErrorKind::DisplayHelp, 0), "{argv:?}");
    }
    let e = parse(&["run", "--help"]).unwrap_err().to_string();
    for flag in ["--worktree", "--quality-gate", "--build-model", "--role-agent", "--no-pr", "--spec"] {
        assert!(e.contains(flag), "{flag}");
    }
    let e = parse(&[]).unwrap_err();
    assert_eq!(e.kind(), ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand);
    assert!(e.to_string().contains("resume"));
}

#[test]
fn version_exits_0_with_the_engines_version() {
    for argv in [&["--version"][..], &["-V"]] {
        let e = parse(argv).unwrap_err();
        assert_eq!((e.kind(), e.exit_code()), (ErrorKind::DisplayVersion, 0), "{argv:?}");
        assert_eq!(e.to_string(), format!("octoflow {}\n", env!("CARGO_PKG_VERSION")), "{argv:?}");
    }
}

// -- Usage errors and what each command takes ------------------------------------------------------------------------

#[test]
fn machine_requires_cwd() {
    for argv in [
        &["run", "task", "--machine", "remote"][..],
        &["resume", "a1b2c3", "--machine", "m"],
        &["list", "--machine", "m"],
    ] {
        assert!(refused(argv).0.contains("--cwd is required with --machine"), "{argv:?}");
    }
}

#[test]
fn max_rounds_must_be_positive() {
    assert_eq!(refused(&["run", "task", "--max-rounds", "0"]).1, 2);
}

#[test]
fn model_flags_are_run_only() {
    let (message, status) = refused(&["list", "--model", "sonnet"]);
    assert!(message.contains("--model"), "{message}");
    assert_eq!(status, 2);
}

#[test]
fn unknown_workflow_is_a_usage_error() {
    let (message, status) = refused(&["run", "task", "--workflow", "nope"]);
    assert!(message.contains("invalid value 'nope' for '--workflow"), "{message}");
    assert!(message.contains("[possible values: default, design, peer-review, product-team, quick]"), "{message}");
    assert_eq!(status, 2);
}

#[test]
fn flags_of_how_a_run_starts_are_run_only() {
    // A resumed run keeps its workflow and where it works.
    for flag in [&["--workflow", "default"][..], &["--workflow-file", "/w.toml"], &["--worktree"]] {
        let argv: Vec<&str> = ["resume", "a1b2c3"].iter().chain(flag).copied().collect();
        let (message, status) = refused(&argv);
        assert!(message.contains(&format!("unexpected argument '{}'", flag[0])), "{message}");
        assert_eq!(status, 2);
    }
}

#[test]
fn resume_takes_no_pr_without_the_flags_of_a_pull_request() {
    assert!(!resume(&["a1b2c3"]).no_pr);
    assert!(resume(&["a1b2c3", "--no-pr"]).no_pr);
    assert!(parse(&["resume", "--help"]).unwrap_err().to_string().contains("--no-pr"));
    for flag in ["--watch-pr", "--answer-reviews"] {
        let (message, status) = refused(&["resume", "a1b2c3", "--no-pr", flag]);
        assert!(message.contains(flag) && message.contains("cannot be used with"), "{message}");
        assert_eq!(status, 2);
    }
}

#[test]
fn bad_workflow_file_flags() {
    for argv in [
        &["run", "task", "--role-model", "tests"][..],
        &["run", "task", "--workflow", "default", "--workflow-file", "x.toml"],
    ] {
        assert_eq!(refused(argv).1, 2, "{argv:?}");
    }
}

#[test]
fn a_task_or_spec_is_needed() {
    let (message, status) = refused(&["run"]);
    assert!(message.contains("a task, --spec FILE or --issue N is needed"), "{message}");
    // The run command's usage, not the program's.
    assert!(message.contains("Usage: octoflow run"), "{message}");
    assert_eq!(status, 2);
}

#[test]
fn a_refused_flag_value_shows_the_usage_of_its_subcommand() {
    for argv in [
        &["run", "--max-rounds", "0", "x"][..],
        &["run", "--max-quality-rounds", "0", "x"],
        &["run", "--max-watch-fixes", "-1", "x"],
        &["run", "--machine", "box", "x"],
        &["drain", "--jobs", "2"],
        &["resume", "a1b2c3", "--max-rounds", "0"],
        &["list", "--machine", "box"],
    ] {
        let (message, status) = refused(argv);
        assert!(message.contains(&format!("Usage: octoflow {}", argv[0])), "{argv:?}: {message}");
        assert_eq!(status, 2, "{argv:?}");
    }
}

#[test]
fn resume_takes_no_spec() {
    // Not even as an abbreviation of --spec-model, which an abbreviating parser would otherwise make of it.
    let spec = "--spec=/s.md";
    for flags in [&["--spec", "spec.md"][..], &["--spec"], &[spec]] {
        let argv: Vec<&str> = ["resume", "a1b2c3"].iter().chain(flags).copied().collect();
        let (message, status) = refused(&argv);
        assert!(message.contains("unexpected argument '--spec' found;"), "{flags:?}: {message}");
        assert_eq!(status, 2);
    }
    assert_eq!(resume(&["a1b2c3", "--spec-model", "opus"]).settings.label_models, [pair("spec", "opus")]);
    assert_eq!(run(&["t", "--spec-model", "opus"]).settings.label_models, [pair("spec", "opus")]);
}

#[test]
fn run_help_lists_spec_and_worktree() {
    let help = parse(&["run", "--help"]).unwrap_err().to_string();
    assert!(help.contains("--spec <FILE>") && help.contains("--worktree"), "{help}");
}

#[test]
fn unknown_kinds_are_usage_errors() {
    let argvs: [&[&str]; 5] = [
        &["run", "task", "--agent", "cursor"],
        &["resume", "a1b2c3", "--agent", "cursor"],
        &["run", "task", "--role-agent", "review=cursor"],
        &["resume", "a1b2c3", "--role-agent", "review"],
        &["run", "task", "--role-agent", "=pi"],
    ];
    for argv in argvs {
        let (message, status) = refused(argv);
        assert!(message.contains("agy, claude, codex, opencode, pi"), "{argv:?}: {message}");
        assert_eq!(status, 2);
    }
}

#[test]
fn an_unknown_quality_gate_is_refused_by_name_whether_a_typo_or_an_old_jenkins_job() {
    for gate in ["bogus", "folder/job", "/local", ""] {
        let argvs: [&[&str]; 3] = [
            &["run", "--quality-gate", gate, "t"],
            &["drain", "--quality-gate", gate, "dir"],
            &["resume", "a1b2c3", "--quality-gate", gate],
        ];
        let why = format!(
            "unknown quality gate {gate:?}: local is the only one (the Jenkins gate, which took a job name, was \
             removed in 0.72.0)"
        );
        for argv in argvs {
            let (message, status) = refused(argv);
            assert!(message.contains(&why), "{argv:?}: {message}");
            assert_eq!(status, 2, "{argv:?}");
        }
    }
}

#[test]
fn quality_flag_checks() {
    let argvs: [&[&str]; 7] = [
        &["run", "t", "--quality-gate", "folder/job", "--max-quality-rounds", "0"],
        &["run", "t", "--max-quality-rounds", "2"],
        &["run", "t", "--quality-gate", "/folder/"],
        &["resume", "a1b2c3", "--quality-gate", "/folder/"],
        &["resume", "a1b2c3", "--quality-gate", "local", "--no-quality-gate"],
        &["resume", "a1b2c3", "--no-quality-gate", "--max-quality-rounds", "2"],
        &["resume", "a1b2c3", "--max-quality-rounds", "0"],
    ];
    for argv in argvs {
        assert_eq!(refused(argv).1, 2, "{argv:?}");
    }
    let args = run(&["t", "--quality-gate", "local", "--max-quality-rounds", "2"]);
    assert_eq!((args.starts.quality_gate, args.settings.max_quality_rounds), (true, Some(2)));
}

#[test]
fn the_commands_about_runs_and_workflows() {
    let target = Target { machine: Some("m".into()), cwd: Some("~/p".into()), acp: false };
    let cases: [(&[&str], Command); 10] = [
        (&["list"], Command::Runs(Target::default(), RunsCommand::List { json: false, pr_state: false })),
        (
            &["list", "--json", "--pr-state", "--machine", "m", "--cwd", "~/p"],
            Command::Runs(target.clone(), RunsCommand::List { json: true, pr_state: true }),
        ),
        (&["metrics"], Command::Runs(Target::default(), RunsCommand::Metrics)),
        (&["show", "a1b2c3"], Command::Runs(Target::default(), RunsCommand::Show("a1b2c3".into()))),
        (&["prune", "--dry-run"], Command::Runs(Target::default(), RunsCommand::Prune { dry_run: true })),
        (
            &["close", "--cwd", "~/p", "a1b2c3"],
            Command::Close {
                target: Target { machine: None, cwd: Some("~/p".into()), acp: false },
                run_ref: Some("a1b2c3".into()),
                dry_run: false,
            },
        ),
        (
            &["forget", "--all", "--dry-run"],
            Command::Forget { target: Target::default(), run_ref: None, dry_run: true },
        ),
        (
            &["forget", "a1b2c3", "--machine", "m", "--cwd", "~/p"],
            Command::Forget { target: target.clone(), run_ref: Some("a1b2c3".into()), dry_run: false },
        ),
        (&["workflows"], Command::Workflows(None)),
        (&["workflows", "quick"], Command::Workflows(Some("quick".into()))),
    ];
    for (argv, command) in cases {
        assert_eq!(parse(argv).unwrap(), command, "{argv:?}");
    }
    assert_eq!(parse(&["workflows"]).unwrap().target(), None);
    // workflows names no project.
    assert!(refused(&["workflows", "--cwd", "/p"]).0.contains("--cwd"));
}

// -- The flags each command's help names -----------------------------------------------------------------------------

/// The flags text names, as cli.json's lists were found: each long flag (two hyphens, lowercase words
/// joined by hyphens) or -h that stands alone, not part of a longer word.
fn flags_in(text: &str) -> std::collections::BTreeSet<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
    text.split(|c: char| !word(c))
        .filter(|w| {
            let long = w.strip_prefix("--").is_some_and(|rest| {
                rest.starts_with(|c: char| c.is_ascii_lowercase())
                    && rest.ends_with(|c: char| c.is_ascii_lowercase())
                    && rest.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            });
            long || *w == "-h"
        })
        .map(String::from)
        .collect()
}

#[test]
fn each_help_names_the_flags_cli_json_records() {
    let recorded = crate::test_support::oracle("cli.json");
    let names = |key: &str| -> Vec<String> {
        recorded.get(key).and_then(Value::as_array).expect("cli.json lists them").iter().map(Value::text).collect()
    };
    let commands = names("commands");
    let flags = recorded.get("flags").and_then(Value::as_object).expect("cli.json has the flags");
    let p = parser(&ConfigDir::at("/nowhere"));
    let subcommands: Vec<String> = p.get_subcommands().map(|c| c.get_name().to_string()).collect();
    // The program's own help, then each command's.
    for (name, argv) in std::iter::once(("", vec!["--help"]))
        .chain(subcommands.iter().map(|c| (c.as_str(), vec![c.as_str(), "--help"])))
    {
        let help = parse(&argv).unwrap_err().to_string();
        let mut expected: std::collections::BTreeSet<String> = flags
            .get(name)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("cli.json has no command {name}"))
            .iter()
            .map(Value::text)
            .collect();
        // Flags added since cli.json was recorded: --version (run-usability/01), doctor's --setup-gate and the
        // --quality-gate its help names (doctor-gate-setup/01), close's --all and --dry-run (close-all-runs/01),
        // doctor's --pin-gate (gate-pin-follows/04), drain's --jobs (parallel-drain/02) and --issues, whose help names
        // run's --issue (run-from-issue/02).
        if name.is_empty() {
            expected.insert("--version".into());
        }
        if name == "doctor" {
            expected.extend(["--setup-gate".into(), "--quality-gate".into(), "--pin-gate".into()]);
        }
        if name == "close" {
            expected.extend(["--all".into(), "--dry-run".into()]);
        }
        if name == "drain" {
            expected.extend(["--jobs".into(), "--issues".into(), "--issue".into()]);
        }
        // --permission-mode's help names agy's flags, which replaced gemini's (GitHub issue #125).
        if expected.remove("--approval-mode") {
            expected.extend(["--mode".into(), "--dangerously-skip-permissions".into()]);
        }
        assert_eq!(flags_in(&help), expected, "{name:?}'s help:\n{help}");
    }
    // cli.json's gui is no command of this program.
    let missing: Vec<&str> =
        commands.iter().map(String::as_str).filter(|c| !subcommands.iter().any(|p| p == c) && *c != "gui").collect();
    assert_eq!(missing, Vec::<&str>::new());
    assert!(subcommands.iter().all(|c| commands.contains(c)), "{subcommands:?}");
}

#[test]
fn a_flag_given_twice_takes_the_last() {
    let args =
        run(&["--cwd", "/a", "--max-rounds", "2", "--cwd", "/b", "--max-rounds", "3", "--no-pr", "--no-pr", "t"]);
    assert_eq!((args.target.cwd.as_deref(), args.settings.max_rounds, args.no_pr), (Some("/b"), Some(3), true));
    let show = parse(&["show", "--machine", "a", "--machine", "b", "--cwd", "/p", "x"]).unwrap();
    assert_eq!(show.target().and_then(|t| t.machine.as_deref()), Some("b"));
    assert!(matches!(parse(&["list", "--json", "--json"]), Ok(Command::Runs(_, RunsCommand::List { json: true, .. }))));
}

#[test]
fn serve_takes_each_origin_given() {
    let serve = |origins: &[&str]| Command::Serve {
        origins: origins.iter().map(|o| o.to_string()).collect(),
        run_program: None,
        until_stdin_closes: false,
    };
    assert_eq!(parse(&["serve"]).unwrap(), serve(&[]));
    let both = parse(&["serve", "--origin", "tauri://localhost", "--origin=http://localhost:1420"]).unwrap();
    assert_eq!(both, serve(&["tauri://localhost", "http://localhost:1420"]));
    // An abbreviation of a long flag is that flag.
    assert_eq!(parse(&["serve", "--or", "x"]).unwrap(), serve(&["x"]));
    assert_eq!(parse(&["serve", "--origin"]).unwrap_err().exit_code(), 2);
    assert_eq!(parse(&["serve", "x"]).unwrap_err().exit_code(), 2);
    assert_eq!(parse(&["serve", "--cwd", "/p"]).unwrap_err().exit_code(), 2);
}

#[test]
fn serve_takes_the_program_its_runs_start_by() {
    let given = parse(&["serve", "--origin", "tauri://localhost", "--run-program", "/home/u/Octoflow.AppImage"]);
    let expected = Command::Serve {
        origins: vec!["tauri://localhost".to_string()],
        run_program: Some("/home/u/Octoflow.AppImage".to_string()),
        until_stdin_closes: false,
    };
    assert_eq!(given.unwrap(), expected);
    assert_eq!(parse(&["serve", "--run-program"]).unwrap_err().exit_code(), 2);
    assert_eq!(parse(&["serve", "--run-program="]).unwrap_err().exit_code(), 2);
    let help = parse(&["serve", "--help"]).unwrap_err().to_string();
    assert!(!help.contains("--run-program"), "the app's flag is hidden:\n{help}");
}

#[test]
fn serve_stops_at_the_end_of_its_standard_input_only_when_asked() {
    let asked = parse(&["serve", "--until-stdin-closes", "--origin", "tauri://localhost"]).unwrap();
    assert!(matches!(asked, Command::Serve { until_stdin_closes: true, .. }), "{asked:?}");
    assert!(matches!(parse(&["serve"]).unwrap(), Command::Serve { until_stdin_closes: false, .. }));
    let help = parse(&["serve", "--help"]).unwrap_err().to_string();
    assert!(!help.contains("--until-stdin-closes"), "the app's flag is hidden:\n{help}");
}

// -- How the help reads ----------------------------------------------------------------------------------------------

/// Every command, the program's own first, each with its subcommands.
fn every_command(p: &clap::Command) -> Vec<&clap::Command> {
    std::iter::once(p).chain(p.get_subcommands().flat_map(every_command)).collect()
}

/// Each help, short and long, of command and every command under it, as [command name, help].
fn every_help(command: &mut clap::Command) -> Vec<(String, String)> {
    let name = command.get_name().to_string();
    let mut helps =
        vec![(name.clone(), command.render_help().to_string()), (name, command.render_long_help().to_string())];
    for sub in command.get_subcommands_mut() {
        helps.extend(every_help(sub));
    }
    helps
}

#[test]
fn help_wraps_to_the_terminal_width() {
    let mut p = parser(&ConfigDir::at("/nowhere")).term_width(80);
    p.build();
    for (name, help) in every_help(&mut p) {
        for line in help.lines() {
            // A line may run over only when it is one word, such as a long path, that cannot be broken.
            let one_word = line.split_whitespace().count() == 1;
            assert!(line.chars().count() <= 80 || one_word, "{name}'s help has a line over 80 columns:\n{line}");
        }
    }
}

#[test]
fn each_description_starts_with_a_capital() {
    let p = parser(&ConfigDir::at("/nowhere"));
    let lowercase = |text: Option<&clap::builder::StyledStr>| {
        text.is_some_and(|t| t.to_string().starts_with(|c: char| c.is_lowercase()))
    };
    for command in every_command(&p) {
        let name = command.get_name();
        assert!(!lowercase(command.get_about()) && !lowercase(command.get_long_about()), "{name}'s description");
        for arg in command.get_arguments() {
            let id = arg.get_id();
            assert!(!lowercase(arg.get_help()) && !lowercase(arg.get_long_help()), "{name} {id}'s description");
        }
    }
}

#[test]
fn forget_takes_a_run_or_all_and_not_both() {
    assert_eq!(refused(&["forget", "--all", "a1b2c3"]).1, 2);
    assert_eq!(refused(&["forget"]).1, 2);
    let one = parse(&["forget", "a1b2c3"]).unwrap();
    assert_eq!(one, Command::Forget { target: Target::default(), run_ref: Some("a1b2c3".into()), dry_run: false });
}

#[test]
fn issue_takes_the_issue_number_in_place_of_a_task() {
    let args = run(&["--issue", "42"]);
    assert_eq!((args.issue, args.task, args.spec), (Some(42), None, None));
    assert_eq!(run(&["t"]).issue, None);
}
