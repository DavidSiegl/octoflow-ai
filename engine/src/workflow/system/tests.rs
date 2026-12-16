//! The real run's clocks and human: SystemClocks and LocalHuman.

use crate::herdr::ProcessHerdr;
use std::time::{Duration, Instant};

use super::*;
use crate::host::tests::{environment, tool};
use crate::test_support::TempDir;

#[test]
fn the_clocks_are_the_systems() {
    let interrupt = Interrupt::new();
    let clocks = SystemClocks::new(&interrupt).unwrap();
    let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs_f64();
    assert!((clocks.wall() - wall).abs() < 5.0);
    let now = clock_gettime(ClockId::CLOCK_MONOTONIC).unwrap();
    assert!((clocks.monotonic() - now.tv_sec() as f64).abs() < 5.0);
    let (start, before) = (Instant::now(), clocks.monotonic());
    clocks.sleep(0.05);
    assert!(start.elapsed() >= Duration::from_millis(50));
    assert!(clocks.monotonic() - before >= 0.05);
    // The Ctrl-C cuts a sleep short, a sleep of no time is none, and neither is one of a time that is not one.
    interrupt.raise();
    let start = Instant::now();
    clocks.sleep(600.0);
    interrupt.catch();
    clocks.sleep(-1.0);
    clocks.sleep(f64::NAN);
    assert!(start.elapsed() < Duration::from_secs(60));
}

#[test]
fn the_human_is_notified_through_the_local_herdr() {
    let d = TempDir::new();
    let args = d.join("args");
    tool(&d.path(), "herdr", &format!("#!/bin/sh\necho \"$@\" > '{args}'\necho '{{\"result\": {{}}}}'\n"));
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &Interrupt::new());
    let human = LocalHuman::new(Box::new(herdr), None);
    human.notify("Run finished: APPROVE", "the task");
    assert_eq!(
        std::fs::read_to_string(&args).unwrap(),
        "notification show Run finished: APPROVE --body the task --sound request\n"
    );
    // A notification that fails costs only itself.
    tool(&d.path(), "herdr", "#!/bin/sh\nexit 3\n");
    human.notify("t", "b");
    human.log("a line");
    assert!(format!("{:?}", LocalHuman::new(Box::new(ProcessHerdr::new(None, &Interrupt::new())), None))
        .contains("machine: None"));
}

#[test]
fn the_desktop_command_is_osascript_on_macos_and_notify_send_elsewhere_given_title_and_body_as_arguments() {
    let mac = desktop_command("macos", "Builder \"is\" waiting", "pane: it");
    let linux = desktop_command("linux", "-x", "b");

    assert_eq!(mac[0], "osascript");
    assert_eq!(mac[mac.len() - 2..], ["Builder \"is\" waiting".to_string(), "pane: it".to_string()]);
    assert!(mac.iter().any(|a| a.contains("item 1 of argv")), "{mac:?}");
    assert_eq!(linux, ["notify-send", "--app-name", "octoflow", "--", "-x", "b"]);
}

#[test]
fn a_run_over_acp_notifies_by_the_desktop_s_command_and_a_missing_one_is_an_error_once() {
    let d = TempDir::new();
    let args = d.join("args");
    for name in ["notify-send", "osascript"] {
        tool(&d.path(), name, &format!("#!/bin/sh\necho \"$@\" > '{args}'\n"));
    }
    let shown = DesktopNotify::in_environment([("PATH".into(), d.path().into())].into_iter());
    shown.notify("Builder is waiting for you", "the task").expect("shown");
    let expected = desktop_command(std::env::consts::OS, "Builder is waiting for you", "the task");
    assert_eq!(std::fs::read_to_string(&args).unwrap(), expected[1..].join(" ") + "\n");

    let empty = TempDir::new();
    let missing = DesktopNotify::in_environment([("PATH".into(), empty.path().into())].into_iter());
    let first = missing.notify("t", "b").expect_err("the command is missing");
    assert!(first.0.contains("is not installed"), "{first}");
    assert_eq!((missing.notify("t", "b"), missing.notify("t", "b")), (Ok(()), Ok(())));

    tool(&d.path(), "notify-send", "#!/bin/sh\necho no display >&2\nexit 1\n");
    tool(&d.path(), "osascript", "#!/bin/sh\necho no display >&2\nexit 1\n");
    let failed = shown.notify("t", "b").expect_err("the command fails");
    assert!(failed.0.ends_with("no display"), "{failed}");
}

/// What the file at path holds once until holds for it, waiting up to 10 seconds for a command that runs detached.
fn when_written(path: &str, until: impl Fn(&str) -> bool) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        if until(&text) || Instant::now() > deadline {
            return text;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The NotifyCommand that runs line, as OCTOFLOW_NOTIFY_COMMAND holding it gives it.
fn notify_command(line: &str) -> NotifyCommand {
    NotifyCommand::from_value(Some(line.into())).expect("a line that is not empty is a command")
}

#[test]
fn notify_command_gets_the_title_and_body_as_1_and_2_verbatim_beside_the_notifier() {
    let d = TempDir::new();
    let (args, got, ran) = (d.join("args"), d.join("got"), d.join("ran"));
    tool(&d.path(), "herdr", &format!("#!/bin/sh\necho \"$@\" > '{args}'\necho '{{\"result\": {{}}}}'\n"));
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &Interrupt::new());
    let human =
        LocalHuman::new(Box::new(herdr), Some(notify_command(&format!("printf '%s|%s\\n' \"$1\" \"$2\" >> '{got}'"))));
    let title = format!("Builder is blocked; $(touch '{ran}') \"x\"");
    let body = format!("$(touch '{ran}'); `touch '{ran}'` 'single' \"double\" $HOME");

    human.notify(&title, &body);

    assert_eq!(when_written(&got, |t| t.ends_with('\n')), format!("{title}|{body}\n"));
    assert!(std::fs::read_to_string(&args).unwrap().starts_with(&format!("notification show {title} --body")));
    assert!(!std::path::Path::new(&ran).exists(), "the body ran");
}

#[test]
fn notify_command_is_not_waited_for_and_leaves_no_zombie() {
    let d = TempDir::new();
    let pid = d.join("pid");
    let slow = notify_command(&format!("echo $$ > '{pid}.tmp' && mv '{pid}.tmp' '{pid}'; sleep 2"));

    let start = Instant::now();
    slow.run("t", "b", |line| panic!("{line}"));
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());

    let pid = when_written(&pid, |t| !t.is_empty());
    let pid: i32 = pid.trim().parse().expect("the command wrote its pid");
    // Gone, not a zombie: the thread that waited for it reaped it. A zombie keeps its /proc entry, so the wait is
    // for the entry, not for Detached::exited, which a zombie already satisfies. Without /proc (macOS) the entry is
    // never there, so the check holds without telling anything.
    let entry = format!("/proc/{pid}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::path::Path::new(&entry).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!std::path::Path::new(&entry).exists(), "{pid} is left");
}

#[test]
fn notify_command_that_fails_is_reported_once_and_still_run_by_later_notifications() {
    let d = TempDir::new();
    let runs = d.join("runs");
    let (sender, reports) = std::sync::mpsc::channel();
    let failing = notify_command(&format!("echo run >> '{runs}'; exit 3"));
    for _ in 0..3 {
        let sender = sender.clone();
        failing.run("t", "b", move |line| sender.send(line).unwrap());
    }
    drop(sender);
    // Every report closure is dropped once its command was waited for, which ends the channel.
    let reported: Vec<String> = reports.iter().collect();

    assert_eq!(reported.len(), 1, "{reported:?}");
    assert!(reported[0].starts_with("OCTOFLOW_NOTIFY_COMMAND failed (exit status: 3)"), "{reported:?}");
    assert_eq!(when_written(&runs, |t| t.lines().count() == 3), "run\nrun\nrun\n");

    let (sender, reports) = std::sync::mpsc::channel();
    notify_command("no-such-notify-command-anywhere").run("t", "b", move |line| sender.send(line).unwrap());
    let missing: Vec<String> = reports.iter().collect();
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("exit status: 127"), "{missing:?}");

    // Through the human, a failing command costs the notifier nothing and each notification still runs it; its one
    // log line goes to stderr (LocalHuman::notify), which the test does not read.
    tool(&d.path(), "herdr", &format!("#!/bin/sh\necho shown >> '{runs}'\necho '{{\"result\": {{}}}}'\n"));
    let herdr = ProcessHerdr::in_environment(None, environment(Some(&d.path()), &[]).into_iter(), &Interrupt::new());
    let human = LocalHuman::new(Box::new(herdr), Some(notify_command(&format!("echo run >> '{runs}'; exit 3"))));
    human.notify("t", "b");
    human.notify("t", "b");
    let text = when_written(&runs, |t| t.lines().count() == 7);
    assert_eq!((text.matches("shown").count(), text.matches("run").count()), (2, 5), "{text}");
}

#[test]
fn notify_command_unset_or_empty_is_none() {
    assert!(NotifyCommand::from_value(None).is_none());
    assert!(NotifyCommand::from_value(Some(OsString::new())).is_none());
    assert!(NotifyCommand::from_value(Some(" ".into())).is_some());
}
