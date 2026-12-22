//! drain and specs whose status it cannot read, and what a dry run says of the specs that wait.

use super::*;

#[test]
fn a_spec_without_a_known_status_is_held_for_the_human_by_name() {
    let d = Drain::new();
    d.spec("a", &ready("A"));
    d.spec("b", &spec_text("B", Some("Ready-For-Agent"), &[]));
    d.spec("c", "# C\n\n**Status:** ready-for-agent\n");
    d.spec("d", &spec_text("D", Some(""), &[]));
    d.spec("e", &spec_text("E", Some("typo"), &[]));
    d.ticket("e", "01-x", &spec_text("X", Some(SPEC_READY), &[]));
    let held = "b needs the human: it has an unknown status, `Ready-For-Agent`\n\
                c needs the human: it has no Status: line in its header\n\
                d needs the human: it has an empty Status: line\n\
                e needs the human: it has an unknown status, `typo`\n";
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!((r.status, r.out), (EXIT_ERROR, format!("would run, in order: a\n{held}")), "{}", r.err);
    let r = d.drain(vec![approved(PR_A, &[])], &[]);
    assert_eq!(r.status, EXIT_ERROR, "{}", r.err);
    assert_eq!(d.tasks(), ["A"]);
    assert!(r.out.ends_with(held), "{}", r.out);
    assert_eq!(d.header("b").0, some("Ready-For-Agent"));
}

#[test]
fn a_dry_run_names_what_each_ready_spec_waits_on() {
    let d = Drain::new();
    d.spec("a", &spec_text("A", Some("needs-triage"), &[]));
    d.spec("b", &spec_text("B", Some(SPEC_READY), &["Blocked by: a"]));
    let r = d.drain(vec![], &["--dry-run"]);
    assert_eq!((r.status, r.out.as_str()), (0, "would run no spec\nb waits on:\n    a: needs-triage\n"));
}
