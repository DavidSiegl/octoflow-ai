//! The URLs git reaches origin by, as a run saves them before its first turn and compares them before it reaches origin
//! again (Host::origin_urls).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{checked, git_argv, Host, DEFAULT_TIMEOUT};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;

/// What `git remote get-url` exits with for a remote there is none of; another failure, as outside a repository, has
/// another status.
const NO_SUCH_REMOTE: i32 = 2;
/// What starts the text kept of a URL whose login is not clear (kept); its sha256 in hex follows. No URL is kept as it
/// is with this at its start: a space in what git would take for a host makes one unclear itself.
const UNCLEAR: &str = "unclear URL: ";

/// Every URL git fetches from origin by and pushes to it by, in git's order, after what `url.<base>.insteadOf` and
/// `pushInsteadOf` make of them; each as kept gives it, so that it can be saved and shown, and so that two that differ
/// in the login alone are equal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OriginUrls {
    fetch: Vec<String>,
    /// Those of fetch where origin has no push URL of its own.
    push: Vec<String>,
    /// Those a push from a linked worktree goes to, given worktree_push_setting; empty, and not saved, where that is
    /// None, as such a push then goes to those of push.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    worktree_push: Vec<String>,
}

impl OriginUrls {
    /// Those git has now in cwd, checkout itself or a linked worktree of it; None when that has no remote named origin.
    /// Errors: git fails, or prints a URL that is not UTF-8.
    pub(super) fn read<H: Host + ?Sized>(
        host: &H,
        cwd: &str,
        checkout: &str,
    ) -> Result<Option<OriginUrls>, OrchestratorError> {
        let Some(fetch) = listed(host, cwd, &["remote", "get-url", "--all", REMOTE])? else { return Ok(None) };
        let Some(push) = listed(host, cwd, &["remote", "get-url", "--push", "--all", REMOTE])? else {
            return Ok(None);
        };
        let mut urls = OriginUrls { fetch, push, worktree_push: vec![] };
        if let Some(setting) = urls.worktree_push_setting(host, checkout)? {
            let args = ["-c", &setting, "remote", "get-url", "--push", "--all", REMOTE];
            urls.worktree_push = listed(host, cwd, &args)?.unwrap_or_default();
        }
        Ok(Some(urls))
    }

    /// The setting, `<name>=<value>` as git's `-c` takes it, that has a push to origin from a linked worktree of
    /// checkout go where one from checkout goes, when the first push URL is a relative path, as ../origin.git, which
    /// git resolves against the top level of the working tree it runs in; None for any other, which means the same
    /// everywhere. Errors: checkout has no working tree.
    ///
    /// A push URL of its own, rather than the URL in place of origin's name, keeps the push one to origin: it moves the
    /// tracking ref. git pushes to every push URL set, so one the user set relative is still tried as they wrote it,
    /// and fails in a worktree.
    pub(super) fn worktree_push_setting<H: Host + ?Sized>(
        &self,
        host: &H,
        checkout: &str,
    ) -> Result<Option<String>, OrchestratorError> {
        let Some(url) = self.push.first().filter(|url| is_path(url) && !url.starts_with('/')) else { return Ok(None) };
        let top = host.git(checkout, &["rev-parse", "--show-toplevel"])?;
        Ok(Some(format!("remote.{REMOTE}.pushurl={}/{url}", top.trim_end_matches('\n'))))
    }

    /// The error a run whose origin these are stops with, now that Host::origin_urls gives now in the directory cwd: it
    /// names the URLs that differ and says how to go on. None when none does.
    pub fn changed_to(&self, now: Option<&OriginUrls>, cwd: &str) -> Option<OrchestratorError> {
        let now_or_none = |urls: fn(&OriginUrls) -> &Vec<String>| now.map(urls).cloned().unwrap_or_default();
        let kinds = [
            ("fetch URL", &self.fetch, now_or_none(|urls| &urls.fetch)),
            ("push URL", &self.push, now_or_none(|urls| &urls.push)),
            ("push URL from a worktree", &self.worktree_push, now_or_none(|urls| &urls.worktree_push)),
        ];
        let differ: String = kinds
            .iter()
            .filter(|(_, saved, now)| *saved != now)
            .map(|(kind, saved, now)| format!("\n{kind}: {}; when the run started: {}", shown(now), shown(saved)))
            .collect();
        (!differ.is_empty()).then(|| {
            OrchestratorError(format!(
                "{REMOTE}'s URLs in {cwd} are not those the run was started with, so it does not go on:{differ}\nThey \
                 are shown without user names and passwords, and as git's `insteadOf` settings leave them. Set them \
                 back, such a setting included, so that `git remote -v` shows those of the start there, and resume the \
                 run; or start a new run, which takes the URLs of now"
            ))
        })
    }
}

/// The URLs that git args, a `remote get-url --all`, print in cwd, each as kept gives it; None when there is no such
/// remote. Errors: git fails otherwise, or one is not UTF-8.
fn listed<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<Option<Vec<String>>, OrchestratorError> {
    // Verbatim: a URL that ends in "\r" is another than the one without.
    let proc = host.git_run_verbatim(cwd, args, DEFAULT_TIMEOUT)?;
    if proc.status == NO_SUCH_REMOTE {
        return Ok(None);
    }
    let printed = String::from_utf8(checked(host, &git_argv(cwd, args), proc)?)
        .map_err(|e| OrchestratorError(format!("a URL of {REMOTE} in {cwd} is not UTF-8: {}", e.utf8_error())))?;
    Ok(Some(printed.split_terminator('\n').map(kept).collect()))
}

/// url, a git remote's as git gives it, for the human and for what a run saves of an error: without a user name and
/// password, any control character escaped; where it is not clear what in it is the login, words that say so instead.
pub fn url_shown(url: &str) -> String {
    kept_shown(&kept(url))
}

/// What url_shown gives for the URL that kept gave url for.
fn kept_shown(url: &str) -> String {
    match url.starts_with(UNCLEAR) {
        true => "a URL that is not shown, as it may hold a login".to_string(),
        false => url.escape_debug().to_string(),
    }
}

/// urls, as kept gave them, for the human.
fn shown(urls: &[String]) -> String {
    if urls.is_empty() {
        "none".to_string()
    } else {
        urls.iter().map(|url| kept_shown(url)).collect::<Vec<_>>().join(", ")
    }
}

/// What is saved of url, as git gives a remote's: url without its login (without_login), or where that is not clear a
/// digest of all of it (UNCLEAR), which another URL does not have, one with another login included.
fn kept(url: &str) -> String {
    without_login(url).unwrap_or_else(|| format!("{UNCLEAR}{:x}", Sha256::digest(url)))
}

/// url without the user name and password in it, where git goes to the same host and path whatever login of the kind
/// stands there; url itself where git reads none in it, as in a path. None where that is not clear: git decodes `%2F`
/// in an ssh:// URL before it looks for the host, and takes `[a@b]` for one, and what a remote helper or a scheme not
/// named here makes of an `@` is its own.
fn without_login(url: &str) -> Option<String> {
    let scheme_end = url.find(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c)).unwrap_or(url.len());
    let (scheme, rest) = url.split_at(scheme_end);
    let whole_without_at = || (!url.contains('@')).then(|| url.to_string());
    if rest.starts_with("::") {
        return whole_without_at();
    }
    if let Some(address) = rest.strip_prefix("://") {
        let cut = |allowed| cut_login(address, address.find('/').unwrap_or(address.len()), allowed);
        let address = match scheme {
            "file" => return Some(url.to_string()),
            "ssh" | "git+ssh" | "ssh+git" => cut(SSH_LOGIN).filter(|_| !port_is_left_to_ssh(address)),
            "http" | "https" => cut(HTTP_LOGIN),
            _ => return whole_without_at(),
        };
        return address.map(|address| format!("{scheme}://{address}"));
    }
    if is_path(url) {
        return Some(url.to_string());
    }
    // ssh's host:path, where git reads no password; but one pasted there, `user:password@host:path`, puts its `@` in
    // the path's first name or before another colon.
    let colon = url.find(':').unwrap_or(url.len());
    let in_password =
        url[colon..].rsplit_once('@').is_some_and(|(before, after)| !before.contains('/') || after.contains(':'));
    (!in_password).then(|| cut_login(url, colon, SSH_LOGIN)).flatten()
}

/// Whether git takes url for a path on this machine, rather than for a URL or ssh's host:path: no colon, or a slash
/// before the first.
fn is_path(url: &str) -> bool {
    url.split_once(':').is_none_or(|(before, _)| before.contains('/'))
}

/// The characters besides ASCII letters and digits of a login that cut_login cuts: in ssh all but a `%`, which git
/// decodes, brackets, which it takes for a host's, and `/` and `@`, which end a login; in HTTP those a URL's
/// `user:password` may have.
const SSH_LOGIN: &str = "!\"#$&'()*+,-.:;<=>?\\^_`{|}~";
const HTTP_LOGIN: &str = "._+-~%!$&'()*,;=:";

/// address, a login, `@`, host and port up to end, then a path, without the login and its `@`; address itself without
/// an `@` before end. None when the login has a character that is not of allowed; when what is left up to end has one
/// that no host and port have, or a port that is no number; and when there is no login before end but an `@` after it
/// that may end one, as in `user:pass/word@host`.
fn cut_login(address: &str, end: usize, allowed: &str) -> Option<String> {
    let made_of = |text: &str, allowed: &str| {
        !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || allowed.contains(c))
    };
    let (before_path, path) = address.split_at(end);
    let (login, host) = match before_path.split_once('@') {
        Some((login, host)) => (Some(login), host),
        None => (None, before_path),
    };
    let after_brackets = host.rsplit(']').next().unwrap_or_default();
    let port = after_brackets.rsplit_once(':').map_or("", |(_, port)| port);
    let login_is_clear = match login {
        Some(login) => made_of(login, allowed),
        None => !address.split_once('@').is_some_and(|(before, _)| before.contains(':')),
    };
    let clear = made_of(host, "._-:[]") && port.chars().all(|c| c.is_ascii_digit()) && login_is_clear;
    clear.then(|| format!("{host}{path}"))
}

/// Whether git gives ssh the port in address, what follows an ssh:// URL's scheme, as part of the host's name, and so
/// has it reach another host than the same URL without a password: tried with git 2.47.3, `user:password@host:22`, and
/// the same with the host and port in one pair of brackets, for which ssh looks up `host:22`. An IPv6 host in brackets
/// is read as one.
fn port_is_left_to_ssh(address: &str) -> bool {
    let before_path = address.split('/').next().unwrap_or_default();
    let Some((login, host)) = before_path.split_once('@') else { return false };
    let is_ipv6 = host.starts_with('[') && host.matches(':').count() > 1;
    login.contains(':') && host.contains(':') && !is_ipv6
}

#[cfg(test)]
mod tests;
