//! Origin's URLs as real git gives them to a Host, and a change of them between two reads.
//!
//! Not here: what is kept and shown of a URL (crate::origin_urls' tests); when a run compares them (crate::workflow's
//! tests, origin_changed.rs).

use super::*;
use crate::host::tests::Repo;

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
