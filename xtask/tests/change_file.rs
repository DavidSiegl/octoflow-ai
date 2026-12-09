//! ci/change-file.sh, which fails a pull request build into main whose change does not declare its release in one
//! change file under docs/releases/changes/, or whose engine/Cargo.toml says other than 0.0.0: run on a git
//! repository of its own, whose origin's main holds a merged pull request's change file, against a branch that
//! changes it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The pull request's branch, as Jenkins gives it in CHANGE_BRANCH, and the change file the error asks for: each
/// character of the branch's name that a change file's may not hold, here `/` and `+`, becomes `-`.
const BRANCH: &str = "feature/thing+2";
const ASKED: &str = "docs/releases/changes/feature-thing-2.md";

/// The change file on main already, a merged pull request's.
const MERGED: &str = "docs/releases/changes/merged.md";

/// An engine/Cargo.toml whose [package] has version, between tables whose own version lines must not be taken for it.
fn manifest(version: &str) -> String {
    format!(
        "[workspace]\nversion = \"9.9.9\"\n\n[package]\nname = \"p\"\nversion = \"{version}\"\n\n\
         [dependencies.x]\nversion = \"8\"\n"
    )
}

/// The text of a change file of level, with a note.
fn change(level: &str) -> String {
    format!("Level: {level}\n\nWhat changed.\n")
}

/// The standard output of git args, run in dir; panics, with git's standard error, when git fails.
fn git(dir: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    // Whatever repository the tests run from, as from a git hook.
    for name in xtask::GIT_REPOSITORY_ENV {
        command.env_remove(name);
    }
    let output = command.arg("-C").arg(dir).args(args).output().expect("git runs");
    assert!(output.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A repository on branch `change`, made from main, whose one commit holds engine/Cargo.toml at version 0.0.0 and the
/// change file MERGED, as origin's main does too; origin is a bare repository beside it. Removed when dropped.
struct Repo {
    /// Holds the repository and its origin.
    _dir: tempfile::TempDir,
    /// The repository's top level.
    path: PathBuf,
}

impl Repo {
    fn new() -> Repo {
        let dir = tempfile::Builder::new().prefix("xtask-change-file-test-").tempdir().expect("a temporary directory");
        let path = dir.path().join("repo");
        let origin = dir.path().join("origin.git");
        git(dir.path(), &["init", "--quiet", "-b", "main", path.to_str().expect("UTF-8")]);
        git(dir.path(), &["init", "--quiet", "--bare", origin.to_str().expect("UTF-8")]);
        let repo = Repo { _dir: dir, path };
        // Whatever the user's own git configuration says.
        for (key, setting) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
            repo.git(&["config", key, setting]);
        }
        repo.commit(&[("engine/Cargo.toml", &manifest("0.0.0")), (MERGED, &change("patch"))], "base");
        repo.git(&["remote", "add", "origin", origin.to_str().expect("UTF-8")]);
        repo.git(&["push", "--quiet", "origin", "main"]);
        repo.git(&["switch", "--quiet", "-c", "change"]);
        repo
    }

    fn git(&self, args: &[&str]) -> String {
        git(&self.path, args)
    }

    /// Write each (path relative to the repository, text), making its directories, then commit every change in the
    /// working tree with message.
    fn commit(&self, files: &[(&str, &str)], message: &str) {
        for (name, text) in files {
            let path = self.path.join(name);
            fs::create_dir_all(path.parent().expect("a parent")).expect("directories made");
            fs::write(&path, text).expect("written");
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", message]);
    }

    /// Start branch `change` again from main, so that what is committed next is the whole change.
    fn restart(&self) {
        self.git(&["switch", "--quiet", "-C", "change", "main"]);
    }

    /// The script's run at HEAD, as the Version stage of a pull request build from BRANCH into main runs it.
    fn run_script(&self) -> Output {
        let mut command = Command::new("sh");
        for name in xtask::GIT_REPOSITORY_ENV {
            command.env_remove(name);
        }
        command
            .arg(xtask::checkout().join("ci/change-file.sh"))
            .current_dir(&self.path)
            .env("CHANGE_TARGET", "main")
            .env("CHANGE_BRANCH", BRANCH)
            .output()
            .expect("sh runs")
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Assert that output's run failed, saying said on standard error.
fn assert_fails_saying(output: &Output, said: &str) {
    assert!(!output.status.success(), "passed: {}", stdout(output));
    assert!(stderr(output).contains(said), "{}", stderr(output));
}

/// Paths a change that reaches users may touch, each alone beside docs.
const RELEASED: [&str; 6] = [
    "engine/src/main.rs",
    "engine/src/prompts/builder.md",
    "ui/src/App.tsx",
    "engine/src/workflows/q.toml",
    "packaging/build-desktop.sh",
    "ci/gate.pin",
];

#[test]
fn a_released_change_with_one_change_file_passes_at_each_level() {
    let repo = Repo::new();
    for level in ["patch", "minor", "major"] {
        repo.restart();
        repo.commit(&[("engine/src/main.rs", level), (ASKED, &change(level))], level);
        let output = repo.run_script();
        assert_eq!((output.status.code(), stderr(&output)), (Some(0), String::new()), "{level}");
        assert!(stdout(&output).contains(&format!("{ASKED} releases the change as a {level}")), "{level}");
    }
}

#[test]
fn a_released_change_without_a_change_file_fails_naming_the_file_to_add() {
    let repo = Repo::new();
    for path in RELEASED {
        repo.restart();
        repo.commit(&[("docs/guide.md", path), (path, "x")], path);
        assert_fails_saying(&repo.run_script(), &format!("adds no change file; add {ASKED}, whose first line is"));
    }
}

#[test]
fn a_change_to_docs_tests_ci_or_repository_tooling_alone_passes_without_a_change_file() {
    let repo = Repo::new();
    let only: Vec<(&str, &str)> = [
        "docs/guide.md",
        "README.md",
        "TODO.md",
        "tests/golden/x.txt",
        "engine/e2e/recorded/a.json",
        "engine/tests/oracle/b.json",
        "engine/src/cli/tests.rs",
        "engine/src/workflow/tests/resume.rs",
        "engine/src/herdr/fake.rs",
        "engine/src/cli/fixture.rs",
        "engine/src/test_support.rs",
        "engine/src/prompt_parity.rs",
        "ui/src/App.test.tsx",
        "ui/src/runs.test.ts",
        "ui/src/test/fakes.ts",
        "ci/build.sh",
        "ci/nextest.toml",
        "Jenkinsfile",
        "gate.toml",
        "pyproject.toml",
        "uv.lock",
        ".python-version",
        ".github/workflows/w.yml",
        "evals/tasks/t/task.md",
        "xtask/tests/cli.rs",
        "xtask/src/main.rs",
        ".gitignore",
        ".copier-answers.yml",
        "rustfmt.toml",
        ".git-blame-ignore-revs",
    ]
    .into_iter()
    .map(|path| (path, "x"))
    .collect();
    repo.commit(&only, "docs, tests, CI and repository tooling");
    let output = repo.run_script();
    assert_eq!((output.status.code(), stderr(&output)), (Some(0), String::new()));
    assert!(stdout(&output).contains("changes only docs, tests, CI or repository tooling"));
}

#[test]
fn a_change_to_docs_alone_may_still_add_a_change_file_to_release() {
    let repo = Repo::new();
    repo.commit(&[("docs/guide.md", "x"), (ASKED, &change("patch"))], "docs, released");
    let output = repo.run_script();
    assert_eq!((output.status.code(), stderr(&output)), (Some(0), String::new()));
    assert!(stdout(&output).contains("releases the change as a patch"));
}

#[test]
fn two_change_files_fail() {
    let repo = Repo::new();
    repo.commit(
        &[("engine/src/main.rs", "x"), (ASKED, &change("patch")), ("docs/releases/changes/b.md", &change("minor"))],
        "two",
    );
    assert_fails_saying(&repo.run_script(), "the change adds 2 change files under docs/releases/changes/");
}

#[test]
fn a_change_file_without_a_valid_level_fails_naming_it() {
    let repo = Repo::new();
    for first in ["Level: huge", "level: patch", "What changed."] {
        repo.restart();
        repo.commit(&[("engine/src/main.rs", "x"), (ASKED, &format!("{first}\n\nnote\n"))], first);
        assert_fails_saying(&repo.run_script(), &format!("{ASKED}: its first line is \"{first}\""));
    }
}

#[test]
fn a_file_the_release_would_not_read_fails_naming_it() {
    let repo = Repo::new();
    for path in ["docs/releases/changes/feature/thing.md", "docs/releases/changes/feature-thing.txt"] {
        repo.restart();
        repo.commit(&[("engine/src/main.rs", "x"), (path, &change("patch"))], path);
        assert_fails_saying(&repo.run_script(), &format!("{path} is no change file the release reads"));
    }
}

#[test]
fn a_change_to_a_change_file_on_main_fails_even_beside_a_new_one() {
    let repo = Repo::new();
    repo.commit(&[(MERGED, &change("minor")), (ASKED, &change("minor"))], "rewritten");
    assert_fails_saying(&repo.run_script(), &format!("{MERGED} is on main already"));
    repo.restart();
    repo.git(&["rm", "--quiet", MERGED]);
    repo.commit(&[("engine/src/main.rs", "x"), (ASKED, &change("patch"))], "removed");
    assert_fails_saying(&repo.run_script(), &format!("{MERGED} is on main already"));
}

#[test]
fn a_version_other_than_0_0_0_fails_with_a_change_file_or_without() {
    let repo = Repo::new();
    repo.commit(&[("engine/Cargo.toml", &manifest("0.122.0")), (ASKED, &change("minor"))], "raised");
    assert_fails_saying(&repo.run_script(), "engine/Cargo.toml's version is 0.122.0, not 0.0.0");
}

#[test]
fn a_manifest_without_a_package_version_fails() {
    let repo = Repo::new();
    repo.commit(
        &[("engine/Cargo.toml", "[workspace]\nversion = \"9.9.9\"\n\n[package]\nname = \"p\"\n")],
        "no version",
    );
    assert_fails_saying(&repo.run_script(), "no [package] version in HEAD's engine/Cargo.toml");
}

#[test]
fn a_change_with_no_merge_base_fails() {
    let repo = Repo::new();
    repo.git(&["switch", "--quiet", "--orphan", "unrelated"]);
    repo.commit(&[("engine/Cargo.toml", &manifest("0.0.0"))], "unrelated");
    assert_fails_saying(&repo.run_script(), "HEAD and main have no merge base");
}

#[test]
fn a_change_file_name_a_shell_would_split_or_glob_fails_naming_it() {
    let repo = Repo::new();
    for path in ["docs/releases/changes/a b.md", "docs/releases/changes/*.md", "docs/releases/changes/é.md"] {
        repo.restart();
        repo.commit(&[("engine/src/main.rs", "x"), (path, &change("patch"))], path);
        assert_fails_saying(&repo.run_script(), &format!("{path}: a change file's name is ASCII letters, digits"));
    }
}

#[test]
fn a_name_another_pull_request_merged_first_fails() {
    // Both branches started before either merged, so the file is added since this one's merge base.
    let repo = Repo::new();
    repo.commit(&[("engine/src/main.rs", "x"), (ASKED, &change("patch"))], "this one");
    repo.git(&["switch", "--quiet", "-c", "other", "main"]);
    repo.commit(&[("engine/src/other.rs", "x"), (ASKED, &change("minor"))], "the other");
    repo.git(&["push", "--quiet", "origin", "other:main"]);
    repo.git(&["switch", "--quiet", "change"]);
    assert_fails_saying(&repo.run_script(), &format!("{ASKED} is on main already, another pull request's change file"));
}
