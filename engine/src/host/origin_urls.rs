//! What a host's git says of the URLs it reaches origin by (crate::origin_urls), and what else it says without their
//! logins.

use super::{checked, git_argv, Completed, Host, DEFAULT_TIMEOUT};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;
use crate::origin_urls::{without_logins, OriginUrls};

/// What `git remote get-url` exits with for a remote there is none of; another failure, as outside a repository, has
/// another status.
const NO_SUCH_REMOTE: i32 = 2;
/// What `git remote get-url` exits with outside a repository, or in one whose configuration git cannot read: git
/// reaches no origin from there.
const NO_REPOSITORY: i32 = 128;
/// What ssh exits with when it fails itself, which git never does.
const SSH_FAILED: i32 = 255;

/// proc, a git run in cwd, or a script's that runs git there, with its standard error as crate::origin_urls shows it
/// (without_logins) when it failed: any git may reach origin, as in a partial clone it fetches what it lacks. When the
/// URLs cannot be read, words that say so stand in place of what it said.
pub(super) fn hiding_logins<H: Host + ?Sized, T>(host: &H, cwd: &str, proc: Completed<T>) -> Completed<T> {
    // ssh's own failure to reach the project's machine: no git ran.
    let no_git_ran = host.ssh_target().is_some() && proc.status == SSH_FAILED;
    if proc.status == 0 || no_git_ran || proc.stderr.trim().is_empty() {
        return proc;
    }
    let stderr = match urls_as_printed(host, cwd) {
        Ok(urls) => without_logins(&proc.stderr, &urls),
        Err(e) => format!(
            "what git said is not shown, as {REMOTE}'s URLs, which it may quote with a login, could not be read: {e}"
        ),
    };
    Completed { stderr, ..proc }
}

/// Every URL git fetches from origin by and pushes to it by in cwd, as git prints it, any login included; none where
/// there is no origin or no repository. Errors: git cannot be asked.
fn urls_as_printed<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<Vec<String>, OrchestratorError> {
    let mut urls = vec![];
    for args in [&["remote", "get-url", "--all", REMOTE][..], &["remote", "get-url", "--push", "--all", REMOTE]] {
        let argv = git_argv(cwd, args);
        // Not by git_run_verbatim, which asks here itself.
        let proc = host.run_verbatim(&argv, None, DEFAULT_TIMEOUT)?;
        if [NO_SUCH_REMOTE, NO_REPOSITORY].contains(&proc.status) {
            return Ok(vec![]);
        }
        let printed = checked(host, &argv, proc)?;
        urls.extend(String::from_utf8_lossy(&printed).split_terminator('\n').map(String::from));
    }
    Ok(urls)
}

/// The URLs git has for origin now in cwd, checkout itself or a linked worktree of it; None when that has no remote
/// named origin. Errors: git fails, or prints a URL that is not UTF-8.
pub(super) fn read_origin_urls<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    checkout: &str,
) -> Result<Option<OriginUrls>, OrchestratorError> {
    let Some(fetch) = listed(host, cwd, &["remote", "get-url", "--all", REMOTE])? else { return Ok(None) };
    let Some(push) = listed(host, cwd, &["remote", "get-url", "--push", "--all", REMOTE])? else { return Ok(None) };
    let urls = OriginUrls::new(&fetch, &push);
    let Some(setting) = worktree_push_setting(host, &urls, checkout)? else { return Ok(Some(urls)) };
    let args = ["-c", &setting, "remote", "get-url", "--push", "--all", REMOTE];
    let from_worktree = listed(host, cwd, &args)?.unwrap_or_default();
    Ok(Some(urls.with_worktree_push(&from_worktree)))
}

/// The setting, `<name>=<value>` as git's `-c` takes it, that has a push to origin, whose URLs are origin, from a
/// linked worktree of checkout go where one from checkout goes, when the first push URL is a relative path
/// (OriginUrls::relative_push_path), which git resolves against the top level of the working tree it runs in; None for
/// any other. Errors: checkout has no working tree.
///
/// A push URL of its own, rather than the URL in place of origin's name, keeps the push one to origin: it moves the
/// tracking ref. git pushes to every push URL set, so one the user set relative is still tried as they wrote it, and
/// fails in a worktree.
pub(super) fn worktree_push_setting<H: Host + ?Sized>(
    host: &H,
    origin: &OriginUrls,
    checkout: &str,
) -> Result<Option<String>, OrchestratorError> {
    let Some(path) = origin.relative_push_path() else { return Ok(None) };
    let top = host.git(checkout, &["rev-parse", "--show-toplevel"])?;
    Ok(Some(format!("remote.{REMOTE}.pushurl={}/{path}", top.trim_end_matches('\n'))))
}

/// The URLs that git args, a `remote get-url --all`, print in cwd; None when there is no such remote. Errors:
/// git fails otherwise, or one is not UTF-8.
fn listed<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<Option<Vec<String>>, OrchestratorError> {
    // Verbatim: a URL that ends in "\r" is another than the one without.
    let proc = host.git_run_verbatim(cwd, args, DEFAULT_TIMEOUT)?;
    if proc.status == NO_SUCH_REMOTE {
        return Ok(None);
    }
    let printed = String::from_utf8(checked(host, &git_argv(cwd, args), proc)?)
        .map_err(|e| OrchestratorError(format!("a URL of {REMOTE} in {cwd} is not UTF-8: {}", e.utf8_error())))?;
    Ok(Some(printed.split_terminator('\n').map(String::from).collect()))
}

#[cfg(test)]
mod tests;
