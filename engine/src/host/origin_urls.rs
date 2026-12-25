//! The URLs git reaches origin by, as a run saves them before its first turn and compares them before it reaches origin
//! again (Host::origin_urls).

use serde::{Deserialize, Serialize};

use super::{checked, git_argv, without_credentials, Host, DEFAULT_TIMEOUT};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;

/// What `git remote get-url` exits with for a remote there is none of; another failure, as outside a repository, has
/// another status.
const NO_SUCH_REMOTE: i32 = 2;

/// Every URL git fetches from origin by and pushes to it by, in git's order, after what `url.<base>.insteadOf` and
/// `pushInsteadOf` make of them; each without the user name and password in it (without_login), so that it can be saved
/// and shown, and so that two that differ in those alone are equal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginUrls {
    fetch: Vec<String>,
    /// Those of fetch where origin has no push URL of its own.
    push: Vec<String>,
}

impl OriginUrls {
    /// Host::origin_urls, which says what it gives.
    pub(super) fn read<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<Option<OriginUrls>, OrchestratorError> {
        let urls = |args: &[&str]| -> Result<Option<Vec<String>>, OrchestratorError> {
            let proc = host.git_run(cwd, args, DEFAULT_TIMEOUT)?;
            if proc.status == NO_SUCH_REMOTE {
                return Ok(None);
            }
            let listed = checked(host, &git_argv(cwd, args), proc)?;
            Ok(Some(listed.lines().map(without_login).collect()))
        };
        let fetch = urls(&["remote", "get-url", "--all", REMOTE])?;
        let push = urls(&["remote", "get-url", "--push", "--all", REMOTE])?;
        Ok(fetch.zip(push).map(|(fetch, push)| OriginUrls { fetch, push }))
    }

    /// The error a run whose origin these are stops with, now that Host::origin_urls gives now in the directory cwd: it
    /// names the URLs that differ and says how to go on. None when none does.
    pub fn changed_to(&self, now: Option<&OriginUrls>, cwd: &str) -> Option<OrchestratorError> {
        let now_or_none = |urls: fn(&OriginUrls) -> &Vec<String>| now.map(urls).cloned().unwrap_or_default();
        let kinds = [
            ("fetch", &self.fetch, now_or_none(|urls| &urls.fetch)),
            ("push", &self.push, now_or_none(|urls| &urls.push)),
        ];
        let listed = |urls: &[String]| if urls.is_empty() { "none".to_string() } else { urls.join(", ") };
        let differ: String = kinds
            .iter()
            .filter(|(_, saved, now)| *saved != now)
            .map(|(kind, saved, now)| format!("\n{kind} URL: {}; when the run started: {}", listed(now), listed(saved)))
            .collect();
        (!differ.is_empty()).then(|| {
            OrchestratorError(format!(
                "{REMOTE}'s URLs in {cwd} are not those the run was started with, so it does not go on:{differ}\nThey \
                 are shown without user names and passwords, and as git's `insteadOf` settings leave them. Set them \
                 back, so that `git remote -v` shows those of the start there, and resume the run; or start a new run, \
                 which takes the URLs of now"
            ))
        })
    }
}

/// url, as git gives a remote's, without the user name and password in it: as without_credentials, and `user@host:path`
/// without its user name too.
fn without_login(url: &str) -> String {
    let url = without_credentials(url);
    match url.split_once(':') {
        // As git tells ssh's host:path from a path: a colon with no slash before it.
        Some((login, _)) if !login.contains('/') => match login.rfind('@') {
            Some(at) => url[at + 1..].to_string(),
            None => url,
        },
        _ => url,
    }
}

#[cfg(test)]
mod tests;
