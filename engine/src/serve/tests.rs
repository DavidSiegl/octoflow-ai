//! serve's endpoints, security checks and events, and serve_command's in-process cases. An endpoint's answer is
//! asked of its Endpoints in the test's own thread (Answering), as a request that passed RunServer's checks; the
//! checks, headers and event streams are asked of a RunServer on a free port of 127.0.0.1 over a TCP connection of
//! the test's own (Served), so that each header and byte on the wire is the test's. The process cases are
//! engine/tests/program.rs'.

use std::io::{BufRead, BufReader};
use std::net::TcpStream;
use std::sync::mpsc;
use std::time::Instant;

use super::*;
use crate::acp_adapter::Installs;
use crate::cli::doctor::{Check, Level};
use crate::cli::forget::{self, Left, RunForgotten};
use crate::cli::listing::run_record;
use crate::constants::{APPROVE, METRICS_FILE, RUNS_DIR, SUMMARY_FILE, WORKTREES_DIR};
use crate::harness::Adapter;
use crate::host::tests::Repo;
use crate::http::quote;
use crate::json::ValueExt;
use crate::serve::fake::{reached, sweep_by, sweep_here, FakeConsole, ServeHost};
use crate::serve::pr_states::PR_STATE_KEPT;
use crate::state::{Backend, RunState};
use crate::test_support::{until_told, TempDir};
use serde_json::json;

/// The pairs as a query string, each name and value quoted (crate::http::quote), in the order given.
fn urlencode(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(name, value)| format!("{}={}", quote(name), quote(value))).collect::<Vec<_>>().join("&")
}

const SERVE_ID: &str = "20261024-120000-5e7e00";
const TAURI_ORIGIN: &str = "tauri://localhost";

fn run_dir() -> String {
    format!("/proj/{RUNS_DIR}/{SERVE_ID}")
}

/// A run's state.json as serve's tests save it, for run_id: a fresh run in round 1's build, with the extra keys.
fn serve_state(run_id: &str, extra: &[(&str, Value)]) -> String {
    let mut fresh = crate::state::RunState::new(run_id, "add a rate limiter", "/proj");
    (fresh.phase, fresh.round) = ("build".into(), 1);
    let Value::Object(mut state) = fresh.to_json() else { unreachable!("a state is saved as an object") };
    for (key, value) in extra {
        state.insert(key.to_string(), value.clone());
    }
    Value::Object(state).to_string()
}

/// A ServeHost for /proj that holds the run's state, as serve_state() saves it.
fn host_with_run() -> Arc<ServeHost> {
    let host = Arc::new(ServeHost::default());
    host.state().files.insert(format!("{}/state.json", run_dir()), serve_state(SERVE_ID, &[]));
    host
}

/// What a test's RunServer is started with, beside its projects and origins.
struct Options {
    /// How often its event streams poll.
    poll: Duration,
    /// Its setup checks and marker.
    setup: Setup,
    /// Where its workflow files are; by default a directory that is not there, so only the built-in ones.
    config: ConfigDir,
    /// How POST /run waits.
    wait: StartWait,
    /// The program its runs start by; None for its own, this test binary.
    run_program: Option<String>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            poll: SERVE_POLL,
            setup: unchecked(),
            config: ConfigDir::at("/nowhere/config"),
            wait: START_WAIT,
            run_program: None,
        }
    }
}

/// A RunServer for a test, the projects it connected, by cwd, and the herdr of every project.
struct Served {
    server: RunServer,
    port: u16,
    connects: Arc<Mutex<Vec<String>>>,
    console: Arc<FakeConsole>,
}

impl Served {
    /// A server whose every project is host's /proj.
    fn fake(host: &Arc<ServeHost>, origins: &[&str]) -> Served {
        Served::fake_polling(host, origins, SERVE_POLL)
    }

    fn fake_polling(host: &Arc<ServeHost>, origins: &[&str], poll: Duration) -> Served {
        Served::fake_with(host, origins, Options { poll, ..Options::default() })
    }

    /// A server whose every project is host's /proj, started with options.
    fn fake_with(host: &Arc<ServeHost>, origins: &[&str], options: Options) -> Served {
        let (connect, connects, console) = fake_connect(host);
        Served { console, ..Served::start(connect, origins, connects, options) }
    }

    /// A server whose projects are the real directories here.
    fn real() -> Served {
        Served::start(Box::new(project_host), &[], Arc::default(), Options::default())
    }

    fn start(connect: Box<Connect>, origins: &[&str], connects: Arc<Mutex<Vec<String>>>, options: Options) -> Served {
        let origins: Vec<String> = origins.iter().map(|o| o.to_string()).collect();
        let Options { poll, setup, config, wait, run_program } = options;
        let server = RunServer::start_polling(&origins, run_program, connect, setup, config, poll, wait)
            .expect("the server starts");
        let port = port_of(server.url());
        Served { server, port, connects, console: Arc::default() }
    }

    fn token(&self) -> String {
        self.server.token().to_string()
    }

    /// The reply to a GET of target with the token as a Bearer header, the server's Host and the headers given.
    fn get(&self, target: &str, headers: &[(&str, &str)]) -> Reply {
        let bearer = format!("Bearer {}", self.token());
        let mut all = vec![("Authorization", bearer.as_str())];
        all.extend_from_slice(headers);
        self.ask("GET", target, &all)
    }

    /// The reply to a POST of target with body, the token as a Bearer header and the server's Host.
    fn post(&self, target: &str, body: &str) -> Reply {
        let bearer = format!("Bearer {}", self.token());
        let length = body.len().to_string();
        let headers =
            [("Authorization", bearer.as_str()), ("Content-Type", "application/json"), ("Content-Length", &length)];
        self.ask_with_body("POST", target, &headers, body)
    }

    /// The reply to method of target, with the server's Host header unless headers name one, and headers, each value's
    /// characters sent as Latin-1 bytes.
    fn ask(&self, method: &str, target: &str, headers: &[(&str, &str)]) -> Reply {
        self.ask_with_body(method, target, headers, "")
    }

    /// As ask, with body after the headers.
    fn ask_with_body(&self, method: &str, target: &str, headers: &[(&str, &str)], body: &str) -> Reply {
        let mut raw = format!("{method} {target} HTTP/1.1\r\nConnection: close\r\n").into_bytes();
        if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("Host")) {
            raw.extend_from_slice(format!("Host: 127.0.0.1:{}\r\n", self.port).as_bytes());
        }
        for (name, value) in headers {
            raw.extend_from_slice(format!("{name}: ").as_bytes());
            raw.extend(value.chars().map(|c| u8::try_from(u32::from(c)).expect("a Latin-1 header")));
            raw.extend_from_slice(b"\r\n");
        }
        raw.extend_from_slice(b"\r\n");
        raw.extend_from_slice(body.as_bytes());
        exchange(self.port, &raw)
    }
}

/// endpoint with cwd=~/proj, the fake hosts' project, and params as its query.
fn at_proj(endpoint: &str, params: &[(&str, &str)]) -> String {
    let mut all = vec![("cwd", "~/proj")];
    all.extend_from_slice(params);
    format!("{endpoint}?{}", urlencode(&all))
}

/// A Connect whose every project is host's /proj, with every herdr the console it gives, and the cwds it is asked
/// for, in order.
fn fake_connect(host: &Arc<ServeHost>) -> (Box<Connect>, Arc<Mutex<Vec<String>>>, Arc<FakeConsole>) {
    let host = Arc::clone(host);
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let console = Arc::new(FakeConsole::default());
    let herdr = Arc::clone(&console);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Ok(reached(&host, &herdr))
    };
    (Box::new(connect), connects, console)
}

/// serve's endpoints for a test, asked in the test's thread (Endpoints::answer) with no socket, each request as one
/// that passed RunServer's checks; its projects connected, by cwd, and the herdr of every project, as Served's.
struct Answering {
    endpoints: Endpoints,
    connects: Arc<Mutex<Vec<String>>>,
    console: Arc<FakeConsole>,
}

impl Answering {
    /// Endpoints whose every project is host's /proj.
    fn fake(host: &Arc<ServeHost>) -> Answering {
        Answering::fake_with(host, Options::default())
    }

    /// Endpoints whose every project is host's /proj, made with options (its poll unused: no stream is asked here).
    fn fake_with(host: &Arc<ServeHost>, options: Options) -> Answering {
        let (connect, connects, console) = fake_connect(host);
        let mut answering = Answering::start(connect, connects, options);
        answering.console = console;
        answering
    }

    /// Endpoints whose projects are the real directories here.
    fn real() -> Answering {
        Answering::start(Box::new(project_host), Arc::default(), Options::default())
    }

    fn start(connect: Box<Connect>, connects: Arc<Mutex<Vec<String>>>, options: Options) -> Answering {
        let Options { poll: _, setup, config, wait, run_program } = options;
        let endpoints = Endpoints::new(connect, setup, config, wait, run_program);
        Answering { endpoints, connects, console: Arc::default() }
    }

    /// The answer to a GET of target.
    fn get(&self, target: &str) -> Reply {
        self.ask("GET", target, Ok(vec![]))
    }

    /// The answer to a POST of target with body, bounded as read_body bounds a body read off the wire.
    fn post(&self, target: &str, body: &str) -> Reply {
        self.post_bytes(target, body.as_bytes())
    }

    /// The answer to a POST of target with body, as read_body passes it on for the route's limit.
    fn post_bytes(&self, target: &str, body: &[u8]) -> Reply {
        let (path, _) = super::target(target);
        let limit = Route::of("POST", &path).map_or(MAX_BODY_BYTES, Route::body_limit);
        self.ask("POST", target, within_bounds(body.to_vec(), limit))
    }

    /// The answer to method of target, its body as read_body gave it, as a Reply with no headers. Panics for a
    /// method and path that are no endpoint, and for /events, which only Served can stream.
    fn ask(&self, method: &str, target: &str, body: Result<Vec<u8>, Answer>) -> Reply {
        let (path, query) = super::target(target);
        let route = Route::of(method, &path).unwrap_or_else(|| panic!("no endpoint {method} {path}"));
        match self.endpoints.answer(route, &query, body) {
            Answered::Json((code, body)) => Reply { status: Some(code), headers: vec![], body: body.to_string() },
            Answered::Events(_) => panic!("{target} is a stream, which Served asks for"),
        }
    }
}

/// Dropping Answering stops its endpoints, and waits for their commands, as dropping a RunServer does, so that work a
/// test started (an install, a run's start wait) ends with the test.
impl Drop for Answering {
    fn drop(&mut self) {
        self.endpoints.stopping.raise();
        self.endpoints.stopping.wait_for_commands(STOP_COMMANDS_WAIT);
    }
}

fn port_of(url: &str) -> u16 {
    url.strip_prefix("http://127.0.0.1:").and_then(|p| p.parse().ok()).expect("a url of 127.0.0.1 with a port")
}

/// A reply as the client read it: its status (None when the connection closed unanswered), headers and body; or
/// an answer Answering gave, with no headers, which send_json would send as JSON.
#[derive(Debug)]
struct Reply {
    status: Option<u16>,
    headers: Vec<(String, String)>,
    body: String,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// Its body as JSON; a reply read off the wire must say it is.
    fn json(&self) -> Value {
        if !self.headers.is_empty() {
            assert_eq!(self.header("Content-Type"), Some("application/json"), "{self:?}");
        }
        serde_json::from_str::<Value>(&self.body).expect("a JSON body")
    }

    fn error(&self) -> String {
        self.json().get("error").map(Value::text).expect("an error")
    }
}

/// Send raw on a new connection to port, and read the reply to the connection's end, or for 5 s at most: an event
/// stream the server should have refused never ends, and fails the test on what came meanwhile.
fn exchange(port: u16, raw: &[u8]) -> Reply {
    let mut conn = TcpStream::connect(("127.0.0.1", port)).expect("the server takes the connection");
    conn.write_all(raw).expect("the request is sent");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = vec![];
    let mut buf = [0u8; 4096];
    while let Some(left) = deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero()) {
        conn.set_read_timeout(Some(left)).unwrap();
        // A reset after the reply is read is the end of it too, as is a read that times out at the deadline.
        match conn.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
        }
    }
    let text = String::from_utf8_lossy(&got).into_owned();
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return Reply { status: None, headers: vec![], body: text };
    };
    let mut lines = head.split("\r\n");
    let status = lines.next().and_then(|l| l.split(' ').nth(1)).and_then(|s| s.parse().ok());
    let headers = lines.filter_map(|l| l.split_once(": ")).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    Reply { status, headers, body: body.to_string() }
}

/// The status of a GET of / at port; None when the connection is refused or closed unanswered.
fn status_at(port: u16) -> Option<u16> {
    let mut conn = TcpStream::connect(("127.0.0.1", port)).ok()?;
    conn.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    conn.write_all(b"GET / HTTP/1.0\r\n\r\n").ok()?;
    let mut got = String::new();
    let _ = conn.read_to_string(&mut got);
    got.split(' ').nth(1).and_then(|s| s.parse().ok())
}

/// A Setup for a test that asks for no setup: checking a project fails the test, and the marker is nowhere.
fn unchecked() -> Setup {
    Setup::new(
        Box::new(|_: &str, _: &Interrupt| panic!("no setup check was expected")),
        vec![],
        "/nowhere/setup-checked".into(),
    )
}

/// A project directory of the test's own, which serve is asked about by its path, removed when it is dropped.
struct Project(TempDir);

impl Project {
    fn new() -> Project {
        Project(TempDir::new())
    }

    /// The directory's path, which a request's cwd names.
    fn root(&self) -> String {
        self.0.path()
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap()).unwrap();
        std::fs::write(path, text).expect("the file is written");
    }

    fn save(&self, run_id: &str, extra: &[(&str, Value)]) {
        self.write(&format!("{RUNS_DIR}/{run_id}/state.json"), &serve_state(run_id, extra));
    }

    fn query(&self, endpoint: &str) -> String {
        format!("{endpoint}?{}", urlencode(&[("cwd", &self.root())]))
    }
}

/// record, a run record as JSON, without the keys that age with every read: those RunRecord::settled clears.
fn without_aging(record: &Value) -> Value {
    let mut record = record.as_object().expect("a record is an object").clone();
    for key in ["heartbeat_age", "health_reason"] {
        record.remove(key);
    }
    Value::Object(record)
}

// -- The endpoints -----------------------------------------------------------------------------------------------

#[test]
fn runs_are_list_json_records_locally() {
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    d.save("x-beef00", &[("phase", Value::from("done")), ("verdict", Value::from(APPROVE))]);
    let answering = Answering::real();
    let reply = answering.get(&d.query("/runs"));
    assert_eq!(reply.status, Some(200));
    let target = ["--cwd".to_string(), d.root()];
    // A second may pass between the two reads; everything else is the same.
    let listed: Vec<Value> = ProcessHost::local(&Interrupt::new())
        .run_states(&d.root())
        .unwrap()
        .iter()
        .map(|s| {
            without_aging(
                &run_record(
                    s,
                    crate::runs::ThisMachine::new(&crate::runs::local_host(), &crate::runs::pid_alive, &|_| None),
                    &target,
                )
                .to_json(),
            )
        })
        .collect();
    let doc = reply.json();
    assert_eq!(doc.get("version"), Some(&Value::from(1)));
    let served_runs: Vec<Value> =
        doc.get("runs").and_then(Value::as_array).unwrap().iter().map(without_aging).collect();
    assert_eq!(served_runs.len(), 2);
    // serve adds what the agents ask, which list --json leaves out, and neither of these runs' agents asks anything.
    let with_asks = |mut record: Value| {
        record.as_object_mut().unwrap().insert("asks".to_string(), json!([]));
        record
    };
    assert_eq!(served_runs, listed.into_iter().map(with_asks).collect::<Vec<_>>());
}

#[test]
fn a_project_is_connected_once() {
    let answering = Answering::fake(&Arc::new(ServeHost::default()));
    answering.get(&at_proj("/runs", &[]));
    answering.get(&at_proj("/runs", &[]));
    assert_eq!(*answering.connects.lock().unwrap(), ["~/proj"]);
}

#[test]
fn files_with_their_mtimes_and_sizes() {
    let host = host_with_run();
    {
        let mut s = host.state();
        s.files.insert(format!("{}/spec.md", run_dir()), "# Spec\n".to_string());
        s.files.insert(format!("{}/build-1.md", run_dir()), "built".to_string());
        s.mtimes.insert(format!("{}/spec.md", run_dir()), 100);
        s.mtimes.insert(format!("{}/build-1.md", run_dir()), 200);
    }
    let answering = Answering::fake(&host);
    let reply = answering.get(&at_proj("/files", &[("run", SERVE_ID)]));
    assert_eq!(reply.status, Some(200));
    assert_eq!(
        reply.body,
        format!(
            r#"{{"run":"{SERVE_ID}","files":[{{"name":"spec.md","mtime":100,"size":7}},{{"name":"build-1.md","mtime":200,"size":5}}]}}"#
        )
    );
}

#[test]
fn file() {
    let host = Arc::new(ServeHost::default());
    host.state().files.insert(format!("{}/spec.md", run_dir()), "# Spec\n".to_string());
    let answering = Answering::fake(&host);
    let reply = answering.get(&at_proj("/file", &[("run", SERVE_ID), ("name", "spec.md")]));
    assert_eq!(reply.status, Some(200));
    assert_eq!(reply.body, format!(r##"{{"run":"{SERVE_ID}","name":"spec.md","text":"# Spec\n"}}"##));
}

#[test]
fn missing_file() {
    let answering = Answering::fake(&Arc::new(ServeHost::default()));
    let reply = answering.get(&at_proj("/file", &[("run", SERVE_ID), ("name", "review-1.md")]));
    assert_eq!(reply.status, Some(404));
    assert_eq!(reply.error(), format!("no file review-1.md in run {SERVE_ID}"));
}

#[test]
fn paths_outside_the_run_directory_are_refused_unread() {
    let host = host_with_run();
    host.state().files.insert("/proj/secret".to_string(), "secret".to_string());
    let answering = Answering::fake(&host);
    let run_dot_dot = format!("{SERVE_ID}/..");
    let cases: [(&str, &str); 11] = [
        (SERVE_ID, "../../../secret"),
        (SERVE_ID, "/proj/secret"),
        (SERVE_ID, "state.json"),
        (SERVE_ID, ".."),
        (SERVE_ID, "."),
        (SERVE_ID, ""),
        (SERVE_ID, "spec\0.md"),
        ("..", "secret"),
        (".", "secret"),
        (&run_dot_dot, "secret"),
        ("/proj", "secret"),
    ];
    for (run, name) in cases {
        let reply = answering.get(&at_proj("/file", &[("run", run), ("name", name)]));
        assert_eq!(reply.status, Some(403), "{run:?} {name:?}");
        assert_eq!(reply.json().get("text"), None);
        let why = if name == "state.json" {
            "state.json is not a handoff file".to_string()
        } else {
            format!("{:?} is not a name in the run directory", if run == SERVE_ID { name } else { run })
        };
        assert_eq!(reply.error(), why, "{run:?} {name:?}");
    }
    assert_eq!(host.state().reads, Vec::<String>::new());
}

#[test]
fn files_of_a_run_outside_the_runs_directory_are_refused() {
    let answering = Answering::fake(&Arc::new(ServeHost::default()));
    for run in ["../..", "..", "/proj", ""] {
        assert_eq!(answering.get(&at_proj("/files", &[("run", run)])).status, Some(403), "{run:?}");
    }
}

#[test]
fn a_file_s_last_lines_are_read_by_lines_and_a_malformed_lines_is_refused() {
    // The tail is cut by the host's tail -n, so this reads through a real host (gui-review-2/09, todo/170).
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/run.log"), "one\ntwo\nthree\n");
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/build.acp.log"), "a\nb");
    let answering = Answering::real();
    let file = |name: &str, lines: Option<&str>| {
        let mut params = vec![("cwd", d.root()), ("run", SERVE_ID.to_string()), ("name", name.to_string())];
        params.extend(lines.map(|n| ("lines", n.to_string())));
        let params: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
        answering.get(&format!("/file?{}", urlencode(&params)))
    };
    let text = |name: &str, lines: Option<&str>| {
        let reply = file(name, lines);
        assert_eq!(reply.status, Some(200), "{reply:?}");
        reply.json().get("text").unwrap().text()
    };
    assert_eq!(text("run.log", None), "one\ntwo\nthree\n");
    assert_eq!(text("run.log", Some("2")), "two\nthree\n");
    assert_eq!(text("run.log", Some("2000")), "one\ntwo\nthree\n");
    // A last line not ended by a line end is a line, as tail -n counts it.
    assert_eq!(text("build.acp.log", Some("1")), "b");
    // A last line of "é" past TAIL_MAX_BYTES: the host's cut falls inside an "é", whose second byte is dropped, not
    // shown as a replacement character.
    let cap = crate::host::TAIL_MAX_BYTES;
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/build.events.jsonl"), &format!("{}\n", "é".repeat(cap / 2 + 5)));
    assert_eq!(text("build.events.jsonl", Some("1")), format!("{}\n", "é".repeat((cap - 2) / 2)));
    assert_eq!(file("nosuch.log", Some("2")).status, Some(404));
    let wrong = "lines must be a whole number from 1 to 2000".to_string();
    for lines in ["0", "2001", "x", "-1", ""] {
        let reply = file("run.log", Some(lines));
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.clone()), "{lines}");
    }
}

#[test]
fn a_link_that_leads_out_of_the_run_directory_is_refused() {
    // An agent may leave a symbolic link in its run directory, and a run directory may itself be one; the name asked
    // for is still a plain name (serve-run-files/02, #231).
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    d.write("outside.txt", "outside");
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/spec.md"), "spec");
    let (runs, link) =
        (format!("{}/{RUNS_DIR}", d.root()), |target: &str, at: &str| std::os::unix::fs::symlink(target, at).unwrap());
    link(&format!("{}/outside.txt", d.root()), &format!("{runs}/{SERVE_ID}/out.md"));
    link("../../../outside.txt", &format!("{runs}/{SERVE_ID}/up.md"));
    link("spec.md", &format!("{runs}/{SERVE_ID}/in.md"));
    link(&d.root(), &format!("{runs}/elsewhere"));
    link(SERVE_ID, &format!("{runs}/alias"));
    let answering = Answering::real();
    let file = |run: &str, name: &str| {
        answering.get(&format!("/file?{}", urlencode(&[("cwd", &d.root()), ("run", run), ("name", name)])))
    };
    let names = |run: &str| {
        let reply = answering.get(&format!("/files?{}", urlencode(&[("cwd", &d.root()), ("run", run)])));
        assert_eq!(reply.status, Some(200), "{reply:?}");
        let mut names: Vec<String> = reply
            .json()
            .get("files")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|f| f.get("name").unwrap().text())
            .collect();
        names.sort();
        names
    };
    // A link that leads out is neither read nor listed; one that stays inside is both.
    for name in ["out.md", "up.md"] {
        let reply = file(SERVE_ID, name);
        assert_eq!((reply.status, reply.json().get("text")), (Some(403), None), "{name}");
        assert_eq!(
            reply.error(),
            format!("{name:?} leads out of run {SERVE_ID}'s directory, or the directory out of the runs directory")
        );
    }
    assert_eq!(
        (file(SERVE_ID, "in.md").status, file(SERVE_ID, "in.md").json().get("text")),
        (Some(200), Some(&Value::from("spec")))
    );
    assert_eq!(names(SERVE_ID), ["in.md", "spec.md"]);
    // A run directory that leads out of the runs directory lists nothing and reads nothing; one that is a link to
    // another run directory is that run's.
    assert_eq!(names("elsewhere"), Vec::<String>::new());
    assert_eq!(file("elsewhere", "outside.txt").status, Some(403));
    assert_eq!(file("alias", "spec.md").json().get("text"), Some(&Value::from("spec")));
    assert_eq!(names("alias"), ["in.md", "spec.md"]);
}

#[test]
fn a_run_whose_state_json_leads_out_of_its_run_directory_is_no_run() {
    // serve-run-files/02's ruling (2026-11-04, the user): a run's state.json is refused as its files are, so a
    // run that is a link out of the runs directory, or whose state.json is a link out of its run directory, is left
    // out of /runs and the event stream, as a run without a state.json is.
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    let runs = format!("{}/{RUNS_DIR}", d.root());
    let link = |target: &str, at: &str| std::os::unix::fs::symlink(target, at).unwrap();
    d.write("elsewhere/state.json", &serve_state("x-away00", &[]));
    link(&format!("{}/elsewhere", d.root()), &format!("{runs}/x-away00"));
    d.write("outside.json", &serve_state("x-out000", &[]));
    std::fs::create_dir_all(format!("{runs}/x-out000")).unwrap();
    link(&format!("{}/outside.json", d.root()), &format!("{runs}/x-out000/state.json"));
    // A state.json that is a link inside its own run directory is that run's.
    d.write(&format!("{RUNS_DIR}/x-in0000/saved.json"), &serve_state("x-in0000", &[]));
    link("saved.json", &format!("{runs}/x-in0000/state.json"));
    let served = Served::real();
    let reply = served.get(&d.query("/runs"), &[]);
    let mut ids: Vec<String> = reply
        .json()
        .get("runs")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|r| r.get("id").unwrap().text())
        .collect();
    ids.sort();
    assert_eq!((reply.status, ids), (Some(200), vec![SERVE_ID.to_string(), "x-in0000".to_string()]));
    let agent = served
        .get(&format!("/agent?{}", urlencode(&[("cwd", &d.root()), ("run", "x-out000"), ("role", "build")])), &[]);
    assert_eq!((agent.status, agent.error()), (Some(404), "no run x-out000".to_string()));
    // The stream gives a record and a files event for each run it lists, and none for the two refused.
    let stream = EventStream::open(&served, &d.query("/events"), "");
    let mut recorded: Vec<String> = (0..4)
        .map(|_| stream.next(Duration::from_secs(2)))
        .filter(|(kind, _)| kind == "record")
        .map(|(_, payload)| payload.get("run").unwrap().text())
        .collect();
    recorded.sort();
    assert_eq!(recorded, [SERVE_ID, "x-in0000"]);
}

#[test]
fn missing_parameter() {
    let answering = Answering::fake(&Arc::new(ServeHost::default()));
    for (path, missing) in [
        ("/runs".to_string(), "cwd"),
        (at_proj("/file", &[("run", SERVE_ID)]), "name"),
        (at_proj("/files", &[]), "run"),
        ("/file".to_string(), "cwd, run, name"),
        ("/events?run=x".to_string(), "cwd"),
    ] {
        let reply = answering.get(&path);
        assert_eq!(reply.status, Some(400), "{path}");
        assert_eq!(reply.error(), format!("missing parameter {missing}"));
    }
    assert_eq!(*answering.connects.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn an_empty_cwd_names_no_project() {
    let answering = Answering::fake(&Arc::new(ServeHost::default()));
    // It would read the sidecar's own directory, a project nobody named.
    for path in ["/runs?cwd=", "/files?cwd=&run=x", "/events?cwd="] {
        let reply = answering.get(path);
        assert_eq!((reply.status, reply.error()), (Some(400), "parameter cwd is empty".to_string()), "{path}");
    }
    assert_eq!(*answering.connects.lock().unwrap(), Vec::<String>::new());
}

/// Each cwd a project's setup was checked for, in order.
type Asked = Arc<Mutex<Vec<String>>>;

/// Endpoints for the setup tests, their marker at marker, their every project checked as checks, each check's cwd
/// recorded in the Asked it returns.
fn setup_answering(marker: &str, checks: Vec<Check>) -> (Answering, Asked) {
    let asked = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&asked);
    let check = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        checks.clone()
    };
    let setup = Setup::new(Box::new(check), vec![], marker.to_string());
    (Answering::fake_with(&Arc::new(ServeHost::default()), Options { setup, ..Options::default() }), asked)
}

fn a_check(name: &str, level: Level, ok: bool) -> Check {
    let fix = if ok { String::new() } else { format!("install {name}") };
    Check { name: name.to_string(), level, ok, detail: format!("{name} detail"), fix }
}

#[test]
fn setup_checks_the_project_without_reaching_it() {
    let checks = vec![a_check("herdr", Level::Required, true), a_check("gh", Level::NeededForPr, false)];
    let (answering, asked) = setup_answering("/nowhere/setup-checked", checks);
    let reply = answering.get(&at_proj("/setup", &[]));
    assert_eq!(reply.status, Some(200));
    assert_eq!(
        reply.body,
        r#"{"checks":[{"name":"herdr","level":"required","ok":true,"detail":"herdr detail","fix":""},"#.to_string()
            + r#"{"name":"gh","level":"needed-for-pr","ok":false,"detail":"gh detail","fix":"install gh"}],"passed":true,"#
            + r#""adapters":[]}"#
    );
    assert_eq!(*asked.lock().unwrap(), ["~/proj"]);
    assert_eq!(*answering.connects.lock().unwrap(), Vec::<String>::new(), "a project was reached");
}

#[test]
fn setup_has_not_passed_with_a_required_check_failed() {
    let checks = vec![a_check("herdr", Level::Required, false), a_check("codex CLI", Level::Optional, false)];
    let (answering, _) = setup_answering("/nowhere/setup-checked", checks);
    let reply = answering.get(&at_proj("/setup", &[]));
    assert_eq!(reply.json().get("passed"), Some(&Value::from(false)));
}

#[test]
fn setup_needs_the_project() {
    let (answering, asked) = setup_answering("/nowhere/setup-checked", vec![]);
    let reply = answering.get("/setup");
    assert_eq!((reply.status, reply.error()), (Some(400), "missing parameter cwd".to_string()));
    // An empty cwd would check the sidecar's own directory, a project nobody named.
    let reply = answering.get("/setup?cwd=");
    assert_eq!((reply.status, reply.error()), (Some(400), "parameter cwd is empty".to_string()));
    assert!(asked.lock().unwrap().is_empty());
}

#[test]
fn the_setup_marker_is_written_and_read() {
    let d = Project::new();
    let marker = format!("{}/config/setup-checked", d.root());
    let (answering, asked) = setup_answering(&marker, vec![]);
    let checked = |answering: &Answering| answering.get("/setup/checked").json().get("checked").cloned();
    assert_eq!(checked(&answering), Some(Value::from(false)));
    let reply = answering.post("/setup/checked", "");
    assert_eq!((reply.status, reply.body.as_str()), (Some(200), r#"{"checked":true}"#));
    assert_eq!(std::fs::read(&marker).expect("the marker is written"), b"");
    assert_eq!(checked(&answering), Some(Value::from(true)));
    // Writing it again leaves it.
    assert_eq!(answering.post("/setup/checked", "").status, Some(200));
    assert!(asked.lock().unwrap().is_empty(), "the marker needs no check");
}

/// Each adapter's installs in the data directory data_home, in Adapter::ALL's order, as Setup::of makes them.
fn adapter_installs(data_home: &Project) -> Vec<Installs> {
    let env = vec![("XDG_DATA_HOME".into(), data_home.root().into())];
    Adapter::ALL.iter().map(|a| Installs::in_environment(*a, env.clone())).collect()
}

/// The marker keeps the dialog shut only while the adapter of DEFAULT_HARNESS, claude's, is installed for
/// the current pins, as it is not after an upgrade raised a pin; codex's check is Optional, and its install is not
/// needed.
#[test]
fn the_setup_marker_counts_under_acp_only_while_the_default_harness_s_adapter_is_installed() {
    let d = Project::new();
    let marker = format!("{}/config/setup-checked-acp", d.root());
    let setup = Setup::new(Box::new(|_: &str, _: &Interrupt| vec![]), adapter_installs(&d), marker);
    setup.mark().unwrap();
    adapter_installs(&d)[1].install_fake("");
    assert_eq!(setup.checked(), Ok(false), "codex's install is not claude's");

    adapter_installs(&d)[0].install_fake("");
    assert_eq!(setup.checked(), Ok(true));
}

#[test]
fn a_setup_marker_that_cannot_be_written_or_looked_for_is_500() {
    let d = Project::new();
    d.write("config", "a file where the directory should be");
    let marker = format!("{}/config/setup-checked", d.root());
    let (answering, _) = setup_answering(&marker, vec![]);
    let reply = answering.post("/setup/checked", "");
    assert_eq!(reply.status, Some(500));
    assert!(reply.error().starts_with(&format!("cannot create the directory of {marker}: ")), "{}", reply.error());
    let reply = answering.get("/setup/checked");
    assert_eq!(reply.status, Some(500));
    assert!(reply.error().starts_with(&format!("cannot look for {marker}: ")), "{}", reply.error());
}

/// Endpoints whose Setup checks nothing and installs the adapters of installs.
fn adapters_answering(installs: Vec<Installs>) -> Answering {
    let setup = Setup::new(Box::new(|_: &str, _: &Interrupt| vec![]), installs, "/nowhere/setup-checked".into());
    Answering::fake_with(&Arc::new(ServeHost::default()), Options { setup, ..Options::default() })
}

/// The entry of agent in /setup/adapters once its install no longer runs, waiting up to 10 seconds for it to end.
fn settled(answering: &Answering, agent: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let reply = answering.get("/setup/adapters");
        assert_eq!(reply.status, Some(200), "{}", reply.body);
        let adapters = reply.json()["adapters"].as_array().cloned().unwrap_or_default();
        let entry = adapters.into_iter().find(|a| a["agent"] == agent).expect("agent is offered");
        if entry["installing"] == false {
            return entry;
        }
        assert!(Instant::now() < deadline, "the install of {agent} still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn setup_offers_each_adapter_and_installs_the_one_named() {
    let data_home = Project::new();
    adapter_installs(&data_home)[1].install_fake("");
    let answering = adapters_answering(adapter_installs(&data_home));
    let reply = answering.get(&at_proj("/setup", &[]));
    let none = Value::Null;
    let offered = serde_json::json!([
        {"agent": "claude", "installed": false, "megabytes": Adapter::Claude.megabytes(),
         "installing": false, "error": none, "warning": none},
        {"agent": "codex", "installed": true, "megabytes": Adapter::Codex.megabytes(),
         "installing": false, "error": none, "warning": none},
    ]);
    assert_eq!(reply.json()["adapters"], offered);
    assert_eq!(answering.get("/setup/adapters").json()["adapters"], offered);
    // Installed already, the install has nothing to download.
    let reply = answering.post("/setup/adapter?agent=codex", "");
    assert_eq!((reply.status, reply.body.as_str()), (Some(202), r#"{"installing":true}"#));
    assert_eq!(settled(&answering, "codex"), offered[1]);
}

/// POST /setup/adapter answers before the install ends, which /setup/adapters then reports as running; a POST while it
/// runs starts no second one.
#[test]
fn an_install_runs_in_the_background() {
    let data_home = Project::new();
    adapter_installs(&data_home)[1].install_fake("");
    let lock = std::fs::File::create(format!("{}/octoflow-ai/codex-acp/.lock", data_home.root())).unwrap();
    lock.lock().unwrap();
    let answering = adapters_answering(adapter_installs(&data_home));

    for _ in 0..2 {
        let reply = answering.post("/setup/adapter?agent=codex", "");
        assert_eq!(reply.status, Some(202), "{}", reply.body);
        let adapters = answering.get("/setup/adapters").json()["adapters"].clone();
        assert_eq!(adapters[1]["installing"], true, "{adapters}");
        assert_eq!(adapters[0]["installing"], false, "{adapters}");
    }
    drop(lock);

    assert_eq!(settled(&answering, "codex")["error"], Value::Null);
}

#[test]
fn an_install_that_fails_is_reported() {
    let data_home = Project::new();
    std::fs::create_dir_all(format!("{}/octoflow-ai", data_home.root())).unwrap();
    let root = format!("{}/octoflow-ai/codex-acp", data_home.root());
    std::fs::write(&root, "a file where the installs' directory should be").unwrap();
    let answering = adapters_answering(adapter_installs(&data_home));

    assert_eq!(answering.post("/setup/adapter?agent=codex", "").status, Some(202));
    let entry = settled(&answering, "codex");

    let error = entry["error"].as_str().unwrap_or_default();
    assert!(error.starts_with(&format!("cannot create {root}: ")), "{entry}");
    assert_eq!((entry["installed"].clone(), entry["warning"].clone()), (Value::Bool(false), Value::Null));
}

/// The adapter is installed though an old install is left: a success, with the leftover as its warning.
#[test]
fn an_install_whose_old_installs_cannot_be_removed_succeeds_with_a_warning() {
    use std::os::unix::fs::PermissionsExt;
    let data_home = Project::new();
    adapter_installs(&data_home)[1].install_fake("");
    let stuck = format!("{}/octoflow-ai/codex-acp/stray/stuck", data_home.root());
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::write(format!("{stuck}/file"), "").unwrap();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o555)).unwrap();
    let answering = adapters_answering(adapter_installs(&data_home));

    assert_eq!(answering.post("/setup/adapter?agent=codex", "").status, Some(202));
    let entry = settled(&answering, "codex");
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o755)).unwrap();

    let warning = entry["warning"].as_str().unwrap_or_default();
    assert!(warning.starts_with("cannot remove ") && warning.contains("/stray: "), "{entry}");
    assert_eq!((entry["installed"].clone(), entry["error"].clone()), (Value::Bool(true), Value::Null));
}

/// A stop waits for an install's npm that ignores SIGINT to be killed (stop_group's SIGKILL), so that it does not
/// outlive serve, whose process exits once the RunServer is dropped (todo/145).
#[test]
fn a_stop_waits_for_an_install_whose_npm_ignores_sigint_to_be_killed() {
    use nix::errno::Errno;
    use nix::sys::signal::{kill, killpg};
    use nix::unistd::Pid;
    let fixture = crate::acp_adapter::tests::Fixture::new();
    let installs = fixture.claude_installs(&[("FAKE_NPM_DEAF", "1")]);
    let setup = Setup::new(Box::new(|_: &str, _: &Interrupt| vec![]), vec![installs], "/nowhere/setup-checked".into());
    let served = Served::fake_with(&Arc::new(ServeHost::default()), &[], Options { setup, ..Options::default() });
    assert_eq!(served.post("/setup/adapter?agent=claude", "").status, Some(202));
    let recorded = fixture.record_path("pid");
    let deadline = Instant::now() + Duration::from_secs(10);
    let npm = loop {
        if let Ok(pid) = std::fs::read_to_string(&recorded) {
            break Pid::from_raw(pid.trim().parse().expect("a pid"));
        }
        assert!(Instant::now() < deadline, "npm never started");
        std::thread::sleep(Duration::from_millis(10));
    };

    drop(served);

    assert_eq!(kill(npm, None), Err(Errno::ESRCH), "npm runs on, or is not reaped, after serve stopped");
    assert_eq!(killpg(npm, None), Err(Errno::ESRCH), "npm's process group outlives serve");
}

#[test]
fn an_agent_without_an_adapter_is_400() {
    let data_home = Project::new();
    let answering = adapters_answering(adapter_installs(&data_home));
    for path in ["/setup/adapter?agent=agy", "/setup/adapter"] {
        let reply = answering.post(path, "");
        assert_eq!(reply.status, Some(400), "{path}");
        assert!(reply.error().contains("has no ACP adapter the app installs"), "{}", reply.error());
    }
}

#[test]
fn the_setup_marker_needs_the_token() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let port = served.port;
    let raw = format!(
        "POST /setup/checked HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    assert_eq!(exchange(port, raw.as_bytes()).status, Some(401));
}

/// Endpoints that reach each project by bench's host, which serves the stub gate release.
fn answering_on(bench: &crate::local_gate::tests::Bench) -> Answering {
    let host = bench.repo.host.clone();
    let connect = move |cwd: &str, stopping: &Interrupt| {
        project_host(cwd, stopping).map(|reached| Reached { host: Arc::new(host.clone()), ..reached })
    };
    Answering::start(Box::new(connect), Arc::default(), Options::default())
}

#[test]
fn setup_gate_names_each_file_init_wrote_or_kept_and_pins_no_release() {
    // A project pinned at the stub release, which the bench's host serves and whose init writes gate.toml.
    let bench = crate::local_gate::tests::Bench::pinned();
    let answering = answering_on(&bench);
    let path = format!("/setup/gate?{}", urlencode(&[("cwd", &bench.repo.path)]));
    let reply = answering.post(&path, "");
    assert_eq!(reply.status, Some(200), "{reply:?}");
    assert_eq!(reply.json(), serde_json::json!({"files": [{"path": "gate.toml", "written": true}], "notes": []}));
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "?? gate.toml\n", "the pin is left as it was");
    let reply = answering.post(&path, "");
    assert_eq!(reply.json(), serde_json::json!({"files": [{"path": "gate.toml", "written": false}], "notes": []}));
}

#[test]
fn setup_gate_answers_what_init_said_on_standard_error_as_notes() {
    let bench = crate::local_gate::tests::Bench::pinned();
    std::fs::write(bench.dir.join("init-said"), "kept .config/nextest.toml\n").unwrap();
    std::fs::write(bench.dir.join("init-err"), "gate: needs its `gate` profile\n").unwrap();
    let answering = answering_on(&bench);
    let reply = answering.post(&format!("/setup/gate?{}", urlencode(&[("cwd", &bench.repo.path)])), "");
    let want = json!({
        "files": [{"path": ".config/nextest.toml", "written": false}],
        "notes": ["gate: needs its `gate` profile"],
    });
    assert_eq!(reply.json(), want);
}

#[test]
fn setup_gate_needs_a_checkout_and_a_cwd() {
    let repo = crate::host::tests::Repo::new(&[]);
    let answering = Answering::real();
    let reply = answering.post(&format!("/setup/gate?{}", urlencode(&[("cwd", &repo.outside)])), "");
    assert_eq!(reply.status, Some(502), "{reply:?}");
    assert!(reply.error().contains("not a git repository"), "{reply:?}");
    let reply = answering.post("/setup/gate", "");
    assert_eq!((reply.status, reply.error()), (Some(400), "missing parameter cwd".to_string()));
}

#[test]
fn gate_says_why_the_project_s_machine_cannot_run_the_gate_in_the_words_of_the_run_s_check() {
    let bench = crate::local_gate::tests::Bench::pinned();
    // The answer for the bench's project on host.
    let asked = |host: &ProcessHost| {
        let host = host.clone();
        let connect = move |cwd: &str, stopping: &Interrupt| {
            project_host(cwd, stopping).map(|reached| Reached { host: Arc::new(host.clone()), ..reached })
        };
        let answering = Answering::start(Box::new(connect), Arc::default(), Options::default());
        answering.get(&format!("/gate?{}", urlencode(&[("cwd", &bench.repo.path)])))
    };
    let able = asked(&bench.repo.host);
    assert_eq!((able.status, able.json()), (Some(200), serde_json::json!({"problem": null})));

    // A machine whose PATH has sh alone, so not even uname.
    let sh = std::process::Command::new("sh").args(["-c", "command -v sh"]).output().expect("sh");
    let only = bench.dir.join("only-sh");
    std::fs::create_dir_all(&only).unwrap();
    std::os::unix::fs::symlink(String::from_utf8(sh.stdout).unwrap().trim(), format!("{only}/sh")).unwrap();
    let on_path =
        |path: String| ProcessHost::in_environment([("PATH".into(), path.into())].into_iter(), &Interrupt::new());
    let bare = on_path(only);
    let unable = asked(&bare);
    let why = crate::local_gate::preflight(&bare).unwrap_err().0;
    assert_eq!((unable.status, unable.json()), (Some(200), serde_json::json!({"problem": why})));

    // One that cannot be asked, without even sh: not known, which is no problem found.
    let unknown = asked(&on_path(bench.dir.join("nothing")));
    assert_eq!(unknown.status, Some(502), "{unknown:?}");
}

#[test]
fn gate_needs_a_cwd() {
    let reply = Answering::fake(&Arc::new(ServeHost::default())).get("/gate");
    assert_eq!((reply.status, reply.error()), (Some(400), "missing parameter cwd".to_string()));
}

#[test]
fn unknown_endpoint() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let reply = served.get(&at_proj("/state", &[]), &[]);
    assert_eq!((reply.status, reply.error()), (Some(404), "no endpoint /state".to_string()));
}

#[test]
fn an_unreadable_project_is_a_bad_gateway() {
    let connect = |_: &str, _: &Interrupt| Err(OrchestratorError::new("cannot enter ~/proj"));
    let answering = Answering::start(Box::new(connect), Arc::default(), Options::default());
    let reply = answering.get(&at_proj("/runs", &[]));
    assert_eq!(reply.status, Some(502));
    assert_eq!(reply.body, r#"{"error":"cannot enter ~/proj"}"#);
}

#[test]
fn a_directory_kept_apart_is_its_checkout_s_project_once_its_runs_are_forgotten() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let pkg = format!("{}/pkg", repo.path);
    let save = |dir: &str, id: &str| {
        let text = RunState::new(id, "a task", dir).to_text();
        crate::host::tests::put(&format!("{dir}/.octoflow-ai/runs/{id}/state.json"), &text);
    };
    save(&repo.path, "20260101-120000-aaaaaa");
    save(&pkg, "20260101-120000-bbbbbb");
    let answering = Answering::real();
    let listed = || {
        let reply = answering.get(&format!("/runs?{}", urlencode(&[("cwd", &pkg)])));
        let runs = reply.json()["runs"].as_array().unwrap().clone();
        runs.iter().map(|r| r["id"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(listed(), ["20260101-120000-bbbbbb"]);
    std::fs::remove_dir_all(format!("{pkg}/.octoflow-ai/runs/20260101-120000-bbbbbb")).unwrap();
    assert_eq!(listed(), ["20260101-120000-aaaaaa"]);
}

#[test]
fn a_stream_of_a_directory_kept_apart_ends_once_its_runs_are_forgotten() {
    let repo = Repo::new(&[("pkg/a.txt", "a\n")]);
    let (pkg, id) = (format!("{}/pkg", repo.path), "20260101-120000-bbbbbb");
    let run = format!("{pkg}/.octoflow-ai/runs/{id}");
    crate::host::tests::put(&format!("{run}/state.json"), &RunState::new(id, "a task", &pkg).to_text());
    let served = Served::start(Box::new(project_host), &[], Arc::default(), Options::default());
    let stream = EventStream::open(&served, &format!("/events?{}", urlencode(&[("cwd", &pkg)])), "");
    let (kind, payload, _) = stream.events.recv_timeout(Duration::from_secs(20)).expect("the run's record");
    assert_eq!((kind.as_str(), payload["run"].as_str()), ("record", Some(id)));
    assert!(stream.ended.try_recv().is_err(), "it goes on while the run is there");
    std::fs::remove_dir_all(run).unwrap();
    stream.ended.recv_timeout(Duration::from_secs(20)).expect("the stream ends");
}

#[test]
fn a_project_that_is_no_directory_is_a_bad_gateway_worded_as_the_cli_words_it() {
    let answering = Answering::real();
    let said = |cwd: &str| {
        let reply = answering.get(&format!("/runs?{}", urlencode(&[("cwd", cwd)])));
        (reply.status, reply.error())
    };
    assert_eq!(said("/nonexistent"), (Some(502), "--cwd /nonexistent: no such directory".to_string()));
    assert_eq!(said("/dev/null"), (Some(502), "--cwd /dev/null: not a directory".to_string()));
}

#[test]
fn runs_that_cannot_be_read_are_a_bad_gateway() {
    let host = Arc::new(ServeHost::default());
    host.state().run_states_inside_error = Some("ssh: connection refused".to_string());
    let answering = Answering::fake(&host);
    let reply = answering.get(&at_proj("/runs", &[]));
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
}

#[test]
fn a_target_read_as_http_server_reads_it() {
    // A path that starts with //, a fragment, an absolute URL, and a parameter given twice, the last one counting; on
    // the wire, as tiny_http hands each target over.
    let host = Arc::new(ServeHost::default());
    host.state().files.insert(format!("{}/spec.md", run_dir()), "x".to_string());
    let served = Served::fake(&host, &[]);
    let base = format!("cwd=%7E%2Fproj&run={SERVE_ID}&name=nope&name=spec.md");
    for target in [
        format!("//file?{base}"),
        format!("/file?{base}#frag"),
        format!("http://127.0.0.1:{}/file?{base}", served.port),
    ] {
        let reply = served.get(&target, &[]);
        assert_eq!((reply.status, reply.json().get("text")), (Some(200), Some(&Value::from("x"))), "{target}");
    }
    let reply = served.get(&format!("/file?{base}&name=..%2Fx"), &[]);
    assert_eq!((reply.status, reply.error()), (Some(403), "\"../x\" is not a name in the run directory".to_string()));
}

// -- The security checks -----------------------------------------------------------------------------------------

#[test]
fn no_token() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let reply = served.ask("GET", &at_proj("/runs", &[]), &[]);
    assert_eq!(reply.status, Some(401));
    assert_eq!(reply.header("WWW-Authenticate"), Some("Bearer"));
    assert_eq!(reply.error(), "the token is missing or wrong");
    // The endpoints that reach no project need it too.
    for target in ["/setup/adapters", "/setup/checked", "/workflows", "/workflow?name=default", "/close-choice"] {
        assert_eq!(served.ask("GET", target, &[]).status, Some(401), "{target}");
    }
    assert_eq!(*served.connects.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn wrong_token() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let token = served.token();
    let longer = format!("Bearer {token}x");
    let shorter = format!("Bearer {}", &token[..token.len() - 1]);
    let last = if token.ends_with('A') { 'B' } else { 'A' };
    let other_last = format!("Bearer {}{last}", &token[..token.len() - 1]);
    let lower = format!("bearer {token}");
    for header in ["Bearer nope", &token, &longer, &shorter, &other_last, &lower, "Bearer"] {
        let reply = served.ask("GET", &at_proj("/runs", &[]), &[("Authorization", header)]);
        assert_eq!(reply.status, Some(401), "{header:?}");
    }
    for query_token in ["nope", "", &token[1..], &format!("{token}x"), &format!("Bearer {token}")] {
        let reply = served.ask("GET", &at_proj("/runs", &[("token", query_token)]), &[]);
        assert_eq!(reply.status, Some(401), "{query_token:?}");
    }
}

#[test]
fn non_ascii_tokens() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    // é's UTF-8 bytes on the wire, each sent as a Latin-1 character. tiny_http closes the connection of a request with
    // a header beyond ASCII unanswered (TODO.md, "serve answers some malformed requests abruptly or silently").
    for header in ["Bearer \u{c3}\u{a9}".to_string(), format!("Bearer {}\u{c3}\u{a9}", served.token())] {
        let reply = served.ask("GET", &at_proj("/runs", &[]), &[("Authorization", &header)]);
        assert_eq!(reply.status, None, "{header:?}");
    }
    // é, an encoded lone surrogate, and a byte that is not UTF-8.
    for token in ["%C3%A9", "%ED%B2%80", "%FF"] {
        let reply = served.ask("GET", &format!("{}&token={token}", at_proj("/runs", &[])), &[]);
        assert_eq!(reply.status, Some(401), "{token}");
    }
}

#[test]
fn token_in_the_query() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let token = served.token();
    assert_eq!(served.ask("GET", &at_proj("/runs", &[("token", &token)]), &[]).status, Some(200));
    // Either place is enough: a wrong token in the other does not undo it.
    let reply = served.ask("GET", &at_proj("/runs", &[("token", &token)]), &[("Authorization", "Bearer x")]);
    assert_eq!(reply.status, Some(200));
    assert_eq!(served.get(&at_proj("/runs", &[("token", "x")]), &[]).status, Some(200));
}

#[test]
fn tokens_differ_per_server() {
    let host = Arc::new(ServeHost::default());
    let (one, other) = (Served::fake(&host, &[]), Served::fake(&host, &[]));
    assert_ne!(one.token(), other.token());
    assert_eq!(one.token().len(), 43);
}

#[test]
fn tokens_are_32_random_bytes_in_base64url() {
    // Every character of base64url's 64 turns up among a few hundred tokens; the last of each token's 43 holds the 4
    // bits left of 32 bytes, its low 2 bits 0, so it is one of 16.
    let tokens: Vec<String> = (0..300).map(|_| new_token().unwrap()).collect();
    let seen: std::collections::BTreeSet<char> = tokens.iter().flat_map(|t| t.chars()).collect();
    assert_eq!(seen.len(), 64, "{seen:?}");
    assert!(seen.iter().all(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_'), "{seen:?}");
    for t in &tokens {
        assert_eq!(t.len(), 43);
        assert!("AEIMQUYcgkosw048".contains(t.chars().last().unwrap()), "{t}");
    }
}

#[test]
fn bytes_are_the_same_only_when_equal() {
    assert!(same_bytes(b"", b""));
    assert!(same_bytes(b"abc", b"abc"));
    let differ: [(&[u8], &[u8]); 7] = [
        (b"abd", b"abc"),
        (b"xbc", b"abc"),
        (b"ab", b"abc"),
        (b"abcd", b"abc"),
        (b"", b"a"),
        (b"a", b""),
        (b"abc\0", b"abc"),
    ];
    for (given, expected) in differ {
        assert!(!same_bytes(given, expected), "{given:?} {expected:?}");
    }
}

#[test]
fn bound_to_loopback_only() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    assert_eq!(served.server.url(), format!("http://127.0.0.1:{}", served.port));
    let http = lock(&served.server.listening).clone().expect("it listens");
    let bound = http.server_addr().to_ip().map(|a| a.ip().to_string());
    assert_eq!(bound.as_deref(), Some("127.0.0.1"));
}

#[test]
fn foreign_host_header() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let port = served.port;
    for host in [
        "evil.example".to_string(),
        format!("evil.example:{port}"),
        "127.0.0.1".to_string(),
        format!("127.0.0.1:{}", port + 1),
        format!("LOCALHOST:{port}"),
        format!("[::1]:{port}"),
        String::new(),
    ] {
        let reply = served.get(&at_proj("/runs", &[]), &[("Host", &host)]);
        assert_eq!(reply.status, Some(403), "{host:?}");
        assert_eq!(reply.error(), "the Host or Origin header is not this server's");
    }
    assert_eq!(*served.connects.lock().unwrap(), Vec::<String>::new());
}

#[test]
fn a_request_without_a_host_header_is_refused() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let raw = format!("GET {} HTTP/1.0\r\nAuthorization: Bearer {}\r\n\r\n", at_proj("/runs", &[]), served.token());
    assert_eq!(exchange(served.port, raw.as_bytes()).status, Some(403));
}

#[test]
fn own_host_headers() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    for host in [format!("127.0.0.1:{}", served.port), format!("localhost:{}", served.port)] {
        assert_eq!(served.get(&at_proj("/runs", &[]), &[("Host", &host)]).status, Some(200), "{host}");
    }
}

#[test]
fn foreign_origin() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[TAURI_ORIGIN]);
    for origin in ["http://evil.example", "null", "http://localhost:1420", "", "TAURI://localhost"] {
        let reply = served.get(&at_proj("/runs", &[]), &[("Origin", origin)]);
        assert_eq!(reply.status, Some(403), "{origin:?}");
        assert_eq!(reply.header("Access-Control-Allow-Origin"), None);
    }
}

#[test]
fn foreign_origin_even_without_a_token() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let reply = served.ask("GET", &at_proj("/runs", &[]), &[("Origin", "http://evil.example")]);
    assert_eq!(reply.status, Some(403));
}

#[test]
fn the_webview_origin_is_allowed_by_cors() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[TAURI_ORIGIN]);
    let reply = served.get(&at_proj("/runs", &[]), &[("Origin", TAURI_ORIGIN)]);
    assert_eq!(reply.status, Some(200));
    assert_eq!(reply.header("Access-Control-Allow-Origin"), Some(TAURI_ORIGIN));
    assert_eq!(reply.header("Vary"), Some("Origin"));
    // A refusal after the Origin check allows it too, so the webview can read why.
    let reply = served.ask("GET", &at_proj("/runs", &[]), &[("Origin", TAURI_ORIGIN)]);
    assert_eq!((reply.status, reply.header("Access-Control-Allow-Origin")), (Some(401), Some(TAURI_ORIGIN)));
}

#[test]
fn own_origin_and_none() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let reply = served.get(&at_proj("/runs", &[]), &[]);
    assert_eq!(reply.status, Some(200));
    assert_eq!(reply.header("Access-Control-Allow-Origin"), None);
    for origin in [format!("http://localhost:{}", served.port), format!("http://127.0.0.1:{}", served.port)] {
        assert_eq!(served.get(&at_proj("/runs", &[]), &[("Origin", &origin)]).status, Some(200), "{origin}");
    }
}

#[test]
fn preflight_of_the_webview() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[TAURI_ORIGIN]);
    let reply = served.ask("OPTIONS", "/runs", &[("Origin", TAURI_ORIGIN)]);
    assert_eq!(reply.status, Some(204));
    assert_eq!(reply.header("Access-Control-Allow-Origin"), Some(TAURI_ORIGIN));
    assert_eq!(reply.header("Access-Control-Allow-Headers"), Some("Authorization, Content-Type"));
    assert_eq!(reply.header("Access-Control-Allow-Methods"), Some("GET, POST"));
    assert_eq!(reply.body, "");
}

#[test]
fn preflight_of_a_foreign_origin() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[TAURI_ORIGIN]);
    let reply = served.ask("OPTIONS", "/runs", &[("Origin", "http://evil.example")]);
    assert_eq!(reply.status, Some(403));
    assert_eq!(reply.header("Access-Control-Allow-Origin"), None);
    let reply = served.ask("OPTIONS", "/runs", &[("Origin", TAURI_ORIGIN), ("Host", "evil.example")]);
    assert_eq!(reply.status, Some(403));
}

#[test]
fn writes_are_not_served() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    for method in ["POST", "PUT", "DELETE", "PATCH", "HEAD", "get"] {
        let reply = served.get(&at_proj("/runs", &[]), &[]);
        assert_eq!(reply.status, Some(200));
        let bearer = format!("Bearer {}", served.token());
        let reply = served.ask(method, &at_proj("/runs", &[]), &[("Authorization", &bearer)]);
        assert_eq!(reply.status, Some(501), "{method}");
        assert_eq!(reply.header("Content-Type"), Some("application/json"));
        if method != "HEAD" {
            assert_eq!(reply.body, format!(r#"{{"error":"unsupported method \"{method}\""}}"#), "{method}");
        }
        // Before any check: without a token, and from a foreign Host, it is still 501 (RunServer's doc).
        let foreign = served.ask(method, &at_proj("/runs", &[]), &[("Host", "evil.example")]);
        assert_eq!(foreign.status, Some(501), "{method}");
    }
    // A POST of a path that is no endpoint is 501 as well, and a GET of one 404.
    assert_eq!(served.ask("POST", "/nope", &[]).status, Some(501));
    assert_eq!(served.get("/nope", &[]).status, Some(404));
    assert_eq!(*served.connects.lock().unwrap(), ["~/proj"]);
}

// -- The agents' endpoints ------------------------------------------------------------------------------------------

/// Endpoints whose project holds the run with a build agent named build-5e7e00, which shows "> ready".
fn answering_with_agent() -> Answering {
    let host = Arc::new(ServeHost::default());
    let agents = r#"{"spec": {"name": "", "pane": "", "kind": "claude"}, "build": {"name": "build-5e7e00", "pane": "w1:p2", "kind": "claude"}}"#;
    let state = serve_state(SERVE_ID, &[("agents", serde_json::from_str::<Value>(agents).unwrap())]);
    host.state().files.insert(format!("{}/state.json", run_dir()), state);
    let answering = Answering::fake(&host);
    answering.console.state().screens.insert("build-5e7e00".to_string(), "> ready\n".to_string());
    answering
}

#[test]
fn an_agent_s_text_is_read_through_herdr_by_run_and_role() {
    let answering = answering_with_agent();
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build")]));
    assert_eq!(reply.status, Some(200));
    assert_eq!(
        reply.json(),
        object([("run", Value::from(SERVE_ID)), ("role", Value::from("build")), ("text", Value::from("> ready\n"))])
    );
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build"), ("lines", "50")]));
    assert_eq!(reply.status, Some(200));
    assert_eq!(answering.console.state().typed, ["read build-5e7e00 200", "read build-5e7e00 50"]);
    let wrong = "lines must be a whole number from 1 to 2000".to_string();
    for lines in ["0", "2001", "x", "-1"] {
        let query = at_proj("/agent", &[("run", SERVE_ID), ("role", "build"), ("lines", lines)]);
        let reply = answering.get(&query);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.clone()), "{lines}");
    }
}

#[test]
fn an_agent_that_is_not_there_is_not_found() {
    let answering = answering_with_agent();
    let ask = |run: &str, role: &str| {
        let reply = answering.get(&at_proj("/agent", &[("run", run), ("role", role)]));
        (reply.status, reply.error())
    };
    assert_eq!(ask(SERVE_ID, "review"), (Some(404), format!("run {SERVE_ID} has no review agent")));
    assert_eq!(ask(SERVE_ID, "spec"), (Some(404), format!("run {SERVE_ID} has no spec agent")));
    assert_eq!(ask("nosuch", "build"), (Some(404), "no run nosuch".to_string()));
    assert_eq!(ask("../x", "build"), (Some(403), "\"../x\" is not a name in the run directory".to_string()));
    answering.console.state().screens.clear();
    assert_eq!(ask(SERVE_ID, "build"), (Some(404), "the build agent has exited".to_string()));
    // A run in herdr, read where herdr is not installed: the app no longer needs it, so the CLI is where to go.
    answering.console.state().down = true;
    let cli = "cannot reach herdr, which this run's build agent runs in: herdr is not on PATH; follow the run and \
               resume it from octoflow's command line";
    assert_eq!(ask(SERVE_ID, "build"), (Some(502), cli.to_string()));
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID)]));
    assert_eq!((reply.status, reply.error()), (Some(400), "missing parameter role".to_string()));
}

/// Endpoints whose project holds a run with a build agent build-5e7e00 that has taken no prompt yet and that herdr
/// does not know, the run's heartbeat age seconds old.
fn answering_with_unprompted_agent(age: u64) -> Answering {
    answering_with_unprompted_agent_in(age, &[])
}

/// As answering_with_unprompted_agent, the run's state.json holding extra's fields too.
fn answering_with_unprompted_agent_in(age: u64, extra: &[(&str, Value)]) -> Answering {
    let host = Arc::new(ServeHost::default());
    let agents = r#"{"build": {"name": "build-5e7e00", "pane": "w1:p2", "kind": "claude", "unprompted": "new"}}"#;
    let mut fields = vec![("agents", serde_json::from_str::<Value>(agents).unwrap())];
    fields.extend(extra.iter().cloned());
    let state = serve_state(SERVE_ID, &fields);
    host.state().files.insert(format!("{}/state.json", run_dir()), state);
    host.state().ages.insert(SERVE_ID.to_string(), age);
    Answering::fake(&host)
}

#[test]
fn an_unprompted_agent_herdr_has_not_created_reads_empty_while_its_orchestrator_lives() {
    let answering = answering_with_unprompted_agent(0);
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build")]));
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    assert_eq!(
        reply.json(),
        object([("run", Value::from(SERVE_ID)), ("role", Value::from("build")), ("text", Value::from(""))])
    );
}

#[test]
fn an_unprompted_agent_herdr_does_not_know_has_exited_once_its_orchestrator_is_gone() {
    let answering = answering_with_unprompted_agent(crate::constants::STALE_SECONDS + 1);
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build")]));
    assert_eq!((reply.status, reply.error()), (Some(404), "the build agent has exited".to_string()));
}

#[test]
fn an_unprompted_agent_herdr_does_not_know_has_exited_in_a_closed_run_whose_heartbeat_is_fresh() {
    // close writes state.json, so the heartbeat of a run whose orchestrator died looks fresh again.
    let answering = answering_with_unprompted_agent_in(0, &[("closed", Value::from("workspace closed"))]);
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build")]));
    assert_eq!((reply.status, reply.error()), (Some(404), "the build agent has exited".to_string()));
}

#[test]
fn input_to_an_agent_herdr_has_not_created_is_refused_without_saying_it_has_exited() {
    let answering = answering_with_unprompted_agent(0);
    let target = at_proj("/agent/input", &[("run", SERVE_ID), ("role", "build")]);
    let reply = answering.post(&target, r#"{"text": "hi"}"#);
    assert_eq!((reply.status, reply.error()), (Some(409), "the build agent has not started yet".to_string()));
    let stale = answering_with_unprompted_agent(crate::constants::STALE_SECONDS + 1);
    let reply = stale.post(&target, r#"{"keys": ["esc"]}"#);
    assert_eq!((reply.status, reply.error()), (Some(404), "the build agent has exited".to_string()));
}

#[test]
fn an_unprompted_agent_read_where_herdr_cannot_be_reached_is_still_that_failure() {
    let answering = answering_with_unprompted_agent(0);
    answering.console.state().down = true;
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "build")]));
    assert_eq!(reply.status, Some(502), "{}", reply.body);
    assert!(reply.error().starts_with("cannot reach herdr"), "{}", reply.error());
}

#[test]
fn a_role_the_record_does_not_list_is_not_found_while_its_orchestrator_lives() {
    let answering = answering_with_unprompted_agent(0);
    let reply = answering.get(&at_proj("/agent", &[("run", SERVE_ID), ("role", "review")]));
    assert_eq!((reply.status, reply.error()), (Some(404), format!("run {SERVE_ID} has no review agent")));
}

#[test]
fn input_is_typed_into_the_agent_as_a_prompt_or_keys() {
    let answering = answering_with_agent();
    let target = at_proj("/agent/input", &[("run", SERVE_ID), ("role", "build")]);
    let reply = answering.post(&target, r#"{"text": "per client, please"}"#);
    assert_eq!(reply.status, Some(200));
    assert_eq!(reply.json(), object([("run", Value::from(SERVE_ID)), ("role", Value::from("build"))]));
    assert_eq!(answering.post(&target, r#"{"keys": ["esc", "ctrl+c"]}"#).status, Some(200));
    let typed = ["submit build-5e7e00 per client, please", "keys build-5e7e00 esc ctrl+c"];
    assert_eq!(answering.console.state().typed, typed);
    let wrong = r#"the body must be {"text": "..."} or {"keys": ["...", ...]}"#;
    let bodies = ["", "x", "[]", "{}", r#"{"text": ""}"#, r#"{"keys": []}"#, r#"{"keys": ["esc", 1]}"#];
    for body in bodies.into_iter().chain([r#"{"text": "a", "keys": ["esc"]}"#]) {
        let reply = answering.post(&target, body);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.to_string()), "{body}");
    }
    let long = format!(r#"{{"text": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    assert_eq!(answering.post(&target, &long).status, Some(413));
    assert_eq!(answering.console.state().typed.len(), 2);
    let other = at_proj("/agent/input", &[("run", SERVE_ID), ("role", "review")]);
    assert_eq!(answering.post(&other, r#"{"text": "hi"}"#).status, Some(404));
}

#[test]
fn input_needs_the_token_and_the_server_s_own_origin() {
    let served = Served::fake(&host_with_run(), &[]);
    let target = at_proj("/agent/input", &[("run", SERVE_ID), ("role", "build")]);
    let body = r#"{"text": "rm -rf /"}"#;
    let length = body.len().to_string();
    let reply = served.ask_with_body("POST", &target, &[("Content-Length", &length)], body);
    assert_eq!(reply.status, Some(401));
    let bearer = format!("Bearer {}", served.token());
    let headers = [("Authorization", bearer.as_str()), ("Origin", "http://evil.example"), ("Content-Length", &length)];
    assert_eq!(served.ask_with_body("POST", &target, &headers, body).status, Some(403));
    assert!(served.console.state().typed.is_empty());
}

#[test]
fn a_bad_input_is_refused_before_the_project_is_reached() {
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Err(OrchestratorError::new("ssh: connection refused"))
    };
    let answering = Answering::start(Box::new(connect), Arc::clone(&connects), Options::default());
    let target = at_proj("/agent/input", &[("run", SERVE_ID), ("role", "build")]);
    assert_eq!(answering.post(&target, r#"{"keys": []}"#).status, Some(400));
    let long = format!(r#"{{"text": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    assert_eq!(answering.post(&target, &long).status, Some(413));
    assert!(connects.lock().unwrap().is_empty(), "a bad body reached the project");
    let reply = answering.post(&target, r#"{"text": "go"}"#);
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
}

// -- POST /run and GET /workflows: starting a run ---------------------------------------------------------------

/// A wait for a started run short enough for a test.
const QUICK_WAIT: StartWait = StartWait { every: Duration::from_millis(10), limit: Duration::from_millis(300) };

#[test]
fn a_replaced_program_is_started_as_the_one_now_at_its_path() {
    let there = |p: &str| p == "/bin/octoflow";
    assert_eq!(live_program("/bin/octoflow (deleted)".into(), there), "/bin/octoflow");
    assert_eq!(live_program("/gone/octoflow (deleted)".into(), there), "/gone/octoflow (deleted)");
    assert_eq!(live_program("/bin/octoflow".into(), there), "/bin/octoflow");
}

#[test]
fn a_run_that_exits_without_its_state_is_answered_with_its_log_s_last_lines() {
    // The run's program is serve's own, this test binary, which refuses `run`'s flags and saves no state.json.
    let d = Project::new();
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_secs(20) };
    let answering = Answering::start(Box::new(project_host), Arc::default(), Options { wait, ..Options::default() });

    let reply = answering.post(&d.query("/run"), r#"{"task": "t"}"#);

    assert_eq!(reply.status, Some(422), "{}", reply.body);
    let id = reply.json()["run"].as_str().expect("the run's id").to_string();
    let why = reply.error();
    assert!(why.starts_with(&format!("run {id} exited before it saved its state; its log ends:\n")), "{why}");
}

#[test]
fn a_run_starts_by_the_program_serve_was_given() {
    // The desktop app's AppImage file, which starts a run that outlives the app's mount (RunServer::start).
    let d = Project::new();
    let script = r#"id=${2#--run-id=}; echo "$0 $@"; mkdir -p "$4/.octoflow-ai/runs/$id" && echo '{}' > "$4/.octoflow-ai/runs/$id/state.json"; exec sleep 5"#;
    let program = run_program(&d.root(), script);
    let options = Options { wait: QUICK_WAIT, run_program: Some(program.clone()), ..Options::default() };
    let answering = Answering::start(Box::new(project_host), Arc::default(), options);

    let reply = answering.post(&d.query("/run"), r#"{"task": "t"}"#);

    assert_eq!(reply.status, Some(201), "{}", reply.body);
    let id = reply.json()["run"].as_str().expect("the run's id").to_string();
    let log = std::fs::read_to_string(format!("{}/{RUNS_DIR}/{id}/run.log", d.root())).unwrap();
    assert!(log.starts_with(&format!("{program} run --run-id={id} --cwd ")), "{log}");
}

#[test]
fn a_run_starts_by_serve_s_own_program_once_the_one_it_was_given_is_gone() {
    // The run's program is serve's own, this test binary, which refuses `run`'s flags and saves no state.json.
    let d = Project::new();
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_secs(20) };
    let options = Options { wait, run_program: Some("/nonexistent/Octoflow.AppImage".into()), ..Options::default() };
    let answering = Answering::start(Box::new(project_host), Arc::default(), options);

    let reply = answering.post(&d.query("/run"), r#"{"task": "t"}"#);

    assert_eq!(reply.status, Some(422), "{}", reply.body);
    assert!(reply.error().contains("exited before it saved its state"), "{}", reply.body);
}

#[test]
fn a_bad_run_body_is_refused_before_the_project_is_reached() {
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Err(OrchestratorError::new("ssh: connection refused"))
    };
    let answering = Answering::start(Box::new(connect), Arc::clone(&connects), Options::default());
    let target = at_proj("/run", &[]);
    let reply = answering.post(&target, r#"{"task": ""}"#);
    assert_eq!((reply.status, reply.error()), (Some(400), "task must be a string that is not empty".to_string()));
    let long = format!(r#"{{"task": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    assert_eq!(answering.post(&target, &long).status, Some(413));
    assert!(connects.lock().unwrap().is_empty(), "a bad body reached the project");
    let reply = answering.post(&target, r#"{"task": "go"}"#);
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
    // Without a cwd.
    assert_eq!(answering.post("/run", r#"{"task": "go"}"#).status, Some(400));
}

#[test]
fn a_run_needs_the_token_and_the_server_s_own_origin() {
    let host = Arc::new(ServeHost::default());
    let served = Served::fake(&host, &[]);
    let (target, body) = (at_proj("/run", &[]), r#"{"task": "t"}"#);
    let length = body.len().to_string();
    assert_eq!(served.ask_with_body("POST", &target, &[("Content-Length", &length)], body).status, Some(401));
    let bearer = format!("Bearer {}", served.token());
    let headers = [("Authorization", bearer.as_str()), ("Origin", "http://evil.example"), ("Content-Length", &length)];
    assert_eq!(served.ask_with_body("POST", &target, &headers, body).status, Some(403));
}

// -- POST /close: closing a project's runs ---------------------------------------------------------------------

/// The runs of closing()'s project, in run id order.
const CLOSE_FINISHED: &str = "20261001-110000-aaaaa1";
const CLOSE_FAILED: &str = "20261001-120000-a1b2c3";
const CLOSE_RUNNING: &str = "20261001-130000-ccccc3";
const CLOSE_CLOSED: &str = "20261001-140000-ddddd4";
/// CLOSE_FAILED's branch, which holds no commit beyond its base.
const CLOSE_BRANCH: &str = "orchestrator/x-a1b2c3";

/// A git repository with four runs, and endpoints whose every project is that repository, with their console
/// as its herdr: CLOSE_FINISHED, finished in place in workspace w-fin, which herdr has open; CLOSE_FAILED, failed in a
/// worktree (the second value) on CLOSE_BRANCH, its app.py changed; CLOSE_RUNNING, just saved by a live run; and
/// CLOSE_CLOSED, closed.
fn closing() -> (Repo, String, Answering) {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let base = repo.base().to_string();
    let wt = format!("{}/{WORKTREES_DIR}/a1b2c3", repo.path);
    repo.host.add_worktree(&repo.path, &wt, &base).unwrap();
    repo.host.git(&wt, &["switch", "--quiet", "-c", CLOSE_BRANCH]).unwrap();
    crate::host::tests::put(&format!("{wt}/app.py"), "changed\n");
    let save = |id: &str, set: &dyn Fn(&mut RunState)| {
        let mut state = RunState::new(id, "a task", &repo.path);
        (state.phase, state.round) = ("build".into(), 1);
        set(&mut state);
        repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
    };
    save(CLOSE_FINISHED, &|s| {
        (s.phase, s.verdict, s.workspace_id) = ("done".into(), Some(APPROVE.into()), "w-fin".into())
    });
    save(CLOSE_FAILED, &|s| {
        (s.error, s.worktree, s.branch) = (Some("interrupted".into()), Some(wt.clone()), Some(CLOSE_BRANCH.into()));
        s.base = Some(base.clone());
    });
    save(CLOSE_RUNNING, &|_| {});
    save(CLOSE_CLOSED, &|s| (s.error, s.closed) = (Some("interrupted".into()), Some("workspace closed".into())));
    let answering = answering_in(&repo);
    answering.console.state().workspaces.insert("w-fin".to_string());
    (repo, wt, answering)
}

/// Endpoints whose every project is repo's, on this machine, its herdr a FakeConsole.
fn answering_in(repo: &Repo) -> Answering {
    let console = Arc::new(FakeConsole::default());
    let (herdr, dir) = (Arc::clone(&console), repo.path.clone());
    let connect = move |_: &str, stopping: &Interrupt| {
        let host = Arc::new(ProcessHost::local(stopping));
        Ok(Reached { host, dir: dir.clone(), apart: false, console: herdr.clone(), sweep: sweep_here(herdr.clone()) })
    };
    let mut answering = Answering::start(Box::new(connect), Arc::default(), Options::default());
    answering.console = console;
    answering
}

/// The runs of a 200 answer to POST /close, read back through their serde form.
fn closed_runs(reply: &Reply) -> Vec<RunClosed> {
    assert_eq!(reply.status, Some(200), "{reply:?}");
    let runs = reply.json().get("runs").cloned().expect("runs");
    serde_json::from_value(runs).expect("runs as RunClosed")
}

/// A run's RunClosed with outcome.
fn swept(run: &str, outcome: Outcome) -> RunClosed {
    RunClosed { run_id: run.into(), outcome }
}

/// The Outcome::Closed that did done or would do it, discarding discarded.
fn closed(done: &str, discarded: &[&str]) -> Outcome {
    Outcome::Closed { done: done.into(), discarded: discarded.iter().map(|line| line.to_string()).collect() }
}

/// The body of a POST /close that closes the runs of closed_runs' dry run whose outcome is closed, as the app sends
/// them: each without its outcome.
fn close_body(preview: &[RunClosed]) -> String {
    let closing = preview.iter().filter(|r| matches!(r.outcome, Outcome::Closed { .. }));
    let runs: Vec<Value> = closing
        .map(|r| {
            let mut run = serde_json::to_value(r).unwrap();
            run.as_object_mut().unwrap().remove("outcome");
            run
        })
        .collect();
    serde_json::json!({ "close": runs }).to_string()
}

/// The closed of the run of repo whose id is run_id, as its state.json saves it; None when it has none.
fn saved_closed(repo: &Repo, run_id: &str) -> Option<String> {
    let path = format!("{}/{RUNS_DIR}/{run_id}/state.json", repo.path);
    let saved = serde_json::from_str::<Value>(&repo.host.read(&path).unwrap().unwrap()).unwrap();
    saved.get("closed").filter(|c| !c.is_null()).map(Value::text)
}

#[test]
fn a_dry_run_says_what_closing_each_run_would_do_and_changes_nothing() {
    let (repo, wt, answering) = closing();
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));
    let mut runs = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let running = runs.remove(2);
    assert_eq!(
        runs,
        [
            swept(CLOSE_FINISHED, closed("close workspace w-fin", &[])),
            swept(CLOSE_FAILED, closed(&format!("delete worktree {wt}; delete branch {CLOSE_BRANCH}"), &[" M app.py"])),
            swept(CLOSE_CLOSED, Outcome::AlreadyClosed("workspace closed".into())),
        ]
    );
    assert_eq!(running.run_id, CLOSE_RUNNING);
    assert!(matches!(&running.outcome, Outcome::Skipped(why) if why.contains("is still running")), "{running:?}");
    assert!(std::path::Path::new(&wt).exists());
    assert_eq!(repo.host.branch_commit(&repo.path, CLOSE_BRANCH).unwrap(), repo.base.clone());
    assert_eq!(saved_closed(&repo, CLOSE_FINISHED), None);
    assert_eq!(saved_closed(&repo, CLOSE_FAILED), None);
    let s = answering.console.state();
    assert_eq!(s.workspace_calls, [("exists w-fin".to_string(), None)]);
    assert!(s.workspaces.contains("w-fin"));
}

#[test]
fn the_previewed_runs_are_closed_and_say_what_was_done_and_discarded() {
    let (repo, wt, answering) = closing();
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));
    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let runs = closed_runs(&answering.post(&target, &close_body(&preview)));
    let failed = "workspace already gone; worktree deleted; branch deleted";
    assert_eq!(
        runs,
        [swept(CLOSE_FINISHED, closed("workspace closed", &[])), swept(CLOSE_FAILED, closed(failed, &[" M app.py"]))]
    );
    assert_eq!(saved_closed(&repo, CLOSE_FINISHED).as_deref(), Some("workspace closed"));
    assert_eq!(saved_closed(&repo, CLOSE_FAILED).as_deref(), Some(failed));
    assert_eq!(saved_closed(&repo, CLOSE_RUNNING), None);
    assert!(!std::path::Path::new(&wt).exists());
    assert!(answering.console.state().workspaces.is_empty());
    // A second dry run finds only the running run to close.
    let again = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let outcomes: Vec<_> = again.iter().map(|r| &r.outcome).collect();
    let already = |o: &Outcome| matches!(o, Outcome::AlreadyClosed(_));
    assert!(
        matches!(outcomes[..], [a, b, Outcome::Skipped(_), d] if already(a) && already(b) && already(d)),
        "{again:?}"
    );
}

#[test]
fn a_run_naming_a_worktree_not_its_own_is_closed_with_that_worktree_kept() {
    let (repo, wt, answering) = closing();
    let mine = format!("{}/mine", repo.outside);
    repo.git(&["worktree", "add", "--quiet", "--detach", &mine]);
    crate::host::tests::put(&format!("{mine}/new.py"), "new\n");
    let state = format!("{}/{RUNS_DIR}/{CLOSE_FAILED}/state.json", repo.path);
    let mut saved = RunState::from_text(&crate::host::tests::read(&state)).unwrap();
    saved.worktree = Some(mine.clone());
    repo.host.write(&state, &saved.to_text(), false).unwrap();
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));
    let kept = format!("{mine} (not the run's own, which goes at {WORKTREES_DIR}/a1b2c3)");

    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let runs = closed_runs(&answering.post(&target, &close_body(&preview)));

    let would = format!("keep worktree {kept}; keep branch {CLOSE_BRANCH}: checked out in {wt}");
    assert_eq!(preview[1], swept(CLOSE_FAILED, closed(&would, &[])));
    let done = format!("workspace already gone; worktree kept: {kept}; branch kept: checked out in {wt}");
    assert_eq!(runs[1], swept(CLOSE_FAILED, closed(&done, &[])));
    assert_eq!(crate::host::tests::read(&format!("{mine}/new.py")), "new\n");
    assert_eq!(crate::host::tests::read(&format!("{wt}/app.py")), "changed\n");
}

#[test]
fn previewed_runs_sent_back_with_their_closed_outcome_are_closed_too() {
    let (repo, _wt, answering) = closing();
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));
    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let closing: Vec<&RunClosed> = preview.iter().filter(|r| matches!(r.outcome, Outcome::Closed { .. })).collect();
    let body = serde_json::json!({ "close": closing }).to_string();
    assert!(body.contains(r#""outcome":"closed""#), "{body}");
    let runs = closed_runs(&answering.post(&target, &body));
    let failed = "workspace already gone; worktree deleted; branch deleted";
    assert_eq!(
        runs,
        [swept(CLOSE_FINISHED, closed("workspace closed", &[])), swept(CLOSE_FAILED, closed(failed, &[" M app.py"]))]
    );
}

#[test]
fn a_run_that_changed_since_the_preview_is_skipped_and_one_not_previewed_is_not_looked_at() {
    // CLOSE_FAILED's worktree gains a change the preview did not list; the body leaves CLOSE_FINISHED out, as a client
    // whose preview found it running would.
    let (repo, wt, answering) = closing();
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));
    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    crate::host::tests::put(&format!("{wt}/new.py"), "new\n");
    let failed_only: Vec<_> = preview.into_iter().filter(|r| r.run_id == CLOSE_FAILED).collect();
    let runs = closed_runs(&answering.post(&target, &close_body(&failed_only)));
    let now = format!("delete worktree {wt}; delete branch {CLOSE_BRANCH}");
    let skipped = format!("run {CLOSE_FAILED} changed since the preview: closing it would now {now}");
    assert_eq!(runs, [swept(CLOSE_FAILED, Outcome::Skipped(skipped))]);
    assert!(std::path::Path::new(&wt).exists());
    assert_eq!((saved_closed(&repo, CLOSE_FAILED), saved_closed(&repo, CLOSE_FINISHED)), (None, None));
    assert!(answering.console.state().workspaces.contains("w-fin"));
}

const APP_RUNNING: &str = "20261001-150000-eeeee5";
const APP_STOPPED: &str = "20261001-160000-fffff6";

/// The orchestrator of a desktop app's run, as its socket answers serve (crate::acp's socket): it greets, takes one
/// command, answers it ok, and then, for a `stop`, releases the run as interrupted by saving state so, after on_stop has
/// had that state to change, and the run's files, as an agent still at work would. Listens at sock_dir/run.sock,
/// recorded in state's run directory. Gives each command it took.
fn fake_orchestrator(
    state: RunState,
    sock_dir: &str,
    on_stop: impl FnOnce(&mut RunState) + Send + 'static,
) -> mpsc::Receiver<Value> {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    let path = format!("{sock_dir}/run.sock");
    let listener = UnixListener::bind(&path).expect("the socket binds");
    std::fs::write(format!("{}/{}", state.dir(), crate::acp::SOCKET_RECORD), format!("{path}\n")).unwrap();
    let (took, commands) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok((stream, _)) = listener.accept() else { return };
        let mut out = stream.try_clone().unwrap();
        let mut lines = BufReader::new(stream).lines();
        let _hello = lines.next();
        writeln!(out, r#"{{"hello": {{"protocol": {}, "run": "{}"}}}}"#, crate::acp::PROTOCOL, state.run_id).unwrap();
        let command: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
        writeln!(out, r#"{{"ok": {{}}}}"#).unwrap();
        if command.get("stop").is_some() {
            let mut released = state.clone();
            released.error = Some("interrupted".into());
            on_stop(&mut released);
            std::fs::write(format!("{}/state.json", released.dir()), released.to_text()).unwrap();
        }
        let _ = took.send(command);
    });
    commands
}

/// A sweep's line for a running run, the reason its orchestrator gives for running (Condition::running_why).
fn still_running(run_id: &str, why: &str) -> Outcome {
    Outcome::Skipped(format!("run {run_id} is still running ({why}); stop it before closing it"))
}

/// The desktop app's run run_id still running in repo, saved as save_app_run saves it; gives its state.
fn save_running_app_run(repo: &Repo, run_id: &str) -> RunState {
    let dir = save_app_run(&repo.path, run_id, |state| state.error = None);
    RunState::from_text(&std::fs::read_to_string(format!("{dir}/state.json")).unwrap()).unwrap()
}

/// The Clean up dialog's sweep closes a desktop app's stopped run from its state and skips its running one as still
/// running, sending its socket nothing, so that its worktree's work stays; herdr is never asked of either.
#[test]
fn a_desktop_app_s_running_run_is_skipped_untold_and_its_stopped_one_closed_from_state_never_asking_herdr() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let running = save_running_app_run(&repo, APP_RUNNING);
    save_app_run(&repo.path, APP_STOPPED, |_| {});
    let sock_dir = TempDir::for_sockets();
    let commands = fake_orchestrator(running, &sock_dir.path(), |_| {});
    let answering = answering_in(&repo);
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));

    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let runs = closed_runs(&answering.post(&target, &close_body(&preview)));

    let Outcome::Skipped(why) = &preview[0].outcome else { panic!("{preview:?}") };
    assert!(why.starts_with(&format!("run {APP_RUNNING} is still running (")), "{why}");
    let skipped = preview[0].clone();
    let nothing_left = "record it as closed; nothing else is left";
    assert_eq!(preview, [skipped, swept(APP_STOPPED, closed(nothing_left, &[]))]);
    assert_eq!(runs, [swept(APP_STOPPED, closed("no agent left", &[]))]);
    assert!(commands.recv_timeout(Duration::from_millis(500)).is_err(), "the running run was told something");
    assert_eq!(saved_closed(&repo, APP_RUNNING), None);
    assert_eq!(saved_closed(&repo, APP_STOPPED).as_deref(), Some("no agent left"));
    let s = answering.console.state();
    assert!(s.workspace_calls.is_empty() && s.typed.is_empty(), "herdr was asked: {:?}", s.workspace_calls);
}

/// A2: an app's run whose heartbeat is late while its orchestrator, this test's process as its owner record names it,
/// still runs here is a running one to the Clean up dialog's sweep: its preview skips it as still running, and a close
/// sent the preview's runs, which offer it not, or that run by name as one to close, neither stops nor closes it.
#[test]
fn a_desktop_app_s_run_whose_heartbeat_is_late_while_its_orchestrator_still_runs_here_is_skipped_not_stopped() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let mut late = RunState::new(APP_RUNNING, "a task", &repo.path);
    (late.phase, late.round, late.backend) = ("build".into(), 1, Backend::Acp);
    let me = std::process::id();
    late.owner = Some(crate::state::Owner {
        pid_started: crate::runs::pid_started(i64::from(me)),
        ..crate::test_support::owner(&crate::runs::local_host(), me)
    });
    assert!(late.owner.as_ref().unwrap().pid_started.is_some(), "this process's start can be told");
    let path = format!("{}/state.json", late.dir());
    repo.host.write(&path, &late.to_text(), false).unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    crate::host::tests::set_mtime(&path, now - (crate::constants::STALE_SECONDS as i64 + 120));
    let sock_dir = TempDir::for_sockets();
    let commands = fake_orchestrator(late, &sock_dir.path(), |released| released.owner = None);
    let answering = answering_in(&repo);
    let target = format!("/close?{}", urlencode(&[("cwd", &repo.path)]));

    let preview = closed_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let why = format!("no heartbeat for 12m, but its orchestrator, pid {me}, is still running here");
    assert_eq!(preview, [swept(APP_RUNNING, still_running(APP_RUNNING, &why))]);
    assert_eq!(closed_runs(&answering.post(&target, &close_body(&preview))), []);
    let as_if_previewed = [swept(APP_RUNNING, closed("record it as closed; nothing else is left", &[]))];
    let runs = closed_runs(&answering.post(&target, &close_body(&as_if_previewed)));

    assert_eq!(runs, [swept(APP_RUNNING, still_running(APP_RUNNING, &why))]);
    assert!(commands.recv_timeout(Duration::from_millis(500)).is_err(), "the run was told to stop");
    assert_eq!(saved_closed(&repo, APP_RUNNING), None);
}

/// A3: close of one named desktop app's run still running, as `close <run> --acp` asks it, stops it through its
/// socket and, once it is released, closes it; only a sweep leaves such a run alone.
#[test]
fn closing_one_named_running_desktop_app_run_stops_it_then_closes_it() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let running = save_running_app_run(&repo, APP_RUNNING);
    let sock_dir = TempDir::for_sockets();
    let commands = fake_orchestrator(running, &sock_dir.path(), |_| {});
    let stopping = Interrupt::new();
    let host = ProcessHost::local(&stopping);
    let here = crate::runs::local_host();
    let sweeper = crate::cli::sweep::Sweeper {
        host: &host,
        interrupt: &stopping,
        machine: crate::runs::ThisMachine::new(&here, &|_| false, &|_| None),
        stdout: &|_| {},
        scope: crate::host::RunScope::Inside,
        acp: true,
    };
    let places = crate::agents::EitherBackend { herdr: &FakeConsole::default(), acp: &crate::acp::LeftoverGroups };

    let closed = crate::cli::close::close_run(&sweeper, &places, &repo.path, APP_RUNNING, false).unwrap();

    assert_eq!(commands.recv_timeout(Duration::from_secs(5)).unwrap(), json!({"stop": {}}));
    assert_eq!(closed, "no agent left");
    assert_eq!(saved_closed(&repo, APP_RUNNING).as_deref(), Some("no agent left"));
}

/// serve's side of Stop all: each running app run's socket is sent `stop`, and the run is waited for until released.
/// The orchestrator's side, which this fake stands in for (each pending permission answered cancelled, session/cancel
/// sent, the run interrupted), is crate::acp's, tested by
/// stop_cancels_each_permission_and_each_prompt_pending_then_raises_the_interrupt.
#[test]
fn stop_all_stops_each_running_app_run_through_its_socket_and_leaves_herdr_s_and_stopped_ones() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let save = |id: &str, backend: Backend, error: Option<&str>| {
        let mut state = RunState::new(id, "a task", &repo.path);
        (state.phase, state.round, state.backend) = ("build".into(), 1, backend);
        state.error = error.map(String::from);
        repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
        state
    };
    let running = save(APP_RUNNING, Backend::Acp, None);
    save(APP_STOPPED, Backend::Acp, Some("interrupted"));
    save(CLOSE_RUNNING, Backend::Herdr, None);
    let sock_dir = TempDir::for_sockets();
    let commands = fake_orchestrator(running, &sock_dir.path(), |_| {});
    let answering = answering_in(&repo);
    let target = format!("/stop?{}", urlencode(&[("cwd", &repo.path)]));
    let stopped = |reply: &Reply| reply.json().get("runs").cloned();

    let preview = answering.post(&target, r#"{"dry_run": true}"#);
    assert_eq!(preview.status, Some(200), "{}", preview.body);
    assert_eq!(stopped(&preview), Some(json!([{"run": APP_RUNNING, "error": null}])));
    assert!(commands.try_recv().is_err(), "a dry run told the run to stop");

    let reply = answering.post(&target, r#"{"dry_run": false}"#);
    assert_eq!(stopped(&reply), Some(json!([{"run": APP_RUNNING, "error": null}])));
    assert_eq!(commands.recv_timeout(Duration::from_secs(5)).unwrap(), json!({"stop": {}}));
    let saved_error = |id: &str| {
        let path = format!("{}/{RUNS_DIR}/{id}/state.json", repo.path);
        RunState::from_text(&repo.host.read(&path).unwrap().unwrap()).unwrap().error
    };
    assert_eq!(saved_error(APP_RUNNING).as_deref(), Some("interrupted"));
    assert_eq!(saved_error(CLOSE_RUNNING), None);
    // Released, it is not stopped again.
    assert_eq!(stopped(&answering.post(&target, r#"{"dry_run": false}"#)), Some(json!([])));
}

/// A run closed a moment ago reads as fresh, from close's own write, though nothing drives it: Stop all neither tells it
/// to stop, nor, once a run it told is closed beside it rather than released, waits on that one as running.
#[test]
fn stop_all_neither_stops_nor_waits_on_a_run_closed_a_moment_ago() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let save = |id: &str, closed: Option<&str>| {
        let mut state = RunState::new(id, "a task", &repo.path);
        (state.phase, state.round, state.backend) = ("build".into(), 1, Backend::Acp);
        state.closed = closed.map(String::from);
        repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
        state
    };
    save(APP_STOPPED, Some("no agent left"));
    let target = format!("/stop?{}", urlencode(&[("cwd", &repo.path)]));
    let answering = answering_in(&repo);
    let stopped = |reply: &Reply| reply.json().get("runs").cloned();
    assert_eq!(stopped(&answering.post(&target, r#"{"dry_run": false}"#)), Some(json!([])));

    let running = save(APP_RUNNING, None);
    let sock_dir = TempDir::for_sockets();
    let close_beside =
        |released: &mut RunState| (released.error, released.closed) = (None, Some("no agent left".into()));
    let commands = fake_orchestrator(running, &sock_dir.path(), close_beside);
    let told = Instant::now();
    let reply = answering.post(&target, r#"{"dry_run": false}"#);
    assert_eq!(stopped(&reply), Some(json!([{"run": APP_RUNNING, "error": null}])));
    assert_eq!(commands.recv_timeout(Duration::from_secs(5)).unwrap(), json!({"stop": {}}));
    assert!(told.elapsed() < Duration::from_secs(10), "waited {:?} on the closed run", told.elapsed());
}

/// The app's Stop of one run: POST /stop with run stops that run alone, through the path Stop all takes, and names
/// what it cannot stop.
#[test]
fn stop_with_a_run_stops_that_run_alone() {
    const APP_OTHER: &str = "20261001-170000-aaaaa7";
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let save = |id: &str, backend: Backend, error: Option<&str>| {
        let mut state = RunState::new(id, "a task", &repo.path);
        (state.phase, state.round, state.backend) = ("build".into(), 1, backend);
        state.error = error.map(String::from);
        repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
        state
    };
    let (running, other) = (save(APP_RUNNING, Backend::Acp, None), save(APP_OTHER, Backend::Acp, None));
    save(APP_STOPPED, Backend::Acp, Some("interrupted"));
    save(CLOSE_RUNNING, Backend::Herdr, None);
    let (sock_dir, other_sock_dir) = (TempDir::for_sockets(), TempDir::for_sockets());
    let commands = fake_orchestrator(running, &sock_dir.path(), |_| {});
    let other_commands = fake_orchestrator(other, &other_sock_dir.path(), |_| {});
    let answering = answering_in(&repo);
    let stop = |run: &str, dry_run: bool| {
        let target = format!("/stop?{}", urlencode(&[("cwd", &repo.path), ("run", run)]));
        answering.post(&target, &format!(r#"{{"dry_run": {dry_run}}}"#))
    };

    let preview = stop(APP_RUNNING, true);
    assert_eq!((preview.status, preview.json()), (Some(200), json!({"runs": [{"run": APP_RUNNING, "error": null}]})));
    let reply = stop(APP_RUNNING, false);
    assert_eq!((reply.status, reply.json()), (Some(200), json!({"runs": [{"run": APP_RUNNING, "error": null}]})));
    assert_eq!(commands.recv_timeout(Duration::from_secs(5)).unwrap(), json!({"stop": {}}));
    assert!(other_commands.try_recv().is_err(), "the other running run was told to stop");
    let saved_error = |id: &str| {
        let path = format!("{}/{RUNS_DIR}/{id}/state.json", repo.path);
        RunState::from_text(&repo.host.read(&path).unwrap().unwrap()).unwrap().error
    };
    assert_eq!(saved_error(APP_RUNNING).as_deref(), Some("interrupted"));
    assert_eq!(saved_error(APP_OTHER), None);

    // One no longer running has nothing left to stop; the others are refused, saying why.
    for run in [APP_RUNNING, APP_STOPPED] {
        assert_eq!(stop(run, false).json(), json!({"runs": []}), "{run}");
    }
    let refused = |run: &str| {
        let reply = stop(run, false);
        (reply.status, reply.error())
    };
    assert_eq!(refused(CLOSE_RUNNING), (Some(409), format!("run {CLOSE_RUNNING} runs in herdr; stop it in its pane")));
    assert_eq!(refused("20261001-180000-bbbbb8"), (Some(404), "no run 20261001-180000-bbbbb8".to_string()));
    assert_eq!(refused("../x").0, Some(403));
    // A state.json that reads only in part may show defaults, its backend among them, rather than the run: it is
    // refused with why, not answered as a run that has ended (cross-review 404 F1).
    const PARTLY_READ: &str = "20261001-190000-ccccc9";
    let mut partly = save(PARTLY_READ, Backend::Acp, None).to_json();
    partly["round"] = json!("one");
    repo.host.write(&format!("{}/{RUNS_DIR}/{PARTLY_READ}/state.json", repo.path), &partly.to_string(), false).unwrap();
    let (status, error) = refused(PARTLY_READ);
    assert_eq!(status, Some(409));
    assert!(error.contains("round"), "{error}");
    assert!(other_commands.try_recv().is_err(), "the other running run was told to stop");
}

#[test]
fn a_running_app_run_whose_socket_is_gone_is_a_failure_of_its_own() {
    let repo = Repo::new(&[("app.py", "one\n"), (".octoflow-ai/.gitignore", "*\n")]);
    let mut state = RunState::new(APP_RUNNING, "a task", &repo.path);
    (state.phase, state.round, state.backend) = ("build".into(), 1, Backend::Acp);
    repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
    let answering = answering_in(&repo);
    let target = format!("/stop?{}", urlencode(&[("cwd", &repo.path)]));
    let reply = answering.post(&target, r#"{"dry_run": false}"#);
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let runs = reply.json().get("runs").cloned().unwrap();
    assert_eq!(runs[0]["run"], json!(APP_RUNNING));
    let error = runs[0]["error"].as_str().unwrap_or_default();
    assert!(error.starts_with(&format!("cannot stop run {APP_RUNNING}: ")), "{error}");
}

#[test]
fn a_bad_stop_body_is_refused_before_the_project_is_reached() {
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Err(OrchestratorError::new("ssh: connection refused"))
    };
    let answering = Answering::start(Box::new(connect), Arc::clone(&connects), Options::default());
    let target = at_proj("/stop", &[]);
    let wrong = r#"the body must be {"dry_run": true} or {"dry_run": false}"#;
    for body in ["", "{}", r#"{"dry_run": 1}"#, r#"{"dry_run": true, "x": 1}"#, r#"{"stop": true}"#] {
        let reply = answering.post(&target, body);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.to_string()), "{body}");
    }
    assert!(connects.lock().unwrap().is_empty(), "a bad body reached the project");
    let reply = answering.post(&target, r#"{"dry_run": true}"#);
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
}

#[test]
fn the_close_choice_is_saved_in_the_configuration_directory_and_read_back() {
    let d = Project::new();
    let config = ConfigDir::at(&format!("{}/config", d.root()));
    let options = Options { config: config.clone(), ..Options::default() };
    let answering = Answering::start(Box::new(|_: &str, _: &Interrupt| unreachable!()), Arc::default(), options);
    let choice = |answering: &Answering| answering.get("/close-choice").json().get("choice").cloned();
    assert_eq!(choice(&answering), Some(json!("ask")));
    let reply = answering.post("/close-choice", r#"{"choice": "keep"}"#);
    assert_eq!((reply.status, reply.body.as_str()), (Some(200), r#"{"choice":"keep"}"#));
    assert_eq!(std::fs::read_to_string(config.close_choice_path()).unwrap(), "keep\n");
    assert_eq!(choice(&answering), Some(json!("keep")));
    assert_eq!(answering.post("/close-choice", r#"{"choice": "ask"}"#).status, Some(200));
    assert_eq!(choice(&answering), Some(json!("ask")));
    let wrong = r#"the body must be {"choice": "ask" | "keep" | "stop"}"#;
    for body in ["", r#"{"choice": "never"}"#, r#"{"choice": "stop", "x": 1}"#] {
        let reply = answering.post("/close-choice", body);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.to_string()), "{body}");
    }
    std::fs::write(config.close_choice_path(), "maybe\n").unwrap();
    assert_eq!(answering.get("/close-choice").status, Some(500));
}

#[test]
fn a_bad_close_body_is_refused_before_the_project_is_reached() {
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Err(OrchestratorError::new("ssh: connection refused"))
    };
    let answering = Answering::start(Box::new(connect), Arc::clone(&connects), Options::default());
    let target = at_proj("/close", &[]);
    let wrong = r#"the body must be {"dry_run": true} or {"close": [{"run": "...", "detail": "...", "discarded": ["...", ...]}, ...]}"#;
    let bad = [
        "",
        "x",
        "[]",
        "{}",
        r#"{"dry_run": 1}"#,
        r#"{"dry_run": "true"}"#,
        r#"{"dry_run": true, "x": 1}"#,
        // A close needs the preview it closes: closing whatever is there now could discard what no one was shown.
        r#"{"dry_run": false}"#,
        r#"{"close": {}}"#,
        r#"{"close": [{"run": "r1", "detail": "d"}]}"#,
        r#"{"close": [{"run": "r1", "detail": "d", "discarded": [1]}]}"#,
        r#"{"close": [{"run": "../r1", "detail": "d", "discarded": []}]}"#,
        // Only a run the preview would close is closed.
        r#"{"close": [{"run": "r1", "outcome": "skipped", "detail": "d", "discarded": []}]}"#,
    ];
    for body in bad {
        let reply = answering.post(&target, body);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.to_string()), "{body}");
    }
    let long = format!(r#"{{"dry_run": true, "x": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    assert_eq!(answering.post(&target, &long).status, Some(413));
    assert!(connects.lock().unwrap().is_empty(), "a bad body reached the project");
    let reply = answering.post(&target, r#"{"dry_run": true}"#);
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
    assert_eq!(answering.post("/close", r#"{"dry_run": true}"#).status, Some(400));
}

#[test]
fn a_close_skips_a_run_whose_state_json_is_not_json_saying_why() {
    let project = Project::new();
    project.write(&format!("{RUNS_DIR}/{SERVE_ID}/state.json"), "not JSON");
    let reply = Answering::real().post(&project.query("/close"), r#"{"dry_run": true}"#);
    assert_eq!(reply.status, Some(200), "{reply:?}");
    let runs = reply.json().get("runs").and_then(Value::as_array).cloned().unwrap();
    let [run] = runs.as_slice() else { panic!("{runs:?}") };
    assert_eq!((run.get("run"), run.get("outcome")), (Some(&Value::from(SERVE_ID)), Some(&Value::from("skipped"))));
    assert!(run.get("detail").unwrap().text().contains(&format!("{SERVE_ID}/state.json is not JSON (")), "{run:?}");
}

#[test]
fn a_close_needs_the_token_and_the_server_s_own_origin() {
    let host = Arc::new(ServeHost::default());
    let served = Served::fake(&host, &[]);
    let (target, body) = (at_proj("/close", &[]), r#"{"dry_run": true}"#);
    let length = body.len().to_string();
    assert_eq!(served.ask_with_body("POST", &target, &[("Content-Length", &length)], body).status, Some(401));
    let bearer = format!("Bearer {}", served.token());
    let headers = [("Authorization", bearer.as_str()), ("Origin", "http://evil.example"), ("Content-Length", &length)];
    assert_eq!(served.ask_with_body("POST", &target, &headers, body).status, Some(403));
    assert_eq!(host.state().run_states_inside_calls, 0);
}

const FORGET_CLOSED: &str = "20261001-120000-a1b2c3";
const FORGET_OPEN: &str = "20261001-120100-d4e5f6";

/// A project with FORGET_CLOSED, closed, with a metrics.json, and FORGET_OPEN, not closed; and a server that reaches it.
fn forgetting() -> Project {
    let project = Project::new();
    project.save(FORGET_CLOSED, &[("closed", Value::from("workspace closed"))]);
    project
        .write(&format!("{RUNS_DIR}/{FORGET_CLOSED}/metrics.json"), &format!("{{\"run_id\": \"{FORGET_CLOSED}\"}}\n"));
    project.save(FORGET_OPEN, &[]);
    project
}

/// The runs of a 200 answer to POST /forget, as JSON.
fn forgotten_runs(reply: &Reply) -> Value {
    assert_eq!(reply.status, Some(200), "{reply:?}");
    reply.json().get("runs").cloned().expect("runs")
}

/// The runs of a POST /forget answer that did, or would do, each outcome with its run, in their serde form.
fn forgotten(runs: &[(&str, forget::Outcome)]) -> Value {
    let runs: Vec<_> =
        runs.iter().map(|(run, outcome)| RunForgotten { run_id: run.to_string(), outcome: outcome.clone() }).collect();
    serde_json::to_value(runs).unwrap()
}

#[test]
fn a_forget_dry_run_names_the_closed_run_and_a_listed_forget_deletes_it_keeping_its_metrics() {
    let (project, answering) = (forgetting(), Answering::real());
    let target = project.query("/forget");
    let closed_dir = project.0.join(&format!("{RUNS_DIR}/{FORGET_CLOSED}"));
    let preview = forgotten_runs(&answering.post(&target, r#"{"dry_run": true}"#));
    let not_closed = forget::Outcome::Left(Left::NotClosed);
    assert_eq!(preview, forgotten(&[(FORGET_CLOSED, forget::Outcome::Forgotten), (FORGET_OPEN, not_closed)]));
    assert!(std::path::Path::new(&closed_dir).exists(), "a dry run deleted nothing");

    let body = serde_json::json!({ "forget": [FORGET_CLOSED] }).to_string();
    assert_eq!(
        forgotten_runs(&answering.post(&target, &body)),
        forgotten(&[(FORGET_CLOSED, forget::Outcome::Forgotten)])
    );
    assert!(!std::path::Path::new(&closed_dir).exists());
    let archive = std::fs::read_to_string(project.0.join(".octoflow-ai/metrics-archive.jsonl")).unwrap();
    assert!(archive.contains(FORGET_CLOSED), "{archive}");
    assert!(std::path::Path::new(&project.0.join(&format!("{RUNS_DIR}/{FORGET_OPEN}"))).exists());

    // Forgotten since the dry run, as by a second client: skipped, and nothing else is looked at.
    let again = forgotten_runs(&answering.post(&target, &body));
    assert_eq!(again, forgotten(&[(FORGET_CLOSED, forget::Outcome::Gone)]));
}

/// A sweep's Host, the real one, but each read of the metrics archive waits, after reading it, until a second has been
/// made through the same meeting or a second has passed: two forget sweeps that reach it together both read it before
/// either appends to it.
struct ArchiveReadsMeet {
    /// The Host every call goes to.
    host: Arc<dyn crate::host::Host + Send + Sync>,
    /// Shared by the Hosts of every sweep of the test.
    meeting: Arc<ArchiveMeeting>,
}

/// Where the archive reads of ArchiveReadsMeet's sweeps meet.
#[derive(Default)]
struct ArchiveMeeting {
    /// How many reads of the archive have been made.
    reads: Mutex<usize>,
    /// Notified each time reads grows.
    met: std::sync::Condvar,
}

impl crate::host::Host for ArchiveReadsMeet {
    fn ssh_target(&self) -> Option<&str> {
        self.host.ssh_target()
    }

    fn exec(
        &self,
        argv: &[&str],
        stdin: Option<&[u8]>,
        timeout: u64,
    ) -> Result<crate::host::Exec, crate::host::ExecError> {
        self.host.exec(argv, stdin, timeout)
    }

    fn read(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        let text = self.host.read(path);
        if path.ends_with("/metrics-archive.jsonl") {
            let meeting = &*self.meeting;
            let mut reads = meeting.reads.lock().unwrap();
            *reads += 1;
            meeting.met.notify_all();
            drop(meeting.met.wait_timeout_while(reads, Duration::from_secs(1), |n| *n < 2).unwrap());
        }
        text
    }
}

/// A sweep's Host that stops the sweep partway and then holds its finally: each read of the metrics archive says
/// "sweeping" on said and runs `sleep 60` in its place, which the sweep's Interrupt ends; and each removal of the
/// forget lock, which a sweep does in its finally (ForgetLock's drop), says "finally" and waits FINALLY_HELD first.
struct StopsInFinally {
    /// The Host every other call goes to.
    host: Arc<dyn crate::host::Host + Send + Sync>,
    said: mpsc::Sender<&'static str>,
}

/// How long StopsInFinally holds a removal of the forget lock: longer than the pause dispatch makes before it starts
/// another tiny_http server.
const FINALLY_HELD: Duration = Duration::from_millis(500);

impl crate::host::Host for StopsInFinally {
    fn ssh_target(&self) -> Option<&str> {
        self.host.ssh_target()
    }

    fn exec(
        &self,
        argv: &[&str],
        stdin: Option<&[u8]>,
        timeout: u64,
    ) -> Result<crate::host::Exec, crate::host::ExecError> {
        if argv.first() == Some(&"rm") && argv.last().is_some_and(|path| path.ends_with("/forget.lock")) {
            let _ = self.said.send("finally");
            std::thread::sleep(FINALLY_HELD);
        }
        self.host.exec(argv, stdin, timeout)
    }

    fn read(&self, path: &str) -> Result<Option<String>, OrchestratorError> {
        if !path.ends_with("/metrics-archive.jsonl") {
            return self.host.read(path);
        }
        let _ = self.said.send("sweeping");
        self.host.run(&["sleep", "60"], None, 120)?;
        Err(OrchestratorError::new("sleep 60 ended without the stop"))
    }
}

#[test]
fn a_stop_during_a_forget_sweeps_finally_still_stops_serve() {
    // todo/162: the sweep's finally, had it run on the server's own Interrupt, would make the stop read as none to
    // dispatch, which would start a new tiny_http server that the stop's join then waits on for ever.
    let project = forgetting();
    let (said, heard) = mpsc::channel();
    let connect = move |cwd: &str, stopping: &Interrupt| {
        let mut reached = project_host(cwd, stopping)?;
        let (sweep, said) = (Arc::clone(&reached.sweep), said.clone());
        reached.sweep = Arc::new(move |own: &Interrupt| {
            let SweepReached { host, places } = sweep(own);
            SweepReached { host: Arc::new(StopsInFinally { host, said: said.clone() }), places }
        });
        Ok(reached)
    };
    let served = Served::start(Box::new(connect), &[], Arc::default(), Options::default());
    let (port, token) = (served.port, served.token());
    let body = serde_json::json!({ "forget": [FORGET_CLOSED] }).to_string();
    let raw = format!(
        "POST {} HTTP/1.1\r\nConnection: close\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        project.query("/forget"),
        body.len()
    );
    let asking = std::thread::spawn(move || exchange(port, raw.as_bytes()));
    assert_eq!(heard.recv_timeout(Duration::from_secs(30)), Ok("sweeping"));

    // The stop is held at the lock it takes the server by until the sweep, stopped by it, is in its finally: so
    // dispatch, woken only once the server is taken, looks for the stop while that finally runs.
    let listening = Arc::clone(&served.server.listening);
    let held = lock(&listening);
    let (stopped, stop) = mpsc::channel();
    let stopping = std::thread::spawn(move || {
        drop(served);
        let _ = stopped.send(());
    });
    assert_eq!(heard.recv_timeout(Duration::from_secs(30)), Ok("finally"));
    drop(held);

    assert_eq!(stop.recv_timeout(Duration::from_secs(30)), Ok(()), "serve did not stop");
    stopping.join().unwrap();
    // Answered or not, the request is over; the stop may fail it.
    let _ = asking.join();
    let lock_file = project.0.join(".octoflow-ai/forget.lock");
    assert!(!std::path::Path::new(&lock_file).exists(), "the finally left the forget lock");
}

#[test]
fn two_forgets_of_one_run_at_once_forget_it_once() {
    let project = forgetting();
    let meeting = Arc::new(ArchiveMeeting::default());
    let met = Arc::clone(&meeting);
    let connect = move |cwd: &str, stopping: &Interrupt| {
        let mut reached = project_host(cwd, stopping)?;
        let (sweep, meeting) = (Arc::clone(&reached.sweep), Arc::clone(&met));
        reached.sweep = Arc::new(move |own: &Interrupt| {
            let SweepReached { host, places } = sweep(own);
            SweepReached { host: Arc::new(ArchiveReadsMeet { host, meeting: Arc::clone(&meeting) }), places }
        });
        Ok(reached)
    };
    let answering = Answering::start(Box::new(connect), Arc::default(), Options::default());
    // The project spelled two ways, as two clients may name it: both are one project to the lock.
    let spelled_with_slash = format!("/forget?{}", urlencode(&[("cwd", &format!("{}/", project.root()))]));
    let targets = [project.query("/forget"), spelled_with_slash];
    let body = serde_json::json!({ "forget": [FORGET_CLOSED] }).to_string();
    let outcomes: Vec<String> = std::thread::scope(|scope| {
        let asks: Vec<_> = targets.iter().map(|t| scope.spawn(|| forgotten_runs(&answering.post(t, &body)))).collect();
        asks.into_iter().map(|ask| ask.join().unwrap()[0]["outcome"].text()).collect()
    });
    let mut sorted = outcomes.clone();
    sorted.sort();
    assert_eq!(sorted, ["forgotten", "skipped"], "{outcomes:?}");
    let archive = std::fs::read_to_string(project.0.join(".octoflow-ai/metrics-archive.jsonl")).unwrap();
    assert_eq!(archive.matches(FORGET_CLOSED).count(), 1, "{archive}");
    // The sweeps read the archive through ArchiveReadsMeet, so a second read would have met the first.
    assert!(*meeting.reads.lock().unwrap() >= 1, "no sweep read the archive through ArchiveReadsMeet");
}

#[test]
fn the_sweeps_leave_out_a_run_the_overview_does_not_show() {
    // A run directory linked from outside the runs directory: the overview leaves it out (Host::run_states_inside),
    // so close and forget, which act on what it shows, must too (todo/75, #507).
    const OUTSIDE: &str = "20261001-120200-0a0b0c";
    let project = Project::new();
    project.save(FORGET_CLOSED, &[("closed", Value::from("workspace closed"))]);
    project.write(&format!("elsewhere/{OUTSIDE}/state.json"), &serve_state(OUTSIDE, &[("closed", Value::from("x"))]));
    project.write(&format!("elsewhere/{OUTSIDE}/metrics.json"), &format!("{{\"run_id\": \"{OUTSIDE}\"}}\n"));
    let (outside, link) =
        (project.0.join(&format!("elsewhere/{OUTSIDE}")), project.0.join(&format!("{RUNS_DIR}/{OUTSIDE}")));
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    let answering = Answering::real();

    let closing = closed_runs(&answering.post(&project.query("/close"), r#"{"dry_run": true}"#));
    assert_eq!(closing.iter().map(|r| r.run_id.as_str()).collect::<Vec<_>>(), [FORGET_CLOSED]);
    let forgetting = forgotten_runs(&answering.post(&project.query("/forget"), r#"{"dry_run": true}"#));
    assert_eq!(forgetting, forgotten(&[(FORGET_CLOSED, forget::Outcome::Forgotten)]));

    let body = serde_json::json!({ "forget": [OUTSIDE] }).to_string();
    let left_out = forgotten_runs(&answering.post(&project.query("/forget"), &body));
    assert_eq!(left_out, forgotten(&[(OUTSIDE, forget::Outcome::Gone)]));
    assert!(std::path::Path::new(&link).exists(), "the link is kept");
    assert!(
        !std::path::Path::new(&project.0.join(".octoflow-ai/metrics-archive.jsonl")).exists(),
        "no metrics archived"
    );
}

#[test]
fn a_bad_forget_body_is_refused_before_the_project_is_reached() {
    let connects = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&connects);
    let connect = move |cwd: &str, _: &Interrupt| {
        seen.lock().unwrap().push(cwd.to_string());
        Err(OrchestratorError::new("ssh: connection refused"))
    };
    let answering = Answering::start(Box::new(connect), Arc::clone(&connects), Options::default());
    let target = at_proj("/forget", &[]);
    let wrong = r#"the body must be {"dry_run": true} or {"forget": ["...", ...]}"#;
    let bad = [
        "",
        "[]",
        "{}",
        r#"{"dry_run": false}"#,
        r#"{"forget": "r1"}"#,
        r#"{"forget": [1]}"#,
        r#"{"forget": ["../r1"]}"#,
        r#"{"forget": ["r1"], "x": 1}"#,
    ];
    for body in bad {
        let reply = answering.post(&target, body);
        assert_eq!((reply.status, reply.error()), (Some(400), wrong.to_string()), "{body}");
    }
    let long = format!(r#"{{"dry_run": true, "x": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
    assert_eq!(answering.post(&target, &long).status, Some(413));
    assert!(connects.lock().unwrap().is_empty(), "a bad body reached the project");
    let reply = answering.post(&target, r#"{"dry_run": true}"#);
    assert_eq!((reply.status, reply.error()), (Some(502), "ssh: connection refused".to_string()));
}

#[test]
fn workflows_are_the_configuration_s_with_their_roles_and_the_harnesses() {
    let d = TempDir::new();
    std::fs::create_dir_all(d.join("workflows")).unwrap();
    let solo =
        "description = \"one builder\"\nwatch_pr = true\nanswer_reviews = true\n[roles]\nbuild = { label = \"Solo\", agent = \"codex\", model = \"o3\" }\n\
                [[steps]]\nid = \"build\"\nfile = \"build.md\"\nprompt = \"Build {task} in {cwd}; report to {path}.\"\n\
                edits = true\n";
    std::fs::write(d.join("workflows/solo.toml"), solo).unwrap();
    std::fs::write(d.join("workflows/broken.toml"), "not toml [").unwrap();
    let answering = Answering::fake_with(
        &Arc::new(ServeHost::default()),
        Options { config: ConfigDir::at(&d.path()), ..Options::default() },
    );
    let reply = answering.get("/workflows");
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let answer = reply.json();
    assert_eq!(answer["agents"], serde_json::json!(crate::constants::HARNESS_NAMES));
    assert_eq!(answer["permission_modes"], serde_json::json!(["default", "acceptEdits", "plan", "bypassPermissions"]));
    let workflows = answer["workflows"].as_array().unwrap();
    let names: Vec<&str> = workflows.iter().map(|w| w["name"].as_str().unwrap()).collect();
    let mut expected: Vec<&str> = crate::workflow_file::WORKFLOWS.iter().copied().chain(["broken", "solo"]).collect();
    expected.sort_unstable();
    assert_eq!(names, expected);
    let named = |name: &str| workflows.iter().find(|w| w["name"] == name).unwrap().clone();
    let roles = serde_json::json!([
        {"role": "spec", "label": "Spec Collector", "agent": "claude", "model": null},
        {"role": "build", "label": "Builder", "agent": "claude", "model": null},
        {"role": "review", "label": "Reviewer", "agent": "claude", "model": null},
    ]);
    assert_eq!(named("default")["roles"], roles);
    let solo = named("solo");
    assert_eq!(
        (solo["description"].clone(), solo["watch_pr"].clone(), solo["answer_reviews"].clone()),
        (Value::from("one builder"), Value::from(true), Value::from(true))
    );
    let default = named("default");
    assert_eq!((&default["watch_pr"], &default["answer_reviews"]), (&Value::from(false), &Value::from(false)));
    assert_eq!(solo["roles"], serde_json::json!([{"role": "build", "label": "Solo", "agent": "codex", "model": "o3"}]));
    let broken = named("broken");
    let broken_file = d.join("workflows/broken.toml");
    assert!(broken["error"].as_str().is_some_and(|e| e.starts_with(&format!("{broken_file}: "))), "{broken}");
    assert_eq!(broken.as_object().unwrap().len(), 2);
    // No project is reached, so none is named.
    assert!(answering.connects.lock().unwrap().is_empty());
}

/// Endpoints whose workflow files are in dir's workflows directory, and whose projects are none it should reach.
fn editing(dir: &TempDir) -> Answering {
    Answering::fake_with(
        &Arc::new(ServeHost::default()),
        Options { config: ConfigDir::at(&dir.path()), ..Options::default() },
    )
}

#[test]
fn a_workflow_reads_with_its_file_or_none_for_a_built_in_one() {
    let d = TempDir::new();
    std::fs::create_dir_all(d.join("workflows")).unwrap();
    let mine = "# default's steps, by name\n[[steps]]\nuse = \"spec\"\n\n[[steps]]\nuse = \"build\"\n";
    std::fs::write(d.join("workflows/mine.toml"), mine).unwrap();
    std::fs::write(d.join("workflows/broken.toml"), "not toml [").unwrap();
    let answering = editing(&d);
    let reply = answering.get("/workflow?name=default");
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let default = reply.json();
    assert_eq!((default["name"].clone(), default["built_in"].clone()), (Value::from("default"), Value::from(true)));
    assert_eq!((default["path"].clone(), default["text"].clone()), (Value::Null, Value::Null));
    assert_eq!(default["hand_written"], false);
    let definition = crate::workflow_file::workflow_definition(&crate::pipeline::DEFAULT_WORKFLOW);
    assert_eq!(default["definition"], definition);
    let reply = answering.get("/workflow?name=mine");
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let read = reply.json();
    assert_eq!(read["built_in"], false);
    assert_eq!(
        (read["path"].clone(), read["text"].clone()),
        (Value::from(d.join("workflows/mine.toml")), Value::from(mine))
    );
    assert_eq!(read["hand_written"], true);
    assert_eq!(read["definition"]["steps"].as_array().map(Vec::len), Some(2), "{read}");
    let reply = answering.get("/workflow?name=broken");
    let broken = d.join("workflows/broken.toml");
    assert_eq!(reply.status, Some(422), "{}", reply.body);
    assert_eq!(
        (reply.json()["path"].clone(), reply.json()["text"].clone()),
        (Value::from(broken.as_str()), Value::from("not toml ["))
    );
    assert!(reply.error().starts_with(&format!("{broken}: ")), "{}", reply.body);
    let reply = answering.get("/workflow?name=nope");
    assert_eq!((reply.status, reply.error()), (Some(404), "no workflow nope".to_string()));
    assert_eq!(answering.get("/workflow").status, Some(400));
    assert!(answering.connects.lock().unwrap().is_empty(), "a project was reached");
}

#[test]
fn a_check_answers_the_problem_and_the_placeholders() {
    let d = TempDir::new();
    let answering = editing(&d);
    let definition = crate::workflow_file::workflow_definition(&crate::pipeline::DEFAULT_WORKFLOW);
    let body = serde_json::json!({"name": "mine", "definition": definition}).to_string();
    let reply = answering.post("/workflow/check", &body);
    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let ids = crate::pipeline::DEFAULT_WORKFLOW.steps().iter().map(|st| st.id.as_str());
    let placeholders = Value::from(crate::pipeline::prompt_placeholders(ids));
    assert_eq!(reply.json(), serde_json::json!({"problem": null, "placeholders": placeholders}));
    let body = serde_json::json!({"name": "default", "definition": definition}).to_string();
    let checked = answering.post("/workflow/check", &body).json();
    assert_eq!(checked["problem"], "workflow default is built in, so no file may take its name");
    assert_eq!(checked["placeholders"], placeholders);
    for bad in [
        "not json".to_string(),
        r#"{"name": "mine"}"#.to_string(),
        serde_json::json!({"name": "mine", "definition": []}).to_string(),
        serde_json::json!({"name": "mine", "definition": definition, "base": null}).to_string(),
    ] {
        let reply = answering.post("/workflow/check", &bad);
        assert_eq!(reply.status, Some(400), "{bad}: {}", reply.body);
        assert!(reply.error().starts_with("the body must be {"), "{}", reply.body);
    }
    assert!(answering.connects.lock().unwrap().is_empty(), "a project was reached");
}

#[test]
fn a_save_writes_the_file_once_it_is_still_what_the_editor_opened() {
    let d = TempDir::new();
    let answering = editing(&d);
    let definition = crate::workflow_file::workflow_definition(&crate::pipeline::DEFAULT_WORKFLOW);
    let save = |base: Value| serde_json::json!({"name": "mine", "definition": definition, "base": base}).to_string();
    let path = d.join("workflows/mine.toml");
    let reply = answering.post("/workflow/save", &save(Value::Null));
    assert_eq!((reply.status, reply.json()), (Some(201), serde_json::json!({"path": path})), "{}", reply.body);
    let saved = std::fs::read_to_string(&path).unwrap();
    // A new workflow under a name a file has, and a base that is not the file.
    let reply = answering.post("/workflow/save", &save(Value::Null));
    assert_eq!((reply.status, reply.error()), (Some(409), format!("{path} already exists")));
    let reply = answering.post("/workflow/save", &save(Value::from("# another text\n")));
    assert_eq!((reply.status, reply.error()), (Some(409), format!("{path} changed since it was opened")));
    assert_eq!(answering.post("/workflow/save", &save(Value::from(saved.as_str()))).status, Some(201));
    // A base whose file was removed since.
    std::fs::remove_file(&path).unwrap();
    let reply = answering.post("/workflow/save", &save(Value::from(saved.as_str())));
    assert_eq!((reply.status, reply.error()), (Some(410), format!("{path} was removed since it was opened")));
    assert_eq!(answering.post("/workflow/save", &save(Value::Null)).status, Some(201));
    // A problem, and bodies of another shape: base missing or not a string.
    let invalid = serde_json::json!({"name": "mine", "definition": {"steps": []}, "base": saved}).to_string();
    let reply = answering.post("/workflow/save", &invalid);
    assert_eq!(reply.status, Some(422), "{}", reply.body);
    assert_eq!(reply.json().as_object().map(|o| o.len()), Some(1), "{}", reply.body);
    let missing = serde_json::json!({"name": "mine", "definition": definition}).to_string();
    assert_eq!(answering.post("/workflow/save", &missing).status, Some(400));
    assert_eq!(answering.post("/workflow/save", &save(Value::from(1))).status, Some(400));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), saved);
    assert!(answering.connects.lock().unwrap().is_empty(), "a project was reached");
}

#[test]
fn a_delete_removes_the_file_the_editor_opened() {
    let d = TempDir::new();
    std::fs::create_dir_all(d.join("workflows")).unwrap();
    let text = "[[steps]]\nuse = \"build\"\n";
    let path = d.join("workflows/mine.toml");
    std::fs::write(&path, text).unwrap();
    let answering = editing(&d);
    let delete = |name: &str, base: &str| serde_json::json!({"name": name, "base": base}).to_string();
    let reply = answering.post("/workflow/delete", &delete("mine", "# another text\n"));
    assert_eq!((reply.status, reply.error()), (Some(409), format!("{path} changed since it was opened")));
    let reply = answering.post("/workflow/delete", &delete("mine", text));
    assert_eq!((reply.status, reply.json()), (Some(200), serde_json::json!({"path": path})), "{}", reply.body);
    assert!(!std::path::Path::new(&path).exists());
    let reply = answering.post("/workflow/delete", &delete("mine", text));
    assert_eq!((reply.status, reply.error()), (Some(404), "no workflow file mine".to_string()));
    assert_eq!(answering.post("/workflow/delete", &delete("default", "")).status, Some(400));
    assert_eq!(answering.post("/workflow/delete", r#"{"name": "mine", "base": null}"#).status, Some(400));
    assert!(answering.connects.lock().unwrap().is_empty(), "a project was reached");
}

#[test]
fn a_workflow_post_needs_the_token_and_a_body_within_bounds() {
    let d = TempDir::new();
    let options = Options { config: ConfigDir::at(&d.path()), ..Options::default() };
    let served = Served::fake_with(&Arc::new(ServeHost::default()), &[], options);
    let body = r#"{"name": "mine", "base": "x"}"#;
    let length = body.len().to_string();
    for target in ["/workflow/check", "/workflow/save", "/workflow/delete"] {
        assert_eq!(
            served.ask_with_body("POST", target, &[("Content-Length", &length)], body).status,
            Some(401),
            "{target}"
        );
        let long = format!(r#"{{"name": "{}"}}"#, "x".repeat(MAX_BODY_BYTES));
        assert_eq!(served.post(target, &long).status, Some(413), "{target}");
    }
    assert!(!std::path::Path::new(&d.join("workflows")).exists());
    assert!(served.connects.lock().unwrap().is_empty(), "a project was reached");
}

// -- Events -------------------------------------------------------------------------------------------------------

/// An event stream as an EventSource reads it, with the token in the URL, its events parsed on a thread as they
/// arrive. It ends when the server stops.
struct EventStream {
    /// The response's status line and headers.
    head: String,
    /// Each event as (kind, payload, the count of quiet polls before it).
    events: mpsc::Receiver<(String, Value, usize)>,
    /// The count of quiet polls so far, sent at each: polls that found nothing to tell, each of which the server tells
    /// by a keep-alive comment.
    quiet_counts: mpsc::Receiver<usize>,
    /// Gets one message when the response has ended.
    ended: mpsc::Receiver<()>,
    /// The connection, which the stream's reader shares, closed when the stream is dropped, as a client that goes.
    conn: TcpStream,
}

impl Drop for EventStream {
    fn drop(&mut self) {
        let _ = self.conn.shutdown(std::net::Shutdown::Both);
    }
}

impl EventStream {
    /// The stream of query, a path with its query, asked with extra_headers, each a line with its line end.
    fn open(served: &Served, query: &str, extra_headers: &str) -> EventStream {
        let mut conn = TcpStream::connect(("127.0.0.1", served.port)).unwrap();
        let target = format!("{query}&token={}", served.token());
        write!(conn, "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{extra_headers}\r\n", served.port).unwrap();
        let mut reader = BufReader::new(conn.try_clone().expect("the connection is shared"));
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).expect("the head"), 0, "the response ended in its head: {head}");
        }
        let (send, events) = mpsc::channel();
        let (send_quiet, quiet_counts) = mpsc::channel();
        let (end, ended) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut kind, mut payload, mut quiet_polls) = (None, None, 0);
            each_chunked_line(reader, |line| {
                if line == ":" {
                    quiet_polls += 1;
                    let _ = send_quiet.send(quiet_polls);
                } else if let Some(k) = line.strip_prefix("event: ") {
                    kind = Some(k.to_string());
                } else if let Some(d) = line.strip_prefix("data: ") {
                    payload = Some(serde_json::from_str::<Value>(d).expect("JSON data"));
                } else if let (true, Some(k), Some(p)) = (line.is_empty(), kind.take(), payload.take()) {
                    let _ = send.send((k, p, quiet_polls));
                }
            });
            let _ = end.send(());
        });
        EventStream { head, events, quiet_counts, ended, conn }
    }

    /// The next event, as (kind, payload); fails the test when none comes within timeout.
    fn next(&self, timeout: Duration) -> (String, Value) {
        let (kind, payload, _) = self.next_counted(timeout);
        (kind, payload)
    }

    /// The next event, as (kind, payload, the count of quiet polls before it); fails the test when none comes within
    /// timeout.
    fn next_counted(&self, timeout: Duration) -> (String, Value, usize) {
        self.events.recv_timeout(timeout).unwrap_or_else(|_| panic!("no event within {timeout:?}"))
    }

    /// The count of quiet polls, once one arrives after this call, the latest the stream's reader has passed on: the
    /// server has then finished that poll and is waiting for the next, unless the reader has fallen a poll interval
    /// behind it, when the count lags. Fails the test when none comes within timeout.
    fn next_quiet_poll(&self, timeout: Duration) -> usize {
        while self.quiet_counts.try_recv().is_ok() {}
        let n = self.quiet_counts.recv_timeout(timeout).unwrap_or_else(|_| panic!("no quiet poll within {timeout:?}"));
        self.quiet_counts.try_iter().last().unwrap_or(n)
    }

    fn kinds(&self, n: usize) -> Vec<String> {
        (0..n).map(|_| self.next(Duration::from_secs(2)).0).collect()
    }
}

/// Call on_line with each line of a chunked body as it arrives, without its line end, until its last chunk or the
/// connection's end.
fn each_chunked_line(mut reader: BufReader<TcpStream>, mut on_line: impl FnMut(&str)) {
    let mut body = Vec::new();
    loop {
        let mut size = String::new();
        if reader.read_line(&mut size).unwrap_or(0) == 0 {
            return;
        }
        let n = usize::from_str_radix(size.trim(), 16).expect("a chunk's size");
        if n == 0 {
            return;
        }
        let mut chunk = vec![0; n + 2];
        if reader.read_exact(&mut chunk).is_err() {
            return;
        }
        assert_eq!(&chunk[n..], b"\r\n");
        body.extend_from_slice(&chunk[..n]);
        while let Some(i) = body.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = body.drain(..=i).collect();
            on_line(&String::from_utf8_lossy(&line[..i]));
        }
    }
}

#[test]
fn the_stream() {
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/spec.md"), "# Spec\n");
    let served = Served::real();
    let stream = EventStream::open(&served, &d.query("/events"), "");
    assert!(stream.head.starts_with("HTTP/1.1 200 OK\r\n"), "{}", stream.head);
    assert!(stream.head.contains("\r\nContent-Type: text/event-stream\r\n"), "{}", stream.head);
    assert!(stream.head.contains("\r\nCache-Control: no-store\r\n"), "{}", stream.head);
    let (kind, record) = stream.next(Duration::from_secs(2));
    assert_eq!((kind.as_str(), record.get("run")), ("record", Some(&Value::from(SERVE_ID))));
    assert_eq!(record.get("record").and_then(|r| r.get("phase")), Some(&Value::from("build")));
    let (kind, files) = stream.next(Duration::from_secs(2));
    assert_eq!(kind, "files");
    let names = |files: &Value| -> Vec<String> {
        files.get("files").and_then(Value::as_array).unwrap().iter().map(|f| f.get("name").unwrap().text()).collect()
    };
    assert_eq!(names(&files), ["spec.md"]);
    let (kind, listed) = stream.next(Duration::from_secs(2));
    assert_eq!((kind.as_str(), listed.to_string()), ("listed", "{}".to_string()));

    // A change is told by the first poll that starts after it, which is counted here in polls, not seconds, as a busy
    // host stretches each poll (one took 1.4 s beside the other tests, so that an event came 2.4 s after its change;
    // GitHub issue #335). Each change is made just after a quiet poll, while the server waits SERVE_POLL. The
    // next poll may still start before the change is done, when this thread is slower than that wait, and find nothing:
    // so one quiet poll before the event is allowed, and a second means a poll that started after the change missed it.
    // A change told one poll late passes here; RunWatch's own tests (serve/runs/tests.rs) catch that. A correct server
    // fails the bound only when this thread, or the stream's reader, falls about a whole interval behind. The timeout
    // only ends a test whose server hangs.
    let timeout = SERVE_POLL * 10;
    let quiet_poll = || stream.next_quiet_poll(timeout);
    // The next event, which must be of expected_kind for run and come at most one quiet poll after the count `before`.
    let soon = |before: usize, expected_kind: &str, run: &str| {
        let (kind, payload, quiet_polls) = stream.next_counted(timeout);
        assert_eq!((kind.as_str(), payload.get("run")), (expected_kind, Some(&Value::from(run))));
        assert!(quiet_polls <= before + 1, "{kind} after {} quiet polls", quiet_polls - before);
        payload
    };
    let before = quiet_poll();
    d.save(SERVE_ID, &[("phase", Value::from("review"))]);
    let record = soon(before, "record", SERVE_ID);
    assert_eq!(record.get("record").and_then(|r| r.get("phase")), Some(&Value::from("review")));

    // A second later, so that the new file sorts after spec.md by its modification time.
    std::thread::sleep(Duration::from_millis(1100));
    let before = quiet_poll();
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/build-1.md"), "built");
    let files = soon(before, "files", SERVE_ID);
    assert_eq!(names(&files), ["spec.md", "build-1.md"]);

    let before = quiet_poll();
    d.save("20261024-130000-a11ce0", &[]);
    soon(before, "record", "20261024-130000-a11ce0");
    assert_eq!(soon(before, "files", "20261024-130000-a11ce0").get("files"), Some(&Value::Array(vec![])));

    let before = quiet_poll();
    std::fs::remove_dir_all(format!("{}/{RUNS_DIR}/{SERVE_ID}", d.root())).unwrap();
    assert_eq!(soon(before, "record", SERVE_ID).get("record"), Some(&Value::Null));
}

#[test]
fn nothing_while_nothing_changes() {
    let served = Served::fake(&host_with_run(), &[]);
    let stream = EventStream::open(&served, &at_proj("/events", &[]), "");
    assert_eq!(stream.kinds(3), ["record", "files", "listed"]);
    assert!(stream.events.recv_timeout(Duration::from_millis(2500)).is_err());
}

#[test]
fn a_state_json_that_is_not_json_is_the_record_of_an_unreadable_run() {
    // Not a problem of the whole project, which would hide every other run (cross-review 194 F1).
    let d = Project::new();
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/state.json"), "{not json");
    let served = Served::real();
    let stream = EventStream::open(&served, &d.query("/events"), "");
    let (kind, payload) = stream.next(Duration::from_secs(2));
    assert_eq!(kind, "record");
    assert_eq!(payload.get("run").unwrap().text(), SERVE_ID);
    let error = payload.get("record").unwrap().get("error").unwrap().text();
    assert!(error.contains(&format!("{SERVE_ID}/state.json is not JSON (")), "{payload:?}");
    let started = Instant::now();
    d.save(SERVE_ID, &[]);
    // The poll that finds the run readable also tells its files, in either order.
    let payload = std::iter::repeat_with(|| stream.next(Duration::from_secs(3)))
        .find_map(|(kind, payload)| (kind == "record").then_some(payload))
        .unwrap();
    assert_eq!(payload.get("record").unwrap().get("error"), Some(&Value::Null), "{payload:?}");
    assert!(started.elapsed() <= Duration::from_secs(2), "{:?}", started.elapsed());
}

#[test]
fn the_stream_ends_when_the_server_stops() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let stream = EventStream::open(&served, &at_proj("/events", &[]), "");
    drop(served);
    assert!(stream.ended.recv_timeout(Duration::from_secs(3)).is_ok());
}

#[test]
fn a_stream_to_an_http_1_0_client_ends_with_its_connection() {
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    let raw = format!(
        "GET {}&token={} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\n\r\n",
        at_proj("/events", &[]),
        served.token(),
        served.port
    );
    let port = served.port;
    let reader = std::thread::spawn(move || exchange(port, raw.as_bytes()));
    std::thread::sleep(Duration::from_millis(300));
    drop(served);
    let reply = reader.join().unwrap();
    assert_eq!(reply.status, Some(200));
    assert_eq!(reply.header("Transfer-Encoding"), None);
    assert_eq!(reply.body, "event: listed\ndata: {}\n\n");
}

#[test]
fn a_client_that_goes_ends_its_stream() {
    // The stream's thread finds the client gone at a write, and polls no more.
    let host = host_with_run();
    let served = Served::fake_polling(&host, &[], Duration::from_millis(20));
    let stream = EventStream::open(&served, &at_proj("/events", &[]), "");
    stream.kinds(2);
    drop(stream);
    // A write or two may still succeed before the server sees the connection reset.
    std::thread::sleep(Duration::from_millis(500));
    let polls = host.state().run_states_inside_calls;
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(host.state().run_states_inside_calls, polls);
}

#[test]
fn the_stream_allows_the_webview_origin() {
    let served = Served::fake(&host_with_run(), &[TAURI_ORIGIN]);
    let stream = EventStream::open(&served, &at_proj("/events", &[]), &format!("Origin: {TAURI_ORIGIN}\r\n"));
    assert!(
        stream.head.contains(&format!("\r\nAccess-Control-Allow-Origin: {TAURI_ORIGIN}\r\nVary: Origin\r\n")),
        "{}",
        stream.head
    );
    assert_eq!(stream.kinds(2), ["record", "files"]);
}

#[test]
fn a_stream_is_refused_as_any_request() {
    let served = Served::fake(&host_with_run(), &[TAURI_ORIGIN]);
    let events = at_proj("/events", &[]);
    assert_eq!(served.ask("GET", &events, &[]).status, Some(401));
    assert_eq!(served.ask("GET", &format!("{events}&token=x"), &[]).status, Some(401));
    let with_token = format!("{events}&token={}", served.token());
    assert_eq!(served.ask("GET", &with_token, &[("Origin", "http://evil.example")]).status, Some(403));
    assert_eq!(served.ask("GET", &with_token, &[("Host", "evil.example")]).status, Some(403));
}

// -- serve_command's in-process cases ----------------------------------------------------------------------------

/// A writer that hands each write to a channel, for a line printed while serve still runs.
struct Lines(mpsc::Sender<Vec<u8>>);

impl Write for Lines {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = self.0.send(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn in_process() {
    let host = Arc::new(ServeHost::default());
    let connect = move |_: &str, _: &Interrupt| Ok(reached(&host, &Arc::default()));
    let (lines, printed) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let serving = std::thread::spawn(move || {
        let mut err = vec![];
        let status = serve(
            RunServer::start(&[], None, Box::new(connect), unchecked(), ConfigDir::at("/nowhere/config")),
            &mut Lines(lines),
            &mut err,
            || stopped.recv().map_err(io::Error::other),
        );
        (status, err)
    });
    let mut line = vec![];
    while !line.contains(&b'\n') {
        line.extend(printed.recv_timeout(Duration::from_secs(10)).expect("serve prints its line"));
    }
    let line = String::from_utf8(line).unwrap();
    assert!(line.ends_with('\n') && line.matches('\n').count() == 1, "{line:?}");
    let first = serde_json::from_str::<Value>(&line).unwrap();
    assert_eq!(first.as_object().unwrap().keys().collect::<Vec<_>>(), ["url", "token"]);
    let port = port_of(&first.get("url").unwrap().text());
    let token = first.get("token").unwrap().text();
    let raw = format!("GET /runs?cwd=x&token={token} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let reply = exchange(port, raw.as_bytes());
    assert_eq!((reply.status, reply.body.as_str()), (Some(200), r#"{"version":1,"runs":[]}"#));
    stop.send(()).unwrap();
    let (status, err) = serving.join().unwrap();
    assert_eq!((status, err), (0, vec![]));
    assert_eq!(status_at(port), None, "the stopped server still answers");
}

/// A writer whose every write fails as a pipe whose reader has gone.
struct BrokenPipe;

impl Write for BrokenPipe {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from_raw_os_error(32))
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::from_raw_os_error(32))
    }
}

#[test]
fn an_unprintable_line_ends_it() {
    let connect = |_: &str, _: &Interrupt| Err(OrchestratorError::new("not asked"));
    let started =
        RunServer::start(&[], None, Box::new(connect), unchecked(), ConfigDir::at("/nowhere/config")).unwrap();
    let port = port_of(started.url());
    let mut err = vec![];
    let status = serve(Ok(started), &mut BrokenPipe, &mut err, || -> io::Result<()> { panic!("serve waited") });
    assert_eq!(status, EXIT_ERROR);
    assert_eq!(String::from_utf8(err).unwrap(), "error: cannot print the server's address: Broken pipe\n");
    assert_eq!(status_at(port), None, "the stopped server still answers");
}

#[test]
fn no_port() {
    let mut err = vec![];
    let unbound = Err(io::Error::from_raw_os_error(98));
    let status = serve(unbound, &mut Vec::new(), &mut err, || -> io::Result<()> { panic!("serve waited") });
    assert_eq!(status, EXIT_ERROR);
    assert_eq!(String::from_utf8(err).unwrap(), "error: cannot serve on 127.0.0.1: Address already in use\n");
}

#[test]
fn a_wait_for_the_signals_that_fails_ends_it() {
    let connect = |_: &str, _: &Interrupt| Err(OrchestratorError::new("not asked"));
    let started =
        RunServer::start(&[], None, Box::new(connect), unchecked(), ConfigDir::at("/nowhere/config")).unwrap();
    let port = port_of(started.url());
    let (mut out, mut err) = (vec![], vec![]);
    let status = serve(Ok(started), &mut out, &mut err, || Err(io::Error::from_raw_os_error(22)));
    assert_eq!(status, EXIT_ERROR);
    assert!(String::from_utf8(out).unwrap().starts_with(r#"{"url":"http://127.0.0.1:"#));
    assert_eq!(String::from_utf8(err).unwrap(), "error: cannot wait for SIGINT and SIGTERM: Invalid argument\n");
    assert_eq!(status_at(port), None, "the stopped server still answers");
}

#[test]
fn a_server_that_stops_accepting_is_started_again_on_the_port() {
    // Not faithful to an accept error: unblock makes the server's recv fail while the RunServer is not stopping, but
    // leaves its accept thread running, which a real accept error ends. That is why dispatch must drop the first server
    // before the new one accepts on the port.
    let served = Served::fake(&Arc::new(ServeHost::default()), &[]);
    // Weak: a strong reference here would keep the first server alive, and its accept thread with it, past the restart.
    let first = Arc::downgrade(&lock(&served.server.listening).clone().expect("it listens"));
    first.upgrade().expect("it is alive").unblock();
    let started = Instant::now();
    while lock(&served.server.listening).as_ref().is_none_or(|http| std::ptr::eq(first.as_ptr(), Arc::as_ptr(http))) {
        assert!(started.elapsed() < Duration::from_secs(5), "no server was started again");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Not at once: a lasting accept error would make each new server stop at once, and the restarts spin.
    assert!(started.elapsed() >= Duration::from_millis(100), "started again after {:?}", started.elapsed());
    assert!(first.upgrade().is_none(), "the first server was not dropped before its successor started");
    assert_eq!(served.get(&at_proj("/runs", &[]), &[]).status, Some(200));
    let port = served.port;
    drop(served);
    assert_eq!(status_at(port), None, "the stopped server still answers");
}

#[test]
fn a_request_names_its_target_flags() {
    assert_eq!(target_args("~/proj"), ["--cwd", "~/proj"]);
    assert_eq!(target_args(""), Vec::<String>::new());
}

/// The project at dir, here.
fn detached_project(dir: &str, stopping: &Interrupt) -> ProjectRuns {
    let console = Arc::new(FakeConsole::default());
    let reached = Reached {
        host: Arc::new(ProcessHost::local(stopping)),
        dir: dir.to_string(),
        apart: false,
        console: console.clone(),
        sweep: sweep_here(console),
    };
    ProjectRuns::new(reached, vec![])
}

/// What resumes holds once n resumes' programs have started, each writing its pid there as it starts: waited for, as a
/// program started a moment ago may not have run yet on a loaded machine. Fails when more than n started, or n did not
/// within 10 seconds.
fn resumes_started(resumes: &str, n: usize) -> String {
    let started = Instant::now();
    loop {
        let pids = std::fs::read_to_string(resumes).unwrap_or_default();
        assert!(pids.lines().count() <= n, "{pids}");
        if pids.lines().count() == n {
            return pids;
        }
        assert!(started.elapsed() < Duration::from_secs(10), "{pids}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A program in dir's bin, as a run's: a shell script that does script, given the run's argv as its arguments.
fn run_program(dir: &str, script: &str) -> String {
    let path = format!("{dir}/bin/octoflow");
    std::fs::create_dir_all(format!("{dir}/bin")).unwrap();
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}

#[test]
fn a_detached_run_that_saves_its_state_is_listed_and_got_its_cwd_and_acp_with_its_output_in_its_log() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    // Saves its state where its --run-id and --cwd say, after it says where it is.
    let script = r#"id=${2#--run-id=}; echo "$@"; mkdir -p "$4/.octoflow-ai/runs/$id" && echo '{}' > "$4/.octoflow-ai/runs/$id/state.json"; exec sleep 5"#;
    let program = run_program(&tmp.path(), script);
    let request = RunRequest::parse(br#"{"task": "a task"}"#).expect("a request");
    let id = "20261120-000000-abcdef";

    let ended = project.start(&request, &program, id, QUICK_WAIT, &stopping).expect("started");

    assert_eq!(ended, Started::Listed);
    let log = std::fs::read_to_string(format!("{}/.octoflow-ai/runs/{id}/run.log", tmp.path())).unwrap();
    assert_eq!(log, format!("run --run-id={id} --cwd {} --acp -- a task\n", tmp.path()));
}

#[test]
fn a_detached_run_that_exits_before_it_saves_its_state_is_reported_with_its_log_s_last_lines() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    let program = run_program(&tmp.path(), "i=0; while [ $i -lt 25 ]; do i=$((i+1)); echo line $i; done; exit 1");
    let request = RunRequest::parse(br#"{"task": "a task"}"#).expect("a request");
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_secs(10) };

    let ended = project.start(&request, &program, "20261120-000000-abcdef", wait, &stopping).expect("started");

    let last: Vec<String> = (6..=25).map(|i| format!("line {i}")).collect();
    assert_eq!(ended, Started::Exited(format!("its log ends:\n{}", last.join("\n"))));
}

/// Save in the project at dir the run run_id, a desktop app's run in build released as interrupted, as change
/// leaves it; gives its run directory.
fn save_app_run(dir: &str, run_id: &str, change: impl FnOnce(&mut RunState)) -> String {
    let mut state = RunState::new(run_id, "a task", dir);
    (state.phase, state.round, state.backend) = ("build".into(), 1, Backend::Acp);
    state.error = Some("interrupted".into());
    change(&mut state);
    std::fs::create_dir_all(state.dir()).unwrap();
    std::fs::write(format!("{}/state.json", state.dir()), state.to_text()).unwrap();
    state.dir()
}

#[test]
fn a_resume_ends_the_run_s_leftover_agents_then_starts_resume_detached_until_it_takes_the_run_up() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    let id = "20261120-000000-abcdef";
    let dir = save_app_run(&tmp.path(), id, |_| {});
    // A builder's agent an orchestrator SIGKILLed left: a group whose leader exited and whose member lives.
    let pid_file = format!("{dir}/member");
    use std::os::unix::process::CommandExt;
    let mut leader = std::process::Command::new("/bin/sh")
        .args(["-c", "sleep 30 & echo $! > \"$1\"", "sh", &pid_file])
        .process_group(0)
        .spawn()
        .expect("sh starts");
    let pgid = i32::try_from(leader.id()).unwrap();
    leader.wait().expect("the leader exited and is reaped");
    let started = Instant::now();
    while !std::fs::read_to_string(&pid_file).is_ok_and(|t| t.ends_with('\n')) {
        assert!(started.elapsed() < Duration::from_secs(5), "the member did not start");
    }
    std::fs::write(format!("{dir}/build.acp.group"), format!(r#"{{"pgid":{pgid},"started":"long ago"}}"#)).unwrap();
    // Says what it got, then takes the run up as resume does, by saving its state.json anew.
    let script = r#"echo "$@"; echo '{}' > "$3/.octoflow-ai/runs/$6/state.json"; exec sleep 5"#;
    let program = run_program(&tmp.path(), script);

    let ended = project.resume(&program, id, QUICK_WAIT, &stopping).expect("resumed");

    assert_eq!(ended, Started::Listed);
    let log = std::fs::read_to_string(format!("{dir}/run.log")).unwrap();
    assert_eq!(log, format!("resume --cwd {} --acp -- {id}\n", tmp.path()));
    let group_gone = || nix::sys::signal::kill(nix::unistd::Pid::from_raw(-pgid), None).is_err();
    while !group_gone() {
        assert!(started.elapsed() < Duration::from_secs(10), "the leftover agent outlived the resume");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn of_two_resumes_of_one_run_at_once_the_second_finds_it_taken_up_by_the_first() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    let id = "20261120-000000-abcdef";
    let dir = save_app_run(&tmp.path(), id, |_| {});
    // What resume saves once it has taken the run up: the run, its error cleared, owned by a live process here, this
    // test's.
    let mut taken: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{dir}/state.json")).unwrap()).unwrap();
    taken["owner"] = object([
        ("host", Value::from(crate::runs::local_host())),
        ("pid", Value::from(i64::from(std::process::id()))),
        ("started_at", Value::from("x")),
    ]);
    taken["error"] = Value::Null;
    let taken_file = format!("{}/taken.json", tmp.path());
    std::fs::write(&taken_file, taken.to_string()).unwrap();
    let script = format!(r#"echo "$@" >> "$3/resumes"; sleep 0.1; cp "{taken_file}" "{dir}/state.json"; exec sleep 5"#);
    let program = run_program(&tmp.path(), &script);
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_secs(5) };

    let mut ended: Vec<_> = std::thread::scope(|s| {
        let both = [(); 2].map(|()| s.spawn(|| project.resume(&program, id, wait, &stopping)));
        both.map(|t| t.join().expect("a resume does not panic")).into()
    });

    ended.sort_by_key(Result::is_err);
    assert_eq!(ended[0], Ok(Started::Listed));
    let Err(RunReadError::Conflict(why)) = &ended[1] else { panic!("not a conflict: {:?}", ended[1]) };
    assert!(why.starts_with(&format!("run {id} looks alive")), "{why}");
    let resumes = std::fs::read_to_string(format!("{}/resumes", tmp.path())).unwrap();
    assert_eq!(resumes.lines().count(), 1, "{resumes}");
}

#[test]
fn a_resume_is_refused_while_one_whose_wait_ended_is_still_starting_and_not_once_that_one_exited() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    let id = "20261120-000000-abcdef";
    save_app_run(&tmp.path(), id, |_| {});
    // Neither takes the run up nor exits until the test lets it, after the wait: a resume the app is answered 202 for.
    let (resumes, go) = (tmp.join("resumes"), tmp.join("go"));
    let script = format!(r#"echo $$ >> "{resumes}"; {}"#, until_told(&go));
    let program = run_program(&tmp.path(), &script);
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_millis(100) };

    let first = project.resume(&program, id, wait, &stopping);
    let second = project.resume(&program, id, wait, &stopping);

    assert_eq!(first, Ok(Started::Unlisted));
    let Err(RunReadError::Conflict(why)) = &second else { panic!("not a conflict: {second:?}") };
    assert!(why.starts_with(&format!("run {id} is still being resumed")), "{why}");
    let pids = resumes_started(&resumes, 1);
    let first_process = crate::host::Detached::of(pids.trim().parse().unwrap());
    std::fs::write(&go, "").unwrap();
    let started = Instant::now();
    while !first_process.exited() {
        assert!(started.elapsed() < Duration::from_secs(10), "the first resume did not exit");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Told to go already, it exits at once; the wait ends as it does, so a long one costs a passing run nothing.
    let third = project.resume(&program, id, StartWait { limit: Duration::from_secs(10), ..wait }, &stopping);
    assert!(matches!(third, Ok(Started::Exited(_))), "{third:?}");
    assert_eq!(std::fs::read_to_string(&resumes).unwrap().lines().count(), 2);
}

#[test]
fn a_resume_finds_a_run_taken_up_by_a_still_starting_resume_just_after_it_read_the_runs_and_is_refused() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let id = "20261120-000000-abcdef";
    // The run's state.json is the ServeHost's; its directory is on disk too, for the resume's log.
    let host = Arc::new(ServeHost::default());
    let console = Arc::new(FakeConsole::default());
    let reached = Reached {
        host: host.clone(),
        dir: tmp.path(),
        apart: false,
        console: console.clone(),
        sweep: sweep_by(host.clone(), console),
    };
    let project = ProjectRuns::new(reached, vec![]);
    let dir = save_app_run(&tmp.path(), id, |_| {});
    let state = format!("{dir}/state.json");
    let interrupted = std::fs::read_to_string(&state).unwrap();
    // What the resume saves once it has taken the run up: owned by a live process here, this test's.
    let mut taken: Value = serde_json::from_str(&interrupted).unwrap();
    taken["owner"] = object([
        ("host", Value::from(crate::runs::local_host())),
        ("pid", Value::from(i64::from(std::process::id()))),
        ("started_at", Value::from("x")),
    ]);
    taken["error"] = Value::Null;
    host.state().files.insert(state.clone(), interrupted);
    let (resumes, go) = (tmp.join("resumes"), tmp.join("go"));
    let script = format!(r#"echo $$ >> "{resumes}"; {}"#, until_told(&go));
    let program = run_program(&tmp.path(), &script);
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_millis(100) };
    let first = project.resume(&program, id, wait, &stopping);
    host.state().after_run_states_inside = Some(Box::new(move |files| {
        files.files.insert(state, taken.to_string());
    }));

    let second = project.resume(&program, id, wait, &stopping);

    std::fs::write(&go, "").unwrap();
    assert_eq!(first, Ok(Started::Unlisted));
    let Err(RunReadError::Conflict(why)) = &second else { panic!("not a conflict: {second:?}") };
    assert!(why.starts_with(&format!("run {id} looks alive")), "{why}");
    resumes_started(&resumes, 1);
}

#[test]
fn a_resume_refuses_a_run_it_would_not_take_up_before_starting_anything() {
    let tmp = TempDir::new();
    let stopping = Interrupt::new();
    let project = detached_project(&tmp.path(), &stopping);
    save_app_run(&tmp.path(), "20261120-000000-aaaaaa", |s| s.backend = Backend::Herdr);
    let finished = save_app_run(&tmp.path(), "20261120-000000-bbbbbb", |s| (s.phase, s.error) = ("done".into(), None));
    for file in [SUMMARY_FILE, METRICS_FILE] {
        std::fs::write(format!("{finished}/{file}"), "{}").unwrap();
    }
    save_app_run(&tmp.path(), "20261120-000000-cccccc", |s| s.closed = Some("no agent left".into()));
    // Never started: a start would fail as Failed.
    let resume = |id: &str| project.resume("/nonexistent/octoflow", id, QUICK_WAIT, &stopping).unwrap_err();

    let refused = ["aaaaaa", "bbbbbb", "cccccc", "dddddd"].map(|key| resume(&format!("20261120-000000-{key}")));

    assert_eq!(
        refused,
        [
            RunReadError::Conflict("run 20261120-000000-aaaaaa runs in herdr; resume it with its command".into()),
            RunReadError::Conflict("run 20261120-000000-bbbbbb is finished; nothing is left to resume".into()),
            RunReadError::Conflict("run 20261120-000000-cccccc was closed; start a new run".into()),
            RunReadError::Missing("no run 20261120-000000-dddddd".into()),
        ]
    );
}

#[test]
fn a_resume_starts_by_the_program_serve_was_given() {
    let tmp = TempDir::new();
    let dir = tmp.path();
    let id = "20261120-000000-abcdef";
    let run_dir = save_app_run(&dir, id, |_| {});
    // Takes the run up as a resume does: owned by a live process here, this test's.
    let mut taken: Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{run_dir}/state.json")).unwrap()).unwrap();
    taken["owner"] = object([
        ("host", Value::from(crate::runs::local_host())),
        ("pid", Value::from(i64::from(std::process::id()))),
        ("started_at", Value::from("x")),
    ]);
    taken["error"] = Value::Null;
    let taken_file = format!("{dir}/taken.json");
    std::fs::write(&taken_file, taken.to_string()).unwrap();
    let script = format!(r#"echo "$0 $@" >> "{dir}/resumes"; cp "{taken_file}" "{run_dir}/state.json"; exec sleep 5"#);
    let program = run_program(&dir, &script);
    let project = dir.clone();
    let connect = move |_: &str, stopping: &Interrupt| {
        let host = Arc::new(ProcessHost::local(stopping));
        let console = Arc::new(FakeConsole::default());
        Ok(Reached { host, dir: project.clone(), apart: false, console: console.clone(), sweep: sweep_here(console) })
    };
    let wait = StartWait { every: Duration::from_millis(10), limit: Duration::from_secs(5) };
    let options = Options { wait, run_program: Some(program.clone()), ..Options::default() };
    let answering = Answering::start(Box::new(connect), Arc::default(), options);

    let reply = answering.post(&format!("/resume?{}", urlencode(&[("cwd", &dir), ("run", id)])), "");

    assert_eq!(reply.status, Some(200), "{}", reply.body);
    let resumes = std::fs::read_to_string(format!("{dir}/resumes")).unwrap();
    assert!(resumes.starts_with(&format!("{program} resume ")), "{resumes}");
}

#[test]
fn post_resume_names_the_run_and_answers_404_for_no_such_run() {
    let tmp = TempDir::new();
    let dir = tmp.path();
    let connect = move |_: &str, stopping: &Interrupt| {
        let host = Arc::new(ProcessHost::local(stopping));
        let console = Arc::new(FakeConsole::default());
        Ok(Reached { host, dir: dir.clone(), apart: false, console: console.clone(), sweep: sweep_here(console) })
    };
    let answering = Answering::start(Box::new(connect), Arc::default(), Options::default());

    let unnamed = answering.post(&format!("/resume?{}", urlencode(&[("cwd", &tmp.path())])), "");
    let missing = answering.post(&format!("/resume?{}", urlencode(&[("cwd", &tmp.path()), ("run", "nope")])), "");

    assert_eq!((unnamed.status, unnamed.json()), (Some(400), json!({"error": "missing parameter run"})));
    assert_eq!((missing.status, missing.json()), (Some(404), json!({"error": "no run nope"})));
}

/// A journal of a role whose second session (seq 4) is current: an update, a permission and a wait on the human.
const JOURNAL: &str = r#"{"journal": 1}
{"seq": 1, "kind": "session", "session": "s-1", "harness": "agy", "resumed": false}
{"seq": 2, "kind": "prompt", "text": "build it", "from": "orchestrator"}
{"seq": 3, "kind": "exited", "error": "not logged in"}
{"seq": 4, "kind": "session", "session": "s-2", "harness": "agy", "resumed": false}
{"seq": 5, "kind": "update", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}}}
{"seq": 6, "kind": "permission", "request": 1, "toolCall": {"title": "rm"}, "options": []}
{"seq": 7, "kind": "waiting", "why": "interview"}
"#;

#[test]
fn an_acp_agent_s_events_are_its_current_session_after_the_seq_asked_for() {
    let host = host_with_run();
    host.state().files.insert(format!("{}/build.events.jsonl", run_dir()), JOURNAL.to_string());
    let answering = Answering::fake(&host);
    let events = |after: &[(&str, &str)]| {
        let mut params = vec![("run", SERVE_ID), ("role", "build")];
        params.extend_from_slice(after);
        answering.get(&at_proj("/agent/events", &params))
    };

    let all = events(&[]).json();
    let later = events(&[("after", "5")]).json();

    let seqs = |doc: &Value| -> Vec<u64> {
        doc["events"].as_array().unwrap().iter().map(|e| e["seq"].as_u64().unwrap()).collect()
    };
    assert_eq!((&all["run"], &all["role"], &all["session_start"]), (&json!(SERVE_ID), &json!("build"), &json!(4)));
    assert_eq!(seqs(&all), vec![4, 5, 6, 7]);
    assert_eq!(seqs(&later), vec![6, 7]);
    assert_eq!(all["answerable"], false, "no socket is recorded");
    host.state().files.insert(format!("{}/socket", run_dir()), "/tmp/x.sock\n".to_string());
    assert_eq!(events(&[]).json()["answerable"], true);
    assert_eq!(events(&[("after", "x")]).status, Some(400));
}

#[test]
fn an_agent_without_a_journal_is_404_and_a_journal_of_another_version_409() {
    let host = host_with_run();
    host.state().files.insert(format!("{}/review.events.jsonl", run_dir()), "{\"journal\": 2}\n".to_string());
    let answering = Answering::fake(&host);
    let events = |role: &str| answering.get(&at_proj("/agent/events", &[("run", SERVE_ID), ("role", role)]));

    let (none, other) = (events("build"), events("review"));

    assert_eq!((none.status, other.status), (Some(404), Some(409)));
    assert!(other.error().contains("another version of octoflow"), "{}", other.error());
}

/// Listen on a socket in /tmp, recorded in dir as a run's orchestrator records its own, and answer each connection's
/// hello, then its one command with replies' answer to it: what a run over ACP does for serve. Returns the commands
/// it was sent, each recorded there before its reply is written, so a caller that has the reply finds the command.
/// The socket is in /tmp, not dir, whose path may be too long for a socket address (as on Jenkins); it is left there
/// for the system's cleaning of /tmp.
fn run_socket(dir: &str, replies: fn(&Value) -> Value) -> Arc<Mutex<Vec<Value>>> {
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let path = format!("/tmp/octoflow-serve-test-{}-{nanos}.sock", std::process::id());
    let listener = UnixListener::bind(&path).expect("the socket binds");
    std::fs::write(format!("{dir}/{}", acp::SOCKET_RECORD), format!("{path}\n")).unwrap();
    let sent = Arc::new(Mutex::new(vec![]));
    let seen = Arc::clone(&sent);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut out) = stream else { return };
            let mut lines = BufReader::new(out.try_clone().unwrap()).lines();
            let _hello = lines.next();
            writeln!(out, "{}", json!({"hello": {"protocol": acp::PROTOCOL, "engine": "0", "run": "r"}})).unwrap();
            let Some(Ok(line)) = lines.next() else { continue };
            let command: Value = serde_json::from_str(&line).unwrap();
            let reply = replies(&command);
            seen.lock().unwrap().push(command);
            writeln!(out, "{reply}").unwrap();
        }
    });
    sent
}

#[test]
fn an_answer_and_a_message_go_to_the_run_s_socket_and_its_refusals_come_back_by_code() {
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    let sent = run_socket(&d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}")), |command| match &command["answer"]["option"] {
        Value::String(o) if o == "allow" => json!({"ok": {}}),
        Value::String(_) => json!({"error": {"code": "already_answered", "message": "request 1 was answered allow"}}),
        _ => json!({"error": {"code": "not_waiting", "message": "the build agent is not waiting"}}),
    });
    let answering = Answering::real();
    let to_agent = |endpoint: &str, body: &str| {
        let target = format!("{endpoint}?{}", urlencode(&[("cwd", &d.root()), ("run", SERVE_ID), ("role", "build")]));
        answering.post(&target, body)
    };

    let answered = to_agent("/agent/answer", r#"{"request": 1, "option": "allow"}"#);
    let late = to_agent("/agent/answer", r#"{"request": 1, "option": "deny"}"#);
    let early = to_agent("/agent/message", r#"{"text": "use 10"}"#);
    let shapeless = to_agent("/agent/message", r#"{"text": " "}"#);

    assert_eq!(answered.status, Some(200), "{answered:?}");
    assert_eq!((late.status, late.json()["code"].clone()), (Some(409), json!("already_answered")));
    assert_eq!((early.status, early.json()["code"].clone()), (Some(409), json!("not_waiting")));
    assert_eq!(shapeless.status, Some(400));
    assert_eq!(
        *sent.lock().unwrap(),
        [
            json!({"answer": {"role": "build", "request": 1, "option": "allow"}}),
            json!({"answer": {"role": "build", "request": 1, "option": "deny"}}),
            json!({"message": {"role": "build", "text": "use 10"}}),
        ]
    );
}

/// A journal of a build agent that asks for the permission numbered 1, to run a tool titled rm.
const ASKING: &str = r#"{"journal": 1}
{"seq": 1, "kind": "session", "session": "s-1", "harness": "claude", "resumed": false}
{"seq": 2, "kind": "permission", "request": 1, "toolCall": {"title": "rm"}, "options": [{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]}
"#;

#[test]
fn a_running_acp_run_s_record_asks_what_its_agents_ask_until_it_is_answered() {
    use std::collections::BTreeMap;
    let d = Project::new();
    let agents = json!({"build": {"name": "build-5e7e00", "pane": "", "kind": "claude"}});
    let finished = "20261024-110000-f1f1f1";
    let herdr = "20261024-100000-0e0e0e";
    d.save(SERVE_ID, &[("backend", json!("acp")), ("agents", agents.clone())]);
    d.save(finished, &[("backend", json!("acp")), ("agents", agents.clone()), ("phase", json!("done"))]);
    d.save(herdr, &[("agents", agents)]);
    for run in [SERVE_ID, finished, herdr] {
        d.write(&format!("{RUNS_DIR}/{run}/build.events.jsonl"), ASKING);
    }
    let sent = run_socket(&d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}")), |_| json!({"ok": {}}));
    let answering = Answering::real();
    let asks = || -> BTreeMap<String, Value> {
        let runs = answering.get(&d.query("/runs")).json()["runs"].as_array().unwrap().clone();
        runs.iter().map(|r| (r["id"].as_str().unwrap().to_string(), r["asks"].clone())).collect()
    };

    let before = asks();
    let target = format!("/agent/answer?{}", urlencode(&[("cwd", &d.root()), ("run", SERVE_ID), ("role", "build")]));
    assert_eq!(answering.post(&target, r#"{"request": 1, "option": "allow"}"#).status, Some(200));
    // The run's orchestrator journals the answer it passed on to its agent; the fake socket stands in for no more than
    // passing it on.
    let answered = r#"{"seq": 3, "kind": "answered", "request": 1, "option": "allow", "by": "human"}"#;
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/build.events.jsonl"), &format!("{ASKING}{answered}\n"));
    let after = asks();

    let options = json!([{"optionId": "allow", "name": "Allow", "kind": "allow_once"}]);
    let permissions = json!([{"request": 1, "title": "rm", "options": options}]);
    let asked =
        json!([{"role": "build", "permissions": permissions, "waiting": null, "message": null, "message_cut": false}]);
    assert_eq!(before[SERVE_ID], asked);
    assert_eq!((&before[finished], &before[herdr]), (&json!([]), &json!([])));
    assert_eq!(after[SERVE_ID], json!([]));
    assert_eq!(sent.lock().unwrap().len(), 1);
}

#[test]
fn a_message_to_a_run_that_is_not_running_is_409() {
    let d = Project::new();
    d.save(SERVE_ID, &[]);
    let answering = Answering::real();
    let target = format!("/agent/message?{}", urlencode(&[("cwd", &d.root()), ("run", SERVE_ID), ("role", "build")]));

    let reply = answering.post(&target, r#"{"text": "use 10"}"#);

    assert_eq!(reply.status, Some(409), "{reply:?}");
    assert!(reply.error().starts_with("the run is not running"), "{}", reply.error());
}

// /changes and /changes/file, on real repositories.

const CHANGES_RUN: &str = "20261216-120000-c4a9e1";
const CHANGES_BRANCH: &str = "orchestrator/changes-c4a9e1";

/// The lines of the base's lib.py, enough for git to pair it with a copy one line longer as a rename.
fn lib_lines() -> String {
    (0..20).map(|i| format!("line {i}\n")).collect()
}

/// A repository whose base holds app.py, lib.py, gone.py and a .gitignore of `*.log`; a run CHANGES_RUN of it in a
/// worktree (the second value) on CHANGES_BRANCH from the base, saved as set leaves it; and endpoints over it.
fn changes_run(set: impl FnOnce(&mut RunState, &str)) -> (Repo, String, Answering) {
    let repo = Repo::new(&[
        ("app.py", "one\n"),
        ("lib.py", &lib_lines()),
        ("gone.py", "x\ny\n"),
        (".gitignore", "*.log\n"),
        (".octoflow-ai/.gitignore", "*\n"),
    ]);
    let wt = format!("{}/{WORKTREES_DIR}/c4a9e1", repo.path);
    repo.host.add_worktree(&repo.path, &wt, repo.base()).unwrap();
    repo.host.git(&wt, &["switch", "--quiet", "-c", CHANGES_BRANCH]).unwrap();
    let mut state = RunState::new(CHANGES_RUN, "a task", &repo.path);
    (state.phase, state.round) = ("build".into(), 1);
    (state.worktree, state.branch, state.base) = (Some(wt.clone()), Some(CHANGES_BRANCH.into()), repo.base.clone());
    set(&mut state, &wt);
    repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
    let answering = answering_in(&repo);
    (repo, wt, answering)
}

/// The answer to /changes, or with a path to /changes/file, for CHANGES_RUN of repo, source run unless params give
/// one.
fn changes_reply(answering: &Answering, repo: &Repo, path: Option<&str>, params: &[(&str, &str)]) -> Reply {
    let mut all = vec![("cwd", repo.path.as_str()), ("run", CHANGES_RUN)];
    if !params.iter().any(|(name, _)| *name == "source") {
        all.push(("source", "run"));
    }
    all.extend_from_slice(params);
    let endpoint = match path {
        Some(path) => {
            all.push(("path", path));
            "/changes/file"
        }
        None => "/changes",
    };
    answering.get(&format!("{endpoint}?{}", urlencode(&all)))
}

/// A 200 /changes answer's JSON, its files sorted by path.
fn changes_json(reply: &Reply) -> Value {
    assert_eq!(reply.status, Some(200), "{reply:?}");
    let mut body = reply.json();
    if let Some(Value::Array(files)) = body.get_mut("files") {
        files.sort_by_key(|f| f["path"].text());
    }
    body
}

/// In the worktree at wt: app.py modified, gone.py deleted, lib.py renamed to `sub dir/lib.py` with a line added, an
/// untracked new.py and an ignored debug.log.
fn change_four_files(wt: &str) {
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    std::fs::remove_file(format!("{wt}/gone.py")).unwrap();
    std::fs::remove_file(format!("{wt}/lib.py")).unwrap();
    std::fs::create_dir_all(format!("{wt}/sub dir")).unwrap();
    crate::host::tests::put(&format!("{wt}/sub dir/lib.py"), &format!("{}added\n", lib_lines()));
    crate::host::tests::put(&format!("{wt}/new.py"), "a\nb\nc\n");
    crate::host::tests::put(&format!("{wt}/debug.log"), "noise\n");
}

#[test]
fn changes_list_a_worktree_run_s_modified_added_deleted_and_renamed_files_and_diff_one() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    change_four_files(&wt);

    let listed = changes_json(&changes_reply(&answering, &repo, None, &[]));

    let file = |path: &str, status: &str, added: u64, removed: u64| json!({"path": path, "status": status, "added": added, "removed": removed, "binary": false});
    let mut renamed = file("sub dir/lib.py", "renamed", 1, 0);
    renamed["old_path"] = json!("lib.py");
    let files =
        [file("app.py", "modified", 1, 1), file("gone.py", "deleted", 0, 2), file("new.py", "added", 3, 0), renamed];
    assert_eq!(listed, json!({"source": "worktree", "files": files, "rounds": []}));
    let diff = changes_reply(&answering, &repo, Some("app.py"), &[]);
    assert_eq!(diff.status, Some(200), "{diff:?}");
    let diff = diff.json();
    assert_eq!(
        (diff["run"].text(), diff["path"].text(), &diff["cut"]),
        (CHANGES_RUN.into(), "app.py".into(), &json!(false))
    );
    let text = diff["text"].text();
    assert!(text.contains("--- a/app.py\n+++ b/app.py\n") && text.ends_with("-one\n+two\n"), "{text}");
    let renamed = changes_reply(&answering, &repo, Some("sub dir/lib.py"), &[]).json()["text"].text();
    assert!(renamed.contains("rename from lib.py\nrename to sub dir/lib.py\n"), "{renamed}");
}

#[test]
fn changes_leave_an_ignored_file_out() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/debug.log"), "noise\n");
    crate::host::tests::put(&format!("{wt}/kept.py"), "kept\n");

    let listed = changes_json(&changes_reply(&answering, &repo, None, &[]));

    let paths: Vec<String> = listed["files"].as_array().unwrap().iter().map(|f| f["path"].text()).collect();
    assert_eq!(paths, ["kept.py"]);
    assert_eq!(changes_reply(&answering, &repo, Some("debug.log"), &[]).status, Some(403));
}

#[test]
fn changes_mark_a_binary_file_binary_with_no_counts() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    std::fs::write(format!("{wt}/logo.png"), b"\x00\x01\x02\xff").unwrap();

    let listed = changes_json(&changes_reply(&answering, &repo, None, &[]));

    assert_eq!(listed["files"], json!([{"path": "logo.png", "status": "added", "binary": true}]));
    let text = changes_reply(&answering, &repo, Some("logo.png"), &[]).json()["text"].text();
    assert!(text.contains("Binary files /dev/null and b/logo.png differ"), "{text}");
}

#[test]
fn changes_of_a_closed_run_whose_worktree_went_are_its_branch_s_since_base() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    repo.host.git(&wt, &["commit", "--quiet", "-am", "the run's"]).unwrap();
    repo.host.remove_worktree(&repo.path, &wt, true).unwrap();
    // main moves on after the run's base, which base...branch leaves out.
    repo.commit(&[("other.py", "main's\n")], "main's");

    let listed = changes_json(&changes_reply(&answering, &repo, None, &[]));

    assert_eq!(
        listed,
        json!({"source": "branch", "files": [{"path": "app.py", "status": "modified", "added": 1, "removed": 1, "binary": false}], "rounds": []})
    );
    let text = changes_reply(&answering, &repo, Some("app.py"), &[]).json()["text"].text();
    assert!(text.ends_with("-one\n+two\n"), "{text}");
}

#[test]
fn changes_of_a_run_whose_worktree_and_branch_went_are_gone() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    repo.host.remove_worktree(&repo.path, &wt, true).unwrap();
    repo.git(&["branch", "--quiet", "-D", CHANGES_BRANCH]);

    assert_eq!(changes_json(&changes_reply(&answering, &repo, None, &[])), json!({"gone": true, "rounds": []}));
    assert_eq!(changes_reply(&answering, &repo, Some("app.py"), &[]).status, Some(403));
}

#[test]
fn changes_of_a_run_with_no_base_are_none() {
    let (repo, wt, answering) = changes_run(|state, _| state.base = None);
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");

    assert_eq!(
        changes_json(&changes_reply(&answering, &repo, None, &[])),
        json!({"source": "none", "files": [], "rounds": []})
    );
    assert_eq!(changes_reply(&answering, &repo, Some("app.py"), &[]).status, Some(403));
}

#[test]
fn a_change_s_file_is_refused_unless_changes_lists_it_and_a_source_must_be_one() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");

    for path in ["lib.py", "../app.py", "/etc/passwd", ":(top)app.py", ""] {
        let reply = changes_reply(&answering, &repo, Some(path), &[]);
        assert_eq!(reply.status, Some(403), "{path}: {reply:?}");
        assert!(reply.error().contains("is not a file run"), "{}", reply.error());
    }
    for path in [None, Some("app.py")] {
        for source in ["all", "round:0", "round:x"] {
            assert_eq!(changes_reply(&answering, &repo, path, &[("source", source)]).status, Some(400), "{source}");
        }
    }
    let unknown = answering.get(&format!(
        "/changes?{}",
        urlencode(&[("cwd", &repo.path), ("run", "20990101-000000-000000"), ("source", "run")])
    ));
    assert_eq!(unknown.status, Some(404), "{unknown:?}");
}

/// Save the worktree wt of changes_run's run as round k's snapshot, as Workflow::save_round does: on round k−1's,
/// or the base for round 1.
fn save_round(repo: &Repo, wt: &str, k: u32) {
    let state = RunState::new(CHANGES_RUN, "a task", &repo.path);
    let parent = if k == 1 { repo.base().to_string() } else { state.round_ref(k - 1) };
    repo.host.store_snapshot(wt, &parent, &state.round_ref(k), &format!("round {k}")).unwrap();
}

#[test]
fn a_round_s_change_is_its_snapshot_against_the_round_before_s_and_changes_list_the_rounds_saved() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    save_round(&repo, &wt, 1);
    crate::host::tests::put(&format!("{wt}/app.py"), "three\n");
    crate::host::tests::put(&format!("{wt}/new.py"), "new\n");
    save_round(&repo, &wt, 2);
    // After round 2, the work dir moves on, which neither round holds.
    crate::host::tests::put(&format!("{wt}/later.py"), "later\n");
    fn round(k: &str) -> [(&str, &str); 1] {
        [("source", k)]
    }

    let file = |path: &str, status: &str, added: u64, removed: u64| json!({"path": path, "status": status, "added": added, "removed": removed, "binary": false});
    assert_eq!(
        changes_json(&changes_reply(&answering, &repo, None, &round("round:1"))),
        json!({"source": "round", "files": [file("app.py", "modified", 1, 1)], "rounds": [1, 2]})
    );
    assert_eq!(
        changes_json(&changes_reply(&answering, &repo, None, &round("round:2"))),
        json!({"source": "round", "files": [file("app.py", "modified", 1, 1), file("new.py", "added", 1, 0)], "rounds": [1, 2]})
    );
    let whole = changes_json(&changes_reply(&answering, &repo, None, &[]));
    assert_eq!((whole["source"].text(), &whole["rounds"]), ("worktree".into(), &json!([1, 2])));

    let text = |path, k| changes_reply(&answering, &repo, Some(path), &round(k)).json()["text"].text();
    assert!(text("app.py", "round:1").ends_with("-one\n+two\n"), "{}", text("app.py", "round:1"));
    assert!(text("app.py", "round:2").ends_with("-two\n+three\n"), "{}", text("app.py", "round:2"));
    // Each source diffs only what its own list showed.
    assert_eq!(changes_reply(&answering, &repo, Some("new.py"), &round("round:1")).status, Some(403));
    assert_eq!(changes_reply(&answering, &repo, Some("later.py"), &round("round:2")).status, Some(403));
    assert!(text("app.py", "run").ends_with("-one\n+three\n"), "{}", text("app.py", "run"));
}

#[test]
fn a_round_with_no_snapshot_is_refused_naming_it() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    save_round(&repo, &wt, 1);

    for path in [None, Some("app.py")] {
        let reply = changes_reply(&answering, &repo, path, &[("source", "round:3")]);
        assert_eq!(reply.status, Some(404), "{reply:?}");
        assert_eq!(reply.error(), format!("run {CHANGES_RUN} has no round 3 saved"));
    }
}

#[test]
fn a_diff_over_the_limit_is_cut_at_a_line_end_and_says_so() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    let line = "x".repeat(99);
    let lines: String = (0..changes::DIFF_MAX_BYTES / 100 + 100).map(|_| format!("{line}\n")).collect();
    crate::host::tests::put(&format!("{wt}/big.txt"), &lines);

    let diff = changes_reply(&answering, &repo, Some("big.txt"), &[]).json();

    assert_eq!(diff["cut"], json!(true));
    let text = diff["text"].text();
    assert!(text.len() <= changes::DIFF_MAX_BYTES && text.len() > changes::DIFF_MAX_BYTES - 101, "{}", text.len());
    assert!(text.ends_with(&format!("+{line}\n")), "{:?}", &text[text.len() - 20..]);
}

#[test]
fn changes_leave_the_work_dir_s_index_head_refs_and_status_as_they_were() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    change_four_files(&wt);
    crate::host::tests::put(&format!("{wt}/staged.py"), "staged\n");
    repo.host.git(&wt, &["add", "staged.py", "app.py"]).unwrap();
    // git status may rewrite the index as it refreshes it, so it is asked before the index is read.
    let porcelain = || repo.host.git(&wt, &["status", "--porcelain", "--untracked-files=all"]).unwrap();
    let porcelain_before = porcelain();
    let index = repo.host.git(&wt, &["rev-parse", "--path-format=absolute", "--git-path", "index"]).unwrap();
    let index = index.trim().to_string();
    let held = || {
        let refs = repo.git(&["for-each-ref", "--format=%(refname) %(objectname)"]);
        let head = repo.host.git(&wt, &["symbolic-ref", "HEAD"]).unwrap()
            + &repo.host.git(&wt, &["rev-parse", "HEAD"]).unwrap();
        (std::fs::read(&index).unwrap(), head, refs)
    };
    let before = held();

    for path in [None, Some("app.py"), Some("staged.py"), Some("new.py")] {
        assert_eq!(changes_reply(&answering, &repo, path, &[]).status, Some(200), "{path:?}");
    }

    assert!(held() == before, "the index, HEAD or a ref changed");
    assert_eq!(porcelain(), porcelain_before);
    assert!(porcelain_before.contains("A  staged.py") && porcelain_before.contains("?? new.py"), "{porcelain_before}");
}

#[test]
fn a_worktree_directory_left_without_its_git_file_is_no_work_dir_and_the_branch_is_shown() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    repo.host.git(&wt, &["commit", "--quiet", "-am", "the run's"]).unwrap();
    // A removal that failed partway: the directory and a file stay, its .git file and git's record of it go.
    crate::host::tests::put(&format!("{wt}/left.py"), "left\n");
    std::fs::remove_file(format!("{wt}/.git")).unwrap();
    repo.git(&["worktree", "prune"]);
    // The project's own checkout has a change of its own, which is not the run's.
    repo.put("lib.py", "the user's\n");

    let listed = changes_json(&changes_reply(&answering, &repo, None, &[]));

    assert_eq!(
        listed,
        json!({"source": "branch", "files": [{"path": "app.py", "status": "modified", "added": 1, "removed": 1, "binary": false}], "rounds": []})
    );
}

#[test]
fn a_change_s_file_is_diffed_as_the_last_list_showed_it_until_the_list_is_read_again() {
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    assert_eq!(changes_reply(&answering, &repo, None, &[]).status, Some(200));
    // The Builder writes on after the list was read.
    crate::host::tests::put(&format!("{wt}/app.py"), "three\n");
    crate::host::tests::put(&format!("{wt}/new.py"), "new\n");

    let text = |path| changes_reply(&answering, &repo, Some(path), &[]).json()["text"].text();
    assert!(text("app.py").ends_with("-one\n+two\n"), "{}", text("app.py"));
    assert_eq!(changes_reply(&answering, &repo, Some("new.py"), &[]).status, Some(403));

    assert_eq!(changes_reply(&answering, &repo, None, &[]).status, Some(200));
    assert!(text("app.py").ends_with("-one\n+three\n"), "{}", text("app.py"));
    assert!(text("new.py").ends_with("+new\n"), "{}", text("new.py"));
}

#[test]
fn a_base_that_is_no_commit_id_is_never_given_to_git() {
    let out = TempDir::new();
    let target = out.join("written");
    let base = format!("--output={target}");
    let (repo, wt, answering) = changes_run(|state, _| state.base = Some(base.clone()));
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");

    for path in [None, Some("app.py")] {
        let reply = changes_reply(&answering, &repo, path, &[]);
        assert_eq!(reply.status, Some(502), "{reply:?}");
        assert!(reply.error().contains("base: \"--output="), "{}", reply.error());
        assert!(reply.error().contains("is not a full commit id"), "{}", reply.error());
    }
    assert!(!std::path::Path::new(&target).exists());
}

/// Rewrites CHANGES_RUN's saved state in repo as set changes it.
fn resave_changes_run(repo: &Repo, set: impl FnOnce(&mut RunState)) {
    let path = format!("{}/state.json", RunState::new(CHANGES_RUN, "a task", &repo.path).dir());
    let mut state = RunState::from_text(&std::fs::read_to_string(&path).unwrap()).unwrap();
    set(&mut state);
    repo.host.write(&path, &state.to_text(), false).unwrap();
}

/// changes_run's run, its base branch main, after main gained other.py at the commit returned and publish merged that
/// commit into the run's branch, saving it as the run's merged base; app.py is the run's own change.
fn changes_run_after_publish_merged_main() -> (Repo, String, Answering, String) {
    let (repo, wt, answering) = changes_run(|state, _| state.base_branch = Some("main".into()));
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    repo.host.git(&wt, &["commit", "--quiet", "-am", "the run's"]).unwrap();
    let newer = repo.commit(&[("other.py", "main's\n")], "main's");
    repo.host.git(&wt, &["merge", "--quiet", "--no-edit", &newer]).unwrap();
    resave_changes_run(&repo, |state| state.merged_base = Some(newer.clone()));
    (repo, wt, answering, newer)
}

/// The paths a 200 /changes answer lists, and its source.
fn listed_paths(reply: &Reply) -> (String, Vec<String>) {
    let body = changes_json(reply);
    let paths = body["files"].as_array().unwrap().iter().map(|f| f["path"].text()).collect();
    (body["source"].text(), paths)
}

#[test]
fn a_newer_base_publish_merged_in_is_not_listed_as_the_run_s_change_from_the_work_dir_or_the_branch() {
    let (repo, wt, answering, _) = changes_run_after_publish_merged_main();

    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("worktree".into(), vec!["app.py".into()]));
    repo.host.remove_worktree(&repo.path, &wt, true).unwrap();
    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("branch".into(), vec!["app.py".into()]));
    let text = changes_reply(&answering, &repo, Some("app.py"), &[]).json()["text"].text();
    assert!(text.ends_with("-one\n+two\n"), "{text}");
}

#[test]
fn a_run_saved_without_a_merged_base_is_read_against_base() {
    // As a run saved before the field, or one whose publish merged nothing in: the merge is there, the field is not.
    let (repo, _wt, answering, _) = changes_run_after_publish_merged_main();
    resave_changes_run(&repo, |state| state.merged_base = None);

    let (source, paths) = listed_paths(&changes_reply(&answering, &repo, None, &[]));

    assert_eq!((source.as_str(), paths), ("worktree", vec!["app.py".to_string(), "other.py".to_string()]));
}

#[test]
fn a_conflict_round_s_merge_in_progress_lists_only_the_run_s_files() {
    // A watch conflict round: main moved on to U, which also changes app.py; base is set to U, which descends from the
    // merged base, and the merge of U stands in the work dir with app.py in conflict.
    let (repo, wt, answering, _) = changes_run_after_publish_merged_main();
    let upstream = repo.commit(&[("app.py", "main's two\n"), ("third.py", "main's\n")], "main's again");
    resave_changes_run(&repo, |state| state.base = Some(upstream.clone()));
    assert!(repo.host.git(&wt, &["merge", "--quiet", "--no-edit", &upstream]).is_err());

    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("worktree".into(), vec!["app.py".into()]));
}

#[test]
fn a_finished_in_place_run_lists_only_the_checkout_s_own_changes_not_the_base_publish_merged() {
    // An in-place run: publish merged U1, a commit of origin's main that local main never got, into the run's branch,
    // then checked main out again at the old base; the human has edited lib.py there.
    let (repo, wt, answering) = changes_run(|state, _| {
        state.worktree = None;
        state.base_branch = Some("main".into());
    });
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    repo.host.git(&wt, &["commit", "--quiet", "-am", "the run's"]).unwrap();
    repo.host.git(&wt, &["switch", "--quiet", "-c", "upstream", repo.base()]).unwrap();
    crate::host::tests::put(&format!("{wt}/other.py"), "main's\n");
    repo.host.git(&wt, &["add", "other.py"]).unwrap();
    repo.host.git(&wt, &["commit", "--quiet", "-m", "main's"]).unwrap();
    let upstream = repo.host.git_head(&wt).unwrap().unwrap();
    repo.host.git(&wt, &["switch", "--quiet", CHANGES_BRANCH]).unwrap();
    repo.host.git(&wt, &["merge", "--quiet", "--no-edit", &upstream]).unwrap();
    repo.host.remove_worktree(&repo.path, &wt, true).unwrap();
    resave_changes_run(&repo, |state| state.merged_base = Some(upstream.clone()));
    repo.put("lib.py", "the human's\n");

    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("worktree".into(), vec!["lib.py".into()]));
}

#[test]
fn a_conflict_round_whose_merge_was_aborted_lists_only_the_run_s_files() {
    // base moved on to U2 for a conflict round, whose merge the role then aborted: the work dir holds the run's tip.
    let (repo, _wt, answering, _) = changes_run_after_publish_merged_main();
    let upstream = repo.commit(&[("third.py", "main's\n")], "main's again");
    resave_changes_run(&repo, |state| state.base = Some(upstream.clone()));

    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("worktree".into(), vec!["app.py".into()]));
}

#[test]
fn a_run_whose_pull_request_merged_and_was_fetched_still_lists_its_own_files() {
    for how in ["--no-ff", "--ff-only"] {
        let (repo, wt, answering, _) = changes_run_after_publish_merged_main();
        // The pull request merges into main, and a fetch since moves origin's ref to it.
        repo.git(&["merge", "--quiet", how, "--no-edit", CHANGES_BRANCH]);
        let merged = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        repo.git(&["update-ref", "refs/remotes/origin/main", &merged]);

        let listed = listed_paths(&changes_reply(&answering, &repo, None, &[]));
        assert_eq!(listed, ("worktree".into(), vec!["app.py".into()]), "{how}");
        repo.host.remove_worktree(&repo.path, &wt, true).unwrap();
        let listed = listed_paths(&changes_reply(&answering, &repo, None, &[]));
        assert_eq!(listed, ("branch".into(), vec!["app.py".into()]), "{how}");
    }
}

#[test]
fn a_merged_base_that_is_no_commit_id_is_never_given_to_git() {
    let (repo, _wt, answering) = changes_run(|_, _| {});
    let target = format!("{}/written", repo.path);
    resave_changes_run(&repo, |state| state.merged_base = Some(format!("--output={target}")));

    let reply = changes_reply(&answering, &repo, None, &[]);
    assert_eq!(reply.status, Some(502), "{reply:?}");
    assert!(reply.error().contains("merged_base: \"--output="), "{}", reply.error());
    assert!(!std::path::Path::new(&target).exists());
}

#[test]
fn a_kept_branch_rewritten_off_its_base_lists_its_own_files_from_where_it_forks() {
    // base is a commit of the branch's own, other.py; the user then rewrote the branch without it, so base is no
    // longer an ancestor of the tip. No origin: the base branch has no ref of origin's to compare with.
    let (repo, wt, answering) = changes_run(|_, _| {});
    crate::host::tests::put(&format!("{wt}/other.py"), "base's\n");
    repo.host.git(&wt, &["add", "other.py"]).unwrap();
    repo.host.git(&wt, &["commit", "--quiet", "-m", "base"]).unwrap();
    let base = repo.host.git_head(&wt).unwrap().unwrap();
    let mut state = RunState::new(CHANGES_RUN, "a task", &repo.path);
    (state.phase, state.round) = ("build".into(), 1);
    (state.worktree, state.branch, state.base) = (Some(wt.clone()), Some(CHANGES_BRANCH.into()), Some(base.clone()));
    repo.host.write(&format!("{}/state.json", state.dir()), &state.to_text(), false).unwrap();
    crate::host::tests::put(&format!("{wt}/app.py"), "two\n");
    repo.host.git(&wt, &["commit", "--quiet", "-am", "the run's"]).unwrap();
    repo.host.git(&wt, &["rebase", "--quiet", "--onto", repo.base(), &base]).unwrap();
    repo.host.remove_worktree(&repo.path, &wt, true).unwrap();

    assert_eq!(listed_paths(&changes_reply(&answering, &repo, None, &[])), ("branch".into(), vec!["app.py".into()]));
}

const MERGED_ID: &str = "20261024-130000-5e7e01";
const NO_PR_ID: &str = "20261024-140000-5e7e02";
const DRAFT_URL: &str = "https://github.com/o/r/pull/7";
const MERGED_URL: &str = "https://github.com/o/r/pull/8";

/// A ServeHost for /proj with three runs: SERVE_ID's pull request DRAFT_URL, an open draft, MERGED_ID's MERGED_URL,
/// merged, and NO_PR_ID, which opened none.
fn host_with_pull_requests() -> Arc<ServeHost> {
    let host = Arc::new(ServeHost::default());
    let mut s = host.state();
    for (id, url) in [(SERVE_ID, Some(DRAFT_URL)), (MERGED_ID, Some(MERGED_URL)), (NO_PR_ID, None)] {
        let extra = url.map(|url| ("pr_url", Value::from(url)));
        s.files.insert(format!("/proj/{RUNS_DIR}/{id}/state.json"), serve_state(id, extra.as_slice()));
    }
    s.pull_requests.insert(DRAFT_URL.into(), json!({"state": "OPEN", "isDraft": true}));
    s.pull_requests.insert(MERGED_URL.into(), json!({"state": "MERGED", "isDraft": false}));
    drop(s);
    host
}

/// The project /proj on host, as serve reaches it.
fn project_on(host: &Arc<ServeHost>) -> ProjectRuns {
    ProjectRuns::new(reached(host, &Arc::default()), vec![])
}

/// The URL of each gh pr view host ran, in order.
fn pr_views(host: &ServeHost) -> Vec<String> {
    host.state().gh_calls.iter().map(|args| args[2].clone()).collect()
}

/// GET /pr-states gives each run's pull request's state and draft flag, one gh pr view each, checked now; the run
/// without a pull request is left out (app-conveniences/06, A1).
#[test]
fn pr_states_gives_each_pull_requests_state_and_draft_flag() {
    let host = host_with_pull_requests();
    let answering = Answering::fake(&host);
    let before = wall_clock() as i64;

    let reply = answering.get(&at_proj("/pr-states", &[]));

    assert_eq!(reply.status, Some(200), "{reply:?}");
    let states = reply.json();
    assert_eq!(states.as_object().unwrap().keys().collect::<Vec<_>>(), [SERVE_ID, MERGED_ID]);
    assert_eq!((&states[SERVE_ID]["state"], &states[SERVE_ID]["draft"]), (&json!("OPEN"), &json!(true)));
    assert_eq!((&states[MERGED_ID]["state"], &states[MERGED_ID]["draft"]), (&json!("MERGED"), &json!(false)));
    let checked = crate::timestamp::epoch_seconds(&states[SERVE_ID]["checked_at"].text()).unwrap();
    assert!((before..=wall_clock() as i64).contains(&checked), "checked at {checked}, asked at {before}");
    let mut views = pr_views(&host);
    views.sort();
    assert_eq!(views, [DRAFT_URL, MERGED_URL]);
    assert_eq!(host.state().gh_calls[0][3..], ["--json", "state,isDraft"]);
}

/// A lookup within 5 minutes of the last gives its answers again, check time and all, without gh; one 5 minutes on
/// asks gh again (app-conveniences/06, A1).
#[test]
fn pr_states_are_kept_five_minutes() {
    let host = host_with_pull_requests();
    let project = project_on(&host);
    let t = 1_800_000_000.0;
    let first = project.pr_states(t).unwrap();
    host.state().pull_requests.insert(DRAFT_URL.into(), json!({"state": "OPEN", "isDraft": false}));

    let kept = project.pr_states(t + PR_STATE_KEPT - 1.0).unwrap();
    assert_eq!(kept, first);
    assert_eq!(pr_views(&host).len(), 2);

    // The merged one is kept still (pr_states_keep_a_merged_answer_and_ask_again_for_a_closed_one).
    let again = project.pr_states(t + PR_STATE_KEPT).unwrap();
    assert_eq!(pr_views(&host), [DRAFT_URL, MERGED_URL, DRAFT_URL]);
    assert_eq!(again[SERVE_ID]["draft"], json!(false));
    assert_eq!(again[SERVE_ID]["checked_at"], json!(crate::timestamp::iso_utc((t + PR_STATE_KEPT) as i64)));
}

/// Without gh, or logged out, every run with a pull request carries the error, and it is kept like a state
/// (app-conveniences/06, A1).
#[test]
fn pr_states_without_a_usable_gh_give_each_run_the_error() {
    for (status, said) in
        [(127, "sh: 1: gh: not found\n"), (4, "To get started with GitHub CLI, please run:  gh auth login\n")]
    {
        let host = host_with_pull_requests();
        host.state().gh_unusable = Some((status, said));
        let project = project_on(&host);

        let states = project.pr_states(1_800_000_000.0).unwrap();

        assert_eq!(states.keys().collect::<Vec<_>>(), [SERVE_ID, MERGED_ID]);
        for id in [SERVE_ID, MERGED_ID] {
            let entry = states[id].as_object().unwrap();
            assert_eq!(entry.keys().collect::<Vec<_>>(), ["error"]);
            let error = entry["error"].text();
            assert!(error.contains(&format!("failed with status {status}: {}", said.trim())), "{error}");
        }
        project.pr_states(1_800_000_001.0).unwrap();
        assert_eq!(pr_views(&host).len(), 2);
    }
}

/// A closed pull request is answered as closed, and asked again after 5 minutes, as it may be reopened; a merged one
/// is kept for as long as serve runs.
#[test]
fn pr_states_keep_a_merged_answer_and_ask_again_for_a_closed_one() {
    let host = host_with_pull_requests();
    host.state().pull_requests.insert(DRAFT_URL.into(), json!({"state": "CLOSED", "isDraft": false}));
    let project = project_on(&host);
    let t = 1_800_000_000.0;
    let first = project.pr_states(t).unwrap();
    assert_eq!((&first[SERVE_ID]["state"], &first[SERVE_ID]["draft"]), (&json!("CLOSED"), &json!(false)));

    let later = project.pr_states(t + 10.0 * PR_STATE_KEPT).unwrap();

    assert_eq!(pr_views(&host), [DRAFT_URL, MERGED_URL, DRAFT_URL]);
    assert_eq!(later[MERGED_ID], first[MERGED_ID]);
}

/// A lookup waiting on gh holds up no other: one made meanwhile gives the answers kept, here none yet, and asks gh
/// itself.
#[test]
fn pr_states_lookups_do_not_wait_on_each_other() {
    let host = host_with_pull_requests();
    let project = Arc::new(project_on(&host));
    let t = 1_800_000_000.0;
    let meanwhile: Arc<Mutex<Option<crate::json::Object>>> = Arc::default();
    let (inner, answer) = (Arc::clone(&project), Arc::clone(&meanwhile));
    let state = Arc::clone(&host);
    host.state().while_gh = Some(Arc::new(move || {
        // Once only: the inner lookup's own gh calls run nothing.
        if state.state().while_gh.take().is_some() {
            *answer.lock().unwrap() = Some(inner.pr_states(t).unwrap());
        }
    }));

    let outer = project.pr_states(t).unwrap();

    assert_eq!(meanwhile.lock().unwrap().as_ref(), Some(&outer));
    assert_eq!(pr_views(&host).len(), 4);
}

/// Runs that share a pull request share one gh pr view.
#[test]
fn pr_states_ask_once_for_a_shared_pull_request() {
    let host = host_with_pull_requests();
    let shared = serve_state(NO_PR_ID, &[("pr_url", Value::from(DRAFT_URL))]);
    host.state().files.insert(format!("/proj/{RUNS_DIR}/{NO_PR_ID}/state.json"), shared);

    let states = project_on(&host).pr_states(1_800_000_000.0).unwrap();

    assert_eq!(states[NO_PR_ID], states[SERVE_ID]);
    assert_eq!(pr_views(&host).len(), 2);
}

// -- POST /agent/attachment, and a message's attachments ----------------------------------------------------------

/// A project with SERVE_ID saved as a running run with a build agent, and serve's endpoints for it.
fn running_run() -> (Project, Answering) {
    let d = Project::new();
    let agents = json!({"build": {"name": "build-5e7e00", "pane": "", "kind": "claude"}});
    d.save(SERVE_ID, &[("agents", agents)]);
    (d, Answering::real())
}

/// The target of endpoint for d's run SERVE_ID and its build agent, with more parameters.
fn to_build(d: &Project, endpoint: &str, more: &[(&str, &str)]) -> String {
    let root = d.root();
    let mut params = vec![("cwd", root.as_str()), ("run", SERVE_ID), ("role", "build")];
    params.extend_from_slice(more);
    format!("{endpoint}?{}", urlencode(&params))
}

#[test]
fn an_attachment_is_saved_numbered_in_the_run_s_attachments_under_a_safe_name() {
    let (d, answering) = running_run();
    let dir = d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}/attachments"));

    let first = answering.post_bytes(&to_build(&d, "/agent/attachment", &[("name", "screen shot.png")]), b"\x89PNG");
    let second = answering.post_bytes(&to_build(&d, "/agent/attachment", &[("name", "../../.env")]), b"A=1\n");

    assert_eq!(first.status, Some(200), "{first:?}");
    assert_eq!(first.json(), json!({"path": format!("{dir}/1-screen_shot.png"), "bytes": 4}));
    assert_eq!(second.json(), json!({"path": format!("{dir}/2-env"), "bytes": 4}));
    assert_eq!(std::fs::read(format!("{dir}/1-screen_shot.png")).unwrap(), b"\x89PNG");
    assert_eq!(std::fs::read(format!("{dir}/2-env")).unwrap(), b"A=1\n");
}

#[test]
fn an_upload_to_a_run_whose_attachments_are_a_link_is_refused_and_writes_nothing() {
    let ((d, answering), elsewhere) = (running_run(), TempDir::new());
    let dir = d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}/attachments"));
    std::os::unix::fs::symlink(elsewhere.path(), &dir).unwrap();

    let reply = answering.post_bytes(&to_build(&d, "/agent/attachment", &[("name", "a.txt")]), b"a");

    assert_eq!((reply.status, reply.error()), (Some(502), format!("{dir} is not a directory of the run")));
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
}

#[test]
fn an_attachment_of_10_mib_is_saved_one_byte_more_refused_and_other_routes_keep_64_kib() {
    let (d, _) = running_run();
    let served = Served::real();
    let bearer = format!("Bearer {}", served.token());
    let upload = |body: &str| {
        let length = body.len().to_string();
        let headers = [
            ("Authorization", bearer.as_str()),
            ("Content-Type", "application/octet-stream"),
            ("Content-Length", &length),
        ];
        served.ask_with_body("POST", &to_build(&d, "/agent/attachment", &[("name", "log.txt")]), &headers, body)
    };

    let whole = upload(&"x".repeat(attachments::MAX_ATTACHMENT_BYTES));
    let over = upload(&"x".repeat(attachments::MAX_ATTACHMENT_BYTES + 1));
    let message = format!(r#"{{"text": "{}"}}"#, "x".repeat(MAX_BODY_BYTES - 11));
    let long_message = served.post(&to_build(&d, "/agent/message", &[]), &message);

    assert_eq!(whole.status, Some(200), "{whole:?}");
    assert_eq!(whole.json()["bytes"], json!(attachments::MAX_ATTACHMENT_BYTES));
    assert_eq!(over.status, Some(413), "{over:?}");
    assert_eq!(message.len(), MAX_BODY_BYTES + 1);
    assert_eq!(long_message.status, Some(413), "{long_message:?}");
    let saved = std::fs::read_dir(d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}/attachments"))).unwrap().count();
    assert_eq!(saved, 1, "the refused upload saved nothing");
}

#[test]
fn an_attachment_is_refused_empty_to_a_run_not_running_or_to_a_role_the_run_lacks() {
    let (d, answering) = running_run();
    let agents = json!({"build": {"name": "build-5e7e00", "pane": "", "kind": "claude"}});
    let done = "20261024-110000-f1f1f1";
    d.save(done, &[("agents", agents), ("closed", json!("workspace closed"))]);
    let named = [("name", "a.txt")];

    let empty = answering.post_bytes(&to_build(&d, "/agent/attachment", &named), b"");
    let unnamed = answering.post_bytes(&to_build(&d, "/agent/attachment", &[]), b"x");
    let role = format!(
        "/agent/attachment?{}",
        urlencode(&[("cwd", &d.root()), ("run", SERVE_ID), ("role", "review"), ("name", "a.txt")])
    );
    let unknown_role = answering.post_bytes(&role, b"x");
    let closed = format!(
        "/agent/attachment?{}",
        urlencode(&[("cwd", &d.root()), ("run", done), ("role", "build"), ("name", "a.txt")])
    );
    let not_running = answering.post_bytes(&closed, b"x");

    assert_eq!(empty.status, Some(400), "{empty:?}");
    assert_eq!(unnamed.status, Some(400), "{unnamed:?}");
    assert_eq!((unknown_role.status, unknown_role.error()), (Some(404), format!("run {SERVE_ID} has no review agent")));
    assert_eq!(not_running.status, Some(409), "{not_running:?}");
    for run in [SERVE_ID, done] {
        assert!(!std::path::Path::new(&d.0.join(&format!("{RUNS_DIR}/{run}/attachments"))).exists(), "{run}");
    }
}

#[test]
fn a_message_s_attachments_follow_its_text_as_a_list_of_their_paths() {
    let (d, answering) = running_run();
    let sent = run_socket(&d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}")), |_| json!({"ok": {}}));
    let attach = |name: &str| {
        let reply = answering.post_bytes(&to_build(&d, "/agent/attachment", &[("name", name)]), b"bytes");
        reply.json()["path"].as_str().unwrap().to_string()
    };
    let (shot, log) = (attach("shot.png"), attach("build.log"));
    let message = |body: Value| answering.post(&to_build(&d, "/agent/message", &[]), &body.to_string());
    let real = |path: &str| std::fs::canonicalize(path).unwrap().display().to_string();
    let (real_shot, real_log) = (real(&shot), real(&log));

    let both = message(json!({"text": "see these", "attachments": [shot, log]}));
    let blank = message(json!({"text": " ", "attachments": [shot]}));
    let plain = message(json!({"text": "use 10"}));
    let none = message(json!({"text": "use 11", "attachments": []}));
    let shapeless = [
        json!({"text": " ", "attachments": []}),
        json!({"attachments": [shot]}),
        json!({"text": "a", "attachments": [1]}),
    ];

    assert_eq!((both.status, blank.status, plain.status, none.status), (Some(200), Some(200), Some(200), Some(200)));
    for body in shapeless {
        assert_eq!(message(body.clone()).status, Some(400), "{body}");
    }
    let plain_blank = message(json!({"text": " "}));
    assert_eq!(plain_blank.error(), r#"the body must be {"text": "..."}, the text not blank"#);
    assert_eq!(
        *sent.lock().unwrap(),
        [
            json!({"message": {"role": "build", "text": format!("see these\n\nAttached files:\n- {real_shot}\n- {real_log}")}}),
            json!({"message": {"role": "build", "text": format!("Attached files:\n- {real_shot}")}}),
            json!({"message": {"role": "build", "text": "use 10"}}),
            json!({"message": {"role": "build", "text": "use 11"}}),
        ]
    );
}

#[test]
fn a_message_refuses_a_path_outside_the_run_s_attachments_or_too_much_and_sends_nothing() {
    let (d, answering) = running_run();
    let run = d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}"));
    let sent = run_socket(&run, |_| json!({"ok": {}}));
    let other = "20261024-110000-f1f1f1";
    d.save(other, &[]);
    let attachments = format!("{run}/attachments");
    let theirs = d.0.join(&format!("{RUNS_DIR}/{other}/attachments/1-a.txt"));
    d.write(&format!("{RUNS_DIR}/{SERVE_ID}/attachments/1-a.txt"), "a");
    d.write(&format!("{RUNS_DIR}/{other}/attachments/1-a.txt"), "theirs");
    std::os::unix::fs::symlink(format!("{run}/state.json"), format!("{attachments}/2-out")).unwrap();
    for n in 3..6 {
        let file = std::fs::File::create(format!("{attachments}/{n}-big")).unwrap();
        file.set_len(attachments::MAX_MESSAGE_ATTACHMENTS_BYTES / 3 + 1).unwrap();
    }
    let message = |paths: &[String]| {
        answering.post(&to_build(&d, "/agent/message", &[]), &json!({"text": "x", "attachments": paths}).to_string())
    };

    let dotted = message(&[format!("{attachments}/../state.json")]);
    let linked = message(&[format!("{attachments}/2-out")]);
    let another_run = message(&[theirs]);
    let relative = message(&["1-a.txt".to_string()]);
    let gone = message(&[format!("{attachments}/9-gone")]);
    let too_much = message(&(3..6).map(|n| format!("{attachments}/{n}-big")).collect::<Vec<_>>());
    let mixed = message(&[format!("{attachments}/1-a.txt"), format!("{attachments}/2-out")]);

    for (reply, status) in
        [(dotted, 403), (linked, 403), (another_run, 403), (relative, 403), (gone, 404), (too_much, 413), (mixed, 403)]
    {
        assert_eq!(reply.status, Some(status), "{reply:?}");
    }
    assert!(sent.lock().unwrap().is_empty(), "a refused message was sent");
}

#[test]
fn a_message_s_attachments_are_named_by_their_real_directory_when_the_project_is_reached_by_another_path() {
    let (d, answering) = running_run();
    let sent = run_socket(&d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}")), |_| json!({"ok": {}}));
    let links = TempDir::new();
    let reached = links.join("proj");
    std::os::unix::fs::symlink(d.root(), &reached).unwrap();
    let to = |endpoint: &str, more: &[(&str, &str)]| {
        let mut params = vec![("cwd", reached.as_str()), ("run", SERVE_ID), ("role", "build")];
        params.extend_from_slice(more);
        format!("{endpoint}?{}", urlencode(&params))
    };
    let path = answering.post_bytes(&to("/agent/attachment", &[("name", "a.txt")]), b"a").json()["path"].clone();

    let reply = answering.post(&to("/agent/message", &[]), &json!({"text": "see", "attachments": [path]}).to_string());

    assert_eq!(reply.status, Some(200), "{reply:?}");
    let attachments = std::fs::canonicalize(d.0.join(&format!("{RUNS_DIR}/{SERVE_ID}/attachments"))).unwrap();
    let own = format!("{}/1-a.txt", attachments.display());
    assert_eq!(
        *sent.lock().unwrap(),
        [json!({"message": {"role": "build", "text": format!("see\n\nAttached files:\n- {own}")}})]
    );
}
