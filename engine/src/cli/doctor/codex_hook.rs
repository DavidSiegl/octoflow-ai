//! Whether Codex trusts the hook herdr's integration adds to it, as Codex itself says over its app server's protocol
//! (JSON-RPC, one message a line).

use serde_json::{json, Value};

use super::{Probed, Unmet};
use crate::error::OrchestratorError;
use crate::host::{ExecError, Host, DEFAULT_TIMEOUT};
use crate::host_job::in_group;

/// The script herdr's integration has Codex's hook run, by its file name, which tells that hook from the others.
const HERDR_HOOK_SCRIPT: &str = "herdr-agent-state.sh";
/// How long Codex has to answer, in tenths of a second. It answers within one second on an idle machine.
const ANSWER_TENTHS: u32 = 150;
/// The id of the request ASK waits for the answer to; its text is in ASK too.
const HOOKS_REQUEST: &str = "octoflow-hooks";
/// ASK's exit status when Codex runs on without an answer.
const NO_ANSWER_STATUS: i32 = 124;

/// Starts `codex app-server`, gives it the messages on stdin and prints the line that answers HOOKS_REQUEST, waited for
/// $1 tenths of a second or a little longer. Exits NO_ANSWER_STATUS when none came, 1 when Codex ended without one or
/// could not be started, with why at the end of its standard error. No process of Codex's group is left by the time it
/// exits, also when a signal it can trap ends it.
///
/// Codex drops what it has not answered when its stdin closes, so that is a FIFO the shell holds open until the answer
/// is there, and closes to have Codex exit. Codex runs in a process group of its own (in_group), since the one npm
/// installs is a wrapper, which can pass SIGTERM on to the real one but not SIGKILL: what is left of the group a second
/// after the FIFO closes gets SIGTERM, and a second later SIGKILL. The time limit is the script's own because a command
/// that outruns the Host's is not stopped on a machine reached over SSH.
pub(super) const ASK: &str = concat!(
    in_group!(),
    r#"g=
left() { kill -0 -"$g" 2>/dev/null; }
d=$(mktemp -d) || exit 1
trap '[ -z "$g" ] || kill -KILL -"$g" 2>/dev/null; rm -rf -- "$d"' EXIT
trap 'exit 129' HUP; trap 'exit 130' INT; trap 'exit 143' TERM
mkfifo "$d/in" || exit 1
in_group "$d/out" "$d/err" sh -c 'exec codex app-server < "$1"' _ "$d/in" || exit 1
# For reading too, so that this does not wait for a Codex that ended before it opened its end.
exec 3<>"$d/in"
cat >&3
# A last line without its newline is one Codex is still writing, which read fails on.
answered() {
  while IFS= read -r line; do
    case $line in *'"octoflow-hooks"'*) return 0 ;; esac
  done <"$d/out"
  return 1
}
i=0
while :; do
  # Looked at before the answer, so that one given just before Codex ended is still read.
  kill -0 "$g" 2>/dev/null; ended=$?
  if answered; then status=0; break; fi
  if [ "$ended" != 0 ]; then status=1; break; fi
  if [ "$i" -ge "$1" ]; then status=124; break; fi
  sleep 0.1; i=$((i + 1))
done
exec 3>&-
i=0
while left && [ "$i" -lt 20 ]; do
  [ "$i" != 10 ] || kill -TERM -"$g" 2>/dev/null
  sleep 0.1; i=$((i + 1))
done
# With none left, the group's id may be given out again, so the trap is not to signal it.
left || g=
if [ "$status" = 0 ]; then printf '%s\n' "$line"; else tail -n 5 "$d/err" >&2; fi
exit "$status""#
);

/// That Codex on host, where it is installed with herdr's integration, starts without asking about the hook that
/// integration adds, in the directory project (a leading ~ meaning the home directory there), or, without one, where
/// host's commands run. Unmet, with the fix: Codex does not trust the hook, or not as it is now; or its trust cannot
/// be read, because Codex gives no usable answer in time or lists no such hook. No process of Codex's group is left
/// once this returns, with two exceptions. Where host's connection broke off, ASK goes on there and ends Codex by its
/// own time limit. And where octoflow was started ignoring SIGINT, which ASK's shell then cannot trap, and is
/// interrupted meanwhile, ASK is killed before it can end Codex, and a Codex that runs on when its stdin closes stays.
pub(super) fn herdr_hook_trusted(host: &dyn Host, project: Option<&str>) -> Probed {
    trusted_within(host, project, ANSWER_TENTHS)
}

/// herdr_hook_trusted, with Codex given tenths tenths of a second to answer.
fn trusted_within(host: &dyn Host, project: Option<&str>, tenths: u32) -> Probed {
    let statuses = listed_hooks(host, project, tenths).and_then(|listing| herdr_hook_statuses(&listing));
    let statuses = statuses.map_err(|why| {
        let fix = "open `codex` in the project where the agents run and answer what it asks about hooks; if it asks \
                   nothing, update the codex CLI and run `herdr integration install codex`";
        Unmet::with_fix(format!("whether Codex trusts the hook herdr's integration adds could not be read: {why}"), fix)
    })?;
    let asks = |why: &str| {
        let detail = format!(
            "{why}, so Codex asks about it when it starts, and a role's prompt sent meanwhile is lost to the question"
        );
        Err(Unmet::with_fix(detail, "open `codex` in the project where the agents run and trust the hook"))
    };
    if statuses.iter().any(|status| status == "untrusted") {
        return asks("Codex does not trust the hook herdr's integration adds yet");
    }
    if statuses.iter().any(|status| status == "modified") {
        return asks("the hook herdr's integration adds has changed since Codex was told to trust it");
    }
    Ok("Codex trusts the hook herdr's integration adds".to_string())
}

/// The `result` of Codex's answer to `hooks/list` for project, as herdr_hook_trusted takes it; or why there is none.
fn listed_hooks(host: &dyn Host, project: Option<&str>, tenths: u32) -> Result<Value, String> {
    // Without a directory Codex lists the hooks of the one it runs in.
    let cwds: Vec<String> = project.map(|p| host.resolve_dir(p)).transpose().map_err(|e| e.0)?.into_iter().collect();
    let client = json!({"name": "octoflow", "version": env!("CARGO_PKG_VERSION")});
    let messages = [
        json!({"id": "octoflow-initialize", "method": "initialize", "params": {"clientInfo": client}}),
        json!({"method": "initialized"}),
        json!({"id": HOOKS_REQUEST, "method": "hooks/list", "params": {"cwds": cwds}}),
    ];
    let input: String = messages.iter().map(|message| format!("{message}\n")).collect();
    let no_answer = || "`codex app-server` did not answer `hooks/list` in time".to_string();
    let argv = ["sh", "-c", ASK, "_", &tenths.to_string()];
    let exec = host.exec(&argv, Some(input.as_bytes()), DEFAULT_TIMEOUT).map_err(|e| match e {
        ExecError::TimedOut(_) => no_answer(),
        e => OrchestratorError::from(e).0,
    })?;
    match exec.status {
        0 => {}
        NO_ANSWER_STATUS => return Err(no_answer()),
        _ => {
            let stderr = String::from_utf8_lossy(&exec.stderr);
            let said = stderr.lines().map(str::trim).rfind(|l| !l.is_empty()).map(|l| format!(": {l}"));
            return Err(format!("`codex app-server` gave no answer{}", said.unwrap_or_default()));
        }
    }
    let answer: Value = serde_json::from_slice(&exec.stdout)
        .map_err(|e| format!("`codex app-server` answers `hooks/list` with no JSON: {e}"))?;
    match (answer.get("result"), answer.pointer("/error/message").and_then(Value::as_str)) {
        (Some(result), _) => Ok(result.clone()),
        // Codex's message for a method it does not know goes on to name every one it does.
        (None, Some(why)) => {
            Err(format!("Codex refuses `hooks/list`: {}", why.split(", expected one of").next().unwrap_or(why)))
        }
        (None, None) => Err("`codex app-server` answers `hooks/list` with neither a result nor an error".to_string()),
    }
}

/// The `trustStatus` of each hook in listing, the `result` of `hooks/list`, that runs herdr's script: at least one,
/// each `managed`, `trusted`, `untrusted` or `modified`. Errors: listing has no such hook, or gives one another status,
/// or none.
fn herdr_hook_statuses(listing: &Value) -> Result<Vec<String>, String> {
    let directories = listing.get("data").and_then(Value::as_array).into_iter().flatten();
    let hooks = directories.filter_map(|directory| directory.get("hooks").and_then(Value::as_array)).flatten();
    let runs_herdrs =
        |hook: &&Value| hook.get("command").and_then(Value::as_str).is_some_and(|c| c.contains(HERDR_HOOK_SCRIPT));
    let statuses: Vec<String> = hooks
        .filter(runs_herdrs)
        .map(|hook| match hook.get("trustStatus").and_then(Value::as_str) {
            Some(status @ ("managed" | "trusted" | "untrusted" | "modified")) => Ok(status.to_string()),
            Some(status) => Err(format!("Codex gives it the trust status `{status}`, which octoflow does not know")),
            None => Err("Codex gives it no trust status".to_string()),
        })
        .collect::<Result<_, _>>()?;
    if statuses.is_empty() {
        return Err("Codex lists no such hook".to_string());
    }
    Ok(statuses)
}

#[cfg(test)]
mod tests;
