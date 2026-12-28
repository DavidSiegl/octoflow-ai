//! Host's operations on a real machine, against real git in temporary repositories, with gh, date and ssh played by
//! scripts on the Host's PATH.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;

use super::saved_runs::parsed_run_states;
use super::*;
use crate::constants::{GIT_PATHSPEC_ENV, GIT_REPOSITORY_ENV, METRICS_FILE, PROOF_COPIES_DIR, SUMMARY_FILE};
use crate::interrupt::Interrupt;
use crate::state::RunState;
use crate::test_support::{ended, oracle, raise_once_written, until_told, TempDir, HEARS_SIGINT};

/// A token-shaped string, built so that no scanner takes this file for a leak.
pub(crate) const FAKE_TOKEN: &str = concat!("ghp_", "Zq7Zq7Zq7Zq7", "Zq7Zq7Zq7Zq7", "Zq7Zq7Zq7Zq7");

// -- What the tests share --------------------------------------------------------------------------------------------

/// The engine's environment, with dir first on PATH and each of set given: what a test's Host starts its commands in.
pub(crate) fn environment(dir: Option<&str>, set: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    let mut vars: Vec<(OsString, OsString)> =
        std::env::vars_os().filter(|(k, _)| !set.iter().any(|(name, _)| k == name)).collect();
    if let Some(dir) = dir {
        let path = std::env::var("PATH").unwrap_or_default();
        vars.retain(|(k, _)| k != "PATH");
        vars.push(("PATH".into(), format!("{dir}:{path}").into()));
    }
    vars.extend(set.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))));
    vars
}

/// A Host on this machine whose commands find the tools in dir first.
pub(crate) fn host_with_tools(dir: &str) -> ProcessHost {
    ProcessHost::in_environment(environment(Some(dir), &[]).into_iter(), &Interrupt::new())
}

/// Write an executable script named name into dir, making dir first.
///
/// The script is written by a child process, so that the test's own process never has it open for writing: a test
/// thread that forks inherits every descriptor this process has open, until its child execs, and while any process
/// holds the file open for writing, executing it fails with ETXTBSY, "Text file busy". The other crates' script writers
/// (`Dir::tool` in engine/tests/program.rs, `World::make_bin` in engine/e2e, `put_executable` in ui/src-tauri) do the
/// same for this reason and point here.
pub(crate) fn tool(dir: &str, name: &str, script: &str) {
    std::fs::create_dir_all(dir).expect("the tools' directory");
    let path = format!("{dir}/{name}");
    let written = std::process::Command::new("sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh", &path, script])
        .status()
        .unwrap_or_else(|e| panic!("writing the script {path}: {e}"));
    assert!(written.success(), "writing the script {path}: {written}");
}

/// Write text to the file at path, making its directories.
pub(crate) fn put(path: &str, text: &str) {
    if let Some((dir, _)) = path.rsplit_once('/') {
        std::fs::create_dir_all(dir).expect("the file's directory");
    }
    std::fs::write(path, text).expect("the file");
}

/// The text of the file at path.
pub(crate) fn read(path: &str) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// Set the file's modification time, in seconds since the epoch.
pub(crate) fn set_mtime(path: &str, seconds: i64) {
    let out = std::process::Command::new("touch").args(["-d", &format!("@{seconds}"), path]).output().expect("touch");
    assert!(out.status.success(), "touch {path}: {}", String::from_utf8_lossy(&out.stderr));
}

/// A git repository of its own, on branch main, configured to commit as `t <t@example.com>` unsigned whatever the
/// user's git configuration says; its base commit holds base_files unless they are none.
pub(crate) struct Repo {
    /// Holds the repository and outside; removes both when dropped.
    pub _tmp: TempDir,
    /// The repository's top level.
    pub path: String,
    /// An empty directory that is not inside the repository, for what a test keeps out of the tree.
    pub outside: String,
    /// The Host the tests run git through.
    pub host: ProcessHost,
    /// The base commit; None when base_files are none.
    pub base: Option<String>,
}

impl Repo {
    pub fn new(base_files: &[(&str, &str)]) -> Repo {
        Repo::with_host(base_files, ProcessHost::local(&Interrupt::new()))
    }

    /// new, with host as the Host.
    pub fn with_host(base_files: &[(&str, &str)], host: ProcessHost) -> Repo {
        let tmp = TempDir::new();
        let (path, outside) = (tmp.join("repo"), tmp.join("outside"));
        std::fs::create_dir_all(&outside).expect("outside");
        host.git(&tmp.path(), &["init", "--quiet", "-b", "main", &path]).expect("git init");
        let mut repo = Repo { _tmp: tmp, path, outside, host, base: None };
        for (key, value) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
            repo.git(&["config", key, value]);
        }
        if !base_files.is_empty() {
            repo.base = Some(repo.commit(base_files, "base"));
        }
        repo
    }

    /// git args in the repository's standard output; panics when git fails.
    pub fn git(&self, args: &[&str]) -> String {
        self.host.git(&self.path, args).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Write text to name, relative to the repository.
    pub fn put(&self, name: &str, text: &str) {
        put(&format!("{}/{name}", self.path), text);
    }

    /// Put files, then commit every change in the working tree with message; the new commit.
    pub fn commit(&self, files: &[(&str, &str)], message: &str) -> String {
        for (name, text) in files {
            self.put(name, text);
        }
        self.git(&["add", "-A"]);
        self.git(&["commit", "--quiet", "-m", message]);
        self.git(&["rev-parse", "HEAD"]).trim().to_string()
    }

    pub fn base(&self) -> &str {
        self.base.as_deref().expect("a base commit")
    }
}

/// Commit a submodule at lib to the branch checked out in repo, and have tree, a linked worktree of it at an earlier
/// commit, hold that submodule's repository as if it had been initialised there: a clone without its files' contents,
/// whose origin is at url. A git in tree that goes into the submodule for that commit asks url for them. Returns the commit.
pub(crate) fn commit_partial_submodule(repo: &Repo, tree: &str, url: &str) -> String {
    let library = Repo::new(&[("l.txt", "l\n")]);
    library.git(&["config", "uploadpack.allowFilter", "true"]);
    repo.put(".gitmodules", "[submodule \"lib\"]\n\tpath = lib\n\turl = /nowhere\n");
    repo.git(&["add", ".gitmodules"]);
    repo.git(&["update-index", "--add", "--cacheinfo", "160000", library.base(), "lib"]);
    repo.git(&["commit", "--quiet", "-m", "a submodule"]);
    repo.git(&["config", "submodule.lib.active", "true"]);
    // As git leaves one that is not initialised, here in repo's own checkout; a fetch refuses one without it.
    std::fs::create_dir(format!("{}/lib", repo.path)).unwrap();

    let git_dir = repo.git(&["-C", tree, "rev-parse", "--absolute-git-dir"]);
    let modules = format!("{}/modules/lib", git_dir.trim());
    repo.git(&["clone", "--quiet", "--bare", "--filter=blob:none", &format!("file://{}", library.path), &modules]);
    for args in [
        &["config", "core.bare", "false"][..],
        &["config", "core.worktree", &format!("{tree}/lib")],
        &["remote", "set-url", "origin", url],
    ] {
        repo.host.git(&modules, args).unwrap();
    }
    repo.git(&["rev-parse", "HEAD"]).trim().to_string()
}

/// An ssh played by a script on the Host's PATH: it records each call's arguments, one file per call, NUL-separated,
/// and runs the command it was given with sh, here, as sshd would run it there. With FAKE_SSH_REFUSES_SHARED set in
/// the host's environment it fails a call that shares a connection (ControlMaster=auto) as OpenSSH 10.0's client does
/// when the server refuses the master another session (MaxSessions), running nothing. As sshd, it hands on none of
/// what a ProcessHost sets for git in ssh's own environment.
pub(crate) struct FakeSsh {
    /// Holds bin/, whose ssh is the fake and whose other tools the remote host finds first on PATH.
    pub dir: TempDir,
    pub host: ProcessHost,
}

impl FakeSsh {
    /// A host over this fake ssh to remote-host, in the engine's environment with set added.
    pub fn new(set: &[(&str, &str)]) -> FakeSsh {
        let dir = TempDir::new();
        let bin = dir.join("bin");
        tool(
            &bin,
            "ssh",
            "#!/bin/sh\nd=$(dirname \"$0\")/calls; mkdir -p \"$d\"; n=$(ls \"$d\" | wc -l)\n\
             for a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$d/$n\"\n\
             case \"$*\" in *ControlMaster=auto*) if [ -n \"$FAKE_SSH_REFUSES_SHARED\" ]; then\n\
             echo 'mux_client_request_session: session request failed: Session open refused by peer' >&2; exit 255; fi;; esac\n\
             unset GIT_NO_REPLACE_OBJECTS GIT_GRAFT_FILE\neval \"last=\\${$#}\"\nexec sh -c \"$last\"\n",
        );
        let host = ProcessHost::in_environment(environment(Some(&bin), set).into_iter(), &Interrupt::new())
            .over_ssh("remote-host");
        FakeSsh { dir, host }
    }

    /// The arguments of each call of ssh, in order.
    pub fn calls(&self) -> Vec<Vec<String>> {
        let dir = self.dir.join("bin/calls");
        let n = std::fs::read_dir(&dir).map(|d| d.count()).unwrap_or(0);
        (0..n)
            .map(|i| {
                let bytes = std::fs::read(format!("{dir}/{i}")).expect("a call");
                let text = String::from_utf8(bytes).expect("UTF-8 arguments");
                std::iter::once("ssh").chain(text.split_terminator('\0')).map(String::from).collect()
            })
            .collect()
    }

    /// The remote command of the last call as the Host was given it: without the env that every one starts with, and
    /// what a git command has besides (TRUE_PARENTS).
    fn last_command(&self) -> String {
        let command = self.last().pop().expect("a command");
        let settings = "env GIT_NO_REPLACE_OBJECTS=1 ";
        let command = command.strip_prefix(settings).unwrap_or_else(|| panic!("{command}"));
        let of_git = "GIT_GRAFT_FILE=/dev/null/grafts git -c core.commitGraph=false \
                      -c pack.useBitmaps=false -c gc.auto=0 -c maintenance.auto=false ";
        command.strip_prefix(of_git).map_or(command.to_string(), |args| format!("git {args}"))
    }

    /// The arguments of the last call.
    fn last(&self) -> Vec<String> {
        self.calls().pop().expect("ssh was called")
    }
}

/// An HTTP server on this machine that asks for a login and refuses each, by its `host:port`. It answers until the
/// tests' process ends.
pub(crate) fn refusing_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("its address").to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("a connection");
            let mut lines = BufReader::new(stream.try_clone().expect("the connection")).lines();
            while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
            let refused = "HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"\r\n\
                           Content-Length: 0\r\nConnection: close\r\n\r\n";
            // A git that hung up has its answer.
            let _ = stream.write_all(refused.as_bytes());
        }
    });
    address
}

/// A Host on this machine whose git asks no one for a login, and has for ssh a script, written into bin, that refuses
/// each as OpenSSH does, naming the login and the host.
pub(crate) fn host_refused_by_ssh(bin: &str) -> ProcessHost {
    let ssh = "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\nwhile [ $# -gt 2 ]; do shift; done\n\
               echo \"$1: Permission denied (publickey,password).\" >&2\nexit 255\n";
    tool(bin, "ssh", ssh);
    let set = [
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GIT_ASKPASS", ""),
        ("SSH_ASKPASS", ""),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "credential.helper"),
        ("GIT_CONFIG_VALUE_0", ""),
        ("no_proxy", "127.0.0.1"),
    ];
    ProcessHost::in_environment(environment(Some(bin), &set).into_iter(), &Interrupt::new())
}

/// ["ssh", "-o", "BatchMode=yes"], the start of every command over SSH, before the sharing options.
const SSH: [&str; 3] = ["ssh", "-o", "BatchMode=yes"];

// -- Commands, files and times, here and over SSH --------------------------------------------------------------------

#[test]
fn ssh_wraps_command() {
    let home = TempDir::new();
    std::fs::create_dir_all(home.join("proj")).unwrap();
    let ssh = FakeSsh::new(&[("HOME", &home.path())]);
    let cwd = ssh.host.resolve_dir("~/proj").unwrap();
    assert_eq!(cwd, std::fs::canonicalize(home.join("proj")).unwrap().to_str().unwrap());
    let argv = ssh.last();
    assert_eq!(argv[..3], SSH);
    assert_eq!(argv[argv.len() - 2], "remote-host");
    assert!(argv[argv.len() - 1].contains("\"$HOME$1\""), "{argv:?}");
    assert!(argv[argv.len() - 1].ends_with(" _ /proj"), "{argv:?}");
}

#[test]
fn commands_over_ssh_share_one_connection_through_a_private_directory() {
    let ssh = FakeSsh::new(&[]);
    ssh.host.run(&["true"], None, DEFAULT_TIMEOUT).unwrap();
    ssh.host.run(&["true"], None, DEFAULT_TIMEOUT).unwrap();
    let [first, second] = <[Vec<String>; 2]>::try_from(ssh.calls()).unwrap();
    assert_eq!(first, second);
    let options = &first[3..first.len() - 2];
    let path = options[5].strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap();
    let mut expected = vec![];
    for option in ["ControlMaster=auto", "ControlPersist=60", &format!("ControlPath={path}/%C")]
        .into_iter()
        .chain(["ServerAliveInterval=10", "ServerAliveCountMax=3"])
    {
        expected.extend(["-o".to_string(), option.to_string()]);
    }
    assert_eq!(options, expected);
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o7777, 0o700);
    // The last of the hosts that share the directory removes it.
    let copy = ssh.host.clone();
    drop(ssh);
    assert!(std::path::Path::new(path).exists());
    drop(copy);
    assert!(!std::path::Path::new(path).exists());
}

#[test]
fn a_command_the_server_refuses_on_the_shared_connection_runs_again_unshared_as_do_the_next() {
    let ssh = FakeSsh::new(&[("FAKE_SSH_REFUSES_SHARED", "1")]);
    let ran = ssh.host.run(&["echo", "hi"], None, DEFAULT_TIMEOUT).unwrap();
    assert_eq!((ran.status, ran.stdout.as_str()), (0, "hi\n"));
    ssh.host.over_ssh("remote-host").run(&["true"], None, DEFAULT_TIMEOUT).unwrap();
    let unshared = ["-o", "ControlMaster=no", "-o", "ControlPath=none"].map(String::from).to_vec();
    let calls = ssh.calls();
    assert!(calls[0].iter().any(|a| a == "ControlMaster=auto"), "{calls:?}");
    // On a connection of its own, also where the user's ssh_config would share one.
    for call in &calls[1..] {
        assert_eq!(call[SSH.len()..call.len() - 2], unshared, "{calls:?}");
    }
    assert_eq!(calls.len(), 3);
    assert_eq!(ssh.host.ssh_sharing_options(), unshared);
}

#[test]
fn a_command_failing_with_255_for_another_reason_is_not_run_again() {
    let ssh = FakeSsh::new(&[]);
    let refused = "echo 'ssh: connect to host remote-host port 22: Connection refused' >&2; exit 255";
    let ran = ssh.host.run(&["sh", "-c", refused], None, DEFAULT_TIMEOUT).unwrap();
    assert_eq!(ran.status, 255);
    assert_eq!(ssh.calls().len(), 1);
    assert!(!ssh.host.ssh_sharing_options().is_empty());
}

/// A short directory under /tmp, for an XDG_RUNTIME_DIR whose control sockets' paths ssh accepts.
fn runtime_dir() -> String {
    let made = std::process::Command::new("mktemp").args(["-d", "/tmp/o-XXXXXX"]).output().expect("mktemp");
    String::from_utf8(made.stdout).unwrap().trim().to_string()
}

#[test]
fn a_control_directory_that_has_gone_is_made_again() {
    let runtime = runtime_dir();
    let ssh = FakeSsh::new(&[("XDG_RUNTIME_DIR", &runtime)]);
    let first = ssh.host.ssh_sharing_options()[5].clone();
    assert!(first.starts_with(&format!("ControlPath={runtime}/octoflow-ssh-")), "{first}");
    let dir = first.strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap().to_string();
    std::fs::remove_dir_all(&dir).unwrap();
    let again = ssh.host.ssh_sharing_options()[5].clone();
    assert_ne!(first, again);
    let made = again.strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap().to_string();
    assert!(std::path::Path::new(&made).is_dir());
    drop(ssh);
    std::fs::remove_dir_all(&runtime).unwrap();
}

#[test]
fn a_control_directory_others_could_use_is_replaced() {
    let runtime = runtime_dir();
    let ssh = FakeSsh::new(&[("XDG_RUNTIME_DIR", &runtime)]);
    let first = ssh.host.ssh_sharing_options()[5].clone();
    let dir = first.strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap().to_string();
    // Readable by its group: no longer private.
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o740)).unwrap();
    let second = ssh.host.ssh_sharing_options()[5].clone();
    assert_ne!(second, first);
    let dir = second.strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap().to_string();
    // A name another could make again, as a link.
    std::fs::remove_dir_all(&dir).unwrap();
    std::os::unix::fs::symlink(&runtime, &dir).unwrap();
    assert!(!ssh.host.ssh_sharing_options()[5].contains(&dir));
    std::fs::remove_file(&dir).unwrap();
    std::fs::remove_dir_all(first.strip_prefix("ControlPath=").unwrap().strip_suffix("/%C").unwrap()).ok();
    drop(ssh);
    std::fs::remove_dir_all(&runtime).unwrap();
}

#[test]
fn an_unusable_runtime_directory_falls_back_to_tmp() {
    let runtime = TempDir::new();
    let spaced = runtime.join("my dir");
    std::fs::create_dir_all(&spaced).unwrap();
    for place in [runtime.join("missing"), spaced, "/tmp/\"".to_string(), String::new()] {
        let ssh = FakeSsh::new(&[("XDG_RUNTIME_DIR", &place)]);
        assert!(ssh.host.ssh_sharing_options()[5].starts_with("ControlPath=/tmp/octoflow-ssh-"), "{place}");
    }
}

#[test]
fn read_missing_file() {
    let d = TempDir::new();
    assert_eq!(ProcessHost::local(&Interrupt::new()).read(&d.join("spec.md")).unwrap(), None);
    // A directory is no file either.
    assert_eq!(ProcessHost::local(&Interrupt::new()).read(&d.path()).unwrap(), None);
}

#[test]
fn exists_finds_a_file_a_directory_or_a_dangling_link() {
    let (d, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    assert!(host.exists(&d.path()).unwrap());
    assert!(!host.exists(&d.join("runs")).unwrap());
    put(&d.join("runs/a/state.json"), "{}");
    assert!(host.exists(&d.join("runs/a")).unwrap() && host.exists(&d.join("runs/a/state.json")).unwrap());
    std::os::unix::fs::symlink(d.join("nowhere"), d.join("link")).unwrap();
    assert!(host.exists(&d.join("link")).unwrap());
}

#[test]
fn create_new_makes_a_file_only_where_nothing_is() {
    let (d, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let path = d.join("forget.lock");
    assert!(host.create_new(&path, "first\n").unwrap());
    assert!(!host.create_new(&path, "second\n").unwrap());
    assert_eq!(host.read(&path).unwrap().as_deref(), Some("first\n"));
    // A dangling link is something there too.
    std::os::unix::fs::symlink(d.join("nowhere"), d.join("link")).unwrap();
    assert!(!host.create_new(&d.join("link"), "x").unwrap());
    assert!(!std::path::Path::new(&d.join("nowhere")).exists());
    // A missing directory is not made.
    let e = host.create_new(&d.join("missing/forget.lock"), "x").unwrap_err();
    assert!(e.0.starts_with(&format!("making {}: ", d.join("missing/forget.lock"))), "{e}");
    assert!(!host.exists(&d.join("missing")).unwrap());
}

#[test]
fn touch_sets_a_files_mtime_to_now_and_makes_none() {
    let (d, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let path = d.join("forget.lock");
    put(&path, "held");
    let old = std::fs::File::options().write(true).open(&path).unwrap();
    old.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
    assert_eq!(host.mtime(&path).unwrap(), 1_000_000);
    host.touch(&path).unwrap();
    assert!(host.now().unwrap() - host.mtime(&path).unwrap() < 60);
    host.touch(&d.join("gone")).unwrap();
    assert!(!host.exists(&d.join("gone")).unwrap());
}

#[test]
fn read_failure_raises() {
    let d = TempDir::new();
    let path = d.join("spec.md");
    put(&path, "secret");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&path).is_ok() {
        return; // Run as root, which reads any file.
    }
    let e = ProcessHost::local(&Interrupt::new()).read(&path).unwrap_err();
    assert_eq!(e.0, format!("reading {path}: cat: {path}: Permission denied"));
}

/// A gh on PATH that writes its arguments, its working directory and its input beside itself, and prints what the
/// file `prints-SUBCOMMAND` there holds (SUBCOMMAND its first argument, as `prints-api`), or with none the file
/// `prints`, exiting with the status the file `status-SUBCOMMAND` holds, or with none the file `status`.
fn fake_gh(bin: &str) {
    tool(
        bin,
        "gh",
        "#!/bin/sh\nd=$(dirname \"$0\")\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done > \"$d/gh-argv\"\n\
         pwd > \"$d/gh-cwd\"\ncat > \"$d/gh-input\"\ncat \"$d/prints-$1\" 2>/dev/null || cat \"$d/prints\" 2>/dev/null\n\
         cat \"$d/says\" >&2 2>/dev/null\nexit $(cat \"$d/status-$1\" 2>/dev/null || cat \"$d/status\" 2>/dev/null || echo 0)\n",
    );
}

/// The arguments the fake gh in bin got last.
fn gh_argv(bin: &str) -> Vec<String> {
    read(&format!("{bin}/gh-argv")).split_terminator('\0').map(String::from).collect()
}

/// gh as it resolves a remote: it names the ones it sees, and answers only for one on github.com.
const GH_RESOLVING_REMOTES: &str = "#!/bin/sh\nd=$(dirname \"$0\")\npwd > \"$d/gh-cwd\"\n\
     git remote -v > \"$d/remotes\" || exit\necho \"$*\" > \"$d/gh-args\"\n\
     grep -q github.com \"$d/remotes\" && echo '{\"url\": \"https://github.com/o/r\"}' && exit\n\
     echo 'none of the git remotes configured for this repository point to a known GitHub host.' >&2; exit 1\n";

#[test]
fn github_repository_shows_gh_the_remote_alone() {
    let ssh = FakeSsh::new(&[]);
    let bin = ssh.dir.join("bin");
    tool(&bin, "gh", GH_RESOLVING_REMOTES);
    let url = "git@github.com:o/r it's.git";
    assert_eq!(ssh.host.github_repository(url).unwrap().as_deref(), Some("https://github.com/o/r"));
    assert_eq!(read(&format!("{bin}/gh-args")).trim(), "repo view --json url");
    assert_eq!(
        read(&format!("{bin}/remotes")).lines().collect::<Vec<_>>(),
        [format!("origin\t{url} (fetch)"), format!("origin\t{url} (push)")]
    );
    // The repository it was asked in is gone.
    assert!(!std::path::Path::new(read(&format!("{bin}/gh-cwd")).trim()).exists());
    assert_eq!(ssh.host.github_repository("/srv/origin.git").unwrap(), None);
    tool(
        &bin,
        "gh",
        "#!/bin/sh\necho \"GraphQL: Could not resolve to a Repository with the name 'o/r'.\" >&2; exit 1\n",
    );
    assert_eq!(ssh.host.github_repository(url).unwrap(), None);
}

#[test]
fn github_repository_works_under_the_users_git_configuration() {
    let dir = TempDir::new();
    let config = dir.join("gitconfig");
    std::fs::write(&config, "[safe]\n\tbareRepository = explicit\n").unwrap();
    // A configuration already in the environment stays, as a safe.directory given so must.
    let ssh = FakeSsh::new(&[
        ("GIT_CONFIG_GLOBAL", &config),
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "remote.other.url"),
        ("GIT_CONFIG_VALUE_0", "/srv/other.git"),
    ]);
    let bin = ssh.dir.join("bin");
    tool(&bin, "gh", GH_RESOLVING_REMOTES);
    assert!(ssh.host.github_repository("https://github.com/o/r.git").unwrap().is_some());
    let remotes = read(&format!("{bin}/remotes"));
    assert!(remotes.contains("other\t/srv/other.git (fetch)"), "{remotes}");
}

#[test]
fn github_repository_passes_no_credential_in_a_commands_arguments() {
    let ssh = FakeSsh::new(&[]);
    tool(&ssh.dir.join("bin"), "gh", GH_RESOLVING_REMOTES);
    ssh.host.github_repository("https://x-access-token:hunter2@github.com/o/r.git").unwrap();
    assert!(!ssh.calls().concat().concat().contains("hunter2"));
}

#[test]
fn github_repository_shows_no_login_that_gh_quotes() {
    let ssh = FakeSsh::new(&[]);
    for (status, url) in [(1, "https://user:s3cret/r.git"), (4, "https://s3cret@github.com/o/r.git")] {
        let gh =
            format!("#!/bin/sh\necho \"error connecting to $(git config remote.origin.url)\" >&2; exit {status}\n");
        tool(&ssh.dir.join("bin"), "gh", &gh);
        let e = OrchestratorError::from(ssh.host.github_repository(url).unwrap_err()).0;
        assert!(
            e.contains("error connecting to; ") && e.contains("the rest is left out") && !e.contains("s3cret"),
            "{e}"
        );
    }
}

/// git applies the settings to the URL once more in the repository made for gh.
#[test]
fn github_repository_shows_no_login_that_a_setting_makes_of_the_url() {
    let settings = TempDir::new();
    put(&settings.join("gitconfig"), "[url \"https://user:\"]\n\tinsteadOf = a:\n");
    let ssh = FakeSsh::new(&[("GIT_CONFIG_GLOBAL", &settings.join("gitconfig"))]);
    tool(&ssh.dir.join("bin"), "gh", "#!/bin/sh\necho \"error connecting to $(git remote -v)\" >&2; exit 1\n");
    let e = OrchestratorError::from(ssh.host.github_repository("a:s3cret/r.git").unwrap_err()).0;
    assert!(e.contains("error connecting to; the rest is left out") && !e.contains("s3cret"), "{e}");
}

#[test]
fn github_repository_tells_a_lookup_without_an_answer_from_a_gh_that_cannot_give_one() {
    let ssh = FakeSsh::new(&[]);
    let bin = ssh.dir.join("bin");
    let lookup = || ssh.host.github_repository("git@github.com:o/r.git").unwrap_err();
    for (gh, why) in [
        ("#!/bin/sh\necho 'error connecting to api.github.com' >&2; exit 1\n", "error connecting to api.github.com"),
        ("#!/bin/sh\necho '{}'\n", "gh repo view printed \"{}\""),
    ] {
        tool(&bin, "gh", gh);
        let e = lookup();
        assert!(
            matches!(&e, GhError::Failed(e) if e.0.starts_with(ORIGIN_LOOKUP_FAILED) && e.0.contains(why)),
            "{e:?}"
        );
    }
    tool(&bin, "gh", "#!/bin/sh\necho 'run gh auth login' >&2; exit 4\n");
    let e = lookup();
    assert!(
        matches!(&e, GhError::Unusable(e) if e.0.ends_with("run gh auth login") && !e.0.contains(ORIGIN_LOOKUP_FAILED)),
        "{e:?}"
    );
}

#[test]
fn create_pr_runs_gh_in_the_project() {
    let project = TempDir::new();
    let ssh = FakeSsh::new(&[]);
    let bin = ssh.dir.join("bin");
    fake_gh(&bin);
    put(&format!("{bin}/prints"), "Creating pull request\nhttps://github.com/o/r/pull/7\n");
    let cwd = project.path();
    let url = ssh.host.create_pr(&cwd, "main", "orchestrator/x", "Title", "body", true).unwrap();
    assert_eq!(url, "https://github.com/o/r/pull/7");
    let remote = ssh.last().pop().unwrap();
    assert!(remote.contains(&format!("_ {cwd} gh pr create --base main --head orchestrator/x")), "{remote}");
    assert!(remote.ends_with("--body-file - --draft"), "{remote}");
    assert_eq!(read(&format!("{bin}/gh-input")), "body");
    assert_eq!(read(&format!("{bin}/gh-cwd")).trim(), std::fs::canonicalize(&cwd).unwrap().to_str().unwrap());
    assert_eq!(
        gh_argv(&bin),
        [
            "pr",
            "create",
            "--base",
            "main",
            "--head",
            "orchestrator/x",
            "--title",
            "Title",
            "--body-file",
            "-",
            "--draft"
        ]
    );
    // Printing nothing is no pull request.
    put(&format!("{bin}/prints"), "\n");
    let e = ssh.host.create_pr(&cwd, "main", "orchestrator/x", "Title", "body", false).unwrap_err();
    assert_eq!(e.0, "gh pr create printed no URL for orchestrator/x");
    assert_eq!(gh_argv(&bin).last().unwrap(), "-");
}

#[test]
fn a_branch_name_is_what_git_lets_a_branch_be_named() {
    let taken = [
        "main",
        "release/1.2",
        "feature-ä",
        "a/-x",
        "a./b",
        "@",
        "a@",
        "a]b",
        "a{b",
        "a\"b",
        "head",
        "x.LOCK",
        "a\u{85}b",
        "refs/heads/main",
    ];
    let refused = [
        "",
        "HEAD",
        "-x",
        "--upload-pack=x",
        "a..b",
        ".a",
        "a/.b",
        "a.",
        "a.lock",
        "a.lock/b",
        "/a",
        "a/",
        "a//b",
        "@{-1}",
        "a@{b",
        "a b",
        "a~b",
        "a^b",
        "a:b",
        "a?b",
        "a*b",
        "a[b",
        "a\\b",
        "a\tb",
        "a\nb",
        "a\u{7f}b",
    ];
    // In a repository git reads "@{-1}" as the branch checked out before, so it is asked outside one.
    let outside = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    for (names, valid) in [(&taken[..], true), (&refused[..], false)] {
        for name in names {
            let git = host.git_run(&outside.path(), &["check-ref-format", "--branch", name], 60).unwrap();
            assert_eq!((is_branch_name(name), git.status == 0), (valid, valid), "{name:?}");
        }
    }
}

#[test]
fn git_head_outside_repo() {
    let d = TempDir::new();
    assert_eq!(ProcessHost::local(&Interrupt::new()).git_head(&d.path()).unwrap(), None);
}

#[test]
fn run_states() {
    let d = TempDir::new();
    let cwd = d.path();
    let host = ProcessHost::local(&Interrupt::new());
    let runs = format!("{cwd}/{RUNS_DIR}");
    put(&format!("{runs}/a/state.json"), "{\"run_id\": \"a\"}\n");
    put(&format!("{runs}/b/state.json"), "{\"run_id\": \"b\"}");
    put(&format!("{runs}/c/other.json"), "{}");
    std::fs::create_dir_all(format!("{runs}/d/state.json")).unwrap();
    let now = host.now().unwrap();
    set_mtime(&format!("{runs}/a/state.json"), now - 12);
    // A file stamped ahead of the clock is no younger than new.
    set_mtime(&format!("{runs}/b/state.json"), now + 1000);
    let mut states = host.run_states(&cwd).unwrap();
    states.sort_by_key(|s| s.shown().run_id.clone());
    assert!((12..15).contains(&states[0].age()), "{states:?}");
    assert_eq!(states[0].shown().run_id, "a");
    assert_eq!((states[1].age(), states[1].shown().run_id.as_str()), (0, "b"));
    assert_eq!(states.len(), 2);
    assert_eq!(host.run_states(&d.join("nosuch")).unwrap(), vec![]);
    // One run, alone: a, as run_states reads it; none for a run without a state.json, or a name that globs.
    let a = host.run_state(&cwd, "a").unwrap().unwrap();
    assert_eq!((a.shown().run_id.as_str(), (12..15).contains(&a.age())), ("a", true));
    for run_id in ["c", "d", "nosuch", "*"] {
        assert_eq!(host.run_state(&cwd, run_id).unwrap(), None, "{run_id}");
    }
}

#[test]
fn a_state_json_that_is_not_json_or_names_no_run_is_an_unreadable_run_named_by_its_directory() {
    let d = TempDir::new();
    put(&d.join(&format!("{RUNS_DIR}/a/state.json")), "{\"run_id\": \n");
    put(&d.join(&format!("{RUNS_DIR}/b/state.json")), "[1]\n");
    put(&d.join(&format!("{RUNS_DIR}/c/state.json")), &RunState::new("c", "t", &d.path()).to_text());
    let host = ProcessHost::local(&Interrupt::new());
    let mut runs = host.run_states(&d.path()).unwrap();
    runs.sort_by(|x, y| x.shown().run_id.cmp(&y.shown().run_id));
    let listed: Vec<(&str, Option<&str>)> = runs.iter().map(|r| (r.shown().run_id.as_str(), r.problem())).collect();
    let runs_dir = format!("{}/{RUNS_DIR}", d.path());
    let a = format!(
        "{runs_dir}/a/state.json is not JSON (EOF while parsing a value at line 1 column 11); fix it, or remove \
         {runs_dir}/a"
    );
    let b = format!("{runs_dir}/b/state.json is not a JSON object with a run_id; fix it, or remove {runs_dir}/b");
    assert_eq!(listed, [("a", Some(a.as_str())), ("b", Some(b.as_str())), ("c", None)]);
    let a = host.run_state(&d.path(), "a").unwrap().unwrap();
    assert_eq!(a.state().unwrap_err().0, listed[0].1.unwrap());
}

#[test]
fn a_run_directory_whose_name_is_not_utf_8_is_left_out_and_a_state_json_that_is_not_fails_only_its_run() {
    use std::os::unix::ffi::OsStrExt;
    let d = TempDir::new();
    let runs = std::path::PathBuf::from(format!("{}/{RUNS_DIR}", d.path()));
    let odd = runs.join(std::ffi::OsStr::from_bytes(b"x\xff"));
    std::fs::create_dir_all(&odd).unwrap();
    std::fs::write(odd.join("state.json"), RunState::new("x", "t", &d.path()).to_text()).unwrap();
    std::fs::create_dir_all(runs.join(std::ffi::OsStr::from_bytes(b"z\xfe"))).unwrap();
    // A backslash and the control characters are escaped too, so the name stays on one line and reads one way.
    let control = runs.join(std::ffi::OsStr::from_bytes(b"q\\\n\x1b\xfe"));
    std::fs::create_dir_all(&control).unwrap();
    std::fs::write(control.join("state.json"), RunState::new("q", "t", &d.path()).to_text()).unwrap();
    std::fs::create_dir_all(runs.join("y")).unwrap();
    std::fs::write(runs.join("y/state.json"), b"{\"run_id\": \"y\xff\"}\n").unwrap();
    let host = ProcessHost::local(&Interrupt::new());
    let y = format!("{}/y/state.json is not UTF-8 text; fix it, or remove {}/y", runs.display(), runs.display());
    for (scope, listed) in [("every", host.run_states(&d.path())), ("inside", host.run_states_inside(&d.path()))] {
        let listed: Vec<(String, Option<String>)> =
            listed.unwrap().iter().map(|run| (run.shown().run_id.clone(), run.problem().map(String::from))).collect();
        assert_eq!(listed, [("y".to_string(), Some(y.clone()))], "{scope}");
    }
    assert_eq!(host.run_state(&d.path(), "x\u{fffd}").unwrap(), None);
    // z\xfe holds no state.json, so it is no run directory to leave out.
    let r = runs.display();
    assert_eq!(
        host.run_dirs_not_utf8(&d.path()).unwrap(),
        [format!("{r}/q\\\\\\x0a\\x1b\\xfe"), format!("{r}/x\\xff")]
    );
    assert_eq!(host.run_dirs_not_utf8(&d.join("nosuch")).unwrap(), Vec::<String>::new());
}

#[test]
fn a_run_lacks_an_ending_file_when_its_directory_has_no_summary_or_no_metrics() {
    let d = TempDir::new();
    let runs = format!("{}/{RUNS_DIR}", d.path());
    for (id, files) in [("both", &[SUMMARY_FILE, METRICS_FILE][..]), ("summary", &[SUMMARY_FILE]), ("none", &[])] {
        put(&format!("{runs}/{id}/state.json"), &RunState::new(id, "t", &d.path()).to_text());
        for file in files {
            put(&format!("{runs}/{id}/{file}"), "x");
        }
    }
    let host = ProcessHost::local(&Interrupt::new());
    for (scope, listed) in [("every", host.run_states(&d.path())), ("inside", host.run_states_inside(&d.path()))] {
        let mut listed = listed.unwrap();
        listed.sort_by(|a, b| a.shown().run_id.cmp(&b.shown().run_id));
        let lacks: Vec<(&str, bool)> =
            listed.iter().map(|r| (r.shown().run_id.as_str(), r.lacks_ending_file())).collect();
        assert_eq!(lacks, [("both", false), ("none", true), ("summary", true)], "{scope}");
    }
    assert!(host.run_state(&d.path(), "none").unwrap().unwrap().lacks_ending_file());
}

#[test]
fn a_run_state_whose_age_is_not_a_number_is_corrupt() {
    let e = parsed_run_states("/p", RUNS_DIR, b"12x 0 a/{}\0").unwrap_err();
    assert_eq!(e.0, format!("corrupt run state under /p/{RUNS_DIR}: an age that is not a whole number: \"12x\""));
    let e = parsed_run_states("/p", RUNS_DIR, b"12 a/{}\0").unwrap_err();
    assert_eq!(e.0, format!("corrupt run state under /p/{RUNS_DIR}: no 0 or 1 after the age in \"a/{{}}\""));
}

#[test]
fn real_filesystem_roundtrip() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let path = d.join("nested/file.md");
    assert_eq!(host.read(&path).unwrap(), None);
    host.write(&path, "hello", false).unwrap();
    assert_eq!(host.read(&path).unwrap().as_deref(), Some("hello"));
    let resolved = host.check(&["sh", "-c", "cd -- \"$1\" && pwd", "_", &d.path()], None, 60).unwrap();
    assert_eq!(host.resolve_dir(&d.path()).unwrap(), resolved.trim());
    host.rename(&path, &d.join("nested/file.rejected.md")).unwrap();
    assert_eq!(host.read(&path).unwrap(), None);
    assert_eq!(host.read(&d.join("nested/file.rejected.md")).unwrap().as_deref(), Some("hello"));
}

#[test]
fn a_cwd_that_is_no_directory_is_refused_naming_it_and_not_the_script() {
    let home = TempDir::new();
    let file = home.join("a file");
    put(&file, "x");
    let gone = home.join("nosuch");
    let host = ProcessHost::local(&Interrupt::new());
    let said = |path: &str| host.resolve_dir(path).unwrap_err().0;
    assert_eq!(said(&gone), format!("--cwd {gone}: no such directory"));
    assert_eq!(said(&file), format!("--cwd {file:?}: not a directory"));
    let ssh = FakeSsh::new(&[("HOME", &home.path())]);
    assert_eq!(ssh.host.resolve_dir("~/nosuch").unwrap_err().0, "--cwd ~/nosuch: no such directory on remote-host");
}

#[test]
fn a_cwd_that_cannot_be_looked_up_is_not_said_to_be_missing() {
    let d = TempDir::new();
    let (shut, link) = (d.join("shut"), d.join("link"));
    std::fs::create_dir_all(format!("{shut}/proj")).unwrap();
    std::os::unix::fs::symlink(format!("{shut}/proj"), &link).unwrap();
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o000)).unwrap();
    let host = ProcessHost::local(&Interrupt::new());
    let cwds = [shut.clone(), format!("{shut}/proj"), format!("{shut}/proj/deeper"), link];
    let said = cwds.clone().map(|cwd| host.resolve_dir(&cwd).map_err(|e| e.0));
    // Before the asserts, so that the directory can be removed whatever they say.
    std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(0o700)).unwrap();
    for (cwd, said) in cwds.iter().zip(said) {
        let said = said.unwrap_err();
        assert!(said.starts_with(&format!("--cwd {cwd}: cannot be entered: ")), "{said}");
    }
    // A missing one below a file, or several levels down, is still missing.
    put(&d.join("file"), "x");
    for gone in [d.join("file/proj"), d.join("a/b/c")] {
        assert_eq!(host.resolve_dir(&gone).unwrap_err().0, format!("--cwd {gone}: no such directory"));
    }
}

#[test]
fn a_cwd_whose_lookup_does_not_end_is_named_without_the_script() {
    let silent = ProcessHost::with_runner(std::iter::empty(), |_, _, _, _| Err(ProcessError::Timeout));
    let said = |host: &ProcessHost| host.resolve_dir("~/proj").unwrap_err().0;
    assert_eq!(said(&silent), "--cwd ~/proj: cannot be entered: timed out after 60 seconds");
    let remote = silent.over_ssh("box");
    assert_eq!(said(&remote), "--cwd ~/proj: cannot be entered on box: timed out after 60 seconds");
    let missing = |_: &[String], _: Option<&[u8]>, _: Option<std::time::Duration>, _: &[(OsString, OsString)]| {
        Err(ProcessError::Start(std::io::Error::from_raw_os_error(2)))
    };
    let shell_less = ProcessHost::with_runner(std::iter::empty(), missing);
    assert_eq!(said(&shell_less), "--cwd ~/proj: cannot be entered: sh: No such file or directory");
}

#[test]
fn now_and_mtime_on_the_real_host() {
    let d = TempDir::new();
    let path = d.join("review 1.md");
    let host = ProcessHost::local(&Interrupt::new());
    host.write(&path, "x", false).unwrap();
    set_mtime(&path, 1_700_000_000);
    assert_eq!(host.mtime(&path).unwrap(), 1_700_000_000);
    let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    assert!((host.now().unwrap() - wall).abs() <= 5);
    let e = host.mtime(&d.join("missing.md")).unwrap_err();
    assert!(e.0.contains("stat"), "{e}");
}

#[test]
fn now_and_mtime_over_ssh() {
    let d = TempDir::new();
    let path = d.join("review-1.md");
    put(&path, "x");
    set_mtime(&path, 1_791_000_000);
    let ssh = FakeSsh::new(&[]);
    assert!(ssh.host.now().unwrap() > 1_700_000_000);
    assert_eq!(ssh.last_command(), "date +%s");
    assert_eq!(ssh.host.mtime(&path).unwrap(), 1_791_000_000);
    let argv = ssh.last();
    assert_eq!(argv[argv.len() - 2], "remote-host");
    assert!(argv[argv.len() - 1].ends_with(&format!(" _ {path}")), "{argv:?}");
}

#[test]
fn a_time_that_is_no_number_raises() {
    let bin = TempDir::new();
    tool(&bin.path(), "date", "#!/bin/sh\necho soon\n");
    let e = host_with_tools(&bin.path()).now().unwrap_err();
    assert_eq!(e.0, "date +%s printed \"soon\", not a time");
    assert_eq!(seconds(" 1_000\n", "x"), Ok(1000));
    for bad in ["", "_1", "1_", "1__0", "1.5", "99999999999999999999"] {
        assert!(seconds(bad, "x").is_err(), "{bad}");
    }
}

#[test]
fn rename_over_ssh() {
    let d = TempDir::new();
    let (from, to) = (d.join("review-1.md"), d.join("review 1.rejected.md"));
    put(&from, "x");
    let ssh = FakeSsh::new(&[]);
    ssh.host.rename(&from, &to).unwrap();
    assert_eq!(ssh.last_command(), format!("mv -f -- {from} '{to}'"));
    assert_eq!(read(&to), "x");
}

#[test]
fn remove_deletes_a_file_and_leaves_a_missing_one_alone() {
    let d = TempDir::new();
    let path = d.join("build-1.waiting");
    put(&path, "the merge of #526");
    let host = ProcessHost::local(&Interrupt::new());
    host.remove(&path).unwrap();
    assert!(!std::path::Path::new(&path).exists());
    host.remove(&path).unwrap();
    let ssh = FakeSsh::new(&[]);
    ssh.host.remove(&path).unwrap();
    assert_eq!(ssh.last_command(), format!("rm -f -- {path}"));
}

#[test]
fn rename_failure_raises() {
    let d = TempDir::new();
    let e = ProcessHost::local(&Interrupt::new())
        .rename(&d.join("review-1.md"), &d.join("review-1.rejected.md"))
        .unwrap_err();
    assert!(e.0.contains("No such file or directory"), "{e}");
    assert!(e.0.starts_with("mv -f -- "), "{e}");
    let ssh = FakeSsh::new(&[]);
    let e = ssh.host.rename(&d.join("review-1.md"), &d.join("b.md")).unwrap_err();
    assert!(e.0.contains(" failed on remote-host: "), "{e}");
}

#[test]
fn output_that_is_not_utf8_raises_naming_the_command() {
    let host = ProcessHost::local(&Interrupt::new());
    let e = host.run(&["printf", "\\351"], None, 60).unwrap_err();
    assert!(
        e.0.starts_with("printf '\\351': printed what is not UTF-8: incomplete utf-8 byte sequence from index 0"),
        "{e}"
    );
    assert_eq!(host.run_verbatim(&["printf", "\\351"], None, 60).unwrap().stdout, b"\xe9");
    let e = host.run(&["sh", "-c", "printf '\\351' >&2"], None, 60).unwrap_err();
    assert!(e.0.contains("printed what is not UTF-8"), "{e}");
    let verbatim = host.run_verbatim(&["sh", "-c", "printf 'a\\351' >&2"], None, 60).unwrap();
    assert_eq!(verbatim.stderr, "a\u{fffd}");
}

// -- How a command runs -----------------------------------------------------------------------------------------------

#[test]
fn line_ends_are_made_newlines_in_text_and_kept_verbatim() {
    let host = ProcessHost::local(&Interrupt::new());
    let argv = ["printf", "a\\r\\nb\\rc\\n"];
    assert_eq!(host.run(&argv, None, 60).unwrap().stdout, "a\nb\nc\n");
    assert_eq!(host.run_verbatim(&argv, None, 60).unwrap().stdout, b"a\r\nb\rc\n");
}

#[test]
fn output_and_input_beyond_a_pipe_s_buffer_are_read_and_written_whole() {
    let host = ProcessHost::local(&Interrupt::new());
    let input = "x".repeat(1 << 20);
    // cat echoes its input to both outputs while it reads, so neither side may wait for the other to finish.
    let proc = host.run(&["sh", "-c", "tee /dev/stderr"], Some(&input), 60).unwrap();
    assert_eq!((proc.stdout.len(), proc.stderr.len()), (input.len(), input.len()));
    // A command without input reads none.
    assert_eq!(host.run(&["cat"], None, 60).unwrap().stdout, "");
    // A command that stops reading its input is judged by its status.
    let proc = host.run(&["sh", "-c", "exit 4"], Some(&input), 60).unwrap();
    assert_eq!(proc.status, 4);
}

#[test]
fn a_command_that_runs_out_of_time_is_killed_with_its_process_group() {
    let d = TempDir::new();
    let pid_file = d.join("pid");
    let host = ProcessHost::local(&Interrupt::new());
    let started = std::time::Instant::now();
    let script = "sleep 30 & echo $! > \"$1\"; wait";
    let e = host.run(&["sh", "-c", script, "_", &pid_file], None, 1).unwrap_err();
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
    assert_eq!(e.0, format!("sh -c 'sleep 30 & echo $! > \"$1\"; wait' _ {pid_file}: timed out after 1 seconds"));
    let pid = read(&pid_file).trim().to_string();
    // The background sleep went with its group: no process has its pid any more, or only as a zombie being reaped.
    let gone = (0..100).any(|_| {
        let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let alive = state.split(") ").nth(1).is_some_and(|rest| !rest.starts_with('Z'));
        if alive {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        !alive
    });
    assert!(gone, "sleep {pid} outlived its command");
}

#[test]
fn a_command_run_in_a_directory_that_runs_out_of_time_is_named_without_the_script_that_enters_it() {
    let argv = ["sh", "-c", IN_DIR, "_", "/", "sleep", "30"];
    let e = ProcessHost::local(&Interrupt::new()).run(&argv, None, 1).unwrap_err();
    assert_eq!(e.0, "sleep 30 (in /): timed out after 1 seconds");
    let e = FakeSsh::new(&[]).host.run(&argv, None, 1).unwrap_err();
    assert_eq!(e.0, "sleep 30 (in /) on remote-host: timed out after 1 seconds");
}

#[test]
fn a_child_that_holds_the_input_open_unread_ends_the_command_at_its_time() {
    let host = ProcessHost::local(&Interrupt::new());
    let input = "x".repeat(1 << 20);
    let started = std::time::Instant::now();
    // The command exits at once, but the subshell it leaves keeps its input open without reading it (given it
    // through fd 3, as sh gives a background job /dev/null as its input).
    let script = "exec 3<&0; (exec <&3 >/dev/null 2>&1 3<&-; sleep 30) & exit 0";
    let e = host.run(&["sh", "-c", script], Some(&input), 1).unwrap_err();
    assert!(e.0.ends_with("timed out after 1 seconds"), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn a_child_that_holds_the_output_open_ends_the_command_at_its_time() {
    let host = ProcessHost::local(&Interrupt::new());
    let started = std::time::Instant::now();
    let e = host.run(&["sh", "-c", "sleep 30 & echo started"], None, 1).unwrap_err();
    assert!(e.0.ends_with("timed out after 1 seconds"), "{e}");
    assert!(started.elapsed() < std::time::Duration::from_secs(10));
}

#[test]
fn a_command_that_cannot_be_started_names_it() {
    let e = ProcessHost::local(&Interrupt::new()).run(&["no-such-command-here", "x"], None, 60).unwrap_err();
    assert_eq!(e.0, "no-such-command-here x: no-such-command-here: No such file or directory");
}

#[test]
fn exec_tells_a_command_not_on_path_from_one_that_cannot_be_started_otherwise() {
    // As the doctor tells a tool missing here (cross-review 89, F9).
    let host = ProcessHost::local(&Interrupt::new());
    let message = "no-such-command-here x: no-such-command-here: No such file or directory";
    assert_eq!(
        host.exec(&["no-such-command-here", "x"], None, 60),
        Err(ExecError::NotFound(OrchestratorError::new(message)))
    );
    let dir = TempDir::new();
    let path = dir.join("not-executable");
    put(&path, "#!/bin/sh\n");
    match host.exec(&[&path], None, 60) {
        Err(ExecError::Failed(e)) => assert!(e.0.contains("Permission denied"), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_command_ended_by_a_signal_has_its_negative_number() {
    let proc = ProcessHost::local(&Interrupt::new()).run(&["sh", "-c", "kill -TERM $$"], None, 60).unwrap();
    assert_eq!(proc.status, -15);
}

// -- The Ctrl-C -------------------------------------------------------------------------------------------------------

#[test]
fn a_ctrl_c_stops_the_running_command_with_its_process_group() {
    let d = TempDir::new();
    let (pid, background, interrupt) = (d.join("pid"), d.join("background"), Interrupt::new());
    let host = ProcessHost::local(&interrupt);
    let raising = raise_once_written(&pid, &interrupt);
    let started = std::time::Instant::now();
    let script = "sleep 600 & echo $! > \"$2\"; echo $$ > \"$1\"; wait";
    let e = host.run(&["sh", "-c", script, "_", &pid, &background], None, 600).unwrap_err();
    raising.join().unwrap();
    assert!(started.elapsed() < std::time::Duration::from_secs(60));
    assert_eq!(
        e.0,
        format!("sh -c 'sleep 600 & echo $! > \"$2\"; echo $$ > \"$1\"; wait' _ {pid} {background}: interrupted")
    );
    assert!(ended(&pid), "the command outlived the Ctrl-C");
    assert!(ended(&background), "what it started outlived the Ctrl-C");
}

#[test]
fn a_command_hears_the_ctrl_c_first_and_fails_even_when_it_then_succeeds() {
    // SIGINT first, so that git, say, removes its lock files; whatever the command does then, it was interrupted.
    let d = TempDir::new();
    let (pid, heard, interrupt) = (d.join("pid"), d.join("heard"), Interrupt::new());
    let host = ProcessHost::local(&interrupt);
    let raising = raise_once_written(&pid, &interrupt);
    // Never told to go on: only the Ctrl-C ends it.
    let script = format!("trap 'echo SIGINT > \"$2\"; exit 0' INT; echo $$ > \"$1\"; {}", until_told(&d.join("go")));
    let e = host.run(&[&HEARS_SIGINT[..], &["sh", "-c", &script, "_", &pid, &heard]].concat(), None, 600).unwrap_err();
    raising.join().unwrap();
    assert!(e.0.ends_with(": interrupted"), "{e}");
    assert_eq!(read(&heard), "SIGINT\n");
}

#[test]
fn a_command_that_ignores_the_ctrl_c_is_killed() {
    let d = TempDir::new();
    let (pid, interrupt) = (d.join("pid"), Interrupt::new());
    let host = ProcessHost::local(&interrupt);
    let raising = raise_once_written(&pid, &interrupt);
    let script = format!("trap '' INT; echo $$ > \"$1\"; {}", until_told(&d.join("go")));
    let e = host.run(&["sh", "-c", &script, "_", &pid], None, 600).unwrap_err();
    raising.join().unwrap();
    assert!(e.0.ends_with(": interrupted"), "{e}");
    assert!(ended(&pid), "the command outlived the Ctrl-C");
}

#[test]
fn a_command_that_closed_its_output_is_stopped_too_and_hears_the_ctrl_c_first() {
    let d = TempDir::new();
    let (pid, heard, interrupt) = (d.join("pid"), d.join("heard"), Interrupt::new());
    let host = ProcessHost::local(&interrupt);
    let raising = raise_once_written(&pid, &interrupt);
    // It takes a while over its SIGINT, as git may: the grace waits for it.
    let script = format!(
        "exec >/dev/null 2>&1; trap 'sleep 0.02; echo SIGINT > \"$2\"; exit 0' INT; echo $$ > \"$1\"; {}",
        until_told(&d.join("go"))
    );
    let e = host.run(&[&HEARS_SIGINT[..], &["sh", "-c", &script, "_", &pid, &heard]].concat(), None, 600).unwrap_err();
    raising.join().unwrap();
    assert!(e.0.ends_with(": interrupted"), "{e}");
    assert!(ended(&pid), "the command outlived the Ctrl-C");
    assert_eq!(read(&heard), "SIGINT\n");
}

#[test]
fn no_command_starts_while_the_ctrl_c_is_pending() {
    let d = TempDir::new();
    let (ran, interrupt) = (d.join("ran"), Interrupt::new());
    let host = ProcessHost::local(&interrupt);
    interrupt.raise();
    let e = host.run(&["touch", &ran], None, 60).unwrap_err();
    assert_eq!(e.0, format!("touch {ran}: interrupted"));
    assert!(!std::path::Path::new(&ran).exists());
    // Caught, as the Workflow catches it to record the stop, commands run again.
    interrupt.catch();
    host.check(&["touch", &ran], None, 60).unwrap();
    assert!(std::path::Path::new(&ran).exists());
}

// -- The environment a command gets ----------------------------------------------------------------------------------

/// The engine's environment with git's pathspec switches, the variables that name another repository and KEEP_ME set.
pub(crate) fn with_git_variables() -> Vec<(&'static str, &'static str)> {
    let mut set: Vec<(&str, &str)> = vec![("KEEP_ME", "1")];
    set.extend(GIT_PATHSPEC_ENV.iter().map(|k| (*k, "1")));
    set.extend(GIT_REPOSITORY_ENV.iter().map(|k| (*k, "/elsewhere")));
    set
}

/// Panics unless env, the output of `env`, keeps KEEP_ME, holds none of those variables, and has git ignore
/// replacements.
pub(crate) fn assert_scrubbed(env: &str) {
    assert!(env.lines().any(|l| l == "KEEP_ME=1"), "{env}");
    for k in GIT_PATHSPEC_ENV.iter().chain(&GIT_REPOSITORY_ENV) {
        assert!(!env.lines().any(|l| l.starts_with(&format!("{k}="))), "{k} reached the process");
    }
    assert!(env.lines().any(|l| l == "GIT_NO_REPLACE_OBJECTS=1"), "{env}");
}

#[test]
fn a_real_process_sees_no_pathspec_switches_and_no_other_repository() {
    let host = ProcessHost::in_environment(environment(None, &with_git_variables()).into_iter(), &Interrupt::new());
    assert_scrubbed(&host.check(&["env"], None, 60).unwrap());
}

#[test]
fn host_commands_over_ssh_get_no_pathspec_switches_and_no_other_repository() {
    // The fake ssh runs the command here, so env shows what ssh itself was started with.
    let ssh = FakeSsh::new(&with_git_variables());
    assert_scrubbed(&ssh.host.check(&["env"], None, 60).unwrap());
}

#[test]
fn every_git_reads_a_commit_as_it_was_made_here_and_over_ssh() {
    let mut r = Repo::new(&[("a.txt", "one\n")]);
    let first = r.base().to_string();
    let second = r.commit(&[("a.txt", "two\n")], "second");
    let third = r.commit(&[("a.txt", "three\n")], "third");
    let orphan = r.git(&["commit-tree", "-m", "orphan", &format!("{first}^{{tree}}")]);
    r.git(&["replace", &second, orphan.trim()]);
    // Nor by the parents a grafts file gives it, where the engine starts git itself.
    let grafts = format!("{}/.git/info/grafts", r.path);
    put(&grafts, &format!("{third}\n"));
    // Nor where the user's own environment says otherwise.
    let set = [("GIT_NO_REPLACE_OBJECTS", "0"), ("GIT_GRAFT_FILE", grafts.as_str())];
    r.host = ProcessHost::in_environment(environment(None, &set).into_iter(), &Interrupt::new());
    let ssh = FakeSsh::new(&set);
    for host in [&r.host, &ssh.host] {
        assert_eq!(host.file_at(&r.path, &second, "a.txt").unwrap().as_deref(), Some(&b"two\n"[..]));
        assert!(host.is_ancestor(&r.path, &first, &third).unwrap());
        assert_eq!(host.git(&r.path, &["log", "--format=%s", &third]).unwrap(), "third\nsecond\nbase\n");
        // A git a script starts, which may be one that starts a gc, goes by the grafts file.
        let script = "git -C \"$1\" log --format=%s \"$2\" 2>/dev/null; git -C \"$1\" log --format=%s \"$3\"";
        let log = host.check(&["sh", "-c", script, "_", &r.path, &third, &second], None, DEFAULT_TIMEOUT).unwrap();
        assert_eq!(log, "third\nsecond\nbase\n");
    }
}

#[test]
fn no_git_of_the_engines_own_starts_a_gc() {
    let c = Clones::new();
    for (key, value) in [("gc.auto", "1"), ("gc.autoPackLimit", "1"), ("gc.autoDetach", "false")] {
        c.sh(&["git", "-C", &c.a, "config", key, value]);
    }
    let packs = || std::fs::read_dir(format!("{}/.git/objects/pack", c.a)).unwrap().map(|e| e.unwrap().path());
    let count = || packs().filter(|p| p.extension().is_some_and(|x| x == "pack")).count();
    for name in ["one", "two"] {
        c.commit(&c.a, name, name);
        c.sh(&["git", "-C", &c.a, "repack", "--quiet"]);
    }
    let due = count();
    assert!(due > 1);
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", "-c", "side"]);
    c.commit(&c.a, "three", "three");
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", "main"]);
    c.sh(&["git", "-C", &c.a, "merge", "--quiet", "--no-ff", "--no-edit", "side"]);
    c.sh(&["git", "-C", &c.a, "push", "--quiet", "origin", "main"]);
    assert_eq!(count(), due);
    // It was due: the user's own commit starts it.
    let commit = "cd \"$1\" && git commit --quiet --allow-empty -m mine";
    c.sh(&["sh", "-c", commit, "_", &c.a]);
    assert_eq!(count(), 1);
}

#[test]
fn a_fetch_keeps_the_history_only_a_grafts_file_joins_to_the_clones() {
    let c = Clones::new();
    let old = c.sh(&["git", "-C", &c.a, "commit-tree", "-m", "old", "HEAD^{tree}"]).trim().to_string();
    let root = c.sh(&["git", "-C", &c.a, "rev-list", "--max-parents=0", "HEAD"]).trim().to_string();
    put(&format!("{}/.git/info/grafts", c.a), &format!("{root} {old}\n"));
    // Due for the gc that a fetch starts, at once and here.
    for (key, value) in [("gc.autoPackLimit", "1"), ("gc.pruneExpire", "now"), ("gc.autoDetach", "false")] {
        c.sh(&["git", "-C", &c.a, "config", key, value]);
    }
    for name in ["one", "two"] {
        c.commit(&c.a, name, name);
        c.sh(&["git", "-C", &c.a, "repack", "--quiet"]);
    }
    let packs = || std::fs::read_dir(format!("{}/.git/objects/pack", c.a)).unwrap().map(|e| e.unwrap().path());
    let count = || packs().filter(|p| p.extension().is_some_and(|x| x == "pack")).count();
    assert!(count() > 1);
    c.host.fetch(&c.a, "main").unwrap();
    assert_eq!(count(), 1, "the fetch started no gc");
    // As the user's git reads it, not the engine's.
    let log = c.sh(&["sh", "-c", "git -C \"$1\" log --format=%s HEAD", "_", &c.a]);
    assert!(log.ends_with("old\n"), "{log}");
}

// -- Atomic writes, a run's files and the session logs ---------------------------------------------------------------

#[test]
fn real_filesystem_state() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let run_dir = d.join(&format!("{RUNS_DIR}/r-abc"));
    host.write(&format!("{run_dir}/state.json"), "{\"run_id\": \"r-abc\"}\n", false).unwrap();
    host.write(&format!("{run_dir}/state.json"), "{\"run_id\": \"r-abc\", \"phase\": \"build\"}\n", false).unwrap();
    let names: Vec<String> =
        std::fs::read_dir(&run_dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert_eq!(names, ["state.json"]);
    let [run] = <[SavedRun; 1]>::try_from(host.run_states(&d.path()).unwrap()).unwrap();
    assert_eq!(run.shown().phase, "build");
    assert!(run.age() < 5);
}

#[test]
fn keep_mtime() {
    let d = TempDir::new();
    let (host, path) = (ProcessHost::local(&Interrupt::new()), d.join("state.json"));
    host.write(&path, "old\n", false).unwrap();
    set_mtime(&path, 1_000_000_000);
    host.write(&path, "new\n", true).unwrap();
    assert_eq!((host.read(&path).unwrap().unwrap(), host.mtime(&path).unwrap()), ("new\n".to_string(), 1_000_000_000));
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
    host.write(&path, "newer\n", false).unwrap();
    assert!(host.mtime(&path).unwrap() > 1_000_000_000);
    // A write that fails leaves no file aside.
    std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
    let failed = host.write(&path, "x", false);
    std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    if std::fs::metadata(d.path()).unwrap().permissions().readonly() || failed.is_ok() {
        return; // Run as root, which writes anywhere.
    }
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
}

#[test]
fn run_files_of_a_real_directory_oldest_first() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let run_dir = d.join(&format!("{RUNS_DIR}/r-abc"));
    // Name order is a, b, c, d; modification order is c, a, then b and d together.
    for (name, mtime) in [
        ("b.md", 300),
        ("a.md", 200),
        ("c.md", 100),
        ("d.md", 300),
        ("state.json", 50),
        ("state.json.tmp.123", 60),
        ("spec.md.tmp.9", 70),
    ] {
        host.write(&format!("{run_dir}/{name}"), name, false).unwrap();
        set_mtime(&format!("{run_dir}/{name}"), mtime);
    }
    std::fs::create_dir_all(format!("{run_dir}/sub")).unwrap();
    let files = host.run_files(&run_dir).unwrap();
    let expected: Vec<RunFile> = [("c.md", 100), ("a.md", 200), ("b.md", 300), ("d.md", 300)]
        .map(|(n, mtime)| RunFile { path: format!("{run_dir}/{n}"), mtime, size: n.len() as u64 })
        .into();
    assert_eq!(files, expected);
    assert_eq!(host.run_files(&d.join("nosuch")).unwrap(), vec![]);
}

#[test]
fn run_files_in_one_call_over_ssh() {
    let d = TempDir::new();
    for (name, mtime) in [("b.md", 5), ("a b.md", 5), ("c.md", 3)] {
        put(&d.join(name), name);
        set_mtime(&d.join(name), mtime);
    }
    let ssh = FakeSsh::new(&[]);
    let files = ssh.host.run_files(&d.path()).unwrap();
    let listed: Vec<(String, i64, u64)> = files.into_iter().map(|f| (f.path, f.mtime, f.size)).collect();
    let dir = d.path();
    let expected = [(format!("{dir}/c.md"), 3, 4), (format!("{dir}/a b.md"), 5, 6), (format!("{dir}/b.md"), 5, 4)];
    assert_eq!(listed, expected);
    assert_eq!(ssh.calls().len(), 1);
    let remote = ssh.last().pop().unwrap();
    assert!(remote.contains("stat -c \"%Y %s\"") && remote.contains("stat -f \"%m %z\""), "{remote}");
}

#[test]
fn run_files_failure_and_a_time_or_size_that_is_not_one() {
    let bin = TempDir::new();
    tool(&bin.path(), "stat", "#!/bin/sh\necho soon\n");
    let d = TempDir::new();
    put(&d.join("a.md"), "a");
    let e = host_with_tools(&bin.path()).run_files(&d.path()).unwrap_err();
    assert_eq!(e.0, format!("listing {}: stat printed \"soon\", not a time", d.path()));
    tool(&bin.path(), "stat", "#!/bin/sh\necho 5 big\n");
    let e = host_with_tools(&bin.path()).run_files(&d.path()).unwrap_err();
    assert_eq!(e.0, format!("listing {}: stat printed \"big\", not a size", d.path()));
    tool(&bin.path(), "stat", "#!/bin/sh\necho Permission denied >&2; exit 1\n");
    let e = host_with_tools(&bin.path()).run_files(&d.path()).unwrap_err();
    assert!(e.0.contains("Permission denied"), "{e}");
}

#[test]
fn what_leads_out_of_a_run_directory_is_neither_listed_nor_read_over_ssh() {
    let d = TempDir::new();
    // The project's .octoflow-ai is itself a link, which is no way out: the runs directory is taken links resolved.
    let (orchestrator, runs) = (d.join("kept"), d.join("proj/.octoflow-ai/runs"));
    std::fs::create_dir_all(format!("{orchestrator}/runs/r")).unwrap();
    std::fs::create_dir_all(d.join("proj")).unwrap();
    let link = |target: &str, at: &str| std::os::unix::fs::symlink(target, at).unwrap();
    link(&orchestrator, &d.join("proj/.octoflow-ai"));
    put(&d.join("outside.md"), "outside");
    put(&format!("{runs}/r/a.md"), "a");
    put(&format!("{runs}/other.md"), "beside the runs");
    for (target, name) in [
        ("a.md", "in.md"),
        ("in.md", "chain.md"),
        ("../../../outside.md", "up.md"),
        (&d.join("outside.md"), "out.md"),
        ("../other.md", "beside.md"),
        ("loop.md", "loop.md"),
    ] {
        link(target, &format!("{runs}/r/{name}"));
    }
    link(&d.path(), &format!("{runs}/away"));
    link("r", &format!("{runs}/alias"));
    let ssh = FakeSsh::new(&[]);
    let names = |run: &str| -> Vec<String> {
        let files = ssh.host.run_files_inside(&format!("{runs}/{run}")).unwrap();
        let mut names: Vec<String> =
            files.into_iter().map(|f| f.path.rsplit('/').next().unwrap().to_string()).collect();
        names.sort();
        names
    };
    assert_eq!(names("r"), ["a.md", "chain.md", "in.md"]);
    assert_eq!(names("alias"), ["a.md", "chain.md", "in.md"]);
    assert_eq!(names("away"), Vec::<String>::new());
    assert_eq!(names("nosuch"), Vec::<String>::new());
    let read = |run: &str, name: &str| ssh.host.read_inside(&format!("{runs}/{run}"), name, None).unwrap();
    assert_eq!(read("r", "chain.md"), RunFileText::Text(b"a".to_vec()));
    assert_eq!(read("alias", "a.md"), RunFileText::Text(b"a".to_vec()));
    for name in ["up.md", "out.md", "beside.md"] {
        assert_eq!(read("r", name), RunFileText::Outside, "{name}");
    }
    assert_eq!(read("away", "outside.md"), RunFileText::Outside);
    assert_eq!(
        (read("r", "loop.md"), read("r", "nosuch.md"), read("nosuch", "a.md")),
        (RunFileText::Missing, RunFileText::Missing, RunFileText::Missing)
    );
    // A run's state.json is read only from a run directory below the runs directory, and only when it stays in its
    // run directory: alias is r's again, so left out. m's names away, a link out, yet a run is the one its directory
    // is named for (SavedRun::read): m, unreadable, so close and forget act on m and never reach through away.
    put(&format!("{runs}/r/state.json"), "{\"run_id\": \"r\"}");
    put(&d.join("state.json"), "{\"run_id\": \"away\"}");
    std::fs::create_dir_all(format!("{runs}/s")).unwrap();
    link(&d.join("state.json"), &format!("{runs}/s/state.json"));
    std::fs::create_dir_all(format!("{runs}/m")).unwrap();
    put(&format!("{runs}/m/state.json"), "{\"run_id\": \"away\"}");
    // So is u, whose state.json names no run; but not under ualias, a link to u, nor t's, a link out.
    put(&format!("{runs}/u/state.json"), "not json");
    link("u", &format!("{runs}/ualias"));
    put(&d.join("t.json"), "not json");
    std::fs::create_dir_all(format!("{runs}/t")).unwrap();
    link(&d.join("t.json"), &format!("{runs}/t/state.json"));
    let states = ssh.host.run_states_inside(&d.join("proj")).unwrap();
    let ids: Vec<&str> = states.iter().map(|s| s.shown().run_id.as_str()).collect();
    assert_eq!(ids, ["m", "r", "u"]);
    assert!(states[0].problem().is_some_and(|p| p.contains("names run away, not m")), "{:?}", states[0].problem());
    let state = |run: &str| ssh.host.run_state_inside(&d.join("proj"), run).unwrap().map(|s| s.shown().run_id.clone());
    assert_eq!(
        ["r", "alias", "s", "m", "away", "nosuch", "u", "ualias", "t"].map(state),
        [Some("r".to_string()), None, None, Some("m".to_string()), None, None, Some("u".to_string()), None, None]
    );
    // Each listing and each read is one command over ssh.
    assert_eq!(ssh.calls().len(), 4 + 9 + 1 + 9);
}

/// A program called name on PATH that removes the file gone when given it, then runs the system's program of that
/// name: gone goes away just before name reads it.
fn tool_that_loses(bin: &str, name: &str, gone: &str) {
    tool(
        bin,
        name,
        &format!(
            "#!/bin/sh\nfor a; do [ \"$a\" = '{gone}' ] && rm -f -- \"$a\"; done\n\
             for s in /usr/bin/{name} /bin/{name}; do [ -x \"$s\" ] && exec \"$s\" \"$@\"; done\nexit 127\n"
        ),
    );
}

#[test]
fn a_link_removed_while_it_is_resolved_is_missing_not_outside() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    put(&format!("{run_dir}/a.md"), "a");
    std::os::unix::fs::symlink("a.md", format!("{run_dir}/in.md")).unwrap();
    // readlink removes in.md just before it reads it, as a running run removes a file.
    let bin = TempDir::new();
    tool_that_loses(&bin.path(), "readlink", &format!("{run_dir}/in.md"));
    assert_eq!(host_with_tools(&bin.path()).read_inside(&run_dir, "in.md", None).unwrap(), RunFileText::Missing);
}

#[test]
fn a_run_file_that_is_not_utf8_is_read_as_its_bytes() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    std::fs::create_dir_all(&run_dir).unwrap();
    // A journal a crash cut inside a character, as run-findings 05 found one; its line ends kept as they are.
    let cut = b"{\"journal\":1}\r\n{\"seq\":1,\"text\":\"\xe2\x80".to_vec();
    std::fs::write(format!("{run_dir}/build.events.jsonl"), &cut).unwrap();
    let bin = TempDir::new();
    let read = host_with_tools(&bin.path()).read_inside(&run_dir, "build.events.jsonl", None).unwrap();
    assert_eq!(read, RunFileText::Text(cut));
}

/// Files whose last lines pass TAIL_MAX_BYTES, as (text, lines, what a read of its last lines gives): lines of 1000
/// bytes, the cut inside one; lines of 1024 bytes, the cut at a line's start, so no whole line is lost; lines of 999
/// bytes of "é", the cut inside a character; then a last line longer than the cap alone, of which its last
/// TAIL_MAX_BYTES bytes are left: not ended by a line end, ended by one, and of "é", ended by one, so those bytes start
/// inside a character.
pub(super) fn byte_capped_tails() -> Vec<(String, u32, Vec<u8>)> {
    let lines = |line: &str, n: usize| line.repeat(n).into_bytes();
    let last_bytes = |text: &str| text.as_bytes()[text.len() - TAIL_MAX_BYTES..].to_vec();
    let x999 = format!("{}\n", "x".repeat(999));
    let x1023 = format!("{}\n", "x".repeat(1023));
    let e999 = format!("{}\n", "é".repeat(499));
    let unended = format!("short\n{}", "x".repeat(TAIL_MAX_BYTES + 10));
    let ended = format!("short\n{}\n", "x".repeat(TAIL_MAX_BYTES + 10));
    let e_ended = format!("short\n{}\n", "é".repeat(TAIL_MAX_BYTES / 2 + 5));
    vec![
        (x999.repeat(2000), 2000, lines(&x999, 1048)),
        (x1023.repeat(2000), 2000, lines(&x1023, 1024)),
        (e999.repeat(2000), 1500, lines(&e999, 1049)),
        (unended.clone(), 2, last_bytes(&unended)),
        (ended.clone(), 2, last_bytes(&ended)),
        (e_ended.clone(), 1, last_bytes(&e_ended)),
    ]
}

#[test]
fn a_run_file_s_last_lines_are_cut_to_tail_max_bytes() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    let bin = TempDir::new();
    let host = host_with_tools(&bin.path());
    for (i, (text, lines, tail)) in byte_capped_tails().into_iter().enumerate() {
        put(&format!("{run_dir}/build.acp.log"), &text);
        let read = host.read_inside(&run_dir, "build.acp.log", Some(lines)).unwrap();
        assert_eq!(read, RunFileText::Text(tail), "case {i}");
    }
    // An empty file has no whole line either, and its window only the "\n" put before its lines: nothing is left.
    put(&format!("{run_dir}/build.acp.log"), "");
    assert_eq!(host.read_inside(&run_dir, "build.acp.log", Some(5)).unwrap(), RunFileText::Text(vec![]));
}

#[test]
fn a_run_file_whose_tail_fails_while_it_is_there_is_an_error() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    put(&format!("{run_dir}/run.log"), "one\n");
    // tail fails on run.log, which stays; the tails after it in the pipeline, given no path, succeed.
    let resolved = std::fs::canonicalize(format!("{run_dir}/run.log")).unwrap();
    let bin = TempDir::new();
    tool(
        &bin.path(),
        "tail",
        &format!(
            "#!/bin/sh\nfor a; do [ \"$a\" = '{}' ] && {{ echo unreadable >&2; exit 1; }}; done\n\
             for s in /usr/bin/tail /bin/tail; do [ -x \"$s\" ] && exec \"$s\" \"$@\"; done\nexit 127\n",
            resolved.to_str().unwrap()
        ),
    );
    let read = host_with_tools(&bin.path()).read_inside(&run_dir, "run.log", Some(10));
    assert!(read.as_ref().is_err_and(|e| e.0.contains("unreadable")), "{read:?}");
}

#[test]
fn a_run_file_read_stopped_by_sigterm_leaves_no_window_behind() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    put(&format!("{run_dir}/run.log"), "one\ntwo\n");
    // The tail of the file's last lines lists the temporary directory, the window in it by then, into bin/seen, and
    // stops the read's process group with SIGTERM, as a kill from outside the engine may; the other tails, given +2,
    // run the system's. Not the SIGINT of an Interrupt, which the traps take the same way, since a shell started with
    // SIGINT ignored, as under Jenkins, cannot trap it.
    let (bin, tmp) = (TempDir::new(), TempDir::new());
    let seen = bin.join("seen");
    tool(
        &bin.path(),
        "tail",
        &format!(
            "#!/bin/sh\n[ \"$1\" = -n ] && case \"$2\" in +*) ;; *) ls -A -- \"$TMPDIR\" > '{seen}'; kill -TERM 0; \
             sleep 5;; esac\nfor s in /usr/bin/tail /bin/tail; do [ -x \"$s\" ] && exec \"$s\" \"$@\"; done\nexit 127\n"
        ),
    );
    let host = ProcessHost::in_environment(
        environment(Some(&bin.path()), &[("TMPDIR", &tmp.path())]).into_iter(),
        &Interrupt::new(),
    );
    let stopped = host.read_inside(&run_dir, "run.log", Some(1));
    assert!(stopped.is_err(), "{stopped:?}");
    assert_ne!(read(&seen).trim(), "", "the window was made before the stop");
    let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn a_file_removed_between_its_test_and_its_read_is_missing() {
    let d = TempDir::new();
    let path = d.join("spec.md");
    put(&path, "spec");
    // cat removes spec.md just before it reads it, as a running run removes a file.
    let bin = TempDir::new();
    tool_that_loses(&bin.path(), "cat", &path);
    assert_eq!(host_with_tools(&bin.path()).read(&path).unwrap(), None);
}

#[test]
fn a_run_file_removed_between_its_test_and_its_read_is_missing() {
    let d = TempDir::new();
    let run_dir = d.join(&format!("{RUNS_DIR}/r"));
    put(&format!("{run_dir}/leaks-publish.json"), "[]");
    // read_inside prints the path with its links resolved, which is what cat, or tail for some last lines, is given.
    let resolved = std::fs::canonicalize(format!("{run_dir}/leaks-publish.json")).unwrap();
    for (program, lines) in [("cat", None), ("tail", Some(1))] {
        put(&format!("{run_dir}/leaks-publish.json"), "[]");
        let bin = TempDir::new();
        tool_that_loses(&bin.path(), program, resolved.to_str().unwrap());
        let host = host_with_tools(&bin.path());
        assert_eq!(host.read_inside(&run_dir, "leaks-publish.json", lines).unwrap(), RunFileText::Missing, "{program}");
    }
}

/// The run ids of the runs under project, as run_states reads them through a host with the tools in bin.
fn run_ids(bin: &str, project: &str) -> Result<Vec<String>, OrchestratorError> {
    let states = host_with_tools(bin).run_states(project)?;
    Ok(states.iter().map(|s| s.shown().run_id.clone()).collect())
}

#[test]
fn a_run_file_gone_while_it_is_listed_is_left_out() {
    let d = TempDir::new();
    put(&d.join("a.md"), "a");
    put(&d.join("leaks-publish.json"), "[]");
    let bin = TempDir::new();
    tool_that_loses(&bin.path(), "stat", &d.join("leaks-publish.json"));
    let files = host_with_tools(&bin.path()).run_files(&d.path()).unwrap();
    assert_eq!(files.into_iter().map(|f| f.path).collect::<Vec<_>>(), [d.join("a.md")]);
}

#[test]
fn a_run_gone_while_its_state_is_read_is_left_out() {
    let d = TempDir::new();
    let runs = d.join(RUNS_DIR);
    put(&format!("{runs}/a/state.json"), "{\"run_id\": \"a\"}");
    // b's state.json goes before its stat, then, put back, between its stat and its cat.
    for program in ["stat", "cat"] {
        put(&format!("{runs}/b/state.json"), "{\"run_id\": \"b\"}");
        let bin = TempDir::new();
        tool_that_loses(&bin.path(), program, &format!("{runs}/b/state.json"));
        assert_eq!(run_ids(&bin.path(), &d.path()).unwrap(), ["a"], "{program}");
    }
}

#[test]
fn a_state_still_there_that_cannot_be_stat_ed_or_read_is_an_error() {
    let d = TempDir::new();
    put(&d.join(&format!("{RUNS_DIR}/a/state.json")), "{\"run_id\": \"a\"}");
    for program in ["stat", "cat"] {
        let bin = TempDir::new();
        tool(&bin.path(), program, "#!/bin/sh\necho Permission denied >&2; exit 1\n");
        let e = run_ids(&bin.path(), &d.path()).unwrap_err();
        assert!(e.0.contains("Permission denied"), "{program}: {e}");
    }
}

#[test]
fn session_log_finds_the_file_under_home() {
    let home = TempDir::new();
    put(&home.join(".claude/projects/-proj/abc-123.jsonl"), "log\n");
    put(&home.join(".pi/agent/sessions/x/2026_s-1.jsonl"), "pi\n");
    let host = ProcessHost::in_environment(
        environment(None, &[("HOME", &home.path()), ("CLAUDE_CONFIG_DIR", "")]).into_iter(),
        &Interrupt::new(),
    );
    assert_eq!(host.session_log("claude", "abc-123", None).unwrap().as_deref(), Some(&b"log\n"[..]));
    assert_eq!(host.session_log("pi", "s-1", None).unwrap().as_deref(), Some(&b"pi\n"[..]));
    assert_eq!(host.session_log("claude", "other", None).unwrap(), None);
    assert_eq!(host.session_log("claude", "*", None).unwrap(), None);
    assert_eq!(host.session_log("claude", "", None).unwrap(), None);
    assert_eq!(host.session_log("agy", "abc-123", None).unwrap(), None);
}

#[test]
fn session_log_given_lines_reads_only_the_file_s_last_ones() {
    let home = TempDir::new();
    put(&home.join(".claude/projects/-proj/abc-123.jsonl"), "one\ntwo\nthree\n");
    let env = environment(None, &[("HOME", &home.path()), ("CLAUDE_CONFIG_DIR", "")]);
    let host = ProcessHost::in_environment(env.into_iter(), &Interrupt::new());

    assert_eq!(host.session_log("claude", "abc-123", Some(2)).unwrap().as_deref(), Some(&b"two\nthree\n"[..]));
    assert_eq!(host.session_log("claude", "abc-123", Some(9)).unwrap().as_deref(), Some(&b"one\ntwo\nthree\n"[..]));
    assert_eq!(host.session_log("claude", "other", Some(2)).unwrap(), None);
}

#[test]
fn session_log_finds_claude_s_file_under_its_config_dir_else_under_home() {
    let (home, config) = (TempDir::new(), TempDir::new());
    let config = config.join("a dir");
    put(&home.join(".claude/projects/-proj/abc-123.jsonl"), "home\n");
    put(&format!("{config}/projects/-proj/abc-123.jsonl"), "config\n");
    let log = |dir: &str| {
        let env = environment(None, &[("HOME", &home.path()), ("CLAUDE_CONFIG_DIR", dir)]);
        ProcessHost::in_environment(env.into_iter(), &Interrupt::new()).session_log("claude", "abc-123", None).unwrap()
    };
    assert_eq!(log(&config).as_deref(), Some(&b"config\n"[..]));
    assert_eq!(log("").as_deref(), Some(&b"home\n"[..]));
    // Set for the orchestrator but not for the agent, as in a run in herdr.
    assert_eq!(log(&format!("{config}/other")).as_deref(), Some(&b"home\n"[..]));
}

#[test]
fn session_log_finds_codex_s_file_under_its_home_else_under_home() {
    let (home, codex_home) = (TempDir::new(), TempDir::new());
    let rollout = "sessions/2026/12/28/rollout-2026-12-28T18-53-29-01a2bdc9-348b.jsonl";
    put(&home.join(&format!(".codex/{rollout}")), "home\n");
    put(&codex_home.join(rollout), "moved\n");
    let log = |dir: &str| {
        let env = environment(None, &[("HOME", &home.path()), ("CODEX_HOME", dir)]);
        ProcessHost::in_environment(env.into_iter(), &Interrupt::new()).session_log("codex", "01a2bdc9-348b", None)
    };
    assert_eq!(log(&codex_home.path()).unwrap().as_deref(), Some(&b"moved\n"[..]));
    assert_eq!(log("").unwrap().as_deref(), Some(&b"home\n"[..]));
}

#[test]
fn a_session_log_removed_between_its_test_and_its_read_is_missing() {
    let home = TempDir::new();
    put(&home.join(".claude/projects/-proj/abc-123.jsonl"), "log\n");
    // session_log cats the path its glob expanded to under $HOME, relative to it.
    let bin = TempDir::new();
    tool_that_loses(&bin.path(), "cat", ".claude/projects/-proj/abc-123.jsonl");
    let host = ProcessHost::in_environment(
        environment(Some(&bin.path()), &[("HOME", &home.path()), ("CLAUDE_CONFIG_DIR", "")]).into_iter(),
        &Interrupt::new(),
    );
    assert_eq!(host.session_log("claude", "abc-123", None).unwrap(), None);
}

#[test]
fn run_metrics_reads_each_run_s_line() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let runs = d.join(RUNS_DIR);
    put(&format!("{runs}/a/metrics.json"), "{\"run\": \"a\"}");
    put(&format!("{runs}/b/metrics.json"), "{\"run\": \"b\"}\n");
    put(&format!("{runs}/c/state.json"), "{}");
    let metrics = host.run_metrics(&d.path()).unwrap();
    let runs_read: Vec<&str> = metrics.iter().filter_map(|m| m.get("run").and_then(Value::as_str)).collect();
    assert_eq!(runs_read, ["a", "b"]);
    put(&format!("{runs}/c/metrics.json"), "{");
    let e = host.run_metrics(&d.path()).unwrap_err();
    assert!(e.0.starts_with(&format!("corrupt metrics.json under {}/{RUNS_DIR}: ", d.path())), "{e}");
}

#[test]
fn a_forgotten_run_s_directory_goes_and_its_metrics_stay_in_place() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let runs = d.join(RUNS_DIR);
    for id in ["a", "b", "c"] {
        put(&format!("{runs}/{id}/state.json"), "{}");
    }
    put(&format!("{runs}/a/metrics.json"), "{\"run_id\": \"a\"}");
    // Pretty-printed, as by a human: archived as one line all the same.
    put(&format!("{runs}/b/metrics.json"), "{\n  \"run_id\": \"b\"\n}\n");
    put(&format!("{runs}/c/metrics.json"), "{\"run_id\": \"c\"}\n");
    let before = host.run_metrics(&d.path()).unwrap();
    host.forget_run(&d.path(), "b", RunScope::Every).unwrap();
    host.forget_run(&d.path(), "a", RunScope::Every).unwrap();
    assert!(!std::path::Path::new(&format!("{runs}/b")).exists());
    assert!(!std::path::Path::new(&format!("{runs}/a")).exists());
    assert!(std::path::Path::new(&format!("{runs}/c/state.json")).exists());
    assert_eq!(host.run_metrics(&d.path()).unwrap(), before);
    let archive = std::fs::read_to_string(d.join(".octoflow-ai/metrics-archive.jsonl")).unwrap();
    assert_eq!(archive, "{\"run_id\":\"b\"}\n{\"run_id\":\"a\"}\n");
}

#[test]
fn a_metrics_file_that_leads_out_of_its_run_directory_is_archived_only_outside_serve_s_scope() {
    for (scope, archive) in [(RunScope::Inside, None), (RunScope::Every, Some("{\"run_id\":\"x\"}\n"))] {
        let d = TempDir::new();
        let host = ProcessHost::local(&Interrupt::new());
        let runs = d.join(RUNS_DIR);
        put(&format!("{runs}/a/state.json"), "{}");
        put(&d.join("elsewhere.json"), "{\"run_id\": \"x\"}");
        std::os::unix::fs::symlink(d.join("elsewhere.json"), format!("{runs}/a/metrics.json")).unwrap();
        host.forget_run(&d.path(), "a", scope).unwrap();
        let archived = std::fs::read_to_string(d.join(".octoflow-ai/metrics-archive.jsonl")).ok();
        assert_eq!(archived.as_deref(), archive, "{scope:?}");
        assert!(!std::path::Path::new(&format!("{runs}/a")).exists(), "{scope:?}");
        assert!(std::path::Path::new(&d.join("elsewhere.json")).exists(), "{scope:?}");
    }
}

#[test]
fn a_forget_after_its_archive_line_was_written_does_not_write_it_twice() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let runs = d.join(RUNS_DIR);
    put(&format!("{runs}/a/metrics.json"), "{\"run_id\": \"a\"}");
    put(&d.join(".octoflow-ai/metrics-archive.jsonl"), "{\"run_id\":\"a\"}\n");
    host.forget_run(&d.path(), "a", RunScope::Every).unwrap();
    assert_eq!(host.run_metrics(&d.path()).unwrap(), [serde_json::json!({"run_id": "a"})]);
}

#[test]
fn a_run_without_metrics_is_forgotten_without_an_archive_line() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    put(&format!("{}/a/state.json", d.join(RUNS_DIR)), "{}");
    host.forget_run(&d.path(), "a", RunScope::Every).unwrap();
    assert!(!std::path::Path::new(&d.join(".octoflow-ai/metrics-archive.jsonl")).exists());
    assert!(!std::path::Path::new(&format!("{}/a", d.join(RUNS_DIR))).exists());
}

#[test]
fn forget_refuses_a_run_id_that_leads_out_of_the_runs_directory() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    put(&d.join(".octoflow-ai/keep"), "");
    // A metrics.json that ".." would lead to: refused before it is read, so that nothing is archived either.
    put(&d.join(".octoflow-ai/metrics.json"), "{\"run_id\": \"x\"}");
    for id in ["..", ".", "", "../x", "a/b"] {
        let e = host.forget_run(&d.path(), id, RunScope::Every).unwrap_err();
        assert!(e.0.contains("is not a name in the run directory"), "{id:?}: {e}");
    }
    assert!(std::path::Path::new(&d.join(".octoflow-ai/keep")).exists());
    assert!(!std::path::Path::new(&d.join(".octoflow-ai/metrics-archive.jsonl")).exists());
}

#[test]
fn a_run_the_archive_holds_twice_is_given_once() {
    // As two forgets of the run at once can leave it.
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    put(&d.join(".octoflow-ai/metrics-archive.jsonl"), "{\"run_id\":\"a\"}\n{\"run_id\":\"b\"}\n{\"run_id\":\"a\"}\n");
    let ids: Vec<Value> = host.run_metrics(&d.path()).unwrap().into_iter().map(|m| m["run_id"].clone()).collect();
    assert_eq!(ids, ["a", "b"]);
}

#[test]
fn append_adds_to_the_end_of_a_file_and_makes_a_missing_one() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let path = d.join("new/dir/log");
    host.append(&path, "one\n").unwrap();
    host.append(&path, "two\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
}

#[test]
fn a_corrupt_metrics_file_stops_the_forget_before_anything_goes() {
    let d = TempDir::new();
    let host = ProcessHost::local(&Interrupt::new());
    let runs = d.join(RUNS_DIR);
    put(&format!("{runs}/a/metrics.json"), "{");
    let e = host.forget_run(&d.path(), "a", RunScope::Every).unwrap_err();
    assert!(e.0.starts_with(&format!("corrupt {runs}/a/metrics.json: ")), "{e}");
    assert!(std::path::Path::new(&format!("{runs}/a/metrics.json")).exists());
}

// -- Pull requests ---------------------------------------------------------------------------------------------------

const URL: &str = "https://github.com/o/r/pull/7";

/// A Host with the fake gh, printing prints and exiting with status, and the fake gh's directory.
fn gh_host(prints: &str, says: &str, status: i32) -> (ProcessHost, TempDir) {
    let bin = TempDir::new();
    fake_gh(&bin.path());
    put(&bin.join("prints"), prints);
    put(&bin.join("says"), says);
    put(&bin.join("status"), &status.to_string());
    (host_with_tools(&bin.path()), bin)
}

#[test]
fn pull_request_state() {
    let project = TempDir::new();
    let open = format!("{{\"state\": \"OPEN\", \"headRefOid\": \"{}\", \"closedAt\": null}}", "a".repeat(40));
    let (host, bin) = gh_host(&open, "", 0);
    let pr = host.pull_request(&project.path(), URL).unwrap();
    assert_eq!(pr, PullRequest { state: "OPEN".into(), head_ref_oid: "a".repeat(40), closed_at: None });
    assert_eq!(gh_argv(&bin.path()), ["pr", "view", URL, "--json", "state,headRefOid,closedAt"]);
    let head = "b".repeat(64);
    let at = "2026-10-01T12:00:00Z";
    let merged = format!("{{\"state\": \"MERGED\", \"headRefOid\": \"{head}\", \"closedAt\": \"{at}\"}}");
    let (host, _bin) = gh_host(&merged, "", 0);
    assert_eq!(host.pull_request(&project.path(), URL).unwrap().closed_at.as_deref(), Some("2026-10-01T12:00:00Z"));
}

#[test]
fn pull_request_unexpected_output() {
    let open = |key: &str, value: &str| {
        let mut fields = vec![
            ("state", "\"OPEN\"".to_string()),
            ("headRefOid", format!("\"{}\"", "a".repeat(40))),
            ("closedAt", "null".to_string()),
        ];
        fields.retain(|(k, _)| *k != key);
        if !value.is_empty() {
            fields.push((key, value.to_string()));
        }
        format!("{{{}}}", fields.iter().map(|(k, v)| format!("\"{k}\": {v}")).collect::<Vec<_>>().join(", "))
    };
    for (out, why) in [
        ("not json".to_string(), ": "),
        ("[]".to_string(), ": array where an object with \"state\" belongs"),
        ("\"x\"".to_string(), ": string where an object with \"state\" belongs"),
        ("null".to_string(), ": null where an object with \"state\" belongs"),
        ("{\"state\": \"MERGED\"}".to_string(), ": \"headRefOid\" is missing"),
        ("{\"state\": 5}".to_string(), ", not a pull request's state"),
        (open("headRefOid", "\"main\""), ", not a pull request's state"),
        // A head that is no commit is judged before closedAt is read.
        ("{\"state\": \"OPEN\", \"headRefOid\": \"main\"}".to_string(), ", not a pull request's state"),
        (open("headRefOid", "7"), ": headRefOid is number, not a string"),
        (open("closedAt", "5"), ", not a pull request's state"),
        (open("state", "1"), ", not a pull request's state"),
    ] {
        let (host, _bin) = gh_host(&out, "", 0);
        let e = host.pull_request("/", URL).unwrap_err();
        let GhError::Failed(e) = e else { panic!("{out}: {e:?}") };
        let printed = format!("gh pr view {URL} printed {out:?}");
        assert!(e.0.starts_with(&format!("{printed}{why}")), "{out}: {e}");
    }
}

#[test]
fn unusable_gh() {
    let (host, _bin) = gh_host("", "gh auth login\n", 4);
    let e = host.pull_request("/", URL).unwrap_err();
    assert_eq!(
        e,
        GhError::Unusable(OrchestratorError(format!(
            "gh pr view {URL} --json state,headRefOid,closedAt (in /) failed with status 4: gh auth login"
        )))
    );
    let (host, _bin) = gh_host("", "HTTP 502", 1);
    let e = host.pull_request("/", URL).unwrap_err();
    assert!(matches!(&e, GhError::Failed(e) if e.0.ends_with("failed: HTTP 502")), "{e:?}");
    let said = format!("gh pr view {URL} --json state,headRefOid,closedAt (in /) failed: HTTP 502");
    assert_eq!(OrchestratorError::from(e).0, said);
    // gh is not installed: sh's status 127.
    let bin = TempDir::new();
    std::os::unix::fs::symlink("/bin/sh", bin.join("sh")).unwrap();
    let host = ProcessHost::in_environment(environment(None, &[("PATH", &bin.path())]).into_iter(), &Interrupt::new());
    assert!(matches!(host.pull_request("/", URL), Err(GhError::Unusable(_))));
}

#[test]
fn merge_view() {
    let pr = "{\"state\": \"OPEN\", \"isDraft\": true, \"mergeable\": \"MERGEABLE\", \"body\": \"text\"}";
    let (host, bin) = gh_host(pr, "", 0);
    let merge = host.pull_request_merge("/", URL).unwrap();
    assert_eq!(
        merge,
        PullRequestMerge { state: "OPEN".into(), is_draft: true, mergeable: "MERGEABLE".into(), body: "text".into() }
    );
    assert_eq!(gh_argv(&bin.path()), ["pr", "view", URL, "--json", "state,isDraft,mergeable,body"]);
    let not_a_state = ", not a pull request's state";
    for (bad, why) in [
        (pr.replace("MERGEABLE", "BLOCKED"), not_a_state),
        (pr.replace("\"MERGEABLE\"", "[\"MERGEABLE\"]"), not_a_state),
        (pr.replace("true", "\"yes\""), not_a_state),
        (pr.replace("\"text\"", "null"), not_a_state),
        ("{\"state\": \"OPEN\"}".to_string(), ": \"isDraft\" is missing"),
        ("{\"state\": 1}".to_string(), not_a_state),
        ("{\"state\": \"OPEN\", \"isDraft\": false, \"mergeable\": \"UNKNOWN\"}".to_string(), ": \"body\" is missing"),
        ("[1]".to_string(), ": array where an object with \"state\" belongs"),
    ] {
        let (host, _bin) = gh_host(&bad, "", 0);
        let e = OrchestratorError::from(host.pull_request_merge("/", URL).unwrap_err());
        let printed = format!("gh pr view {URL} printed {bad:?}");
        assert!(e.0.starts_with(&format!("{printed}{why}")), "{bad}: {e}");
    }
    let (host, _bin) = gh_host("", "gh auth login\n", 4);
    assert!(matches!(host.pull_request_merge("/", URL), Err(GhError::Unusable(_))));
}

#[test]
fn state_view() {
    let pr = "{\"state\": \"MERGED\", \"isDraft\": false}";
    let (host, bin) = gh_host(pr, "", 0);
    let found = host.pull_request_state("/", URL).unwrap();
    assert_eq!(found, PullRequestState { state: "MERGED".into(), is_draft: false });
    assert_eq!(gh_argv(&bin.path()), ["pr", "view", URL, "--json", "state,isDraft"]);
    let not_a_state = ", not a pull request's state";
    for (bad, why) in [
        (pr.replace("false", "\"no\""), not_a_state),
        ("{\"state\": null, \"isDraft\": true}".to_string(), not_a_state),
        ("{\"state\": \"OPEN\"}".to_string(), ": \"isDraft\" is missing"),
    ] {
        let (host, _bin) = gh_host(&bad, "", 0);
        let e = OrchestratorError::from(host.pull_request_state("/", URL).unwrap_err());
        assert!(e.0.starts_with(&format!("gh pr view {URL} printed {bad:?}{why}")), "{bad}: {e}");
    }
    let (host, _bin) = gh_host("", "gh auth login\n", 4);
    assert!(matches!(host.pull_request_state("/", URL), Err(GhError::Unusable(_))));
    // A URL gh would take for a flag is refused before gh runs.
    let (host, bin) = gh_host(pr, "", 0);
    let e = host.pull_request_state("/", "--web").unwrap_err();
    assert_eq!(e, GhError::Unusable(OrchestratorError("\"--web\" is no pull request's URL".into())));
    assert!(!std::path::Path::new(&bin.join("gh-argv")).exists(), "gh ran");
}

/// A check run node of a statusCheckRollup, as gh and GitHub's GraphQL API give it.
fn check_run(name: &str, status: &str, conclusion: &str) -> String {
    let conclusion = if conclusion.is_empty() { "null".to_string() } else { format!("\"{conclusion}\"") };
    format!(
        "{{\"__typename\": \"CheckRun\", \"name\": \"{name}\", \"status\": \"{status}\", \"conclusion\": \
         {conclusion}, \"detailsUrl\": \"https://ci/{name}\"}}"
    )
}

/// A commit status node of a statusCheckRollup.
fn status_context(context: &str, state: &str, target: &str) -> String {
    format!("{{\"__typename\": \"StatusContext\", \"context\": \"{context}\", \"state\": \"{state}\", \"targetUrl\": {target}}}")
}

/// gh api graphql's reply for a commit whose statusCheckRollup has nodes, or none for null.
fn commit_reply(nodes: Option<&[String]>) -> String {
    let rollup = match nodes {
        Some(nodes) => format!("{{\"contexts\": {{\"nodes\": [{}]}}}}", nodes.join(", ")),
        None => "null".to_string(),
    };
    format!("{{\"data\": {{\"repository\": {{\"object\": {{\"statusCheckRollup\": {rollup}}}}}}}}}")
}

fn check(name: &str, outcome: CheckOutcome, url: Option<&str>) -> Check {
    Check { name: name.into(), outcome, url: url.map(String::from) }
}

/// The head commit of the open pull request open_pr prints.
const HEAD: &str = "dddddddddddddddddddddddddddddddddddddddd";

/// What gh pr view prints of an open pull request whose head is HEAD, with fields, JSON object members, after.
fn open_pr(fields: &str) -> String {
    format!("{{\"state\": \"OPEN\", \"headRefOid\": \"{HEAD}\", {fields}}}")
}

#[test]
fn watched_open_pr() {
    use CheckOutcome::{Failed, Passed, Pending};
    let nodes = [
        check_run("build", "COMPLETED", "SUCCESS"),
        check_run("lint", "COMPLETED", "NEUTRAL"),
        check_run("docs", "COMPLETED", "SKIPPED"),
        check_run("test", "COMPLETED", "FAILURE"),
        check_run("slow", "COMPLETED", "TIMED_OUT"),
        check_run("queued", "QUEUED", ""),
        check_run("running", "IN_PROGRESS", ""),
        status_context("jenkins", "SUCCESS", "\"https://jenkins/1\""),
        status_context("sonar", "PENDING", "null"),
        status_context("expected", "EXPECTED", "\"\""),
        status_context("broken", "ERROR", "null"),
        status_context("red", "FAILURE", "null"),
    ];
    let pr = open_pr(&format!("\"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": [{}]", nodes.join(", ")));
    let (host, bin) = gh_host(&pr, "", 0);
    let watched = host.watched_pr("/", URL).unwrap();
    let checks = vec![
        check("build", Passed, Some("https://ci/build")),
        check("lint", Passed, Some("https://ci/lint")),
        check("docs", Passed, Some("https://ci/docs")),
        check("test", Failed, Some("https://ci/test")),
        check("slow", Failed, Some("https://ci/slow")),
        check("queued", Pending, Some("https://ci/queued")),
        check("running", Pending, Some("https://ci/running")),
        check("jenkins", Passed, Some("https://jenkins/1")),
        check("sonar", Pending, None),
        check("expected", Pending, None),
        check("broken", Failed, None),
        check("red", Failed, None),
    ];
    assert_eq!(watched, WatchedPr::Open { head: HEAD.into(), conflicting: None, checks });
    assert_eq!(
        gh_argv(&bin.path()),
        [
            "pr",
            "view",
            URL,
            "--json",
            "state,mergeable,statusCheckRollup,mergeCommit,mergedAt,baseRefName,headRefName,headRefOid"
        ]
    );
    // GitHub not having worked out whether it merges is not a conflict.
    let pr = open_pr("\"mergeable\": \"UNKNOWN\", \"statusCheckRollup\": []");
    let (host, _bin) = gh_host(&pr, "", 0);
    let unknown = host.watched_pr("/", URL).unwrap();
    assert_eq!(unknown, WatchedPr::Open { head: HEAD.into(), conflicting: None, checks: vec![] });
    let (host, _bin) = gh_host("{\"state\": \"CLOSED\"}", "", 0);
    assert_eq!(host.watched_pr("/", URL).unwrap(), WatchedPr::Closed);
}

#[test]
fn failed_checks_give_a_status_s_description_and_an_actions_job_s_log() {
    let head = "d".repeat(40);
    let job = "https://github.com/o/r/actions/runs/11/job/22";
    let nodes = [
        check_run("lint", "COMPLETED", "SUCCESS"),
        check_run("jenkins", "COMPLETED", "FAILURE"),
        format!(
            "{{\"__typename\": \"CheckRun\", \"name\": \"test\", \"status\": \"COMPLETED\", \"conclusion\": \
             \"FAILURE\", \"detailsUrl\": \"{job}\"}}"
        ),
        "{\"__typename\": \"StatusContext\", \"context\": \"sonar\", \"state\": \"FAILURE\", \"targetUrl\": null, \
         \"description\": \"Quality gate failed\"}"
            .to_string(),
    ];
    let (host, bin) = gh_host("", "", 0);
    put(&bin.join("prints-api"), &commit_reply(Some(&nodes)));
    let log: Vec<String> = (1..=FAILED_LOG_LINES + 5).map(|i| format!("line {i}")).collect();
    put(&bin.join("prints-run"), &log.join("\n"));
    let failed = host.failed_checks("/", URL, &head).unwrap();
    let tail = format!("(5 earlier lines left out)\n{}", log[5..].join("\n"));
    assert_eq!(
        failed,
        [
            FailedCheck {
                name: "jenkins".into(),
                url: Some("https://ci/jenkins".into()),
                description: None,
                log: None
            },
            FailedCheck { name: "test".into(), url: Some(job.into()), description: None, log: Some(tail) },
            FailedCheck { name: "sonar".into(), url: None, description: Some("Quality gate failed".into()), log: None },
        ]
    );
    // The last gh call was the job's log.
    assert_eq!(gh_argv(&bin.path()), ["run", "view", "11", "--job", "22", "--log-failed", "--repo", "github.com/o/r"]);
    // A log gh cannot give says why, and fails nothing.
    put(&bin.join("says"), "HTTP 410: log expired");
    put(&bin.join("status-run"), "1");
    let failed = host.failed_checks("/", URL, &head).unwrap();
    let log = failed[1].log.as_deref().unwrap_or_default();
    let argv = "gh run view 11 --job 22 --log-failed --repo github.com/o/r";
    assert_eq!(log, format!("(gh could not give the log: {argv} (in /) failed: HTTP 410: log expired)"));
    // gh failing at the query: a failure the caller asks again after.
    put(&bin.join("status"), "1");
    assert!(matches!(host.failed_checks("/", URL, &head), Err(GhError::Failed(_))));
}

#[test]
fn an_actions_job_is_told_by_its_url() {
    assert_eq!(
        actions_job("https://github.com/o/r/actions/runs/11/job/22?pr=7"),
        Some(("github.com/o/r".to_string(), "11", "22"))
    );
    for other in [
        "https://ci/build",
        "https://github.com/o/r/actions/runs/11",
        "https://github.com/o/r/actions/runs/x/job/22",
        "http://github.com/o/r/actions/runs/11/job/22",
        "https://github.com//r/actions/runs/11/job/22",
    ] {
        assert_eq!(actions_job(other), None, "{other}");
    }
}

#[test]
fn a_short_log_is_kept_whole() {
    assert_eq!(log_tail("a\nb\n\n"), "a\nb");
}

/// A fake gh in bin for review_threads: a graphql query prints prints-graphql; a permission ask, `api --hostname H
/// repos/O/R/collaborators/LOGIN/permission`, prints perm-LOGIN, or fails as GitHub's 404 when there is none. Each
/// call's arguments are appended to gh-calls, one line each, NUL-separated.
fn review_gh(bin: &str) {
    tool(
        bin,
        "gh",
        "#!/bin/sh\nd=$(dirname \"$0\")\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done >> \"$d/gh-calls\"\n\
         echo >> \"$d/gh-calls\"\n\
         case \"$4\" in graphql) cat \"$d/prints-graphql\"; exit $(cat \"$d/status\" 2>/dev/null || echo 0);; esac\n\
         login=$(echo \"$4\" | cut -d/ -f5)\n\
         cat \"$d/perm-$login\" 2>/dev/null && exit 0\necho 'gh: Not Found (HTTP 404)' >&2\nexit 1\n",
    );
}

/// The calls review_gh in bin got, each its arguments.
fn review_gh_calls(bin: &str) -> Vec<Vec<String>> {
    read(&format!("{bin}/gh-calls")).lines().map(|l| l.split_terminator('\0').map(String::from).collect()).collect()
}

/// A review thread node of REVIEW_THREADS_QUERY's reply: id, resolved or not, its comments (id, author node) in
/// order, the author node's JSON as given ("null" for a deleted account), all of the thread's; each after the first
/// a reply to the first, as GitHub links replies.
fn thread_node(id: &str, resolved: bool, comments: &[(&str, &str)]) -> String {
    let first = comments.first().map(|(cid, _)| *cid);
    let comments: Vec<String> = comments
        .iter()
        .enumerate()
        .map(|(i, (cid, author))| {
            let reply_to = match first {
                Some(first) if i > 0 => format!("{{\"id\": \"{first}\"}}"),
                _ => "null".to_string(),
            };
            format!(
                "{{\"id\": \"{cid}\", \"replyTo\": {reply_to}, \"author\": {author}, \"body\": \"says {cid}\", \
                 \"diffHunk\": \"@@ -1 +1 @@\"}}"
            )
        })
        .collect();
    format!(
        "{{\"id\": \"{id}\", \"isResolved\": {resolved}, \"path\": \"src/{id}.rs\", \"line\": 4, \
         \"comments\": {{\"totalCount\": {}, \"nodes\": [{}]}}}}",
        comments.len(),
        comments.join(", ")
    )
}

/// An author node of a user, or of a bot, by login.
fn user(login: &str) -> String {
    format!("{{\"__typename\": \"User\", \"login\": \"{login}\"}}")
}

/// REVIEW_THREADS_QUERY's reply holding nodes.
fn threads_reply(nodes: &[String]) -> String {
    format!(
        "{{\"data\": {{\"repository\": {{\"pullRequest\": {{\"reviewThreads\": {{\"nodes\": [{}]}}}}}}}}}}",
        nodes.join(", ")
    )
}

#[test]
fn review_threads_are_the_unresolved_ones_each_newest_author_asked_once() {
    let bin = TempDir::new();
    review_gh(&bin.path());
    let bot = "{\"__typename\": \"Bot\", \"login\": \"helper\"}";
    let nodes = [
        thread_node("a", false, &[("c1", &user("bob")), ("c2", &user("alice"))]),
        thread_node("resolved", true, &[("c3", &user("alice"))]),
        thread_node("b", false, &[("c4", &user("bob"))]),
        thread_node("c", false, &[("c5", &user("alice"))]),
        thread_node("d", false, &[("c6", &user("carol"))]),
        thread_node("e", false, &[("c7", &user("dave"))]),
        thread_node("f", false, &[("c8", &user("alice")), ("c9", bot)]),
        thread_node("g", false, &[("c10", "null")]),
        // An Enterprise Managed User's login.
        thread_node("h", false, &[("c11", &user("jdoe_acme"))]),
        thread_node("i", false, &[("c12", &user("x/../admin"))]),
        thread_node("empty", false, &[]),
    ];
    put(&bin.join("prints-graphql"), &threads_reply(&nodes));
    put(&bin.join("perm-alice"), "{\"permission\": \"admin\", \"role_name\": \"admin\"}");
    put(&bin.join("perm-bob"), "{\"permission\": \"read\", \"role_name\": \"triage\"}");
    put(&bin.join("perm-jdoe_acme"), "{\"permission\": \"write\", \"role_name\": \"write\"}");
    put(&bin.join("perm-carol"), "{\"permission\": \"write\", \"role_name\": \"maintain\"}");
    let host = host_with_tools(&bin.path());
    let threads = host.review_threads("/", "https://ghe.example/o/r/pull/7", &[]).unwrap();
    let read: Vec<(&str, Vec<bool>)> =
        threads.iter().map(|t| (t.id.as_str(), t.comments.iter().map(|c| c.heeded).collect())).collect();
    // dave is no user GitHub knows (404); a bot and a deleted account write nothing.
    let writes = |id: &'static str, flags: &[bool]| (id, flags.to_vec());
    assert_eq!(
        read,
        [
            writes("a", &[false, true]),
            writes("b", &[false]),
            writes("c", &[true]),
            writes("d", &[true]),
            writes("e", &[false]),
            writes("f", &[true, false]),
            writes("g", &[false]),
            writes("h", &[true]),
            // A login that would change the path asked is asked nothing.
            writes("i", &[false]),
        ]
    );
    assert_eq!(
        threads[0],
        ReviewThread {
            id: "a".into(),
            path: "src/a.rs".into(),
            line: Some(4),
            diff_hunk: "@@ -1 +1 @@".into(),
            comments: vec![
                ReviewComment { id: "c1".into(), author: Some("bob".into()), body: "says c1".into(), heeded: false },
                ReviewComment { id: "c2".into(), author: Some("alice".into()), body: "says c2".into(), heeded: true },
            ],
        }
    );
    assert_eq!(threads[6].comments[0].author, None);
    let calls = review_gh_calls(&bin.path());
    assert_eq!(calls[0][..4], ["api", "--hostname", "ghe.example", "graphql"]);
    assert_eq!(calls[0][4..6], ["-f".to_string(), format!("query={REVIEW_THREADS_QUERY}")]);
    assert_eq!(calls[0][6..], ["-f", "owner=o", "-f", "repo=r", "-F", "number=7"]);
    // Each user asked once, in the order their comments came.
    let asked: Vec<&str> = calls[1..].iter().map(|c| c[3].as_str()).collect();
    let path = |login: &str| format!("repos/o/r/collaborators/{login}/permission");
    assert_eq!(asked, [path("bob"), path("alice"), path("carol"), path("dave"), path("jdoe_acme")]);
}

#[test]
fn a_named_bot_is_heeded_unasked_and_no_user_passes_for_one() {
    let bin = TempDir::new();
    review_gh(&bin.path());
    let bot = |login: &str| format!("{{\"__typename\": \"Bot\", \"login\": \"{login}\"}}");
    let nodes = [
        thread_node("copilot", false, &[("c1", &bot("copilot-pull-request-reviewer"))]),
        // Named with [bot] and in another case: GitHub's GraphQL API gives the slug alone.
        thread_node("rabbit", false, &[("c2", &bot("coderabbitai"))]),
        thread_node("unnamed", false, &[("c3", &bot("helper"))]),
        // A user whose login is a named bot's slug is asked their permission as any user is.
        thread_node("posing", false, &[("c4", &user("copilot-pull-request-reviewer"))]),
        thread_node("reader", false, &[("c5", &user("bob"))]),
        // The bot's comment that opens the thread counts; its replies, to itself or to a reader who may have prompted it,
        // do not. GitHub gives every reply a replyTo.
        thread_node(
            "prompted",
            false,
            &[
                ("c6", &bot("coderabbitai")),
                ("c7", &bot("coderabbitai")),
                ("c8", &user("bob")),
                ("c9", &bot("coderabbitai")),
            ],
        ),
        // Nor its reply in a thread a reader opened.
        thread_node("asked", false, &[("c10", &user("bob")), ("c11", &bot("copilot-pull-request-reviewer"))]),
        // Nor a comment that only looks first because the thread is longer than the comments read.
        thread_node("long", false, &[("c12", &bot("copilot-pull-request-reviewer"))])
            .replace("\"totalCount\": 1", "\"totalCount\": 101"),
        // Nor its reply left alone once the comment it answers is deleted, while GitHub still links the two.
        thread_node("orphan", false, &[("c13", &bot("coderabbitai"))])
            .replace("\"replyTo\": null", "\"replyTo\": {\"id\": \"gone\"}"),
    ];
    put(&bin.join("prints-graphql"), &threads_reply(&nodes));
    put(&bin.join("perm-bob"), "{\"permission\": \"read\", \"role_name\": \"read\"}");
    let bots = ["copilot-pull-request-reviewer".to_string(), " CodeRabbitAI[BOT] ".to_string()];
    let threads = host_with_tools(&bin.path()).review_threads("/", URL, &bots).unwrap();
    let heeded: Vec<(&str, Vec<bool>)> =
        threads.iter().map(|t| (t.id.as_str(), t.comments.iter().map(|c| c.heeded).collect())).collect();
    let flags = |id: &'static str, flags: &[bool]| (id, flags.to_vec());
    assert_eq!(
        heeded,
        [
            flags("copilot", &[true]),
            flags("rabbit", &[true]),
            flags("unnamed", &[false]),
            flags("posing", &[false]),
            flags("reader", &[false]),
            flags("prompted", &[true, false, false, false]),
            flags("asked", &[false, false]),
            flags("long", &[false]),
            flags("orphan", &[false]),
        ]
    );
    let asked: Vec<String> = review_gh_calls(&bin.path())[1..].iter().map(|c| c[3].clone()).collect();
    let path = |login: &str| format!("repos/o/r/collaborators/{login}/permission");
    assert_eq!(asked, [path("copilot-pull-request-reviewer"), path("bob")]);
}

#[test]
fn review_threads_without_a_comment_count_are_not_read() {
    let bin = TempDir::new();
    review_gh(&bin.path());
    let node = thread_node("a", false, &[("c1", &user("alice"))]).replace("\"totalCount\": 1, ", "");
    put(&bin.join("prints-graphql"), &threads_reply(&[node]));
    let e = host_with_tools(&bin.path()).review_threads("/", URL, &[]).unwrap_err();
    assert!(matches!(&e, GhError::Failed(e) if e.0.contains("\"totalCount\" is missing")), "{e:?}");
}

#[test]
fn review_threads_unexpected_output() {
    for (bad, why) in [
        ("{\"data\": {\"repository\": {\"pullRequest\": null}}}".to_string(), "null where an object"),
        (threads_reply(&["{\"id\": \"a\", \"isResolved\": \"no\"}".to_string()]), "isResolved is not a boolean"),
        (threads_reply(&[thread_node("a", false, &[]).replace("4", "\"4\"")]), "line is string, not a line number"),
        (threads_reply(&[thread_node("a", false, &[("c1", "{\"login\": \"x\"}")])]), "\"__typename\" is missing"),
    ] {
        let bin = TempDir::new();
        review_gh(&bin.path());
        put(&bin.join("prints-graphql"), &bad);
        let e = host_with_tools(&bin.path()).review_threads("/", URL, &[]).unwrap_err();
        assert!(matches!(&e, GhError::Failed(e) if e.0.contains(why)), "{bad}: {e:?}");
    }
    let bin = TempDir::new();
    review_gh(&bin.path());
    put(&bin.join("prints-graphql"), "");
    put(&bin.join("status"), "4");
    assert!(matches!(host_with_tools(&bin.path()).review_threads("/", URL, &[]), Err(GhError::Unusable(_))));
    let (host, _bin) = gh_host("", "", 0);
    assert!(matches!(host.review_threads("/", "https://github.com/o/r/issues/7", &[]), Err(GhError::Unusable(_))));
}

#[test]
fn a_permission_gh_fails_to_give_fails_the_read() {
    let bin = TempDir::new();
    review_gh(&bin.path());
    put(&bin.join("prints-graphql"), &threads_reply(&[thread_node("a", false, &[("c1", &user("alice"))])]));
    put(&bin.join("perm-alice"), "not json");
    assert!(matches!(host_with_tools(&bin.path()).review_threads("/", URL, &[]), Err(GhError::Failed(_))));
}

/// A fake gh in bin for issue: `issue view` prints prints-issue and exits with the status in status (0 without
/// one); `api --hostname H --paginate ...`, the comments' read, prints prints-comments (nothing without it) and exits
/// with the status in comments-status; a permission ask, `api --hostname H repos/O/R/collaborators/LOGIN/permission`,
/// prints perm-LOGIN, or fails as GitHub's 404 when there is none; any other `api` call prints prints-repo. Each
/// call's arguments are appended to gh-calls, as review_gh appends them.
fn issue_gh(bin: &str) {
    tool(
        bin,
        "gh",
        "#!/bin/sh\nd=$(dirname \"$0\")\nfor a in \"$@\"; do printf '%s\\0' \"$a\"; done >> \"$d/gh-calls\"\n\
         echo >> \"$d/gh-calls\"\n\
         case \"$1\" in issue) cat \"$d/prints-issue\"; exit $(cat \"$d/status\" 2>/dev/null || echo 0);; esac\n\
         case \"$4\" in --paginate) cat \"$d/prints-comments\" 2>/dev/null\n\
           exit $(cat \"$d/comments-status\" 2>/dev/null || echo 0);; esac\n\
         case \"$4\" in */permission) login=$(echo \"$4\" | cut -d/ -f5)\n\
           cat \"$d/perm-$login\" 2>/dev/null && exit 0; echo 'gh: Not Found (HTTP 404)' >&2; exit 1;; esac\n\
         cat \"$d/prints-repo\"\n",
    );
}

/// `gh issue view 7`'s JSON: issue 7 of o/r on ghe.example in state, its body by author (an author node's JSON, "null"
/// for none).
fn issue_reply(state: &str, author: &str) -> String {
    format!(
        "{{\"number\": 7, \"title\": \"Make it faster\", \"body\": \"The body\", \"author\": {author}, \
         \"state\": \"{state}\", \"url\": \"https://ghe.example/o/r/issues/7\"}}"
    )
}

/// The issue's author node in gh issue view's JSON, a bot or not.
fn issue_author(login: &str, bot: bool) -> String {
    format!("{{\"id\": \"U_1\", \"is_bot\": {bot}, \"login\": \"{login}\", \"name\": \"\"}}")
}

/// One comment as ISSUE_COMMENTS_JQ prints it: its author's login (None for a deleted account, whose type is then
/// null too), account type and body.
fn comment_line(login: Option<&str>, kind: &str, body: &str) -> String {
    let (login, kind) = match login {
        Some(login) => (Value::from(login), Value::from(kind)),
        None => (Value::Null, Value::Null),
    };
    serde_json::json!({"login": login, "type": kind, "body": body}).to_string()
}

#[test]
fn an_issue_is_read_with_its_default_branch_and_each_authors_permission_asked_once() {
    let bin = TempDir::new();
    issue_gh(&bin.path());
    let comments = [
        comment_line(Some("bob"), "User", "by bob"),
        comment_line(Some("alice"), "User", "by alice\non two lines"),
        // An App may share its login with the writer who owns it; its comments are still a bot's.
        comment_line(Some("acme"), "Bot", "by a bot"),
        comment_line(None, "", "by a deleted account"),
        comment_line(Some("bob"), "User", "by bob again"),
        comment_line(Some("dave"), "User", "by dave"),
        comment_line(Some("old-org"), "Organization", "by an organization"),
    ];
    put(&bin.join("prints-issue"), &issue_reply("OPEN", &issue_author("alice", false)));
    put(&bin.join("prints-repo"), "{\"name\": \"r\", \"default_branch\": \"trunk\"}");
    put(&bin.join("prints-comments"), &(comments.join("\n") + "\n"));
    put(&bin.join("perm-alice"), "{\"permission\": \"write\", \"role_name\": \"write\"}");
    put(&bin.join("perm-acme"), "{\"permission\": \"admin\", \"role_name\": \"admin\"}");
    put(&bin.join("perm-bob"), "{\"permission\": \"read\", \"role_name\": \"read\"}");
    let issue = host_with_tools(&bin.path()).issue("/", 7).unwrap();
    let text = |author: Option<&str>, body: &str, by_writer| IssueText {
        author: author.map(String::from),
        body: body.into(),
        by_writer,
    };
    assert_eq!(
        issue,
        Issue {
            number: 7,
            title: "Make it faster".into(),
            url: "https://ghe.example/o/r/issues/7".into(),
            open: true,
            body: text(Some("alice"), "The body", true),
            comments: vec![
                text(Some("bob"), "by bob", false),
                text(Some("alice"), "by alice\non two lines", true),
                text(Some("acme"), "by a bot", false),
                text(None, "by a deleted account", false),
                text(Some("bob"), "by bob again", false),
                // dave is no user GitHub knows (404).
                text(Some("dave"), "by dave", false),
                text(Some("old-org"), "by an organization", false),
            ],
            default_branch: "trunk".into(),
        }
    );
    let calls = review_gh_calls(&bin.path());
    assert_eq!(calls[0], ["issue", "view", "7", "--json", "number,title,body,author,state,url"]);
    assert_eq!(calls[1], ["api", "--hostname", "ghe.example", "repos/o/r"]);
    let comments_path = "repos/o/r/issues/7/comments";
    assert_eq!(calls[2], ["api", "--hostname", "ghe.example", "--paginate", comments_path, "--jq", ISSUE_COMMENTS_JQ]);
    // Each user asked once, in the order their texts came; the bot, the organization and the deleted account not at
    // all.
    let asked: Vec<&str> = calls[3..].iter().map(|c| c[3].as_str()).collect();
    let path = |login: &str| format!("repos/o/r/collaborators/{login}/permission");
    assert_eq!(asked, [path("alice"), path("bob"), path("dave")]);
}

#[test]
fn a_closed_issue_reads_as_not_open() {
    let bin = TempDir::new();
    issue_gh(&bin.path());
    put(&bin.join("prints-issue"), &issue_reply("CLOSED", "null"));
    put(&bin.join("prints-repo"), "{\"default_branch\": \"main\"}");
    let issue = host_with_tools(&bin.path()).issue("/", 7).unwrap();
    assert!(!issue.open && issue.comments.is_empty());
    assert_eq!((issue.body.author, issue.body.by_writer), (None, false));
}

#[test]
fn an_issue_gh_fails_to_give_or_prints_wrong_is_an_error_naming_the_command() {
    let reply = issue_reply("OPEN", "null");
    let main = "{\"default_branch\": \"main\"}";
    for (issue, repo, comments, why) in [
        (reply.replace("\"OPEN\"", "\"MERGED\""), main, "", "state is \"MERGED\""),
        (reply.replace("\"number\": 7", "\"number\": 8"), main, "", "number is 8, not 7"),
        (reply.replace("/issues/7", "/pull/7"), main, "", "is not issue 7's page"),
        (reply.clone(), "{\"default_branch\": null}", "", "gh api repos/o/r printed"),
        (reply.clone(), main, "not json\n", "gh api repos/o/r/issues/7/comments printed \"not json\""),
        (reply.clone(), main, "{\"login\": \"x\", \"type\": 1, \"body\": \"\"}\n", "type is number"),
    ] {
        let bin = TempDir::new();
        issue_gh(&bin.path());
        put(&bin.join("prints-issue"), &issue);
        put(&bin.join("prints-repo"), repo);
        put(&bin.join("prints-comments"), comments);
        let e = host_with_tools(&bin.path()).issue("/", 7).unwrap_err();
        assert!(matches!(&e, GhError::Failed(e) if e.0.contains(why)), "{issue} {comments}: {e:?}");
    }
    // gh's own failures: no such issue, gh logged out, and a page of comments gh could not read.
    let bin = TempDir::new();
    issue_gh(&bin.path());
    put(&bin.join("prints-issue"), "GraphQL: Could not resolve to an issue or pull request with the number of 7.");
    put(&bin.join("status"), "1");
    let e = host_with_tools(&bin.path()).issue("/", 7).unwrap_err();
    assert!(matches!(&e, GhError::Failed(e) if e.0.contains("gh issue view 7")), "{e:?}");
    put(&bin.join("status"), "4");
    let e = host_with_tools(&bin.path()).issue("/", 7).unwrap_err();
    assert!(matches!(&e, GhError::Unusable(e) if e.0.contains("gh issue view 7")), "{e:?}");
    put(&bin.join("prints-issue"), &reply);
    put(&bin.join("prints-repo"), main);
    put(&bin.join("status"), "0");
    put(&bin.join("comments-status"), "1");
    let e = host_with_tools(&bin.path()).issue("/", 7).unwrap_err();
    assert!(matches!(&e, GhError::Failed(e) if e.0.contains("repos/o/r/issues/7/comments")), "{e:?}");
}

#[test]
fn an_issue_authors_permission_gh_fails_to_give_fails_the_read() {
    let bin = TempDir::new();
    issue_gh(&bin.path());
    put(&bin.join("prints-issue"), &issue_reply("OPEN", &issue_author("alice", false)));
    put(&bin.join("prints-repo"), "{\"default_branch\": \"main\"}");
    put(&bin.join("perm-alice"), "not json");
    assert!(matches!(host_with_tools(&bin.path()).issue("/", 7), Err(GhError::Failed(_))));
}

#[test]
fn a_reply_is_posted_to_its_thread_and_its_id_read_back() {
    let (host, bin) = gh_host("", "", 0);
    put(
        &bin.join("prints-api"),
        "{\"data\": {\"addPullRequestReviewThreadReply\": {\"comment\": {\"id\": \"PRRC_9\"}}}}",
    );
    let body = "Renamed it.\n\nthread=x body=y";
    assert_eq!(host.reply_to_thread("/", URL, "PRRT_1", body).unwrap(), "PRRC_9");
    let argv = gh_argv(&bin.path());
    assert_eq!(argv[..6], ["api", "--hostname", "github.com", "graphql", "-f", &format!("query={REPLY_MUTATION}")]);
    assert_eq!(argv[6..], ["-f", "thread=PRRT_1", "-f", &format!("body={body}")]);
    put(&bin.join("prints-api"), "{\"data\": {\"addPullRequestReviewThreadReply\": null}}");
    let e = host.reply_to_thread("/", URL, "PRRT_1", body).unwrap_err();
    assert!(matches!(&e, GhError::Failed(e) if e.0.contains("null where an object")), "{e:?}");
    put(&bin.join("status"), "1");
    assert!(matches!(host.reply_to_thread("/", URL, "PRRT_1", body), Err(GhError::Failed(_))));
    assert!(matches!(host.reply_to_thread("/", "not a url", "PRRT_1", body), Err(GhError::Unusable(_))));
}

#[test]
fn watched_merged_pr_reads_its_merge_commits_checks() {
    let commit = "c".repeat(40);
    let pr = format!(
        "{{\"state\": \"MERGED\", \"mergeCommit\": {{\"oid\": \"{commit}\"}}, \"mergedAt\": \"2026-10-01T12:00:00Z\"}}"
    );
    let (host, bin) = gh_host(&pr, "", 0);
    put(&bin.join("prints-api"), &commit_reply(Some(&[check_run("build", "IN_PROGRESS", "")])));
    let watched = host.watched_pr("/", "https://ghe.example/o/r/pull/7").unwrap();
    let checks = vec![check("build", CheckOutcome::Pending, Some("https://ci/build"))];
    assert_eq!(watched, WatchedPr::Merged { commit: commit.clone(), merged_at: 1790856000, checks });
    let argv = gh_argv(&bin.path());
    assert_eq!(argv[..4], ["api", "--hostname", "ghe.example", "graphql"]);
    assert_eq!(argv[4..6], ["-f".to_string(), format!("query={COMMIT_CHECKS_QUERY}")]);
    assert_eq!(argv[6..], ["-f", "owner=o", "-f", "repo=r", "-f", &format!("oid={commit}")]);
    // A merge commit no check has reported on yet.
    put(&bin.join("prints-api"), &commit_reply(None));
    let watched = host.watched_pr("/", URL).unwrap();
    assert_eq!(watched, WatchedPr::Merged { commit, merged_at: 1790856000, checks: vec![] });
}

#[test]
fn watched_pr_unexpected_output() {
    let commit = "c".repeat(40);
    let merged = format!(
        "{{\"state\": \"MERGED\", \"mergeCommit\": {{\"oid\": \"{commit}\"}}, \"mergedAt\": \"2026-10-01T12:00:00Z\"}}"
    );
    let not_a_state = ", not a pull request's state";
    for (bad, why) in [
        ("{\"state\": \"DRAFT\"}".to_string(), not_a_state),
        (open_pr("\"mergeable\": \"BLOCKED\", \"statusCheckRollup\": []"), not_a_state),
        (open_pr("\"mergeable\": \"MERGEABLE\""), ": \"statusCheckRollup\" is missing"),
        (
            "{\"state\": \"OPEN\", \"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": []}".to_string(),
            ": \"headRefOid\" is missing",
        ),
        (open_pr("\"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": []").replace(HEAD, "main"), not_a_state),
        (
            open_pr("\"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": {}"),
            ": object where an array of checks belongs",
        ),
        (
            open_pr(&format!(
                "\"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": [{}]",
                status_context("x", "WEIRD", "null")
            )),
            ": a status in state \"WEIRD\"",
        ),
        (
            open_pr("\"mergeable\": \"MERGEABLE\", \"statusCheckRollup\": [{\"__typename\": \"Bot\"}]"),
            ": a check of type \"Bot\"",
        ),
        (merged.replace(&commit, "main"), not_a_state),
        (merged.replace("2026-10-01T12:00:00Z", "yesterday"), ": mergedAt \"yesterday\""),
    ] {
        let (host, _bin) = gh_host(&bad, "", 0);
        let e = OrchestratorError::from(host.watched_pr("/", URL).unwrap_err());
        let printed = format!("gh pr view {URL} printed {bad:?}");
        assert!(e.0.starts_with(&format!("{printed}{why}")), "{bad}: {e}");
    }
    // The merge commit's checks: a reply of another shape, and a URL that names no repository.
    let what = format!("gh api graphql for the checks of {commit} printed");
    for (reply, why) in [
        (
            "{\"data\": {\"repository\": {\"object\": null}}}",
            ": null where an object with \"statusCheckRollup\" belongs",
        ),
        ("{\"errors\": []}", ": \"data\" is missing"),
        (
            "{\"data\": {\"repository\": {\"object\": {\"statusCheckRollup\": {\"contexts\": {\"nodes\": 1}}}}}}",
            ": number where an array of checks belongs",
        ),
    ] {
        let (host, bin) = gh_host(&merged, "", 0);
        put(&bin.join("prints-api"), reply);
        let e = OrchestratorError::from(host.watched_pr("/", URL).unwrap_err());
        assert!(e.0.starts_with(&format!("{what} {reply:?}{why}")), "{reply}: {e}");
    }
    for url in [
        "https://github.com/o/r/issues/7",
        "https://github.com/o/pull/7",
        "http://github.com/o/r/pull/7",
        "https://github.com/o/r/pull/x",
    ] {
        let (host, _bin) = gh_host(&merged, "", 0);
        let e = host.watched_pr("/", url).unwrap_err();
        assert!(
            matches!(&e, GhError::Unusable(e) if e.0.starts_with(&format!("{url} is not a pull request's URL"))),
            "{e:?}"
        );
    }
    let (host, _bin) = gh_host("", "gh auth login\n", 4);
    assert!(matches!(host.watched_pr("/", URL), Err(GhError::Unusable(_))));
}

#[test]
fn edit_body_and_ready_run_gh_in_the_project() {
    let project = TempDir::new();
    let cwd = project.path();
    let ssh = FakeSsh::new(&[]);
    let bin = ssh.dir.join("bin");
    fake_gh(&bin);
    ssh.host.edit_pr_body(&cwd, URL, "new body").unwrap();
    let edit = ssh.last().pop().unwrap();
    assert!(edit.ends_with(&format!("_ {cwd} gh pr edit {URL} --body-file -")), "{edit}");
    assert_eq!(read(&format!("{bin}/gh-input")), "new body");
    ssh.host.mark_pr_ready(&cwd, URL).unwrap();
    let ready = ssh.last().pop().unwrap();
    assert!(ready.ends_with(&format!("_ {cwd} gh pr ready {URL}")), "{ready}");
}

#[test]
fn a_failed_change_of_a_pull_request_names_gh_s_command_and_its_directory() {
    let (host, bin) = gh_host("", "HTTP 422", 1);
    let cwd = bin.path();
    let said = |e: OrchestratorError| e.0;
    let ready = host.mark_pr_ready(&cwd, URL).map_err(said);
    assert_eq!(ready, Err(format!("gh pr ready {URL} (in {cwd}) failed: HTTP 422")));
    let edit = host.edit_pr_body(&cwd, URL, "body").map_err(said);
    assert_eq!(edit, Err(format!("gh pr edit {URL} --body-file - (in {cwd}) failed: HTTP 422")));
    let create = host.create_pr(&cwd, "main", "x", "A title", "body", false).map_err(said);
    let argv = "gh pr create --base main --head x --title 'A title' --body-file -";
    assert_eq!(create, Err(format!("{argv} (in {cwd}) failed: HTTP 422")));
}

// -- git: a bare origin, our checkout A and someone else's B ---------------------------------------------------------

/// The git cases' setup: a bare origin, our checkout a and someone else's b, both at its main, which holds app.py.
struct Clones {
    tmp: TempDir,
    host: ProcessHost,
    a: String,
    b: String,
}

impl Clones {
    fn new() -> Clones {
        let tmp = TempDir::new();
        let host = ProcessHost::local(&Interrupt::new());
        let dir = tmp.path();
        let origin = format!("{dir}/origin.git");
        host.check(&["git", "init", "--quiet", "--bare", "-b", "main", &origin], None, 60).unwrap();
        let clone = |name: &str| {
            let path = format!("{dir}/{name}");
            host.check(&["git", "clone", "--quiet", &format!("{dir}/origin.git"), &path], None, 60).unwrap();
            for (key, value) in [("user.name", "t"), ("user.email", "t@example.com"), ("commit.gpgsign", "false")] {
                host.git(&path, &["config", key, value]).unwrap();
            }
            path
        };
        let (a, b) = (clone("a"), clone("b"));
        let clones = Clones { tmp, host, a, b };
        clones.commit(&clones.b, "app.py", "one\n");
        clones.sh(&["git", "-C", &clones.b, "push", "--quiet", "origin", "main"]);
        clones.sh(&["git", "-C", &clones.a, "pull", "--quiet", "origin", "main"]);
        clones
    }

    fn dir(&self) -> String {
        self.tmp.path()
    }

    fn sh(&self, argv: &[&str]) -> String {
        self.host.check(argv, None, 60).unwrap_or_else(|e| panic!("{e}"))
    }

    fn commit(&self, repo: &str, name: &str, text: &str) -> String {
        put(&format!("{repo}/{name}"), text);
        self.sh(&["git", "-C", repo, "add", name]);
        self.sh(&["git", "-C", repo, "commit", "--quiet", "-m", &format!("change {name}")]);
        self.head(repo)
    }

    fn head(&self, repo: &str) -> String {
        self.host.git_head(repo).unwrap().expect("a commit")
    }

    fn push_from_b(&self, name: &str, text: &str) -> String {
        let upstream = self.commit(&self.b, name, text);
        self.sh(&["git", "-C", &self.b, "push", "--quiet", "origin", "main"]);
        upstream
    }

    /// Host::merge_upstream in cwd of origin's main, fetched first.
    fn merge_main(&self, cwd: &str) -> Result<UpstreamMerge, OrchestratorError> {
        self.host.merge_upstream(cwd, "main", &self.host.fetch(cwd, "main")?)
    }

    /// Names git could take for origin's branch: a tag and a local branch named origin/<branch> in a, and a tag named
    /// branch on origin, all at a new commit on top of a's HEAD that no branch of origin's holds.
    fn impostors(&self, branch: &str) {
        self.sh(&["git", "-C", &self.a, "switch", "--quiet", "--detach"]);
        let commit = self.commit(&self.a, "impostor.py", branch);
        self.sh(&["git", "-C", &self.a, "switch", "--quiet", "-"]);
        self.sh(&["git", "-C", &self.a, "tag", &format!("origin/{branch}"), &commit]);
        self.sh(&["git", "-C", &self.a, "branch", "--quiet", "--no-track", &format!("origin/{branch}"), &commit]);
        self.sh(&["git", "-C", &self.a, "push", "--quiet", "origin", &format!("{commit}:refs/tags/{branch}")]);
    }

    fn feature_branch(&self) -> String {
        self.sh(&["git", "-C", &self.a, "switch", "--quiet", "-c", "feature"]);
        self.commit(&self.a, "app.py", "one\nfeature\n")
    }

    /// A run branch with one commit, pushed from a; its commit.
    fn pushed_run_branch(&self) -> String {
        self.sh(&["git", "-C", &self.a, "switch", "--quiet", "-c", "orchestrator/x-a1b2c3"]);
        let head = self.commit(&self.a, "x.py", "x\n");
        self.sh(&["git", "-C", &self.a, "push", "--quiet", "origin", "orchestrator/x-a1b2c3"]);
        self.sh(&["git", "-C", &self.a, "switch", "--quiet", "main"]);
        head
    }

    /// Set diff.relative in checkout a, as a user's git config may, and return the path of a's directory sub, which
    /// this does not create.
    fn diff_relative_sub(&self) -> String {
        self.sh(&["git", "-C", &self.a, "config", "diff.relative", "true"]);
        format!("{}/sub", self.a)
    }

    /// Write a file of checkout a, or delete it with no text.
    fn put(&self, name: &str, text: Option<&str>) {
        let path = format!("{}/{name}", self.a);
        match text {
            Some(text) => put(&path, text),
            None => std::fs::remove_file(&path).unwrap(),
        }
    }
}

#[test]
fn file_at_reads_a_file_as_a_commit_has_it() {
    let c = Clones::new();
    let first = c.head(&c.a);
    let second = c.commit(&c.a, "sub/lib.py", "two\n");
    let at = |cwd: &str, commit: &str, path: &str| c.host.file_at(cwd, commit, path).unwrap();
    assert_eq!(at(&c.a, &second, "sub/lib.py").as_deref(), Some(&b"two\n"[..]));
    assert_eq!(at(&format!("{}/sub", c.a), &second, "sub/lib.py").as_deref(), Some(&b"two\n"[..]));
    assert_eq!(at(&c.a, &first, "sub/lib.py"), None);
    assert_eq!(at(&c.a, &second, "sub"), None);
    // git ls-tree lists a directory's entries, not the directory, for a path ending in "/" and for none.
    for path in ["sub/", ""] {
        assert_eq!(at(&c.a, &second, path), None, "{path:?}");
    }
    assert_eq!(at(&c.a, &first, "app.py").as_deref(), Some(&b"one\n"[..]));
    assert!(c.host.file_at(&c.a, &"0".repeat(40), "app.py").is_err());
}

#[test]
fn changed_line_counts_pair_renames_and_count_binary_files_as_none() {
    let c = Clones::new();
    c.commit(&c.a, "gone.py", "x\ny\n");
    let lines: String = (0..20).map(|i| format!("line {i}\n")).collect();
    let base = c.commit(&c.a, "lib.py", &lines);
    c.sh(&["git", "-C", &c.a, "rm", "--quiet", "gone.py"]);
    std::fs::create_dir_all(format!("{}/sub dir", c.a)).unwrap();
    c.sh(&["git", "-C", &c.a, "mv", "lib.py", "sub dir/lib.py"]);
    put(&format!("{}/sub dir/lib.py", c.a), &format!("{lines}added\n"));
    c.put("app.py", Some("two\n"));
    std::fs::write(format!("{}/logo.png", c.a), b"\x00\x01\x02").unwrap();
    c.sh(&["git", "-C", &c.a, "add", "-A"]);
    c.sh(&["git", "-C", &c.a, "commit", "--quiet", "-m", "change"]);
    let mut counts = c.host.changed_line_counts(&c.a, &base, &c.head(&c.a)).unwrap();
    counts.sort();
    let file = |base_path: &str, path: &str, added, removed| ChangedFile {
        base_path: base_path.into(),
        path: path.into(),
        added,
        removed,
        binary: false,
    };
    assert_eq!(
        counts,
        [
            file("app.py", "app.py", 1, 1),
            file("gone.py", "gone.py", 0, 2),
            file("lib.py", "sub dir/lib.py", 1, 0),
            ChangedFile { binary: true, ..file("logo.png", "logo.png", 0, 0) }
        ]
    );
}

#[test]
fn numstat_that_is_not_git_s_is_refused() {
    for out in [&b"x\t1\tf\0"[..], b"1\t1\0", b"1\t1\t\0old"] {
        assert!(numstat(out).is_err(), "{out:?}");
    }
    assert_eq!(numstat(b"").unwrap(), vec![]);
}

#[test]
fn fast_forward_moves_the_base_to_origins() {
    let c = Clones::new();
    let upstream = c.push_from_b("lib.py", "new\n");
    c.host.fast_forward(&c.a, "main").unwrap();
    assert_eq!(c.head(&c.a), upstream);
}

#[test]
fn a_fetch_gives_origins_branch_whatever_else_has_its_name_and_brings_no_tags() {
    let c = Clones::new();
    c.impostors("main");
    c.sh(&["git", "-C", &c.b, "tag", "v1"]);
    c.sh(&["git", "-C", &c.b, "push", "--quiet", "origin", "v1"]);
    let upstream = c.push_from_b("lib.py", "new\n");
    let tracked = || c.sh(&["git", "-C", &c.a, "rev-parse", &tracking_ref("main")]).trim().to_string();
    assert_eq!((c.host.fetch(&c.a, "main").unwrap(), tracked()), (upstream.clone(), upstream.clone()));
    assert_eq!(c.sh(&["git", "-C", &c.a, "tag"]), "origin/main\n");
    // A clone set up to fetch another branch alone.
    c.sh(&["git", "-C", &c.a, "config", "remote.origin.fetch", "+refs/heads/other:refs/remotes/origin/other"]);
    let upstream = c.push_from_b("lib.py", "newer\n");
    assert_eq!((c.host.fetch(&c.a, "main").unwrap(), tracked()), (upstream.clone(), upstream));
}

#[test]
fn fast_forward_takes_origins_branch_whatever_else_has_its_name() {
    let c = Clones::new();
    c.impostors("main");
    let upstream = c.push_from_b("lib.py", "new\n");
    c.host.fast_forward(&c.a, "main").unwrap();
    assert_eq!(c.head(&c.a), upstream);
}

#[test]
fn fast_forward_leaves_a_base_ahead_of_origin() {
    let c = Clones::new();
    let ahead = c.commit(&c.a, "local.py", "mine\n");
    c.host.fast_forward(&c.a, "main").unwrap();
    assert_eq!(c.head(&c.a), ahead);
}

#[test]
fn fast_forward_refuses_a_diverged_base() {
    let c = Clones::new();
    c.push_from_b("lib.py", "theirs\n");
    let mine = c.commit(&c.a, "local.py", "mine\n");
    let e = c.host.fast_forward(&c.a, "main").unwrap_err();
    assert!(
        e.0.starts_with("main has diverged from origin/main; reconcile it first. git merge --ff-only --quiet "),
        "{e}"
    );
    assert_eq!(c.head(&c.a), mine);
}

#[test]
fn fast_forward_that_cannot_merge_a_base_behind_says_so() {
    let c = Clones::new();
    c.push_from_b("app.py", "theirs\n");
    // An uncommitted edit of the file the fast-forward would change stops it.
    c.put("app.py", Some("mine\n"));
    let e = c.host.fast_forward(&c.a, "main").unwrap_err();
    assert!(e.0.starts_with("main cannot be fast-forwarded to origin/main; reconcile it first."), "{e}");
}

#[test]
fn fetch_of_a_branch_origin_lacks() {
    let c = Clones::new();
    let e = c.host.fast_forward(&c.a, "develop").unwrap_err();
    let said = format!(
        "could not fetch develop from origin: git -C {} fetch --quiet --no-tags origin \
         +refs/heads/develop:refs/remotes/origin/develop failed",
        c.a
    );
    assert!(e.0.starts_with(&said), "{e}");
}

#[test]
fn fetch_killed_for_running_past_its_time_names_the_git_command() {
    let host = crate::host::fake::FakeHost::default();
    host.state().fetch_hangs_left = 1;
    let e = host.fetch("/proj", "main").unwrap_err();
    let said = "could not fetch main from origin: git -C /proj fetch --quiet --no-tags origin \
                +refs/heads/main:refs/remotes/origin/main: origin did not answer within \
                300 seconds";
    assert_eq!(e.0, said);
}

/// A fetch from an origin over SSH in a repository whose own config is config, with git's user and system config left
/// out, and an ssh on PATH whose `ssh -G` prints ssh_g: the arguments that ssh was given for the fetch, one a line, and
/// git's trace2 events, which give each http.* setting of each git command as `"param":"<key>","value":"<value>"`,
/// keys in lower case.
fn origin_read_limits(config: &[(&str, &str)], ssh_g: &str) -> (String, String) {
    let bin = TempDir::new();
    tool(
        &bin.path(),
        "ssh",
        "#!/bin/sh\nif [ \"$1\" = -G ]; then printf '%s\\n' \"$SSH_G\"; exit 0; fi\nd=$(dirname \"$0\")\n\
         printf '%s\\n' \"$@\" > \"$d/args\"\n\
         echo 'fatal: Could not read from remote repository.' >&2; exit 255\n",
    );
    let events = bin.join("events");
    let set = [
        ("SSH_G", ssh_g),
        ("GIT_TRACE2_EVENT", &events),
        ("GIT_TRACE2_CONFIG_PARAMS", "http.*"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
    ];
    // An ssh of the tester's own would stand in for the fake.
    let env =
        environment(Some(&bin.path()), &set).into_iter().filter(|(k, _)| k != "GIT_SSH_COMMAND" && k != "GIT_SSH");
    let repo = Repo::with_host(&[("a.txt", "a\n")], ProcessHost::in_environment(env, &Interrupt::new()));
    repo.git(&["remote", "add", "origin", "remote-host:r.git"]);
    for (key, value) in config {
        repo.git(&["config", key, value]);
    }
    let e = repo.host.fetch(&repo.path, "main").unwrap_err();
    assert!(e.0.contains("Could not read from remote repository"), "{e}");
    (read(&bin.join("args")), read(&events))
}

/// The low-speed limits a read of origin sets, as trace2 reports them.
const LIMIT_1000: &str = r#""param":"http.lowspeedlimit","value":"1000""#;
const TIME_60: &str = r#""param":"http.lowspeedtime","value":"60""#;

#[test]
fn a_read_of_origin_has_git_and_ssh_give_up_on_a_stall() {
    let (args, params) = origin_read_limits(&[], "connecttimeout none\nserveraliveinterval 0");
    for option in ["ConnectTimeout=30", "ServerAliveInterval=15", "ServerAliveCountMax=4"] {
        assert!(args.lines().any(|a| a == option), "{option} in {args}");
    }
    assert!(params.contains(LIMIT_1000) && params.contains(TIME_60), "{params}");
}

#[test]
fn a_read_of_origin_keeps_the_users_own_limits() {
    // Each setting on its own: the user's ssh config sets a connect timeout and git's config a low-speed time.
    let (args, params) = origin_read_limits(&[("http.lowSpeedTime", "5")], "connecttimeout 5\nserveraliveinterval 0");
    assert!(!args.contains("ConnectTimeout") && args.contains("ServerAliveInterval=15"), "{args}");
    assert!(params.contains(LIMIT_1000) && !params.contains(TIME_60), "{params}");
    // An ssh command of the user's own is run as they set it.
    let (args, _) = origin_read_limits(&[("core.sshCommand", "ssh")], "connecttimeout none\nserveraliveinterval 0");
    assert!(!args.contains("ConnectTimeout") && !args.contains("ServerAlive"), "{args}");
}

#[test]
fn merge_of_a_moved_base_is_a_merge_commit() {
    let c = Clones::new();
    let mine = c.feature_branch();
    let upstream = c.push_from_b("lib.py", "new\n");
    let merge = c.merge_main(&c.a).unwrap();
    assert_eq!(merge, UpstreamMerge { conflicts: vec![], merged: Some(upstream.clone()) });
    let parents = c.sh(&["git", "-C", &c.a, "rev-list", "--parents", "-n", "1", "HEAD"]);
    assert_eq!(parents.split_whitespace().skip(1).collect::<Vec<_>>(), [mine, upstream]);
}

#[test]
fn a_merge_takes_origins_branch_whatever_else_has_its_name_under_gits_own_message() {
    for merge_log in ["false", "true"] {
        let c = Clones::new();
        c.sh(&["git", "-C", &c.a, "config", "merge.log", merge_log]);
        let mine = c.feature_branch();
        // Another author than the merge's, whom git credits in a comment beside what merge.log lists.
        c.sh(&["git", "-C", &c.b, "config", "user.name", "another"]);
        let upstream = c.push_from_b("lib.py", "new\n");
        let message = || c.sh(&["git", "-C", &c.a, "log", "-1", "--format=%B"]);
        c.sh(&["git", "-C", &c.a, "fetch", "--quiet", "origin"]);
        c.sh(&["git", "-C", &c.a, "merge", "--quiet", "--no-edit", "origin/main"]);
        let gits = message();
        assert!(gits.starts_with("Merge remote-tracking branch 'origin/main' into feature\n"), "{gits}");
        c.sh(&["git", "-C", &c.a, "reset", "--quiet", "--hard", &mine]);
        c.impostors("main");

        let merge = c.merge_main(&c.a).unwrap();

        assert_eq!(merge, UpstreamMerge { conflicts: vec![], merged: Some(upstream.clone()) });
        assert_eq!(c.sh(&["git", "-C", &c.a, "rev-parse", "HEAD^2"]).trim(), upstream);
        assert_eq!(message(), gits, "merge.log {merge_log}");
    }
}

#[test]
fn merge_is_skipped_when_the_base_is_in_head() {
    let c = Clones::new();
    c.feature_branch();
    c.push_from_b("lib.py", "new\n");
    c.merge_main(&c.a).unwrap();
    let merged = c.head(&c.a);
    assert_eq!(c.merge_main(&c.a).unwrap(), UpstreamMerge { conflicts: vec![], merged: None });
    assert_eq!(c.head(&c.a), merged);
}

#[test]
fn a_conflicting_pull_request_names_the_files_its_branches_conflict_in() {
    let c = Clones::new();
    c.feature_branch();
    c.commit(&c.a, "lib.py", "feature\n");
    c.sh(&["git", "-C", &c.a, "push", "--quiet", "origin", "feature"]);
    c.push_from_b("app.py", "one\ntheirs\n");
    c.push_from_b("lib.py", "theirs\n");
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", "main"]);
    // Neither conflicts with the other's branch.
    c.impostors("main");
    c.impostors("feature");
    let main = c.head(&c.a);
    let bin = TempDir::new();
    fake_gh(&bin.path());
    let pr = |base: &str| {
        open_pr(&format!(
            "\"mergeable\": \"CONFLICTING\", \"statusCheckRollup\": [], \"baseRefName\": \"{base}\", \
             \"headRefName\": \"feature\""
        ))
    };
    put(&bin.join("prints"), &pr("main"));
    let host = host_with_tools(&bin.path());
    let files = vec!["app.py".to_string(), "lib.py".to_string()];
    assert_eq!(
        host.watched_pr(&c.a, URL).unwrap(),
        WatchedPr::Open { head: HEAD.into(), conflicting: Some(files), checks: vec![] }
    );
    // Only origin's branches were fetched: the checkout is as it was.
    assert_eq!((c.head(&c.a), c.sh(&["git", "-C", &c.a, "status", "--porcelain"])), (main, String::new()));

    // GitHub's answer older than origin's branches, which merge cleanly now.
    put(&bin.join("prints"), &pr("feature"));
    assert_eq!(
        host.watched_pr(&c.a, URL).unwrap(),
        WatchedPr::Open { head: HEAD.into(), conflicting: Some(vec![]), checks: vec![] }
    );

    // A base origin lacks: a failure the next look tries again.
    put(&bin.join("prints"), &pr("gone"));
    assert!(matches!(host.watched_pr(&c.a, URL), Err(GhError::Failed(_))));
    // No branch name.
    put(&bin.join("prints"), &open_pr("\"mergeable\": \"CONFLICTING\", \"statusCheckRollup\": []"));
    let e = OrchestratorError::from(host.watched_pr(&c.a, URL).unwrap_err());
    assert!(e.0.ends_with("\"baseRefName\" is missing"), "{e}");
}

/// GitHub's names go to `git fetch` as arguments, where `--upload-pack=<command>` runs the command.
#[test]
fn a_conflicting_pull_request_with_a_branch_git_could_take_for_an_option_fails_before_git_gets_it() {
    let c = Clones::new();
    c.feature_branch();
    c.sh(&["git", "-C", &c.a, "push", "--quiet", "origin", "feature"]);
    let bin = TempDir::new();
    fake_gh(&bin.path());
    let written = bin.join("written");
    let host = host_with_tools(&bin.path());
    for text in [format!("--upload-pack=touch {written};"), "--prune".into(), "a..b".into(), String::new()] {
        for (base, head, named) in [(text.as_str(), "feature", "baseRefName"), ("main", text.as_str(), "headRefName")] {
            put(
                &bin.join("prints"),
                &open_pr(&format!(
                    "\"mergeable\": \"CONFLICTING\", \"statusCheckRollup\": [], \"baseRefName\": \"{base}\", \
                     \"headRefName\": \"{head}\""
                )),
            );
            let Err(GhError::Failed(e)) = host.watched_pr(&c.a, URL) else { panic!("{named} {text:?} was taken") };
            assert!(e.0.starts_with(&format!("gh pr view {URL} printed ")), "{e}");
            assert!(e.0.ends_with(&format!("\"{named}\" is no branch name")), "{e}");
            assert!(!std::path::Path::new(&written).exists(), "{named} {text:?} ran");
        }
    }
}

#[test]
fn conflicting_merge_is_aborted_and_reported() {
    let c = Clones::new();
    let mine = c.feature_branch();
    c.push_from_b("app.py", "one\ntheirs\n");
    assert_eq!(c.merge_main(&c.a).unwrap().conflicts, ["app.py"]);
    assert_eq!(c.head(&c.a), mine);
    assert_eq!(c.sh(&["git", "-C", &c.a, "status", "--porcelain"]), "");
    assert!(!c.host.abort_merge(&c.a).unwrap());
}

#[test]
fn a_conflicting_start_merge_stays_in_progress_and_is_taken_up_again() {
    let c = Clones::new();
    c.feature_branch();
    let mine = c.commit(&c.a, "lib.py", "mine\n");
    c.push_from_b("app.py", "one\ntheirs\n");
    c.push_from_b("lib.py", "theirs\n");
    let upstream = c.host.fetch(&c.a, "main").unwrap();
    assert_eq!(c.host.start_merge(&c.a, "main", &upstream).unwrap(), ["app.py", "lib.py"]);
    assert!(c.host.merging(&c.a).unwrap());
    // One file resolved and staged: a second call merges nothing anew and gives the one left.
    c.put("app.py", Some("one\nboth\n"));
    c.sh(&["git", "-C", &c.a, "add", "app.py"]);
    assert_eq!(c.host.start_merge(&c.a, "main", &upstream).unwrap(), ["lib.py"]);
    assert_eq!(c.head(&c.a), mine);
    assert!(c.host.abort_merge(&c.a).unwrap());
    assert!(!c.host.merging(&c.a).unwrap());
}

#[test]
fn staged_conflict_markers_are_those_a_resolution_left_and_not_a_sides() {
    let c = Clones::new();
    c.feature_branch();
    c.commit(&c.a, "lib.py", "mine\n");
    let markers = |sides: &[&str]| c.host.staged_conflict_markers(&c.a, sides).unwrap();
    assert!(markers(&["HEAD"]).is_empty());
    c.push_from_b("app.py", "one\ntheirs\n");
    c.push_from_b("lib.py", "theirs\n");
    // A row of seven = that main brings in cleanly is the document's, not a marker left.
    c.push_from_b("notes.md", "Title\n=======\n");
    let upstream = c.host.fetch(&c.a, "main").unwrap();
    assert_eq!(c.host.start_merge(&c.a, "main", &upstream).unwrap(), ["app.py", "lib.py"]);
    let add_all = || c.sh(&["git", "-C", &c.a, "add", "--all"]);
    add_all();
    assert_eq!(markers(&["HEAD", "MERGE_HEAD"]), ["app.py", "lib.py"]);
    // app.py resolved; lib.py's markers left in, the merge committed so.
    c.put("app.py", Some("one\nboth\n"));
    add_all();
    c.sh(&["git", "-C", &c.a, "commit", "--quiet", "--no-edit"]);
    assert_eq!(markers(&["HEAD^1", "HEAD^2"]), ["lib.py"]);
    // Moved by a plain mv, the file is judged under its new name.
    c.sh(&["mv", &format!("{}/lib.py", c.a), &format!("{}/util.py", c.a)]);
    add_all();
    assert_eq!(markers(&["HEAD^1", "HEAD^2"]), ["util.py"]);
    // Resolved, and a new document with a heading underlined by seven =: nothing left.
    c.put("util.py", Some("both\n"));
    c.put("guide.md", Some("Guide\n=======\n"));
    add_all();
    assert!(markers(&["HEAD^1", "HEAD^2"]).is_empty());
    // A file whose conflict-marker-size attribute makes its markers longer than seven.
    c.put(".gitattributes", Some("wide.txt conflict-marker-size=9\n"));
    c.put("wide.txt", Some("<<<<<<<<< HEAD\nmine\n=========\ntheirs\n>>>>>>>>> main\n"));
    add_all();
    assert_eq!(markers(&["HEAD^1", "HEAD^2"]), ["wide.txt"]);
    assert!(markers(&[]).is_empty());
}

#[test]
fn add_branch_worktree_brings_the_branch_to_origins() {
    let c = Clones::new();
    let pushed = c.pushed_run_branch();
    let branch = "orchestrator/x-a1b2c3";
    let tree = |name: &str| format!("{}/{name}", c.dir());
    let head_of = |path: &str| c.head(path);
    let remove = |path: &str| c.sh(&["git", "-C", &c.a, "worktree", "remove", "--force", path]);

    // No local branch: made at origin's.
    c.sh(&["git", "-C", &c.a, "branch", "--quiet", "-D", branch]);
    c.host.add_branch_worktree(&c.a, &tree("t1"), branch).unwrap();
    assert_eq!(head_of(&tree("t1")), pushed);
    assert_eq!(c.sh(&["git", "-C", &tree("t1"), "branch", "--show-current"]).trim(), branch);
    // Origin's moved on from elsewhere: the local branch, behind, is moved there.
    let ahead = c.commit(&tree("t1"), "y.py", "y\n");
    c.sh(&["git", "-C", &tree("t1"), "push", "--quiet", "origin", branch]);
    c.sh(&["git", "-C", &tree("t1"), "reset", "--quiet", "--hard", &pushed]);
    remove(&tree("t1"));
    c.host.add_branch_worktree(&c.a, &tree("t2"), branch).unwrap();
    assert_eq!(head_of(&tree("t2")), ahead);
    // A local commit origin lacks is kept.
    let local = c.commit(&tree("t2"), "z.py", "z\n");
    remove(&tree("t2"));
    c.host.add_branch_worktree(&c.a, &tree("t3"), branch).unwrap();
    assert_eq!(head_of(&tree("t3")), local);
    // Diverged: refused, no worktree made.
    c.sh(&["git", "-C", &tree("t3"), "reset", "--quiet", "--hard", &pushed]);
    c.commit(&tree("t3"), "w.py", "w\n");
    remove(&tree("t3"));
    let e = c.host.add_branch_worktree(&c.a, &tree("t4"), branch).unwrap_err();
    assert!(e.0.starts_with(&format!("{branch} and origin/{branch} have diverged")), "{e}");
    assert!(!c.host.is_worktree(&c.a, &tree("t4")).unwrap());
}

#[test]
fn add_branch_worktree_takes_origins_branch_whatever_else_has_its_name() {
    let c = Clones::new();
    let (first, branch) = (c.pushed_run_branch(), "orchestrator/x-a1b2c3");
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", branch]);
    c.impostors(branch);
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", "main"]);
    c.sh(&["git", "-C", &c.b, "fetch", "--quiet", "origin", &format!("refs/heads/{branch}")]);
    c.sh(&["git", "-C", &c.b, "switch", "--quiet", "-c", branch, "FETCH_HEAD"]);
    let pushed = c.commit(&c.b, "y.py", "y\n");
    c.sh(&["git", "-C", &c.b, "push", "--quiet", "origin", &format!("HEAD:refs/heads/{branch}")]);
    // The local branch behind origin's, then none.
    for name in ["behind", "none"] {
        let tree = format!("{}/{name}", c.dir());
        c.host.add_branch_worktree(&c.a, &tree, branch).unwrap();
        assert_eq!(c.head(&tree), pushed, "{name}");
        assert_eq!(c.host.origin_upstream(&c.a, branch).unwrap().as_deref(), (name == "none").then_some(branch));
        c.sh(&["git", "-C", &c.a, "worktree", "remove", &tree]);
        c.sh(&["git", "-C", &c.a, "branch", "--quiet", "-D", branch]);
    }
    assert_ne!(first, pushed);
}

#[test]
fn a_branch_is_moved_to_the_commit_whatever_ref_is_named_by_its_id() {
    let c = Clones::new();
    let (commit, branch) = (c.pushed_run_branch(), "orchestrator/x-a1b2c3");
    let git = |args: &[&str]| c.sh(&[&["git", "-C", &c.a], args].concat()).trim().to_string();
    let other = git(&["commit-tree", "-m", "other", "-p", &commit, &format!("{commit}^{{tree}}")]);
    git(&["update-ref", &format!("refs/tags/{commit}"), &other]);
    git(&["switch", "--quiet", "--detach", &other]);
    git(&["update-ref", &format!("refs/heads/{branch}"), &other]);

    c.host.move_branch(&c.a, branch, &commit).unwrap();

    assert_eq!(git(&["rev-parse", &format!("refs/heads/{branch}")]), commit);
}

#[test]
fn a_merge_that_fails_without_a_conflict_raises() {
    let c = Clones::new();
    c.feature_branch();
    c.push_from_b("lib.py", "theirs\n");
    // An untracked file the merge would overwrite stops it before any conflict.
    c.put("lib.py", Some("mine\n"));
    let e = c.merge_main(&c.a).unwrap_err();
    assert!(e.0.starts_with(&format!("git merge origin/main failed in {}: ", c.a)), "{e}");
}

#[test]
fn abort_merge_ends_a_half_done_merge() {
    let c = Clones::new();
    let mine = c.feature_branch();
    c.push_from_b("app.py", "one\ntheirs\n");
    c.sh(&["git", "-C", &c.a, "fetch", "--quiet", "origin", "main"]);
    assert_eq!(c.host.git_run(&c.a, &["merge", "origin/main"], 60).unwrap().status, 1);
    assert!(c.host.abort_merge(&c.a).unwrap());
    assert_eq!(c.head(&c.a), mine);
    assert_eq!(c.sh(&["git", "-C", &c.a, "status", "--porcelain"]), "");
}

#[test]
fn lease_guarded_delete_at_the_expected_commit() {
    let c = Clones::new();
    let head = c.pushed_run_branch();
    assert_eq!(c.host.remote_branch_commit(&c.a, "orchestrator/x-a1b2c3").unwrap(), Some(head.clone()));
    c.host.delete_remote_branch_at(&c.a, "orchestrator/x-a1b2c3", &head).unwrap();
    assert_eq!(c.host.remote_branch_commit(&c.a, "orchestrator/x-a1b2c3").unwrap(), None);
    assert_eq!(c.sh(&["git", "-C", &c.a, "for-each-ref", "refs/remotes/origin/orchestrator/"]), "");
}

#[test]
fn deleting_a_branch_on_origin_sends_no_tag() {
    let c = Clones::new();
    let head = c.pushed_run_branch();
    c.sh(&["git", "-C", &c.a, "config", "push.followTags", "true"]);
    c.sh(&["git", "-C", &c.a, "tag", "--annotate", "-m", "mine", "v1", "origin/main"]);
    c.host.delete_remote_branch_at(&c.a, "orchestrator/x-a1b2c3", &head).unwrap();
    assert_eq!(c.sh(&["git", "-C", &c.a, "ls-remote", "--tags", "origin"]), "");
}

#[test]
fn lease_guarded_delete_refuses_a_branch_that_moved() {
    let c = Clones::new();
    let head = c.pushed_run_branch();
    c.sh(&["git", "-C", &c.b, "fetch", "--quiet", "origin", "orchestrator/x-a1b2c3:orchestrator/x-a1b2c3"]);
    c.sh(&["git", "-C", &c.b, "switch", "--quiet", "orchestrator/x-a1b2c3"]);
    let moved = c.commit(&c.b, "x.py", "x\ntheirs\n");
    c.sh(&["git", "-C", &c.b, "push", "--quiet", "origin", "orchestrator/x-a1b2c3"]);
    let e = c.host.delete_remote_branch_at(&c.a, "orchestrator/x-a1b2c3", &head).unwrap_err();
    let lease = format!("--force-with-lease=refs/heads/orchestrator/x-a1b2c3:{head} origin --delete ");
    assert!(e.0.contains(&lease) && e.0.contains(" failed: ") && e.0.contains("stale info"), "{e}");
    assert_eq!(c.host.remote_branch_commit(&c.a, "orchestrator/x-a1b2c3").unwrap(), Some(moved));
}

#[test]
fn remote_branch_commit_is_the_exact_name() {
    let c = Clones::new();
    c.pushed_run_branch();
    assert_eq!(c.host.remote_branch_commit(&c.a, "x-a1b2c3").unwrap(), None);
}

#[test]
fn origin_s_default_branch_and_a_branch_s_upstream_on_real_git() {
    let c = Clones::new();
    assert_eq!(c.host.origin_default_branch(&c.a).unwrap(), "main");
    assert_eq!(c.host.origin_upstream(&c.a, "main").unwrap().as_deref(), Some("main"));
    // A branch pushed with its upstream, then deleted from origin and pruned here, still names it.
    c.sh(&["git", "-C", &c.a, "switch", "--quiet", "-c", "feat"]);
    c.sh(&["git", "-C", &c.a, "push", "--quiet", "--set-upstream", "origin", "feat"]);
    c.sh(&["git", "-C", &c.b, "push", "--quiet", "origin", "--delete", "feat"]);
    c.sh(&["git", "-C", &c.a, "fetch", "--quiet", "--prune", "origin"]);
    assert_eq!(c.host.remote_branch_commit(&c.a, "feat").unwrap(), None);
    assert_eq!(c.host.origin_upstream(&c.a, "feat").unwrap().as_deref(), Some("feat"));
    // None for a branch never pushed, one tracking another remote, and no such branch.
    c.sh(&["git", "-C", &c.a, "branch", "--quiet", "local"]);
    assert_eq!(c.host.origin_upstream(&c.a, "local").unwrap(), None);
    c.sh(&["git", "-C", &c.a, "remote", "add", "fork", &format!("{}/origin.git", c.dir())]);
    c.sh(&["git", "-C", &c.a, "fetch", "--quiet", "fork"]);
    c.sh(&["git", "-C", &c.a, "branch", "--quiet", "--set-upstream-to", "fork/main", "local"]);
    assert_eq!(c.host.origin_upstream(&c.a, "local").unwrap(), None);
    assert_eq!(c.host.origin_upstream(&c.a, "nosuch").unwrap(), None);
    assert!(c.host.origin_upstream(&format!("{}/nowhere", c.dir()), "main").is_err());
}

#[test]
fn origin_s_default_branch_errors_when_origin_names_none_or_cannot_be_asked() {
    let c = Clones::new();
    let empty = format!("{}/empty.git", c.dir());
    c.sh(&["git", "init", "--quiet", "--bare", "-b", "main", &empty]);
    c.sh(&["git", "-C", &c.a, "remote", "set-url", "origin", &empty]);
    assert_eq!(c.host.origin_default_branch(&c.a).unwrap_err().0, "origin's HEAD names no branch");
    c.sh(&["git", "-C", &c.a, "remote", "set-url", "origin", &format!("{}/nowhere.git", c.dir())]);
    let e = c.host.origin_default_branch(&c.a).unwrap_err();
    assert!(e.0.contains("ls-remote --symref origin HEAD") && e.0.contains(" failed: "), "{e}");
}

#[test]
fn checked_out_branches_of_every_worktree() {
    let c = Clones::new();
    let wt = format!("{}/wt", c.dir());
    c.sh(&["git", "-C", &c.a, "worktree", "add", "--quiet", "-b", "orchestrator/y-a1b2c3", &wt]);
    let real = |p: &str| std::fs::canonicalize(p).unwrap().to_str().unwrap().to_string();
    let branches = c.host.checked_out_branches(&c.a).unwrap();
    let listed: Vec<(&str, &Vec<String>)> = branches.iter().map(|(k, v)| (k.as_str(), v)).collect();
    assert_eq!(listed, [("main", &vec![real(&c.a)]), ("orchestrator/y-a1b2c3", &vec![real(&wt)])]);
    assert_eq!(c.host.checked_out_branches(&wt).unwrap(), branches);
    // One that two worktrees have checked out names both.
    let second = format!("{}/second", c.dir());
    c.sh(&["git", "-C", &c.a, "worktree", "add", "--quiet", "--force", &second, "orchestrator/y-a1b2c3"]);
    let held = c.host.checked_out_branches(&c.a).unwrap();
    let mut both = held.get("orchestrator/y-a1b2c3").cloned().unwrap();
    both.sort();
    assert_eq!(both, [real(&second), real(&wt)]);
}

#[test]
fn the_branches_a_rebase_or_a_bisect_works_on_are_held_by_its_worktree() {
    let c = Clones::new();
    let real = std::fs::canonicalize(c.dir()).unwrap().display().to_string();
    let (rebased, bisected) = (format!("{real}/rebased"), format!("{real}/bisected"));
    for (tree, branch) in [(&rebased, "under-rebase"), (&bisected, "under-bisect")] {
        c.sh(&["git", "-C", &c.a, "worktree", "add", "--quiet", "-b", branch, tree]);
        for text in ["1\n", "2\n"] {
            put(&format!("{tree}/new.py"), text);
            c.sh(&["git", "-C", tree, "add", "new.py"]);
            c.sh(&["git", "-C", tree, "commit", "--quiet", "-m", text]);
        }
    }
    // A rebase stopped at its first commit, and a bisect that has checked a commit out.
    let stop = "GIT_SEQUENCE_EDITOR='sed -i.bak s/^pick/edit/' git -C \"$1\" rebase --quiet -i HEAD~2 2>/dev/null";
    c.sh(&["sh", "-c", stop, "_", &rebased]);
    c.sh(&["git", "-C", &bisected, "bisect", "start", "HEAD", "HEAD~2"]);
    let held = c.host.checked_out_branches(&c.a).unwrap();
    for (tree, branch) in [(rebased, "under-rebase"), (bisected, "under-bisect")] {
        assert_eq!(c.host.checked_out_branch(&tree).unwrap(), None);
        assert_eq!(held.get(branch), Some(&vec![tree.clone()]));
        assert_eq!(c.host.gone_worktree_holding(&c.a, branch).unwrap(), None);
        assert!(c.host.delete_branch(&c.a, branch).unwrap_err().0.contains("cannot delete branch"));
        // Nor does git delete it once that worktree's directory is gone.
        std::fs::remove_dir_all(&tree).unwrap();
        assert_eq!(c.host.checked_out_branches(&c.a).unwrap().get(branch), None);
        assert_eq!(c.host.gone_worktree_holding(&c.a, branch).unwrap(), Some(tree));
        assert!(c.host.delete_branch(&c.a, branch).unwrap_err().0.contains("cannot delete branch"));
    }
}

#[test]
fn a_worktree_whose_directory_is_gone_holds_no_branch_until_pruned() {
    let c = Clones::new();
    let wt = format!("{}/wt", c.dir());
    c.sh(&["git", "-C", &c.a, "worktree", "add", "--quiet", "-b", "orchestrator/y-a1b2c3", &wt]);
    std::fs::remove_dir_all(&wt).unwrap();
    assert!(!c.host.is_worktree(&c.a, &wt).unwrap());
    assert!(!c.host.checked_out_branches(&c.a).unwrap().contains_key("orchestrator/y-a1b2c3"));
    assert!(c.host.git(&c.a, &["worktree", "list", "--porcelain"]).unwrap().contains("prunable"));
    // From a directory below the top too, where git names its own directory relative to it.
    let below = format!("{}/below", c.a);
    std::fs::create_dir(&below).unwrap();
    for cwd in [&c.a, &below] {
        assert_eq!(c.host.gone_worktree_holding(cwd, "orchestrator/y-a1b2c3").unwrap(), Some(wt.clone()));
        assert_eq!(c.host.gone_worktree_holding(cwd, "y-a1b2c3").unwrap(), None);
    }
    c.host.prune_worktrees(&c.a).unwrap();
    assert_eq!(c.host.gone_worktree_holding(&c.a, "orchestrator/y-a1b2c3").unwrap(), None);
    assert!(!c.host.git(&c.a, &["worktree", "list", "--porcelain"]).unwrap().contains(&wt));
}

#[test]
fn checked_out_branch_of_a_worktree_is_its_branch_whatever_tags_say() {
    let c = Clones::new();
    let wt = format!("{}/wt", c.dir());
    c.sh(&["git", "-C", &c.a, "worktree", "add", "--quiet", "-b", "orchestrator/y-a1b2c3", &wt]);
    c.sh(&["git", "-C", &c.a, "tag", "orchestrator/y-a1b2c3"]);
    assert_eq!(c.host.checked_out_branch(&wt).unwrap(), Some("orchestrator/y-a1b2c3".to_string()));
    c.sh(&["git", "-C", &wt, "switch", "--quiet", "--detach"]);
    assert_eq!(c.host.checked_out_branch(&wt).unwrap(), None);
    assert!(c.host.checked_out_branch(&format!("{}/nowhere", c.dir())).is_err());
}

#[test]
fn local_branch_steps() {
    let c = Clones::new();
    let head = c.pushed_run_branch();
    let older = c.sh(&["git", "-C", &c.a, "rev-parse", "main"]).trim().to_string();
    let branch = "orchestrator/x-a1b2c3";
    assert_eq!(c.host.branch_commit(&c.a, branch).unwrap(), Some(head.clone()));
    assert_eq!(c.host.branch_commit(&c.a, "orchestrator/none").unwrap(), None);
    assert!(c.host.branch_commit(&format!("{}/nowhere", c.dir()), branch).is_err());
    assert!(c.host.is_ancestor(&c.a, &older, &head).unwrap());
    assert!(!c.host.is_ancestor(&c.a, &head, &older).unwrap());
    assert!(c.host.is_ancestor(&c.a, "nosuch", &head).is_err());
    assert_eq!(c.host.commits_beyond(&c.a, &older, branch).unwrap(), 1);
    assert!(c.host.has_commit(&c.a, &head).unwrap());
    assert!(!c.host.has_commit(&c.a, &"f".repeat(40)).unwrap());
    c.host.delete_tracking_ref(&c.a, branch).unwrap();
    c.host.delete_tracking_ref(&c.a, branch).unwrap();
    assert_eq!(c.sh(&["git", "-C", &c.a, "for-each-ref", "refs/remotes/origin/orchestrator/"]), "");
    c.host.delete_branch(&c.a, branch).unwrap();
    assert_eq!(c.host.branch_commit(&c.a, branch).unwrap(), None);
}

#[test]
fn a_count_that_is_no_count_raises() {
    let bin = TempDir::new();
    tool(&bin.path(), "git", "#!/bin/sh\necho many\n");
    let e = host_with_tools(&bin.path()).commits_beyond("/r", "c0ffee", "b").unwrap_err();
    assert_eq!(e.0, "git rev-list --count c0ffee..refs/heads/b printed \"many\", not a count");
}

#[test]
fn has_origin_on_real_git() {
    let c = Clones::new();
    assert!(c.host.has_origin(&c.a).unwrap());
    c.sh(&["git", "-C", &c.a, "remote", "remove", "origin"]);
    assert!(!c.host.has_origin(&c.a).unwrap());
    // Outside a repository git cannot name a URL either.
    assert!(!c.host.has_origin(&c.dir()).unwrap());
}

#[test]
fn worktree_steps() {
    let c = Clones::new();
    put(&format!("{}/.octoflow-ai/.gitignore", c.a), "*\n");
    let wt = format!("{}/.octoflow-ai/worktrees/a1b2c3", c.a);
    let upstream = c.push_from_b("lib.py", "new\n");
    assert!(!c.host.is_worktree(&c.a, &wt).unwrap());
    c.host.add_worktree(&c.a, &wt, &c.host.fetch(&c.a, "main").unwrap()).unwrap();
    assert!(c.host.is_worktree(&c.a, &wt).unwrap());
    assert_eq!(c.head(&wt), upstream);
    assert_eq!(c.sh(&["git", "-C", &wt, "rev-parse", "--abbrev-ref", "HEAD"]), "HEAD\n");
    assert_eq!(c.sh(&["git", "-C", &c.a, "status", "--porcelain"]), "");
    // Another clone's checkout.
    assert!(!c.host.is_worktree(&c.a, &c.b).unwrap());
    assert!(!c.host.is_worktree(&c.a, &format!("{}/nowhere", c.dir())).unwrap());
    put(&format!("{wt}/new.py"), "x\n");
    let e = c.host.remove_worktree(&c.a, &wt, false).unwrap_err();
    assert!(e.0.contains("worktree remove ") && e.0.contains(" failed: ") && e.0.contains("untracked"), "{e}");
    std::fs::remove_file(format!("{wt}/new.py")).unwrap();
    c.host.remove_worktree(&c.a, &wt, false).unwrap();
    assert!(!std::path::Path::new(&wt).exists());
    assert!(!c.host.is_worktree(&c.a, &wt).unwrap());
    // A dirty one goes by force.
    c.host.add_worktree(&c.a, &wt, "HEAD").unwrap();
    put(&format!("{wt}/new.py"), "x\n");
    c.host.remove_worktree(&c.a, &wt, true).unwrap();
    assert!(!std::path::Path::new(&wt).exists());
}

#[test]
fn a_worktree_holds_nothing_until_a_file_outside_the_engine_s_directory_is_in_it() {
    let c = Clones::new();
    let wt = format!("{}/.octoflow-ai/worktrees/a1b2c3", c.a);
    c.host.add_worktree(&c.a, &wt, "HEAD").unwrap();
    assert!(holds_nothing(&c.host, &wt).unwrap());
    // The engine's own: its .gitignore there (Orchestrator::ignore_project_dir) and a proof's copy.
    put(&format!("{wt}/.octoflow-ai/.gitignore"), "*\n");
    put(&format!("{wt}/{PROOF_COPIES_DIR}/1/proof.txt"), "x\n");
    assert!(holds_nothing(&c.host, &wt).unwrap());
    // Anything else there is not, such as the runs of an engine run inside the worktree.
    put(&format!("{wt}/.octoflow-ai/runs/r1/state.json"), "{}\n");
    assert!(!holds_nothing(&c.host, &wt).unwrap());
    std::fs::remove_dir_all(format!("{wt}/.octoflow-ai/runs")).unwrap();
    // An ignored file elsewhere, and an untracked one.
    put(&format!("{wt}/.gitignore"), "*.log\n");
    c.sh(&["git", "-C", &wt, "add", ".gitignore"]);
    c.sh(&["git", "-C", &wt, "commit", "--quiet", "-m", "ignore logs"]);
    assert!(holds_nothing(&c.host, &wt).unwrap());
    put(&format!("{wt}/build.log"), "x\n");
    assert!(!holds_nothing(&c.host, &wt).unwrap());
    std::fs::remove_file(format!("{wt}/build.log")).unwrap();
    put(&format!("{wt}/new.py"), "x\n");
    assert!(!holds_nothing(&c.host, &wt).unwrap());
    std::fs::remove_file(format!("{wt}/new.py")).unwrap();
    // A locked one holds nothing, yet git will not remove it.
    c.sh(&["git", "-C", &c.a, "worktree", "lock", &wt]);
    assert!(holds_nothing(&c.host, &wt).unwrap());
    let refusal = c.host.try_remove_worktree(&c.a, &wt).unwrap();
    assert!(refusal.as_deref().is_some_and(|r| r.contains("locked")), "{refusal:?}");
}

#[test]
fn a_deleted_worktree_is_no_worktree() {
    let c = Clones::new();
    let wt = format!("{}/wt", c.dir());
    c.host.add_worktree(&c.a, &wt, "HEAD").unwrap();
    std::fs::remove_dir_all(&wt).unwrap();
    assert!(c.sh(&["git", "-C", &c.a, "worktree", "list", "--porcelain"]).contains(&format!("worktree {wt}")));
    assert!(!c.host.is_worktree(&c.a, &wt).unwrap());
}

#[test]
fn worktree_through_a_symlink() {
    let c = Clones::new();
    let link = format!("{}/link", c.dir());
    std::os::unix::fs::symlink(&c.a, &link).unwrap();
    let wt = format!("{link}/wt");
    c.host.add_worktree(&link, &wt, "HEAD").unwrap();
    assert!(c.host.is_worktree(&link, &wt).unwrap());
    assert!(c.host.is_worktree(&c.a, &format!("{}/wt", c.a)).unwrap());
    // It is named as git lists it, whichever way it was reached.
    let listed = Some(format!("{}/wt", std::fs::canonicalize(&c.a).unwrap().display()));
    assert_eq!(c.host.worktree_at(&link, &wt).unwrap(), listed);
}

#[test]
fn physical_dir_resolves_links_and_keeps_a_name_s_white_space() {
    let c = Clones::new();
    let real = std::fs::canonicalize(c.dir()).unwrap().display().to_string();
    let (odd, link) = (format!("{real}/odd \n"), format!("{real}/odd-link"));
    std::fs::create_dir(&odd).unwrap();
    std::os::unix::fs::symlink(&odd, &link).unwrap();
    assert_eq!(c.host.physical_dir(&link).unwrap(), Some(odd));
    assert_eq!(c.host.physical_dir(&format!("{real}/nowhere")).unwrap(), None);
    put(&format!("{real}/file"), "x\n");
    assert_eq!(c.host.physical_dir(&format!("{real}/file")).unwrap(), None);
}

#[test]
fn a_directory_a_link_leads_nowhere_to_is_missing_unless_its_place_cannot_be_looked_up() {
    let d = TempDir::new();
    let link = |target: &str, name: &str| std::os::unix::fs::symlink(target, d.join(name)).unwrap();
    std::fs::create_dir_all(d.join("shut/proj")).unwrap();
    link(&d.join("nowhere"), "absolute");
    link("nowhere/deeper", "relative");
    link("absolute", "twice");
    link("loop", "loop");
    link(&d.join("shut/proj"), "into-shut");
    let host = ProcessHost::local(&Interrupt::new());
    std::fs::set_permissions(d.join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
    let shut = host.physical_dir(&d.join("into-shut/wt"));
    std::fs::set_permissions(d.join("shut"), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(shut.unwrap_err().0.starts_with("resolving "));
    for name in ["absolute", "relative", "twice", "loop"] {
        for path in [d.join(name), d.join(&format!("{name}/a/b"))] {
            assert_eq!(host.physical_dir(&path).unwrap(), None, "{path}");
        }
    }
}

#[test]
fn a_worktree_is_not_taken_for_gone_when_the_host_cannot_be_asked() {
    let dir = TempDir::new();
    tool(&dir.path(), "ssh", "#!/bin/sh\necho 'ssh: connect to host remote-host: Connection refused' >&2; exit 255\n");
    let host = host_with_tools(&dir.path()).over_ssh("remote-host");
    let e = host.is_worktree("/proj", "/proj/wt").unwrap_err();
    assert_eq!(e.0, "resolving /proj/wt: ssh: connect to host remote-host: Connection refused");
}

/// Each file changed_line_counts finds from base to commit in cwd, with the lines it adds and removes.
fn line_counts(host: &ProcessHost, cwd: &str, base: &str, commit: &str) -> Vec<(String, u64, u64)> {
    let counts = host.changed_line_counts(cwd, base, commit).unwrap();
    counts.into_iter().map(|f| (f.path, f.added, f.removed)).collect()
}

#[test]
fn snapshot_in_a_worktree_holds_only_its_change() {
    let c = Clones::new();
    let base = c.head(&c.a);
    let wt = format!("{}/wt", c.dir());
    c.host.add_worktree(&c.a, &wt, &base).unwrap();
    c.put("app.py", Some("one\nchecked out\n"));
    c.put("mine.py", Some("mine\n"));
    put(&format!("{wt}/feature.py"), "feature\n");
    let sha = c.host.snapshot(&wt, &base, "snapshot").unwrap();
    assert_eq!(line_counts(&c.host, &wt, &base, &sha), [("feature.py".to_string(), 1, 0)]);
    assert_eq!(c.sh(&["git", "-C", &c.a, "status", "--porcelain"]), " M app.py\n?? mine.py\n");
}

#[test]
fn a_stored_snapshot_leaves_the_index_head_and_status_alone() {
    let c = Clones::new();
    c.commit(&c.a, "round.py", "one\n");
    let base = c.head(&c.a);
    c.put("round.py", Some("two\n"));
    c.put("staged.py", Some("staged\n"));
    c.sh(&["git", "-C", &c.a, "add", "staged.py"]);
    c.put("new.py", Some("new\n"));
    // git status may rewrite the index as it refreshes it, so it is asked before the index is read.
    let porcelain = || c.sh(&["git", "-C", &c.a, "status", "--porcelain", "--untracked-files=all"]);
    let porcelain_before = porcelain();
    let index = format!("{}/.git/index", c.a);
    let head = || c.sh(&["git", "-C", &c.a, "symbolic-ref", "HEAD"]) + &c.head(&c.a);
    let before = (std::fs::read(&index).unwrap(), head());
    let (round_1, round_2) = ("refs/orchestrator/a1b2c3/round/1", "refs/orchestrator/a1b2c3/round/2");

    let first = c.host.store_snapshot(&c.a, &base, round_1, "round 1").unwrap();
    c.put("round.py", Some("three\n"));
    let second = c.host.store_snapshot(&c.a, round_1, round_2, "round 2").unwrap();

    assert!((std::fs::read(&index).unwrap(), head()) == before, "the index or HEAD changed");
    c.put("round.py", Some("two\n"));
    assert_eq!(porcelain(), porcelain_before);
    let rev = |rev: &str| c.sh(&["git", "-C", &c.a, "rev-parse", rev]).trim().to_string();
    assert_eq!((rev(round_1), rev(round_2)), (first.clone(), second.clone()));
    assert_eq!((rev(&format!("{first}^")), rev(&format!("{second}^"))), (base, first.clone()));
    let names = c.sh(&["git", "-C", &c.a, "diff", "--name-only", &first, &second]);
    assert_eq!(names, "round.py\n");
    assert_eq!(c.sh(&["git", "-C", &c.a, "show", &format!("{first}:new.py")]), "new\n");
}

#[test]
fn locked_files_are_restored_and_the_index_is_left_alone() {
    let c = Clones::new();
    c.commit(&c.a, "gone.py", "old\n");
    c.commit(&c.a, "removed.py", "old\n");
    let base = c.head(&c.a);
    let git_ref = "refs/orchestrator/a1b2c3/locked/tests";
    c.put("tests/test_[x].py", Some("assert f()\n"));
    c.put("app.py", Some("one\ntested\n"));
    c.put("gone.py", None);
    // Deleted from the index too, so that git restore would know it from neither side.
    c.sh(&["git", "-C", &c.a, "rm", "--quiet", "removed.py"]);
    let all = ["app.py", "gone.py", "removed.py", "tests/test_[x].py"];
    assert_eq!(c.host.lock(&c.a, &base, git_ref).unwrap(), all);
    let locked = c.host.lock(&c.a, &base, git_ref).unwrap();

    // A later step edits one, deletes another, brings back the third and changes a file nobody locked.
    c.put("tests/test_[x].py", None);
    c.put("app.py", Some("one\nweakened\n"));
    c.put("gone.py", Some("back\n"));
    c.put("removed.py", Some("back\n"));
    c.put("feature.py", Some("new\n"));
    std::fs::create_dir_all(format!("{}/sub", c.a)).unwrap();
    let sub = format!("{}/sub", c.a);
    let (differ, diff) = c.host.locked_changes(&sub, git_ref, &locked).unwrap();
    assert_eq!(differ, all);
    assert!(diff.contains("-tested\n+weakened\n") && diff.contains("deleted file mode"), "{diff}");
    let porcelain = c.sh(&["git", "-C", &c.a, "status", "--porcelain"]);

    c.host.restore(&sub, git_ref, &differ).unwrap();
    let file = |name: &str| read(&format!("{}/{name}", c.a));
    assert_eq!(
        (file("tests/test_[x].py"), file("app.py"), file("feature.py")),
        ("assert f()\n".to_string(), "one\ntested\n".to_string(), "new\n".to_string())
    );
    assert!(!std::path::Path::new(&format!("{}/gone.py", c.a)).exists());
    assert!(!std::path::Path::new(&format!("{}/removed.py", c.a)).exists());
    assert_eq!(c.host.locked_changes(&c.a, git_ref, &locked).unwrap(), (vec![], String::new()));
    assert_eq!(c.host.locked_changes(&c.a, git_ref, &[]).unwrap(), (vec![], String::new()));
    c.host.restore(&c.a, git_ref, &[]).unwrap();
    // The index holds only the deletion staged above.
    assert_eq!(c.sh(&["git", "-C", &c.a, "diff", "--cached", "--name-only"]), "removed.py\n");
    assert_ne!(c.sh(&["git", "-C", &c.a, "status", "--porcelain"]), porcelain);

    let other = "refs/orchestrator/d4e5f6/locked/tests";
    c.sh(&["git", "-C", &c.a, "update-ref", other, &base]);
    assert_eq!(c.host.refs(&c.a, "refs/orchestrator/d4e5f6/").unwrap(), [other]);
    assert!(c.host.delete_refs(&c.a, "refs/orchestrator/a1b2c3/").unwrap());
    let refs = c.sh(&["git", "-C", &c.a, "for-each-ref", "--format=%(refname)", "refs/orchestrator/"]);
    assert_eq!(refs, format!("{other}\n"));
    assert!(!c.host.delete_refs(&c.a, "refs/orchestrator/a1b2c3/").unwrap());
}

#[test]
fn locks_take_every_path_from_a_subdirectory_under_diff_relative() {
    let c = Clones::new();
    let base = c.head(&c.a);
    let sub = c.diff_relative_sub();
    let git_ref = "refs/orchestrator/a1b2c3/locked/tests";
    c.put("app.py", Some("one\ntested\n"));
    c.put("sub/test_app.py", Some("assert f()\n"));
    let locked = c.host.lock(&sub, &base, git_ref).unwrap();
    assert_eq!(locked, ["app.py", "sub/test_app.py"]);

    c.put("app.py", Some("one\nweakened\n"));
    let (differ, diff) = c.host.locked_changes(&sub, git_ref, &locked).unwrap();
    assert_eq!(differ, ["app.py"]);
    assert!(diff.contains("+++ b/app.py\n") && diff.contains("-tested\n+weakened\n"), "{diff}");
}

#[test]
fn a_change_is_read_whole_from_a_subdirectory_under_diff_relative() {
    let c = Clones::new();
    let base = c.commit(&c.a, "sub/lib.py", "lib\n");
    let sub = c.diff_relative_sub();
    let head = c.commit(&c.a, "app.py", "one\ntwo\n");
    assert_eq!(line_counts(&c.host, &sub, &base, &head), [("app.py".to_string(), 1, 0)]);
}

#[test]
fn a_conflict_outside_a_subdirectory_is_reported_under_diff_relative() {
    let c = Clones::new();
    c.feature_branch();
    let mine = c.commit(&c.a, "sub/lib.py", "lib\n");
    let sub = c.diff_relative_sub();
    c.push_from_b("app.py", "one\ntheirs\n");
    assert_eq!(c.merge_main(&sub).unwrap().conflicts, ["app.py"]);
    assert_eq!(c.head(&c.a), mine);
}

#[test]
fn a_new_file_is_listed_whatever_the_users_show_untracked_files() {
    let c = Clones::new();
    c.sh(&["git", "-C", &c.a, "config", "status.showUntrackedFiles", "no"]);
    c.put("app.py", Some("one\nedited\n"));
    c.put("sub/new.py", Some("new\n"));
    assert_eq!(git_status(&c.host, &c.a).unwrap(), " M app.py\n?? sub/new.py\n");
}

#[test]
fn a_submodule_moved_to_another_commit_is_listed_whatever_the_users_ignore_settings() {
    let c = Clones::new();
    let lib = format!("{}/lib", c.dir());
    let ident = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
    let in_lib = |rest: &[&str]| {
        let argv: Vec<&str> =
            ["git", "-C", lib.as_str()].into_iter().chain(ident).chain(rest.iter().copied()).collect();
        c.sh(&argv)
    };
    c.sh(&["git", "init", "--quiet", "-b", "main", &lib]);
    in_lib(&["commit", "--quiet", "--allow-empty", "-m", "one"]);
    c.sh(&["git", "-C", &c.a, "-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &lib, "mod"]);
    c.sh(&["git", "-C", &c.a, "commit", "--quiet", "-m", "add mod"]);
    c.sh(&["git", "-C", &c.a, "config", "diff.ignoreSubmodules", "all"]);
    c.sh(&["git", "-C", &c.a, "config", "submodule.mod.ignore", "all"]);
    let mut moved: Vec<&str> = vec!["git", "-C"];
    let checkout = format!("{}/mod", c.a);
    moved.push(&checkout);
    moved.extend(ident);
    moved.extend(["commit", "--quiet", "--allow-empty", "-m", "two"]);
    c.sh(&moved);
    assert_eq!(git_status(&c.host, &c.a).unwrap(), " M mod\n");
}

#[test]
fn a_file_with_a_non_ascii_name_is_listed_as_it_is_named() {
    let c = Clones::new();
    c.put("über.py", Some("new\n"));
    assert_eq!(git_status(&c.host, &c.a).unwrap(), "?? über.py\n");
}

/// The text of name in the repository at path, None for no file.
fn text(path: &str, name: &str) -> Option<String> {
    std::fs::read_to_string(format!("{path}/{name}")).ok()
}

#[test]
fn restore_tree_undoes_what_changed_since_but_ignored_files() {
    let r = Repo::new(&[]);
    r.commit(&[("kept.py", "a\n"), ("gone.py", "x\n"), (".gitignore", "*.log\n")], "base");
    r.put("kept.py", "changed before\n");
    r.put("mine.py", "untracked before\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let porcelain = r.host.git(&r.path, &["status", "--porcelain"]).unwrap();

    r.put("kept.py", "changed after\n");
    r.put("mine.py", "changed after\n");
    std::fs::remove_file(format!("{}/gone.py", r.path)).unwrap();
    r.put("new/stray.py", "added after\n");
    r.put("run.log", "ignored\n");
    let put_back = r.host.restore_tree(&format!("{}/new", r.path), &tree).unwrap();

    let file = |name: &str| text(&r.path, name);
    assert_eq!(
        (file("kept.py"), file("mine.py"), file("gone.py"), file("new/stray.py"), file("run.log")),
        (
            Some("changed before\n".into()),
            Some("untracked before\n".into()),
            Some("x\n".into()),
            None,
            Some("ignored\n".into())
        )
    );
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain"]).unwrap(), porcelain);
    let [PutBack { paths, undo }] = &put_back[..] else { panic!("{put_back:?}") };
    let names = ["gone.py", "kept.py", "mine.py", "new/stray.py"];
    assert_eq!(*paths, names.map(|n| format!("{}/{n}", r.path)));
    r.host.check(&["sh", "-c", undo], None, DEFAULT_TIMEOUT).unwrap();
    assert_eq!(
        (file("kept.py"), file("mine.py"), file("gone.py"), file("new/stray.py")),
        (Some("changed after\n".into()), Some("changed after\n".into()), None, Some("added after\n".into()))
    );
}

#[test]
fn restore_tree_undoes_nothing_in_a_tree_unchanged_since() {
    let r = Repo::new(&[("kept.py", "a\n")]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    assert_eq!(r.host.restore_tree(&r.path, &tree).unwrap(), vec![]);
}

#[test]
fn a_tree_snapshot_needs_no_commit_and_none_is_taken_outside_git() {
    let r = Repo::new(&[]);
    r.put("mine.py", "before\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    r.put("mine.py", "after\n");
    r.put("stray.py", "added\n");
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!((text(&r.path, "mine.py"), text(&r.path, "stray.py")), (Some("before\n".into()), None));
    assert_eq!(r.host.tree_snapshot(&r.outside).unwrap(), None);
}

#[test]
fn a_gitignore_changed_since_hides_nothing_added_since() {
    // The added rule would hide run.cov from the snapshot after; the removed one would show old.tmp in it.
    let r = Repo::new(&[(".gitignore", "*.tmp\n"), ("sub/.gitignore", "")]);
    r.put("old.tmp", "ignored before\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    r.put(".gitignore", "*.cov\n");
    r.put("sub/.gitignore", "*.out\n");
    r.put("run.cov", "added\n");
    r.put("sub/run.out", "added\n");
    let put_back = r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "--ignored"]).unwrap(), "!! old.tmp\n");

    // The rules first, then the files only the added rules hid, each from the tree as found when put back.
    let paths: Vec<&[String]> = put_back.iter().map(|p| &p.paths[..]).collect();
    let abs = |names: &[&str]| names.iter().map(|n| format!("{}/{n}", r.path)).collect::<Vec<_>>();
    assert_eq!(paths, [&abs(&[".gitignore", "sub/.gitignore"])[..], &abs(&["run.cov", "sub/run.out"])[..]]);
    for p in &put_back {
        r.host.check(&["sh", "-c", &p.undo], None, DEFAULT_TIMEOUT).unwrap();
    }
    let file = |name: &str| text(&r.path, name);
    assert_eq!(
        (file(".gitignore"), file("sub/.gitignore"), file("run.cov"), file("sub/run.out")),
        (Some("*.cov\n".into()), Some("*.out\n".into()), Some("added\n".into()), Some("added\n".into()))
    );
}

#[test]
fn a_tree_is_restored_over_a_directory_and_a_file_swapped_and_a_nested_repository() {
    let r = Repo::new(&[("x/y", "in x\n"), ("a", "a file\n")]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    std::fs::remove_dir_all(format!("{}/x", r.path)).unwrap();
    r.put("x", "now a file\n");
    std::fs::remove_file(format!("{}/a", r.path)).unwrap();
    r.put("a/b", "now in a directory\n");
    // With a commit, which git add -A takes as one path, a gitlink.
    let nested = format!("{}/fixture", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        "fixture",
    ]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!((text(&r.path, "x/y"), text(&r.path, "a")), (Some("in x\n".into()), Some("a file\n".into())));
    assert!(!std::path::Path::new(&nested).exists());
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain"]).unwrap(), "");
}

#[test]
fn the_way_back_swaps_a_directory_and_a_file_again() {
    let r = Repo::new(&[("x/y", "in x\n"), ("a", "a file\n")]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    std::fs::remove_dir_all(format!("{}/x", r.path)).unwrap();
    r.put("x", "now a file\n");
    std::fs::remove_file(format!("{}/a", r.path)).unwrap();
    r.put("a/b", "now in a directory\n");
    let put_back = r.host.restore_tree(&r.path, &tree).unwrap();
    let [PutBack { undo, .. }] = &put_back[..] else { panic!("{put_back:?}") };
    r.host.check(&["sh", "-c", undo], None, DEFAULT_TIMEOUT).unwrap();
    assert_eq!(
        (text(&r.path, "x"), text(&r.path, "a/b")),
        (Some("now a file\n".into()), Some("now in a directory\n".into()))
    );
}

#[test]
fn a_restore_that_fails_names_what_it_put_back_before() {
    // The added rule hides a nested repository without a commit, which git add -A refuses once the rule is put back.
    let r = Repo::new(&[(".gitignore", "")]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    r.put(".gitignore", "fixture/\n");
    r.git(&["init", "--quiet", &format!("{}/fixture", r.path)]);
    let Err(RestoreError { put_back, cause }) = r.host.restore_tree(&r.path, &tree) else { panic!("it restored") };
    assert!(cause.0.contains("fixture"), "{cause}");
    let paths: Vec<&[String]> = put_back.iter().map(|p| &p.paths[..]).collect();
    assert_eq!(paths, [&[format!("{}/.gitignore", r.path)][..]]);
}

#[test]
fn a_nested_repository_made_since_goes_but_the_ignored_files_it_holds() {
    // d held only an ignored file, so the tree before has no d, and the one after has d as a gitlink.
    let r = Repo::new(&[(".gitignore", "*.env\n")]);
    r.put("d/my.env", "secret\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("d/fixture.txt", "made by the proof\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "fixture.txt"]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!((text(&r.path, "d/my.env"), text(&r.path, "d/fixture.txt")), (Some("secret\n".into()), None));
    assert!(!std::path::Path::new(&format!("{nested}/.git")).exists());
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain"]).unwrap(), "");
}

#[test]
fn a_gitignore_in_a_repository_made_since_hides_nothing_the_proof_wrote() {
    let r = Repo::new(&[]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("d/.gitignore", "*.log\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", ".gitignore"]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    r.put("d/run.log", "made by the proof\n");
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert!(!std::path::Path::new(&nested).exists());
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), "");
}

#[test]
fn a_repository_nested_in_one_made_since_goes_too() {
    let r = Repo::new(&[]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    for (dir, file) in [("d", "d.txt"), ("d/e", "e.txt")] {
        let nested = format!("{}/{dir}", r.path);
        r.git(&["init", "--quiet", &nested]);
        r.put(&format!("{dir}/{file}"), "made by the proof\n");
        r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", file]);
        r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "f"]);
    }
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert!(!std::path::Path::new(&format!("{}/d", r.path)).exists());
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), "");
}

#[test]
fn an_ignored_repository_in_one_made_since_keeps_its_history() {
    let r = Repo::new(&[(".gitignore", "vendor/\n")]);
    let lib = format!("{}/d/vendor/lib", r.path);
    r.git(&["init", "--quiet", &lib]);
    r.put("d/vendor/lib/.gitignore", "*.o\n");
    r.put("d/vendor/lib/lib.c", "int x;\n");
    r.git(&["-C", &lib, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "."]);
    r.git(&["-C", &lib, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "lib"]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("d/fixture.txt", "made by the proof\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "fixture.txt"]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!(text(&r.path, "d/fixture.txt"), None);
    assert_eq!(text(&r.path, "d/vendor/lib/.gitignore"), Some("*.o\n".into()));
    assert_eq!(r.host.git(&lib, &["log", "--format=%s"]).unwrap().trim(), "lib");
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), "");
}

#[test]
fn a_repository_made_since_whose_name_starts_with_a_dash_goes() {
    let r = Repo::new(&[]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/-d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("-d/.gitignore", "*.log\n");
    r.put("-d/run.log", "made by the proof\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", ".gitignore"]);
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "f"]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert!(!std::path::Path::new(&nested).exists());
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), "");
}

#[test]
fn a_repository_nested_in_one_made_since_goes_but_the_ignored_files_it_holds() {
    let r = Repo::new(&[(".gitignore", "*.env\n")]);
    r.put("d/e/my.env", "secret\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    for (dir, file) in [("d/e", "e.txt"), ("d", "d.txt")] {
        let nested = format!("{}/{dir}", r.path);
        r.git(&["init", "--quiet", &nested]);
        r.put(&format!("{dir}/{file}"), "made by the proof\n");
        r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", file]);
        r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "f"]);
    }
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!(text(&r.path, "d/e/my.env"), Some("secret\n".into()));
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), "");
}

#[test]
fn a_repository_of_the_tree_before_in_one_made_since_keeps_its_history() {
    let r = Repo::new(&[]);
    let lib = format!("{}/d/e", r.path);
    r.git(&["init", "--quiet", &lib]);
    r.put("d/e/lib.c", "int x;\n");
    r.git(&["-C", &lib, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "."]);
    r.git(&["-C", &lib, "-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "lib"]);
    let porcelain_before = r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap();
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("d/fixture.txt", "made by the proof\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "fixture.txt"]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!(text(&r.path, "d/fixture.txt"), None);
    assert_eq!(text(&r.path, "d/e/lib.c"), Some("int x;\n".into()));
    assert_eq!(r.host.git(&lib, &["log", "--format=%s"]).unwrap().trim(), "lib");
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), porcelain_before);
}

#[test]
fn a_gitignore_of_the_tree_before_in_one_made_since_keeps_what_it_ignores() {
    let r = Repo::new(&[]);
    r.put("d/.gitignore", "*.log\n");
    r.put("d/x.log", "the human's\n");
    let porcelain_before = r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap();
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let nested = format!("{}/d", r.path);
    r.git(&["init", "--quiet", &nested]);
    r.put("d/fixture.txt", "made by the proof\n");
    r.git(&["-C", &nested, "-c", "user.name=t", "-c", "user.email=t@example.com", "add", "fixture.txt"]);
    r.git(&[
        "-C",
        &nested,
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.com",
        "commit",
        "--quiet",
        "-m",
        "fixture",
    ]);
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!((text(&r.path, "d/x.log"), text(&r.path, "d/fixture.txt")), (Some("the human's\n".into()), None));
    assert_eq!(text(&r.path, "d/.gitignore"), Some("*.log\n".into()));
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain", "-uall"]).unwrap(), porcelain_before);
}

#[test]
fn a_tree_is_restored_over_more_paths_than_an_argv_holds() {
    // 2 x 5000 paths of some 500 bytes each, the committed ones edited and as many added, each half alone past what
    // an argv holds. Few long paths rather than many short ones, so that the test passes the limit in as few git
    // index entries as it can: its time grows with their number, and under load it already takes close to a minute.
    let long = "p".repeat(245);
    let names: Vec<String> = (0..5000).map(|i| format!("d/{long}/{i}{long}")).collect();
    // Linux's ARG_MAX is a quarter of the stack limit: 2 MB under the usual `ulimit -s 8192`, and past what the
    // halves hold under a larger one, where the test would pass without proving anything.
    let getconf = std::process::Command::new("getconf").arg("ARG_MAX").output().expect("getconf");
    let arg_max: usize = String::from_utf8(getconf.stdout).expect("UTF-8").trim().parse().expect("ARG_MAX");
    let half: usize = names.iter().map(|n| n.len() + 1).sum();
    assert!(half > arg_max, "{half} bytes of paths fit in ARG_MAX {arg_max}; run with ulimit -s 8192");
    let committed: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "committed\n")).collect();
    let r = Repo::new(&committed);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    for n in &names {
        r.put(n, "edited\n");
        r.put(&format!("{n}.new"), "added\n");
    }
    r.host.restore_tree(&r.path, &tree).unwrap();
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain"]).unwrap(), "");
}

/// A host that notes each `rm` over a list of paths that Host::restore runs on it, and can fail one of them.
struct NotingDeletes<'a> {
    host: &'a ProcessHost,
    /// How many paths each `rm` was given and its timeout in seconds, in the order they ran, the failed one included.
    deletes: std::cell::RefCell<Vec<(usize, u64)>>,
    /// Which `rm` exits 1 having deleted nothing, counted from 1; None for none.
    fails: Option<usize>,
}

impl Host for NotingDeletes<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError> {
        if !argv.iter().any(|a| a.contains("xargs -0 rm ")) {
            return self.host.exec(argv, stdin, timeout);
        }
        let paths = stdin.expect("the paths").iter().filter(|&&b| b == 0).count();
        self.deletes.borrow_mut().push((paths, timeout));
        let failed = self.fails == Some(self.deletes.borrow().len());
        self.host.exec(if failed { &["false"] } else { argv }, stdin, timeout)
    }
}

/// A repository with the file kept.py edited, and two batches of files and one more added, since the tree returned.
fn two_batches_and_one_added() -> (Repo, String) {
    let r = Repo::new(&[("kept.py", "before\n")]);
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    r.put("kept.py", "after\n");
    for i in 0..2 * DELETE_BATCH + 1 {
        r.put(&format!("new/{i}"), "added\n");
    }
    (r, tree)
}

#[test]
fn a_restore_deletes_in_batches_each_with_a_timeout_of_its_own() {
    let (r, tree) = two_batches_and_one_added();
    let host = NotingDeletes { host: &r.host, deletes: Default::default(), fails: None };
    host.restore_tree(&r.path, &tree).unwrap();
    let batches = [DELETE_BATCH, DELETE_BATCH, 1].map(|paths| (paths, DEFAULT_TIMEOUT));
    assert_eq!(*host.deletes.borrow(), batches);
    assert_eq!(r.host.git(&r.path, &["status", "--porcelain"]).unwrap(), "");
}

#[test]
fn a_batch_that_cannot_be_deleted_ends_the_restore() {
    let (r, tree) = two_batches_and_one_added();
    let host = NotingDeletes { host: &r.host, deletes: Default::default(), fails: Some(2) };
    let Err(RestoreError { cause, .. }) = host.restore_tree(&r.path, &tree) else { panic!("it restored") };
    assert!(cause.0.contains("xargs -0 rm -f"), "{cause}");
    // The third batch is not tried, nor kept.py written.
    assert_eq!(host.deletes.borrow().len(), 2);
    let left = std::fs::read_dir(format!("{}/new", r.path)).unwrap().count();
    assert_eq!((left, text(&r.path, "kept.py")), (DELETE_BATCH + 1, Some("after\n".into())));
}

// -- Snapshots -------------------------------------------------------------------------------------------------------

#[test]
fn snapshot_of_the_working_tree() {
    let r = Repo::new(&[]);
    let files = [("keep.py", "a\n"), ("mod.py", "1\n2\n"), ("del.py", "x\n"), (".gitignore", "*.log\n")];
    let base = r.commit(&files, "base");
    r.put("mod.py", "1\ntwo\n3\n");
    std::fs::remove_file(format!("{}/del.py", r.path)).unwrap();
    r.put("untracked.py", "new\n");
    r.put("debug.log", "ignored\n");
    r.put(".octoflow-ai/.gitignore", "*\n");
    r.put(".octoflow-ai/runs/r/state.json", "{}\n");
    // A staged change, to show the index is left as it was.
    r.git(&["add", "mod.py"]);
    let look = || [r.git(&["rev-parse", "HEAD"]), r.git(&["ls-files", "--stage"]), r.git(&["status", "--porcelain"])];
    let before = look();
    let sha = r.host.snapshot(&r.path, &base, "snapshot").unwrap();
    assert_eq!(look(), before);
    let tree = r.git(&["ls-tree", "-r", "--name-only", &sha]);
    assert_eq!(tree.split_whitespace().collect::<Vec<_>>(), [".gitignore", "keep.py", "mod.py", "untracked.py"]);
    assert_eq!(r.git(&["show", &format!("{sha}:mod.py")]), "1\ntwo\n3\n");
    assert_eq!(r.git(&["rev-parse", &format!("{sha}^")]), r.git(&["rev-parse", &base]));
    assert_eq!(r.git(&["log", "--format=%s", "-n", "1", &sha]).trim(), "snapshot");
    assert_eq!(
        line_counts(&r.host, &r.path, &base, &sha),
        [("del.py".to_string(), 0, 1), ("mod.py".to_string(), 2, 1), ("untracked.py".to_string(), 1, 0)]
    );
}

#[test]
fn snapshot_holds_a_file_rewritten_at_its_size_within_the_second_git_staged_it() {
    // The case working_tree's comment describes. The times are set, to an old second, so that the test waits for no
    // clock: the file's before staging and after rewriting, the index's to the same. The file's change time cannot be
    // set, so git is told not to compare it; else a second ending between the two writes would have git read the file.
    const STAGED: i64 = 1_600_000_000;
    let r = Repo::new(&[]);
    let file = format!("{}/racy.py", r.path);
    r.git(&["config", "core.trustctime", "false"]);
    r.put("racy.py", "before\n");
    set_mtime(&file, STAGED);
    let base = r.commit(&[], "base");
    r.put("racy.py", "after!\n");
    set_mtime(&file, STAGED);
    set_mtime(&format!("{}/.git/index", r.path), STAGED);
    let sha = r.host.snapshot(&r.path, &base, "snapshot").unwrap();
    assert_eq!(r.git(&["show", &format!("{sha}:racy.py")]), "after!\n");
}

/// A Repo with a base commit, whose Host finds in bin a git that runs the system's git and makes its temporary files
/// under tmp. At a `git add` given GIT_INDEX_FILE, the git writes bin/seen: the umask, then the modes of
/// GIT_INDEX_FILE's directory and of the file, in octal, one to a line. After such a `git write-tree`, it leaves
/// GIT_INDEX_FILE.lock behind, as a git killed while it held the lock would.
fn repo_watching_the_index_copy(bin: &str, tmp: &str) -> Repo {
    tool(
        bin,
        "git",
        &format!(
            "#!/bin/sh\ncase \"${{GIT_INDEX_FILE:+set}} $* \" in set*\" add \"*) {{ umask; stat -c %a -- \"${{GIT_INDEX_FILE%/*}}\" \
             \"$GIT_INDEX_FILE\"; }} > '{bin}/seen' || exit 1;; esac\n\
             for s in /usr/bin/git /bin/git; do [ -x \"$s\" ] && {{ \"$s\" \"$@\"; e=$?; break; }}; done\n\
             case \"${{GIT_INDEX_FILE:+set}} $* \" in set*\" write-tree \"*) : > \"$GIT_INDEX_FILE.lock\" || exit 1;; esac\nexit \"${{e:-127}}\"\n"
        ),
    );
    let host = ProcessHost::in_environment(environment(Some(bin), &[("TMPDIR", tmp)]).into_iter(), &Interrupt::new());
    Repo::with_host(&[("a.py", "a\n")], host)
}

#[test]
fn the_copy_of_the_index_git_stages_into_is_private_and_not_at_the_index_s_mode() {
    let (bin, tmp) = (TempDir::new(), TempDir::new());
    let r = repo_watching_the_index_copy(&bin.path(), &tmp.path());
    // A mode with an execute bit, which no new file has whatever the umask, so that a copy at it was made by `cp -p`.
    std::fs::set_permissions(format!("{}/.git/index", r.path), std::fs::Permissions::from_mode(0o641)).unwrap();
    r.put("b.py", "b\n");
    r.host.tree_snapshot(&r.path).unwrap().unwrap();
    let seen = read(&bin.join("seen"));
    let octal: Vec<u32> = seen.lines().map(|l| u32::from_str_radix(l, 8).unwrap()).collect();
    let [umask, dir, file] = octal[..] else { panic!("{seen}") };
    // Only its owner can reach the copy, which is at a new file's mode, not at the index's, as `cp -p` would make it.
    assert_eq!((dir, file), (0o700, 0o666 & !umask), "{seen}");
}

#[test]
fn a_tree_snapshot_leaves_nothing_in_the_temporary_directory_not_even_a_lock() {
    let (bin, tmp) = (TempDir::new(), TempDir::new());
    let r = repo_watching_the_index_copy(&bin.path(), &tmp.path());
    r.put("b.py", "b\n");
    let tree = r.host.tree_snapshot(&r.path).unwrap().unwrap();
    assert_eq!(r.git(&["ls-tree", "--name-only", &tree]).split_whitespace().collect::<Vec<_>>(), ["a.py", "b.py"]);
    let left: Vec<_> = std::fs::read_dir(tmp.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn snapshot_of_a_repository_without_an_index() {
    let r = Repo::new(&[]);
    r.git(&["commit", "--quiet", "--allow-empty", "-m", "empty"]);
    let base = r.host.git_head(&r.path).unwrap().unwrap();
    r.put("first.py", "x\n");
    let sha = r.host.snapshot(&r.path, &base, "snapshot").unwrap();
    assert_eq!(r.git(&["ls-tree", "-r", "--name-only", &sha]).trim(), "first.py");
}

#[test]
fn a_snapshot_git_cannot_make_raises() {
    let r = Repo::new(&[("a", "a\n")]);
    let e = r.host.snapshot(&r.path, &"0".repeat(40), "snapshot").unwrap_err();
    assert!(e.0.contains(" failed: "), "{e}");
    let bin = TempDir::new();
    tool(&bin.path(), "git", "#!/bin/sh\ncase \" $* \" in *\" commit-tree \"*) echo notacommit;; esac\n");
    let e = host_with_tools(&bin.path()).snapshot(&r.path, r.base(), "s").unwrap_err();
    assert_eq!(e.0, format!("snapshot of {}: git commit-tree printed \"notacommit\", not a commit", r.path));
}

// -- The constants host.json records ----------------------------------------------------------------------------------

#[test]
fn host_s_constants_are_what_host_json_records() {
    let recorded = oracle("host.json");
    let constants = recorded.get("constants").unwrap();
    let int = |name: &str| constants.get(name).and_then(Value::as_i64).unwrap();
    assert_eq!(int("MISSING_FILE_STATUS"), i64::from(MISSING_FILE_STATUS));
    let unusable = constants.get("GH_UNUSABLE_STATUS").and_then(Value::as_array).unwrap();
    let unusable: Vec<i64> = unusable.iter().filter_map(Value::as_i64).collect();
    assert_eq!(unusable, GH_UNUSABLE_STATUS.map(i64::from));
    assert_eq!(constants.get("IN_DIR").and_then(Value::as_str), Some(IN_DIR));
    assert_eq!(int("SSH_CONTROL_PERSIST_SECONDS"), process::SSH_CONTROL_PERSIST_SECONDS as i64);
    assert_eq!(int("SSH_ALIVE_INTERVAL_SECONDS"), process::SSH_ALIVE_INTERVAL_SECONDS as i64);
    assert_eq!(int("SSH_ALIVE_COUNT"), process::SSH_ALIVE_COUNT as i64);
    let logs = constants.get("SESSION_LOGS").and_then(Value::as_object).unwrap();
    let ours: Vec<(&str, &str)> = logs.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect();
    // Codex's log is read for its limits since, and was for nothing when host.json was recorded.
    let harnesses: Vec<(&str, &str)> = crate::harness::HARNESSES
        .iter()
        .filter(|h| h.kind != "codex")
        .filter_map(|h| h.session_log.map(|log| (h.kind, log.glob)))
        .collect();
    assert_eq!(ours, harnesses);
}

#[test]
fn checked_names_the_command_and_the_target() {
    let failed = Completed::new(2, "out", " oops \n");
    let e = checked(&ProcessHost::local(&Interrupt::new()), &["git", "a b"], failed.clone()).unwrap_err();
    assert_eq!(e.0, "git 'a b' failed: oops");
    let remote = ProcessHost::local(&Interrupt::new()).over_ssh("box");
    assert_eq!(checked(&remote, &["x"], failed).unwrap_err().0, "x failed on box: oops");
    assert_eq!(checked(&remote, &["x"], Completed::new(0, "out", "")).unwrap(), "out");
}

#[test]
fn shlex_join_quotes_each_word_that_sh_would_split_or_expand() {
    let argv = ["git", "-C", "a/b", "commit", "-m", "it's \"done\"", "", "$HOME"];
    assert_eq!(shlex_join(&argv), r#"git -C a/b commit -m 'it'"'"'s "done"' '' '$HOME'"#);
    assert_eq!(shlex_quote("x=1,y@z:%+./-_"), "x=1,y@z:%+./-_");
    assert_eq!(shlex_quote("é"), "'é'");
}

/// One issue as gh issue list prints it with LISTED_ISSUE_FIELDS: issue n of o/r opened at created, blocked by the
/// issues of blockers (number, state), closed by the pull requests at prs.
fn listed_node(n: u64, created: &str, blockers: &[(u64, &str)], prs: &[&str]) -> Value {
    let page = |n: u64| format!("https://github.com/o/r/issues/{n}");
    let nodes: Vec<Value> = blockers
        .iter()
        .map(|&(b, state)| serde_json::json!({"id": "I_1", "number": b, "state": state, "title": "t", "url": page(b)}))
        .collect();
    let prs: Vec<Value> = prs.iter().map(|url| serde_json::json!({"id": "PR_1", "number": 1, "url": url})).collect();
    serde_json::json!({
        "number": n,
        "url": page(n),
        "createdAt": created,
        "blockedBy": {"nodes": nodes, "totalCount": blockers.len()},
        "closedByPullRequestsReferences": prs,
    })
}

#[test]
fn labelled_issues_are_listed_oldest_first_with_their_blockers_and_closing_pull_requests() {
    let bin = TempDir::new();
    issue_gh(&bin.path());
    let pr = "https://github.com/o/r/pull/3";
    let nodes = [
        listed_node(9, "2026-12-02T00:00:00Z", &[(4, "OPEN"), (5, "CLOSED")], &[pr]),
        listed_node(4, "2026-12-01T00:00:00Z", &[], &[]),
        listed_node(6, "2026-12-02T00:00:00Z", &[], &[]),
    ];
    put(&bin.join("prints-issue"), &Value::from(nodes.to_vec()).to_string());
    let issues = host_with_tools(&bin.path()).labelled_issues("/", "agent ready").unwrap();
    let page = |n: u64| format!("https://github.com/o/r/issues/{n}");
    let blocker = |n: u64, open| BlockingIssue { url: page(n), open };
    assert_eq!(
        issues,
        [
            ListedIssue {
                number: 4,
                url: page(4),
                created_at: "2026-12-01T00:00:00Z".into(),
                blocked_by: vec![],
                closing_prs: vec![]
            },
            // Opened in the same second as 6, and listed before it.
            ListedIssue {
                number: 9,
                url: page(9),
                created_at: "2026-12-02T00:00:00Z".into(),
                blocked_by: vec![blocker(4, true), blocker(5, false)],
                closing_prs: vec![pr.into()]
            },
            ListedIssue {
                number: 6,
                url: page(6),
                created_at: "2026-12-02T00:00:00Z".into(),
                blocked_by: vec![],
                closing_prs: vec![]
            },
        ]
    );
    let limit = ISSUE_LIST_LIMIT.to_string();
    let expected = [
        "issue",
        "list",
        "--label",
        "agent ready",
        "--state",
        "open",
        "--search",
        "sort:created-asc",
        "--limit",
        &limit,
        "--json",
        LISTED_ISSUE_FIELDS,
    ];
    assert_eq!(review_gh_calls(&bin.path()), [expected]);
}

#[test]
fn an_issue_list_gh_fails_to_give_or_prints_wrong_is_an_error_naming_the_command() {
    let node = listed_node(1, "2026-12-01T00:00:00Z", &[(2, "OPEN")], &[]);
    let with = |key: &str, field: Value| {
        let mut node = node.clone();
        node.as_object_mut().unwrap().insert(key.into(), field);
        Value::from(vec![node]).to_string()
    };
    for (printed, why) in [
        ("{}".to_string(), "object where an array of issues belongs"),
        ("not json".to_string(), "gh issue list --label ready printed \"not json\""),
        (with("number", Value::from("1")), "number is string"),
        (with("blockedBy", serde_json::json!({"nodes": null})), "blockedBy.nodes is null, not an array"),
        (with("blockedBy", serde_json::json!({"nodes": [{"url": "u", "state": "GONE"}]})), "state is \"GONE\""),
        (with("closedByPullRequestsReferences", serde_json::json!([{}])), "\"url\" is missing"),
        (with("createdAt", Value::Null), "createdAt is null"),
    ] {
        let bin = TempDir::new();
        issue_gh(&bin.path());
        put(&bin.join("prints-issue"), &printed);
        let e = host_with_tools(&bin.path()).labelled_issues("/", "ready").unwrap_err();
        assert!(
            matches!(&e, GhError::Failed(e) if e.0.contains(why) && e.0.contains("gh issue list")),
            "{printed}: {e:?}"
        );
    }
    let bin = TempDir::new();
    issue_gh(&bin.path());
    put(&bin.join("prints-issue"), "no git remotes found");
    put(&bin.join("status"), "1");
    assert!(matches!(host_with_tools(&bin.path()).labelled_issues("/", "ready"), Err(GhError::Failed(_))));
    put(&bin.join("status"), "4");
    assert!(matches!(host_with_tools(&bin.path()).labelled_issues("/", "ready"), Err(GhError::Unusable(_))));
}
