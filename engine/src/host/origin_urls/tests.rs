//! Origin's URLs as OriginUrls reads them from real git, compares them and words what changed.
//!
//! Not here: when a run compares them (crate::workflow's tests, origin_changed.rs).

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
fn no_url_is_kept_with_its_login() {
    for (url, kept) in [
        ("https://user:s3cret@h.example/o/r.git", "https://h.example/o/r.git"),
        ("https://user@h.example/o/r.git", "https://h.example/o/r.git"),
        ("ssh://user@h.example:22/o/r.git", "ssh://h.example:22/o/r.git"),
        ("user@h.example:o/r.git", "h.example:o/r.git"),
        ("h.example:o/r@2.git", "h.example:o/r@2.git"),
        ("/srv/a@b:c/r.git", "/srv/a@b:c/r.git"),
        ("../me@home/r.git", "../me@home/r.git"),
    ] {
        let repo = with_origin(url);
        let kept = OriginUrls { fetch: vec![kept.to_string()], push: vec![kept.to_string()] };
        assert_eq!(urls(&repo), kept, "{url}");
    }
}

#[test]
fn a_change_of_the_login_alone_is_none() {
    let repo = with_origin("https://user:s3cret@h.example/o/r.git");
    let saved = urls(&repo);
    repo.git(&["remote", "set-url", "origin", "https://other:t0ken@h.example/o/r.git"]);
    assert_eq!(saved.changed_to(Some(&urls(&repo)), &repo.path), None);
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

#[test]
fn the_urls_read_back_as_they_were_saved() {
    let saved = OriginUrls { fetch: vec!["a".into(), "b".into()], push: vec!["c".into()] };
    let text = serde_json::to_string(&saved).unwrap();
    assert_eq!(text, r#"{"fetch":["a","b"],"push":["c"]}"#);
    assert_eq!(serde_json::from_str::<OriginUrls>(&text).unwrap(), saved);
}
