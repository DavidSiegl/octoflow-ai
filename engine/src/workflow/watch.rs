//! The watch of a --watch-pr run (docs/design.md, "Watching the pull request"): after publish, phase watch polls the
//! run's pull request until it is merged and its merge commit's checks pass, and fails the run on what would stop it
//! getting there.

use super::{Outcome, Stopped, Workflow};
use crate::error::OrchestratorError;
use crate::host::{Check, CheckOutcome, GhError, WatchedPr};
use crate::pipeline::WATCH;
use crate::state::WatchStage;

/// Seconds between two looks at the pull request.
pub(super) const POLL_SECONDS: u64 = 60;

/// Seconds after the merge that a merge commit with no check reported on it is waited on: after that it is taken to
/// have none, as in a repository that builds only pull requests.
pub(super) const NO_CHECKS_GRACE_SECONDS: i64 = 600;

/// What one look at the watched pull request says of the run.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// Still on its way: look again.
    Wait(WatchStage),
    /// Merged, and its merge commit's checks passed or none came within NO_CHECKS_GRACE_SECONDS.
    Done,
    /// It will not get there without the human: why, for the run's error.
    Failed(String),
}

impl<'a> Workflow<'a> {
    /// Watch the run's pull request, at pr_url, in phase watch, looking every POLL_SECONDS until judge finds it done
    /// or failed; each stage it passes is saved as RunState::watch and logged, and the heartbeat kept between looks. A
    /// look that gh fails is logged and taken again at the next poll; one that no later look can get past
    /// (GhError::Unusable: gh missing or logged out, a URL gh cannot be asked about) fails the run.
    ///
    /// Errors: the run fails as judge says, or gh cannot be used; Interrupted at a Ctrl-C during a poll; saving fails.
    pub(super) fn watch(&mut self) -> Outcome<()> {
        let url = self.state.pr_url.clone().unwrap_or_default();
        if self.state.phase != WATCH {
            self.state.phase = WATCH.to_string();
            self.save()?;
            self.human.log(&format!("watching {url} until it is merged and its merge commit's checks pass"));
        }
        let base = self.state.base_branch.clone().unwrap_or_else(|| "its base branch".to_string());
        loop {
            match self.host.watched_pr(&self.state.cwd, &url) {
                Ok(pr) => match judge(&pr, &url, &base, self.clocks.wall() as i64) {
                    Judged::Done => {
                        self.state.watch = None;
                        self.human.log(&format!("{url} is merged and its merge commit's checks passed"));
                        return Ok(());
                    }
                    Judged::Failed(why) => return Err(Stopped::Failed(OrchestratorError(why))),
                    Judged::Wait(stage) if self.state.watch != Some(stage) => {
                        self.state.watch = Some(stage);
                        self.save()?;
                        self.human.log(&format!("{url}: {}", stage.words()));
                    }
                    Judged::Wait(_) => {}
                },
                Err(GhError::Unusable(e)) => {
                    return Err(Stopped::Failed(OrchestratorError(format!("cannot watch {url}: {e}"))));
                }
                Err(GhError::Failed(e)) => {
                    self.human.log(&format!("could not read {url}, looking again in {POLL_SECONDS} s: {e}"));
                }
            }
            self.pause(POLL_SECONDS)?;
            self.heartbeat()?;
        }
    }
}

/// What pr, the pull request at url into base, says of a run watching it, now (seconds since the epoch). Open: failed
/// as it conflicts, naming the files where known, or a check failed, else waiting on its checks, then on the merge.
/// Merged: failed as a check of the merge commit failed, else waiting on them and, for NO_CHECKS_GRACE_SECONDS after
/// the merge, on the first of them; done once all passed. Closed unmerged: failed.
pub(super) fn judge(pr: &WatchedPr, url: &str, base: &str, now: i64) -> Judged {
    match pr {
        WatchedPr::Open { conflicting: Some(files), .. } => {
            let files = if files.is_empty() { String::new() } else { format!(" in {}", files.join(", ")) };
            Judged::Failed(format!(
                "pull request {url} conflicts with {base}{files}; merge {base} into its branch and push, then resume \
                 the run"
            ))
        }
        WatchedPr::Open { checks, .. } => match failed(checks) {
            Some(failed) => Judged::Failed(format!("pull request {url} failed {failed}")),
            None if pending(checks) => Judged::Wait(WatchStage::ChecksPending),
            None => Judged::Wait(WatchStage::AwaitingMerge),
        },
        WatchedPr::Merged { commit, merged_at, checks } => match failed(checks) {
            Some(failed) => Judged::Failed(format!(
                "pull request {url} is merged, but its merge commit {commit} failed {failed}; the change is on {base}, \
                 and nothing was reverted"
            )),
            None if pending(checks) => Judged::Wait(WatchStage::MergeBuilding),
            None if checks.is_empty() && now - merged_at < NO_CHECKS_GRACE_SECONDS => {
                Judged::Wait(WatchStage::MergeBuilding)
            }
            None => Judged::Done,
        },
        WatchedPr::Closed => Judged::Failed(format!("pull request {url} was closed without being merged")),
    }
}

/// The failed ones among checks, worded as "check NAME (URL)" or "checks NAME (URL), NAME", the URL left out where
/// there is none; None when none failed.
fn failed(checks: &[Check]) -> Option<String> {
    let failed: Vec<String> = checks
        .iter()
        .filter(|check| check.outcome == CheckOutcome::Failed)
        .map(|check| match &check.url {
            Some(url) => format!("{} ({url})", check.name),
            None => check.name.clone(),
        })
        .collect();
    match failed.len() {
        0 => None,
        1 => Some(format!("check {}", failed[0])),
        _ => Some(format!("checks {}", failed.join(", "))),
    }
}

/// Whether one of checks is still running.
fn pending(checks: &[Check]) -> bool {
    checks.iter().any(|check| check.outcome == CheckOutcome::Pending)
}
