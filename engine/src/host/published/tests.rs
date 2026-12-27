//! What Host::published says origin has, on real git, and what it does to the clone meanwhile. A secret in what origin
//! lacks is found by the scan of it (crate::host::scan's tests), and stops a run's push (crate::workflow's).

use super::*;
use crate::host::scan::tests::published;
use crate::host::tests::{put, Repo};

/// A repository whose main, at its base commit, is on a bare origin outside it, reached by `file://`, so that a fetch
/// brings what git sends and not all origin has; and someone else's clone of that origin.
struct Origin {
    repo: Repo,
    path: String,
    theirs: String,
}

impl Origin {
    fn new() -> Origin {
        let repo = Repo::new(&[("a.txt", "a\n")]);
        let (path, theirs) = (format!("{}/origin.git", repo.outside), format!("{}/theirs", repo.outside));
        repo.git(&["clone", "--quiet", "--bare", &repo.path, &path]);
        let url = format!("file://{path}");
        repo.git(&["clone", "--quiet", &url, &theirs]);
        repo.git(&["remote", "add", "origin", &url]);
        repo.git(&["fetch", "--quiet", "origin"]);
        let origin = Origin { repo, path, theirs };
        for (key, value) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
            origin.git(&origin.theirs, &["config", key, value]);
        }
        origin
    }

    /// git args in the repository at cwd: its standard output, trimmed.
    fn git(&self, cwd: &str, args: &[&str]) -> String {
        self.repo.host.git(cwd, args).unwrap_or_else(|e| panic!("{e}")).trim().to_string()
    }

    /// Commit name in someone else's clone on top of its HEAD, and push that to origin's branch; the commit.
    fn moves_on(&self, name: &str, branch: &str) -> String {
        put(&format!("{}/{name}", self.theirs), name);
        self.git(&self.theirs, &["add", "--all"]);
        self.git(&self.theirs, &["commit", "--quiet", "-m", name]);
        self.git(&self.theirs, &["push", "--quiet", "origin", &format!("HEAD:refs/heads/{branch}")]);
        self.git(&self.theirs, &["rev-parse", "HEAD"])
    }

    /// The commits a push of HEAD from the clone at cwd would publish, newest first, as Host::published has it.
    fn unpublished(&self, cwd: &str) -> Vec<String> {
        let published = published(&self.repo.host, cwd, "HEAD");
        let args = ["rev-list", "HEAD", "--stdin"];
        let listed = git_with_stdin(&self.repo.host, cwd, &args, &not_reached_by(&published.tips), 60).unwrap();
        listed.lines().map(String::from).collect()
    }

    /// Whether the clone at cwd has the commit, asked without a fetch of it.
    fn has(&self, cwd: &str, commit: &str) -> bool {
        !held_commits(&self.repo.host, cwd, &[(commit, "")]).unwrap().is_empty()
    }
}

#[test]
fn a_ref_the_clone_has_made_or_moved_does_not_say_what_origin_has() {
    for name in ["any", "main", "HEAD", "main/below"] {
        let o = Origin::new();
        let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
        if name == "main/below" {
            o.repo.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        }
        o.repo.git(&["update-ref", "--no-deref", &format!("refs/remotes/origin/{name}"), &commit]);
        assert_eq!(o.unpublished(&o.repo.path), [commit], "{name}");
    }
}

#[test]
fn what_a_branch_of_origins_has_is_published_though_it_moved_on_and_the_clones_refs_stay_as_they_are() {
    let o = Origin::new();
    let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
    let tip = o.moves_on("c.txt", "main");
    let clone =
        || (o.repo.git(&["for-each-ref"]), std::fs::exists(format!("{}/.git/FETCH_HEAD", o.repo.path)).unwrap());
    std::fs::remove_file(format!("{}/.git/FETCH_HEAD", o.repo.path)).unwrap();
    let before = clone();
    assert_eq!(o.unpublished(&o.repo.path), [commit]);
    assert!(o.has(&o.repo.path, &tip));
    assert_eq!(clone(), before);
}

#[test]
fn a_branch_of_origins_that_is_not_the_base_is_published_until_origin_deletes_or_rewrites_it() {
    let o = Origin::new();
    let theirs = o.moves_on("dev.txt", "dev");
    o.repo.git(&["fetch", "--quiet", "origin"]);
    o.repo.git(&["switch", "--quiet", "-c", "x", "origin/dev"]);
    let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
    assert_eq!(o.unpublished(&o.repo.path), [&*commit]);

    o.git(&o.theirs, &["commit", "--quiet", "--amend", "-m", "rewritten"]);
    o.git(&o.theirs, &["push", "--quiet", "--force", "origin", "HEAD:dev"]);
    assert_eq!(o.unpublished(&o.repo.path), [&*commit, &*theirs]);

    o.git(&o.theirs, &["push", "--quiet", "origin", "--delete", "dev"]);
    assert_eq!(o.unpublished(&o.repo.path), [&*commit, &*theirs]);
}

#[test]
fn what_a_deleted_branch_had_is_published_where_another_branch_or_a_tag_has_it() {
    for kept_by in ["refs/heads/new", "refs/tags/v1"] {
        let o = Origin::new();
        o.moves_on("dev.txt", "dev");
        o.repo.git(&["fetch", "--quiet", "origin"]);
        o.repo.git(&["switch", "--quiet", "-c", "x", "origin/dev"]);
        let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
        if kept_by == "refs/tags/v1" {
            o.git(&o.theirs, &["tag", "-a", "-m", "one", "v1"]);
            o.git(&o.theirs, &["push", "--quiet", "origin", "v1"]);
        } else {
            // Below a tip that the clone has never seen.
            o.moves_on("later.txt", "new");
        }
        o.git(&o.theirs, &["push", "--quiet", "origin", "--delete", "dev"]);
        assert_eq!(o.unpublished(&o.repo.path), [commit], "{kept_by}");
    }
}

#[test]
fn no_branch_is_fetched_where_those_the_clone_has_tell_enough() {
    let o = Origin::new();
    let elsewhere = o.moves_on("dev.txt", "dev");
    let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
    assert_eq!(o.unpublished(&o.repo.path), [commit]);
    assert!(!o.has(&o.repo.path, &elsewhere));
}

#[test]
fn a_shallow_and_a_partial_clone_fetch_the_branch_they_follow_alone() {
    let o = Origin::new();
    o.git(&o.path, &["config", "uploadpack.allowFilter", "true"]);
    o.moves_on("b.txt", "main");
    let url = format!("file://{}", o.path);
    let clones = [("shallow", "--depth=1"), ("partial", "--filter=blob:none")]
        .map(|(name, how)| (format!("{}/{name}", o.repo.outside), how));
    for (clone, how) in &clones {
        o.repo.git(&["clone", "--quiet", how, "--single-branch", &url, clone]);
    }
    let elsewhere = o.moves_on("dev.txt", "dev");
    // Thousands of tags, of a commit neither clone has.
    let tags: String = (0..3000).map(|n| format!("create refs/tags/v{n} {elsewhere}\n")).collect();
    git_with_stdin(&o.repo.host, &o.path, &["update-ref", "--stdin"], &tags, 60).unwrap();
    o.git(&o.theirs, &["reset", "--quiet", "--hard", "origin/main"]);
    let tip = o.moves_on("c.txt", "main");
    for (clone, how) in &clones {
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        o.git(clone, &[&author[..], &["commit", "--quiet", "--allow-empty", "-m", "mine"]].concat());
        let commit = o.git(clone, &["rev-parse", "HEAD"]);
        assert_eq!(o.unpublished(clone), [commit], "{how}");
        assert!(o.has(clone, &tip) && !o.has(clone, &elsewhere), "{how}");
    }
}

/// Has origin list the branch at commit and fail to send it: the files of that commit are gone there.
fn cannot_send(o: &Origin, commit: &str) {
    let tree = o.git(&o.path, &["rev-parse", &format!("{commit}^{{tree}}")]);
    std::fs::remove_file(format!("{}/objects/{}/{}", o.path, &tree[..2], &tree[2..])).unwrap();
}

#[test]
fn a_branch_the_clone_does_not_follow_that_cannot_be_fetched_leaves_more_unpublished_and_one_it_follows_is_an_error() {
    let o = Origin::new();
    let theirs = o.moves_on("dev.txt", "dev");
    o.repo.git(&["fetch", "--quiet", "origin"]);
    o.repo.git(&["switch", "--quiet", "-c", "x", "origin/dev"]);
    let commit = o.repo.commit(&[("b.txt", "b\n")], "mine");
    let tip = o.moves_on("later.txt", "new");
    cannot_send(&o, &tip);
    o.git(&o.theirs, &["push", "--quiet", "origin", "--delete", "dev"]);
    let answer = published(&o.repo.host, &o.repo.path, "HEAD");
    assert_eq!(answer.tips, BTreeSet::from([o.repo.base().to_string()]));
    let why = answer.not_fetched.expect("why new was not fetched");
    assert!(why.0.contains(" fetch ") && why.0.contains(" failed: "), "{why}");
    assert_eq!(o.unpublished(&o.repo.path), [commit, theirs]);

    // Now a branch the clone follows is at that commit.
    o.git(&o.path, &["update-ref", "refs/heads/dev", &tip]);
    let origin = o.repo.host.origin_urls(&o.repo.path).unwrap().unwrap();
    let e = o.repo.host.published(&o.repo.path, "HEAD", &origin).unwrap_err();
    assert!(e.0.contains(" fetch ") && e.0.contains(" failed: "), "{e}");
}

#[test]
fn what_is_fetched_stays_where_a_gc_is_due_that_deletes_at_once_what_no_ref_reaches() {
    let o = Origin::new();
    for (key, value) in [("gc.autoPackLimit", "1"), ("gc.pruneExpire", "now"), ("gc.autoDetach", "false")] {
        o.repo.git(&["config", key, value]);
    }
    // Packs, not loose objects, are what the gc is due for.
    o.repo.git(&["config", "fetch.unpackLimit", "1"]);
    for name in ["one", "two"] {
        o.repo.commit(&[(name, name)], name);
        o.repo.git(&["repack", "--quiet"]);
    }
    let tip = o.moves_on("c.txt", "main");
    assert_eq!(o.unpublished(&o.repo.path).len(), 2);
    assert!(o.has(&o.repo.path, &tip));
}

#[test]
fn all_is_unpublished_where_origin_is_empty_and_none_is_told_where_it_cannot_be_asked() {
    let o = Origin::new();
    let origin = o.repo.host.origin_urls(&o.repo.path).unwrap().unwrap();
    o.git(&o.path, &["update-ref", "-d", "refs/heads/main"]);
    assert_eq!(o.unpublished(&o.repo.path), [o.repo.base()]);
    std::fs::remove_dir_all(&o.path).unwrap();
    let e = o.repo.host.published(&o.repo.path, "HEAD", &origin).unwrap_err();
    assert!(e.0.starts_with("could not read which commits origin has: "), "{e}");
}
