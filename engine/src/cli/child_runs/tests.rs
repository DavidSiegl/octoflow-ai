use std::os::unix::process::ExitStatusExt;
use std::time::{Duration, Instant};

use nix::sys::signal::Signal;

use super::*;
use crate::cli::fixture::Cli;

fn args(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| w.to_string()).collect()
}

#[test]
fn a_sigterm_that_reached_drain_alone_is_passed_on_to_each_child_once() {
    let cli = Cli::new();
    cli.f.interrupt.raise();
    cli.with(|world| {
        let children = ProcessChildren::of("sleep", || Some(Signal::SIGTERM));
        let started = Instant::now();
        for _ in 0..2 {
            children.start(world, &args(&["30"]), None).unwrap();
        }
        for _ in 0..2 {
            let (_, exited) = children.wait_any(world).unwrap();
            assert_eq!(exited.unwrap().status.signal(), Some(Signal::SIGTERM as i32));
        }
        assert!(children.wait_any(world).is_none());
        assert!(started.elapsed() < Duration::from_secs(10));
    });
}

#[test]
fn a_sigint_is_not_passed_on_to_the_child_which_the_terminal_reached_itself() {
    let cli = Cli::new();
    cli.f.interrupt.raise();
    cli.with(|world| {
        let children = ProcessChildren::of("sleep", || None);
        children.start(world, &args(&["0.3"]), None).unwrap();
        let (_, exited) = children.wait_any(world).unwrap();
        assert_eq!(exited.unwrap().status.code(), Some(0));
    });
}

#[test]
fn the_child_that_exits_first_is_given_first_by_the_key_its_start_gave() {
    let cli = Cli::new();
    cli.with(|world| {
        let children = ProcessChildren::of("sleep", || None);
        let slow = children.start(world, &args(&["0.6"]), None).unwrap();
        let quick = children.start(world, &args(&["0.1"]), None).unwrap();
        assert_ne!(slow, quick);
        let given: Vec<usize> = std::iter::from_fn(|| children.wait_any(world).map(|(key, _)| key)).collect();
        assert_eq!(given, [quick, slow]);
    });
}

#[test]
fn a_prefixed_child_reads_no_terminal() {
    let cli = Cli::new();
    cli.with(|world| {
        let children = ProcessChildren::of("sh", || None);
        // read fails at once on /dev/null's end, where a terminal would wait for a line.
        children.start(world, &args(&["-c", "read line && exit 3 || exit 4"]), Some("a")).unwrap();
        let (_, exited) = children.wait_any(world).unwrap();
        assert_eq!(exited.unwrap().status.code(), Some(4));
    });
}

#[test]
fn a_child_that_cannot_be_started_names_its_program() {
    let cli = Cli::new();
    cli.with(|world| {
        let children = ProcessChildren::of("/gone/octoflow", || None);
        let e = children.start(world, &args(&["run"]), Some("a")).unwrap_err();
        assert!(e.0.starts_with("cannot run /gone/octoflow: "), "{e}");
        assert!(children.wait_any(world).is_none());
    });
}

#[test]
fn each_line_is_copied_after_its_prefix_the_last_given_a_line_end() {
    let cases: [(&[u8], &[u8]); 4] = [
        (b"", b""),
        (b"one\ntwo\n", b"[a/02] one\n[a/02] two\n"),
        (b"one\n\nlast", b"[a/02] one\n[a/02] \n[a/02] last\n"),
        (b"\xff\n", b"[a/02] \xff\n"),
    ];
    for (from, expected) in cases {
        let mut to = vec![];
        copy_prefixed(from, "a/02", &mut to).unwrap();
        assert_eq!(to, expected, "{:?}", String::from_utf8_lossy(from));
    }
}
