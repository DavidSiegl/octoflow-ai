//! A run whose origin refuses the login in its URL, on real git: what the run says and saves of it; and that what is
//! left out of an error changes neither what is taken for an outage nor the advice after one.
//!
//! Not here: each way a URL holds a login, and each call that reaches origin (crate::host::origin_urls' tests).

use super::pull_request::BRANCH;
use super::run_end_worktree::Project;
use super::unpushed_commits::*;
use super::watch::round;
use super::*;
use crate::host::fake::FakeClock;
use crate::host::tests::{commit_partial_submodule, host_refused_by_ssh, put, refusing_server};
use crate::interrupt::Interrupt;
use crate::local_gate::tests::Bench;
use crate::origin_failure::known_words;
use crate::pipeline::DEFAULT_WORKFLOW;
use crate::test_support::TempDir;
use crate::workflow::reaching_origin;

/// Logins of an origin that refuses each, with what transfer.credentialsInUrl is set to, by which git complains of a
/// password in a URL in words that name the user, and what the error says is wrong.
const LOGINS: [(&str, &str, &str); 3] = [
    ("t0ken", "allow", "could not read Password"),
    ("t0ken:pass", "warn", "Authentication failed"),
    ("t0ken:pass", "die", "uses plaintext credentials"),
];

/// Assert that message, of the run of state, says what is wrong, said, and that neither it nor any file in the run's
/// directory holds the token.
fn assert_told_without_the_token(message: &str, said: &str, state: &RunState) {
    assert!(message.contains(said), "{message}");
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

/// A project whose origin, or push URL of it with push, has login, with credentials_in_url set (LOGINS). The TempDir
/// holds its host's ssh.
fn project_refused(login: &str, credentials_in_url: &str, push: bool) -> (TempDir, Bench) {
    let (mut bench, _) = project();
    let bin = TempDir::new();
    bench.repo.host = host_refused_by_ssh(&bin.path());
    let url = format!("http://{login}@{}/o/r.git", refusing_server());
    let set_url = if push {
        &["remote", "set-url", "--push", "origin", &url][..]
    } else {
        &["remote", "set-url", "origin", &url]
    };
    bench.repo.git(set_url);
    bench.repo.git(&["config", "transfer.credentialsInUrl", credentials_in_url]);
    (bin, bench)
}

#[test]
fn a_run_whose_fetch_is_refused_shows_and_saves_no_token_nor_does_its_resume() {
    for (login, credentials_in_url, said) in LOGINS {
        let (_bin, bench) = project_refused(login, credentials_in_url, false);
        let repo = &bench.repo;
        let script: Script = vec![("spec", vec![speccing(|_| {})])];

        let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);
        assert_told_without_the_token(&failure(outcome), said, &state);

        let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);
        assert_told_without_the_token(&failure(outcome), said, &state);
    }
}

#[test]
fn a_run_whose_push_is_refused_shows_and_saves_no_token() {
    // git complains of no push URL, so that "die" is as "warn" here.
    for (login, credentials_in_url, said) in &LOGINS[..2] {
        let (_bin, bench) = project_refused(login, credentials_in_url, true);
        let repo = &bench.repo;
        let script: Script = vec![
            ("spec", vec![speccing(|_| {})]),
            ("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]),
            ("review", vec![approving()]),
        ];

        let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);

        let message = failure(outcome);
        assert_eq!(state.phase, "publish");
        assert_told_without_the_token(&message, said, &state);
    }
}

/// The project's own origin has no login; the submodule's, which git asks for what the reset is to check out, does.
#[test]
fn a_fix_round_whose_reset_goes_into_a_submodule_that_is_refused_shows_and_saves_no_token() {
    let mut p = Project::new();
    let bin = TempDir::new();
    p.repo.host = host_refused_by_ssh(&bin.path());
    p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &p.own()]);
    let url = format!("http://t0ken@{}/lib.git", refusing_server());
    let head = commit_partial_submodule(&p.repo, &p.own(), &url);
    p.repo.git(&["push", "--quiet", "origin", &format!("main:{BRANCH}")]);
    p.repo.git(&["config", "submodule.recurse", "true"]);
    p.play(&p.repo.path, &p.own(), vec![], |wf, told| {
        wf.state.watch_fixes = vec![round(&head, None)];

        let e = wf.open_fix_tree(&head).unwrap_err().to_string();

        assert!(e.contains(&format!("reset --quiet --hard {head}")), "{e}");
        assert_told_without_the_token(&e, "could not read Password", &wf.state);
        assert!(told.lines().iter().all(|line| !line.contains("t0ken")), "{:?}", told.lines());
    });
}

/// The error of a run that tried to reach origin until it gave up, or failed at once, each try failing with said.
fn told_after_every_try(said: &str) -> String {
    let (clock, told, interrupt) = (FakeClock::default(), Told::default(), Interrupt::new());
    let fails = || -> Result<(), OrchestratorError> { Err(OrchestratorError(said.to_string())) };
    reaching_origin(&clock, &told, &interrupt, fails).unwrap_err().0
}

#[test]
fn an_error_with_words_left_out_is_waited_out_and_advised_on_as_the_one_git_wrote() {
    for said in [
        "fatal: unable to access 'https://ss@github.com/o/r.git/': timed out",
        "fatal: unable to access 'https://user:s3cret/r.git/': URL rejected",
        "unable to access 'https://github.com/o/r@2.git/': The requested URL returned error: 403",
        "user:s3cret@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository.",
        "fatal: couldn't find remote ref main",
    ] {
        let shown = known_words(said, false);
        let advice = |told: String, error: &str| told.strip_prefix(error).expect("the error first").to_string();
        assert_eq!(advice(told_after_every_try(&shown), &shown), advice(told_after_every_try(said), said), "{said}");
    }
}

/// A setting for another URL has a token, as one has for private dependencies.
#[test]
fn an_origin_at_github_by_ssh_gets_its_advice_whatever_other_settings_hold() {
    let told = |settings: &[(&str, &str)]| {
        let (_bin, bench) = project_refused("t0ken", "allow", false);
        let repo = &bench.repo;
        repo.git(&["remote", "set-url", "origin", "git@github.com:o/r.git"]);
        for (name, value) in settings {
            repo.git(&["config", name, value]);
        }
        told_after_every_try(&repo.host.fetch(&repo.path, "main").unwrap_err().0)
    };
    let advice = "check that it can be reached: `ssh -T git@github.com`, and https://www.githubstatus.com)";
    let token = ("url.https://t0ken@github.com/.insteadOf", "https://github.com/");
    let (plain, with_token) = (told(&[]), told(&[token]));
    assert!(plain.contains("git@github.com: Permission denied (publickey") && plain.ends_with(advice), "{plain}");
    assert!(with_token.contains("the rest is left out") && with_token.ends_with(advice), "{with_token}");
    assert!(!with_token.contains("t0ken"), "{with_token}");
    // The end of a password of origin's own may be `git` too.
    let own = told(&[("remote.origin.pushurl", "ssh://user:pass@git@github.com/o/r.git")]);
    assert!(own.ends_with("check that it can be reached: https://www.githubstatus.com)"), "{own}");
}
