//! `--quality-gate local`: the engine runs octoflow-gate itself on the project's host (docs/quality-gate.md).
//!
//! Each judgement is a job of its own on the host, started detached from the engine (start) and asked after until it
//! ends (Judging::verdict), so the engine keeps its heartbeat while the project's tests run, and the job outlives an
//! SSH connection that drops. The job judges a checkout of the snapshot, so the Builder's
//! untracked files are judged and what the gate and the tests write never reaches the run's worktree.
//!
//! The release is the one the run's base pins in ci/gate.pin, else the BUILT_IN_PIN of the engine that started the
//! run's first quality round (RunState::built_in_gate_pin). Its tarball is downloaded once per pin into the host's
//! cache, `${XDG_CACHE_HOME:-~/.cache}/octoflow/gate/`, and checked against the pin's sha256 each time it is unpacked,
//! fresh, into the job's directory. It is the release's `gate`, a program for Linux x86_64, which octoflow-gate has
//! shipped since 0.7.0 (FIRST_WITH_GATE): a base that pins an earlier release cannot be judged. The gate judges by the
//! base's gate.toml and pyproject.toml, never the change's, so a change cannot loosen how it is itself judged. Every
//! step runs as a command on the host, so a project on another machine is judged there, as its git steps are.

use crate::constants::NETWORK_TIMEOUT;
use crate::error::OrchestratorError;
use crate::host::{last_lines, shell_path, Host, DEFAULT_TIMEOUT};
use crate::quality::read_unjudged;

/// The release a base without ci/gate.pin is judged by in a run whose first quality round this engine starts
/// (RunState::built_in_gate_pin), as a `<version> <sha256>` line: the octoflow-gate release this
/// engine was tested against, whose quality.json schema crate::quality::read_report reads. It is this repository's own
/// ci/gate.pin, read when the engine is built, so this repository's Jenkins build and a run judged without a pin use
/// the same release; `cargo xtask raise-gate-pin` raises it.
pub const BUILT_IN_PIN: &str = pin_line(include_str!("../../ci/gate.pin"));
// A pin with no line but comments is a build error; a malformed line fails local_gate's tests (parse_pin).
const _: () = assert!(!BUILT_IN_PIN.is_empty(), "ci/gate.pin has no `<version> <sha256>` line");

/// Where a pin's release is downloaded from: the GitHub release `v<version>` of octoflow-gate, with {v} the version.
/// Public for xtask's raise-gate-pin, whose tests check that it downloads from the same address.
pub const RELEASE_URL: &str =
    "https://github.com/DavidSiegl/octoflow-gate/releases/download/v{v}/octoflow-gate-{v}.tar.gz";

/// The pin file, relative to the top level of the judged repository.
const PIN_PATH: &str = "ci/gate.pin";

/// The first octoflow-gate release, as (major, minor), that ships `gate`; the ones before ship gate.py, which this
/// engine no longer runs. Public for xtask's raise-gate-pin, whose tests check that it refuses the same releases.
pub const FIRST_WITH_GATE: (u64, u64) = (0, 7);

/// What the preflight needs, run by sh after FETCH: a machine the release's gate is built for (check_machine), the job's fetch
/// (curl, tar, and sha256sum or shasum) and LAUNCH's setsid on PATH, an env that restores a signal's default as
/// LAUNCH asks it to and a ps that names a process's command line as STOP asks it to, which BusyBox's do not, and a
/// cache it can write.
const PREFLIGHT: &str = r#"fail() { echo "$1" >&2; exit 1; }
check_machine
for c in curl tar setsid; do command -v "$c" >/dev/null || { echo "$c is not on PATH" >&2; exit 1; }; done
env --default-signal=INT true 2>/dev/null || { echo "env does not take --default-signal, which starting the gate needs" >&2; exit 1; }
ps -ww -o stat=,args= -p $$ >/dev/null 2>&1 || { echo "ps does not take -ww -o stat=,args= -p, which stopping the gate needs" >&2; exit 1; }
command -v sha256sum >/dev/null || command -v shasum >/dev/null || { echo "neither sha256sum nor shasum is on PATH" >&2; exit 1; }
d=${XDG_CACHE_HOME:-$HOME/.cache}/octoflow/gate
mkdir -p -- "$d" && [ -w "$d" ] || { echo "cannot write the cache $d" >&2; exit 1; }"#;

/// Starts the command $2.. detached, in a session and so a process group of its own, with SIGINT and SIGQUIT at their
/// defaults, its output appended to the file $1, and prints its pid, which is the group's id, once that group exists
/// or after 5 s if the command never makes it, as when it fails to start.
///
/// sh without job control, as here, leaves a background command in sh's own process group, so setsid(1), not leading
/// a group, makes the session without forking and stays the pid `$!` names. sh also starts that command ignoring
/// SIGINT and SIGQUIT (POSIX, "Asynchronous Lists"), which it cannot undo itself; env restores them, so that STOP's
/// SIGINT reaches the gate, which stops its tests only when it gets one. `$!` is known as soon as sh forks, before
/// setsid has run: a STOP or a verdict that came first would find no group.
const LAUNCH: &str = r#"log=$1; shift
setsid env --default-signal=INT,QUIT "$@" < /dev/null >> "$log" 2>&1 &
g=$!
i=0
while [ "$i" -lt 500 ] && ! kill -0 -"$g" 2>/dev/null; do sleep 0.01; i=$((i + 1)); done
echo "$g""#;

/// Makes the round's directory $1 if need be, and in it job-<k>, a start's job directory, with k one more than the
/// last one's, and prints k. mkdir makes each name once, so two starts never share one, even at once.
const NEXT_JOB: &str = r#"mkdir -p -- "$1" || exit 1
k=1
while ! mkdir -- "$1/job-$k" 2>/dev/null; do
    [ -d "$1/job-$k" ] || { echo "cannot make $1/job-$k" >&2; exit 1; }
    k=$((k + 1))
done
echo "$k""#;

/// Shell functions that PREFLIGHT, JOB and RUN_INIT define before their own lines. `check_machine` fails unless this
/// is the machine the release's gate is built for, Linux x86_64 (the module's comment). `fetch_release DIR VERSION
/// SHA256 URL` checks the machine, then unpacks octoflow-gate VERSION, whose tarball is at URL, into DIR/release: from
/// the host's cache (the module's comment) when that holds a copy matching SHA256, else downloaded into
/// DIR/download.tar.gz, checked, and kept in the cache. A step that fails calls `fail` with why, which the script
/// defines and which must not return.
const FETCH: &str = r#"check_machine() {
    m=$(uname -sm)
    [ "$m" = "Linux x86_64" ] || fail "the gate is built for Linux x86_64, and this machine is $m"
}
sha_of() { if command -v sha256sum >/dev/null; then sha256sum < "$1"; else shasum -a 256 < "$1"; fi | cut -d' ' -f1; }
fetch_release() {
    check_machine
    cache=${XDG_CACHE_HOME:-$HOME/.cache}/octoflow/gate
    tarball=$cache/octoflow-gate-$2-$3.tar.gz
    # A tarball cached for this pin that no longer matches it, being cut short or edited, is downloaded again.
    if [ ! -f "$tarball" ] || [ "$(sha_of "$tarball")" != "$3" ]; then
        curl -fsSL --connect-timeout 30 -o "$1/download.tar.gz" -- "$4" || fail "cannot download $4"
        got=$(sha_of "$1/download.tar.gz")
        [ "$got" = "$3" ] || fail "$4 has sha256 $got, not the pinned $3"
        # Copied beside its final name first, so the name never holds part of it.
        mkdir -p -- "$cache" && cp -- "$1/download.tar.gz" "$tarball.$$" && mv -f -- "$tarball.$$" "$tarball" ||
            fail "cannot keep the release in $cache"
    fi
    mkdir -- "$1/release" && tar -xzf "$tarball" -C "$1/release" || fail "cannot unpack $tarball"
    [ "$(sha_of "$tarball")" = "$3" ] || fail "$tarball changed while it was unpacked"
}
"#;

/// The job, run by sh after FETCH as $0 job_name(<its job directory>), with its job directory, the release's version
/// and sha256, its URL and the base as $1..$5. The job directory holds judge/ and tree/, the checkout, when it starts.
/// It ends by writing `exit`, renamed into place: the gate's exit status, or `setup` when it failed before the gate
/// ran, having said why on standard error, which goes to job.log. The gate's own standard error goes to gate.err.
const JOB: &str = r#"set -u
out=$1 v=$2 sum=$3 url=$4 base=$5
ended() { printf '%s\n' "$1" > "$out/exit.tmp" && mv -f -- "$out/exit.tmp" "$out/exit"; }
fail() { echo "$1" >&2; ended setup; exit 1; }
fetch_release "$out" "$v" "$sum" "$url"
cd -- "$out/tree" || fail "cannot enter $out/tree"
"$out/release/gate" --base "$base" --config "$out/judge/gate.toml" --out "$out/quality.md" 2> "$out/gate.err"
ended "$?""#;

/// Stops the process group $1, the job named $2 (job_name), as a Ctrl-C would, SIGINT first so the gate kills its
/// tests' groups itself, then SIGKILL to what is left after 5 s. $3 is how the caller knows the group (Known): a
/// leader whose command line does not hold $2 as an argument of its own is never the job's, and a group whose leader
/// has died is stopped only when it is `tracked`. A leader that died but was never reaped, as under a PID 1 that does
/// not reap orphans (docker run without --init), is still listed, in state Z and named `[sh] <defunct>`, so it counts
/// as died. A group is named `-"$g"` after the signal, without `--`, which dash's kill refuses.
const STOP: &str = r#"g=$1 name=$2 known=$3
leader=$(ps -ww -o stat=,args= -p "$g" 2>/dev/null)
case $leader in
'' | Z*) [ "$known" = tracked ] || exit 0 ;;
*) case " $leader " in *" $name "*) ;; *) exit 0 ;; esac ;;
esac
kill -INT -"$g" 2>/dev/null || exit 0
for _ in 1 2 3 4 5; do kill -0 -"$g" 2>/dev/null || exit 0; sleep 1; done
kill -KILL -"$g" 2>/dev/null; exit 0"#;

/// What a run of the local gate came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LocalVerdict {
    /// The gate judged the change.
    Judged {
        /// The version of the release that judged it.
        release: String,
        /// Its quality.md.
        quality: String,
        /// Its quality.json.
        json: String,
    },
    /// The gate could not judge the change, as for a gate.toml it refuses: the reason its quality.json gives, or,
    /// from a release before quality.json's schema_version 2, which writes nothing then, the end of what it said on
    /// standard error.
    CouldNotJudge(String),
}

/// A judgement by the local gate, running on the host as a job of its own (start).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judging {
    /// The repository whose worktree the snapshot's checkout is.
    cwd: String,
    /// The job's directory, which holds its files and no other start's (start).
    dir: String,
    /// The version of the release that judges.
    release: String,
    /// The id of the job's process group, which is also its pid.
    group: String,
}

/// How a stop knows the process group it is given to be the job's (STOP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    /// The engine started the job and has asked after it since, so the group is the job's even once its leader has
    /// died: no pid is given out again while a group of that id lasts.
    Tracked,
    /// A job directory an earlier start left names it, as after a crash or a takeover: only a leader that is still the
    /// job shows that the system has not given its pid to another session since.
    Left,
}

/// Why host could not run the local gate, as a sentence for the human; None when it could. It could not when it is not
/// Linux on x86_64; curl, tar, setsid, or both sha256sum and shasum, are not on PATH, env cannot restore a signal's
/// default, or ps does not show a process's state and command line; or the gate cache, which this makes where missing,
/// cannot be made or written to. What the project's own tests need, such as a Python interpreter for the gate's
/// `--python`, is not looked for: the gate reports a check it could not run. Errors: host cannot be asked, so whether
/// it could is not known.
pub fn machine_problem(host: &dyn Host) -> Result<Option<String>, OrchestratorError> {
    let tools = host.run(&["sh", "-c", &[FETCH, PREFLIGHT].concat()], None, DEFAULT_TIMEOUT)?;
    Ok((tools.status != 0).then(|| {
        format!(
            "the local quality gate fetches octoflow-gate and runs it on the project's machine: {}",
            tools.stderr.trim()
        )
    }))
}

/// Fails, before a run's interview, if host could not run the local gate, with machine_problem's words, or cannot be
/// asked.
pub fn preflight(host: &dyn Host) -> Result<(), OrchestratorError> {
    machine_problem(host)?.map_or(Ok(()), |problem| Err(OrchestratorError(problem)))
}

/// Start the gate judging snapshot, a commit of cwd's repository whose only parent is base, and return the job, which
/// runs on, detached from the engine, until it ends or is stopped. Each start for out_dir, a quality round's directory,
/// judges in a job directory of its own, out_dir/job-<k>, k counting the round's starts, so that what one start does to
/// its files, as an engine since taken over still may, never touches another's. The jobs earlier starts left there are
/// stopped first (stop_left). The job directory holds
/// judge/ (base's gate.toml, an empty one for a base without, and base's pyproject.toml when it has one), job.log,
/// gate.err and exit, and, once the gate has judged, quality.md and quality.json; while the job runs, also group (its
/// process group), tree/ (a checkout of snapshot, a worktree of cwd's repository) and release/ (the release, unpacked),
/// which go when it ends or is stopped. The release and the settings are base's (the module's comment). The gate runs
/// the project's tests itself, with gate.toml's [[test]] commands, as the user running the engine, with no sandbox.
///
/// built_in_pin, a `<version> <sha256>` line as a pin holds, names the release for a base without ci/gate.pin: the
/// run's RunState::built_in_gate_pin.
///
/// Errors: base's ci/gate.pin, or built_in_pin where base has none, has no `<version> <sha256>` line, or names a
/// release before FIRST_WITH_GATE; git, a command or a file fails, as git does when a job's tree/ was deleted while
/// still registered as a worktree, which only `git worktree remove` or `prune` clears.
pub fn start(
    host: &dyn Host,
    cwd: &str,
    snapshot: &str,
    base: &str,
    built_in_pin: &str,
    out_dir: &str,
) -> Result<Judging, OrchestratorError> {
    let text = |path: &str| -> Result<Option<String>, OrchestratorError> {
        Ok(host.file_at(cwd, base, path)?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
    };
    let (source, pin) = match text(PIN_PATH)? {
        Some(pin) => (format!("the run's base's {PIN_PATH}"), pin),
        None => ("the run's built-in gate pin".to_string(), built_in_pin.to_string()),
    };
    let (release, sha256) = parse_pin(&pin).map_err(|why| OrchestratorError(format!("{source}: {why}")))?;
    refuse_before_gate(&release, &source)?;
    stop_left(host, cwd, out_dir)?;
    let made = host.check(&["sh", "-c", NEXT_JOB, "_", out_dir], None, DEFAULT_TIMEOUT)?;
    let k: u32 = made
        .trim()
        .parse()
        .map_err(|_| OrchestratorError(format!("making a job directory in {out_dir} printed {made:?}")))?;
    let dir = format!("{out_dir}/job-{k}");
    let judge = format!("{dir}/judge");
    // The gate takes its settings from --config's gate.toml, an empty one being its defaults, and the linters' rules
    // from the pyproject.toml beside it, theirs when none is there.
    host.write(&format!("{judge}/gate.toml"), &text("gate.toml")?.unwrap_or_default(), false)?;
    if let Some(rules) = text("pyproject.toml")? {
        host.write(&format!("{judge}/pyproject.toml"), &rules, false)?;
    }
    host.add_worktree(cwd, &format!("{dir}/tree"), snapshot)?;
    let url = RELEASE_URL.replace("{v}", &release);
    let log = format!("{dir}/job.log");
    let name = job_name(&dir);
    let job = [FETCH, JOB].concat();
    let argv = ["sh", "-c", LAUNCH, "_", &log, "sh", "-c", &job, &name, &dir, &release, &sha256, &url, base];
    let group = host.check(&argv, None, DEFAULT_TIMEOUT)?.trim().to_string();
    host.write(&format!("{dir}/group"), &group, false)?;
    Ok(Judging { cwd: cwd.to_string(), dir, release, group })
}

impl Judging {
    /// What the gate came to; None while it runs. Once it has ended, what only a running job needs is removed.
    ///
    /// Errors: the job could not fetch or unpack the release, as for a download that fails or does not match the pin's
    /// sha256; it ended without saying how, as when killed; the gate exits other than
    /// 0, 1 or 2, as 127 where the machine cannot run it, or 2 without an error of its own, as for arguments the
    /// release does not take, or 2 with a quality.json that is no unjudged report (crate::quality::read_unjudged), or
    /// exits 0 or 1 without both reports; git or a file fails.
    pub fn verdict(&self, host: &dyn Host) -> Result<Option<LocalVerdict>, OrchestratorError> {
        let out = &self.dir;
        let ended = match host.read(&format!("{out}/exit"))? {
            Some(ended) => ended,
            None if self.running(host)? => return Ok(None),
            // The job may have ended between the two reads.
            None => host.read(&format!("{out}/exit"))?.unwrap_or_default(),
        };
        clean_up(host, &self.cwd, out)?;
        let release = &self.release;
        let log = |name: &str| -> Result<String, OrchestratorError> {
            Ok(last_lines(&host.read(&format!("{out}/{name}"))?.unwrap_or_default()))
        };
        match ended.trim() {
            "0" | "1" => {
                let read = |name: &str| {
                    host.read(&format!("{out}/{name}"))?.ok_or_else(|| {
                        OrchestratorError(format!("octoflow-gate {release} judged but wrote no {out}/{name}"))
                    })
                };
                let (quality, json) = (read("quality.md")?, read("quality.json")?);
                Ok(Some(LocalVerdict::Judged { quality, json, release: release.clone() }))
            }
            // A release that writes quality.json's schema_version 2 also reports there a change it could not judge, and
            // writes nothing for an error in its arguments; one before it writes nothing on any exit 2.
            "2" if host.exists(&format!("{out}/quality.json"))? => {
                let json = host.read(&format!("{out}/quality.json"))?.unwrap_or_default();
                let why = read_unjudged(&json)
                    .map_err(|e| OrchestratorError(format!("octoflow-gate {release} exited 2: {}", e.0)))?;
                Ok(Some(LocalVerdict::CouldNotJudge(why)))
            }
            // The gate says `error: <why>` when it cannot judge the change, and its usage before an error in its
            // arguments: there the release is at fault, which nothing the Builder changes mends.
            "2" if could_not_judge(&log("gate.err")?) => Ok(Some(LocalVerdict::CouldNotJudge(log("gate.err")?))),
            "setup" => Err(OrchestratorError(format!("fetching octoflow-gate {release}: {}", log("job.log")?))),
            "" => Err(OrchestratorError(format!(
                "octoflow-gate {release} stopped before it judged, its job gone without a status: {}",
                log("job.log")?
            ))),
            code => Err(OrchestratorError(format!("octoflow-gate {release} exited {code}: {}", log("gate.err")?))),
        }
    }

    /// Stop the job, its tests included, as a Ctrl-C would, and remove what only a running job needs. Errors: a
    /// command or git fails.
    pub fn stop(&self, host: &dyn Host) -> Result<(), OrchestratorError> {
        stop_job(host, &self.group, &self.dir, Known::Tracked)?;
        clean_up(host, &self.cwd, &self.dir)
    }

    /// Whether any process of the job's group is left.
    fn running(&self, host: &dyn Host) -> Result<bool, OrchestratorError> {
        let probe = ["sh", "-c", "kill -0 -\"$1\" 2>/dev/null", "_", &self.group];
        Ok(host.run(&probe, None, DEFAULT_TIMEOUT)?.status == 0)
    }
}

/// Stop each job that starts for out_dir, a quality round's directory, left running, as after a crash, a takeover or a
/// run killed while its gate judged, and remove what only a running job needs (clean_up) from every job directory
/// there, cwd being the repository the snapshots' checkouts are worktrees of. What the jobs wrote, their reports and
/// logs, stays. An out_dir that does not exist holds no job. Errors: a command or git fails; the jobs before the
/// failing one are stopped.
pub fn stop_left(host: &dyn Host, cwd: &str, out_dir: &str) -> Result<(), OrchestratorError> {
    // NEXT_JOB makes job-<k> only once job-1 to job-<k-1> exist, so the first gap ends them.
    for k in 1.. {
        let dir = format!("{out_dir}/job-{k}");
        if !host.exists(&dir)? {
            return Ok(());
        }
        if let (Some(group), None) = (host.read(&format!("{dir}/group"))?, host.read(&format!("{dir}/exit"))?) {
            stop_job(host, group.trim(), &dir, Known::Left)?;
        }
        clean_up(host, cwd, &dir)?;
    }
    unreachable!("a round has fewer than u32::MAX jobs")
}

/// Whether said, the end of the gate's standard error, is the gate's report of a change it could not judge.
fn could_not_judge(said: &str) -> bool {
    said.lines().any(|line| line.starts_with("error: ")) && !said.lines().any(|line| line.starts_with("usage: "))
}

/// Stop process group, the job of the job directory dir, as STOP does, known to be the job's as known says.
fn stop_job(host: &dyn Host, group: &str, dir: &str, known: Known) -> Result<(), OrchestratorError> {
    let known = match known {
        Known::Tracked => "tracked",
        Known::Left => "left",
    };
    host.check(&["sh", "-c", STOP, "_", group, &job_name(dir), known], None, DEFAULT_TIMEOUT).map(drop)
}

/// The name the job of the job directory dir runs under, its $0: dir's bytes in hex, so that ps shows it as it is in
/// any locale, where it shows dir itself with `?` for each byte outside ASCII under LC_ALL=C.
fn job_name(dir: &str) -> String {
    let hex: String = dir.bytes().map(|b| format!("{b:02x}")).collect();
    format!("octoflow-gate-job-{hex}")
}

/// Remove what only a running job needs from the job directory dir, of an ended or stopped job: its group, so no later
/// start signals it, the snapshot's checkout, by git, so the repository forgets it and no other worktree's
/// registration is touched, and the release and its download. Errors: a command or git fails.
fn clean_up(host: &dyn Host, cwd: &str, dir: &str) -> Result<(), OrchestratorError> {
    let tree = format!("{dir}/tree");
    if host.is_worktree(cwd, &tree)? {
        // Another engine may remove it meanwhile: a start clears what the jobs before it left.
        if let Err(e) = host.remove_worktree(cwd, &tree, true) {
            if host.is_worktree(cwd, &tree)? {
                return Err(e);
            }
        }
    }
    let gone = [format!("{dir}/group"), format!("{dir}/release"), format!("{dir}/download.tar.gz")];
    host.check(&["rm", "-rf", "--", &gone[0], &gone[1], &gone[2]], None, DEFAULT_TIMEOUT).map(drop)
}

/// One of the files set_up looks after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetUpFile {
    /// Its path from the checkout's top level, such as `gate.toml`.
    pub path: String,
    /// true when set_up wrote it; false when something was at its path already, which set_up left as it was.
    pub written: bool,
}

/// What set_up did to a project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetUpReport {
    /// The files it looked after: the pin first when a pin was asked for, then those init said it wrote or kept, in
    /// init's order.
    pub files: Vec<SetUpFile>,
    /// What init said besides, for the user to act on, such as what a `.config/nextest.toml` it kept must hold: each
    /// line it printed on standard error that is not blank, as it printed it. Only init's words: nothing the look, the
    /// download or an SSH connection prints there is among them. Empty when init said nothing.
    pub notes: Vec<String>,
}

/// The first octoflow-gate release, as (major, minor), that ships `gate init`, which set_up runs.
const FIRST_WITH_INIT: (u64, u64) = (0, 28);

/// Make the project in cwd on host ready for `--quality-gate local`, as `doctor --setup-gate` and serve's
/// `POST /setup/gate` ask. At the top level of the checkout cwd is in, with pin, a version of octoflow-gate, it first
/// writes ci/gate.pin holding the project at that release (pin_text); then it runs `gate init` of the release that
/// judges the project, the one ci/gate.pin there names, else BUILT_IN_PIN's, which writes a starter gate.toml for the
/// files it finds there, and for Rust a `.config/nextest.toml`. Every file is written only where nothing is at its
/// path, a file already there being kept, even one made while set_up runs. Without a pin each run is judged by the
/// release built into the octoflow that started its first quality round (BUILT_IN_PIN, RunState::built_in_gate_pin).
/// Nothing is committed: a run's gate reads the files from the run's base commit, so they count once committed. cwd
/// may start with ~, host's home.
///
/// The release is fetched into the host's gate cache and checked against its sha256 as a run's job does (the module's
/// comment). Two commands on host, so two round trips over SSH, and a third, a curl of the release's
/// `.sha256` asset, for a pin other than the built-in release, whose sha256 this engine knows, unless a ci/gate.pin is
/// there already.
///
/// Errors, with nothing written: pin is no version a pin can name, or one before FIRST_WITH_INIT (both before host is
/// asked anything); cwd is no directory on host, or in no git checkout; a ci/gate.pin there has no `<version> <sha256>`
/// line, or names a release before FIRST_WITH_INIT; the `.sha256` asset cannot be fetched or holds no sha256; host is
/// not the machine the release's gate is built for; the release cannot be downloaded, unpacked or kept in the cache, or
/// does not match its sha256. Then, the pin being written already: the pin cannot be written, as in a read-only
/// checkout; init exits other than 0 (it wrote gate.toml) or 1 (one was there), or prints a line other than `written
/// <path>` or `kept <path>`, said with what it said on standard error.
pub fn set_up(host: &dyn Host, cwd: &str, pin: Option<&str>) -> Result<SetUpReport, OrchestratorError> {
    if let Some(version) = pin {
        if !is_version(version) {
            return Err(OrchestratorError(format!("'{version}' is not an octoflow-gate version")));
        }
        refuse_before_init(version, "--pin-gate")?;
    }
    let (word, arg) = shell_path(cwd);
    let look = format!("cd -- {word} && {TOP_AND_PIN}");
    let looked = set_up_step(host, &["sh", "-c", &look, "_", arg, PIN_PATH], &format!("looking at {cwd}"))?;
    let unread = || OrchestratorError(format!("looking at {cwd}: the look printed {looked:?}"));
    let (top, there) = looked.split_once('\0').ok_or_else(unread)?;
    let there = match there {
        "" => None,
        _ => Some(there.strip_prefix("pin\0").ok_or_else(unread)?),
    };
    // The release init comes from is the one that will judge the project, so it writes only keys that release reads.
    let (release, sha256, pin_to_write) = match (there, pin) {
        (Some(text), _) => {
            let (version, sha256) =
                parse_pin(text).map_err(|why| OrchestratorError(format!("{top}/{PIN_PATH}: {why}")))?;
            refuse_before_init(&version, PIN_PATH).map_err(|e| {
                OrchestratorError(format!(
                    "{e}, by editing {PIN_PATH}, or delete it to follow the built-in release; set_up keeps a pin that \
                     is there, whatever --pin-gate asks"
                ))
            })?;
            (version, sha256, None)
        }
        (None, Some(version)) => {
            let sha256 = release_sha256(host, version)?;
            let text = pin_text(version, &sha256);
            (version.to_string(), sha256, Some(text))
        }
        (None, None) => {
            let (version, sha256) = parse_pin(BUILT_IN_PIN)?;
            (version, sha256, None)
        }
    };
    let url = RELEASE_URL.replace("{v}", &release);
    let script = [FETCH, RUN_INIT].concat();
    let mut argv = vec!["sh", "-c", &script, "_", top, &release, &sha256, &url];
    if let Some(text) = &pin_to_write {
        argv.extend([PIN_PATH, text.as_str()]);
    }
    let done = host.run(&argv, None, NETWORK_TIMEOUT)?;
    let failed =
        |what: String| OrchestratorError(format!("setting up the gate in {top} with octoflow-gate {release}: {what}"));
    let ran = done.stdout.split_once('\0').and_then(|(out, notes)| Some((out.rsplit_once("ran ")?, notes)));
    let Some(((printed, init_exit), notes)) = ran else {
        return Err(failed(done.stderr.trim().to_string()));
    };
    let init_said = |what: String| failed(format!("its gate init {what}: {}", notes.trim()));
    if !["0", "1"].contains(&init_exit) {
        return Err(init_said(format!("exited {init_exit}")));
    }
    let mut files = Vec::new();
    if pin.is_some() && pin_to_write.is_none() {
        files.push(SetUpFile { path: PIN_PATH.to_string(), written: false });
    }
    for line in printed.lines() {
        let file = match line.split_once(' ') {
            Some(("written", path)) if !path.is_empty() => SetUpFile { path: path.to_string(), written: true },
            Some(("kept", path)) if !path.is_empty() => SetUpFile { path: path.to_string(), written: false },
            _ => return Err(init_said(format!("printed {:?}", printed.trim_end()))),
        };
        files.push(file);
    }
    let notes = notes.lines().filter(|line| !line.trim().is_empty()).map(str::to_string).collect();
    Ok(SetUpReport { files, notes })
}

/// The ci/gate.pin set_up writes to hold a project at octoflow-gate version, whose tarball has sha256: a comment on
/// what the pin does and how to stop it, then the `<version> <sha256>` line.
fn pin_text(version: &str, sha256: &str) -> String {
    format!(
        "# Holds this project at octoflow-gate {version}: --quality-gate local judges its runs by that release,\n\
         # whatever octoflow runs them. Delete this file to follow the release built into that octoflow instead.\n\
         # Written by `octoflow doctor --setup-gate --pin-gate {version}`.\n\
         {version} {sha256}\n"
    )
}

/// The sha256 of octoflow-gate version's tarball: BUILT_IN_PIN's for the built-in release, else what the release's
/// `.sha256` asset gives, fetched by curl on host. Errors: the fetch fails, or the asset holds no sha256.
fn release_sha256(host: &dyn Host, version: &str) -> Result<String, OrchestratorError> {
    let (built_in, sha256) = parse_pin(BUILT_IN_PIN)?;
    if version == built_in {
        return Ok(sha256);
    }
    let url = format!("{}.sha256", RELEASE_URL.replace("{v}", version));
    let curl = ["curl", "-fsSL", "--connect-timeout", "30", "--", &url];
    let asset = set_up_step(host, &curl, &format!("fetching {url}"))?;
    let sha256 = asset.split_whitespace().next().unwrap_or("");
    match is_sha256(sha256) {
        true => Ok(sha256.to_string()),
        false => Err(OrchestratorError(format!("{url} holds no sha256: {asset:?}"))),
    }
}

/// Which octoflow-gate release judges the runs of a project, as project_release finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectRelease {
    /// It has no ci/gate.pin, so each run is judged by the release built into the octoflow that started its first
    /// quality round (BUILT_IN_PIN, RunState::built_in_gate_pin).
    BuiltIn,
    /// Its ci/gate.pin names this version, ordered against the built-in release's as release_order orders them.
    Pinned(String, Option<std::cmp::Ordering>),
    /// Its ci/gate.pin fails every run (start), and this says why: it has no `<version> <sha256>` line, or names a
    /// release before FIRST_WITH_GATE.
    Refused(String),
}

/// The octoflow-gate release that judges a run of the project whose checkout's top level is top on host, as its
/// ci/gate.pin there reads now; a run reads it from its base commit, so an edit counts once committed. Errors: the
/// pin cannot be read.
pub fn project_release(host: &dyn Host, top: &str) -> Result<ProjectRelease, OrchestratorError> {
    let Some(pin) = host.read(&format!("{top}/{PIN_PATH}"))? else {
        return Ok(ProjectRelease::BuiltIn);
    };
    let version = match parse_pin(&pin) {
        Ok((version, _)) => version,
        Err(why) => return Ok(ProjectRelease::Refused(format!("{PIN_PATH}: {why}"))),
    };
    if let Err(why) = refuse_before_gate(&version, PIN_PATH) {
        return Ok(ProjectRelease::Refused(why.0));
    }
    let (built_in, _) = parse_pin(BUILT_IN_PIN)?;
    let order = release_order(&version, &built_in);
    Ok(ProjectRelease::Pinned(version, order))
}

/// How release version a stands against b, by their dot-separated numbers; None when either holds a part that is no
/// number, as a pre-release's `-rc1` does.
fn release_order(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let numbers = |v: &str| v.split('.').map(|part| part.parse::<u64>().ok()).collect::<Option<Vec<u64>>>();
    Some(numbers(a)?.cmp(&numbers(b)?))
}

/// The standard output of argv on host, a step of set_up. Errors: it exits non-zero, said as doing, then its standard
/// error.
fn set_up_step(host: &dyn Host, argv: &[&str], doing: &str) -> Result<String, OrchestratorError> {
    let done = host.run(argv, None, DEFAULT_TIMEOUT)?;
    match done.status {
        0 => Ok(done.stdout),
        _ => Err(OrchestratorError(format!("{doing}: {}", done.stderr.trim()))),
    }
}

/// The rest of set_up's look, run where cwd is, given the pin's path from the top level as $2: prints the checkout's
/// top level and a NUL, then, when something is at the pin's path, `pin`, a NUL and the pin's text.
pub(crate) const TOP_AND_PIN: &str = r#"top=$(git rev-parse --show-toplevel) || exit 1
printf '%s\0' "$top"
p=$top/$2
if [ -e "$p" ] || [ -L "$p" ]; then printf 'pin\0'; cat -- "$p" || exit 1; fi"#;

/// set_up's work on host, run by sh after FETCH with the checkout's top level and the release's version, sha256 and
/// URL as $1..$4, and, when a pin is to be written, its path from the top level and its text as $5 and $6. It unpacks
/// the release into a directory of its own, removed after; writes the pin where nothing is at its path, printing
/// `written <path>`, or `kept <path>` for what is there; runs the release's `gate init` at the top level, which prints
/// such a line for each file it looks after; and last prints `ran <init's exit status>`, a NUL and what init said on
/// standard error, which so stays apart from what the other steps, or an SSH connection, say there. A step before init
/// that fails says why on standard error and exits 1, without printing a NUL.
///
/// The pin's path is claimed by a create that fails on anything there (sh's noclobber) and then filled, so it never
/// replaces a file made meanwhile; a reader may meet the pin empty for that moment.
pub(crate) const RUN_INIT: &str = r#"top=$1 v=$2 sum=$3 url=$4
fail() { echo "$1" >&2; exit 1; }
d=$(mktemp -d) || fail "cannot make a directory to unpack the release in"
trap 'rm -rf -- "$d"' EXIT
fetch_release "$d" "$v" "$sum" "$url"
cd -- "$top" || fail "cannot enter $top"
if [ $# -ge 6 ]; then
    mkdir -p -- "$(dirname -- "$5")" || fail "cannot make the directory of $top/$5"
    if (set -C; : > "$5") 2>/dev/null; then
        printf '%s' "$6" > "$5" || { rm -f -- "$5"; fail "cannot write $top/$5"; }
        echo "written $5"
    elif [ -e "$5" ] || [ -L "$5" ]; then echo "kept $5"
    else fail "cannot write $top/$5"
    fi
fi
# init's standard error goes into said; its standard output goes on to the script's, by descriptor 3.
{ said=$("$d/release/gate" init 2>&1 >&3 3>&-); ran=$?; } 3>&1
printf 'ran %s\0%s' "$ran" "$said""#;

/// The release version and sha256 a pin names, read as ci/fetch-gate.sh reads one: the first line not starting with
/// #, `<version> <sha256>`, the version only letters, digits and `.+-`, as it goes into a URL, and the sha256 64
/// lowercase hex digits. Unlike ci/fetch-gate.sh, a copy of octoflow-gate's, it also asks the version to start with a
/// digit (is_version): RELEASE_URL adds the tag's v itself. Errors: no such line.
pub fn parse_pin(pin: &str) -> Result<(String, String), OrchestratorError> {
    let line = pin.lines().find(|l| !l.starts_with('#')).unwrap_or("");
    let (version, sha256) = line.split_once(' ').unwrap_or((line, ""));
    if !is_version(version) || !is_sha256(sha256) {
        return Err(OrchestratorError(format!("its first line '{line}' is not '<version> <sha256>'")));
    }
    Ok((version.to_string(), sha256.to_string()))
}

/// The first line of pin that is not a comment, without its line break: the line parse_pin reads, "" when pin has
/// none. A const fn so that BUILT_IN_PIN can be a const.
const fn pin_line(pin: &str) -> &str {
    let mut rest = pin.as_bytes();
    while let [first, ..] = rest {
        let mut end = 0;
        while end < rest.len() && rest[end] != b'\n' {
            end += 1;
        }
        let (line, after) = rest.split_at(end);
        if *first != b'#' {
            // A line of a str split at a '\n', an ASCII byte, is UTF-8 itself.
            return match std::str::from_utf8(line) {
                Ok(line) => line,
                Err(_) => "",
            };
        }
        rest = match after {
            [_, after @ ..] => after,
            [] => after,
        };
    }
    ""
}

/// Whether version is one a pin can name: a digit, then only letters, digits and `.+-`, as it goes into a URL. Not
/// the release's tag, `v<version>`, which RELEASE_URL makes of it.
fn is_version(version: &str) -> bool {
    version.starts_with(|c: char| c.is_ascii_digit())
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || b".+-".contains(&b))
}

/// Whether sha256 is one as a pin names it: 64 lowercase hex digits.
fn is_sha256(sha256: &str) -> bool {
    sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Refuse release, a version as a pin names it, when it is before FIRST_WITH_GATE, naming what gave it, as `whose`.
fn refuse_before_gate(release: &str, whose: &str) -> Result<(), OrchestratorError> {
    refuse_before(release, FIRST_WITH_GATE, |first| {
        format!("{whose}: octoflow-gate {release} ships no gate, which the local gate runs from {first} on")
    })
}

/// Refuse release, a version as a pin names it, when it is before FIRST_WITH_INIT, naming what gave it, as `whose`.
fn refuse_before_init(release: &str, whose: &str) -> Result<(), OrchestratorError> {
    refuse_before(release, FIRST_WITH_INIT, |first| {
        format!("{whose}: octoflow-gate {release} has no `gate init`, which setting up the gate runs: pin {first} or a later release")
    })
}

/// Refuse release, a version as a pin names it, when it is before first, a (major, minor), with the error why gives
/// for that first release's version, `<major>.<minor>.0`.
fn refuse_before(release: &str, first: (u64, u64), why: impl FnOnce(&str) -> String) -> Result<(), OrchestratorError> {
    if is_at_least(release, first) {
        return Ok(());
    }
    let (major, minor) = first;
    Err(OrchestratorError(why(&format!("{major}.{minor}.0"))))
}

/// Whether the release version, as a pin names it, is first, a (major, minor), or later. A version whose major and
/// minor are not numbers is given the benefit of the doubt, for running the release to find out.
fn is_at_least(version: &str, first: (u64, u64)) -> bool {
    let mut parts = version.split('.').map(|part| part.parse::<u64>());
    match (parts.next(), parts.next()) {
        (Some(Ok(major)), Some(Ok(minor))) => (major, minor) >= first,
        _ => true,
    }
}

#[cfg(test)]
pub(crate) mod tests;
