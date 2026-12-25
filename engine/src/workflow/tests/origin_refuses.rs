//! A run whose origin refuses the login in its URL, on real git: what the run says and saves of it; and that what is
//! hidden of a URL changes neither what is taken for an outage nor the advice after one.
//!
//! Not here: each way a URL holds a login, and each call that reaches origin (crate::host::origin_urls' tests).

use super::unpushed_commits::*;
use super::*;
use crate::host::fake::FakeClock;
use crate::host::tests::{host_refused_by_ssh, put, refusing_server};
use crate::interrupt::Interrupt;
use crate::origin_urls::without_logins;
use crate::pipeline::DEFAULT_WORKFLOW;
use crate::test_support::TempDir;
use crate::workflow::reaching_origin;

/// Assert that message, of the run of state, says that origin refused the login, and that neither it nor any file in
/// the run's directory holds the token.
fn assert_told_without_the_token(message: &str, state: &RunState) {
    assert!(message.contains("could not read Password for 'http://127.0.0.1"), "{message}");
    assert!(!message.contains("t0ken"), "{message}");
    let mut dirs = vec![std::path::PathBuf::from(state.dir())];
    let mut files = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).expect("the run's directory") {
            let path = entry.expect("an entry").path();
            if path.is_dir() {
                dirs.push(path);
                continue;
            }
            let text = std::fs::read(&path).expect("a file of the run's");
            assert!(!String::from_utf8_lossy(&text).contains("t0ken"), "{}", path.display());
            files += 1;
        }
    }
    assert!(files > 0);
}

#[test]
fn a_run_whose_fetch_is_refused_shows_and_saves_no_token_nor_does_its_resume() {
    let (mut bench, _) = project();
    let bin = TempDir::new();
    bench.repo.host = host_refused_by_ssh(&bin.path());
    let repo = &bench.repo;
    repo.git(&["remote", "set-url", "origin", &format!("http://t0ken@{}/o/r.git", refusing_server())]);
    let script: Script = vec![("spec", vec![speccing(|_| {})])];

    let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);
    assert_told_without_the_token(&failure(outcome), &state);

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);
    assert_told_without_the_token(&failure(outcome), &state);
}

#[test]
fn a_run_whose_push_is_refused_shows_and_saves_no_token() {
    let (mut bench, _) = project();
    let bin = TempDir::new();
    bench.repo.host = host_refused_by_ssh(&bin.path());
    let repo = &bench.repo;
    let url = format!("http://t0ken@{}/o/r.git", refusing_server());
    repo.git(&["remote", "set-url", "--push", "origin", &url]);
    let script: Script = vec![
        ("spec", vec![speccing(|_| {})]),
        ("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]),
        ("review", vec![approving()]),
    ];

    let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);

    assert_eq!(state.phase, "publish");
    assert_told_without_the_token(&failure(outcome), &state);
}

/// The error of a run that tried to reach origin until it gave up, or failed at once, each try failing with said.
fn told_after_every_try(said: &str) -> String {
    let (clock, told, interrupt) = (FakeClock::default(), Told::default(), Interrupt::new());
    let fails = || -> Result<(), OrchestratorError> { Err(OrchestratorError(said.to_string())) };
    reaching_origin(&clock, &told, &interrupt, fails).unwrap_err().0
}

#[test]
fn an_error_with_a_hidden_login_is_waited_out_and_advised_on_as_the_one_git_wrote() {
    for (url, said) in [
        ("https://user:p@ss@github.com/o/r.git", "fatal: unable to access 'https://ss@github.com/o/r.git/': timed out"),
        ("https://github.com:o/r.git", "fatal: unable to access 'https://github.com:o/r.git/': URL rejected"),
        ("https://user:s3/cret@github.com/r", "fatal: unable to access 'https://user:s3/cret@github.com/r/': rejected"),
        ("https://user:s3cret/r.git", "fatal: unable to access 'https://user:s3cret/r.git/': URL rejected"),
        ("https://github.com/o/r@2.git", "unable to access 'https://github.com/o/r@2.git/': returned error: 502"),
        (
            "https://github.com/o/r@2.git",
            "unable to access 'https://github.com/o/r@2.git/': The requested URL returned error: 403",
        ),
        (
            "ssh://user:s3cret@github.com/o/r.git",
            "user:s3cret@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
        ),
        (
            "git@github.com:o/r@2.git",
            "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
        ),
    ] {
        let shown = without_logins(said, &[url.to_string()]);
        let advice = |told: String, error: &str| told.strip_prefix(error).expect("the error first").to_string();
        assert_eq!(advice(told_after_every_try(&shown), &shown), advice(told_after_every_try(said), said), "{url}");
    }
}
