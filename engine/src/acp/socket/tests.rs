use std::sync::Mutex;

use super::*;
use crate::test_support::{eventually, TempDir};

/// Commands that record what they were asked, and answer request 1 with option `allow` alone, once.
#[derive(Default)]
struct Asked(Mutex<Vec<String>>);

impl Commands for Asked {
    fn answer(&self, role: &str, request: u64, option: &str) -> Result<(), CommandError> {
        let mut asked = self.0.lock().unwrap();
        asked.push(format!("answer {role} {request} {option}"));
        match (role, request, option) {
            ("builder", 1, "allow") if asked.len() == 1 => Ok(()),
            ("builder", 1, "allow") => {
                Err(CommandError::AlreadyAnswered { option: "allow".into(), by: "human".into() })
            }
            ("builder", 1, _) => Err(CommandError::BadOption),
            ("builder", _, _) => Err(CommandError::NoRequest),
            _ => Err(CommandError::NoAgent),
        }
    }

    /// Takes a message to the builder alone.
    fn message(&self, role: &str, text: &str) -> Result<(), CommandError> {
        self.0.lock().unwrap().push(format!("message {role} {text}"));
        match role {
            "builder" => Ok(()),
            "reviewer" => Err(CommandError::NotWaiting),
            _ => Err(CommandError::NoAgent),
        }
    }

    fn stop(&self) {
        self.0.lock().unwrap().push("stop".to_string());
    }
}

/// The run id every test's run has.
const RUN_ID: &str = "20261120-000000-abcd";

/// Listen on dir's socket, answering by asked.
fn bind(dir: &str, asked: &Arc<Asked>) -> Listener {
    let commands: Arc<dyn Commands> = asked.clone();
    Listener::bind(dir, RUN_ID, commands).expect("bound")
}

/// A run directory in tmp, too long for its socket to fit in it, made: name tells two in one tmp apart.
fn too_long(tmp: &TempDir, name: &str) -> String {
    let dir = tmp.join(&format!("{}/{name}/runs/{RUN_ID}", "d".repeat(SUN_PATH_MAX)));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A run directory in tmp with a listener on its socket, answering by asked.
fn listening(tmp: &TempDir, asked: &Arc<Asked>) -> (String, Listener) {
    let dir = tmp.join("run");
    std::fs::create_dir_all(&dir).unwrap();
    let listener = bind(&dir, asked);
    (dir, listener)
}

/// A connection to the socket dir's record names, and the lines it answers sent, in order.
fn talk(dir: &str, sent: &[&str]) -> Vec<Value> {
    let path = std::fs::read_to_string(format!("{dir}/{SOCKET_RECORD}")).unwrap();
    let stream = UnixStream::connect(path.trim_end()).expect("connected");
    let mut out = stream.try_clone().unwrap();
    let mut lines = BufReader::new(stream);
    let mut answers = vec![];
    for line in sent {
        // A connection the socket closed refuses the write, or ends the read.
        let mut answer = String::new();
        if out.write_all(format!("{line}\n").as_bytes()).is_err() || lines.read_line(&mut answer).unwrap_or(0) == 0 {
            break;
        }
        answers.push(serde_json::from_str(&answer).expect("JSON"));
    }
    answers
}

#[test]
fn the_socket_is_in_the_run_directory_when_it_fits_and_else_in_the_user_s_tmp_directory() {
    let short = "/home/u/p/.octoflow-ai/runs/20261120-000000-abcd";
    let long = format!("/home/u/{}/.octoflow-ai/runs/20261120-000000-abcd", "p".repeat(60));

    assert_eq!(socket_path(short, 1000), format!("{short}/sock/run.sock"));
    // `printf %s "$long" | sha256sum`
    let hash = "3400dba83074bdd29b54b54d5b5e19892a8b021e63efca36d65dbbfc4708386f";
    assert_eq!(socket_path(&long, 1000), format!("/tmp/octoflow-1000/{hash}.sock"));
    let fits = format!("/{}", "d".repeat(SUN_PATH_MAX - "/sock/run.sock".len() - 1));
    assert_eq!(socket_path(&fits, 1).len(), SUN_PATH_MAX);
    assert!(socket_path(&format!("{fits}x"), 1).starts_with("/tmp/octoflow-1/"));
    // The longest fallback, for the largest uid, still fits.
    assert!(socket_path(&long, u32::MAX).len() <= SUN_PATH_MAX);
}

#[test]
fn two_run_directories_too_long_for_a_socket_address_of_runs_with_one_id_have_sockets_of_their_own() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (one, two) = (too_long(&tmp, "one"), too_long(&tmp, "two"));
    let first = bind(&one, &asked);
    let second = bind(&two, &asked);
    let path = |dir: &str| std::fs::read_to_string(format!("{dir}/{SOCKET_RECORD}")).unwrap();
    assert_ne!(path(&one), path(&two));

    drop(first);

    assert_eq!(ask(&two, &json!({"stop": {}})), Ok(json!({})));
    drop(second);
}

#[test]
fn a_listener_whose_path_another_bind_has_taken_leaves_that_socket_and_its_record_when_closed() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let dir = too_long(&tmp, "run");
    let first = bind(&dir, &asked);
    // As a second orchestrator of the run binds while the first still runs.
    let second = bind(&dir, &asked);

    drop(first);

    assert_eq!(ask(&dir, &json!({"stop": {}})), Ok(json!({})));
    drop(second);
    assert!(!std::path::Path::new(&format!("{dir}/{SOCKET_RECORD}")).exists());
}

#[test]
fn a_bind_waits_while_a_drop_of_its_path_holds_the_socket_s_directory() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let dir = too_long(&tmp, "run");
    let first = bind(&dir, &asked);
    // As drop holds it between its look at the socket file and the removal.
    let locked = lock(parent(&socket_path(&dir, nix::unistd::getuid().as_raw()))).unwrap();

    let second = {
        let (dir, asked) = (dir.clone(), asked.clone());
        std::thread::spawn(move || bind(&dir, &asked))
    };
    std::thread::sleep(Duration::from_millis(300));
    let waited = !second.is_finished();
    // Released before asserting: a failed assert would drop the second listener, whose drop waits for the lock.
    drop(locked);
    let second = second.join().unwrap();
    assert!(waited, "the second bind did not wait for the lock");

    drop(first);
    assert_eq!(ask(&dir, &json!({"stop": {}})), Ok(json!({})));
    drop(second);
}

#[test]
fn a_listener_whose_socket_file_was_removed_still_removes_its_record_when_closed() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, listener) = listening(&tmp, &asked);
    // As tmpfiles ageing /tmp/octoflow-<uid>/, or a hand, removes it while the run runs.
    std::fs::remove_file(socket_path(&dir, nix::unistd::getuid().as_raw())).unwrap();

    drop(listener);

    assert!(!std::path::Path::new(&format!("{dir}/{SOCKET_RECORD}")).exists());
}

#[test]
fn a_bound_socket_is_0600_in_a_0700_directory_recorded_and_removed_with_its_record_when_closed() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, listener) = listening(&tmp, &asked);

    // Where the socket is depends on how long the temporary directory's path is (socket_path), as on Jenkins.
    let path = socket_path(&dir, nix::unistd::getuid().as_raw());
    let parent = path.rsplit_once('/').unwrap().0.to_string();
    let mode = |p: &str| std::fs::symlink_metadata(p).unwrap().mode() & 0o777;
    assert_eq!((mode(&path), mode(&parent)), (0o600, 0o700));
    assert_eq!(std::fs::read_to_string(format!("{dir}/{SOCKET_RECORD}")).unwrap(), format!("{path}\n"));
    drop(listener);

    assert!(!std::path::Path::new(&path).exists());
    assert!(!std::path::Path::new(&format!("{dir}/{SOCKET_RECORD}")).exists());
}

#[test]
fn a_socket_left_by_a_killed_orchestrator_is_replaced_and_a_record_of_another_socket_is_kept() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, first) = listening(&tmp, &asked);
    // As a SIGKILLed orchestrator leaves it: the socket file stays.
    std::mem::forget(first);

    let second = bind(&dir, &asked);
    std::fs::write(format!("{dir}/{SOCKET_RECORD}"), "/elsewhere.sock\n").unwrap();
    drop(second);

    assert_eq!(std::fs::read_to_string(format!("{dir}/{SOCKET_RECORD}")).unwrap(), "/elsewhere.sock\n");
}

#[test]
fn a_run_dir_too_long_for_a_socket_address_gets_its_socket_in_the_user_s_tmp_directory() {
    let tmp = TempDir::new();
    let dir = too_long(&tmp, "run");
    let asked = Arc::new(Asked::default());

    let listener = bind(&dir, &asked);

    let uid = nix::unistd::getuid().as_raw();
    let path = socket_path(&dir, uid);
    assert!(path.starts_with(&format!("/tmp/octoflow-{uid}/")), "{path}");
    assert_eq!(std::fs::read_to_string(format!("{dir}/{SOCKET_RECORD}")).unwrap(), format!("{path}\n"));
    let meta = std::fs::symlink_metadata(format!("/tmp/octoflow-{uid}")).unwrap();
    assert_eq!((meta.mode() & 0o777, meta.uid()), (0o700, uid));
    assert_eq!(ask(&dir, &json!({"stop": {}})), Ok(json!({})));
    drop(listener);
    assert!(!std::path::Path::new(&path).exists());
}

#[test]
fn a_tmp_directory_that_is_a_link_is_refused() {
    let tmp = TempDir::new();
    let target = tmp.join("target");
    std::fs::create_dir(&target).unwrap();
    let link = tmp.join("link");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    let refused = private_dir(&link, nix::unistd::getuid().as_raw()).expect_err("a link");
    let other = private_dir(&target, nix::unistd::getuid().as_raw() + 1).expect_err("another user's");

    assert!(refused.0.contains("is not a directory of user"), "{}", refused.0);
    assert!(other.0.contains("is not a directory of user"), "{}", other.0);
}

#[test]
fn the_handshake_tells_the_run_and_a_client_of_another_protocol_is_told_so_and_closed() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);
    let hello = json!({"protocol": PROTOCOL, "engine": env!("CARGO_PKG_VERSION"), "run": RUN_ID});

    let same = talk(&dir, &[r#"{"hello":{"protocol":1}}"#]);
    let other = talk(&dir, &[r#"{"hello":{"protocol":99}}"#, r#"{"stop":{}}"#]);

    assert_eq!(same, [json!({"hello": hello})]);
    assert_eq!(other.len(), 1, "closed after the mismatch: {other:?}");
    assert_eq!(other[0]["hello"], hello);
    assert_eq!(other[0]["error"]["code"], "protocol");
    assert!(asked.0.lock().unwrap().is_empty());
}

#[test]
fn ask_answers_a_permission_and_reports_each_refusal_by_its_code() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);
    let answer = |role: &str, request: u64, option: &str| {
        ask(&dir, &json!({"answer": {"role": role, "request": request, "option": option}}))
    };
    let code = |r: Result<Value, SocketError>| match r {
        Err(SocketError::Refused { code, .. }) => code,
        other => format!("{other:?}"),
    };

    assert_eq!(answer("builder", 1, "allow"), Ok(json!({})));
    assert_eq!(code(answer("builder", 1, "allow")), "already_answered");
    assert_eq!(code(answer("builder", 1, "deny")), "bad_option");
    assert_eq!(code(answer("builder", 2, "allow")), "no_request");
    assert_eq!(code(answer("reviewer", 1, "allow")), "no_agent");
    assert_eq!(code(ask(&dir, &json!({"answer": {"role": "builder"}}))), "bad_request");
    assert_eq!(code(ask(&dir, &json!({"dance": {}}))), "bad_request");
}

#[test]
fn ask_sends_a_message_and_reports_an_agent_that_does_not_wait_by_its_code() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);
    let message = |role: &str| ask(&dir, &json!({"message": {"role": role, "text": "use 10"}}));
    let code = |r: Result<Value, SocketError>| match r {
        Err(SocketError::Refused { code, .. }) => code,
        other => format!("{other:?}"),
    };

    assert_eq!(message("builder"), Ok(json!({})));
    assert_eq!(code(message("reviewer")), "not_waiting");
    assert_eq!(code(message("tester")), "no_agent");
    assert_eq!(code(ask(&dir, &json!({"message": {"role": "builder"}}))), "bad_request");
    assert_eq!(asked.0.lock().unwrap()[0], "message builder use 10");
}

#[test]
fn already_answered_names_the_answer_that_won() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);
    let line = r#"{"answer":{"role":"builder","request":1,"option":"allow"}}"#;

    let answers = talk(&dir, &[r#"{"hello":{"protocol":1}}"#, line, line]);

    assert_eq!(answers[1], json!({"ok": {}}));
    assert_eq!(answers[2]["error"]["code"], "already_answered");
    assert_eq!((&answers[2]["error"]["option"], &answers[2]["error"]["by"]), (&json!("allow"), &json!("human")));
}

#[test]
fn stop_is_answered_before_it_is_done() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);

    let answers = talk(&dir, &[r#"{"hello":{"protocol":1}}"#, r#"{"stop":{}}"#]);

    assert_eq!(answers[1], json!({"ok": {}}));
    assert!(eventually(|| asked.0.lock().unwrap().as_slice() == ["stop"]));
}

#[test]
fn a_line_too_long_is_refused_and_closes_the_connection() {
    let tmp = TempDir::new();
    let asked = Arc::new(Asked::default());
    let (dir, _listener) = listening(&tmp, &asked);
    let long = format!(r#"{{"hello":{{"protocol":1,"pad":"{}"}}}}"#, "x".repeat(MAX_LINE));

    let answers = talk(&dir, &[&long, r#"{"hello":{"protocol":1}}"#]);

    assert_eq!(answers.len(), 1, "{answers:?}");
    assert_eq!(answers[0]["error"]["code"], "too_long");
}

#[test]
fn a_run_without_a_socket_is_unreachable() {
    let tmp = TempDir::new();

    let unreachable = ask(&tmp.path(), &json!({"stop": {}}));

    assert!(matches!(unreachable, Err(SocketError::Unreachable(_))), "{unreachable:?}");
}
