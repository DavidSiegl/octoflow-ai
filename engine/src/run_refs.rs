//! Whether a run's local refs (RunState::refs_prefix) are its alone: the one rule by which close and a run's end tell refs
//! they may delete from ones that another run needs.

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::state::RunState;

/// Why the refs of state's run, of the project at cwd, on host, are to stay, as what follows "kept the refs: ": another
/// run that is not closed has its refs under the same names. None when they are the run's alone, as those of a run
/// with RunState::refs_by_id always are. A run whose state is not there to read, or does not say how its refs are
/// named, counts as one that needs them. The runs to_close, by id, count as closed already. Errors: the shell cannot
/// tell.
pub(crate) fn shared_with(
    host: &dyn Host,
    cwd: &str,
    state: &RunState,
    to_close: &[String],
) -> Result<Option<String>, OrchestratorError> {
    if state.refs_by_id {
        return Ok(None);
    }
    for other in host.other_runs_with_key(cwd, &state.run_id)? {
        let needs = |run: &RunState| !run.is_closed() && !run.refs_by_id;
        if !to_close.contains(&other) && host.run_state(cwd, &other)?.is_none_or(|run| needs(run.shown())) {
            return Ok(Some(format!("run {other}, which is not closed, has the same key")));
        }
    }
    Ok(None)
}
