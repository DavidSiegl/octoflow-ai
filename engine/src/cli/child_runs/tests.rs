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
    cli.with(|world| {
        let children = ProcessChildren::of("sleep", || None);
        children.start(world, &args(&["0.3"]), None).unwrap();
        // The Ctrl-C comes once the child runs, so the terminal gave it the SIGINT, and a second could cut its
        // release short.
        cli.f.interrupt.raise();
        let (_, exited) = children.wait_any(world).unwrap();
        assert_eq!(exited.unwrap().status.code(), Some(0));
    });
}

#[test]
fn a_child_started_after_a_ctrl_c_is_sent_the_sigint_it_missed() {
    let cli = Cli::new();
    cli.f.interrupt.raise();
    cli.with(|world| {
        let children = ProcessChildren::of("sleep", || None);
        let started = Instant::now();
        children.start(world, &args(&["30"]), Some("a")).unwrap();
        let (_, exited) = children.wait_any(world).unwrap();
        assert_eq!(exited.unwrap().status.signal(), Some(Signal::SIGINT as i32));
        assert!(started.elapsed() < Duration::from_secs(10));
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

/// A writer whose bytes the test reads once the threads that write to it have ended.
#[derive(Clone, Default)]
struct Shared(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

#[test]
fn a_childs_output_and_error_each_reach_their_own_stream_prefixed() {
    let mut child = Command::new("sh")
        .args(["-c", "echo out; echo err >&2; printf last"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (out, err) = (Shared::default(), Shared::default());
    let copies = pass_on(&mut child, "s/01", out.clone(), err.clone()).unwrap();
    assert!(child.wait().unwrap().success());
    for copy in copies {
        copy.join().unwrap().unwrap();
    }
    assert_eq!((out.text(), err.text()), ("[s/01] out\n[s/01] last\n".into(), "[s/01] err\n".into()));
}
