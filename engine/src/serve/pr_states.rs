//! PrStates, the states of a project's pull requests as serve's GET /pr-states gives them to the desktop app's badges,
//! each kept a while so that the app showing its runs list again asks gh no more than once in that time.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::json::{object, Object};
use crate::timestamp::iso_utc;
use serde_json::Value;

/// How long, in seconds, a pull request's looked-up answer is given again before gh is asked anew; a merged one's is
/// given for as long as serve runs, as nothing undoes a merge.
pub const PR_STATE_KEPT: f64 = 300.0;

/// The pull requests a project's runs have, each with what gh last answered of it, by URL.
#[derive(Default)]
pub struct PrStates {
    /// By pull request URL, the answer kept (Kept). Held only to read and change it, never through a gh call, so that
    /// a lookup that waits on gh holds up no other request.
    kept: Mutex<HashMap<String, Kept>>,
}

/// One pull request's answer as PrStates keeps it.
struct Kept {
    /// When the lookup that asked gh began, in seconds since the epoch: its checked_at.
    at: f64,
    /// The pull request's entry as look_up gives it.
    entry: Value,
}

impl Kept {
    /// Whether the answer is still given at now, in seconds since the epoch: a merged pull request's always; any
    /// other's for PR_STATE_KEPT from at, and not when now is before at, as on a clock set back, rather than kept
    /// until the clock catches up.
    fn holds(&self, now: f64) -> bool {
        self.entry["state"] == "MERGED" || (0.0..PR_STATE_KEPT).contains(&(now - self.at))
    }
}

impl PrStates {
    /// By run id, each of prs's pull requests' entry, prs giving each run's id and its pull request's URL:
    /// `{"state": "OPEN"|"CLOSED"|"MERGED", "draft": bool, "checked_at": "<RFC 3339 UTC>"}`, or `{"error": "..."}`
    /// when the lookup failed, gh missing or logged out among the causes. now is the time, in seconds since the epoch.
    /// A pull request whose answer still holds at now (PR_STATE_KEPT) gets it again, a failed one too; any other is
    /// asked of gh on host, `gh pr view` run in cwd once for all the runs that share it, one after another, and its
    /// checked_at is now. Two lookups at once may each ask gh for the same pull request; the later answer is kept.
    pub fn look_up<'r>(
        &self,
        host: &dyn Host,
        cwd: &str,
        prs: impl IntoIterator<Item = (&'r str, &'r str)>,
        now: f64,
    ) -> Object {
        let prs: Vec<(&str, &str)> = prs.into_iter().collect();
        let lock = || self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        // The answers that still hold, and the pull requests that have none, each once.
        let mut entries: HashMap<&str, Value> = HashMap::new();
        let mut unanswered: Vec<&str> = vec![];
        {
            let mut kept = lock();
            kept.retain(|_, k| k.holds(now));
            for &(_, url) in &prs {
                match kept.get(url) {
                    Some(k) => drop(entries.insert(url, k.entry.clone())),
                    None if !unanswered.contains(&url) => unanswered.push(url),
                    None => {}
                }
            }
        }
        let asked: Vec<(&str, Value)> = unanswered.into_iter().map(|url| (url, asked(host, cwd, url, now))).collect();
        let mut kept = lock();
        for (url, entry) in asked {
            kept.insert(url.to_string(), Kept { at: now, entry: entry.clone() });
            entries.insert(url, entry);
        }
        prs.iter().map(|&(run, url)| (run.to_string(), entries[url].clone())).collect()
    }
}
/// The entry PrStates::look_up gives for the pull request at url, asked of gh on host in cwd at now.
fn asked(host: &dyn Host, cwd: &str, url: &str, now: f64) -> Value {
    match host.pull_request_state(cwd, url) {
        Ok(pr) => Value::Object(object([
            ("state", Value::from(pr.state)),
            ("draft", Value::from(pr.is_draft)),
            ("checked_at", Value::from(iso_utc(now as i64))),
        ])),
        Err(e) => Value::Object(object([("error", Value::from(OrchestratorError::from(e).0))])),
    }
}
