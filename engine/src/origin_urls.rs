//! What a run saves of the URLs git reaches origin by, how two such records are compared, what of a URL is shown, and
//! whether one may hold a login. Asking git for the URLs is the host's (crate::host::Host::origin_urls).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::constants::REMOTE;
use crate::error::OrchestratorError;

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
    /// Those a push from a linked worktree goes to where they are not those of push (with_worktree_push); empty, and
    /// not saved, where they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    worktree_push: Vec<String>,
}

impl OriginUrls {
    /// Those of an origin that git fetches from by fetch and pushes to by push, from a linked worktree too; each URL as
    /// git prints it.
    pub fn new(fetch: &[String], push: &[String]) -> OriginUrls {
        OriginUrls { fetch: all_kept(fetch), push: all_kept(push), worktree_push: vec![] }
    }

    /// These, but for a push from a linked worktree, which goes to urls, each as git prints it.
    pub fn with_worktree_push(self, urls: &[String]) -> OriginUrls {
        OriginUrls { worktree_push: all_kept(urls), ..self }
    }

    /// The first push URL when it is a relative path, as ../origin.git, which means another place in each directory git
    /// resolves it in; None for any other, which means the same everywhere.
    pub fn relative_push_path(&self) -> Option<&str> {
        self.push.first().map(String::as_str).filter(|url| is_path(url) && !url.starts_with('/'))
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

/// urls, each as kept gives it.
fn all_kept(urls: &[String]) -> Vec<String> {
    urls.iter().map(|url| kept(url)).collect()
}

/// url, a git remote's as git gives it, for the human and for what a run saves of an error: without a user name and
/// password, any control character escaped; where what is left may still hold one, words that say so instead.
pub fn url_shown(url: &str) -> String {
    kept_shown(&kept(url))
}

/// Whether url, a git remote's or the start of one, holds a password or an HTTP user name, or may. An ssh user name
/// without a password is none, so that one whose user name is `git`, which forges give everyone, holds none whatever
/// `@` its path has.
pub fn may_hold_login(url: &str) -> bool {
    let kept = kept(url);
    // Without `git@`, so that the colons of an IPv6 host are no port's.
    let of_git_alone = || ssh_login(url) == Some("git") && port_is_none_or_number(&url.replacen("git@", "", 1));
    if kept == url || of_git_alone() {
        return false;
    }
    // Where kept has cut a login: an ssh one is a secret with a password alone.
    kept.starts_with(NOT_SHOWN) || ssh_login(url).is_none_or(|login| login.contains(':'))
}

/// What stands before the last `@` that may end a login in url, one that git has ssh reach; None for any other url, and
/// where there is none.
fn ssh_login(url: &str) -> Option<&str> {
    let before_path = match url.split_once("://") {
        Some(("ssh" | "git+ssh" | "ssh+git", address)) => address.split('/').next(),
        None if is_host_and_path(url) => url.split(':').next(),
        _ => None,
    };
    before_path?.rsplit_once('@').map(|(login, _)| login)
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
