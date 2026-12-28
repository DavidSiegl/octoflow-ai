//! What git, ssh, curl and gh say when origin cannot be reached or refuses, as far as the engine knows their words:
//! which of them tell an outage from a final answer, and which are shown where the rest may show a login.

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
    "Network is unreachable",
    "Network is down",
    "Host is down",
    "Operation timed out",
    "Connection closed",
    "Broken pipe",
    // ssh's and curl's start of any other reason a connection fails for.
    "connect to host",
    "Failed to connect to",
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

/// GitHub as ssh names it, by which too the advice after an outage goes. In an error about a URL with a login its `git`
/// may be the end of a password.
pub const GITHUB_BY_SSH: &str = "git@github.com";

/// Whether e, an error of a call that reaches origin, says origin could not be reached for now: what
/// crate::workflow::reaching_origin tries again on, and what its last error still says after every try.
pub fn origin_unreachable(e: &OrchestratorError) -> bool {
    UNREACHABLE.iter().any(|said| e.0.contains(said)) && !FINAL.iter().any(|said| e.0.contains(said))
}

/// The words of said, a failed command's own, that are among this module's lists, joined by `; `; empty when none is.
/// Nothing else of said is in it, so that no way to write a login gets through. origin_unreachable gives the same for
/// it as for said. origin_shown: whether said can be of no URL that may hold a login and end in GITHUB_BY_SSH's `git`,
/// as crate::host's `Hidden::origin_shown` has it; else GITHUB_BY_SSH is left out too.
pub fn known_words(said: &str, origin_shown: bool) -> String {
    let by_ssh = if origin_shown { &[GITHUB_BY_SSH][..] } else { &[] };
    let known = [UNREACHABLE, FINAL, TELLING, by_ssh].concat();
    known.into_iter().filter(|words| said.contains(words)).collect::<Vec<_>>().join("; ")
}

#[cfg(test)]
mod tests;
