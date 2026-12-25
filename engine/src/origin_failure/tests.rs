//! known_words' text, and that what is left out changes no verdict of origin_unreachable.
//!
//! Not here: when a Host leaves words out (crate::host::origin_urls' tests); the tries after an outage
//! (crate::workflow::origin's).

use super::*;

#[test]
fn only_known_words_are_shown() {
    let said = "remote: s3cret\nfatal: unable to access 'https://s3cret@github.com/': Could not resolve host: s3cret";
    assert_eq!(known_words(said, true), "unable to access; Could not resolve host; github.com");
    assert_eq!(known_words("s3cret", true), "");
}

#[test]
fn githubs_ssh_name_is_shown_only_where_it_cannot_be_the_end_of_a_password() {
    let said = "git@github.com: Permission denied (publickey).";
    assert_eq!(known_words(said, true), "Permission denied; github.com; git@github.com");
    assert_eq!(known_words(said, false), "Permission denied; github.com");
}

#[test]
fn an_outage_is_told_from_a_final_answer_by_the_known_words_alone() {
    let unreachable = |said: &str| origin_unreachable(&OrchestratorError(said.to_string()));
    for (said, outage) in [
        ("fatal: unable to access 'https://h/': Could not resolve host: h", true),
        ("h: Permission denied (publickey).\nfatal: Could not read from remote repository.", true),
        ("fatal: unable to access 'https://h/': The requested URL returned error: 403", false),
        ("ERROR: Permission to o/r denied to u.\nfatal: Could not read from remote repository.", false),
        ("fatal: couldn't find remote ref main", false),
        ("fatal: could not read Password for 'https://u@h'", false),
        ("words nobody knows", false),
    ] {
        assert_eq!(unreachable(said), outage, "{said}");
        assert_eq!(unreachable(&known_words(said, false)), outage, "{said}");
    }
}
