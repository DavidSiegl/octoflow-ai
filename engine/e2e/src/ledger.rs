//! A world's shared record, `WORLD/fakes/`: the fakes' state and the event log, which the fakes and the test's world
//! read and change under one lock, and the scenario's script, `WORLD/script.json`, which the world writes.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use nix::fcntl::{Flock, FlockArg};
use octoflow_engine::json::{Object, ValueExt};
use serde_json::Value;

use crate::{object, object_at, procs};

/// The environment variable that names the engine invocation a fake serves, as the world numbers them from 1.
pub const INVOCATION_VAR: &str = "E2E_INVOCATION";
/// How long a fake waits for the world to record its invocation's process (Ledger::engine_pids).
const ENGINE_WAIT: Duration = Duration::from_secs(10);
/// How long a fake waits on the ledger at most (wait_until): ten minutes, well past a scenario's own waits
/// (world.rs's INVOCATION_TIMEOUT and WAIT_TIMEOUT). A fake may run detached, as the gate does in a session of its own,
/// and a failing scenario keeps its world, so without this limit a fake whose release never comes would wait forever,
/// orphaned.
const WAIT_LIMIT: Duration = Duration::from_secs(600);
/// How often a fake waiting on the ledger looks again.
pub const POLL: Duration = Duration::from_millis(50);

/// A world's ledger.
///
/// The state is one JSON object, which `change` hands its caller to read and modify. Its keys, each created by the
/// first writer that needs it: engines (per invocation number, the pid of the process the world started for it),
/// workspaces, panes and agents (herdr's), prs (gh's), consumed (per role, how many of its scripted actions have been
/// taken), held (per hold name, the action waiting for it), reached and released (hold names), last_states (per
/// state.json path, its text as last logged, heartbeat left out) and next (per kind of id, the next number).
pub struct Ledger {
    /// The world's directory.
    world: PathBuf,
}

impl Ledger {
    /// The ledger of the world in directory world, whose `fakes/` directory must exist.
    pub fn new(world: &Path) -> Ledger {
        Ledger { world: world.to_path_buf() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.world.join("fakes").join(name)
    }

    /// f's result, given the state, locked against every other process of the world until f returns; the state as f
    /// left it is then saved. Panics, naming the file, when the lock, the state's read or its write fails.
    pub fn change<T>(&self, f: impl FnOnce(&mut Object) -> T) -> T {
        let lock_path = self.path("lock");
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .unwrap_or_else(|e| panic!("opening {}: {e}", lock_path.display()));
        let _lock = Flock::lock(file, FlockArg::LockExclusive)
            .unwrap_or_else(|(_, e)| panic!("locking {}: {e}", lock_path.display()));
        let path = self.path("state.json");
        let mut state = match fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(state)) => state,
                other => panic!("{} is not a JSON object: {other:?}", path.display()),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => Object::new(),
            Err(e) => panic!("reading {}: {e}", path.display()),
        };
        let result = f(&mut state);
        write_atomically(&path, &Value::Object(state).to_string());
        result
    }

    /// Append event to the log, by invocation `by`, after a `state` event for each run whose state.json changed since
    /// it was last logged and is the run of one of engine_pids or of none (changed_states). Call inside `change`,
    /// whose state is `state`.
    pub fn log(&self, state: &mut Object, event: Object, by: &str, engine_pids: &BTreeSet<i32>) {
        let project = crate::str_at(&self.script(), "project").to_string();
        let mut lines = String::new();
        for changed in changed_states(state, Path::new(&project), engine_pids) {
            lines.push_str(&object([("by", Value::from(by)), ("state", changed)]).to_string());
            lines.push('\n');
        }
        let mut line = Object::new();
        line.insert("by".into(), Value::from(by));
        for (k, v) in event {
            line.insert(k, v);
        }
        lines.push_str(&Value::Object(line).to_string());
        lines.push('\n');
        let path = self.path("events.jsonl");
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap_or_else(|e| panic!("opening {}: {e}", path.display()));
        file.write_all(lines.as_bytes()).unwrap_or_else(|e| panic!("appending to {}: {e}", path.display()));
    }

    /// Every event logged so far, in order, each an object with its invocation under "by".
    pub fn events(&self) -> Vec<Value> {
        let path = self.path("events.jsonl");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
            Err(e) => panic!("reading {}: {e}", path.display()),
        };
        text.lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap_or_else(|e| panic!("{}: {e}", path.display())))
            .collect()
    }

    /// The scenario's script as the world last wrote it.
    pub fn script(&self) -> Value {
        let path = self.world.join("script.json");
        let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
        serde_json::from_str::<Value>(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The pids of this fake's engine invocation that are its ancestors: from the process the world started for the
    /// invocation (the state's "engines") down to this fake's parent, so the engine itself whether it runs this fake
    /// directly, through sh or through the fake ssh. Empty outside an invocation. The world records the started
    /// process just after starting it, which is waited for, up to ENGINE_WAIT.
    pub fn engine_pids(&self) -> BTreeSet<i32> {
        let n = invocation();
        let deadline = Instant::now() + ENGINE_WAIT;
        let root = loop {
            let root = self.change(|state| object_at(state, "engines").get(&n).and_then(Value::as_i64));
            if root.is_some() || Instant::now() > deadline {
                break root;
            }
            sleep(POLL);
        };
        let chain = procs::ancestors();
        match root.and_then(|r| chain.iter().position(|&p| i64::from(p) == r)) {
            Some(i) => chain[..=i].iter().copied().collect(),
            None => BTreeSet::new(),
        }
    }
}

/// The engine invocation this process serves, as INVOCATION_VAR names it; "?" outside one.
pub fn invocation() -> String {
    std::env::var(INVOCATION_VAR).unwrap_or_else(|_| "?".to_string())
}

/// Write text to path through a file beside it, so that a reader finds either the old text or the new.
pub fn write_atomically(path: &Path, text: &str) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).unwrap_or_else(|e| panic!("writing {}: {e}", tmp.display()));
    fs::rename(&tmp, path).unwrap_or_else(|e| panic!("renaming {} to {}: {e}", tmp.display(), path.display()));
}

/// The state.json of each run in project whose text changed since it was last logged, as {"path", "text"}, in the
/// order of their paths; each is recorded as logged in state.
///
/// A run counts only while engine_pids holds its owner's pid, or it has no owner: another engine process that talks
/// to the world meanwhile, as a taken-over run's old orchestrator does, sees state.json change at times only the
/// scheduler decides. heartbeat_at is left out of the comparison: it changes with time alone. A run with no state
/// yet is passed over (run_state). Panics, naming the path, when runs/ is there but cannot be listed, at a state
/// run_state refuses, and at an owner that is no object.
fn changed_states(state: &mut Object, project: &Path, engine_pids: &BTreeSet<i32>) -> Vec<Value> {
    let runs = crate::runs_dir(project);
    let mut names: Vec<String> = match fs::read_dir(&runs) {
        Ok(entries) => entries
            .map(|e| e.unwrap_or_else(|e| panic!("listing {}: {e}", runs.display())))
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => return Vec::new(),
        Err(e) => panic!("listing {}: {e}", runs.display()),
    };
    names.sort();
    let last = object_at(state, "last_states");
    let mut changed = Vec::new();
    for name in names {
        let path = runs.join(&name).join("state.json");
        let Some((text, mut saved)) = run_state(&path) else { continue };
        if let Some(owner) = saved.get("owner").filter(|o| o.is_set()) {
            let Value::Object(owner) = owner else { panic!("{}: an owner that is no object", path.display()) };
            let pid = owner.get("pid").and_then(Value::as_i64);
            if !pid.is_some_and(|pid| engine_pids.iter().any(|&p| i64::from(p) == pid)) {
                continue;
            }
        }
        saved.remove("heartbeat_at");
        let key = sorted(&Value::Object(saved)).to_string();
        let path = path.to_string_lossy().into_owned();
        if last.get(&path).and_then(Value::as_str) != Some(key.as_str()) {
            last.insert(path.clone(), Value::String(key));
            changed.push(object([("path", Value::String(path)), ("text", Value::String(text))]));
        }
    }
    changed
}

/// The text of the run state at path and the object it holds; None for no state.json yet, in a run directory the
/// engine has not saved in, or text that is not UTF-8 or not JSON. Panics, naming
/// path, at any other failure to read it (a state.json that is a directory, an entry of runs/ that is a file), and at
/// JSON that is no object.
fn run_state(path: &Path) -> Option<(String, Object)> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        // InvalidData: not UTF-8.
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => return None,
        Err(e) => panic!("reading {}: {e}", path.display()),
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(saved)) => Some((text, saved)),
        Ok(other) => panic!("{} holds no JSON object: {}", path.display(), other),
        Err(_) => None,
    }
}

/// json with the keys of every object in it sorted.
fn sorted(json: &Value) -> Value {
    match json {
        Value::Object(map) => {
            let mut pairs: Vec<(&String, &Value)> = map.iter().collect();
            pairs.sort_by_key(|(k, _)| *k);
            Value::Object(pairs.into_iter().map(|(k, v)| (k.clone(), sorted(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
        other => other.clone(),
    }
}

/// Wait for f to hold under the ledger's lock, polling every POLL. Panics, ending the fake, once WAIT_LIMIT has passed
/// without it, or once the world's directory is gone (Ledger::change).
pub fn wait_until(ledger: &Ledger, mut f: impl FnMut(&mut Object) -> bool) {
    let deadline = Instant::now() + WAIT_LIMIT;
    while !ledger.change(&mut f) {
        assert!(Instant::now() < deadline, "a fake waited {WAIT_LIMIT:?} on its world's ledger");
        sleep(POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;

    /// A project in a directory of its own, removed when dropped: runs holds each run's directory name and the text of
    /// its state.json, or None for a run directory without one.
    struct Project(Scratch);

    impl Project {
        fn new(name: &str, runs: &[(&str, Option<&str>)]) -> Project {
            let project = Project(Scratch::new(&format!("ledger-{name}")));
            for (run, text) in runs {
                let run_dir = project.runs().join(run);
                fs::create_dir_all(&run_dir).unwrap_or_else(|e| panic!("making {}: {e}", run_dir.display()));
                if let Some(text) = text {
                    project.write(run, text);
                }
            }
            project
        }

        fn runs(&self) -> PathBuf {
            crate::runs_dir(self.0.path())
        }

        fn state_path(&self, run: &str) -> String {
            self.runs().join(run).join("state.json").to_string_lossy().into_owned()
        }

        fn write(&self, run: &str, text: &str) {
            let path = self.state_path(run);
            fs::write(&path, text).unwrap_or_else(|e| panic!("writing {path}: {e}"));
        }

        /// The paths changed_states finds changed, in its order, for an engine of pids.
        fn changed(&self, state: &mut Object, pids: &[i32]) -> Vec<String> {
            let pids: BTreeSet<i32> = pids.iter().copied().collect();
            let changed = changed_states(state, self.0.path(), &pids);
            changed.iter().map(|c| crate::str_at(c, "path").to_string()).collect()
        }
    }

    #[test]
    fn a_project_without_runs_has_none_to_log() {
        let project = Project::new("no-runs", &[]);
        let mut state = Object::new();
        assert!(project.changed(&mut state, &[]).is_empty());
        assert!(state.get("last_states").is_none());
    }

    #[test]
    fn a_state_is_logged_once_until_it_changes_but_for_its_heartbeat() {
        let project = Project::new("logged", &[("a", Some(r#"{"phase": "spec", "heartbeat_at": "1"}"#))]);
        let a = project.state_path("a");
        let mut state = Object::new();
        assert_eq!(project.changed(&mut state, &[]), std::slice::from_ref(&a));
        let logged = object([(a.as_str(), Value::from(r#"{"phase":"spec"}"#))]);
        assert_eq!(state.get("last_states").map(Value::to_string), Some(logged.to_string()));
        assert!(project.changed(&mut state, &[]).is_empty());
        project.write("a", r#"{"phase": "spec", "heartbeat_at": "2"}"#);
        assert!(project.changed(&mut state, &[]).is_empty());
        project.write("a", r#"{"phase": "build", "heartbeat_at": "2"}"#);
        assert_eq!(project.changed(&mut state, &[]), [a]);
    }

    #[test]
    fn what_is_no_run_state_yet_is_neither_logged_nor_remembered() {
        let project = Project::new("unsaved", &[("a", None), ("b", Some(r#"{"phase": "sp"#)), ("c", Some("{}"))]);
        let c = project.state_path("c");
        fs::write(&c, [b'{', 0xff, b'}']).unwrap_or_else(|e| panic!("writing {c}: {e}"));
        let mut state = Object::new();
        assert!(project.changed(&mut state, &[]).is_empty());
        assert_eq!(state.get("last_states").map(Value::to_string).as_deref(), Some("{}"));
        // Once written whole, b's state is logged as a first one.
        project.write("b", r#"{"phase": "spec"}"#);
        assert_eq!(project.changed(&mut state, &[]), [project.state_path("b")]);
    }

    #[test]
    fn a_state_is_logged_only_while_its_owner_is_of_the_engine_or_it_has_none() {
        let runs = [
            ("a", Some(r#"{"owner": {"pid": 7}}"#)),
            ("b", Some(r#"{"owner": {"pid": 8}}"#)),
            ("c", Some(r#"{"owner": {}}"#)),
            ("d", Some(r#"{"owner": null}"#)),
            ("e", Some(r#"{"owner": {"host": "h"}}"#)),
        ];
        let project = Project::new("owners", &runs);
        assert_eq!(project.changed(&mut Object::new(), &[7]), ["a", "c", "d"].map(|run| project.state_path(run)));
    }

    /// The message changed_states panics with in project.
    fn failure(project: &Project) -> String {
        let failure = std::panic::catch_unwind(|| project.changed(&mut Object::new(), &[])).expect_err("a panic");
        failure.downcast_ref::<String>().cloned().unwrap_or_default()
    }

    #[test]
    fn a_state_json_that_is_a_directory_fails() {
        let project = Project::new("state-dir", &[("a", None)]);
        let a = project.state_path("a");
        fs::create_dir(&a).unwrap_or_else(|e| panic!("making {a}: {e}"));
        let message = failure(&project);
        assert!(message.starts_with(&format!("reading {a}: ")), "{message}");
    }

    #[test]
    fn an_entry_of_runs_that_is_a_file_fails() {
        let project = Project::new("runs-file", &[]);
        let stray = project.runs().join("stray");
        fs::create_dir_all(project.runs()).unwrap_or_else(|e| panic!("making the runs: {e}"));
        fs::write(&stray, "").unwrap_or_else(|e| panic!("writing {}: {e}", stray.display()));
        let message = failure(&project);
        assert!(message.starts_with(&format!("reading {}: ", project.state_path("stray"))), "{message}");
    }

    #[test]
    fn a_state_or_an_owner_that_is_no_object_fails() {
        let project = Project::new("no-object", &[("a", Some("[1]"))]);
        assert!(failure(&project).ends_with("holds no JSON object: [1]"));
        project.write("a", r#"{"owner": 5}"#);
        assert!(failure(&project).ends_with("an owner that is no object"));
    }
}
