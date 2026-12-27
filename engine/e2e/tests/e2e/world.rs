//! A world: a project with an origin, fakes of everything the engine talks to, and the engine run in it.
//!
//! `World` is what a scenario (scenarios.rs) is written against. It makes, in a temporary directory, a git project
//! whose `origin` is a bare repository beside it, and puts the fake herdr, gh, ssh and octoflow-gate
//! (octoflow_e2e::fakes) first on PATH; the scenario scripts each of them, runs the engine as a program, and `record`
//! then gives what the run did, normalized, for main.rs to compare with the scenario's recording.

use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use nix::sys::signal::{kill, killpg, Signal};
use nix::unistd::Pid;
use octoflow_e2e::fakes::HARNESS_NAMES;
use octoflow_e2e::ledger::{write_atomically, Ledger, INVOCATION_VAR};
use octoflow_e2e::normalize::{facts, Normalizer};
use octoflow_e2e::scratch::Scratch;

use crate::servers::{ServerFailure, Servers, PYPI_CA};
use octoflow_e2e::{array_at, checkout, object, object_at, procs, str_at, strings};
use octoflow_engine::env::CONFIG_DIR_NAME;
use octoflow_engine::host::shlex_quote;
use octoflow_engine::json::Object;
use serde_json::Value;

/// Who the world's commits are by: the harness's own, and the engine's, through the git configuration it is given.
const GIT_NAME: &str = "Parity";
const GIT_EMAIL: &str = "parity@example.com";
/// The date of every commit the harness makes, so that the project's own history has the same names in every run.
const GIT_DATE: &str = "2026-01-01T00:00:00+00:00";
/// How long one engine invocation may take before the scenario fails, and a wait for a hold or a condition.
const INVOCATION_TIMEOUT: Duration = Duration::from_secs(120);
const WAIT_TIMEOUT: Duration = Duration::from_secs(60);
const WAIT_POLL: Duration = Duration::from_millis(50);
/// The project every world starts with, committed to origin's main: a Python package with a test, as the orchestrator's
/// checks expect to find one.
const PROJECT_FILES: [(&str, &str); 4] = [
    ("README.md", "# Parity project\n\nThe project a parity scenario changes.\n"),
    ("pyproject.toml", "[project]\nname = \"parity-project\"\nversion = \"0.1.0\"\ndependencies = []\n"),
    ("src/calc.py", "def add(a, b):\n    \"\"\"The sum of a and b.\"\"\"\n    return a + b\n"),
    ("tests/test_calc.py", "from calc import add\n\n\ndef test_add():\n    assert add(1, 2) == 3\n"),
];

/// One run of the engine in a world: its arguments, its process and, once it ended, its exit status.
pub struct Invocation {
    /// The engine's arguments, without the engine itself.
    pub args: Vec<String>,
    process: Child,
    /// Where its standard output goes; its standard error goes to the same path with `.err` added.
    out_path: PathBuf,
    /// Whether the record holds its output (World::start).
    output_recorded: bool,
    /// Whether the scenario killed it, rather than letting it end.
    killed: bool,
    /// Its exit status once it ended, a signal's as minus its number.
    exit: Option<i32>,
    /// Whether the world's servers failed it, which wait checks as it polls.
    servers: ServerFailure,
}

impl Invocation {
    /// The pid of its process.
    pub fn pid(&self) -> i32 {
        i32::try_from(self.process.id()).expect("a pid fits an i32")
    }

    /// Its exit status, once it has ended; kills it and fails the scenario, with its error output, when it runs longer
    /// than INVOCATION_TIMEOUT, and fails it at once when a server's answer to it panicked (ServerFailure).
    pub fn wait(&mut self) -> i32 {
        let deadline = Instant::now() + INVOCATION_TIMEOUT;
        loop {
            self.servers.check();
            let ended = self.process.try_wait().unwrap_or_else(|e| panic!("waiting for the engine: {e}"));
            if let Some(ended) = ended {
                let exit = ended.code().unwrap_or_else(|| -ended.signal().unwrap_or(0));
                self.exit = Some(exit);
                return exit;
            }
            if Instant::now() > deadline {
                self.kill();
                let err = self.stderr();
                // The last 3000 characters: a cut by bytes could fall inside one, and panic in place of this panic.
                let tail: String = err.chars().skip(err.chars().count().saturating_sub(3000)).collect();
                panic!("engine {:?} ran over {INVOCATION_TIMEOUT:?}:\n{tail}", self.args);
            }
            sleep(WAIT_POLL);
        }
    }

    /// Whether it is still running.
    pub fn running(&mut self) -> bool {
        matches!(self.process.try_wait(), Ok(None))
    }

    /// Kill it with SIGKILL, and every process it started, as a crash or a lost machine would stop it: its process
    /// group, and each process below it in groups of their own, as the engine starts every command
    /// (engine/src/host/process.rs), which a kill of the engine's group alone would leave running. Each is stopped
    /// first, until a listing finds none new, so that none starts another between the listing and the kill.
    ///
    /// A listing of the processes that fails ends the stopping, and what is stopped so far is killed all the same, so
    /// that nothing is left stopped; it is reported on standard error, as is a signal that cannot be sent to a process
    /// that is still there. Neither panics, since a kill runs from World's drop, also while a scenario fails.
    pub fn kill(&mut self) {
        let group = Pid::from_raw(self.pid());
        let mut stopped = std::collections::BTreeSet::new();
        loop {
            // The engine's group, then what the listing finds below it that is not stopped yet.
            signal(killpg(group, Signal::SIGSTOP), "stopping the engine's group");
            let below: Vec<i32> = match procs::descendants(self.pid()) {
                Ok(found) => found.into_iter().filter(|p| *p != self.pid() && !stopped.contains(p)).collect(),
                Err(e) => {
                    eprintln!("listing /proc to stop the engine's processes: {e}; killing what is stopped");
                    break;
                }
            };
            if below.is_empty() {
                break;
            }
            for pid in below {
                signal(kill(Pid::from_raw(pid), Signal::SIGSTOP), "stopping a process of the engine's");
                stopped.insert(pid);
            }
        }
        signal(killpg(group, Signal::SIGKILL), "killing the engine's group");
        for pid in stopped {
            signal(kill(Pid::from_raw(pid), Signal::SIGKILL), "killing a process of the engine's");
        }
        if let Err(e) = self.process.wait() {
            eprintln!("waiting for the killed engine: {e}");
        }
        self.killed = true;
    }

    /// What it has written to its standard output so far, without waiting for it to end. Panics when the file it
    /// writes to cannot be read.
    pub fn stdout(&self) -> String {
        read_lossy(&self.out_path)
    }

    /// What it has written to its standard error so far, as stdout reads it.
    pub fn stderr(&self) -> String {
        read_lossy(&err_path(&self.out_path))
    }
}

/// Report a signal that was not sent, unless its process had ended already (ESRCH), which is what a kill is for.
fn signal(sent: nix::Result<()>, what: &str) {
    match sent {
        Ok(()) | Err(nix::errno::Errno::ESRCH) => {}
        Err(e) => eprintln!("{what}: {e}"),
    }
}

fn err_path(out: &Path) -> PathBuf {
    let mut name = out.as_os_str().to_owned();
    name.push(".err");
    PathBuf::from(name)
}

fn read_lossy(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()));
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The engine's XDG_CONFIG_HOME, relative to the world's directory.
const CONFIG_HOME: &str = "config";

/// The engine's configuration directory, relative to the world's directory: CONFIG_DIR_NAME in CONFIG_HOME, as
/// ConfigDir finds it.
fn config_dir() -> String {
    format!("{CONFIG_HOME}/{CONFIG_DIR_NAME}")
}

/// A temporary world a scenario runs the engine in, and what it did there.
///
/// The directory holds `project/` (the git checkout the engine runs in, on main, with origin at `origin.git/`),
/// `home/` and `config/` (the engine's HOME and XDG_CONFIG_HOME, so that its configuration directory is the one
/// config_dir names), `bin/` (the fakes' shims), `fakes/` (their ledger) and `out/` (each invocation's
/// output). Dropping it kills any invocation still running and removes the directory, unless the scenario failed,
/// when the directory is kept for a look and its path printed.
pub struct World {
    /// The world's PyPI. Declared before scratch, so that it stops before the directory it reads goes.
    servers: Servers,
    /// The world's directory, removed when the world is dropped, or kept when the scenario failed. Fields drop after
    /// World's own drop has killed the invocations, so nothing of the engine's still runs in it then.
    scratch: Scratch,
    /// The git checkout the engine runs in, `root/project`.
    pub project: PathBuf,
    /// The bare repository that is the project's origin, `root/origin.git`.
    pub origin: PathBuf,
    /// The engine every invocation runs.
    engine: PathBuf,
    /// What the record's normalization replaces: the world's own paths, and the pids of its invocations.
    pub normalizer: Normalizer,
    /// Every invocation started, in order: invocation n is the n-th, from 1.
    pub invocations: Vec<Invocation>,
    /// What the scenario observed itself, by key, recorded under notes.
    notes: Object,
    /// The scenario's script, as the fakes read it from script.json.
    script: Object,
    /// The fakes' state and the commands they got, which the world reads and changes too.
    pub ledger: Ledger,
    /// The XDG_CACHE_HOME of a world whose runs are judged by a real octoflow-gate release (real_gate), where the
    /// engine keeps the releases it downloads; None for the world's own network, where the engine reaches PyPI through
    /// the world's proxy and nothing else.
    gate_cache: Option<PathBuf>,
}

/// The fake programs a world puts on PATH, by the name they stand in for; octoflow-gate is what the gate of the release
/// local_gate pins runs.
fn fakes() -> [(&'static str, &'static str); 4] {
    [
        ("herdr", env!("CARGO_BIN_EXE_fake-herdr")),
        ("gh", env!("CARGO_BIN_EXE_fake-gh")),
        ("ssh", env!("CARGO_BIN_EXE_fake-ssh")),
        ("octoflow-gate", env!("CARGO_BIN_EXE_fake-gate")),
    ]
}

impl World {
    /// A world in a new directory named for the scenario, running engine, its PyPI serving. Panics,
    /// failing the scenario, where gitleaks or openssl is not on PATH: the engine runs the real gitleaks, and a
    /// scenario without it would record its absence; openssl makes PyPI's certificate (servers::Servers::start).
    pub fn new(scenario: &str, engine: &Path) -> World {
        World::with_project(scenario, engine, &PROJECT_FILES)
    }

    /// World::new, the project's first commit holding files, path to text, in place of PROJECT_FILES'.
    pub fn with_project(scenario: &str, engine: &Path, files: &[(&str, &str)]) -> World {
        for tool in ["gitleaks", "openssl"] {
            assert!(find_on_path(tool).is_some(), "{tool} is not on PATH; the e2e scenarios need it");
        }
        let scratch = Scratch::kept_on_failure(scenario);
        let root = scratch.path().to_path_buf();
        let mut normalizer = Normalizer::new();
        normalizer.literal(&root.to_string_lossy(), "<world>");
        normalizer.literal(&checkout().to_string_lossy(), "<checkout>");
        // A pinless run saves the engine's built-in pin (RunState::built_in_gate_pin); raising ci/gate.pin must not
        // change the recordings.
        normalizer.literal(octoflow_engine::local_gate::BUILT_IN_PIN, "<built-in-pin>");
        let project = root.join("project");
        let origin = root.join("origin.git");
        let script = octoflow_engine::json::object([
            ("project", Value::from(project.to_string_lossy().as_ref())),
            ("origin", Value::from(origin.to_string_lossy().as_ref())),
            ("agents", object([])),
            ("machines", Value::Array(Vec::new())),
            ("gh", object([])),
            ("gate", object([("judgements", Value::Array(Vec::new()))])),
            ("pypi", object([])),
        ]);
        for d in ["home", &config_dir(), "bin", "fakes", "out", "tmp"] {
            let path = root.join(d);
            fs::create_dir_all(&path).unwrap_or_else(|e| panic!("making {}: {e}", path.display()));
        }
        let servers = Servers::start(&root);
        let world = World {
            servers,
            ledger: Ledger::new(&root),
            scratch,
            project,
            origin,
            engine: engine.to_path_buf(),
            normalizer,
            invocations: Vec::new(),
            notes: Object::new(),
            script,
            gate_cache: None,
        };
        world.write_script();
        world.make_bin();
        world.make_repositories(files);
        world
    }

    /// The world's directory, its symbolic links resolved.
    pub fn root(&self) -> &Path {
        self.scratch.path()
    }

    // -- Scripting the world ------------------------------------------------

    /// Have the engine judge by a real octoflow-gate release, as a host outside the world does: its job downloads the
    /// release from GitHub, through this host's own proxy and CAs where its environment names them, and keeps it under
    /// cache_home, its XDG_CACHE_HOME; nothing goes through the world's PyPI proxy, which would answer for GitHub too.
    /// Call it before the engine first runs.
    pub fn real_gate(&mut self, cache_home: &Path) {
        self.gate_cache = Some(cache_home.to_path_buf());
    }

    /// Script the role's agent: each action answers one prompt, in order, after those scripted before (see
    /// octoflow_e2e::fakes for what an action holds). A prompt beyond the last makes the agent exit.
    pub fn agent<A: Into<Value>>(&mut self, role: &str, actions: impl IntoIterator<Item = A>) {
        array_at(object_at(&mut self.script, "agents"), role).extend(actions.into_iter().map(Into::into));
        self.write_script();
    }

    /// Save a herdr machine of that label, reached over the fake ssh, which runs every command here.
    pub fn machine(&mut self, label: &str) {
        let machine = object([
            ("label", Value::from(label)),
            ("id", Value::String(format!("id-{label}"))),
            ("enabled", Value::Bool(true)),
            ("target", Value::String(format!("parity@{label}"))),
        ]);
        array_at(&mut self.script, "machines").push(machine);
        self.write_script();
    }

    /// Make the project's main pin a stub octoflow-gate release, which curl serves from the world, whose gate is the
    /// fake gate (octoflow_e2e::fakes::gate), and script its judgements, one per run of `--quality-gate local`, in
    /// order. Call it once, before the engine first runs.
    pub fn local_gate<J: Into<Value>>(&mut self, judgements: impl IntoIterator<Item = J>) {
        array_at(object_at(&mut self.script, "gate"), "judgements").extend(judgements.into_iter().map(Into::into));
        self.write_script();
        let root = self.root().to_string_lossy().into_owned();
        // The release is the same bytes in every world, as a run that leaves its job's download behind records it:
        // its gate names the fake by its shim on PATH, and tar and gzip write no time, owner or name of their own.
        let gate = self.write("gate-release/gate", "#!/bin/sh\nexec octoflow-gate \"$@\"\n");
        let runnable = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(&gate, runnable).unwrap_or_else(|e| panic!("making {gate} runnable: {e}"));
        let served = format!("{root}/gate.tar.gz");
        let pack = "tar -cf - --mtime=@0 --owner=0 --group=0 --numeric-owner -C \"$1\" gate | gzip -n > \"$2\"";
        let packed = Command::new("sh")
            .args(["-c", pack, "sh", &format!("{root}/gate-release"), &served])
            .status()
            .unwrap_or_else(|e| panic!("running tar: {e}"));
        assert!(packed.success(), "packing the stub release: {packed}");
        self.serve_gate("9.9.9", Path::new(&served));
        // The machine the release's gate is built for, whatever the scenarios run on.
        self.tool("uname", "echo 'Linux x86_64'");
    }

    /// Make the project's main pin version, released as tarball, an absolute path: ci/gate.pin names the tarball's
    /// sha256 and is committed and pushed, and curl, for any URL, writes the tarball where its -o says, so the engine's
    /// job downloads it from the world. Call it before the engine first runs.
    pub fn serve_gate(&self, version: &str, tarball: &Path) {
        let shown = tarball.display();
        let sum = Command::new("sha256sum").arg(tarball).output().unwrap_or_else(|e| panic!("running sha256sum: {e}"));
        assert!(sum.status.success(), "sha256sum {shown}: {}", String::from_utf8_lossy(&sum.stderr));
        let sha256 = String::from_utf8_lossy(&sum.stdout).split(' ').next().unwrap_or_default().to_string();
        self.tool(
            "curl",
            &format!(
                "while [ $# -gt 0 ]; do case $1 in -o) out=$2; shift ;; esac; shift; done\ncp -- {} \"$out\"",
                shlex_quote(&tarball.to_string_lossy())
            ),
        );
        self.write("project/ci/gate.pin", &format!("{version} {sha256}\n"));
        self.git(&self.project, &["add", "ci/gate.pin"]);
        self.git(&self.project, &["commit", "--quiet", "-m", "Pin the gate"]);
        self.git(&self.project, &["push", "--quiet", "origin", "main"]);
    }

    /// Make PyPI answer GET /pypi/<name>/json with answer, its JSON API's document; any other name is a 404.
    pub fn pypi_project(&mut self, name: &str, answer: Value) {
        object_at(&mut self.script, "pypi").insert(name.to_string(), answer);
        self.write_script();
    }

    /// Make gh's next `pr create` wait until release(hold).
    pub fn hold_pr_create(&mut self, hold: &str) {
        object_at(&mut self.script, "gh").insert("create_hold".into(), Value::from(hold));
        self.write_script();
    }

    /// Change what gh says of pull request n, the n-th the engine opened: state (OPEN, CLOSED or MERGED), closedAt,
    /// mergeable, isDraft.
    pub fn set_pr(&self, n: usize, fields: &[(&str, Value)]) {
        self.ledger.change(|state| {
            let Some(Value::Object(pr)) = object_at(state, "prs").get_mut(&n.to_string()) else {
                panic!("gh has opened no pull request {n}")
            };
            for (k, v) in fields {
                pr.insert(k.to_string(), v.clone());
            }
        });
    }

    /// Pull request n as gh holds it: base, head, title, body, isDraft, state, closedAt, mergeable.
    pub fn pr(&self, n: usize) -> Value {
        self.ledger
            .change(|state| object_at(state, "prs").get(&n.to_string()).cloned())
            .unwrap_or_else(|| panic!("gh has opened no pull request {n}"))
    }

    /// Let what waits on hold go on: an agent's action is done at herdr's next command and gh's pr create goes on.
    pub fn release(&self, hold: &str) {
        self.ledger.change(|state| array_at(state, "released").push(Value::from(hold)));
    }

    /// Wait until the engine waits on hold, at a point where it does nothing but poll until hold is released, so that
    /// what it did before is the same in every run: it polled the agent after prompting it, or started gh's pr create.
    pub fn wait_reached(&self, hold: &str) {
        self.wait_for(
            || self.ledger.change(|state| octoflow_e2e::holds(state, "reached", hold)),
            &format!("hold {hold} to be reached"),
        );
    }

    /// Poll condition until it is true; fails the scenario, naming what, after WAIT_TIMEOUT, and at once when a server's
    /// answer to the engine panicked (ServerFailure::check).
    pub fn wait_for(&self, mut condition: impl FnMut() -> bool, what: &str) {
        let deadline = Instant::now() + WAIT_TIMEOUT;
        while !condition() {
            self.servers.failure().check();
            assert!(Instant::now() <= deadline, "waited {WAIT_TIMEOUT:?} for {what}");
            sleep(WAIT_POLL);
        }
    }

    /// Write text to path, relative to the world's directory, making its directories; returns its full path.
    pub fn write(&self, path: &str, text: &str) -> String {
        let full = self.root().join(path);
        if let Some(dir) = full.parent() {
            fs::create_dir_all(dir).unwrap_or_else(|e| panic!("making {}: {e}", dir.display()));
        }
        fs::write(&full, text).unwrap_or_else(|e| panic!("writing {}: {e}", full.display()));
        full.to_string_lossy().into_owned()
    }

    /// write, with path relative to the engine's configuration directory (config_dir), as a user puts a workflow or
    /// prompt file there.
    pub fn write_config(&self, path: &str, text: &str) -> String {
        self.write(&format!("{}/{path}", config_dir()), text)
    }

    /// Commit files, path to text, on origin's main, as another developer's push would, without touching the project's
    /// checkout.
    pub fn push_to_origin(&self, files: &[(&str, &str)], message: &str) {
        let clone = self.root().join("tmp").join("pusher");
        if !clone.exists() {
            self.git(self.root(), &["clone", "--quiet", &self.origin.to_string_lossy(), &clone.to_string_lossy()]);
        }
        self.git(&clone, &["fetch", "--quiet", "origin"]);
        self.git(&clone, &["checkout", "--quiet", "-B", "main", "origin/main"]);
        for (path, text) in files {
            let full = clone.join(path);
            if let Some(dir) = full.parent() {
                fs::create_dir_all(dir).unwrap_or_else(|e| panic!("making {}: {e}", dir.display()));
            }
            fs::write(&full, text).unwrap_or_else(|e| panic!("writing {}: {e}", full.display()));
        }
        self.git(&clone, &["add", "--all"]);
        self.git(&clone, &["commit", "--quiet", "-m", message]);
        self.git(&clone, &["push", "--quiet", "origin", "main"]);
    }

    /// git args in cwd, as the harness, with the world's identity and fixed dates; its output. Fails the scenario when
    /// git fails.
    pub fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(cwd)
            .args(args)
            .env_clear()
            .envs(self.env(None))
            .output()
            .unwrap_or_else(|e| panic!("running git {args:?}: {e}"));
        assert!(
            out.status.success(),
            "git {args:?} in {} failed: {}",
            cwd.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// Add observed to the record under notes/key, normalized with the rest: what a scenario observed itself.
    pub fn note(&mut self, key: &str, observed: Value) {
        self.notes.insert(key.to_string(), observed);
    }

    // -- Running the engine ---------------------------------------------------

    /// Start the engine with args in the project, in a process group of its own, and return its number at once.
    /// Without output_recorded, the record keeps only its exit status: for output that differs from host to host, such
    /// as doctor's versions of git, which the scenario notes what it needs of.
    pub fn start(&mut self, args: &[&str], output_recorded: bool) -> usize {
        let n = self.invocations.len() + 1;
        let out_path = self.root().join("out").join(n.to_string());
        let stdout = fs::File::create(&out_path).unwrap_or_else(|e| panic!("making {}: {e}", out_path.display()));
        let stderr_path = err_path(&out_path);
        let stderr = fs::File::create(&stderr_path).unwrap_or_else(|e| panic!("making {}: {e}", stderr_path.display()));
        let process = Command::new(&self.engine)
            .args(args)
            .current_dir(&self.project)
            .env_clear()
            .envs(self.env(Some(n)))
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .process_group(0)
            .spawn()
            .unwrap_or_else(|e| panic!("starting {}: {e}", self.engine.display()));
        let pid = process.id();
        self.normalizer.pid(i64::from(pid), n);
        self.ledger.change(|state| object_at(state, "engines").insert(n.to_string(), Value::from(pid)));
        let args = args.iter().map(|a| (*a).to_string()).collect();
        let servers = self.servers.failure();
        self.invocations.push(Invocation {
            args,
            process,
            out_path,
            output_recorded,
            killed: false,
            exit: None,
            servers,
        });
        n
    }

    /// Run the engine with args, as start does with its output recorded, and wait for it to end.
    pub fn run(&mut self, args: &[&str]) -> usize {
        let n = self.start(args, true);
        self.invocation(n).wait();
        n
    }

    /// Invocation n, from 1.
    pub fn invocation(&mut self, n: usize) -> &mut Invocation {
        &mut self.invocations[n - 1]
    }

    /// The key of the n-th run the engine started in the project, by the order of their first herdr workspace; fails
    /// the scenario when there is none.
    pub fn run_key(&self, n: usize) -> String {
        let mut keys = Vec::new();
        for event in self.ledger.events() {
            let Some(command) = event.get("herdr").and_then(Value::as_array) else { continue };
            let words: Vec<&str> = command.iter().filter_map(Value::as_str).collect();
            let words = if words.first() == Some(&"--machine") { &words[2..] } else { &words[..] };
            if words.starts_with(&["workspace", "create"]) {
                let label = words.iter().position(|w| *w == "--label").map(|i| words[i + 1]).unwrap_or_default();
                keys.push(label.split_whitespace().next().unwrap_or_default().to_string());
            }
        }
        assert!(keys.len() >= n, "no run {n} in the project; workspaces were made for {keys:?}");
        keys.swap_remove(n - 1)
    }

    /// The saved state of the run with that key, as state.json holds it now.
    pub fn run_state(&self, key: &str) -> Value {
        let path = octoflow_e2e::run_dir(&self.project, key).join("state.json");
        serde_json::from_str::<Value>(&read_lossy(&path)).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    /// The environment of engine invocation n, or of the harness's own git for None: built afresh, so that nothing of
    /// the developer's own configuration reaches the engine. LLVM_PROFILE_FILE passes through, so that an engine built
    /// for coverage, as `cargo llvm-cov` runs this test, adds its profile to the test's rather than writing one into
    /// the project, where the record would find it.
    fn env(&self, n: Option<usize>) -> Vec<(String, String)> {
        let path = std::env::var("PATH").unwrap_or_default();
        let mut env = vec![
            ("PATH".to_string(), format!("{}:{path}", self.root().join("bin").display())),
            ("HOME".to_string(), self.root().join("home").display().to_string()),
            ("XDG_CONFIG_HOME".to_string(), self.root().join(CONFIG_HOME).display().to_string()),
            ("TMPDIR".to_string(), self.root().join("tmp").display().to_string()),
            ("LC_ALL".to_string(), "C.UTF-8".to_string()),
            ("TZ".to_string(), "UTC".to_string()),
            ("GIT_CONFIG_GLOBAL".to_string(), self.root().join("gitconfig").display().to_string()),
            ("GIT_CONFIG_NOSYSTEM".to_string(), "1".to_string()),
        ];
        let Some(n) = n else {
            env.push(("GIT_AUTHOR_DATE".to_string(), GIT_DATE.to_string()));
            env.push(("GIT_COMMITTER_DATE".to_string(), GIT_DATE.to_string()));
            return env;
        };
        env.push(("HERDR_ENV".to_string(), "1".to_string()));
        env.push((INVOCATION_VAR.to_string(), n.to_string()));
        match &self.gate_cache {
            Some(cache) => {
                env.push(("XDG_CACHE_HOME".to_string(), cache.display().to_string()));
                // The release is downloaded the way this host reaches GitHub, through its proxy and trusting its CAs,
                // as ci/fetch-gate.sh's curl on the same host would.
                let reach = [
                    "https_proxy",
                    "HTTPS_PROXY",
                    "no_proxy",
                    "NO_PROXY",
                    "SSL_CERT_FILE",
                    "SSL_CERT_DIR",
                    "CURL_CA_BUNDLE",
                ];
                env.extend(reach.iter().filter_map(|k| Some((k.to_string(), std::env::var(k).ok()?))));
            }
            None => env.extend(
                [
                    ("no_proxy", "127.0.0.1,localhost".to_string()),
                    ("https_proxy", self.servers.proxy_url.clone()),
                    ("SSL_CERT_FILE", self.root().join(PYPI_CA).display().to_string()),
                ]
                .map(|(k, v)| (k.to_string(), v)),
            ),
        }
        if let Ok(profile) = std::env::var("LLVM_PROFILE_FILE") {
            env.push(("LLVM_PROFILE_FILE".to_string(), profile));
        }
        env
    }

    // -- Making the world -------------------------------------------------------

    fn write_script(&self) {
        write_atomically(&self.root().join("script.json"), &Value::Object(self.script.clone()).to_string());
    }

    /// Shims of the fakes in bin/, and the harnesses' CLIs, each written by a child process; for why a child process
    /// writes them: `tool` in engine/src/host/tests.rs.
    fn make_bin(&self) {
        let root = shlex_quote(&self.root().to_string_lossy());
        let mut shims: Vec<(String, String)> = fakes()
            .iter()
            .map(|(name, fake)| ((*name).to_string(), format!("exec {} {root} \"$@\"", shlex_quote(fake))))
            .collect();
        // The harnesses' CLIs, which doctor looks for on PATH and reads the help of, and herdr would start: nothing
        // else runs them here. `<kind> --help` and `<kind> <subcommand> --help` print the help recorded for the
        // engine's unit tests, engine/tests/data/help/<kind>.txt and <kind>-<subcommand>.txt. `codex app-server`, which
        // doctor asks about herdr's hook, lists that hook as trusted, and ends when its input does, as codex's does.
        let helps = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/data/help");
        let helps = shlex_quote(&helps.to_string_lossy());
        let hooks = r#"{"id":"octoflow-hooks","result":{"data":[{"hooks":[{"command":"bash herdr-agent-state.sh session","trustStatus":"trusted"}]}]}}"#;
        shims.extend(HARNESS_NAMES.iter().map(|kind| {
            let body = format!(
                "case \"$1\" in --help) exec cat {helps}/{kind}.txt;; esac\n\
                 if [ \"$1\" = app-server ]; then\n\
                 while read -r asked; do case $asked in *hooks/list*) echo '{hooks}';; esac; done\nfi\n\
                 [ \"$2\" = --help ] && exec cat {helps}/{kind}-\"$1\".txt\nexit 0"
            );
            ((*kind).to_string(), body)
        }));
        for (program, body) in shims {
            self.tool(&program, &body);
        }
    }

    /// Put program in bin/, ahead of the system's on the engine's PATH: a sh script of body. Written by a child
    /// process, as make_bin says why.
    pub fn tool(&self, program: &str, body: &str) {
        let path = self.root().join("bin").join(program);
        let written = Command::new("sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&path)
            .arg(format!("#!/bin/sh\n{body}\n"))
            .status()
            .unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
        assert!(written.success(), "writing {}: {written}", path.display());
    }

    fn make_repositories(&self, files: &[(&str, &str)]) {
        let config = format!(
            "[user]\n\tname = {GIT_NAME}\n\temail = {GIT_EMAIL}\n[commit]\n\tgpgsign = false\n[init]\n\tdefaultBranch = main\n[advice]\n\tdetachedHead = false\n"
        );
        let path = self.root().join("gitconfig");
        fs::write(&path, config).unwrap_or_else(|e| panic!("writing {}: {e}", path.display()));
        self.git(self.root(), &["init", "--quiet", "--bare", "-b", "main", &self.origin.to_string_lossy()]);
        self.git(self.root(), &["init", "--quiet", "-b", "main", &self.project.to_string_lossy()]);
        for (path, text) in files {
            self.write(&format!("project/{path}"), text);
        }
        self.git(&self.project, &["add", "--all"]);
        self.git(&self.project, &["commit", "--quiet", "-m", "Start the parity project"]);
        self.git(&self.project, &["remote", "add", "origin", &self.origin.to_string_lossy()]);
        self.git(&self.project, &["push", "--quiet", "--set-upstream", "origin", "main"]);
    }

    // -- The record -------------------------------------------------------------

    /// What the scenario did, normalized: each invocation's arguments, exit status and output; per invocation, the
    /// commands herdr and gh got, in order, with state.json wherever it changed between them; the run directories'
    /// files; both repositories' refs, commits and working trees; and the scenario's notes. Output read by programs is
    /// kept whole, a human's only as its facts (octoflow_e2e::normalize::facts).
    ///
    /// Panics first when a server's answer to the engine panicked (ServerFailure::check), which the record would show only
    /// as what that made the engine do.
    pub fn record(&mut self) -> Value {
        self.servers.failure().check();
        let invocations: Vec<Value> = self.invocations.iter().map(invocation_record).collect();
        let events = self.events();
        let mut raw = octoflow_engine::json::object([
            ("invocations", Value::Array(invocations)),
            ("events", events),
            ("run_files", self.run_files()),
        ]);
        // repository orders refs by the runs' numbers, so the runs are learnt before it is called.
        self.normalizer.learn(&Value::Object(raw.clone()));
        raw.insert(
            "repositories".into(),
            object([("project", self.repository(&self.project)), ("origin", self.repository(&self.origin))]),
        );
        raw.insert("notes".into(), Value::Object(self.notes.clone()));
        let raw = Value::Object(raw);
        self.normalizer.learn(&raw);
        self.normalized(&raw)
    }

    fn normalized(&self, raw: &Value) -> Value {
        let normalizer = &self.normalizer;
        let Value::Object(mut out) = normalizer.json(raw, false, None) else { unreachable!("a record is an object") };
        if let Some(Value::Array(invocations)) = out.get_mut("invocations") {
            for inv in invocations {
                let Value::Object(inv) = inv else { continue };
                for stream in ["stdout", "stderr"] {
                    let key = format!("{stream}_facts");
                    if let Some(Value::String(text)) = inv.remove(&key) {
                        inv.insert(key, strings(&facts(&normalizer.text(&text, true))));
                    }
                }
            }
        }
        // Texts that word the clock's times, as the turns tables do.
        let raw_events = raw.get("events").and_then(Value::as_object).cloned().unwrap_or_default();
        let out_events = object_at(&mut out, "events");
        for (by, raw_list) in raw_events.iter() {
            let Some(Value::Array(list)) = out_events.get_mut(&normalizer.text(by, false)) else { continue };
            for (raw_event, event) in raw_list.as_array().into_iter().flatten().zip(list.iter_mut()) {
                if let (Some(stdin), Value::Object(event)) = (raw_event.get("stdin").and_then(Value::as_str), event) {
                    event.insert("stdin".into(), Value::String(normalizer.text(stdin, true)));
                }
            }
        }
        let raw_files = raw.get("run_files").and_then(Value::as_object).cloned().unwrap_or_default();
        let out_files = object_at(&mut out, "run_files");
        for (path, text) in raw_files.iter() {
            if path.ends_with("summary.md") {
                out_files.insert(
                    normalizer.text(path, false),
                    Value::String(normalizer.text(text.as_str().unwrap_or_default(), true)),
                );
            }
        }
        // What a scenario notes may word the clock's times too.
        out.insert("notes".into(), normalizer.json(&Value::Object(self.notes.clone()), true, None));
        Value::Object(out)
    }

    /// The ledger's events by invocation, each state.json parsed, and polls that repeated collapsed into one.
    fn events(&mut self) -> Value {
        let mut by: Object = Object::new();
        for event in self.ledger.events() {
            let Value::Object(mut event) = event else { continue };
            let who = event.remove("by").and_then(|b| b.as_str().map(str::to_string)).unwrap_or_default();
            if let Some(logged) = event.get("state").cloned() {
                let saved = serde_json::from_str::<Value>(str_at(&logged, "text"))
                    .unwrap_or_else(|e| panic!("a logged state: {e}"));
                // The fakes log a state only while its owner, if any, is a process of the invocation logging it.
                let owner_pid = saved.get("owner").and_then(|o| o.get("pid")).and_then(Value::as_i64);
                if let (Some(pid), Ok(n)) = (owner_pid, who.parse::<usize>()) {
                    self.normalizer.pid(pid, n);
                }
                event.insert(
                    "state".into(),
                    object([("path", octoflow_e2e::at(&logged, "path").clone()), ("saved", saved)]),
                );
            }
            array_at(&mut by, &who).push(Value::Object(event));
        }
        Value::Object(
            by.into_iter()
                .map(|(who, events)| (who, Value::Array(collapsed(events.as_array().cloned().unwrap_or_default()))))
                .collect(),
        )
    }

    /// Every file under the project's .octoflow-ai, but the worktrees, by its path there: each directory's files in
    /// name order, then its directories', as os.walk lists them.
    fn run_files(&self) -> Value {
        let top = self.project.join(".octoflow-ai");
        let mut files = Object::new();
        walk(&top, &top, &mut files);
        Value::Object(files)
    }

    /// The repository's refs in the order of their normalized names, every commit they reach, from the refs in that
    /// order and each commit's parents in order, and for a repository with a working tree, its worktrees' status and
    /// changed files.
    ///
    /// A ref named after a run holds its random key, so by their own names two runs' refs, and the numbers their
    /// commits get, would change places from one run of the scenario to the next. The normalizer must have learnt the
    /// runs before: a key it does not know sorts as it is.
    fn repository(&self, repo: &Path) -> Value {
        let lines = self.git(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]);
        let mut named: Vec<(&str, &str)> = lines.lines().filter_map(|line| line.split_once(' ')).collect();
        named.sort_by_cached_key(|(name, _)| self.normalizer.text(name, false));
        let symbolic = Command::new("git")
            .args(["-C", &repo.to_string_lossy(), "symbolic-ref", "--quiet", "HEAD"])
            .env_clear()
            .envs(self.env(None))
            .output()
            .unwrap_or_else(|e| panic!("running git symbolic-ref: {e}"));
        // --quiet: a HEAD that is no symbolic ref exits 1 and prints nothing; any other failure is the harness's.
        let head = match symbolic.status.code() {
            Some(0) => String::from_utf8_lossy(&symbolic.stdout).trim().to_string(),
            Some(1) => "detached".to_string(),
            _ => panic!("git symbolic-ref HEAD in {}: {}", repo.display(), String::from_utf8_lossy(&symbolic.stderr)),
        };
        let mut todo: Vec<String> = named.iter().map(|(_, sha)| sha.to_string()).collect();
        let mut commits: Object = Object::new();
        while !todo.is_empty() {
            let sha = todo.remove(0);
            if commits.contains_key(&sha) || self.git(repo, &["cat-file", "-t", &sha]).trim() != "commit" {
                continue;
            }
            let commit = self.commit(repo, &sha);
            let parents: Vec<String> = commit
                .get("parents")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_string))
                .collect();
            commits.insert(sha, commit);
            todo.splice(0..0, parents);
        }
        let mut out = octoflow_engine::json::object([
            ("head", Value::String(head)),
            ("refs", object(named.into_iter().map(|(name, sha)| (name, Value::from(sha))))),
            ("commits", Value::Array(commits.into_iter().map(|(_, c)| c).collect())),
        ]);
        if !repo.to_string_lossy().ends_with(".git") {
            out.insert("worktrees".into(), self.worktrees(repo));
        }
        Value::Object(out)
    }

    fn commit(&self, repo: &Path, sha: &str) -> Value {
        let parents: Vec<String> = self
            .git(repo, &["show", "--no-patch", "--format=%P", sha])
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let message = self.git(repo, &["show", "--no-patch", "--format=%an <%ae>%n%B", sha]);
        let (author, body) = message.split_once('\n').unwrap_or((&message, ""));
        let changes: Vec<String> = self
            .git(repo, &["diff-tree", "--root", "--no-commit-id", "-r", "--name-status", "-m", "--first-parent", sha])
            .lines()
            .map(str::to_string)
            .collect();
        let mut files = Object::new();
        for line in &changes {
            let (change, path) = line.split_once('\t').unwrap_or_else(|| panic!("a name-status line: {line}"));
            if change != "D" {
                files.insert(path.to_string(), Value::String(self.git(repo, &["show", &format!("{sha}:{path}")])));
            }
        }
        object([
            ("sha", Value::from(sha)),
            ("parents", strings(&parents)),
            ("author", Value::from(author)),
            ("message", Value::from(body)),
            ("changes", strings(&changes)),
            ("files", Value::Object(files)),
        ])
    }

    /// Each worktree of repo: its path, branch, status and the text of each file the status names.
    fn worktrees(&self, repo: &Path) -> Value {
        let mut out = Vec::new();
        let mut tree: IndexMap<String, String> = IndexMap::new();
        let listing = self.git(repo, &["worktree", "list", "--porcelain"]);
        for line in listing.lines().chain(std::iter::once("")) {
            if !line.is_empty() {
                let (name, text) = line.split_once(' ').unwrap_or((line, ""));
                tree.insert(name.to_string(), text.to_string());
                continue;
            }
            if tree.is_empty() {
                continue;
            }
            let path = tree.get("worktree").cloned().unwrap_or_default();
            let porcelain: Vec<String> = self
                .git(Path::new(&path), &["status", "--porcelain", "--untracked-files=all"])
                .lines()
                .map(str::to_string)
                .collect();
            let mut changed = Object::new();
            for entry in &porcelain {
                let name = entry.get(3..).unwrap_or_default();
                let full = Path::new(&path).join(name);
                if full.is_file() && !name.starts_with(".octoflow-ai/") {
                    changed.insert(name.to_string(), Value::String(read_lossy(&full)));
                }
            }
            out.push(object([
                ("path", Value::String(path)),
                ("branch", Value::String(tree.get("branch").cloned().unwrap_or_else(|| "detached".to_string()))),
                ("status", strings(&porcelain)),
                ("changed", Value::Object(changed)),
            ]));
            tree = IndexMap::new();
        }
        Value::Array(out)
    }
}

impl Drop for World {
    fn drop(&mut self) {
        for inv in &mut self.invocations {
            if inv.running() {
                inv.kill();
            }
        }
    }
}

fn invocation_record(inv: &Invocation) -> Value {
    let exit =
        if inv.killed { Value::from("killed") } else { inv.exit.map_or(Value::Null, |e| Value::from(i64::from(e))) };
    let mut record = octoflow_engine::json::object([("args", strings(&inv.args)), ("exit", exit)]);
    if !inv.output_recorded {
        return Value::Object(record);
    }
    if machine_read(&inv.args) {
        record.insert("stdout".into(), Value::String(inv.stdout()));
    } else {
        record.insert("stdout_facts".into(), Value::String(inv.stdout()));
    }
    record.insert("stderr_facts".into(), Value::String(inv.stderr()));
    Value::Object(record)
}

/// Whether the engine's standard output for args is read by a program, so that it must come out byte for byte: a
/// run's or resume's last line, list --json, metrics, serve's first line, and a workflow printed as a file.
fn machine_read(args: &[String]) -> bool {
    let words: Vec<&str> = args.iter().map(String::as_str).filter(|a| !a.starts_with('-')).collect();
    let command = words.first().copied().unwrap_or_default();
    ["run", "resume", "metrics", "serve"].contains(&command)
        || (command == "list" && args.iter().any(|a| a == "--json"))
        || (command == "workflows" && words.len() > 1)
}

/// events with each run of events that repeats the run just before it dropped, for runs of up to four: a poll the
/// engine repeats while it waits comes out once, however long the wait took.
fn collapsed(events: Vec<Value>) -> Vec<Value> {
    let mut out = events;
    let mut changed = true;
    while changed {
        changed = false;
        for k in 1..5 {
            let mut i = 0;
            while i + 2 * k <= out.len() {
                if out[i..i + k] == out[i + k..i + 2 * k] {
                    out.drain(i + k..i + 2 * k);
                    changed = true;
                } else {
                    i += 1;
                }
            }
        }
    }
    out
}

/// Add each file under dir to files, by its path relative to top, as os.walk lists them from top: the directory's
/// files in name order, then each subdirectory's in name order; top's worktrees directory, and directories reached by
/// a symbolic link, left out.
fn walk(top: &Path, dir: &Path, files: &mut Object) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut names: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    names.sort();
    let (dirs, plain): (Vec<_>, Vec<_>) = names.into_iter().partition(|p| p.is_dir());
    for path in plain {
        let relative = path.strip_prefix(top).expect("below top").to_string_lossy().into_owned();
        files.insert(relative, Value::String(read_lossy(&path)));
    }
    for path in dirs {
        let linked = fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink());
        if linked || (dir == top && path.file_name().is_some_and(|n| n == "worktrees")) {
            continue;
        }
        walk(top, &path, files);
    }
}

/// The full path of program on PATH, if any.
fn find_on_path(program: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")?.to_str()?.split(':').map(|dir| Path::new(dir).join(program)).find(|p| p.is_file())
}

/// The refs of two runs, and the commits they reach, are recorded in the order the runs were learnt, though the first
/// run's key sorts after the second's.
#[test]
fn refs_and_commits_follow_the_runs_not_their_random_keys() {
    let mut w = World::new("refs_by_run", &crate::engine::binary());
    w.normalizer.learn(&Value::from("20260101-120000-ffffff then 20260101-120001-000000"));
    let commit = |message: &str| {
        w.git(&w.project, &["commit", "--quiet", "--allow-empty", "-m", message]);
        w.git(&w.project, &["rev-parse", "HEAD"]).trim().to_string()
    };
    let (first, second) = (commit("first run"), commit("second run"));
    w.git(&w.project, &["reset", "--quiet", "--hard", "HEAD~2"]);
    w.git(&w.project, &["update-ref", "refs/orchestrator/ffffff/round/1", &first]);
    w.git(&w.project, &["update-ref", "refs/orchestrator/000000/round/1", &second]);
    let recorded = w.repository(&w.project);
    let refs = recorded.get("refs").and_then(Value::as_object).expect("the refs");
    let of_runs: Vec<&str> = refs.keys().map(String::as_str).filter(|r| r.starts_with("refs/orchestrator/")).collect();
    assert_eq!(of_runs, ["refs/orchestrator/ffffff/round/1", "refs/orchestrator/000000/round/1"]);
    let commits = recorded.get("commits").and_then(Value::as_array).expect("the commits");
    let shas: Vec<&str> = commits.iter().map(|c| str_at(c, "sha")).collect();
    let at = |sha: &str| shas.iter().position(|s| *s == sha).expect("a run's commit is recorded");
    assert!(at(&first) < at(&second), "{shas:?}");
}

/// A world dropped while its engine waits on an agent kills the engine and every process below it.
#[test]
fn a_dropped_world_leaves_nothing_of_its_engine_running() {
    let mut w = World::new("world_dropped", &crate::engine::binary());
    let spec = object([("write", object([("spec.md", Value::from("# A spec\n"))])), ("hold", Value::from("spec"))]);
    w.agent("spec", [spec]);
    let n = w.start(&["run", "--", "A task"], true);
    w.wait_reached("spec");
    // What is below the engine while it polls the held agent: often nothing but the engine itself.
    let engine = procs::descendants(w.invocation(n).pid()).expect("listing the engine's processes");
    drop(w);
    // A process killed ends soon after, not at once: the drop waits for the engine alone.
    let deadline = Instant::now() + Duration::from_secs(5);
    let running = || -> Vec<i32> {
        engine.iter().copied().filter(|&p| !procs::ended(p).expect("reading a process's stat")).collect()
    };
    while !running().is_empty() && Instant::now() < deadline {
        sleep(WAIT_POLL);
    }
    let left = running();
    assert!(left.is_empty(), "still running 5 s after the drop: {left:?}");
}
