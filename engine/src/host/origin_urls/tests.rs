//! Origin's URLs as real git gives them to a Host, a change of them between two reads, and what a Host says of a
//! failure to reach them.
//!
//! Not here: what is kept and shown of a URL (crate::origin_urls' tests); when a run compares them (crate::workflow's
//! tests, origin_changed.rs).

use super::*;
use crate::host::tests::{host_refused_by_ssh, refusing_server, Repo};
use crate::host::Scanned;
use crate::test_support::TempDir;

/// A repository whose origin is at url.
fn with_origin(url: &str) -> Repo {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["remote", "add", "origin", url]);
    repo
}

fn urls(repo: &Repo) -> OriginUrls {
    repo.host.origin_urls(&repo.path).unwrap().expect("an origin")
}

#[test]
fn a_url_that_ends_in_a_carriage_return_is_another_and_told_so() {
    let repo = with_origin("/srv/r.git");
    let saved = urls(&repo);
    repo.git(&["remote", "set-url", "origin", "/srv/r.git\r"]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    assert!(message.contains("\nfetch URL: /srv/r.git\\r; when the run started: /srv/r.git\n"), "{message}");
}

#[test]
fn only_a_push_url_that_is_a_relative_path_is_resolved_and_against_the_top_level() {
    let repo = Repo::new(&[("sub/a.txt", "a\n")]);
    repo.git(&["remote", "add", "origin", "/unused"]);
    let top = repo.git(&["rev-parse", "--show-toplevel"]).trim().to_string();
    let sub = format!("{}/sub", repo.path);
    let setting = |url: &str| {
        repo.git(&["remote", "set-url", "origin", url]);
        worktree_push_setting(&repo.host, &urls(&repo), &sub).unwrap()
    };
    for url in ["../origin.git", "origin.git", "./a:b/origin.git"] {
        assert_eq!(setting(url), Some(format!("remote.origin.pushurl={top}/{url}")));
    }
    for url in ["/srv/origin.git", "git@github.com:o/r.git", "https://github.com/o/r.git", "file:///srv/origin.git"] {
        assert_eq!(setting(url), None, "{url}");
    }
}

/// A relative push URL is made absolute for a push from a worktree, which insteadOf then rewrites in its own right.
#[test]
fn a_change_of_where_a_worktree_pushes_alone_is_told() {
    let repo = with_origin("../outside/origin.git");
    let saved = urls(&repo);
    let there = format!("{}/../outside/origin.git", repo.path);
    let relative = ["../outside/origin.git".to_string()];
    let expected = OriginUrls::new(&relative, &relative).with_worktree_push(std::slice::from_ref(&there));
    assert_eq!(saved, expected);
    repo.git(&["config", "url./srv/other.git.insteadOf", &there]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    let told = format!("\npush URL from a worktree: /srv/other.git; when the run started: {there}\n");
    assert!(message.contains(&told) && !message.contains("\nfetch URL"), "{message}");
}

#[test]
fn a_change_is_told_by_the_urls_that_differ_without_a_login() {
    let repo = with_origin("https://user:s3cret@h.example/o/r.git");
    let saved = urls(&repo);
    let told = |repo: &Repo| {
        let now = repo.host.origin_urls(&repo.path).unwrap();
        saved.changed_to(now.as_ref(), &repo.path).expect("a change").0
    };
    repo.git(&["remote", "set-url", "--push", "origin", "https://user:s3cret@p.example/o/r.git"]);
    let message = told(&repo);
    let push = "\npush URL: https://p.example/o/r.git; when the run started: https://h.example/o/r.git\n";
    assert!(message.contains(push) && !message.contains("\nfetch URL"), "{message}");
    assert!(message.contains(&repo.path) && message.contains("resume the run"), "{message}");
    assert!(!message.contains("s3cret") && !message.contains("user:"), "{message}");

    repo.git(&["remote", "remove", "origin"]);
    let message = told(&repo);
    assert!(message.contains("\nfetch URL: none; when the run started: https://h.example/o/r.git\n"), "{message}");
}

#[test]
fn a_repository_without_an_origin_has_no_urls_and_a_directory_without_one_is_an_error() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    assert_eq!(repo.host.origin_urls(&repo.path), Ok(None));
    assert!(repo.host.origin_urls(&repo.outside).is_err());
}

/// The logins that no error may hold, a piece of a password included.
const SECRETS: [&str; 3] = ["t0ken", "s3cret", "p@ss"];

/// Every error of the Host's own calls that reach origin, in repo, each with what it was doing.
fn errors_of_reaching_origin(repo: &Repo) -> Vec<(&'static str, String)> {
    let (host, cwd) = (&repo.host, &repo.path);
    vec![
        ("fetch", host.fetch(cwd, "main").unwrap_err().0),
        ("ls-remote", host.remote_branch_commit(cwd, "main").unwrap_err().0),
        ("default branch", host.origin_default_branch(cwd).unwrap_err().0),
        ("push", host.git(cwd, &["push", "--quiet", REMOTE, "HEAD:refs/heads/x"]).unwrap_err().0),
        ("delete", host.delete_remote_branch_at(cwd, "x", repo.base()).unwrap_err().0),
    ]
}

/// Assert that every call that reaches origin fails in repo saying why, said, and naming none of SECRETS.
fn assert_refused_without_a_login(repo: &Repo, said: &str, case: &str) {
    for (doing, e) in errors_of_reaching_origin(repo) {
        assert!(e.contains(said), "{case}, {doing}: {e}");
        assert!(SECRETS.iter().all(|secret| !e.contains(secret)), "{case}, {doing}: {e}");
    }
}

/// A repository with a commit whose origin's login is refused (host_refused_by_ssh); the TempDir holds its ssh.
fn refused(url: &str) -> (TempDir, Repo) {
    let bin = TempDir::new();
    let repo = Repo::with_host(&[("a.txt", "a\n")], host_refused_by_ssh(&bin.path()));
    repo.git(&["remote", "add", "origin", url]);
    (bin, repo)
}

/// URLs with a login, each beside what git still says is wrong.
fn with_logins() -> Vec<(String, &'static str)> {
    let server = refusing_server();
    let no_port = "unable to access 'a URL that is not shown, as it may hold a login'";
    let denied = "h.example: Permission denied";
    let mut cases = vec![(format!("http://t0ken@{server}/o/r.git"), "could not read Password for 'http://127.0.0.1")];
    cases.extend(
        [
            ("https://user:s3cret/r.git", no_port),
            ("https://user:s3cret/r@x.git", no_port),
            ("https://user:s3cret/x@127.0.0.1/r.git", no_port),
            ("ssh://user:s3cret@h.example/r.git", denied),
            ("ssh://user:p@ss@h.example/r.git", denied),
            ("git://user:s3cret@127.0.0.1:1/r.git", "127.0.0.1"),
            ("ssh://user:s3cret/r.git", "a URL that is not shown, as it may hold a login: Permission denied"),
        ]
        .map(|(url, said)| (url.to_string(), said)),
    );
    cases
}

#[test]
fn no_error_of_reaching_origin_holds_a_login_of_its_url() {
    for (url, said) in with_logins() {
        let (_bin, repo) = refused(&url);
        assert_refused_without_a_login(&repo, said, &url);
    }
}

#[test]
fn no_error_of_reaching_origin_holds_a_login_of_a_setting() {
    for (url, said) in with_logins() {
        let (_bin, repo) = refused("short:r");
        repo.git(&["config", &format!("url.{url}.insteadOf"), "short:r"]);
        assert_refused_without_a_login(&repo, said, &url);
    }
}

#[test]
fn no_error_of_a_push_holds_a_login_of_where_it_goes() {
    for (url, said) in with_logins() {
        for (name, value) in [("remote.origin.pushurl", &*url), (&format!("url.{url}.pushInsteadOf"), "/nowhere")] {
            let (_bin, repo) = refused("/nowhere");
            repo.git(&["config", name, value]);
            let errors = errors_of_reaching_origin(&repo);
            for (doing, e) in errors.iter().filter(|(doing, _)| ["push", "delete"].contains(doing)) {
                assert!(e.contains(said), "{name}, {doing}: {e}");
                assert!(SECRETS.iter().all(|secret| !e.contains(secret)), "{name}, {doing}: {e}");
            }
        }
    }
}

/// Any git of a partial clone fetches what it lacks, the one before a scan (FETCH_MISSING) included.
#[test]
fn no_error_of_a_partial_clones_fetch_holds_a_login() {
    let (_bin, repo) = refused("/nowhere");
    let source = Repo::new(&[("a.txt", "a\n")]);
    source.commit(&[("a.txt", "b\n")], "change");
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = format!("{}/partial", repo.outside);
    let url = format!("file://{}", source.path);
    let args = ["clone", "--quiet", "--no-checkout", "--filter=blob:none", &url, &clone];
    repo.host.git(&repo.outside, &args).unwrap();
    repo.host
        .git(&clone, &["remote", "set-url", "origin", &format!("http://t0ken@{}/r.git", refusing_server())])
        .unwrap();
    let paths = ["a.txt".to_string()];
    let report = format!("{}/report.json", repo.outside);
    for e in [
        repo.host.scan_secrets(&clone, "HEAD", source.base(), Scanned::SinceBase, &report).unwrap_err(),
        repo.host.git(&clone, &["show", "HEAD:a.txt"]).unwrap_err(),
        repo.host.git_verbatim(&clone, &["show", "HEAD:a.txt"]).unwrap_err(),
        repo.host.restore(&clone, "HEAD", &paths).unwrap_err(),
    ] {
        assert!(e.0.contains("could not read Password for 'http://127.0.0.1"), "{e}");
        assert!(!e.0.contains("t0ken"), "{e}");
    }
}

#[test]
fn an_error_of_an_origin_without_a_secret_is_gits_own() {
    let server = refusing_server();
    for (url, said) in [
        ("git@h.example:o/r.git", "git@h.example: Permission denied (publickey,password).\nfatal: Could not read"),
        ("ssh://git@h.example/o/r@2.git", "git@h.example: Permission denied (publickey,password).\nfatal: Could"),
        (&format!("http://{server}/r.git"), &format!("could not read Username for 'http://{server}'")),
    ] {
        let (_bin, repo) = refused(url);
        assert!(repo.host.fetch(&repo.path, "main").unwrap_err().0.contains(said), "{url}");
    }
}
