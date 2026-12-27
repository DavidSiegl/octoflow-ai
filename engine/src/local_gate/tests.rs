//! local_gate on this machine: a real git repository for the base's files, real sh, sha256sum and tar, with curl
//! serving a stub release from a file, whose gate is a script for sh.

use super::*;
use crate::host::tests::{environment, put, read, tool, FakeSsh, Repo};
use crate::host::ProcessHost;
use crate::host_job::tests::InterruptedLaunch;
use crate::interrupt::Interrupt;
use crate::test_support::TempDir;
use std::time::Duration;

/// The quality file and quality.json the stub gate writes when it judges.
const QUALITY: &str = "GATE: ERROR\n\n## Issues on changed lines\n\n1. `a.sh:1` warning shellcheck SC2086\n";
const JSON: &str = "{\"schema_version\": 1, \"gate\": \"ERROR\", \"failed_conditions\": [], \"findings\": []}";

/// What the stub gate says on standard error when it exits 2, unless <dir>/said holds something else.
const CANNOT_JUDGE: &str = "error: gate.toml: unknown key \"x\"";

/// A machine with the stub release served, a repository whose base commit holds base_files, and a cache of its own.
/// serve's tests set up the gate with it too.
pub(crate) struct Bench {
    pub dir: TempDir,
    pub repo: Repo,
    /// The served tarball's sha256, as a pin names it.
    sha256: String,
    /// The one that stops the commands of repo's host.
    interrupt: Interrupt,
}

impl Bench {
    /// curl prints the served tarball's sha256 for a URL it is not given -o for, as the release's `.sha256` asset;
    /// a download fails when <dir>/served.tar.gz is gone.
    ///
    /// As `gate init`, the stub gate records its physical working directory and `init` in <dir>/gate-args. When
    /// <dir>/init-said exists, it prints that, prints <dir>/init-err on standard error and exits as <dir>/init-exit says
    /// (0 when missing). Otherwise it writes `# from gate init` to gate.toml, unless something is there, and for a
    /// Cargo.toml there an empty .config/nextest.toml as well, printing `written <path>` or `kept <path>` for each and
    /// exiting 1 when gate.toml was kept, as a release's init does.
    ///
    /// Otherwise the stub release is a gate that records its physical working directory and arguments in <dir>/gate-args
    /// and the names in that directory in <dir>/gate-files, writes coverage.xml there, sleeps 30 s when <dir>/hang
    /// exists, then exits as <dir>/exit says (0 when it is missing): with 2 it says <dir>/said, else CANNOT_JUDGE, on
    /// standard error and writes nothing but <dir>/unjudged, when that exists, as quality.json beside --out, as a release
    /// writing schema_version 2 does; with 0 or 1 it writes QUALITY to --out and JSON beside it, unless
    /// <dir>/silent exists. When <dir>/hang exists, a SIGINT from the moment gate-args exists on is recorded in
    /// <dir>/interrupted and exits 130. uname names the machine the release's gate is built for, whatever the
    /// tests run on.
    fn new(base_files: &[(&str, &str)]) -> Bench {
        let dir = TempDir::new();
        let (bin, rel, served) = (dir.join("bin"), dir.join("rel"), dir.join("served.tar.gz"));
        tool(
            &bin,
            "curl",
            &format!(
                "#!/bin/sh\nout=\nwhile [ $# -gt 0 ]; do case $1 in -o) out=$2; shift ;; -*) ;; *) url=$1 ;; esac; shift; done\n\
                 echo \"$url\" >> '{log}'\n\
                 if [ -z \"$out\" ]; then cat '{served}.sha256'; else cp -- '{served}' \"$out\" 2>/dev/null || exit 22; fi\n",
                log = dir.join("curl-log"),
            ),
        );
        tool(&bin, "uname", "#!/bin/sh\necho 'Linux x86_64'\n");
        tool(
            &rel,
            "gate",
            &format!(
                "#!/bin/sh\n\
                 if [ \"$1\" = init ]; then\n\
                 pwd -P > '{args}'; echo init >> '{args}'\n\
                 if [ -e '{init_said}' ]; then cat '{init_said}'; cat '{init_err}' >&2 2>/dev/null; \
                 exit \"$(cat '{init_exit}' 2>/dev/null || echo 0)\"; fi\n\
                 if [ -e gate.toml ]; then echo 'kept gate.toml'; exit 1; fi\n\
                 echo '# from gate init' > gate.toml; echo 'written gate.toml'\n\
                 if [ -e Cargo.toml ]; then mkdir -p .config && : > .config/nextest.toml && \
                 echo 'written .config/nextest.toml'; fi\n\
                 exit 0\n\
                 fi\n\
                 [ -e '{hang}' ] && trap \": > '{interrupted}'; exit 130\" INT\n\
                 pwd -P > '{args}'; printf '%s\\n' \"$@\" >> '{args}'; ls -A > '{files}'; : > coverage.xml\n\
                 [ -e '{hang}' ] && sleep 30\n\
                 status=$(cat '{exit}' 2>/dev/null || echo 0)\n\
                 while [ $# -gt 0 ]; do [ \"$1\" = --out ] && out=$2; shift; done\n\
                 [ \"$status\" = 2 ] && {{ cat '{said}' >&2 2>/dev/null || echo '{CANNOT_JUDGE}' >&2; \
                 [ -e '{unjudged}' ] && cp -- '{unjudged}' \"${{out%.md}}.json\"; exit 2; }}\n\
                 [ -e '{silent}' ] || {{ printf '%s' '{QUALITY}' > \"$out\"; printf '%s' '{JSON}' > \"${{out%.md}}.json\"; }}\n\
                 exit \"$status\"\n",
                args = dir.join("gate-args"),
                files = dir.join("gate-files"),
                hang = dir.join("hang"),
                interrupted = dir.join("interrupted"),
                exit = dir.join("exit"),
                said = dir.join("said"),
                silent = dir.join("silent"),
                unjudged = dir.join("unjudged"),
                init_said = dir.join("init-said"),
                init_err = dir.join("init-err"),
                init_exit = dir.join("init-exit"),
            ),
        );
        let tar = std::process::Command::new("tar").args(["-czf", &served, "-C", &rel, "."]).status().expect("tar");
        assert!(tar.success(), "tar the stub release");
        let sum = std::process::Command::new("sha256sum").arg(&served).output().expect("sha256sum");
        let sha256 = String::from_utf8(sum.stdout).unwrap().split(' ').next().unwrap().to_string();
        put(&format!("{served}.sha256"), &format!("{sha256}  octoflow-gate-1.2.3.tar.gz\n"));
        let cache = dir.join("cache");
        // ps under the C locale shows a byte outside ASCII as `?`, as over an SSH connection that sets no locale.
        let vars = environment(Some(&bin), &[("XDG_CACHE_HOME", &cache), ("LC_ALL", "C")]);
        let interrupt = Interrupt::new();
        let repo = Repo::with_host(base_files, ProcessHost::in_environment(vars.into_iter(), &interrupt));
        Bench { dir, repo, sha256, interrupt }
    }

    /// A bench whose base pins the stub release as version 1.2.3.
    pub(crate) fn pinned() -> Bench {
        let mut bench = Bench::new(&[("README", "base\n")]);
        let pin = format!("# the gate\n1.2.3 {}\n", bench.sha256);
        bench.repo.base = Some(bench.repo.commit(&[("ci/gate.pin", &pin)], "pin"));
        bench
    }

    /// start judging a snapshot of the repository's working tree on its base, into <dir>/out.
    fn start(&self) -> Result<Judging, OrchestratorError> {
        self.start_on(&self.repo.host, &self.out())
    }

    /// start on host, which stands for the repository's, into out.
    fn start_on(&self, host: &dyn Host, out: &str) -> Result<Judging, OrchestratorError> {
        let (cwd, base) = (&self.repo.path, self.repo.base());
        let snapshot = host.snapshot(cwd, base, "snapshot").unwrap();
        Ok(start(host, &self.interrupt, cwd, &snapshot, base, BUILT_IN_PIN, out)?)
    }

    /// What judging comes to, asked after until it ends.
    fn wait(&self, judging: &Judging) -> Result<LocalVerdict, OrchestratorError> {
        for _ in 0..600 {
            if let Some(verdict) = judging.verdict(&self.repo.host)? {
                return Ok(verdict);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the local gate did not end within 30 s");
    }

    /// start, then wait.
    fn judge(&self) -> Result<LocalVerdict, OrchestratorError> {
        self.wait(&self.start()?)
    }

    /// The round's directory.
    fn out(&self) -> String {
        self.dir.join("out")
    }

    /// The job directory of the round's kth start.
    fn job(&self, k: u32) -> String {
        format!("{}/job-{k}", self.out())
    }

    /// The URLs curl was asked for, in order.
    fn downloads(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("curl-log")).unwrap_or_default().lines().map(String::from).collect()
    }

    /// The gate's working directory, then its arguments, of its last run.
    fn gate_args(&self) -> Vec<String> {
        read(&self.dir.join("gate-args")).lines().map(String::from).collect()
    }

    fn gate_exits(&self, code: u8) {
        put(&self.dir.join("exit"), &code.to_string());
    }

    /// The names in the gate cache.
    fn cached(&self) -> Vec<String> {
        let names = std::fs::read_dir(self.dir.join("cache/octoflow/gate")).into_iter().flatten();
        names.map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect()
    }

    /// Whether any process of judging's group is left.
    fn running(&self, judging: &Judging) -> bool {
        judging.job.running(&self.repo.host).unwrap()
    }

    /// Wait until the stub gate has started, which it records in gate-args.
    fn until_the_gate_runs(&self) {
        let args = self.dir.join("gate-args");
        for _ in 0..600 {
            if std::path::Path::new(&args).exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("the stub gate did not start within 30 s");
    }
}

#[test]
fn a_pin_is_its_first_line_not_a_comment() {
    let sha = "a".repeat(64);
    assert_eq!(parse_pin(&format!("# c\n1.2.3 {sha}\n0.1 {sha}\n")).unwrap(), ("1.2.3".to_string(), sha.clone()));
    assert!(parse_pin(BUILT_IN_PIN).is_ok(), "{BUILT_IN_PIN:?}");
    assert_eq!(pin_line("# c\n\n1.2.3 x\n"), "");
    assert_eq!(pin_line("# c\n1.2.3 x\n0.1 y"), "1.2.3 x");
    assert_eq!(pin_line("1.2.3 x"), "1.2.3 x");
    assert_eq!(pin_line("# only\n"), "");
    for bad in [
        String::new(),
        "# only a comment\n".to_string(),
        "1.2.3\n".to_string(),
        format!("1.2.3 {}", &sha[1..]),
        format!("1.2.3 {}", sha.to_uppercase()),
        format!("1.2/3 {sha}"),
        format!(" {sha}"),
        format!("1.2.3 {sha} trailing"),
    ] {
        let e = parse_pin(&bad).unwrap_err().to_string();
        assert!(e.contains("is not '<version> <sha256>'"), "{bad:?}: {e}");
    }
}

#[test]
fn the_gate_judges_a_checkout_of_the_snapshot_by_the_bases_settings_and_both_reports_are_read() {
    let mut bench = Bench::pinned();
    let base =
        bench.repo.commit(&[("gate.toml", "[gate]\nstrict = true\n"), ("pyproject.toml", "[tool.x]\n")], "settings");
    bench.repo.base = Some(base.clone());
    // The change loosens the gate's settings in its working tree, which is not what judges it, and adds a file it
    // has not told git about, which is judged.
    bench.repo.put("gate.toml", "");
    bench.repo.put("pyproject.toml", "");
    bench.repo.put("new.py", "x = 1\n");
    bench.gate_exits(1);

    let verdict = bench.judge().unwrap();

    let want = LocalVerdict::Judged { release: "1.2.3".into(), quality: QUALITY.into(), json: JSON.into() };
    assert_eq!(verdict, want);
    let out = bench.job(1);
    let resolved = std::fs::canonicalize(&out).unwrap().display().to_string();
    let args = bench.gate_args();
    assert_eq!(args[0], format!("{resolved}/tree"));
    let (settings, quality) = (format!("{out}/judge/gate.toml"), format!("{out}/quality.md"));
    assert_eq!(args[1..], ["--base", &base, "--config", &settings, "--out", &quality]);
    assert!(read(&bench.dir.join("gate-files")).lines().any(|name| name == "new.py"));
    assert_eq!(read(&format!("{out}/judge/gate.toml")), "[gate]\nstrict = true\n");
    assert_eq!(read(&format!("{out}/judge/pyproject.toml")), "[tool.x]\n");
    // What the gate wrote stayed in its checkout, which is gone with the release, and the run's worktree is as the
    // Builder left it.
    for gone in ["group", "tree", "release", "download.tar.gz"] {
        assert!(!std::path::Path::new(&format!("{out}/{gone}")).exists(), "{gone}");
    }
    assert!(!std::path::Path::new(&format!("{}/coverage.xml", bench.repo.path)).exists());
    let url = "https://github.com/DavidSiegl/octoflow-gate/releases/download/v1.2.3/octoflow-gate-1.2.3.tar.gz";
    assert_eq!(bench.downloads(), [url]);
    assert_eq!(bench.cached(), [format!("octoflow-gate-1.2.3-{}.tar.gz", bench.sha256)]);

    // A gate that passes is read as one that fails, and the release is fetched once per pin.
    bench.gate_exits(0);
    assert!(matches!(bench.judge().unwrap(), LocalVerdict::Judged { .. }));
    assert_eq!(bench.downloads().len(), 1);
}

#[test]
fn the_gate_judges_by_the_settings_and_pin_the_base_was_made_with_whatever_replaces_it_in_the_clone() {
    let mut bench = Bench::pinned();
    let base = bench.repo.commit(&[("gate.toml", "strict = true\n")], "settings");
    let pin = format!("9.9.9 {}\n", "a".repeat(64));
    let other = bench.repo.commit(&[("gate.toml", "strict = false\n"), ("ci/gate.pin", &pin)], "other");
    bench.repo.git(&["reset", "--quiet", "--hard", &base]);
    bench.repo.git(&["replace", &base, &other]);
    bench.repo.put(".git/info/grafts", &format!("{base}\n"));
    bench.repo.base = Some(base);

    let LocalVerdict::Judged { release, .. } = bench.judge().unwrap() else { panic!("not judged") };

    assert_eq!(release, "1.2.3");
    assert_eq!(read(&format!("{}/judge/gate.toml", bench.job(1))), "strict = true\n");
}

#[test]
fn a_cached_release_that_no_longer_matches_the_pin_is_fetched_again() {
    let bench = Bench::pinned();
    bench.judge().unwrap();
    let cached = bench.dir.join(&format!("cache/octoflow/gate/octoflow-gate-1.2.3-{}.tar.gz", bench.sha256));
    std::fs::write(&cached, "edited").unwrap();

    assert!(matches!(bench.judge().unwrap(), LocalVerdict::Judged { .. }));

    assert_eq!(bench.downloads().len(), 2);
    let sum = std::process::Command::new("sha256sum").arg(&cached).output().expect("sha256sum");
    assert!(String::from_utf8(sum.stdout).unwrap().starts_with(&bench.sha256));
}

#[test]
fn a_base_without_a_gate_toml_or_a_pyproject_toml_is_judged_by_the_gates_defaults() {
    let bench = Bench::pinned();
    // Neither file judges the change that adds it.
    bench.repo.put("gate.toml", "[budgets]\nmutation = 1\n");
    bench.repo.put("pyproject.toml", "[tool.ruff]\nselect = []\n");
    bench.judge().unwrap();
    let out = bench.job(1);
    assert_eq!(bench.gate_args()[4], format!("{out}/judge/gate.toml"));
    assert_eq!(read(&format!("{out}/judge/gate.toml")), "");
    assert!(!std::path::Path::new(&format!("{out}/judge/pyproject.toml")).exists());
}

#[test]
fn a_gate_that_cannot_judge_says_why() {
    let bench = Bench::pinned();
    bench.gate_exits(2);
    assert_eq!(bench.judge().unwrap(), LocalVerdict::CouldNotJudge(CANNOT_JUDGE.into()));
}

#[test]
fn a_gate_that_reports_it_cannot_judge_gives_its_reports_reason() {
    let bench = Bench::pinned();
    bench.gate_exits(2);
    let report =
        r#"{"schema_version": 2, "gate": "UNJUDGED", "gate_version": "1.2.3", "reason": "REV x names no commit"}"#;
    put(&bench.dir.join("unjudged"), report);
    assert_eq!(bench.judge().unwrap(), LocalVerdict::CouldNotJudge("REV x names no commit".into()));
}

#[test]
fn an_exit_status_2_with_a_report_that_is_not_unjudged_is_an_error() {
    let bench = Bench::pinned();
    bench.gate_exits(2);
    put(&bench.dir.join("unjudged"), r#"{"schema_version": 2, "gate": "ERROR", "reason": "x"}"#);
    let e = bench.judge().unwrap_err().to_string();
    assert_eq!(e, "octoflow-gate 1.2.3 exited 2: quality.json's gate is ERROR, not UNJUDGED");
}

#[test]
fn an_exit_status_2_that_is_not_the_gates_own_is_an_error() {
    let bench = Bench::pinned();
    bench.gate_exits(2);
    put(&bench.dir.join("said"), "usage: gate --base REV\ngate: error: unrecognized arguments: --out\n");
    let e = bench.judge().unwrap_err().to_string();
    assert!(e.starts_with("octoflow-gate 1.2.3 exited 2: usage: gate --base REV"), "{e}");
}

#[test]
fn a_release_from_before_the_gate_was_one_program_is_refused_before_any_download() {
    let bench = Bench::new(&[("ci/gate.pin", &format!("0.6.0 {}\n", "0".repeat(64)))]);
    let e = bench.start().unwrap_err().to_string();
    let want =
        "the run's base's ci/gate.pin: octoflow-gate 0.6.0 ships no gate, which the local gate runs from 0.7.0 on";
    assert_eq!(e, want);
    assert!(bench.downloads().is_empty());
    assert!(!std::path::Path::new(&bench.job(1)).exists());
}

#[test]
fn a_gate_that_judged_without_its_reports_is_an_error_not_the_last_judgement() {
    let bench = Bench::pinned();
    bench.judge().unwrap();
    put(&bench.dir.join("silent"), "");
    let e = bench.judge().unwrap_err().to_string();
    assert!(e.contains("octoflow-gate 1.2.3 judged but wrote no ") && e.contains("/out/job-2/quality.md"), "{e}");
}

#[test]
fn any_other_exit_status_is_an_error_naming_it() {
    let bench = Bench::pinned();
    bench.gate_exits(3);
    let e = bench.judge().unwrap_err().to_string();
    assert!(e.starts_with("octoflow-gate 1.2.3 exited 3"), "{e}");
}

#[test]
fn a_tarball_that_does_not_match_the_pin_is_never_unpacked_or_cached() {
    let bench = Bench::new(&[("ci/gate.pin", &format!("1.2.3 {}\n", "0".repeat(64)))]);
    let e = bench.judge().unwrap_err().to_string();
    assert!(e.starts_with("fetching octoflow-gate 1.2.3: "), "{e}");
    assert!(e.contains(&format!("has sha256 {}, not the pinned", bench.sha256)), "{e}");
    assert!(bench.cached().is_empty(), "{:?}", bench.cached());
    assert!(!std::path::Path::new(&format!("{}/download.tar.gz", bench.job(1))).exists());
}

#[test]
fn a_base_without_a_pin_is_judged_by_the_built_in_one() {
    let bench = Bench::new(&[("README", "base\n")]);
    // The stub is not the built-in release, so the fetch fails, having asked for it.
    let e = bench.judge().unwrap_err().to_string();
    let (v, _) = parse_pin(BUILT_IN_PIN).unwrap();
    assert!(e.starts_with(&format!("fetching octoflow-gate {v}: ")), "{e}");
    let url = format!("https://github.com/DavidSiegl/octoflow-gate/releases/download/v{v}/octoflow-gate-{v}.tar.gz");
    assert_eq!(bench.downloads(), [url]);
}

#[test]
fn a_bad_pin_names_the_file() {
    let bench = Bench::new(&[("ci/gate.pin", "latest\n")]);
    let e = bench.start().unwrap_err().to_string();
    assert_eq!(e, "the run's base's ci/gate.pin: its first line 'latest' is not '<version> <sha256>'");
    assert!(bench.downloads().is_empty());
}

#[test]
fn a_stopped_gate_is_gone_with_its_checkout() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let judging = bench.start().unwrap();
    bench.until_the_gate_runs();
    assert_eq!(judging.verdict(&bench.repo.host).unwrap(), None);

    judging.stop(&bench.repo.host).unwrap();

    assert!(!bench.running(&judging));
    assert!(!std::path::Path::new(&format!("{}/tree", bench.job(1))).exists());
}

#[test]
fn a_stop_reaches_the_gate_as_a_ctrl_c_would() {
    // The gate stops its tests, in sessions of their own, when it is interrupted: a SIGINT it never got, or ignored,
    // would leave them running once its group is killed.
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let judging = bench.start().unwrap();
    bench.until_the_gate_runs();

    judging.stop(&bench.repo.host).unwrap();

    assert!(std::path::Path::new(&bench.dir.join("interrupted")).exists());
}

#[test]
fn a_start_stops_the_job_an_earlier_one_left_and_judges_afresh() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let left = bench.start().unwrap();
    bench.until_the_gate_runs();
    std::fs::remove_file(bench.dir.join("hang")).unwrap();

    let verdict = bench.judge().unwrap();

    assert!(!bench.running(&left));
    assert!(matches!(verdict, LocalVerdict::Judged { .. }));
}

#[test]
fn what_a_replaced_start_does_to_its_own_files_leaves_the_new_job_alone() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let replaced = bench.start().unwrap();
    bench.until_the_gate_runs();
    let taking_over = bench.start().unwrap();

    // The engine taken over finds its job gone and stops it, its clean-up coming after the new start, as it may when
    // the two engines' stops overlap.
    let host = &bench.repo.host;
    assert!(replaced.verdict(host).is_err());
    clean_up(host, &bench.repo.path, &replaced.dir).unwrap();
    replaced.stop(host).unwrap();

    assert!(bench.running(&taking_over));
    assert!(std::path::Path::new(&format!("{}/tree", bench.job(2))).exists());
    taking_over.stop(host).unwrap();
}

#[test]
fn a_gate_whose_jobs_leader_has_died_is_still_stopped() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let judging = bench.start().unwrap();
    bench.until_the_gate_runs();
    let leader =
        |args: &[&str]| std::process::Command::new(args[0]).args(&args[1..]).status().expect(args[0]).success();
    assert!(leader(&["kill", "-KILL", judging.job.group()]));
    for _ in 0..100 {
        if !leader(&["sh", "-c", "ps -p \"$1\" >/dev/null", "_", judging.job.group()]) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(bench.running(&judging), "the gate outlives its job's leader");

    judging.stop(&bench.repo.host).unwrap();

    assert!(!bench.running(&judging));
}

#[test]
fn a_gate_whose_jobs_leader_died_unreaped_is_still_stopped() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let judging = bench.start().unwrap();
    bench.until_the_gate_runs();
    // Under a PID 1 that reaps no orphans the killed leader stays listed as a zombie; ps says so for it here.
    let real = std::process::Command::new("sh").args(["-c", "command -v ps"]).output().expect("ps");
    let real = String::from_utf8(real.stdout).unwrap().trim().to_string();
    let killed = std::process::Command::new("kill").args(["-KILL", judging.job.group()]).status().expect("kill");
    assert!(killed.success());
    tool(
        &bench.dir.join("bin"),
        "ps",
        &format!(
            "#!/bin/sh\nfor a; do [ \"$a\" = '{g}' ] && {{ echo 'Z    [sh] <defunct>'; exit 0; }}; done\n\
             exec '{real}' \"$@\"\n",
            g = judging.job.group(),
        ),
    );
    assert!(bench.running(&judging), "the gate outlives its job's leader");

    judging.stop(&bench.repo.host).unwrap();

    assert!(!bench.running(&judging));
}

#[test]
fn a_ctrl_c_as_the_gate_is_started_leaves_none_running_and_the_next_start_judges() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let host = InterruptedLaunch {
        host: &bench.repo.host,
        interrupt: &bench.interrupt,
        written: bench.dir.join("gate-args"),
        group: None.into(),
    };

    assert!(bench.start_on(&host, &bench.out()).is_err());

    assert!(std::path::Path::new(&bench.dir.join("interrupted")).exists(), "the gate got no SIGINT");
    let group = host.group.take().expect("the job was launched");
    let probe = std::process::Command::new("sh").args(["-c", "kill -0 -\"$1\" 2>/dev/null", "_", &group]).status();
    assert!(!probe.expect("sh").success(), "process group {group} still runs");
    bench.interrupt.catch();
    std::fs::remove_file(bench.dir.join("hang")).unwrap();
    assert!(matches!(bench.judge().unwrap(), LocalVerdict::Judged { .. }));
}

#[test]
fn a_gate_whose_directorys_path_is_not_ascii_is_stopped() {
    let bench = Bench::pinned();
    put(&bench.dir.join("hang"), "");
    let judging = bench.start_on(&bench.repo.host, &bench.dir.join("jürgen/out")).unwrap();
    bench.until_the_gate_runs();

    judging.stop(&bench.repo.host).unwrap();

    assert!(!bench.running(&judging));
}

#[test]
fn a_start_signals_no_group_the_job_a_crash_left_no_longer_is() {
    use std::os::unix::process::CommandExt;
    let bench = Bench::pinned();
    // The crashed job's pid, since given to a session leader of something else.
    let mut other = std::process::Command::new("sleep").arg("30").process_group(0).spawn().expect("sleep");
    put(&format!("{}/group", bench.job(1)), &other.id().to_string());

    let verdict = bench.judge();
    let alive = other.try_wait().unwrap().is_none();
    other.kill().unwrap();
    other.wait().unwrap();

    assert!(matches!(verdict.unwrap(), LocalVerdict::Judged { .. }));
    assert!(alive, "the other process group was signalled");
}

#[test]
fn a_judgement_leaves_the_repositorys_other_worktrees_registered() {
    let bench = Bench::pinned();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git").arg("-C").arg(&bench.repo.path).args(args).output().expect("git");
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    // A worktree on a disk that is not mounted now, which only a prune would forget.
    let elsewhere = bench.dir.join("elsewhere");
    git(&["worktree", "add", "--detach", &elsewhere, "HEAD"]);
    std::fs::rename(&elsewhere, bench.dir.join("unmounted")).unwrap();

    bench.judge().unwrap();

    assert!(git(&["worktree", "list", "--porcelain"]).contains("/elsewhere\n"));
}

#[test]
fn the_preflight_needs_linux_on_x86_64_the_jobs_tools_a_full_ps_an_env_that_restores_signals_and_a_writable_cache() {
    let bench = Bench::pinned();
    preflight(&bench.repo.host).unwrap();
    assert!(std::path::Path::new(&bench.dir.join("cache/octoflow/gate")).is_dir());

    let host = |vars: Vec<_>| ProcessHost::in_environment(vars.into_iter(), &Interrupt::new());
    let fails = "the local quality gate fetches octoflow-gate and runs it on the project's machine: ";

    // The release's gate does not run on a Mac.
    let mac = bench.dir.join("mac");
    tool(&mac, "uname", "#!/bin/sh\necho 'Darwin arm64'\n");
    let e = preflight(&host(environment(Some(&mac), &[]))).unwrap_err().to_string();
    assert_eq!(e, format!("{fails}the gate is built for Linux x86_64, and this machine is Darwin arm64"));

    // A PATH with sh and uname alone has no curl.
    let only = bench.dir.join("only");
    std::fs::create_dir_all(&only).unwrap();
    let sh = std::process::Command::new("sh").args(["-c", "command -v sh"]).output().expect("sh");
    std::os::unix::fs::symlink(String::from_utf8(sh.stdout).unwrap().trim(), format!("{only}/sh")).unwrap();
    std::os::unix::fs::symlink(bench.dir.join("bin/uname"), format!("{only}/uname")).unwrap();
    let e = preflight(&host(environment(None, &[("PATH", &only)]))).unwrap_err().to_string();
    assert_eq!(e, format!("{fails}curl is not on PATH"));

    // A ps that does not name a process's command line, as BusyBox's does not, cannot tell the job from another.
    let busybox = bench.dir.join("busybox");
    tool(&busybox, "ps", "#!/bin/sh\necho 'ps: unrecognized option: w' >&2\nexit 1\n");
    let cache = bench.dir.join("cache");
    let e = preflight(&host(environment(Some(&busybox), &[("XDG_CACHE_HOME", &cache)]))).unwrap_err().to_string();
    assert_eq!(e, format!("{fails}ps does not take -ww -o stat=,args= -p, which stopping the gate needs"));

    // An env that cannot restore SIGINT, as BusyBox's, would start the gate deaf to a stop.
    let old_env = bench.dir.join("old-env");
    tool(&old_env, "env", "#!/bin/sh\necho \"env: unrecognized option '$1'\" >&2\nexit 125\n");
    let e = preflight(&host(environment(Some(&old_env), &[("XDG_CACHE_HOME", &cache)]))).unwrap_err().to_string();
    assert_eq!(e, format!("{fails}env does not take --default-signal, which starting the gate needs"));

    // A cache under a file cannot be made.
    let file = bench.dir.join("file");
    put(&file, "");
    let e = preflight(&host(environment(Some(&bench.dir.join("bin")), &[("XDG_CACHE_HOME", &file)])))
        .unwrap_err()
        .to_string();
    assert!(e.starts_with(fails) && e.contains("cannot write the cache"), "{e}");
}

/// set_up's SetUpFile for a file written (true) or kept (false).
fn set(path: &str, written: bool) -> SetUpFile {
    SetUpFile { path: path.to_string(), written }
}

/// The stub release's URL, for the version it is pinned as.
const STUB_URL: &str =
    "https://github.com/DavidSiegl/octoflow-gate/releases/download/v1.2.3/octoflow-gate-1.2.3.tar.gz";

#[test]
fn set_up_runs_the_pinned_release_s_init_at_the_top_level_and_reports_what_it_wrote_and_kept() {
    let mut bench = Bench::pinned();
    bench.repo.base = Some(bench.repo.commit(&[("Cargo.toml", "[package]\n"), ("sub/README", "x\n")], "rust"));
    let sub = format!("{}/sub", bench.repo.path);
    let files = set_up(&bench.repo.host, &sub, None).unwrap().files;
    assert_eq!(files, [set("gate.toml", true), set(".config/nextest.toml", true)]);
    let top = std::fs::canonicalize(&bench.repo.path).unwrap();
    assert_eq!(bench.gate_args(), [top.to_str().unwrap(), "init"]);
    assert_eq!(bench.downloads(), [STUB_URL], "the release ci/gate.pin names, and not its .sha256 asset");
    assert_eq!(read(&format!("{}/gate.toml", bench.repo.path)), "# from gate init\n");
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "?? .config/\n?? gate.toml\n");
    // The release was unpacked aside and removed; the cache keeps the tarball for the next run.
    assert_eq!(bench.cached(), [format!("octoflow-gate-1.2.3-{}.tar.gz", bench.sha256)]);

    let files = set_up(&bench.repo.host, &sub, None).unwrap().files;
    assert_eq!(files, [set("gate.toml", false)]);
    assert_eq!(bench.downloads().len(), 1, "the second run unpacks the cached tarball");
}

#[test]
fn set_up_writes_the_pin_asked_for_first_and_runs_that_release_s_init() {
    let bench = Bench::new(&[("README", "base\n")]);
    let files = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap().files;
    assert_eq!(files, [set("ci/gate.pin", true), set("gate.toml", true)]);
    let pin = read(&format!("{}/ci/gate.pin", bench.repo.path));
    assert_eq!(pin, pin_text("1.2.3", &bench.sha256));
    assert_eq!(bench.downloads(), [format!("{STUB_URL}.sha256"), STUB_URL.to_string()]);
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "?? ci/\n?? gate.toml\n");
}

#[test]
fn set_up_keeps_a_pin_already_there_and_runs_its_release_not_the_one_asked_for() {
    let bench = Bench::pinned();
    let files = set_up(&bench.repo.host, &bench.repo.path, Some("9.9.9")).unwrap().files;
    assert_eq!(files, [set("ci/gate.pin", false), set("gate.toml", true)]);
    assert_eq!(bench.downloads(), [STUB_URL], "nothing was fetched for the pin it keeps");
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "?? gate.toml\n");
}

#[test]
fn set_up_keeps_a_pin_made_after_it_looked() {
    let bench = Bench::new(&[("README", "base\n")]);
    // A mktemp that makes ci/gate.pin, as a second set_up would, before the pin is written.
    let (dir, pin) = (format!("{}/ci", bench.repo.path), format!("{}/ci/gate.pin", bench.repo.path));
    tool(
        &bench.dir.join("bin"),
        "mktemp",
        &format!(
            "#!/bin/sh\nmkdir -p '{dir}' && printf '# mine\\n' > '{pin}'\n\
             for s in /usr/bin/mktemp /bin/mktemp; do [ -x \"$s\" ] && exec \"$s\" \"$@\"; done\nexit 127\n",
        ),
    );
    let files = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap().files;
    assert_eq!(files, [set("ci/gate.pin", false), set("gate.toml", true)]);
    assert_eq!(read(&pin), "# mine\n");
}

#[test]
fn set_up_without_a_pin_fetches_the_built_in_release_and_writes_nothing_that_does_not_match_it() {
    let bench = Bench::new(&[("README", "base\n")]);
    let (version, sha256) = parse_pin(BUILT_IN_PIN).unwrap();
    let url = RELEASE_URL.replace("{v}", &version);
    let top = &bench.repo.path;
    let mismatch = format!(
        "setting up the gate in {top} with octoflow-gate {version}: {url} has sha256 {}, not the pinned {sha256}",
        bench.sha256
    );
    let e = set_up(&bench.repo.host, top, None).unwrap_err().to_string();
    assert_eq!(e, mismatch);
    // Pinned at the built-in release, whose sha256 the engine knows: no asset is fetched, and no pin written.
    let e = set_up(&bench.repo.host, top, Some(&version)).unwrap_err().to_string();
    assert_eq!(e, mismatch);
    assert_eq!(bench.downloads(), [url.clone(), url]);
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn the_built_in_release_has_gate_init() {
    let (version, _) = parse_pin(BUILT_IN_PIN).unwrap();
    assert!(refuse_before_init(&version, "BUILT_IN_PIN").is_ok(), "{version}");
}

#[test]
fn set_up_refuses_a_release_before_gate_init_before_writing_anything() {
    let bench = Bench::new(&[("README", "base\n")]);
    let refused = |whose: &str| {
        format!("{whose}: octoflow-gate 0.27.2 has no `gate init`, which setting up the gate runs: pin 0.28.0 or a later release")
    };
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("0.27.2")).unwrap_err().to_string();
    assert_eq!(e, refused("--pin-gate"));
    for bad in ["0.9 x", "v0.28.0"] {
        let e = set_up(&bench.repo.host, &bench.repo.path, Some(bad)).unwrap_err().to_string();
        assert_eq!(e, format!("'{bad}' is not an octoflow-gate version"));
    }
    bench.repo.put("ci/gate.pin", &format!("# old\n0.27.2 {}\n", "0".repeat(64)));
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap_err().to_string();
    let advice = ", by editing ci/gate.pin, or delete it to follow the built-in release; set_up keeps a pin that is \
                  there, whatever --pin-gate asks";
    assert_eq!(e, format!("{}{advice}", refused("ci/gate.pin")));
    bench.repo.put("ci/gate.pin", "0.28.0\n");
    let e = set_up(&bench.repo.host, &bench.repo.path, None).unwrap_err().to_string();
    let top = &bench.repo.path;
    assert_eq!(e, format!("{top}/ci/gate.pin: its first line '0.28.0' is not '<version> <sha256>'"));
    assert_eq!(bench.downloads(), Vec::<String>::new());
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "?? ci/\n");
}

#[test]
fn set_up_writes_nothing_on_a_machine_the_release_is_not_built_for() {
    let bench = Bench::new(&[("README", "base\n")]);
    tool(&bench.dir.join("bin"), "uname", "#!/bin/sh\necho 'Darwin arm64'\n");
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap_err().to_string();
    let top = &bench.repo.path;
    let want = format!(
        "setting up the gate in {top} with octoflow-gate 1.2.3: the gate is built for Linux x86_64, and this machine is \
         Darwin arm64"
    );
    assert_eq!(e, want);
    assert_eq!(bench.downloads(), [format!("{STUB_URL}.sha256")], "no tarball");
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "", "not even the pin asked for");
}

#[test]
fn set_up_writes_nothing_when_the_release_cannot_be_downloaded() {
    let bench = Bench::new(&[("README", "base\n")]);
    std::fs::remove_file(bench.dir.join("served.tar.gz")).unwrap();
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap_err().to_string();
    let top = &bench.repo.path;
    assert_eq!(e, format!("setting up the gate in {top} with octoflow-gate 1.2.3: cannot download {STUB_URL}"));
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "", "not even the pin asked for");
}

#[test]
fn set_up_writes_nothing_for_a_pin_whose_sha256_it_cannot_fetch() {
    let bench = Bench::new(&[("README", "base\n")]);
    let asset = format!("{}/served.tar.gz.sha256", bench.dir.path());
    put(&asset, "<html>Not Found</html>");
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap_err().to_string();
    assert_eq!(e, format!("{STUB_URL}.sha256 holds no sha256: \"<html>Not Found</html>\""));
    std::fs::remove_file(&asset).unwrap();
    let e = set_up(&bench.repo.host, &bench.repo.path, Some("1.2.3")).unwrap_err().to_string();
    assert!(e.starts_with(&format!("fetching {STUB_URL}.sha256: ")), "{e}");
    assert_eq!(bench.downloads(), [format!("{STUB_URL}.sha256"), format!("{STUB_URL}.sha256")], "no tarball");
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn set_up_names_the_release_and_init_s_standard_error_when_init_fails_or_says_what_it_cannot_read() {
    let bench = Bench::pinned();
    let top = &bench.repo.path;
    put(&bench.dir.join("init-said"), "");
    put(&bench.dir.join("init-err"), "error: cannot write gate.toml: Read-only file system\n");
    for exit in ["2", "3"] {
        put(&bench.dir.join("init-exit"), exit);
        let e = set_up(&bench.repo.host, top, None).unwrap_err().to_string();
        let want = format!(
            "setting up the gate in {top} with octoflow-gate 1.2.3: its gate init exited {exit}: \
             error: cannot write gate.toml: Read-only file system"
        );
        assert_eq!(e, want);
    }
    put(&bench.dir.join("init-exit"), "0");
    for said in ["wrote gate.toml\n", "written\n", "written gate.toml\nnote\n"] {
        put(&bench.dir.join("init-said"), said);
        let e = set_up(&bench.repo.host, top, None).unwrap_err().to_string();
        let want = format!(
            "setting up the gate in {top} with octoflow-gate 1.2.3: its gate init printed {:?}: \
             error: cannot write gate.toml: Read-only file system",
            said.trim_end()
        );
        assert_eq!(e, want);
    }
    assert_eq!(bench.repo.git(&["status", "--porcelain"]), "");
}

#[test]
fn set_up_gives_what_init_said_on_standard_error_as_notes_and_nothing_of_the_download() {
    let bench = Bench::pinned();
    // Each step of the download says something on standard error, as tar does of a file dated ahead of the clock.
    let bin = bench.dir.join("bin");
    for name in ["curl", "tar", "sha256sum"] {
        let find = format!("PATH='{bin}':$PATH; command -v {name}");
        let real = std::process::Command::new("sh").args(["-c", &find]).output().expect("sh");
        let aside = bench.dir.join(&format!("real-{name}"));
        std::fs::copy(String::from_utf8(real.stdout).unwrap().trim(), &aside).unwrap();
        tool(&bin, name, &format!("#!/bin/sh\necho '{name}: noise' >&2\nexec '{aside}' \"$@\"\n"));
    }
    put(&bench.dir.join("init-said"), "written gate.toml\nkept .config/nextest.toml\n");
    put(&bench.dir.join("init-err"), "gate: needs its `gate` profile\n\ngate: 100% \\n \"quoted\"\n");
    let report = set_up(&bench.repo.host, &bench.repo.path, None).unwrap();
    assert_eq!(report.files, [set("gate.toml", true), set(".config/nextest.toml", false)]);
    assert_eq!(report.notes, ["gate: needs its `gate` profile", "gate: 100% \\n \"quoted\""]);
    assert_eq!(bench.downloads(), [STUB_URL], "the release was downloaded, not cached");

    // init exits 1 when gate.toml was there.
    put(&bench.dir.join("init-exit"), "1");
    assert_eq!(set_up(&bench.repo.host, &bench.repo.path, None).unwrap().notes, report.notes);

    std::fs::remove_file(bench.dir.join("init-err")).unwrap();
    assert_eq!(set_up(&bench.repo.host, &bench.repo.path, None).unwrap().notes, Vec::<String>::new());
}

#[test]
fn set_up_is_two_commands_over_ssh_from_a_directory_under_home() {
    let bench = Bench::pinned();
    let home = TempDir::new();
    let cache = bench.dir.join("cache");
    let ssh = FakeSsh::new(&[("HOME", &home.path()), ("XDG_CACHE_HOME", &cache)]);
    std::fs::copy(bench.dir.join("bin/curl"), ssh.dir.join("bin/curl")).unwrap();
    std::os::unix::fs::symlink(&bench.repo.path, home.join("proj")).unwrap();
    let files = set_up(&ssh.host, "~/proj", None).unwrap().files;
    assert_eq!(ssh.calls().len(), 2);
    assert_eq!(files, [set("gate.toml", true)]);
    assert_eq!(read(&format!("{}/gate.toml", bench.repo.path)), "# from gate init\n");
}

#[test]
fn set_up_needs_a_checkout() {
    let repo = Repo::new(&[]);
    let e = set_up(&repo.host, &repo.outside, None).unwrap_err().to_string();
    assert!(e.starts_with(&format!("looking at {}: ", repo.outside)) && e.contains("not a git repository"), "{e}");
    for gone in [format!("{}/gone", repo.outside), "~/octoflow-no-such-directory".to_string()] {
        let e = set_up(&repo.host, &gone, None).unwrap_err().to_string();
        assert!(e.starts_with(&format!("looking at {gone}: ")) && !e.contains("left out"), "{e}");
        assert!(e.contains("cd"), "{e}");
    }
    assert!(!std::path::Path::new(&format!("{}/gate.toml", repo.outside)).exists());
}

/// The user's settings make any git one that may name a URL with a login, as in a partial clone.
#[test]
fn set_up_names_the_git_whose_words_it_leaves_out() {
    let repo = Repo::new(&[]);
    let home = repo.outside.rsplit_once('/').expect("a directory above").0;
    let settings = format!("{home}/gitconfig");
    put(&settings, "[remote \"origin\"]\n\turl = https://t0ken@h.example/r\n\tpromisor = true\n");
    let set = [("HOME", home), ("GIT_CONFIG_GLOBAL", &settings)];
    let host = ProcessHost::in_environment(environment(None, &set).into_iter(), &Interrupt::new());
    let e = set_up(&host, "~/outside", None).unwrap_err().to_string();
    assert!(e.starts_with("looking at ~/outside: not a git repository; the rest is left out"), "{e}");
    assert!(e.ends_with(&format!("run by hand: git -C {} rev-parse --show-toplevel", repo.outside)), "{e}");
}

#[test]
fn project_release_reads_the_checkouts_pin_against_the_built_in_release() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    let repo = Repo::new(&[]);
    assert_eq!(project_release(&repo.host, &repo.path).unwrap(), ProjectRelease::BuiltIn);
    let (built_in, _) = parse_pin(BUILT_IN_PIN).unwrap();
    let sha256 = "0".repeat(64);
    for (version, order) in
        [("0.7.0", Some(Less)), (built_in.as_str(), Some(Equal)), ("99.0.0", Some(Greater)), ("1.0.0-rc1", None)]
    {
        repo.put("ci/gate.pin", &format!("# a comment\n{version} {sha256}\n"));
        let pinned = project_release(&repo.host, &repo.path).unwrap();
        assert_eq!(pinned, ProjectRelease::Pinned(version.to_string(), order));
    }
    // What every run refuses (start) is told apart from a pin that cannot be read.
    repo.put("ci/gate.pin", "0.9.0\n");
    let why = "ci/gate.pin: its first line '0.9.0' is not '<version> <sha256>'";
    assert_eq!(project_release(&repo.host, &repo.path).unwrap(), ProjectRelease::Refused(why.to_string()));
    repo.put("ci/gate.pin", &format!("0.6.3 {sha256}\n"));
    let why = "ci/gate.pin: octoflow-gate 0.6.3 ships no gate, which the local gate runs from 0.7.0 on";
    assert_eq!(project_release(&repo.host, &repo.path).unwrap(), ProjectRelease::Refused(why.to_string()));
}
