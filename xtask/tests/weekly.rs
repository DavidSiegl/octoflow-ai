//! evals/weekly.sh, the unattended weekly eval: what it refuses, which evals it runs, what it commits and pushes, and
//! which pull request and issue it opens, with and without --dry-run.
//!
//! Offline: stubs of herdr, cargo and gh on PATH stand in for the server, the evals and GitHub, and a bare repository
//! for origin. HOME is a directory of the test's, so the script's worktree, ~/GitHub/octoflow-ai-evals, is too.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// Reports a running server unless the file $FAKE/herdr-down exists.
const HERDR_STUB: &str = r#"#!/bin/sh
[ "$*" = "status server" ] || exit 2
if [ -e "$FAKE/herdr-down" ]; then echo "status: not running"; else echo "status: running"; fi
"#;

/// Appends its arguments to $FAKE/cargo.log. As `xtask eval ... --config KIND ...` it appends a result line to
/// evals/results/<today>-KIND.jsonl; then, when KIND is $FAKE_FAIL it exits 1, when it is $FAKE_HERDR_DIES it takes
/// herdr down, and when it is $FAKE_TERM it sends SIGTERM to the script, its parent. As `xtask eval-compare` it
/// prints a report naming $FAKE_REGRESSION and exits 1 when that is set, else a report of none and exits 0.
const CARGO_STUB: &str = r#"#!/bin/sh
echo "$*" >> "$FAKE/cargo.log"
[ "$1" = xtask ] || exit 2
case $2 in
    eval-compare)
        if [ -n "${FAKE_REGRESSION:-}" ]; then
            printf '# Eval comparison\n\nRegression in: %s.\n' "$FAKE_REGRESSION"
            exit 1
        fi
        printf '# Eval comparison\n\nNo config regressed.\n'
        exit 0 ;;
    eval) ;;
    *) exit 2 ;;
esac
kind=
while [ $# -gt 0 ]; do
    if [ "$1" = --config ]; then kind=$2; fi
    shift
done
mkdir -p evals/results
echo "{\"version\":2,\"config\":\"$kind\"}" >> "evals/results/$(date +%F)-$kind.jsonl"
if [ "$kind" = "${FAKE_HERDR_DIES:-}" ]; then touch "$FAKE/herdr-down"; fi
if [ "$kind" = "${FAKE_TERM:-}" ]; then kill -TERM "$PPID"; fi
if [ "$kind" = "${FAKE_FAIL:-}" ]; then exit 1; fi
exit 0
"#;

/// Appends its arguments, then the file after --body-file, to $FAKE/gh.log; prints a pull request's URL for
/// `pr create`.
const GH_STUB: &str = r#"#!/bin/sh
echo "gh $*" >> "$FAKE/gh.log"
body=
while [ $# -gt 0 ]; do
    if [ "$1" = --body-file ]; then body=$2; fi
    shift
done
[ -z "$body" ] || cat "$body" >> "$FAKE/gh.log"
echo "https://github.com/example/octoflow-ai/pull/1"
"#;

/// The harness kinds the script measures, in its order.
const KINDS: [&str; 5] = ["claude", "codex", "agy", "opencode", "pi"];

/// A bare origin, a clone of it holding the script on main, the stubs, and a HOME. Removed when dropped.
struct Weekly {
    dir: tempfile::TempDir,
    /// Environment variables the stubs read (FAKE_FAIL and the like), beyond FAKE.
    env: Vec<(&'static str, String)>,
}

/// Run git with args in dir; panics unless it succeeds. Returns its standard output.
fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git").current_dir(dir).args(args).envs(identity()).output().expect("git runs");
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Who commits, and no git config but the repository's, so that neither the machine's nor its user's is needed or read.
fn identity() -> [(&'static str, &'static str); 6] {
    [
        ("GIT_AUTHOR_NAME", "test"),
        ("GIT_AUTHOR_EMAIL", "test@example.com"),
        ("GIT_COMMITTER_NAME", "test"),
        ("GIT_COMMITTER_EMAIL", "test@example.com"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ]
}

fn executable(path: &Path, text: &str) {
    fs::write(path, text).expect("written");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("made executable");
}

impl Weekly {
    fn new() -> Weekly {
        let dir = tempfile::Builder::new().prefix("xtask-weekly-test-").tempdir().expect("a temporary directory");
        let root = dir.path();
        for sub in ["bin", "fake", "home"] {
            fs::create_dir(root.join(sub)).expect("made");
        }
        executable(&root.join("bin/herdr"), HERDR_STUB);
        executable(&root.join("bin/cargo"), CARGO_STUB);
        executable(&root.join("bin/gh"), GH_STUB);

        git(root, &["init", "--quiet", "--bare", "-b", "main", "origin.git"]);
        git(root, &["clone", "--quiet", "origin.git", "repo"]);
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("evals/results")).expect("made");
        let script = fs::read_to_string(xtask::checkout().join("evals/weekly.sh")).expect("the script reads");
        executable(&repo.join("evals/weekly.sh"), &script);
        fs::write(repo.join("evals/results/2026-12-06-claude.jsonl"), "{\"version\":2}\n").expect("written");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "--quiet", "-m", "start"]);
        git(&repo, &["push", "--quiet", "origin", "HEAD:main"]);
        Weekly { dir, env: vec![] }
    }

    fn path(&self, sub: &str) -> PathBuf {
        self.dir.path().join(sub)
    }

    /// The worktree the script runs the evals in.
    fn worktree(&self) -> PathBuf {
        self.path("home/GitHub/octoflow-ai-evals")
    }

    /// Give each later run the stubs' environment variable name, set to `to`; the stubs' comment says what each holds.
    fn set(&mut self, name: &'static str, to: &str) {
        self.env.push((name, to.to_string()));
    }

    /// Run the script with args, from the clone's top.
    fn run(&self, args: &[&str]) -> Output {
        let path = format!("{}:{}", self.path("bin").display(), std::env::var("PATH").unwrap_or_default());
        Command::new("sh")
            .arg(self.path("repo/evals/weekly.sh"))
            .args(args)
            .current_dir(self.path("repo"))
            .env("PATH", path)
            .env("HOME", self.path("home"))
            .env("FAKE", self.path("fake"))
            .envs(identity())
            .envs(self.env.iter().map(|(k, v)| (*k, v.as_str())))
            .output()
            .expect("the script runs")
    }

    /// The stub's log, empty when it was never run.
    fn log(&self, stub: &str) -> String {
        fs::read_to_string(self.path("fake").join(format!("{stub}.log"))).unwrap_or_default()
    }

    /// The kinds whose eval cargo was asked to run, in order.
    fn evals_run(&self) -> Vec<String> {
        self.log("cargo")
            .lines()
            .filter(|line| line.starts_with("xtask eval "))
            .map(|line| line.split("--config ").nth(1).and_then(|rest| rest.split(' ').next()).unwrap().to_string())
            .collect()
    }

    /// The branches origin has besides main.
    fn pushed(&self) -> Vec<String> {
        let out = git(&self.path("origin.git"), &["branch", "--format=%(refname:short)"]);
        out.lines().filter(|b| *b != "main").map(String::from).collect()
    }

    /// The result files the commit at rev adds over main, as `<kind>.jsonl` without their date.
    fn added(&self, repo: &Path, rev: &str) -> Vec<String> {
        let out = git(repo, &["diff", "--name-only", "main", rev, "--", "evals/results"]);
        out.lines().map(|f| f.rsplit_once('-').expect("<date>-<kind>").1.to_string()).collect()
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Each of kinds' result files, as `added` names them, sorted.
fn files(kinds: &[&str]) -> Vec<String> {
    let mut files: Vec<String> = kinds.iter().map(|k| format!("{k}.jsonl")).collect();
    files.sort();
    files
}

fn sorted(mut list: Vec<String>) -> Vec<String> {
    list.sort();
    list
}

#[test]
fn without_herdr_it_refuses_before_any_eval() {
    let weekly = Weekly::new();
    fs::write(weekly.path("fake/herdr-down"), "").expect("written");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("HERDR_SOCKET_PATH or HERDR_SESSION"), "{}", stderr(&output));
    assert_eq!(weekly.log("cargo"), "");
    assert_eq!(weekly.log("gh"), "");
    assert!(!weekly.worktree().exists());
}

#[test]
fn a_week_without_a_regression_pushes_its_records_and_opens_a_pull_request_but_no_issue() {
    let weekly = Weekly::new();
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), KINDS);
    for line in weekly.log("cargo").lines().filter(|l| l.starts_with("xtask eval ")) {
        let kind = line.split("--config ").nth(1).unwrap().split(' ').next().unwrap();
        assert_eq!(
            line,
            format!("xtask eval --repeat 3 --config {kind} -- --agent {kind} --permission-mode bypassPermissions")
        );
    }
    let pushed = weekly.pushed();
    assert_eq!(pushed.len(), 1, "{pushed:?}");
    assert!(pushed[0].starts_with("evals-"), "{pushed:?}");
    assert_eq!(sorted(weekly.added(&weekly.path("origin.git"), &pushed[0])), files(&KINDS));
    let gh = weekly.log("gh");
    assert!(gh.contains(&format!("gh pr create --base main --head {}", pushed[0])), "{gh}");
    assert!(gh.contains("No config regressed."), "{gh}");
    assert!(!gh.contains("issue create"), "{gh}");
    assert!(!gh.contains("did not run in full"), "{gh}");
    // Pushed from a detached HEAD, so the repository the worktree shares its branches with gains none.
    assert_eq!(git(&weekly.path("repo"), &["branch", "--list", "evals-*"]), "");
}

#[test]
fn a_regression_opens_an_issue_naming_its_configs() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_REGRESSION", "claude, codex");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let date = weekly.pushed()[0].strip_prefix("evals-").expect("evals-<date>").to_string();
    let gh = weekly.log("gh");
    let issue = gh.find("gh issue create").expect("an issue");
    assert!(gh.find("gh pr create").expect("a pull request") < issue, "{gh}");
    assert!(
        gh[issue..].starts_with(&format!(
            "gh issue create --title Eval regression {date}: claude, codex --label needs-triage"
        )),
        "{gh}"
    );
    assert!(gh[issue..].contains("Regression in: claude, codex."), "{gh}");
    assert!(gh[issue..].contains("The records: https://github.com/example/octoflow-ai/pull/1"), "{gh}");
}

#[test]
fn the_issue_leaves_out_configs_cut_short_and_configs_not_measured() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_REGRESSION", "claude, codex, default");
    weekly.set("FAKE_FAIL", "codex");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let date = weekly.pushed()[0].strip_prefix("evals-").expect("evals-<date>").to_string();
    let gh = weekly.log("gh");
    let issue = gh.find("gh issue create").expect("an issue");
    assert!(
        gh[issue..].starts_with(&format!("gh issue create --title Eval regression {date}: claude --label")),
        "{gh}"
    );
    // Why codex is not in the title: its file is partial.
    assert!(gh[issue..].contains("- `codex`: its eval exited 1"), "{gh}");
}

#[test]
fn a_regression_only_in_configs_not_measured_opens_no_issue() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_REGRESSION", "default");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let gh = weekly.log("gh");
    assert!(gh.contains("Regression in: default."), "the pull request still has the report: {gh}");
    assert!(!gh.contains("issue create"), "{gh}");
}

#[test]
fn a_second_run_the_same_day_refuses_before_any_eval() {
    let weekly = Weekly::new();
    assert_eq!(weekly.run(&[]).status.code(), Some(0));
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("already went out"), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), KINDS, "only the first run's evals");
    assert_eq!(weekly.log("gh").matches("gh pr create").count(), 1);

    // Once that pull request merged and its branch was deleted, main's files still tell.
    let origin = weekly.path("origin.git");
    let branch = weekly.pushed()[0].clone();
    git(&origin, &["update-ref", "refs/heads/main", &format!("refs/heads/{branch}")]);
    git(&origin, &["branch", "--quiet", "-D", &branch]);
    git(&weekly.path("repo"), &["fetch", "--quiet", "--prune", "origin"]);
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("already went out"), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), KINDS);
}

#[test]
fn a_worktree_deleted_by_hand_is_made_again() {
    let weekly = Weekly::new();
    assert_eq!(weekly.run(&["--dry-run"]).status.code(), Some(0));
    fs::remove_dir_all(weekly.worktree()).expect("the worktree is deleted");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert_eq!(weekly.pushed().len(), 1);
}

#[test]
fn flags_that_are_the_scripts_own_are_refused() {
    let weekly = Weekly::new();
    for args in [&["--", "--model", "x"][..], &["--dry-run", "--config", "x"], &["--config=x"]] {
        let output = weekly.run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {}", stderr(&output));
        assert!(stderr(&output).contains("usage: evals/weekly.sh"), "{args:?}: {}", stderr(&output));
    }
    assert_eq!(weekly.log("cargo"), "");
}

#[test]
fn a_failing_config_does_not_stop_the_others() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_FAIL", "codex");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), KINDS);
    let pushed = weekly.pushed();
    assert_eq!(sorted(weekly.added(&weekly.path("origin.git"), &pushed[0])), files(&KINDS));
    let gh = weekly.log("gh");
    assert!(gh.contains("## Configs that did not run in full\n\n- `codex`: its eval exited 1"), "{gh}");
    assert!(!gh.contains("- `claude`"), "{gh}");
}

#[test]
fn records_written_before_herdr_went_away_are_still_pushed() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_HERDR_DIES", "codex");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), ["claude", "codex"]);
    let pushed = weekly.pushed();
    assert_eq!(sorted(weekly.added(&weekly.path("origin.git"), &pushed[0])), files(&["claude", "codex"]));
    let gh = weekly.log("gh");
    for kind in ["agy", "opencode", "pi"] {
        assert!(gh.contains(&format!("- `{kind}`: not started: herdr was no longer running")), "{gh}");
    }
}

#[test]
fn records_written_before_a_sigterm_are_still_pushed() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_TERM", "codex");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(143), "{}", stderr(&output));
    assert_eq!(weekly.evals_run(), ["claude", "codex"]);
    let pushed = weekly.pushed();
    assert_eq!(sorted(weekly.added(&weekly.path("origin.git"), &pushed[0])), files(&["claude", "codex"]));
    let gh = weekly.log("gh");
    assert!(gh.contains("gh pr create"), "{gh}");
    for kind in ["codex", "agy", "opencode", "pi"] {
        assert!(gh.contains(&format!("- `{kind}`: the weekly run was stopped by SIGTERM")), "{gh}");
    }
    assert!(!gh.contains("- `claude`"), "{gh}");
}

#[test]
fn a_dry_run_pushes_and_opens_nothing_and_the_next_run_starts_from_main() {
    let mut weekly = Weekly::new();
    weekly.set("FAKE_REGRESSION", "pi");
    let output = weekly.run(&["--dry-run", "--tasks", "docs", "--repeat", "1"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(weekly
        .log("cargo")
        .contains("xtask eval --repeat 3 --config claude --tasks docs --repeat 1 -- --agent claude"));
    assert_eq!(weekly.pushed(), Vec::<String>::new());
    assert_eq!(weekly.log("gh"), "");
    let out = stdout(&output);
    assert!(out.contains("Pull request against main: Eval results "), "{out}");
    assert!(out.contains("Issue, labelled needs-triage: Eval regression "), "{out}");
    assert!(out.contains("Regression in: pi."), "{out}");
    let wt = weekly.worktree();
    assert_eq!(sorted(weekly.added(&wt, "HEAD")), files(&KINDS));

    // What a run leaves in the worktree goes before the next one: a stray file is not committed, and the records are
    // this run's alone, one line each, not appended to the last run's.
    fs::write(wt.join("evals/results/2026-12-07-stray.jsonl"), "{}\n").expect("written");
    let output = weekly.run(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let pushed = weekly.pushed();
    let origin = weekly.path("origin.git");
    assert_eq!(sorted(weekly.added(&origin, &pushed[0])), files(&KINDS));
    let claude = git(&origin, &["show", &format!("{}:evals/results/{}-claude.jsonl", pushed[0], &pushed[0][6..])]);
    assert_eq!(claude.lines().count(), 1, "{claude}");
}
