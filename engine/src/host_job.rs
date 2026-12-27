//! Jobs: commands that may take many minutes, run on a run's host detached from the engine, so that the engine keeps
//! its heartbeat meanwhile and a job outlives an SSH connection that drops. The local gate (crate::local_gate), the
//! copy of the files a worktree is given and its setup command (crate::workflow) run as jobs.
//!
//! A job is known by its directory (next_dir), which outlasts the engine that started it: from there a later engine
//! stops what one that died left running (stop_left). The directory holds job.log, what the job printed; `exit`, how
//! it ended; while it runs, `group`, its process group; and `called-off` when its start failed (HostJob::start).

use crate::error::OrchestratorError;
use crate::host::{last_lines, Host, DEFAULT_TIMEOUT};
use crate::interrupt::Interrupt;

/// The sh function `in_group OUT ERR COMMAND..`, a literal for a script to start with. It starts COMMAND in the
/// background, in a process group of its own, with SIGINT and SIGQUIT at their defaults where env can restore them, no
/// input, and its output and errors appended to the files OUT and ERR. It leaves COMMAND's pid, which is the group's id,
/// in $g, and returns once that group exists, COMMAND has ended, or after 5 s. When COMMAND then runs in another group,
/// where nothing could stop its children, it kills COMMAND, says why on stderr and returns 1.
///
/// sh without job control leaves a background command in sh's own process group, so setsid(1), not leading a group,
/// makes the session without forking and stays the pid `$!` names. sh also starts that command ignoring SIGINT and
/// SIGQUIT (POSIX, "Asynchronous Lists"), which it cannot undo itself; GNU env restores them, so that STOP's SIGINT
/// reaches the job, which may stop processes of other groups only when it gets one. macOS has neither setsid nor such
/// an env, but its sh, bash, takes job control without a terminal, which gives the command both; dash does not. `$!`
/// is known as soon as sh forks, before setsid has run: a STOP or a look that came first would find no group. A command
/// may also end between the last two looks, which then find it but no group: with nothing left to kill, it started.
macro_rules! in_group {
    () => {
        r#"in_group() {
    out=$1 err=$2; shift 2
    if env --default-signal=INT,QUIT true 2>/dev/null; then set -- env --default-signal=INT,QUIT "$@"; fi
    if command -v setsid >/dev/null; then set -- setsid "$@"; else set -m; fi
    "$@" < /dev/null >> "$out" 2>> "$err" &
    g=$!
    i=0
    while [ "$i" -lt 500 ] && kill -0 "$g" 2>/dev/null && ! kill -0 -"$g" 2>/dev/null; do sleep 0.01; i=$((i + 1)); done
    if kill -0 "$g" 2>/dev/null && ! kill -0 -"$g" 2>/dev/null && kill -KILL "$g" 2>/dev/null; then
        # Reaped first, as bash says "Killed" of it when it is, and the reason is to be the last line.
        wait "$g" 2>/dev/null
        echo "cannot start a command in a process group of its own, which takes setsid or a sh with job control" >&2
        return 1
    fi
}
"#
    };
}
pub(crate) use in_group;

/// Starts the command $2.. detached, as in_group does, its output and errors appended to the file $1, and prints its
/// pid, which is its group's id. Fails when it cannot have a group of its own.
const LAUNCH: &str = concat!(
    in_group!(),
    r#"log=$1; shift
in_group "$log" "$log" "$@" || exit 1
echo "$g""#
);

/// What a job's script runs after, given the job's directory as $1 and the script's own arguments after it: it leaves
/// the script those as $1.., the directory as $job, and `ended WORD`, by which the script says how it ended
/// (HostJob::ended). The file is renamed into place, so a reader never finds half of it, as is `group`.
///
/// The job puts its process group, whose leader it is, on record itself, before the script runs, so that no script ever
/// runs unrecorded, whatever becomes of the engine or of the launch meanwhile. Only then does it look whether its start
/// was called off, as HostJob::call_off first calls it off and then looks for the group: whichever comes first, one of
/// the two sees the other.
const PRELUDE: &str = r#"job=$1; shift
ended() { printf '%s\n' "$1" > "$job/exit.tmp" && mv -f -- "$job/exit.tmp" "$job/exit"; }
printf '%s\n' "$$" > "$job/group.tmp" && mv -f -- "$job/group.tmp" "$job/group" || exit 1
if [ -e "$job/called-off" ]; then rm -f -- "$job/group"; exit 1; fi
"#;

/// Makes the directory $1 if need be, and in it job-<k>, with k one more than the last one's, and prints k. mkdir
/// makes each name once, so two starts never share one, even at once.
const NEXT_DIR: &str = r#"mkdir -p -- "$1" || exit 1
k=1
while ! mkdir -- "$1/job-$k" 2>/dev/null; do
    [ -d "$1/job-$k" ] || { echo "cannot make $1/job-$k" >&2; exit 1; }
    k=$((k + 1))
done
echo "$k""#;

/// Stops the process group $1, the job named $2 (job_name), as a Ctrl-C would, SIGINT first so that a job which runs
/// commands in groups of their own can stop them, then SIGKILL to what is left after 5 s. $3 is how the caller knows
/// the group (Known): a leader whose command line holds neither $2 nor the job's earlier name (below) as an argument
/// is never the job's, and a group whose leader has died is stopped only when it is `tracked`. A leader that died but
/// was never reaped, as under a PID 1 that does not reap orphans (docker run without --init), is still listed, in
/// state Z and named `[sh] <defunct>`, so it counts as died. A group is named `-"$g"` after the signal, without `--`,
/// which dash's kill refuses.
///
/// Engines before host_job started the gate's jobs as octoflow-gate-job-<hex>, so a leader of that name is the job
/// too, for a run resumed after an upgrade. Fails for a group that still runs and is not `tracked` where ps knows none
/// of these options, as BusyBox's: it cannot tell the job from whatever has its id since.
const STOP: &str = r#"g=$1 name=$2 known=$3
kill -0 -"$g" 2>/dev/null || exit 0
leader=$(ps -ww -o stat=,args= -p "$g" 2>/dev/null)
case $leader in
'' | Z*)
    if [ "$known" != tracked ]; then
        ps -ww -o stat=,args= -p "$$" >/dev/null 2>&1 && exit 0
        echo "cannot tell whether process group $g is a job an earlier engine left running, which takes a ps with" \
            "-ww, -o and -p" >&2
        exit 1
    fi
    ;;
*) case " $leader " in *" $name "* | *" octoflow-gate-${name#octoflow-} "*) ;; *) exit 0 ;; esac ;;
esac
kill -INT -"$g" 2>/dev/null || exit 0
for _ in 1 2 3 4 5; do kill -0 -"$g" 2>/dev/null || exit 0; sleep 1; done
kill -KILL -"$g" 2>/dev/null; exit 0"#;

/// A job this engine started on a host. Every call takes that host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostJob {
    /// The job's directory (next_dir).
    dir: String,
    /// The id of the job's process group, which is also its pid.
    group: String,
}

/// Why a job could not be started (HostJob::start). As an OrchestratorError it says all of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartError {
    /// Nothing of the job runs, nor will.
    NotRunning(OrchestratorError),
    /// The start failed as error says, and the job may run on nevertheless.
    MayRunOn {
        error: OrchestratorError,
        /// Which job may run on and why it could not be stopped, a sentence for the human.
        unstopped: String,
    },
}

impl From<OrchestratorError> for StartError {
    fn from(e: OrchestratorError) -> StartError {
        StartError::NotRunning(e)
    }
}

impl From<StartError> for OrchestratorError {
    fn from(e: StartError) -> OrchestratorError {
        match e {
            StartError::NotRunning(e) => e,
            StartError::MayRunOn { error, unstopped } => OrchestratorError(format!("{error}\n{unstopped}")),
        }
    }
}

/// How a stop knows the process group it is given to be the job's (STOP).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Known {
    /// The engine started the job and has asked after it since, or is starting it, so the group is the job's even once
    /// its leader has died: no pid is given out again while a group of that id lasts.
    Tracked,
    /// A job directory an earlier engine left names it, as after a crash or a takeover: only a leader that is still
    /// the job shows that the system has not given its pid to another session since.
    Left,
}

/// Make the next job's directory in jobs_dir, itself made if missing, and return its path, jobs_dir/job-<k> with k
/// counting from 1: a directory no other start has, so that what one engine does to its job's files, as one since
/// taken over still may, never touches another's. Errors: it cannot be made.
pub fn next_dir(host: &dyn Host, jobs_dir: &str) -> Result<String, OrchestratorError> {
    let made = host.check(&["sh", "-c", NEXT_DIR, "_", jobs_dir], None, DEFAULT_TIMEOUT)?;
    let k: u32 = made
        .trim()
        .parse()
        .map_err(|_| OrchestratorError(format!("making a job directory in {jobs_dir} printed {made:?}")))?;
    Ok(format!("{jobs_dir}/job-{k}"))
}

/// Stop each job an earlier engine left running in jobs_dir, as after a crash, a takeover or a kill, and return every
/// job directory there, in order, for the caller to remove what else its jobs left in them; the logs and exits stay. A
/// jobs_dir that does not exist holds none. Errors: a command fails, as where the host's ps cannot say whether a group
/// that runs is the job's, the error then naming the file to delete once the job is known to be gone; the jobs before
/// the failing one are stopped.
pub fn stop_left(host: &dyn Host, jobs_dir: &str) -> Result<Vec<String>, OrchestratorError> {
    let mut dirs = vec![];
    // NEXT_DIR makes job-<k> only once job-1 to job-<k-1> exist, so the first gap ends them.
    for k in 1.. {
        let dir = format!("{jobs_dir}/job-{k}");
        if !host.exists(&dir)? {
            break;
        }
        if let Some(group) = host.read(&group_path(&dir))? {
            let job = HostJob { dir: dir.clone(), group: group.trim().to_string() };
            if host.read(&job.exit_path())?.is_none() {
                job.signal(host, Known::Left).map_err(|e| {
                    let record = group_path(&dir);
                    OrchestratorError(format!("{e}\nOnce no process of that job runs any more, delete {record}"))
                })?;
            }
            job.forget_group(host)?;
        }
        dirs.push(dir);
    }
    Ok(dirs)
}

impl HostJob {
    /// Start script, run by sh with args as its $1.., as the job of dir, a directory next_dir made: with no input, and
    /// as the user running the engine, with no sandbox. The script is to end by `ended WORD`, WORD saying how it ended
    /// (HostJob::ended), and finds dir in $job. interrupt is the one that stops host's commands.
    ///
    /// Errors, no process of the job left running, nor started later: the job cannot be started, or not in a process
    /// group of its own; interrupt is pending, or raised during the call. StartError::MayRunOn where the job could not
    /// be stopped either, as when the host cannot be reached any more; stop_left then finds the job if it runs.
    pub fn start(
        host: &dyn Host,
        interrupt: &Interrupt,
        dir: &str,
        script: &str,
        args: &[&str],
    ) -> Result<HostJob, StartError> {
        let (log, script, name) = (log_path(dir), [PRELUDE, script].concat(), job_name(dir));
        let mut argv = vec!["sh", "-c", LAUNCH, "_", &log, "sh", "-c", &script, &name, dir];
        argv.extend(args);
        match host.check(&argv, None, DEFAULT_TIMEOUT) {
            Ok(group) => Ok(HostJob { dir: dir.to_string(), group: group.trim().to_string() }),
            // The launch may have started the job before it failed, or still do so, as over an SSH connection that
            // was cut. Run as a finally block, so that the Ctrl-C that stopped the launch lets the stop start.
            Err(e) => Err(match interrupt.finally(|| HostJob::call_off(host, dir)) {
                Ok(()) => StartError::NotRunning(e),
                Err(why) => StartError::MayRunOn {
                    error: e,
                    unstopped: format!("The job of {dir} may run on, as it could not be stopped: {why}"),
                },
            }),
        }
    }

    /// Keep the job of dir, whose start failed, from running its script, or stop it if it does. Errors: a command
    /// fails; the job may then run, on record.
    fn call_off(host: &dyn Host, dir: &str) -> Result<(), OrchestratorError> {
        host.write(&format!("{dir}/called-off"), "", false)?;
        match host.read(&group_path(dir))? {
            Some(group) => HostJob { dir: dir.to_string(), group: group.trim().to_string() }.stop(host),
            None => Ok(()),
        }
    }

    /// The word the script ended by, "" for a job gone without one, as when it was killed; None while it runs. What the
    /// script left running in the background may still run then, until stop. Errors: the host cannot be asked.
    pub fn ended(&self, host: &dyn Host) -> Result<Option<String>, OrchestratorError> {
        let exit = self.exit_path();
        let word = match host.read(&exit)? {
            Some(word) => word,
            None if self.running(host)? => return Ok(None),
            // The job may have ended between the two reads.
            None => host.read(&exit)?.unwrap_or_default(),
        };
        self.forget_group(host)?;
        Ok(Some(word.trim().to_string()))
    }

    /// Stop the job, if it or a process it left in its group still runs, as a Ctrl-C would, every process of its group
    /// killed within about 5 s. One that left the group, as a daemon does, is not stopped. Errors: a command fails.
    pub fn stop(&self, host: &dyn Host) -> Result<(), OrchestratorError> {
        self.signal(host, Known::Tracked)?;
        self.forget_group(host)
    }

    /// Whether any process of the job's group is left.
    pub(crate) fn running(&self, host: &dyn Host) -> Result<bool, OrchestratorError> {
        let probe = ["sh", "-c", "kill -0 -\"$1\" 2>/dev/null", "_", &self.group];
        Ok(host.run(&probe, None, DEFAULT_TIMEOUT)?.status == 0)
    }

    /// The file on the host the job's standard output and error go to.
    pub fn log_path(&self) -> String {
        log_path(&self.dir)
    }

    /// The end of what the job has printed, as last_lines cuts it, a byte that is not UTF-8 replaced by U+FFFD. Errors:
    /// the log cannot be read.
    pub fn log_end(&self, host: &dyn Host) -> Result<String, OrchestratorError> {
        // Its last bytes alone, since a job may print without end.
        let read = host.exec(&["tail", "-c", "65536", &self.log_path()], None, DEFAULT_TIMEOUT)?;
        if read.status != 0 {
            let why = String::from_utf8_lossy(&read.stderr).trim().to_string();
            return Err(OrchestratorError(format!("reading {}: {why}", self.log_path())));
        }
        Ok(last_lines(&String::from_utf8_lossy(&read.stdout)))
    }

    /// The id of the job's process group.
    pub fn group(&self) -> &str {
        &self.group
    }

    /// Where the script's word is, once it has ended.
    fn exit_path(&self) -> String {
        format!("{}/exit", self.dir)
    }

    /// Run STOP on the job's group, known to be the job's as known says.
    fn signal(&self, host: &dyn Host, known: Known) -> Result<(), OrchestratorError> {
        let known = match known {
            Known::Tracked => "tracked",
            Known::Left => "left",
        };
        let argv = ["sh", "-c", STOP, "_", &self.group, &job_name(&self.dir), known];
        host.check(&argv, None, DEFAULT_TIMEOUT).map(drop)
    }

    /// Remove the record of the group of a job that ended, so that no later engine signals whatever has its id then.
    fn forget_group(&self, host: &dyn Host) -> Result<(), OrchestratorError> {
        host.remove(&group_path(&self.dir))
    }
}

/// Where the job of dir's output goes.
fn log_path(dir: &str) -> String {
    format!("{dir}/job.log")
}

/// Where the process group of the job of dir is recorded while it runs.
fn group_path(dir: &str) -> String {
    format!("{dir}/group")
}

/// The name the job of dir runs under, its $0: dir's bytes in hex, so that ps shows it as it is in any locale, where
/// it shows dir itself with `?` for each byte outside ASCII under LC_ALL=C.
fn job_name(dir: &str) -> String {
    let hex: String = dir.bytes().map(|b| format!("{b:02x}")).collect();
    format!("octoflow-job-{hex}")
}

#[cfg(test)]
pub(crate) mod tests;
