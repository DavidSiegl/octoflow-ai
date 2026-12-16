//! PrStates, the states of a project's pull requests as serve's GET /pr-states gives them to the desktop app's badges,
//! each kept a while so that the app showing its runs list again asks gh no more than once in that time.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use crate::error::OrchestratorError;
use crate::host::Host;
use crate::json::{object, Object};
use crate::timestamp::iso_utc;
use serde_json::Value;

/// How long, in seconds, a pull request's looked-up answer is given again before gh is asked anew.
pub const PR_STATE_KEPT: f64 = 300.0;

/// The pull requests a project's runs have, each with what gh last answered of it, by URL.
#[derive(Default)]
pub struct PrStates {
    /// By pull request URL, the answer kept and when, in seconds since the epoch, the lookup that asked gh for it
    /// began. An entry older than PR_STATE_KEPT is gone by the end of the next lookup. Held through a lookup's gh
    /// calls, so that a second request meanwhile waits for them and then finds their answers kept.
    kept: Mutex<HashMap<String, Kept>>,
}

/// One pull request's answer as PrStates keeps it.
struct Kept {
    /// When the lookup that asked gh began, in seconds since the epoch: its checked_at.
    at: f64,
    /// The pull request's entry as look_up gives it.
    entry: Value,
}

impl PrStates {
    /// By run id, each of prs's pull requests' entry, prs giving each run's id and its pull request's URL:
    /// `{"state": "OPEN"|"CLOSED"|"MERGED", "draft": bool, "checked_at": "<RFC 3339 UTC>"}`, or `{"error": "..."}`
    /// when the lookup failed, gh missing or logged out among the causes. now is the time, in seconds since the epoch.
    /// A pull request whose answer was given within PR_STATE_KEPT before now gets that answer again, a failed one too;
    /// any other is asked of gh on host, `gh pr view` run in cwd once for all the runs that share it, one after
    /// another, and its checked_at is now.
    pub fn look_up<'r>(
        &self,
        host: &dyn Host,
        cwd: &str,
        prs: impl IntoIterator<Item = (&'r str, &'r str)>,
        now: f64,
    ) -> Object {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        // A clock set back makes an answer from the future stale too, rather than kept until the clock catches up.
        kept.retain(|_, k| (0.0..PR_STATE_KEPT).contains(&(now - k.at)));
        let mut entries = Object::new();
        for (run, url) in prs {
            let k = kept.entry(url.to_string()).or_insert_with(|| Kept { at: now, entry: asked(host, cwd, url, now) });
            entries.insert(run.to_string(), k.entry.clone());
        }
        entries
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
