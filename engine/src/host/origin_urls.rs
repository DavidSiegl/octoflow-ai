//! What a host's git says of the URLs it reaches origin by (crate::origin_urls), and what a failed git's words show
//! where one of them holds a login.

use super::{checked, git_argv, Completed, Host, DEFAULT_TIMEOUT};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;
use crate::origin_failure::known_words;
use crate::origin_urls::{may_hold_login, OriginUrls};

/// What `git remote get-url` exits with for a remote there is none of; another failure, as outside a repository, has
/// another status.
const NO_SUCH_REMOTE: i32 = 2;

/// The git commands that reach a remote in any clone.
const REACHING: [&str; 3] = ["fetch", "ls-remote", "push"];

/// Why a failed git's words are not shown (known_words), as why_hidden gives it.
const HAS_LOGIN: &str = "git's settings have a URL that holds one, or may";
const URLS_UNREAD: &str = "the URLs that git's settings have could not be read";

/// proc, argv run on host, a git in cwd or a script that runs git there, with its standard error as it may be shown and
/// saved: where it failed and may have named a URL, and one git may have used holds a login (may_hold_login) or none
/// can be read, known_words's in its place. So a failure keeps git's words where no URL has a login, and where the
/// command can have named none (Settings::any_git_may_name_a_url).
pub(crate) fn hiding_logins<H: Host + ?Sized, T>(
    host: &H,
    cwd: &str,
    argv: &[&str],
    proc: Completed<T>,
) -> Completed<T> {
    if proc.status == 0 || proc.stderr.trim().is_empty() {
        return proc;
    }
    let args = match argv {
        ["git", "-C", _, args @ ..] => args,
        _ => &[],
    };
    let why = why_hidden(host, cwd, args);
    with_known_words(proc, why)
}

/// hiding_logins for gh run in a repository made for it, whose origin is at url and whose settings are the user's
/// alone. Its standard output, which an error may show too, is hidden as well where it failed.
pub(super) fn hiding_logins_of<H: Host + ?Sized>(host: &H, url: &str, proc: Completed) -> Completed {
    if proc.status == 0 {
        return proc;
    }
    let why = match Settings::read(host, "/", &[]) {
        Ok(settings) => settings.with_origin(url).has_login().then_some(HAS_LOGIN),
        Err(Unread) => Some(URLS_UNREAD),
    };
    if why.is_some() && proc.stderr.trim().is_empty() {
        return with_known_words(Completed { stderr: proc.stdout, stdout: String::new(), ..proc }, why);
    }
    with_known_words(proc, why)
}

/// proc, with known_words's in place of its standard error where there is a reason why.
fn with_known_words<T>(proc: Completed<T>, why: Option<&str>) -> Completed<T> {
    match why {
        Some(why) => Completed { stderr: known_words(&proc.stderr, why), ..proc },
        None => proc,
    }
}

/// Why the words of a failed git, run in cwd with args, may show a login; None when they cannot.
fn why_hidden<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Option<&'static str> {
    let pairs = args.as_chunks::<2>().0.iter().take_while(|pair| pair[0] == "-c").count();
    let (given, command) = args.split_at(2 * pairs);
    let reaching = command.first().is_some_and(|name| REACHING.contains(name));
    let Ok(settings) = Settings::read(host, cwd, given) else { return Some(URLS_UNREAD) };
    if !reaching && !settings.any_git_may_name_a_url() {
        return None;
    }
    if settings.has_login() {
        return Some(HAS_LOGIN);
    }
    if !reaching || settings.remote_urls(REMOTE).next().is_some() {
        return None;
    }
    // A file in .git/remotes or .git/branches may give the URL that the settings lack.
    match host.run_verbatim(&git_argv(cwd, &["remote", "get-url", "--all", REMOTE]), None, DEFAULT_TIMEOUT) {
        Ok(proc) if proc.status == NO_SUCH_REMOTE => None,
        Ok(proc) if proc.status == 0 => {
            String::from_utf8_lossy(&proc.stdout).lines().any(may_hold_login).then_some(HAS_LOGIN)
        }
        _ => Some(URLS_UNREAD),
    }
}

/// That git's settings could not be read.
struct Unread;

/// git's settings in a directory, each by its name as `git config --list` gives it, with its value; None for one that
/// is written without `=`.
struct Settings(Vec<(String, Option<String>)>);

impl Settings {
    /// Those of cwd, and those that given, `-c <name>=<value>` pairs, sets.
    fn read<H: Host + ?Sized>(host: &H, cwd: &str, given: &[&str]) -> Result<Settings, Unread> {
        // Not `git remote get-url`: it dies where transfer.credentialsInUrl or a setting without a value has it.
        let argv = git_argv(cwd, &[given, &["config", "--null", "--list"]].concat());
        let listed = match host.run_verbatim(&argv, None, DEFAULT_TIMEOUT) {
            Ok(proc) if proc.status == 0 => proc.stdout,
            _ => return Err(Unread),
        };
        let listed = String::from_utf8_lossy(&listed);
        let setting = |entry: &str| match entry.split_once('\n') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (entry.to_string(), None),
        };
        Ok(Settings(listed.split_terminator('\0').map(setting).collect()))
    }

    /// These, with url for origin's.
    fn with_origin(mut self, url: &str) -> Settings {
        self.0.push((format!("remote.{REMOTE}.url"), Some(url.to_string())));
        self
    }

    /// Whether any git may name a remote's URL, not only one that reaches a remote: in a partial clone each may fetch,
    /// and with transfer.credentialsInUrl, or a `url.<base>` setting without a value, each may complain of a URL.
    fn any_git_may_name_a_url(&self) -> bool {
        self.promisors().next().is_some()
            || self.0.iter().any(|(name, _)| name == "transfer.credentialsinurl")
            || self.rewrites().any(|(_, start)| start.is_none())
    }

    /// Whether a URL that git may use holds a login, or may: origin's, a remote's that a partial clone fetches from, a
    /// submodule's, which a fetch may go on to, the base of any `url.<base>` setting, and what such a setting makes of
    /// the others, whichever of several git would take.
    fn has_login(&self) -> bool {
        let of_submodules = self.0.iter().filter(|(name, _)| within(name, "submodule.", ".url").is_some());
        let urls: Vec<&str> = std::iter::once(REMOTE)
            .chain(self.promisors())
            .flat_map(|remote| self.remote_urls(remote))
            .chain(of_submodules.filter_map(|(_, url)| url.as_deref()))
            .collect();
        let rewritten = |(base, start): (&str, Option<&str>)| {
            let made = |url: &&str| start.and_then(|start| url.strip_prefix(start)).map(|rest| format!("{base}{rest}"));
            may_hold_login(base) || urls.iter().filter_map(made).any(|url| may_hold_login(&url))
        };
        urls.iter().any(|url| may_hold_login(url)) || self.rewrites().any(rewritten)
    }

    /// The URLs set for remote, to fetch from and to push to.
    fn remote_urls<'s>(&'s self, remote: &str) -> impl Iterator<Item = &'s str> {
        let names = ["url", "pushurl"].map(|kind| format!("remote.{remote}.{kind}"));
        self.0.iter().filter(move |(name, _)| names.contains(name)).filter_map(|(_, url)| url.as_deref())
    }

    /// The remotes a partial clone fetches what it lacks from; none in another clone.
    fn promisors(&self) -> impl Iterator<Item = &str> {
        self.0.iter().filter_map(|(name, value)| match name.as_str() {
            "extensions.partialclone" => value.as_deref(),
            name => within(name, "remote.", ".promisor").or_else(|| within(name, "remote.", ".partialclonefilter")),
        })
    }

    /// Each `url.<base>` setting: its base, and the start of a URL that it puts the base in place of.
    fn rewrites(&self) -> impl Iterator<Item = (&str, Option<&str>)> {
        self.0.iter().filter_map(|(name, start)| {
            let base = within(name, "url.", ".insteadof").or_else(|| within(name, "url.", ".pushinsteadof"))?;
            Some((base, start.as_deref()))
        })
    }
}

/// What name has between before and after, which it starts and ends with; None when it does not.
fn within<'n>(name: &'n str, before: &str, after: &str) -> Option<&'n str> {
    name.strip_prefix(before)?.strip_suffix(after)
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
