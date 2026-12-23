//! Jobs on this machine, with real sh and processes; one through a fake ssh. What a job's stop does to a group whose
//! leader died, or that is no longer the job's, is in local_gate's tests, on the gate's job.

use std::time::{Duration, Instant};

use super::*;
use crate::host::tests::{environment, host_with_tools, put, read, tool, FakeSsh};
use crate::host::{Exec, ExecError, ProcessHost};
use crate::interrupt::Interrupt;
use crate::test_support::TempDir;

/// The word job ends by, waited for up to 30 s.
fn word(host: &dyn Host, job: &HostJob) -> String {
    for _ in 0..600 {
        if let Some(word) = job.ended(host).unwrap() {
            return word;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the job did not end within 30 s");
}

/// Wait up to 30 s for a file at path.
pub(crate) fn until_written(path: &str) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !std::path::Path::new(path).exists() {
        assert!(Instant::now() < deadline, "nothing wrote {path} within 30 s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether process pid runs: it exists and is no zombie.
pub(crate) fn alive(pid: &str) -> bool {
    let ps = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid.trim()]).output().expect("ps");
    let stat = String::from_utf8(ps.stdout).unwrap();
    !stat.trim().is_empty() && !stat.starts_with('Z')
}

/// Starts a child that sleeps, writes its pid to $1, and waits for it.
pub(crate) const WITH_A_CHILD: &str = "sleep 300 & echo $! > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; wait; ended 0";

/// A host on which the Ctrl-C comes as its first job is being started: once the launch has run and the job has written
/// the file at written, interrupt is raised, and the launch fails as one it stopped. Later jobs start as on host, until
/// group is taken.
pub(crate) struct InterruptedLaunch<'a> {
    pub host: &'a ProcessHost,
    pub interrupt: &'a Interrupt,
    pub written: String,
    /// The process group of the job so interrupted; None before it.
    pub group: std::cell::RefCell<Option<String>>,
}

impl Host for InterruptedLaunch<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError> {
        let done = self.host.exec(argv, stdin, timeout);
        if argv.get(2) != Some(&LAUNCH) || self.group.borrow().is_some() {
            return done;
        }
        *self.group.borrow_mut() = Some(String::from_utf8(done?.stdout).unwrap().trim().to_string());
        until_written(&self.written);
        self.interrupt.raise();
        // Refused, as the Interrupt is pending.
        self.host.exec(argv, stdin, timeout)
    }
}

#[test]
fn a_job_says_how_it_ended_and_its_output_outlasts_it() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let dir = next_dir(&host, &tmp.join("jobs")).unwrap();
    assert_eq!(dir, tmp.join("jobs/job-1"));

    let script = "printf 'said %s\\n\\377\\n' \"$1\"; echo err >&2; ended \"$2\"";
    let job = HostJob::start(&host, &Interrupt::new(), &dir, script, &["a b", "7"]).unwrap();

    assert_eq!(word(&host, &job), "7");
    assert_eq!(job.log_end(&host).unwrap(), "said a b\n\u{fffd}\nerr");
    assert!(!std::path::Path::new(&format!("{dir}/group")).exists());
    assert_eq!(next_dir(&host, &tmp.join("jobs")).unwrap(), tmp.join("jobs/job-2"));
}

#[test]
fn a_job_that_ends_without_a_word_gives_none() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let job = HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &tmp.path()).unwrap(), "exit 3", &[]).unwrap();
    assert_eq!(word(&host, &job), "");
}

#[test]
fn a_stopped_job_leaves_no_process_of_its_group() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let pid = tmp.join("pid");
    let job = HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &tmp.path()).unwrap(), WITH_A_CHILD, &[&pid])
        .unwrap();
    until_written(&pid);
    assert_eq!(job.ended(&host).unwrap(), None);

    job.stop(&host).unwrap();

    assert!(!job.running(&host).unwrap());
    assert!(!alive(&read(&pid)));
}

#[test]
fn a_job_an_engine_that_died_left_running_is_stopped_from_its_directory() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let (jobs, pid) = (tmp.join("jobs"), tmp.join("pid"));
    assert_eq!(stop_left(&host, &jobs).unwrap(), Vec::<String>::new());
    let done = HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &jobs).unwrap(), "ended 0", &[]).unwrap();
    word(&host, &done);
    let left =
        HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &jobs).unwrap(), WITH_A_CHILD, &[&pid]).unwrap();
    until_written(&pid);

    assert_eq!(stop_left(&host, &jobs).unwrap(), [format!("{jobs}/job-1"), format!("{jobs}/job-2")]);

    assert!(!left.running(&host).unwrap());
    assert!(!alive(&read(&pid)));
}

#[test]
fn a_job_whose_start_the_ctrl_c_stops_is_stopped_with_its_children() {
    let (tmp, interrupt) = (TempDir::new(), Interrupt::new());
    let (real, pid) = (ProcessHost::local(&interrupt), tmp.join("pid"));
    let host = InterruptedLaunch { host: &real, interrupt: &interrupt, written: pid.clone(), group: None.into() };
    // The second one's leader ends at once, and leaves its child.
    for script in [WITH_A_CHILD, "sleep 300 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; exit 0"] {
        host.group.take();
        let dir = next_dir(&host, &tmp.path()).unwrap();
        assert!(HostJob::start(&host, &interrupt, &dir, script, &[&pid]).is_err());
        assert!(interrupt.is_raised(), "the Ctrl-C is still the caller's to meet");
        assert!(!alive(&read(&pid)));
        interrupt.catch();
        std::fs::remove_file(&pid).unwrap();
    }
}

/// A host whose launches fail at once, and are run by the test later, as one the other machine goes on with once the
/// connection was cut.
struct CutOff<'a> {
    host: &'a ProcessHost,
    launch: std::cell::RefCell<Vec<String>>,
}

impl Host for CutOff<'_> {
    fn ssh_target(&self) -> Option<&str> {
        None
    }

    fn exec(&self, argv: &[&str], stdin: Option<&[u8]>, timeout: u64) -> Result<Exec, ExecError> {
        if argv.get(2) == Some(&LAUNCH) {
            *self.launch.borrow_mut() = argv.iter().map(|arg| arg.to_string()).collect();
            return self.host.exec(&["false"], None, timeout);
        }
        self.host.exec(argv, stdin, timeout)
    }
}

#[test]
fn a_job_launched_only_after_its_start_failed_never_runs_its_script() {
    let (tmp, interrupt) = (TempDir::new(), Interrupt::new());
    let real = ProcessHost::local(&interrupt);
    let host = CutOff { host: &real, launch: vec![].into() };
    let (dir, ran) = (next_dir(&host, &tmp.path()).unwrap(), tmp.join("ran"));
    assert!(HostJob::start(&host, &interrupt, &dir, "echo > \"$1\"; ended 0", &[&ran]).is_err());

    let launch = host.launch.borrow();
    let argv: Vec<&str> = launch.iter().map(String::as_str).collect();
    let job = HostJob { dir: dir.clone(), group: real.check(&argv, None, DEFAULT_TIMEOUT).unwrap().trim().into() };

    assert_eq!(word(&real, &job), "");
    assert!(!std::path::Path::new(&ran).exists());
    assert!(!std::path::Path::new(&group_path(&dir)).exists());
}

#[test]
fn a_start_that_fails_where_the_job_cannot_be_stopped_says_so() {
    let (tmp, interrupt) = (TempDir::new(), Interrupt::new());
    let real = ProcessHost::local(&interrupt);
    // A directory that cannot be made, so that the start cannot be called off there.
    put(&tmp.join("file"), "");
    let dir = tmp.join("file/job-1");
    let host = CutOff { host: &real, launch: vec![].into() };
    let e = HostJob::start(&host, &interrupt, &dir, "ended 0", &[]).unwrap_err();
    let e = OrchestratorError::from(e).to_string();
    assert!(e.contains(&format!("\nThe job of {dir} may run on, as it could not be stopped: ")), "{e}");
}

#[test]
fn a_gate_job_an_engine_from_before_host_job_left_is_stopped_by_its_old_name() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let pid = tmp.join("pid");
    let dir = next_dir(&host, &tmp.path()).unwrap();
    let old_name = job_name(&dir).replace("octoflow-job-", "octoflow-gate-job-");
    let script = format!("ended() {{ :; }}; {WITH_A_CHILD}");
    let argv = ["sh", "-c", LAUNCH, "_", &log_path(&dir), "sh", "-c", &script, &old_name, &pid];
    host.write(&group_path(&dir), &host.check(&argv, None, DEFAULT_TIMEOUT).unwrap(), false).unwrap();
    until_written(&pid);

    stop_left(&host, &tmp.path()).unwrap();

    assert!(!alive(&read(&pid)));
}

#[test]
fn a_left_job_that_runs_where_ps_cannot_name_it_is_an_error_and_stays_on_record() {
    let (tmp, real) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let (jobs, pid) = (tmp.join("jobs"), tmp.join("pid"));
    let job =
        HostJob::start(&real, &Interrupt::new(), &next_dir(&real, &jobs).unwrap(), WITH_A_CHILD, &[&pid]).unwrap();
    until_written(&pid);
    // As BusyBox's, which knows no -ww and no -p.
    let bin = tmp.join("bin");
    tool(&bin, "ps", "#!/bin/sh\necho \"ps: invalid option -- 'w'\" >&2\nexit 1\n");
    let host = host_with_tools(&bin);

    let e = stop_left(&host, &jobs).unwrap_err().to_string();
    assert!(e.contains(&format!("cannot tell whether process group {} is a job", job.group())), "{e}");
    assert!(e.ends_with(&format!("runs any more, delete {jobs}/job-1/group")), "{e}");
    assert!(alive(&read(&pid)));

    // The record stayed, so a ps that can tell finds the job; once it is gone, none is asked.
    stop_left(&real, &jobs).unwrap();
    assert!(!alive(&read(&pid)));
    real.write(&group_path(&format!("{jobs}/job-1")), job.group(), false).unwrap();
    stop_left(&host, &jobs).unwrap();
}

/// A Host whose commands find in bin, a directory it makes under tmp, all that jobs use but setsid, with shell as sh
/// and an env that knows no --default-signal, as on macOS.
fn without_setsid(tmp: &TempDir, shell: &str) -> ProcessHost {
    let bin = tmp.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let real = |name: &str| {
        let found = std::process::Command::new("sh").args(["-c", "command -v \"$1\"", "_", name]).output().expect("sh");
        String::from_utf8(found.stdout).unwrap().trim().to_string()
    };
    for name in ["cat", "mkdir", "mv", "rm", "sleep", "tail", "dirname", "ps"] {
        std::os::unix::fs::symlink(real(name), format!("{bin}/{name}")).unwrap();
    }
    tool(&bin, "env", "#!/bin/sh\necho 'env: illegal option -- -' >&2\nexit 1\n");
    std::os::unix::fs::symlink(real(shell), format!("{bin}/sh")).unwrap();
    let mut vars = environment(None, &[]);
    vars.retain(|(name, _)| name != "PATH");
    vars.push(("PATH".into(), bin.into()));
    ProcessHost::in_environment(vars.into_iter(), &Interrupt::new())
}

#[test]
fn a_machine_without_setsid_runs_jobs_by_its_shells_job_control() {
    let tmp = TempDir::new();
    let host = without_setsid(&tmp, "bash");
    let pid = tmp.join("pid");
    let job = HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &tmp.path()).unwrap(), WITH_A_CHILD, &[&pid])
        .unwrap();
    until_written(&pid);

    job.stop(&host).unwrap();

    assert!(!alive(&read(&pid)));
}

#[test]
fn a_machine_that_cannot_give_a_job_its_own_group_starts_none() {
    let tmp = TempDir::new();
    // A sh that has no job control without a terminal, as dash: here one that never makes the group.
    let host = without_setsid(&tmp, "bash");
    let sh = tmp.join("bin/sh");
    let real = std::fs::read_link(&sh).unwrap().display().to_string();
    std::fs::remove_file(&sh).unwrap();
    tool(
        &tmp.join("bin"),
        "sh",
        &format!("#!{real}\nset() {{ [ \"$1\" = -m ] || builtin set \"$@\"; }}\nexport -f set\nexec {real} \"$@\"\n"),
    );
    let pid = tmp.join("pid");

    let e = HostJob::start(
        &host,
        &Interrupt::new(),
        &next_dir(&host, &tmp.path()).unwrap(),
        "echo $$ > \"$1\"; sleep 300",
        &[&pid],
    );

    let e = OrchestratorError::from(e.unwrap_err()).to_string();
    assert!(e.contains("cannot start a command in a process group of its own"), "{e}");
    assert!(!alive(&read(&pid)));
}

#[test]
fn a_job_that_ends_at_once_is_not_waited_for() {
    let tmp = TempDir::new();
    // Its group is gone before the launch looks for it.
    let bin = tmp.join("bin");
    tool(&bin, "setsid", "#!/bin/sh\nexit 0\n");
    let host = host_with_tools(&bin);
    let started = Instant::now();
    let job = HostJob::start(&host, &Interrupt::new(), &next_dir(&host, &tmp.path()).unwrap(), "ended 0", &[]).unwrap();
    assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
    assert_eq!(word(&host, &job), "");
}

#[test]
fn a_log_is_read_from_its_end() {
    let (tmp, host) = (TempDir::new(), ProcessHost::local(&Interrupt::new()));
    let dir = next_dir(&host, &tmp.path()).unwrap();
    let job = HostJob::start(&host, &Interrupt::new(), &dir, "ended 0", &[]).unwrap();
    word(&host, &job);
    put(&job.log_path(), &format!("{}\nlast\n", "x".repeat(200_000)));
    let end = job.log_end(&host).unwrap();
    assert!(end.len() <= 65536 && end.ends_with("x\nlast"), "{} bytes", end.len());
}

#[test]
fn a_job_on_another_machine_is_started_and_stopped_there() {
    let (tmp, ssh) = (TempDir::new(), FakeSsh::new(&[]));
    let pid = tmp.join("pid");
    let job =
        HostJob::start(&ssh.host, &Interrupt::new(), &next_dir(&ssh.host, &tmp.path()).unwrap(), WITH_A_CHILD, &[&pid])
            .unwrap();
    until_written(&pid);
    job.stop(&ssh.host).unwrap();
    assert!(!alive(&read(&pid)));
    let calls = ssh.calls();
    assert!(calls.iter().any(|call| call.last().is_some_and(|line| line.contains("sleep 300"))), "{calls:?}");
}
