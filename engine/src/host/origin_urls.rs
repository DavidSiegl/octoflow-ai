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
/// What starts the text kept of a URL that is not to be shown (kept); a sha256 in hex follows. A URL that starts with
/// it itself is kept that way too, so no URL passes for the digest of another.
const NOT_SHOWN: &str = "URL not shown: ";

/// Every URL git fetches from origin by and pushes to it by, in git's order, after what `url.<base>.insteadOf` and
/// `pushInsteadOf` make of them; each as kept gives it, so that it can be saved, and so that two that differ in the
/// login alone are equal.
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
/// password, any control character escaped; where what is left may still hold one, words that say so instead.
pub fn url_shown(url: &str) -> String {
    kept_shown(&kept(url))
}

/// What url_shown gives for the URL that kept gave url for.
fn kept_shown(url: &str) -> String {
    match url.starts_with(NOT_SHOWN) {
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

/// What is saved of url, as git gives a remote's, and compared: the same for two URLs that differ in a clear login
/// alone (without_login), and for no others. It is the URL without that login; or a digest of it (NOT_SHOWN) where an
/// `@` is left, as itself or as the `%40` that git decodes, since what stands before one may be a password, and where
/// one may stand in place of a port (port_is_none_or_number). A path is kept as it is, an `@` included: git reads no
/// login in it.
fn kept(url: &str) -> String {
    if is_path(url) || url.starts_with("file://") {
        return url.to_string();
    }
    let compared = without_login(url).unwrap_or_else(|| url.to_string());
    let may_hold_login = compared.contains('@') || compared.contains("%40") || !port_is_none_or_number(&compared);
    match may_hold_login || compared.starts_with(NOT_SHOWN) {
        true => format!("{NOT_SHOWN}{:x}", Sha256::digest(&compared)),
        false => compared,
    }
}

/// Whether what url, one with a `://`, has after its host's colon, also one written `%3A`, is digits alone or nothing,
/// rather than the password of a login whose host was left out, as in `https://user:password/path`; true for a url
/// without a `://`, as ssh's host:path, in which the two cannot be told apart.
fn port_is_none_or_number(url: &str) -> bool {
    let Some((_, address)) = url.split_once("://") else { return true };
    let authority = address.trim_start_matches('/').split('/').next().unwrap_or_default();
    // The colons within an IPv6 host's brackets start no port.
    let after_brackets = authority.strip_prefix('[').and_then(|host| host.split_once(']')).map(|(_, after)| after);
    let decoded = after_brackets.unwrap_or(authority).replace("%3A", ":").replace("%3a", ":");
    decoded.split_once(':').is_none_or(|(_, port)| port.chars().all(|c| c.is_ascii_digit()))
}

/// url, which is no path, without the user name and password that git reads in it. None where it has none, and where
/// that is not clear: when git might go to another place without them, or the scheme or remote helper is not one named
/// here, so that what an `@` means is its own.
fn without_login(url: &str) -> Option<String> {
    if is_host_and_path(url) {
        let colon = url.find(':')?;
        // Without its login, `git@ext::path` would be the remote helper ext's.
        return cut_ssh_login(url, colon).filter(|left| is_host_and_path(left));
    }
    let (scheme, address) = url.split_once("://")?;
    let path = address.find('/').unwrap_or(address.len());
    let address = match scheme {
        "ssh" | "git+ssh" | "ssh+git" if !port_is_left_to_ssh(&address[..path]) => cut_ssh_login(address, path),
        "http" | "https" => cut_login(address, path, HTTP_LOGIN),
        _ => None,
    }?;
    Some(format!("{scheme}://{address}"))
}

/// Whether git takes url for ssh's host:path, rather than for a path, a URL or what a remote helper is given.
fn is_host_and_path(url: &str) -> bool {
    let scheme_end = url.find(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c)).unwrap_or(url.len());
    let rest = &url[scheme_end..];
    !is_path(url) && !rest.starts_with("::") && !rest.starts_with("://")
}

/// Whether git takes url for a path on this machine, rather than for a URL or ssh's host:path: no colon, or a slash
/// before the first.
fn is_path(url: &str) -> bool {
    url.split_once(':').is_none_or(|(before, _)| before.contains('/'))
}

/// The characters besides ASCII letters and digits of a login that cut_login cuts. In ssh all of ASCII's punctuation
/// but a `%`, which git decodes, brackets, which it takes for a host's, and `/` and `@`, which end a login; so no
/// space, no control character and none outside ASCII. In HTTP those a URL's `user:password` may have.
const SSH_LOGIN: &str = "!\"#$&'()*+,-.:;<=>?\\^_`{|}~";
const HTTP_LOGIN: &str = "._+-~%!$&'()*,;=:";

/// address, a login, `@` and a host up to end, then the rest, without the login and its `@`. None unless there is one
/// `@` before end, with a host after it and before it a login of ASCII letters, digits and allowed alone.
fn cut_login(address: &str, end: usize, allowed: &str) -> Option<String> {
    let (before_end, rest) = address.split_at(end);
    let (login, host) = before_end.split_once('@')?;
    let login_is_clear = !login.is_empty() && login.chars().all(|c| c.is_ascii_alphanumeric() || allowed.contains(c));
    (login_is_clear && !host.is_empty() && !host.contains('@')).then(|| format!("{host}{rest}"))
}

/// What cut_login gives for an ssh address. None also where `@[` is left, or what git decodes to it in an ssh:// URL
/// (host:path is searched for both, though git decodes nothing there): git looks for a host in brackets after the first
/// one anywhere, the path included, so that without its login `git@[h.example]/@[other.example]/r` goes to
/// other.example.
fn cut_ssh_login(address: &str, end: usize) -> Option<String> {
    let left = cut_login(address, end, SSH_LOGIN)?;
    let decoded = left.replace("%40", "@").replace("%5B", "[").replace("%5b", "[");
    (!decoded.contains("@[")).then_some(left)
}

/// Whether git gives ssh the port in authority, what an ssh:// URL has before its path, as part of the host's name, and
/// so has it reach another host than the same URL without a password: tried with git 2.47.3, `user:password@host:22`,
/// also with the colon as `%3A`, and with the host and port in one pair of brackets, for which ssh looks up `host:22`.
/// An IPv6 host in brackets is read as one. Any other `%` in the host is taken for a port's colon too.
fn port_is_left_to_ssh(authority: &str) -> bool {
    let Some((login, host)) = authority.split_once('@') else { return false };
    let is_ipv6 = host.starts_with('[') && host.matches(':').count() > 1;
    login.contains(':') && host.contains([':', '%']) && !is_ipv6
}

#[cfg(test)]
mod tests;
