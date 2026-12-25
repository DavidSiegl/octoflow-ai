//! What origin has, as origin itself says (Host::published): what the scan before a push leaves out. The clone's own
//! refs/remotes/origin/ is no answer to that: a ref there is as old as the last fetch, and anything that writes to the
//! clone can make or move one.

use std::collections::{BTreeSet, HashSet};

use super::{git_with_stdin, origin_read, tracking_ref, Host};
use crate::constants::{GITLEAKS_TIMEOUT, REMOTE};
use crate::error::OrchestratorError;
use crate::origin_urls::OriginUrls;

/// What origin had when it was asked, by Host::published alone. It holds for the origin at the URLs it was asked at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Published {
    /// The URLs origin had then, which a push that goes by this must still find.
    pub(super) urls: OriginUrls,
    /// The full ids of commits origin's branches and tags are at, those alone that the clone has too: origin has each
    /// of them and all below it.
    pub(super) tips: BTreeSet<String>,
}

/// Host::published, which says what it does.
pub(super) fn read_published<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    origin: &OriginUrls,
) -> Result<Published, OrchestratorError> {
    let listed = origin_read(host, cwd, &["ls-remote", "--heads", "--tags", REMOTE], None)?;
    // Each an id and a ref's full name. An annotated tag has a second line, the commit's, its name ending in `^{}`.
    let refs: Vec<(&str, &str)> = listed.lines().filter_map(|line| line.split_once('\t')).collect();
    let mut tips = held_commits(host, cwd, &refs)?;
    let tracked: HashSet<String> = host.refs(cwd, &tracking_ref(""))?.into_iter().collect();
    // Where a branch moved on since the clone's last fetch, its new tip is not here to tell what is below it, so it is
    // fetched: first the branches the clone follows, which are all that a clone of one branch, or a shallow one, mostly
    // needs; then any, since what a branch had may be in another by now.
    for followed_only in [true, false] {
        let lacking: Vec<&str> = refs
            .iter()
            .filter(|(id, _)| !tips.contains(*id))
            .filter_map(|(id, name)| Some((id, name.strip_prefix("refs/heads/")?)))
            .filter(|(_, branch)| !followed_only || tracked.contains(&tracking_ref(branch)))
            .map(|(id, _)| *id)
            .collect();
        if lacking.is_empty() {
            continue;
        }
        if !origin_may_have_more(host, cwd, commit, &tips)? {
            break;
        }
        fetch_objects(host, cwd, &lacking)?;
        tips = held_commits(host, cwd, &refs)?;
    }
    Ok(Published { urls: origin.clone(), tips })
}

/// The commits refs, (id, name) pairs, are at, a tag's being the one it points to, as far as cwd's repository has
/// them.
fn held_commits<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    refs: &[(&str, &str)],
) -> Result<BTreeSet<String>, OrchestratorError> {
    // --missing=allow-any: a partial clone would otherwise fetch each id it lacks, one at a time.
    let args = ["rev-list", "--no-walk", "--ignore-missing", "--missing=allow-any", "--stdin"];
    let ids: String = refs.iter().map(|(id, _)| format!("{id}\n")).collect();
    Ok(git_with_stdin(host, cwd, &args, &ids, GITLEAKS_TIMEOUT)?.lines().map(String::from).collect())
}

/// Whether some commit reachable from commit, but from none of tips, is one that the clone's tracking refs say origin
/// had: origin may have it still, below a tip the clone lacks. Those refs decide only what is worth a fetch.
fn origin_may_have_more<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    tips: &BTreeSet<String>,
) -> Result<bool, OrchestratorError> {
    let remotes = format!("--remotes={REMOTE}");
    // --stdin before --not, which would turn the lines read after it around.
    let args = ["rev-list", "--count", commit, "--stdin", "--not", &remotes];
    let count = |args: &[&str]| git_with_stdin(host, cwd, args, &not_reached_by(tips), GITLEAKS_TIMEOUT);
    Ok(count(&args[..4])? != count(&args)?)
}

/// commits as the lines a `git rev-list --stdin` reads to leave out what they reach.
pub(super) fn not_reached_by<'c>(commits: impl IntoIterator<Item = &'c String>) -> String {
    commits.into_iter().map(|commit| format!("^{commit}\n")).collect()
}

/// Fetch the commits ids and what is below them from origin into cwd's repository, which gets no ref for them: neither
/// a ref nor a FETCH_HEAD that another process could change is read afterwards, and the user's own stay as they are.
fn fetch_objects<H: Host + ?Sized>(host: &H, cwd: &str, ids: &[&str]) -> Result<(), OrchestratorError> {
    let args = ["fetch", "--quiet", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--stdin", REMOTE];
    origin_read(host, cwd, &args, Some(&ids.join("\n"))).map(drop)
}

#[cfg(test)]
mod tests;
