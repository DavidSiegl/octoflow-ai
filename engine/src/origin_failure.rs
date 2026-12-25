//! What git, ssh, curl and gh say when origin cannot be reached or refuses, as far as the engine knows their words:
//! which of them tell an outage from a final answer, and which are shown where the rest may name a login.

use crate::error::OrchestratorError;

/// What the error of a lookup of origin's repository (crate::host::Host::github_repository) starts with when a later
/// one may succeed. No other command's error says it.
pub const ORIGIN_LOOKUP_FAILED: &str = "gh could not look up origin";
/// What the error of a read of origin (crate::host::ORIGIN_READ) says, after the git command and before
/// NETWORK_TIMEOUT, when the host killed it for running past that. No other command's error says it.
pub const ORIGIN_SILENT: &str = "origin did not answer within";

/// What git writes, over SSH or HTTPS, when it could not reach origin or origin would not let it in, what a read of
/// origin the host killed for running past its time says, and what a lookup of origin's repository says that got no
/// answer from gh: each a failure that a later try may not have. A failure
/// without any of them, such as a branch origin lacks, is final, and so is one with any of FINAL too.
///
/// A read of origin that stalls is ended by git or ssh itself within about a minute and a half (host::ORIGIN_READ),
/// in an error among these; the host's kill at NETWORK_TIMEOUT is for what those limits miss.
const UNREACHABLE: &[&str] = &[
    // ssh's every failure, a refused key included, ends so; a connection or a server that timed out too.
    "Could not read from remote repository",
    // curl's every failure: DNS, connect, TLS, an HTTP error status.
    "unable to access",
    "Authentication failed",
    "Connection timed out",
    "Connection reset",
    "Connection refused",
    "the remote end hung up unexpectedly",
    "early EOF",
    "RPC failed",
    // The host's kill of a read past its time; a command that does not read origin, such as a merge, says otherwise.
    ORIGIN_SILENT,
    // gh giving no answer about origin's repository.
    ORIGIN_LOOKUP_FAILED,
];

/// What git writes, beside one of UNREACHABLE's, when origin answered and the answer will not change by asking again:
/// ssh ends each of these with "Could not read from remote repository", as HTTPS's do with "unable to access".
const FINAL: &[&str] = &[
    "does not appear to be a git repository",
    "Repository not found",
    // GitHub's over SSH: "ERROR: Permission to o/r.git denied to user".
    "denied to",
    "The requested URL returned error: 403",
    "The requested URL returned error: 404",
];

/// More words that say what is wrong, for known_words alone. github.com is among them as the advice after an outage
/// goes by it (crate::workflow::reaching_origin).
const TELLING: &[&str] = &[
    "could not read Username",
    "could not read Password",
    "Permission denied",
    "Host key verification failed",
    "Could not resolve host",
    "No route to host",
    "Connection closed",
    "terminal prompts disabled",
    "Operation too slow",
    "SSL certificate problem",
    "URL rejected",
    "uses plaintext credentials",
    "couldn't find remote ref",
    "non-fast-forward",
    "fetch first",
    "stale info",
    "remote rejected",
    "hook declined",
    "failed to push some refs",
    "not a git repository",
    "dubious ownership",
    "No such file or directory",
    "No space left on device",
    "missing value for",
    "bad config",
    "gh auth login",
    "error connecting to",
    "github.com",
];

/// Whether e, an error of a call that reaches origin, says origin could not be reached for now: what
/// crate::workflow::reaching_origin tries again on, and what its last error still says after every try.
pub fn origin_unreachable(e: &OrchestratorError) -> bool {
    UNREACHABLE.iter().any(|said| e.0.contains(said)) && !FINAL.iter().any(|said| e.0.contains(said))
}

/// What to show of said, a failed command's own words, where they may name a login; why says why they may, as a clause.
/// It holds the words of said that are among this module's lists, and nothing else of it, so that no way to write a
/// login gets through; and it says that the rest is left out. origin_unreachable gives the same for it as for said.
pub fn known_words(said: &str, why: &str) -> String {
    let known: Vec<&str> =
        [UNREACHABLE, FINAL, TELLING].concat().into_iter().filter(|words| said.contains(words)).collect();
    let rest = if known.is_empty() { "what it said".to_string() } else { format!("{}; the rest", known.join("; ")) };
    format!("{rest} is left out, as it may show a login: {why}. Run the command by hand to see it")
}

#[cfg(test)]
mod tests;
