//! A worktree's HEAD log, as git writes it, read for what was committed off a branch.
//!
//! Not here: what a fix round does about it (crate::workflow's tests, left_off_branch.rs).

use super::*;
use crate::host::tests::Repo;
use crate::host::Host;

/// A repository on branch run, with branch other a commit ahead of it.
fn repo() -> Repo {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["switch", "--quiet", "-c", "other"]);
    commit(&repo, "theirs");
    repo.git(&["switch", "--quiet", "-c", "run", "main"]);
    // What came before is not what a test did.
    repo.git(&["reflog", "expire", "--expire=all", "HEAD"]);
    repo
}

/// An empty commit in the checkout, its full id.
fn commit(repo: &Repo, message: &str) -> String {
    repo.git(&["commit", "--quiet", "--allow-empty", "-m", message]);
    repo.git(&["rev-parse", "HEAD"]).trim().to_string()
}

/// What repo's HEAD log says was made off run.
fn made(repo: &Repo) -> MadeOffBranch {
    let log = repo.host.git(&repo.path, &["log", "--walk-reflogs", "--format=%H %gs", "HEAD"]).unwrap();
    MadeOffBranch::of(&log, "run")
}

fn set(commits: &[&String]) -> BTreeSet<String> {
    commits.iter().map(|commit| commit.to_string()).collect()
}

#[test]
fn a_branch_only_looked_at_was_left_at_a_commit_not_made_there() {
    let repo = repo();
    let theirs = repo.git(&["rev-parse", "other"]).trim().to_string();
    for args in [
        &["switch", "--quiet", "other"][..],
        &["switch", "--quiet", "run"],
        &["switch", "--quiet", "-c", "forwarded"],
        &["merge", "--quiet", "--ff-only", "other"],
        &["reset", "--quiet", "--hard", "other"],
        &["switch", "--quiet", "run"],
    ] {
        repo.git(args);
    }
    let main = repo.base().to_string();
    assert_eq!(
        made(&repo),
        MadeOffBranch { tips: set(&[&theirs]), commits: BTreeSet::new(), run_branch_left_at: Some(main) }
    );
}

#[test]
fn each_other_branch_and_detached_head_was_left_at_its_last_commit() {
    let repo = repo();
    let on_run = commit(&repo, "on the run's branch");
    repo.git(&["switch", "--quiet", "-c", "try"]);
    let first = commit(&repo, "first");
    repo.git(&["switch", "--quiet", "--detach", "main"]);
    let detached = commit(&repo, "detached");
    repo.git(&["switch", "--quiet", "try"]);
    // Titled as a fast-forward's entry ends.
    let second = commit(&repo, "second: Fast-forward");
    repo.git(&["switch", "--quiet", "run"]);

    let made = made(&repo);

    assert_eq!(made.tips, set(&[&second, &detached]));
    assert_eq!(made.commits, set(&[&on_run, &first, &detached, &second]));
    assert_eq!(made.run_branch_left_at, Some(on_run));
}

#[test]
fn a_branch_renamed_while_checked_out_was_left_under_its_new_name_alone() {
    let repo = repo();
    let first = commit(&repo, "first");
    repo.git(&["switch", "--quiet", "other"]);
    repo.git(&["switch", "--quiet", "run"]);
    assert_eq!(made(&repo).run_branch_left_at, Some(first));
    let second = commit(&repo, "second");
    repo.git(&["branch", "-m", "try"]);
    repo.git(&["switch", "--quiet", "--detach", "main"]);

    let made = made(&repo);

    let theirs = repo.git(&["rev-parse", "other"]).trim().to_string();
    assert_eq!(made.tips, set(&[&theirs, &second]));
    assert_eq!(made.run_branch_left_at, None);
}
