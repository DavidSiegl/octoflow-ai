//! A git repository of main's history to run ci/next-version.sh and ci/change-notes.sh in: release tags, and pull
//! requests merged into main, each adding its change file under docs/releases/changes/ (ci/release-changes.sh).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The text of a change file of level (`patch`, `minor`, `major`, or anything else, to test an invalid one) whose
/// release note is note, which may be empty.
pub fn change(level: &str, note: &str) -> String {
    format!("Level: {level}\n\n{note}")
}

/// A repository on branch main, whose first commit is released as v0.9.0. Removed when dropped.
pub struct Repo {
    /// Holds the repository.
    _dir: tempfile::TempDir,
    /// The repository's top level.
    path: PathBuf,
}

impl Repo {
    /// A new repository whose main holds one commit, tagged v0.9.0, with git's identity and signing set in the
    /// repository so that the user's own configuration does not matter.
    pub fn new() -> Repo {
        let dir = tempfile::Builder::new().prefix("xtask-release-repo-test-").tempdir().expect("a temporary directory");
        let path = dir.path().join("repo");
        git(dir.path(), &["init", "--quiet", "-b", "main", path.to_str().expect("UTF-8")]);
        let repo = Repo { _dir: dir, path };
        // Whatever the user's own git configuration says.
        for (key, setting) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
            repo.git(&["config", key, setting]);
        }
        repo.commit(&[("README", "base\n")], "base");
        repo.tag("v0.9.0");
        repo
    }

    /// The standard output of git args, run in the repository; panics, with git's standard error, when git fails.
    pub fn git(&self, args: &[&str]) -> String {
        git(&self.path, args)
    }

    /// Write each (path relative to the repository, text), making its directories, then commit every change in the
    /// working tree with message, on the branch checked out.
    pub fn commit(&self, files: &[(&str, &str)], message: &str) {
        for (name, text) in files {
            let path = self.path.join(name);
            fs::create_dir_all(path.parent().expect("a parent")).expect("directories made");
            fs::write(&path, text).expect("written");
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
    }

    /// Merge a pull request from branch into main, as GitHub does (a merge commit): a branch of main whose one
    /// commit adds the change file docs/releases/changes/<branch>.md holding text, and a file of its own.
    pub fn merge(&self, branch: &str, text: &str) {
        self.git(&["switch", "--quiet", "-c", branch, "main"]);
        let change = format!("docs/releases/changes/{branch}.md");
        self.commit(&[(change.as_str(), text), (&format!("{branch}.txt"), branch)], branch);
        self.git(&["switch", "--quiet", "main"]);
        self.git(&["merge", "--quiet", "--no-ff", "-m", &format!("Merge {branch}"), branch]);
    }

    /// Tag HEAD as name, as Jenkins's Release stage has GitHub tag the commit it released.
    pub fn tag(&self, name: &str) {
        self.git(&["tag", name]);
    }

    /// HEAD's commit.
    pub fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    /// The checkout's script, a path such as `ci/next-version.sh`, run by sh at the repository's top level with args.
    pub fn run(&self, script: &str, args: &[&str]) -> Output {
        self.run_in("", script, args)
    }

    /// The checkout's script run as run does, from the repository's directory subdir, made if missing; "" is its top.
    pub fn run_in(&self, subdir: &str, script: &str, args: &[&str]) -> Output {
        let dir = self.path.join(subdir);
        fs::create_dir_all(&dir).expect("directories made");
        isolated("sh").arg(xtask::checkout().join(script)).args(args).current_dir(dir).output().expect("sh runs")
    }
}

/// A Command for program that works on the repository its command line or working directory names, also when the
/// tests run from a git hook, whose GIT_DIR and the like would point it at the checkout.
fn isolated(program: &str) -> Command {
    let mut command = Command::new(program);
    for name in xtask::GIT_REPOSITORY_ENV {
        command.env_remove(name);
    }
    command
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = isolated("git").arg("-C").arg(dir).args(args).output().expect("git runs");
    assert!(output.status.success(), "git {args:?} in {}: {}", dir.display(), String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}
