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
        MadeOffBranch {
            tips: set(&[&theirs]),
            commits: BTreeSet::new(),
            run_branch_left_at: vec![main.clone()],
            on_run_branch: [main].into(),
            ..Default::default()
        }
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
    assert_eq!(made.run_branch_left_at, [on_run]);
}

#[test]
fn a_branch_renamed_while_checked_out_was_left_under_its_new_name_alone() {
    let repo = repo();
    let first = commit(&repo, "first");
    repo.git(&["switch", "--quiet", "other"]);
    repo.git(&["switch", "--quiet", "run"]);
    assert_eq!(made(&repo).run_branch_left_at, [first]);
    let second = commit(&repo, "second");
    repo.git(&["branch", "-m", "try"]);
    repo.git(&["switch", "--quiet", "--detach", "main"]);

    let made = made(&repo);

    let theirs = repo.git(&["rev-parse", "other"]).trim().to_string();
    assert_eq!(made.tips, set(&[&theirs, &second]));
    assert!(made.run_branch_left_at.is_empty(), "{made:?}");
}

/// repo with b.txt committed on other, which main lacks, and a first commit on run, that commit.
fn repo_to_rebase() -> (Repo, String) {
    let repo = repo();
    repo.git(&["switch", "--quiet", "other"]);
    repo.commit(&[("b.txt", "theirs\n")], "b");
    repo.git(&["switch", "--quiet", "run"]);
    repo.commit(&[("b.txt", "ours\n")], "first");
    let first = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    (repo, first)
}

#[test]
fn a_rebase_of_another_branch_leaves_the_one_checked_out() {
    // Nothing to replay, a commit to replay, and one replayed on no branch.
    for args in [&["main", "main"][..], &["run", "other"], &["main", "other~0"]] {
        let (repo, _) = repo_to_rebase();
        // Left before too, at an earlier commit.
        repo.git(&["switch", "--quiet", "--detach", "main"]);
        repo.git(&["switch", "--quiet", "run"]);
        let last = commit(&repo, "last");
        // Its commits conflict with run's only where they are replayed on run.
        let strategy = ["rebase", "--quiet", "-X", "ours"];
        repo.git(&[&strategy[..], args].concat());

        assert_eq!(made(&repo).run_branch_left_at.last(), Some(&last), "{args:?}");
    }
}

#[test]
fn a_rebase_of_a_branch_returns_to_it_and_one_given_up_half_way_does_not() {
    let (repo, first) = repo_to_rebase();
    repo.git(&["switch", "--quiet", "-c", "try"]);
    repo.git(&["rebase", "--quiet", "-X", "ours", "other"]);
    let rebased = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["switch", "--quiet", "run"]);
    let read = made(&repo);
    assert!(read.tips.contains(&rebased) && !read.tips.contains(&first), "{read:?}");

    // Past where it was left before.
    let last = commit(&repo, "last");
    assert!(repo.host.git(&repo.path, &["rebase", "other"]).is_err(), "no conflict");
    repo.git(&["rebase", "--quit"]);

    assert_eq!(made(&repo).run_branch_left_at, [first, last]);
}

#[test]
fn an_amended_commit_leads_to_the_last_one_it_was_amended_to() {
    let repo = repo();
    let first = commit(&repo, "first");
    for subject in ["second", "third"] {
        repo.git(&["commit", "--quiet", "--allow-empty", "--amend", "-m", subject]);
    }
    let third = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    let read = made(&repo);
    assert_eq!((read.amended_to(&first), read.amended_to(&third)), (third.as_str(), third.as_str()));

    // Amended back and forth, as with one date.
    let round = MadeOffBranch::of("a commit (amend): x\nb commit (amend): y\na commit: x", "run");
    assert!(["a", "b"].contains(&round.amended_to("a")));
}
