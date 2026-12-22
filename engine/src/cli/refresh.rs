//! `refresh`: what became of the pull request a finished run opened over conflicts with its base, and the clean-up
//! once it merges cleanly, is merged or is closed. drain refreshes the runs of its specs so too (crate::cli::drain).

use super::{record_in_state, refuse_app_run, Connected};
use crate::constants::EXIT_WAITING;
use crate::error::OrchestratorError;
use crate::pull_request::without_conflict_warning;
use crate::state::{find_run, RunState, SavedRun};

/// What gh says now of the pull request a run opened over conflicts with its base (has_conflict), and so what
/// refresh_conflict does about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictCheck {
    /// The run's id, as its state saves it.
    pub run_id: String,
    /// The pull request's URL.
    pub url: String,
    /// OPEN, CLOSED or MERGED.
    pub pr_state: String,
    /// MERGEABLE, CONFLICTING, or UNKNOWN while GitHub has not computed it; it decides nothing for a pull request
    /// that is not OPEN.
    pub mergeable: String,
    /// The pull request's body with the run's conflict warning removed; None when it is not OPEN and MERGEABLE, has
    /// no such warning left to remove, or the run's state records no base branch to find the warning by.
    pub body: Option<String>,
    /// Whether clearing the conflict takes the pull request out of draft: it is OPEN, MERGEABLE and a draft, and the
    /// run succeeded (RunState::succeeded).
    pub ready: bool,
    /// Why nothing was done though the conflict cleared: body, about to be posted, holds a secret or could not be
    /// scanned for one (refuse_secret_in_body). None in a dry run, which scans nothing.
    pub refused: Option<String>,
}

impl ConflictCheck {
    /// Whether the run's conflicts are forgotten: its pull request merges cleanly, or is merged or closed, and its
    /// description was not refused.
    pub fn clears(&self) -> bool {
        self.refused.is_none() && (self.pr_state != "OPEN" || self.mergeable == "MERGEABLE")
    }

    /// What refresh prints for the run.
    pub fn line(&self) -> String {
        let (run_id, url) = (&self.run_id, &self.url);
        if let Some(why) = &self.refused {
            return format!("{run_id}: {why}");
        }
        if self.pr_state != "OPEN" {
            return format!("{run_id}: {}, conflict forgotten", self.pr_state.to_lowercase());
        }
        match self.mergeable.as_str() {
            "MERGEABLE" => {
                let ready = if self.ready { ", ready for review" } else { "" };
                format!("{run_id}: conflict cleared{ready}  {url}")
            }
            "CONFLICTING" => format!("{run_id}: still conflicts  {url}"),
            _ => format!("{run_id}: mergeability not known yet, try again  {url}"),
        }
    }
}

/// Whether the run of state s is done, with a pull request it opened over conflicts it still records.
pub fn has_conflict(s: &RunState) -> bool {
    s.done() && s.pr_url.as_deref().is_some_and(|url| !url.is_empty()) && !s.conflicts.is_empty()
}

/// Ask gh about the pull request of the run whose state is state, which has_conflict, and, unless dry_run, act on what
/// it says: for one that merges cleanly now, remove the conflict warning from its body, every other edit to the body
/// kept, take it out of draft if the run succeeded, and record no conflicts in the run's state; for one merged or
/// closed, only record no conflicts. In every case that clears (a clean open one, a merged one, a closed one),
/// for_later_drain also records the pull request as conflict_cleared (RunState::conflict_cleared). One that still
/// conflicts, or whose mergeability GitHub has not computed yet, is left as it is. Returns what gh said, and so what
/// was done. The body is scanned for secrets, with the rules of the run's base, before it is posted again; one that
/// holds a secret, or cannot be scanned, leaves the pull request and the run's state as they are
/// (ConflictCheck::refused), which is no error, so that one run's description stops no other run's refresh.
///
/// for_later_drain is true for refresh run by hand, whose clearing a later drain is to take up, and false for drain's
/// own refresh, which takes it up in the same pass. cwd is the project, where gh runs and the run's state is, on
/// world's host. Errors, naming the run: gh fails, or its state.json changed since state was read (record_in_state).
pub fn refresh_conflict(
    world: &Connected,
    cwd: &str,
    state: &RunState,
    dry_run: bool,
    for_later_drain: bool,
) -> Result<ConflictCheck, OrchestratorError> {
    let run_id = &state.run_id;
    let refreshed = || -> Result<ConflictCheck, OrchestratorError> {
        let host = world.with.host;
        let url = state.pr_url.clone().unwrap_or_default();
        let pr = host.pull_request_merge(cwd, &url)?;
        let clean = pr.state == "OPEN" && pr.mergeable == "MERGEABLE";
        // The warning names the base branch, so a state.json without one, hand-edited (RunState::conflicts), leaves
        // the body as it is: the warning cannot be told apart from the human's own text.
        let base = state.base_branch.as_deref().filter(|_| clean);
        let body = base.map(|base| without_conflict_warning(&pr.body, base, &state.conflicts));
        let succeeded = state.succeeded();
        let mut check = ConflictCheck {
            run_id: run_id.clone(),
            url: url.clone(),
            body: body.filter(|b| *b != pr.body),
            ready: clean && pr.is_draft && succeeded,
            pr_state: pr.state,
            mergeable: pr.mergeable,
            refused: None,
        };
        if dry_run || !check.clears() {
            return Ok(check);
        }
        if let Some(body) = &check.body {
            if let Err(why) = refuse_secret_in_body(world, cwd, state, &url, body) {
                check.refused = Some(why.0);
                return Ok(check);
            }
            host.edit_pr_body(cwd, &url, body)?;
        }
        if check.ready {
            host.mark_pr_ready(cwd, &url)?;
        }
        let cleared = for_later_drain.then(|| url.clone());
        let record = |s: &mut RunState| {
            s.conflicts.clear();
            if let Some(url) = cleared {
                s.conflict_cleared = Some(url);
            }
        };
        record_in_state(host, cwd, state, record, "its pull request was refreshed")?;
        Ok(check)
    };
    refreshed().map_err(|e| OrchestratorError(format!("run {run_id}: {e}")))
}

/// Ok when gitleaks, with the rules of the base of state's run (Host::refuse_secret_in_text), finds no secret in body,
/// the description about to be posted to the pull request at url. Errors, saying that the description was not edited:
/// the run records no base; the scan cannot run; or it finds a secret, which GitHub shows already.
fn refuse_secret_in_body(
    world: &Connected,
    cwd: &str,
    state: &RunState,
    url: &str,
    body: &str,
) -> Result<(), OrchestratorError> {
    let remedy = "GitHub shows it already: revoke the secret, take it out of the description there, and refresh again.";
    let scanned = match &state.base {
        None => {
            Err(OrchestratorError("the run records no base, whose rules it is scanned for secrets with".to_string()))
        }
        Some(base) => {
            let leaks_path = state.leaks_path("refresh");
            world.with.host.refuse_secret_in_text(cwd, body, base, &leaks_path, "the description", remedy)
        }
    };
    scanned.map_err(|e| OrchestratorError(format!("the description of {url} was not edited: {e}")))
}

/// Refresh the run run_ref names (find_run), or without one every run in cwd that has_conflict, in run id order,
/// printing a line each (ConflictCheck::line); there, a run that has_conflict as far as its state reads, but whose
/// state cannot be read, gets a line saying why it is skipped (SavedRun::problem). Returns the exit status: 0 when
/// each conflict was forgotten, or there was none to refresh, and EXIT_WAITING when any pull request still
/// conflicts, is not known to merge yet or has a description refused (ConflictCheck::refused), a skipped run's among
/// them. A desktop app's run is skipped with a line saying so unless world has --acp (refuse_app_run), and does not
/// make the status EXIT_WAITING. Errors: run_ref names no run, one whose state cannot be read, one that is not done,
/// or one refuse_app_run refuses; and as refresh_conflict.
pub fn refresh_command(world: &Connected, cwd: &str, run_ref: Option<&str>) -> Result<i32, OrchestratorError> {
    let all = world.with.host.run_states(cwd)?;
    let runs: Vec<&SavedRun> = match run_ref {
        Some(run_ref) => {
            let run = find_run(&all, run_ref, cwd)?;
            let state = run.state()?;
            refuse_app_run(state, "refresh", world.acp)?;
            if !state.done() {
                return Err(OrchestratorError(format!(
                    "run {} is not done; refresh only looks at a finished run's pull request",
                    state.run_id
                )));
            }
            if !has_conflict(state) {
                world.say(&format!("{}: no conflict to clear", state.run_id));
                return Ok(0);
            }
            vec![run]
        }
        None => {
            let mut runs: Vec<&SavedRun> = all.iter().filter(|run| has_conflict(run.shown())).collect();
            runs.sort_by(|a, b| a.shown().run_id.cmp(&b.shown().run_id));
            runs
        }
    };
    let mut waiting = false;
    for run in runs {
        let state = match run.state() {
            Ok(state) => state,
            Err(e) => {
                world.say(&format!("{}: skipped: {e}", run.shown().run_id));
                // Its conflict is not cleared, and nothing tells when it will be.
                waiting = true;
                continue;
            }
        };
        // The app's runs are not the CLI's to refresh, and say nothing of when the CLI's conflicts clear.
        if let Err(e) = refuse_app_run(state, "refresh", world.acp) {
            world.say(&format!("{}: skipped: {e}", state.run_id));
            continue;
        }
        let check = refresh_conflict(world, cwd, state, false, true)?;
        world.say(&check.line());
        waiting = waiting || !check.clears();
    }
    Ok(if waiting { EXIT_WAITING } else { 0 })
}

#[cfg(test)]
mod tests;
