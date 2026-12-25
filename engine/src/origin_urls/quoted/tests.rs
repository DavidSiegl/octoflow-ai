//! without_logins on texts as git 2.47, curl, ssh and gh word them.
//!
//! Not here: what real git prints, and that each of a Host's gits goes through it (crate::host::origin_urls' tests).

use super::*;

fn shown(said: &str, url: &str) -> String {
    without_logins(said, &[url.to_string()])
}

const NOT_SHOWN_WORDS: &str = "a URL that is not shown, as it may hold a login";

#[test]
fn a_login_is_left_out_and_the_rest_of_what_was_said_kept() {
    for (url, said, expected) in [
        (
            "http://t0ken@h.example/o/r.git",
            "fatal: could not read Password for 'http://t0ken@h.example': terminal prompts disabled",
            "fatal: could not read Password for 'http://h.example': terminal prompts disabled",
        ),
        // git's prompt names the user name alone, encoded in its own way.
        (
            "https://t0k%2Ben:s3cret@h.example/r.git",
            "could not read Password for 'https://t0k%2ben@h.example'",
            "could not read Password for 'https://h.example'",
        ),
        // git's own protocol, whose host git looks up itself, login and all.
        (
            "git://user:s3cret@h.example/r.git",
            "fatal: unable to look up user:s3cret@h.example (port 9418)",
            "fatal: unable to look up h.example (port 9418)",
        ),
        ("git://t0ken@h.example/r", "unable to look up t0ken@h.example", "unable to look up h.example"),
        ("https://a:b%2Fc@h.example/r", "trace: 'https://a:b%2Fc@h.example/r'", "trace: 'https://h.example/r'"),
        (
            "ssh://user:s3%21cret@h.example/r.git",
            "user:s3!cret@h.example: Permission denied (publickey).",
            "h.example: Permission denied (publickey).",
        ),
        // ssh writes what is not ASCII in octal, and a backslash twice.
        (
            "ssh://user:s\\3cr%C3%A4t@h.example/r.git",
            "user:s\\\\3cr\\303\\244t@h.example: Permission denied (publickey).",
            "h.example: Permission denied (publickey).",
        ),
    ] {
        assert_eq!(shown(said, url), expected, "{url}");
    }
}

#[test]
fn a_part_that_may_hold_a_login_is_replaced_by_words() {
    for (url, said, expected) in [
        (
            "https://user:s3cret/r@x.git",
            "fatal: unable to access 'https://user:s3cret/r@x.git/': URL rejected",
            format!("fatal: unable to access '{NOT_SHOWN_WORDS}': URL rejected"),
        ),
        (
            "ssh://user:s3cret/r.git",
            "ssh: Could not resolve hostname user:s3cret: Name or service not known",
            format!("ssh: Could not resolve hostname {NOT_SHOWN_WORDS}: Name or service not known"),
        ),
        // git and ssh split an ssh URL once it is decoded.
        (
            "ssh://user:s3%2Fcret@h.example/r.git",
            "ssh: Could not resolve hostname user:s3: Name or service not known",
            format!("ssh: Could not resolve hostname {NOT_SHOWN_WORDS}: Name or service not known"),
        ),
        // A token with a slash in it, which curl takes for a host up to there.
        (
            "https://s3/cret@h.example/r.git",
            "unable to access 'https://s3/cret@h.example/r.git/': Could not resolve host: s3",
            format!("unable to access '{NOT_SHOWN_WORDS}': Could not resolve host: {NOT_SHOWN_WORDS}"),
        ),
        (
            "user:s3cret@h.example:r.git",
            "fatal: 's3cret@h.example:r.git' does not appear to be a git repository",
            format!("fatal: '{NOT_SHOWN_WORDS}' does not appear to be a git repository"),
        ),
        (
            "https://user:s3cret/r.git",
            "parse \"https://user:s3cret/x\": invalid port \":s3cret\" after host",
            format!("parse \"https://{NOT_SHOWN_WORDS}/x\": invalid port \"{NOT_SHOWN_WORDS}\" after host"),
        ),
    ] {
        assert_eq!(shown(said, url), expected, "{url}");
    }
}

/// The advice of crate::workflow::reaching_origin goes by github.com, and by git@github.com for ssh.
#[test]
fn github_com_stays_named() {
    let said = "fatal: unable to access 'https://github.com/o/r@2.git/': Could not resolve host: github.com";
    let expected = "fatal: unable to access 'a github.com URL that is not shown, as it may hold a login': Could not \
                    resolve host: github.com";
    assert_eq!(shown(said, "https://github.com/o/r@2.git"), expected);
    let refused = "git@github.com: Permission denied (publickey).";
    let urls = ["git@github.com:o/r.git", "https://git:s3cret@github.com/o/r.git"].map(String::from);
    assert_eq!(without_logins(refused, &urls), refused);
}

#[test]
fn what_is_said_of_urls_without_a_secret_stays_word_for_word() {
    let said = "git@h.example: Permission denied; 'https://me@h.example/o/r@2.git' o/r@2.git h.example:o";
    for url in [
        "https://h.example:8443/o/r.git",
        "git@h.example:o/r.git",
        "git@h.example:o/r@2.git",
        "ssh://git@h.example/o/r@2.git",
        "ssh://git@h.example:o/r.git",
        "me@h.example:o/r.git",
        "ssh://me@h.example:22/o/r.git",
        "/srv/me@h.example/r.git",
        "file:///srv/me@h.example/r.git",
        "../r.git",
    ] {
        assert_eq!(shown(said, url), said, "{url}");
    }
    assert_eq!(without_logins(said, &[]), said);
}

/// A login that is an ordinary word is hidden as a login alone.
#[test]
fn words_that_are_also_a_login_stay() {
    let said = "git -C /srv/git fetch origin failed: fatal: not a git repository; remote: denied to git";
    assert_eq!(shown(said, "https://git:remote@h.example/git/r.git"), said);
    assert_eq!(shown(said, "https://git/remote@h.example/r.git"), said);
}
