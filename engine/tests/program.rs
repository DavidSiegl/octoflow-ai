//! The orchestrator program as the human runs it (src/main.rs): its exit statuses and last lines, with herdr played
//! by a script on its PATH. What it does in between, run and resume to their verdicts, is the e2e scenarios'
//! (engine/e2e) and crate::cli's tests'.
//!
//! Linux only, as the engine's other process tests: GNU env starts the program with SIGINT, SIGTERM and SIGHUP at
//! their default, whatever the test's own process does with them (Jenkins runs the tests with SIGINT ignored).

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use nix::sys::signal::{killpg, Signal};
use nix::unistd::Pid;

/// How long a test waits for the program to get somewhere, before it fails.
const PATIENCE: Duration = Duration::from_secs(30);

/// A directory of the test's own, `octoflow-program-<name>-` and a suffix no other directory has, under TMPDIR (else
/// /tmp), with an empty bin; removed with everything in it when dropped.
struct Dir(tempfile::TempDir);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = tempfile::Builder::new()
            .prefix(&format!("octoflow-program-{name}-"))
            .tempdir()
            .unwrap_or_else(|e| panic!("making a directory for {name}: {e}"));
        std::fs::create_dir(dir.path().join("bin")).expect("a bin for the test");
        Dir(dir)
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    /// Put an executable script named name, whose text is script, in the directory's bin, by a child process; for
    /// why a child process writes it: `tool` in engine/src/host/tests.rs.
    fn tool(&self, name: &str, script: &str) {
        let path = self.path().join("bin").join(name);
        let written = Command::new("sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&path)
            .arg(script)
            .status()
            .unwrap_or_else(|e| panic!("writing the script {}: {e}", path.display()));
        assert!(written.success(), "writing the script {}: {written}", path.display());
    }
}

/// The program, with args, started with SIGINT, SIGTERM and SIGHUP at their default, in a process group of its own,
/// its PATH beginning with dir's bin, and HERDR_ENV as herdr_env gives it.
fn program(dir: &Dir, args: &[&str], herdr_env: Option<&str>) -> Command {
    let mut command = Command::new("env");
    command.arg("--default-signal=INT,TERM,HUP").arg(env!("CARGO_BIN_EXE_octoflow")).args(args);
    let path = format!("{}:{}", dir.path().join("bin").display(), std::env::var("PATH").unwrap_or_default());
    command.env("PATH", path).env("XDG_CONFIG_HOME", dir.path().join("config")).env_remove("HERDR_ENV");
    if let Some(value) = herdr_env {
        command.env("HERDR_ENV", value);
    }
    command.current_dir(dir.path()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    command
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The text of path, once it ends with a newline; panics after PATIENCE, or at once when path cannot be read for a
/// reason other than not existing yet. A script's `echo ... > path` creates the file before it writes the line, so the
/// file existing does not mean the line is in it.
fn wait_for_line(path: &Path) -> String {
    let start = Instant::now();
    loop {
        // Not there yet, or a part of the line: the script is not done writing it.
        match std::fs::read_to_string(path) {
            Ok(text) if text.ends_with('\n') => return text,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("reading {}: {e}", path.display()),
        }
        assert!(start.elapsed() < PATIENCE, "{} was not written", path.display());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_run_outside_a_herdr_pane_without_a_machine_is_refused() {
    let dir = Dir::new("pane");
    let out = program(&dir, &["run", "a task"], None).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "error: not inside a herdr pane; run from herdr, or pass --machine\n");
    assert!(out.stdout.is_empty());
}

#[test]
fn an_acp_resume_outside_a_herdr_pane_is_not_refused_and_acp_with_a_machine_is_a_usage_error() {
    let dir = Dir::new("acp");
    let out = program(&dir, &["resume", "b0b0b0", "--acp"], None).output().expect("the program runs");
    let both = program(&dir, &["run", "--acp", "--machine", "m", "a task"], None).output().expect("the program runs");
    let help = program(&dir, &["run", "--help"], None).output().expect("the program runs");

    let project = std::fs::canonicalize(dir.path()).expect("the directory resolves");
    assert_eq!(stderr(&out), format!("error: no run b0b0b0 under {}/.octoflow-ai/runs\n", project.display()));
    assert_eq!(both.status.code(), Some(2), "{}", stderr(&both));
    assert!(stderr(&both).contains("--machine"), "{}", stderr(&both));
    assert!(!String::from_utf8_lossy(&help.stdout).contains("--acp"));
}

#[test]
fn a_command_about_runs_outside_a_herdr_pane_is_refused_but_workflows_is_not() {
    // The workflows command needs no herdr.
    let dir = Dir::new("herdrless");
    let out = program(&dir, &["list"], Some("")).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(stderr(&out), "error: not inside a herdr pane; run from herdr, or pass --machine\n");
    let out = program(&dir, &["workflows"], None).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("default  built in\n"));
}

#[test]
fn the_hints_and_the_usage_name_the_program_by_the_file_name_it_was_invoked_by() {
    let dir = Dir::new("invoked");
    let hint = |out: &Output| {
        let stdout = String::from_utf8_lossy(&out.stdout);
        stdout.lines().find(|l| l.contains(" workflows NAME`")).map(String::from)
    };
    let out = program(&dir, &["workflows"], None).output().expect("the program runs");
    assert!(hint(&out).is_some_and(|l| l.contains("`octoflow workflows NAME`")), "{:?}", hint(&out));
    let out = Command::new(env!("CARGO_BIN_EXE_octoflow"))
        .arg0("/usr/local/bin/orchestrator")
        .arg("workflows")
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .expect("the program runs");
    assert!(hint(&out).is_some_and(|l| l.contains("`orchestrator workflows NAME`")), "{:?}", hint(&out));
    let out = Command::new(env!("CARGO_BIN_EXE_octoflow"))
        .arg0("orchestrator")
        .arg("--bogus")
        .env("XDG_CONFIG_HOME", dir.path().join("config"))
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .expect("the program runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("Usage: orchestrator "), "{}", stderr(&out));
}

#[test]
fn standard_output_that_takes_no_write_is_an_error() {
    // What the command prints is its product, so not printing it is an error.
    let dir = Dir::new("full");
    let full = std::fs::OpenOptions::new().write(true).open("/dev/full").expect("/dev/full opens");
    let out = program(&dir, &["workflows"], None).stdout(full).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).starts_with("error: cannot write standard output: "), "{}", stderr(&out));
}

#[test]
fn no_arguments_print_the_help_as_a_usage_error() {
    let dir = Dir::new("no-args");
    let out = program(&dir, &[], None).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("Commands:") && stderr(&out).contains("workflows"), "{}", stderr(&out));
    assert!(out.stdout.is_empty());
}

#[test]
fn a_usage_error_exits_2() {
    let dir = Dir::new("usage");
    let out = program(&dir, &["run", "--max-rounds", "0", "t"], Some("1")).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("--max-rounds must be at least 1"), "{}", stderr(&out));
    let out = program(&dir, &["--help"], None).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stdout).contains("resume"));
}

#[test]
fn a_ctrl_c_before_the_run_exits_130_with_the_interrupted_note() {
    // herdr is asked for the machine's SSH target, and hangs there until the Ctrl-C stops it.
    let dir = Dir::new("ctrl-c");
    let asked = dir.path().join("asked");
    dir.tool("herdr", &format!("#!/bin/sh\necho \"$@\" > '{}'\nexec sleep 600\n", asked.display()));
    let child = program(&dir, &["resume", "a1b2c3", "--machine", "box", "--cwd", "/p"], None)
        .spawn()
        .expect("the program starts");
    let args = wait_for_line(&asked);
    let started = Instant::now();
    // The group the program leads, which this test made for it.
    killpg(Pid::from_raw(child.id() as i32), Signal::SIGINT).expect("the program's group is signalled");
    let out = child.wait_with_output().expect("the program ends");
    assert!(started.elapsed() < PATIENCE);
    assert_eq!(args, "machine list --json\n");
    assert_eq!(out.status.code(), Some(130), "{}", stderr(&out));
    assert_eq!(stderr(&out), "interrupted; the role agents keep running in herdr\n");
}

#[test]
fn a_sigterm_or_a_sighup_before_the_run_ends_the_program_by_it_with_the_interrupted_note() {
    for signal in [Signal::SIGTERM, Signal::SIGHUP] {
        // As in the Ctrl-C's case: herdr hangs until the signal stops it, and leaves its pid.
        let dir = Dir::new(&format!("signal-{}", signal as i32));
        let pid = dir.path().join("pid");
        dir.tool("herdr", &format!("#!/bin/sh\necho $$ > '{}'\nexec sleep 600\n", pid.display()));
        let child = program(&dir, &["resume", "a1b2c3", "--machine", "box", "--cwd", "/p"], None)
            .spawn()
            .expect("the program starts");
        let herdr: u32 = wait_for_line(&pid).trim().parse().expect("herdr's pid");
        let started = Instant::now();
        killpg(Pid::from_raw(child.id() as i32), signal).expect("the program's group is signalled");
        let out = child.wait_with_output().expect("the program ends");
        assert!(started.elapsed() < PATIENCE);
        assert_eq!(out.status.signal(), Some(signal as i32), "{signal}: {:?}, {}", out.status, stderr(&out));
        assert_eq!(stderr(&out), "interrupted; the role agents keep running in herdr\n");
        // herdr ran in a group of its own, which the signal did not reach: the program stopped it.
        assert!(!Path::new(&format!("/proc/{herdr}")).exists(), "herdr outlived the {signal}");
    }
}

#[test]
fn a_resume_of_no_run_names_where_it_looked() {
    // In a herdr pane, the project being the current directory: everything but the run's state is there.
    let dir = Dir::new("no-run");
    let out = program(&dir, &["resume", "b0b0b0"], Some("1")).output().expect("the program runs");
    assert_eq!(out.status.code(), Some(1));
    let project = std::fs::canonicalize(dir.path()).expect("the directory resolves");
    assert_eq!(stderr(&out), format!("error: no run b0b0b0 under {}/.octoflow-ai/runs\n", project.display()));
}

#[test]
fn a_cwd_that_is_no_directory_is_an_error_naming_it() {
    let dir = Dir::new("no-cwd");
    for (cwd, why) in [("/nonexistent", "no such directory"), ("/dev/null", "not a directory")] {
        let out = program(&dir, &["list", "--cwd", cwd], Some("1")).output().expect("the program runs");
        assert_eq!((out.status.code(), stderr(&out)), (Some(1), format!("error: --cwd {cwd}: {why}\n")));
    }
}

#[test]
fn a_relative_cwd_in_a_directory_that_may_not_be_searched_is_refused_at_once() {
    let dir = Dir::new("shut-cwd");
    let shut = dir.path().join("shut");
    std::fs::create_dir_all(shut.join("proj")).unwrap();
    // Entered first and shut then, as a user gets there who starts the program as another, with sudo -u.
    let script = "cd \"$1\" && shift && chmod 000 . && exec \"$@\"";
    let said = ["nosuch", "proj", "."].map(|cwd| {
        let mut command = Command::new("sh");
        command.args(["-c", script, "sh"]).arg(&shut).arg(env!("CARGO_BIN_EXE_octoflow")).args(["list", "--cwd", cwd]);
        command.env("HERDR_ENV", "1").env("XDG_CONFIG_HOME", dir.path().join("config"));
        let out = command.output().expect("sh runs");
        // Before the asserts, so that the next can enter it and dir can be removed whatever they say.
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
        (cwd, stderr(&out))
    });
    for (cwd, said) in said {
        assert!(said.starts_with(&format!("error: --cwd {cwd}: cannot be entered: ")), "{said}");
        assert!(!said.contains("timed out"), "{said}");
    }
}

#[test]
fn a_run_is_named_by_the_time_in_the_machine_s_zone() {
    // herdr fails the run's first command, once its state is saved under its id.
    let dir = Dir::new("run-id");
    dir.tool("herdr", "#!/bin/sh\nexit 1\n");
    // A zone as a POSIX rule, which needs no database: 5:45 east of UTC.
    let zone = "<+0545>-5:45";
    let clock = jiff::tz::TimeZone::posix(zone).expect("a zone");
    let shown = |at: jiff::Timestamp| clock.to_datetime(at).strftime("%Y%m%d-%H%M%S").to_string();
    let before = shown(jiff::Timestamp::now());
    let out =
        program(&dir, &["run", "--no-pr", "a task"], Some("1")).env("TZ", zone).output().expect("the program runs");
    let after = shown(jiff::Timestamp::now());
    assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
    let runs: Vec<String> = std::fs::read_dir(dir.path().join(".octoflow-ai/runs"))
        .expect("the run's state was saved")
        .map(|entry| entry.expect("an entry").file_name().into_string().expect("a UTF-8 name"))
        .collect();
    let [id] = &runs[..] else { panic!("runs: {runs:?}") };
    let time = &id[..15];
    assert!(before.as_str() <= time && time <= after.as_str(), "{id} is not between {before} and {after}");
}

// -- serve as a process, and project_host through it --------------------------------------------------------------

/// A started serve, its first line read: the process, its url and token, and the rest of its standard output.
struct Serving {
    child: std::process::Child,
    url: String,
    token: String,
    rest: std::io::BufReader<std::process::ChildStdout>,
}

impl Serving {
    /// serve with args, started as program starts it, once it has printed its first line, which must be its one
    /// JSON line with exactly url and token.
    fn start(dir: &Dir, args: &[&str]) -> Serving {
        Serving::start_as(program(dir, &[&["serve"], args].concat(), None))
    }

    fn start_as(mut command: Command) -> Serving {
        use std::io::BufRead;
        let mut child = command.spawn().expect("serve starts");
        let mut rest = std::io::BufReader::new(child.stdout.take().expect("its stdout is piped"));
        let mut line = String::new();
        rest.read_line(&mut line).expect("serve prints its line");
        let first: serde_json::Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{line:?}: {e}"));
        let keys: Vec<&String> = first.as_object().expect("an object").keys().collect();
        assert_eq!(keys, ["url", "token"], "{line}");
        let field = |key: &str| first[key].as_str().expect("a string").to_string();
        Serving { child, url: field("url"), token: field("token"), rest }
    }

    fn port(&self) -> u16 {
        self.url
            .strip_prefix("http://127.0.0.1:")
            .and_then(|p| p.parse().ok())
            .unwrap_or_else(|| panic!("{}", self.url))
    }

    /// The status and body of a GET of target with the token in its query.
    fn get(&self, target: &str) -> (u16, String) {
        use std::io::{Read, Write};
        let mut conn = std::net::TcpStream::connect(("127.0.0.1", self.port())).expect("serve takes the connection");
        conn.set_read_timeout(Some(PATIENCE)).unwrap();
        let sep = if target.contains('?') { '&' } else { '?' };
        let request = format!(
            "GET {target}{sep}token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            self.token,
            self.port()
        );
        conn.write_all(request.as_bytes()).unwrap();
        let mut reply = String::new();
        let _ = conn.read_to_string(&mut reply);
        let (head, body) = reply.split_once("\r\n\r\n").unwrap_or_else(|| panic!("no reply: {reply:?}"));
        let status = head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or_else(|| panic!("{head}"));
        (status, body.to_string())
    }

    /// Signal the group serve leads, which this test made for it, and give how it ended and what it wrote after its
    /// first line, on stdout and on stderr.
    fn stop(mut self, signal: Signal) -> (std::process::ExitStatus, String, String) {
        use std::io::Read;
        killpg(Pid::from_raw(self.child.id() as i32), signal).expect("serve's group is signalled");
        let mut out = String::new();
        self.rest.read_to_string(&mut out).expect("serve's stdout is read");
        let mut err = String::new();
        self.child
            .stderr
            .take()
            .expect("its stderr is piped")
            .read_to_string(&mut err)
            .expect("serve's stderr is read");
        (self.child.wait().expect("serve ends"), out, err)
    }
}

/// The path a URL's query takes for dir, percent-encoded.
fn encoded(dir: &Path) -> String {
    let unreserved = |b: u8| b.is_ascii_alphanumeric() || b"/-_.".contains(&b);
    let escaped = |b: u8| if unreserved(b) { char::from(b).to_string() } else { format!("%{b:02X}") };
    dir.display().to_string().bytes().map(escaped).collect()
}

#[test]
fn serve_prints_one_json_line_then_serves_until_a_sigint_or_sigterm() {
    // Without a herdr pane: serve needs none.
    for signal in [Signal::SIGTERM, Signal::SIGINT] {
        let dir = Dir::new(&format!("serve-{}", signal as i32));
        let serving = Serving::start(&dir, &["--origin", "tauri://localhost"]);
        assert!(serving.url.starts_with("http://127.0.0.1:"), "{}", serving.url);
        assert_eq!(serving.token.len(), 43);
        let (status, body) = serving.get(&format!("/runs?cwd={}", encoded(dir.path())));
        assert_eq!((status, body.as_str()), (200, r#"{"version":1,"runs":[]}"#));
        let (ended, out, err) = serving.stop(signal);
        assert_eq!(ended.code(), Some(0), "{signal}: {ended:?}");
        // Nothing more on standard output or standard error: no request is logged, the token least of all.
        assert_eq!((out.as_str(), err.as_str()), ("", ""), "{signal}");
    }
}

#[test]
fn serve_ends_at_a_sighup_by_it() {
    // serve handles only SIGINT and SIGTERM; SIGHUP's default action ends it.
    let dir = Dir::new("serve-hup");
    let (ended, _, err) = Serving::start(&dir, &[]).stop(Signal::SIGHUP);
    assert_eq!(ended.signal(), Some(Signal::SIGHUP as i32), "{ended:?}: {err}");
}

#[test]
fn serve_stops_at_a_sigint_it_started_with_ignored() {
    // serve installs its own SIGINT handling over the ignored disposition a Jenkins sh step starts it with.
    let dir = Dir::new("serve-ignored");
    let command = program(&dir, &["serve"], None);
    let args: Vec<_> = command.get_args().map(|a| a.to_os_string()).collect();
    let mut ignoring = Command::new("env");
    ignoring.args(["--default-signal=TERM,HUP", "--ignore-signal=INT"]).args(&args[1..]);
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => ignoring.env(key, value),
            None => ignoring.env_remove(key),
        };
    }
    ignoring
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let (ended, _, err) = Serving::start_as(ignoring).stop(Signal::SIGINT);
    assert_eq!(ended.code(), Some(0), "{ended:?}: {err}");
}

#[test]
fn serve_with_a_closed_stdout_ends_naming_why() {
    // serve's standard output is a pipe whose reader has gone, as when the app quit before reading the line.
    let dir = Dir::new("serve-closed");
    let (reader, writer) = nix::unistd::pipe().expect("a pipe");
    drop(reader);
    let child = program(&dir, &["serve"], None).stdout(Stdio::from(writer)).spawn().expect("serve starts");
    let out = child.wait_with_output().expect("serve ends");
    assert_eq!(out.status.code(), Some(1), "{:?}", out.status);
    assert_eq!(stderr(&out), "error: cannot print the server's address: Broken pipe\n");
}

#[test]
fn serve_until_stdin_closes_stops_when_the_pipe_or_socket_it_reads_from_closes() {
    // As the desktop app's sidecar, whose standard input is a pipe the app holds until it exits, however it exits; a
    // socket is what Node gives a child for a pipe.
    use std::io::Read;
    use std::os::fd::OwnedFd;
    for kind in ["pipe", "socket"] {
        let dir = Dir::new(&format!("serve-stdin-{kind}"));
        let mut command = program(&dir, &["serve", "--until-stdin-closes"], None);
        // The socket's end this test holds, closed with the pipe's below; a pipe's is the child's stdin.
        let ours = if kind == "pipe" {
            command.stdin(Stdio::piped());
            None
        } else {
            let (ours, theirs) = std::os::unix::net::UnixStream::pair().expect("a socket pair");
            command.stdin(Stdio::from(OwnedFd::from(theirs)));
            Some(ours)
        };
        let mut serving = Serving::start_as(command);
        assert_eq!(serving.get(&format!("/runs?cwd={}", encoded(dir.path()))).0, 200, "{kind}");
        drop(serving.child.stdin.take());
        drop(ours);
        let closed = Instant::now();
        let ended = loop {
            if let Some(ended) = serving.child.try_wait().expect("serve is waited for") {
                break ended;
            }
            assert!(closed.elapsed() < PATIENCE, "{kind}: serve still runs after its standard input closed");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut err = String::new();
        serving.child.stderr.take().expect("its stderr is piped").read_to_string(&mut err).expect("stderr is read");
        assert_eq!(ended.code(), Some(0), "{kind}: {ended:?}: {err}");
        assert_eq!(err, "", "{kind}");
    }
}

#[test]
fn serve_keeps_serving_when_its_standard_input_closes_unless_asked() {
    // As `ssh -n host octoflow serve` or `true | octoflow serve`, whose standard input is a pipe already at its end.
    let dir = Dir::new("serve-stdin-ignored");
    let mut command = program(&dir, &["serve"], None);
    command.stdin(Stdio::piped());
    let mut serving = Serving::start_as(command);
    drop(serving.child.stdin.take());
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(serving.child.try_wait().expect("serve is waited for"), None, "serve stopped");
    assert_eq!(serving.get(&format!("/runs?cwd={}", encoded(dir.path()))).0, 200);
    let (ended, _, err) = serving.stop(Signal::SIGTERM);
    assert_eq!(ended.code(), Some(0), "{ended:?}: {err}");
}

#[test]
fn serve_reads_a_project_without_asking_herdr() {
    let dir = Dir::new("serve-no-herdr");
    let asked = dir.path().join("asked");
    dir.tool("herdr", &format!("#!/bin/sh\necho \"herdr $*\" >> '{}'\n", asked.display()));
    let project = dir.path().join("proj");
    std::fs::create_dir_all(project.join(".octoflow-ai/runs/20261024-120000-5e7e00")).unwrap();
    let state = r#"{"format": 2, "run_id": "20261024-120000-5e7e00", "task": "t", "phase": "build", "round": 1}"#;
    std::fs::write(project.join(".octoflow-ai/runs/20261024-120000-5e7e00/state.json"), state).unwrap();
    let serving = Serving::start(&dir, &[]);
    // A machine, as an app before 0.94.0 saved and sent it, is no parameter of serve's: the project is read here.
    let (status, body) = serving.get(&format!("/runs?cwd={}&machine=box", encoded(&project)));
    assert_eq!(status, 200, "{body}");
    let record: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(record["runs"][0]["id"], "20261024-120000-5e7e00");
    assert!(!asked.exists(), "{:?}", std::fs::read_to_string(&asked));
    let (ended, _, err) = serving.stop(Signal::SIGTERM);
    assert_eq!(ended.code(), Some(0), "{err}");
}

#[test]
fn complete_prints_each_shell_s_registration_naming_octoflow_not_the_binary_s_path() {
    let dir = Dir::new("complete-registration");
    for shell in ["bash", "zsh", "fish"] {
        let out = program(&dir, &[], None).env("OCTOFLOW_COMPLETE", shell).output().expect("octoflow runs");
        let script = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{shell}: {}", stderr(&out));
        assert!(script.contains("OCTOFLOW_COMPLETE=") && script.contains("octoflow"), "{shell}: {script}");
        assert!(!script.contains(env!("CARGO_BIN_EXE_octoflow")), "{shell}: {script}");
        assert_eq!(stderr(&out), "", "{shell}");
    }
}

#[test]
fn the_deb_s_completion_scripts_are_what_the_program_prints() {
    let dir = Dir::new("complete-packaged");
    let packaged = Path::new(env!("CARGO_MANIFEST_DIR")).join("../packaging/completions");
    // The zsh script's last line is generate.sh's, which says why it is there.
    for (shell, file, appended) in [
        ("bash", "octoflow", ""),
        ("zsh", "_octoflow", "_clap_dynamic_completer_octoflow \"$@\"\n"),
        ("fish", "octoflow.fish", ""),
    ] {
        let out = program(&dir, &[], None).env("OCTOFLOW_COMPLETE", shell).output().expect("octoflow runs");
        assert_eq!(out.status.code(), Some(0), "{shell}: {}", stderr(&out));
        // generate.sh writes the script as a shell's $(...) reads it: its trailing newlines made one.
        let printed = String::from_utf8_lossy(&out.stdout);
        let expected = format!("{}\n{appended}", printed.trim_end_matches('\n'));
        let path = packaged.join(file);
        let committed = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        assert!(
            committed == expected,
            "packaging/completions/{file} is not what OCTOFLOW_COMPLETE={shell} octoflow prints; run \
             packaging/completions/generate.sh and commit what it writes"
        );
    }
}

#[test]
fn a_command_runs_with_clap_complete_s_default_variable_complete_exported() {
    let dir = Dir::new("complete-other-variable");
    let out = program(&dir, &["workflows"], None).env("COMPLETE", "1").output().expect("octoflow runs");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("default  built in\n"));
}

#[test]
fn complete_offers_the_runs_of_the_project_the_line_names() {
    let dir = Dir::new("complete-runs");
    let run = dir.path().join("proj/.octoflow-ai/runs/20261024-120000-5e7e00");
    std::fs::create_dir_all(&run).unwrap();
    let state = r#"{"format": 2, "run_id": "20261024-120000-5e7e00", "task": "t", "phase": "build", "round": 1}"#;
    std::fs::write(run.join("state.json"), state).unwrap();
    let line = ["--", "octoflow", "resume", "--cwd", "proj", ""];
    let out = program(&dir, &line, None).env("OCTOFLOW_COMPLETE", "fish").output().expect("octoflow runs");
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    // The run first, then the flags an empty word may also be; this state.json, of a format 2 short of fields, is
    // unreadable.
    let answer = String::from_utf8_lossy(&out.stdout);
    assert_eq!(answer.lines().next(), Some("5e7e00\tunreadable: t"), "{answer}");
}
