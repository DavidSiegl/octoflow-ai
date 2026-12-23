//! POST /run's body and the command it is.

use super::*;

fn parsed(body: &str) -> Result<RunRequest, String> {
    RunRequest::parse(body.as_bytes())
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

/// A request for a run of task with every flag left to `run`.
fn asking(task: &str) -> RunRequest {
    RunRequest {
        task: TaskSource::Text(task.into()),
        workflow: None,
        agent: None,
        model: None,
        role_agents: vec![],
        role_models: vec![],
        permission_mode: None,
        no_pr: false,
        worktree: false,
        quality_gate: false,
        watch_pr: None,
        answer_reviews: None,
    }
}

#[test]
fn a_body_with_only_its_task_leaves_every_flag_to_run() {
    assert_eq!(parsed(r#"{"task": "t"}"#), Ok(asking("t")));
    let nulls = r#"{"task": "t", "issue": null, "workflow": null, "agent": null, "model": null, "role_agents": null,
                    "role_models": null, "permission_mode": null, "no_pr": null, "worktree": null,
                    "quality_gate": null, "watch_pr": null, "answer_reviews": null}"#;
    assert_eq!(parsed(nulls), Ok(asking("t")));
}

#[test]
fn every_field_of_a_body() {
    let body = r#"{"task": "t", "workflow": "quick", "agent": "pi", "model": "m",
                   "role_agents": {"review": "codex", "build": "agy"}, "role_models": {"spec": "s"},
                   "permission_mode": "acceptEdits", "no_pr": false, "worktree": false, "quality_gate": true,
                   "watch_pr": true, "answer_reviews": true}"#;
    let expected = RunRequest {
        task: TaskSource::Text("t".into()),
        workflow: Some("quick".into()),
        agent: Some("pi".into()),
        model: Some("m".into()),
        role_agents: pairs(&[("review", "codex"), ("build", "agy")]),
        role_models: pairs(&[("spec", "s")]),
        permission_mode: Some("acceptEdits".into()),
        no_pr: false,
        worktree: false,
        quality_gate: true,
        watch_pr: Some(true),
        answer_reviews: Some(true),
    };
    assert_eq!(parsed(body), Ok(expected));
}

#[test]
fn each_permission_mode_offered_is_taken_and_no_other() {
    for mode in PERMISSION_MODES {
        let body = format!(r#"{{"task": "t", "permission_mode": "{mode}"}}"#);
        assert_eq!(parsed(&body).map(|r| r.permission_mode), Ok(Some(mode.to_string())), "{mode}");
    }
    let why = "permission_mode must be one of default, acceptEdits, plan, bypassPermissions";
    // `run` takes these two, but the app does not offer them.
    for mode in [r#""auto""#, r#""dontAsk""#, r#""""#, r#""Default""#, "true", "[]"] {
        let body = format!(r#"{{"task": "t", "permission_mode": {mode}}}"#);
        assert_eq!(parsed(&body), Err(why.to_string()), "{mode}");
    }
}

#[test]
fn a_body_of_another_shape_is_refused_naming_what_is_wrong() {
    let cases = [
        ("", "the body must be a JSON object"),
        ("[]", "the body must be a JSON object"),
        ("\u{ff}", "the body must be a JSON object"),
        ("{}", "task or issue must be given: what to build"),
        (r#"{"task": null, "issue": null}"#, "task or issue must be given: what to build"),
        (r#"{"task": "t", "issue": 7}"#, "task cannot be given with issue: the issue is the task"),
        (r#"{"issue": 0}"#, "issue must be a whole number from 1"),
        (r#"{"issue": -7}"#, "issue must be a whole number from 1"),
        (r#"{"issue": 7.5}"#, "issue must be a whole number from 1"),
        (r#"{"issue": "7"}"#, "issue must be a whole number from 1"),
        (r#"{"task": 1}"#, "task must be a string that is not empty"),
        (r#"{"task": " \t\n"}"#, "task: it is blank; say what to build"),
        (r#"{"task": "t", "model": ""}"#, "model must be a string that is not empty"),
        (r#"{"task": "t", "agent": "vim"}"#, "agent vim is not a harness this orchestrator supports; it takes agy, claude, codex, opencode, pi"),
        (r#"{"task": "t", "agent": "gemini"}"#, "agent gemini is not a harness this orchestrator supports any more; agy replaced it"),
        (r#"{"task": "t", "no_pr": "yes"}"#, "no_pr must be true or false"),
        (r#"{"task": "t", "watch_pr": "yes"}"#, "watch_pr must be true or false"),
        (r#"{"task": "t", "no_pr": true, "watch_pr": true}"#, "watch_pr cannot be true with no_pr: a run without a pull request has none to watch"),
        (r#"{"task": "t", "quality_gate": "local"}"#, "quality_gate must be true or false"),
        (r#"{"task": "t", "answer_reviews": 1}"#, "answer_reviews must be true or false"),
        (r#"{"task": "t", "no_pr": true, "answer_reviews": true}"#, "answer_reviews cannot be true with no_pr: a run without a pull request has no reviews to answer"),
        (r#"{"task": "t", "watch_pr": false, "answer_reviews": true}"#, "answer_reviews cannot be true with watch_pr false: only a run that watches its pull request answers its reviews"),
        (r#"{"task": "t", "role_agents": {"build": "vim"}}"#, "role_agents build: agent vim is not a harness this orchestrator supports; it takes agy, claude, codex, opencode, pi"),
        (r#"{"task": "t", "role_agents": {"build": "gemini"}}"#, "role_agents build: agent gemini is not a harness this orchestrator supports any more; agy replaced it"),
        // Of several wrong fields, the first in the fields' order.
        (r#"{"task": "t", "role_agents": {"build": "vim"}, "workflow": ""}"#, "workflow must be a string that is not empty"),
        (r#"{"task": "t", "role_agents": ["build"]}"#, "role_agents must be an object of role to a string that is not empty"),
        (r#"{"task": "t", "role_agents": {"build": ""}}"#, "role_agents must be an object of role to a string that is not empty"),
        (r#"{"task": "t", "role_models": {"a=b": "m"}}"#, "role_models must be an object of role to a string that is not empty"),
        (r#"{"task": "t", "role_models": {"": "m"}}"#, "role_models must be an object of role to a string that is not empty"),
        (r#"{"task": "t", "role_models": {"build": ""}}"#, "role_models must be an object of role to a string that is not empty"),
        (r#"{"task": "t", "no_pr": 1, "permission_mode": "yes"}"#, "permission_mode must be one of default, acceptEdits, plan, bypassPermissions"),
        (r#"{"task": "t\u0000"}"#, "the body's strings must hold no NUL character, which no command's argument can"),
        (r#"{"task": "t", "role_models": {"b\u0000": "m"}}"#, "the body's strings must hold no NUL character, which no command's argument can"),
        (r#"{"task": "t", "spec": "/s.md"}"#,"unknown field \"spec\"; the fields are task, issue, workflow, agent, model, role_agents, role_models, permission_mode, no_pr, worktree, quality_gate, watch_pr, answer_reviews"),
    ];
    for (body, why) in cases {
        assert_eq!(parsed(body), Err(why.to_string()), "{body}");
    }
}

#[test]
fn the_command_is_run_with_the_id_the_target_and_each_flag_as_one_word_then_the_task() {
    let mut request = asking("-t");
    let target = ["--cwd".to_string(), "~/p".to_string()];
    assert_eq!(
        request.argv("/bin/o", "20261103-120000-abcdef", &target),
        ["/bin/o", "run", "--run-id=20261103-120000-abcdef", "--cwd", "~/p", "--", "-t"]
    );
    request = RunRequest {
        task: TaskSource::Text("t".into()),
        workflow: Some("w".into()),
        agent: Some("pi".into()),
        model: Some("--m".into()),
        role_agents: pairs(&[("b", "codex")]),
        role_models: pairs(&[("b", "x=y")]),
        permission_mode: Some("plan".into()),
        no_pr: true,
        worktree: true,
        quality_gate: true,
        watch_pr: Some(false),
        answer_reviews: Some(false),
    };
    assert_eq!(
        request.argv("o", "i", &[]),
        [
            "o",
            "run",
            "--run-id=i",
            "--workflow=w",
            "--agent=pi",
            "--model=--m",
            "--permission-mode=plan",
            "--role-agent=b=codex",
            "--role-model=b=x=y",
            "--no-pr",
            "--worktree",
            "--quality-gate=local",
            "--no-watch-pr",
            "--no-answer-reviews",
            "--",
            "t"
        ]
    );
}

#[test]
fn a_body_s_issue_is_the_run_s_issue_flag_in_place_of_a_task_and_keeps_the_interview() {
    let request = parsed(r#"{"task": null, "issue": 7, "worktree": true}"#).expect("a request");
    let argv = request.argv("o", "20261103-120000-abcdef", &["--cwd".to_string(), "/p".to_string()]);
    assert_eq!(argv[5..], ["--worktree", "--issue=7"]);
    let args = run_args(&argv);
    assert_eq!((args.task, args.issue, args.issue_as_spec), (None, Some(7), false));
}

#[test]
fn a_body_s_watch_pr_is_the_run_s_watch_flag_and_null_leaves_it_to_the_workflow() {
    let argv = |watch_pr| {
        let request = RunRequest { watch_pr, ..asking("t") };
        request.argv("o", "i", &[])[3..].to_vec()
    };
    assert_eq!(argv(Some(true)), ["--watch-pr", "--", "t"]);
    assert_eq!(argv(Some(false)), ["--no-watch-pr", "--", "t"]);
    assert_eq!(argv(None), ["--", "t"]);
    assert_eq!(parsed(r#"{"task": "t", "no_pr": true, "watch_pr": false}"#).map(|r| r.watch_pr), Ok(Some(false)));
}

#[test]
fn a_body_s_answer_reviews_is_the_run_s_answer_flag_and_null_leaves_it_to_the_workflow() {
    let argv = |answer_reviews| {
        let request = RunRequest { answer_reviews, ..asking("t") };
        request.argv("o", "i", &[])[3..].to_vec()
    };
    assert_eq!(argv(Some(true)), ["--answer-reviews", "--", "t"]);
    assert_eq!(argv(Some(false)), ["--no-answer-reviews", "--", "t"]);
    assert_eq!(argv(None), ["--", "t"]);
    // Not answering asks nothing of the pull request, so it goes with none, and with one not watched.
    for with in [r#""no_pr": true"#, r#""watch_pr": false"#] {
        let body = format!(r#"{{"task": "t", {with}, "answer_reviews": false}}"#);
        assert_eq!(parsed(&body).map(|r| r.answer_reviews), Ok(Some(false)), "{with}");
    }
}

/// What `run` reads argv, a command of RunRequest::argv, as.
fn run_args(argv: &[String]) -> crate::cli::args::RunArgs {
    let parsed = crate::cli::parse_args(argv[1..].iter().map(std::ffi::OsString::from), &ConfigDir::at("/nowhere"));
    let Ok(crate::cli::Command::Run(args)) = parsed else { panic!("not a run: {parsed:?}") };
    args
}

#[test]
fn run_reads_the_command_back_as_the_request() {
    let request = RunRequest {
        task: TaskSource::Text("--x".into()),
        workflow: Some("default".into()),
        agent: Some("pi".into()),
        model: Some("-m".into()),
        role_agents: pairs(&[("build", "codex")]),
        role_models: pairs(&[("review", "x=y")]),
        permission_mode: Some("bypassPermissions".into()),
        no_pr: false,
        worktree: true,
        quality_gate: true,
        watch_pr: Some(true),
        answer_reviews: Some(true),
    };
    let argv = request.argv("octoflow", "20261103-120000-abcdef", &["--cwd".to_string(), "/p".to_string()]);
    let args = run_args(&argv);
    assert_eq!((args.task.as_deref(), args.run_id.as_deref()), (Some("--x"), Some("20261103-120000-abcdef")));
    assert_eq!((args.no_pr, args.starts.worktree, args.starts.workflow.as_str()), (false, true, "default"));
    assert_eq!((args.starts.watch_pr, args.starts.no_watch_pr), (true, false));
    assert_eq!((args.starts.answer_reviews, args.starts.no_answer_reviews), (true, false));
    assert!(args.starts.quality_gate);
    assert_eq!((args.settings.agent.as_deref(), args.settings.model.as_deref()), (Some("pi"), Some("-m")));
    assert_eq!(
        (args.settings.role_agent, args.settings.role_model),
        (pairs(&[("build", "codex")]), pairs(&[("review", "x=y")]))
    );
    assert_eq!(args.settings.permission_mode.as_deref(), Some("bypassPermissions"));
    assert_eq!(args.target.cwd.as_deref(), Some("/p"));
}
