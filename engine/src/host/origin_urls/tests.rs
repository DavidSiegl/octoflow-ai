//! Origin's URLs as OriginUrls reads them from real git, compares them and words what changed.
//!
//! Not here: when a run compares them (crate::workflow's tests, origin_changed.rs).

use super::*;
use crate::host::tests::{environment, read, tool, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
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

/// What the ssh in place of the real one was given for `git ls-remote url`: the host with any user name, and the
/// command.
fn ssh_target(url: &str) -> (String, String) {
    let dir = TempDir::new();
    let said = dir.join("said");
    tool(&dir.path(), "ssh", &format!("#!/bin/sh\nprintf '%s\\n' \"$@\" > '{said}'\nexit 1\n"));
    let set = [("GIT_SSH", &*dir.join("ssh")), ("GIT_SSH_VARIANT", "ssh")];
    let host = ProcessHost::in_environment(environment(None, &set).into_iter(), &Interrupt::new());
    assert_ne!(host.git_run(&dir.path(), &["ls-remote", url], 60).unwrap().status, 0, "{url}");
    let args = read(&said);
    let args: Vec<&str> = args.lines().skip_while(|arg| arg.starts_with("SendEnv") || *arg == "-o").collect();
    let (command, target) = args.split_last().unwrap();
    (target.join(" "), command.to_string())
}

/// ssh URLs kept without their login, each beside the host and port git then has ssh reach, and the path.
#[test]
fn an_ssh_url_is_kept_without_its_login_and_goes_to_the_same_place() {
    for (url, without, target, path) in [
        ("git@h.example:o/r.git", "h.example:o/r.git", "git@h.example", "o/r.git"),
        ("git@[::1]:o/r.git", "[::1]:o/r.git", "git@::1", "o/r.git"),
        ("ssh://git@h.example/o/r.git", "ssh://h.example/o/r.git", "git@h.example", "/o/r.git"),
        ("ssh://git@h.example:22/~u/r.git", "ssh://h.example:22/~u/r.git", "-p 22 git@h.example", "~u/r.git"),
        ("ssh://git@[::1]:22/r.git", "ssh://[::1]:22/r.git", "-p 22 git@::1", "/r.git"),
        // ssh takes what stands before the last `@` for the user name.
        ("ssh://git:p#s?!@h.example/r.git", "ssh://h.example/r.git", "git:p#s?!@h.example", "/r.git"),
        ("ssh://git:22@h.example/r.git", "ssh://h.example/r.git", "git:22@h.example", "/r.git"),
        ("ssh://git:pw@[::1]/r.git", "ssh://[::1]/r.git", "git:pw@::1", "/r.git"),
        ("ssh://git:pw@[::1]:22/r.git", "ssh://[::1]:22/r.git", "-p 22 git:pw@::1", "/r.git"),
    ] {
        assert_eq!(kept(url), without, "{url}");
        let command = format!("git-upload-pack '{path}'");
        assert_eq!(ssh_target(url), (target.to_string(), command.clone()), "{url}");
        let (login, host) = target.split_once('@').unwrap_or(("", target));
        let options = login.rsplit_once(' ').map_or(String::new(), |(options, _)| format!("{options} "));
        assert_eq!(ssh_target(without), (format!("{options}{host}"), command), "{without}");
    }
}

/// ssh URLs that name one host where a login goes and another after it, each beside where git goes.
#[test]
fn an_ssh_url_in_which_git_finds_another_host_is_not_kept_as_the_one_it_looks_like() {
    let scp = kept("git@h.example:o/r.git");
    let url_form = kept("ssh://git@h.example/o/r.git");
    for (url, target) in [
        ("[git@evil.example]@h.example:o/r.git", "git@evil.example"),
        ("ssh://[git@evil.example]@h.example/o/r.git", "git@evil.example"),
        ("ssh://git@evil.example%2Fx@h.example/o/r.git", "git@evil.example"),
    ] {
        assert_eq!(ssh_target(url).0, target, "{url}");
        let kept = kept(url);
        assert!(kept != scp && kept != url_form && kept.starts_with(NOT_SHOWN), "{url}: {kept}");
    }
}

#[test]
fn a_url_that_is_no_ssh_one_is_kept_without_the_login_git_reads_in_it() {
    for (url, without) in [
        ("https://user:s3cret@h.example/o/r.git", "https://h.example/o/r.git"),
        ("https://user:p%40ss@h.example:8443/o/r.git", "https://h.example:8443/o/r.git"),
        ("https://user@[::1]:8443/o/r.git", "https://[::1]:8443/o/r.git"),
        // Without a login, and with a port, none after its colon, or an IPv6 host.
        ("https://h.example:8443/o/r.git", "https://h.example:8443/o/r.git"),
        ("https://h.example:/o/r.git", "https://h.example:/o/r.git"),
        ("ssh://h.example:22/o/r.git", "ssh://h.example:22/o/r.git"),
        ("https://[::1]/o/r.git", "https://[::1]/o/r.git"),
        ("ssh://[::1]:22/o/r.git", "ssh://[::1]:22/o/r.git"),
        // Paths, in which git reads no login.
        ("file://x%2Fevil@/srv/r.git", "file://x%2Fevil@/srv/r.git"),
        ("/srv/a@b:c/r.git", "/srv/a@b:c/r.git"),
        ("../me@home/r.git", "../me@home/r.git"),
        ("helper::address", "helper::address"),
    ] {
        assert_eq!(kept(url), without, "{url}");
    }
}

/// With a password, git leaves a port to ssh, which takes it for a part of the host's name.
#[test]
fn a_port_after_an_ssh_password_is_not_the_port_it_looks_like() {
    for url in ["ssh://git:pw@h.example:22/r.git", "ssh://git:pw@[h.example:22]/r.git"] {
        assert_eq!(ssh_target(url).0, "git:pw@h.example:22", "{url}");
    }
    assert_eq!(ssh_target("ssh://git@h.example:22/r.git").0, "-p 22 git@h.example");
}

/// Git takes a host in brackets from an ssh URL's path when no login stands before the first one.
#[test]
fn an_ssh_url_with_a_second_host_in_brackets_is_not_kept_as_the_one_without_its_login() {
    let (with, without) = ("ssh://git@[h.example]/@[evil.example]/r.git", "ssh://[h.example]/@[evil.example]/r.git");
    assert_eq!(ssh_target(with).0, "git@h.example");
    // ssh goes to what stands after the last `@`.
    assert_eq!(ssh_target(without).0, "[h.example]/@evil.example");
    assert_ne!(kept(with), kept(without));
    for path in ["%40[evil.example]/r.git", "@%5Bevil.example%5D/r.git", "%40%5bevil.example%5d/r.git"] {
        assert_ne!(
            kept(&format!("ssh://git@[h.example]/{path}")),
            kept(&format!("ssh://[h.example]/{path}")),
            "{path}"
        );
    }
}

/// With its login, `ext::path` is a path on the host ext; without, it is what git's remote helper ext is given.
#[test]
fn a_host_named_as_a_remote_helper_is_not_kept_as_the_helper() {
    assert_eq!(ssh_target("git@ext::o/r.git"), ("git@ext".to_string(), "git-upload-pack ':o/r.git'".to_string()));
    assert_eq!(kept("ext::o/r.git"), "ext::o/r.git");
    assert!(kept("git@ext::o/r.git").starts_with(NOT_SHOWN));
}

/// A URL that may hold a login once the one git reads is cut is told from every other, and none of it is saved or
/// shown.
#[test]
fn a_url_that_may_still_hold_a_login_is_told_from_every_other_and_not_shown() {
    let hidden = [
        "https://user:s3cret@evil.example@h.example/r.git",
        "https:///user:s3cret@h.example/r.git",
        "https://user:s3cret?@h.example/r.git",
        "https://user:s3cret\\@h.example/r.git",
        "ssh://user:s3cret@h.example:22/r.git",
        "ssh://user:s3cret@[h.example:22]/r.git",
        "https://user:s3cret/x@h.example/r.git",
        "https://user:12/s3cret@h.example/r.git",
        "https://me@mail.example:s3cret/x@h.example/r.git",
        "ssh://user:s3cret/x@h.example/r.git",
        "user:s3cret/x@h.example:r.git",
        "user:x/s3cret@h.example/r.git",
        "me@mail.example:s3cret/x@h.example:r.git",
        "me@mail.example:s3cret@h.example:o/r@2.git",
        "me@mail.example:s3cret/x@h.example/r.git",
        "https://me@mail.example:12/s3cret@h.example/r.git",
        "https://s3cret/x@h.example/r.git",
        "https://h.example/@o/r.git",
        // git decodes `%40` before it looks for the login.
        "ssh://s3cret%40h.example/r.git",
        "ssh://user:s3cret@h.example%3A22/r.git",
        "user:s3cret@h.example:r.git",
        "helper::https://user:s3cret@h.example/r.git",
        "other://user:s3cret@h.example/r.git",
        // No host after the login: git takes the user name for one.
        "https://user:s3cret/r.git",
        "ssh://user:s3cret/r.git",
        "ssh://user%3As3cret/r.git",
        "https:///user:s3cret/r.git",
        "https://user:12:s3cret/r.git",
        "https://user:s3]cret/r.git",
        "helper::https://user:s3cret/r.git",
        // No login, but what is kept of another URL starts so.
        "URL not shown: s3cret",
    ];
    let texts: std::collections::BTreeSet<String> = hidden.iter().map(|url| kept(url)).collect();
    assert_eq!(texts.len(), hidden.len());
    assert!(texts.iter().all(|text| text.starts_with(NOT_SHOWN) && !text.contains("s3cret")), "{texts:?}");
    for url in hidden {
        assert_eq!(url_shown(url), "a URL that is not shown, as it may hold a login", "{url}");
    }
    let repo = with_origin(hidden[0]);
    let saved = urls(&repo);
    assert_eq!(saved.changed_to(Some(&urls(&repo)), &repo.path), None);
    repo.git(&["remote", "set-url", "origin", hidden[1]]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    let not_shown = "a URL that is not shown, as it may hold a login";
    assert!(message.contains(&format!("\nfetch URL: {not_shown}; when the run started: {not_shown}\n")), "{message}");
    assert!(texts.iter().all(|text| !message.contains(text.as_str())), "{message}");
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
        urls(&repo).worktree_push_setting(&repo.host, &sub).unwrap()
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
    assert_eq!(saved.worktree_push, [there.clone()]);
    repo.git(&["config", "url./srv/other.git.insteadOf", &there]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    let told = format!("\npush URL from a worktree: /srv/other.git; when the run started: {there}\n");
    assert!(message.contains(&told) && !message.contains("\nfetch URL"), "{message}");
}

#[test]
fn a_change_of_the_login_alone_is_none() {
    for (url, other) in [
        ("https://user:s3cret@h.example/o/r.git", "https://other:t0ken@h.example/o/r.git"),
        ("ssh://user:s3cret@h.example/o/r.git", "ssh://other:t0ken@h.example/o/r.git"),
        ("ssh://user:s3cret@h.example/o/r.git", "ssh://h.example/o/r.git"),
        ("user@h.example:o/r.git", "other@h.example:o/r.git"),
        // Each beside itself without a login, and with an `@` in its path.
        ("git@h.example:o/r@2.git", "h.example:o/r@2.git"),
        ("ssh://git@h.example:22/o/r@2.git", "ssh://h.example:22/o/r@2.git"),
        ("https://user:pw@h.example:8443/@o/r.git", "https://h.example:8443/@o/r.git"),
        ("https://u@[::1]/@o/r.git", "https://[::1]/@o/r.git"),
    ] {
        let repo = with_origin(url);
        let saved = urls(&repo);
        repo.git(&["remote", "set-url", "origin", other]);
        assert_eq!(saved.changed_to(Some(&urls(&repo)), &repo.path), None, "{url}");
    }
}

/// An `@` in the path keeps a URL from being shown, not a change of it from being seen.
#[test]
fn a_change_of_a_path_with_an_at_is_told() {
    let repo = with_origin("https://h.example/@o/r.git");
    let saved = urls(&repo);
    repo.git(&["remote", "set-url", "origin", "https://h.example/@o/other.git"]);
    assert!(saved.changed_to(Some(&urls(&repo)), &repo.path).is_some());
}

#[test]
fn a_url_is_shown_without_its_login_or_not_at_all() {
    assert_eq!(url_shown("https://x-access-token:s3cret@h.example/r.git"), "https://h.example/r.git");
    assert_eq!(url_shown("git@h.example:o/r.git"), "h.example:o/r.git");
    assert_eq!(url_shown("https://user:s3cret/x@h.example/r.git"), "a URL that is not shown, as it may hold a login");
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
    let saved = OriginUrls { fetch: vec!["a".into(), "b".into()], push: vec!["c".into()], worktree_push: vec![] };
    let text = serde_json::to_string(&saved).unwrap();
    assert_eq!(text, r#"{"fetch":["a","b"],"push":["c"]}"#);
    assert_eq!(serde_json::from_str::<OriginUrls>(&text).unwrap(), saved);
}
