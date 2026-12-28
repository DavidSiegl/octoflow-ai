//! What a host's git says of the URLs it reaches origin by (crate::origin_urls), and what a failed git's words show
//! where one of them holds a login.

use super::process::Parents;
use super::{checked, command_text, git_argv, Completed, Host, DEFAULT_TIMEOUT};
use crate::constants::REMOTE;
use crate::error::OrchestratorError;
use crate::origin_failure::known_words;
use crate::origin_urls::{may_hold_login, OriginUrls};

/// What `git remote get-url` exits with for a remote there is none of; another failure, as outside a repository, has
/// another status.
const NO_SUCH_REMOTE: i32 = 2;
/// What git exits with where it opens no repository, as at any other fatal error.
const NO_REPOSITORY: i32 = 128;

/// The git commands that reach a remote in any clone; none of them asks whether a submodule changed.
const REACHING: [&str; 3] = ["fetch", "ls-remote", "push"];

/// Why a failed command's words are not shown whole: what follows "it may show a login: ".
const HAS_LOGIN: &str = "git has a URL that holds one, or may";
const URLS_UNREAD: &str = "the URLs that git's settings have could not be read";
const HAS_SUBMODULES: &str = "git may have gone on to a submodule, whose own URLs are not looked at";
const SUBMODULES_UNREAD: &str =
    "it could not be told whether git went on to a submodule, whose own URLs are not looked at";

/// What not to show of a failed command, and why.
struct Hidden {
    /// HAS_LOGIN, URLS_UNREAD, HAS_SUBMODULES or SUBMODULES_UNREAD.
    why: &'static str,
    /// Whether origin's own URLs are known and none of them may hold a login, and the words can be of no submodule's URL
    /// either, but for a submodule whose own URLs and settings were looked at and give no reason to leave words out.
    origin_shown: bool,
}

/// proc, argv run on host, a git in cwd or a script that runs git on the repository cwd is in, there or from another
/// directory, with its standard error as it may be shown and saved: where it failed and may have shown a login
/// (hidden), known_words's and a sentence that names shown as what to run by hand for the rest. shown is argv, or, of a
/// script that runs one git command to tell of, that command. A failure keeps git's words where the URLs looked at
/// could all be read and none may have a login; and where the command can have named no URL. Looked at are the
/// project's and, but for a command that reaches a remote (REACHING) or may go on to submodules
/// (Settings::may_go_on_to_submodules), those of each submodule in the index that is checked out. One that may go on to
/// submodules keeps git's words only where no submodule is in the index, nor in any commit that a ref, a HEAD or what
/// the command names reaches by the parents argv's git goes by (Parents::of): for a fetch, which a script runs, those
/// of the clone's grafts file.
pub(crate) fn hiding_logins<H: Host + ?Sized, T>(
    host: &H,
    cwd: &str,
    argv: &[&str],
    shown: &[&str],
    proc: Completed<T>,
) -> Completed<T> {
    if proc.status == 0 || proc.stderr.trim().is_empty() {
        return proc;
    }
    let args = match shown {
        ["git", "-C", _, args @ ..] => args,
        _ => &[],
    };
    match hidden(host, cwd, Parents::of(argv), args) {
        Some(hidden) => with_known_words(host, shown, proc, &hidden),
        None => proc,
    }
}

/// hiding_logins for argv, gh run in a repository made for it, whose origin is at url and whose settings are the user's
/// alone. Its standard output, which an error may show too, is hidden as well where it failed.
pub(super) fn hiding_logins_of<H: Host + ?Sized>(host: &H, url: &str, argv: &[&str], proc: Completed) -> Completed {
    if proc.status == 0 {
        return proc;
    }
    let origin_shown = !may_hold_login(url);
    // With url for origin's, as git applies the `url.<base>` settings to it once more there.
    let why = match Settings::read(host, "/", &[]).map(|settings| settings.with_origin(url)) {
        Ok(settings) if !settings.has_login() => return proc,
        Ok(_) => HAS_LOGIN,
        Err(Unread) => URLS_UNREAD,
    };
    let proc = match proc.stderr.trim() {
        "" => Completed { stderr: proc.stdout, stdout: String::new(), ..proc },
        _ => proc,
    };
    with_known_words(host, argv, proc, &Hidden { why, origin_shown })
}

/// proc, argv run on host, with what may be shown of it in place of its standard error.
fn with_known_words<H: Host + ?Sized, T>(host: &H, argv: &[&str], proc: Completed<T>, hidden: &Hidden) -> Completed<T> {
    let known = known_words(&proc.stderr, hidden.origin_shown);
    let left_out = if known.is_empty() { "what it said".to_string() } else { format!("{known}; the rest") };
    let on = host.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
    let (why, command) = (hidden.why, command_text(argv));
    let stderr =
        format!("{left_out} is left out, as it may show a login: {why}. To see it, run by hand{on}: {command}");
    Completed { stderr, ..proc }
}

/// What not to show of a failed git, run in cwd with args and going by parents, by the URLs hiding_logins looks at;
/// None when they give no reason to leave its words out. Of a script, args is empty, and any git may have been in it.
fn hidden<H: Host + ?Sized>(host: &H, cwd: &str, parents: Parents, args: &[&str]) -> Option<Hidden> {
    let pairs = args.as_chunks::<2>().0.iter().take_while(|pair| pair[0] == "-c").count();
    let (given, args) = args.split_at(2 * pairs);
    let command = args.first().copied().unwrap_or_default();
    let Ok(settings) = Settings::read(host, cwd, given) else {
        return Some(Hidden { why: URLS_UNREAD, origin_shown: false });
    };
    let by_submodules = || {
        if settings.may_go_on_to_submodules(args) {
            hidden_by_going_on(host, cwd, parents, &revisions(args))
        } else if REACHING.contains(&command) {
            None
        } else {
            hidden_by_submodules(host, cwd, parents, given)
        }
    };
    match hidden_by_repository(host, cwd, given, command, &settings) {
        Some(found) if found.origin_shown => Some(Hidden { origin_shown: by_submodules().is_none(), ..found }),
        None => by_submodules(),
        found => found,
    }
}

/// hidden for a failed git, run in cwd, that may have gone on to a submodule by an entry of it in the index or in a
/// commit, one that revisions reach by parents included.
fn hidden_by_going_on<H: Host + ?Sized>(host: &H, cwd: &str, parents: Parents, revisions: &[&str]) -> Option<Hidden> {
    let why = match has_submodules(host, cwd, parents, revisions) {
        Ok(false) => return None,
        Ok(true) => HAS_SUBMODULES,
        // It failed as the command did, before that went on.
        Err(Unread) if opens_no_repository(host, cwd) => return None,
        Err(Unread) => SUBMODULES_UNREAD,
    };
    Some(Hidden { why, origin_shown: false })
}

/// hidden for a failed git, run in cwd with the `-c <name>=<value>` pairs given and going by parents, by the submodules
/// of the checkout alone. Whatever git asks whether a submodule changed, as `add`, `commit`, `diff`, `status` and
/// `switch` do, runs a `git status` in it, which reads the URLs in the submodule's settings, and shows that one's words
/// among its own.
fn hidden_by_submodules<H: Host + ?Sized>(host: &H, cwd: &str, parents: Parents, given: &[&str]) -> Option<Hidden> {
    let Ok(submodules) = submodules_checked_out(host, cwd) else {
        return Some(Hidden { why: SUBMODULES_UNREAD, origin_shown: false });
    };
    let status = [given, &["status"]].concat();
    let found = submodules.iter().find_map(|submodule| hidden(host, submodule, parents, &status))?;
    // The words may be another submodule's, whose origin was not looked at.
    Some(Hidden { origin_shown: false, ..found })
}

/// hidden for a failed git command, run in cwd with the `-c <name>=<value>` pairs given, by the URLs of the repository
/// cwd is in, whose settings are settings; not by the submodules that git may have gone into.
fn hidden_by_repository<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    given: &[&str],
    command: &str,
    settings: &Settings,
) -> Option<Hidden> {
    if !REACHING.contains(&command) && !settings.any_git_may_name_a_url() {
        return None;
    }
    let origin = urls_of_origin(host, cwd, given);
    let origin_has_login = origin.as_ref().is_ok_and(|urls| urls.iter().any(|url| may_hold_login(url)));
    let why = if origin_has_login || settings.has_login() {
        HAS_LOGIN
    } else if origin.is_err() {
        // It failed as the command did, before either read a URL.
        if settings.stop_every_git() || opens_no_repository(host, cwd) {
            return None;
        }
        URLS_UNREAD
    } else {
        return None;
    };
    Some(Hidden { why, origin_shown: origin.is_ok() && !origin_has_login })
}

/// The URLs git fetches from origin by and pushes to it by in cwd, given the `-c <name>=<value>` pairs given, wherever
/// git has them from: its settings, or a file in .git/remotes or .git/branches. None of them where there is no origin.
fn urls_of_origin<H: Host + ?Sized>(host: &H, cwd: &str, given: &[&str]) -> Result<Vec<String>, Unread> {
    let mut urls = vec![];
    for kind in [&["--all"][..], &["--push", "--all"]] {
        let args = [given, &["remote", "get-url"], kind, &[REMOTE]].concat();
        // Not Host::git_run, whose failure would ask for these URLs again.
        match host.run_verbatim(&git_argv(cwd, &args), None, DEFAULT_TIMEOUT) {
            Ok(proc) if proc.status == NO_SUCH_REMOTE => return Ok(vec![]),
            Ok(proc) if proc.status == 0 => {
                urls.extend(String::from_utf8_lossy(&proc.stdout).split_terminator('\n').map(String::from));
            }
            _ => return Err(Unread),
        }
    }
    Ok(urls)
}

/// Whether git opens no repository in cwd, as where there is none or its owner is another user: a git there stops before
/// it reads a URL of one.
fn opens_no_repository<H: Host + ?Sized>(host: &H, cwd: &str) -> bool {
    let proc = host.run_verbatim(&git_argv(cwd, &["rev-parse", "--git-dir"]), None, DEFAULT_TIMEOUT);
    proc.is_ok_and(|proc| proc.status == NO_REPOSITORY)
}

/// Prints `some` when a submodule is in the index of the checkout $1 is in, or in any commit that a ref, a HEAD or one of
/// the revisions after $1 reaches, and `none` when there is none. What git goes on to a submodule by is its entry there,
/// of mode 160000, in the index or in a commit it works with; it needs no .gitmodules for it, and what is checked out may
/// show nothing.
///
/// It prints neither when it cannot tell, as in a clone that lacks trees, which are not fetched for it, or one that
/// lacks the commit of a ref. A revision that git resolves to no commit there is passed over, as no git goes anywhere
/// by it. Where $1 is in no working tree, as in a bare repository or in .git, git lists the whole index there. An index
/// that git cannot read is taken for an empty one, as no git goes on by it either; `git diff-tree`, which would stop at
/// it and needs none, is given a path that has none. A merge is compared with its first parent alone: what it has from
/// another is in a commit of that one's.
///
/// It is to run after in_sh of the Parents that the git it is asked for went by: by others it may miss a commit which
/// that one read, or stop at one which that one did not need.
pub(super) const ANY_SUBMODULE: &str = r#"top=$(git -C "$1" rev-parse --show-toplevel) ||
  { [ $? -eq 128 ] && top=$1; } || exit 1
cd -- "$top" && shift || exit 1
export GIT_NO_LAZY_FETCH=1
for name; do
  shift
  id=$(git rev-parse --verify --quiet "$name^{commit}" 2>/dev/null) && set -- "$@" "$id"
done
commits=$(git rev-list --all "$@" --) || exit 1
found=$({ { git ls-files --stage || [ $? -eq 128 ]; } && printf '%s\n' "$commits" |
  { export GIT_INDEX_FILE=/nonexistent/index; git diff-tree --stdin --no-commit-id --root -r --raw --no-renames \
    --diff-merges=first-parent --ignore-submodules=none; } || echo failed
} | grep -m1 -oE '^(:[0-7]+ )?:?160000 |^failed$')
case "$?$found" in 1) echo none ;; 0*160000*) echo some ;; esac"#;

/// Whether the project of the checkout cwd is in has a submodule that a git there may go on to: in the index, or in any
/// commit that a ref, a HEAD or one of revisions reaches by parents. Unread where the look failed or ran out of time.
fn has_submodules<H: Host + ?Sized>(host: &H, cwd: &str, parents: Parents, revisions: &[&str]) -> Result<bool, Unread> {
    let script = parents.in_sh() + ANY_SUBMODULE;
    let argv = [&["sh", "-c", &script, "_", cwd], revisions].concat();
    match host.run_verbatim(&argv, None, DEFAULT_TIMEOUT) {
        Ok(proc) if proc.stdout == b"none\n" => Ok(false),
        Ok(proc) if proc.stdout == b"some\n" => Ok(true),
        _ => Err(Unread),
    }
}

/// Prints the top level of each submodule that a `git status` in $1 goes into, but for those in a submodule, each ended by
/// a NUL. Prints none where git stops before it goes into one: where it opens no working tree in $1, or cannot read its
/// index.
///
/// It fails when it cannot tell, and where git gives another top level for a submodule than its directory, or opens it
/// only when told where its repository is, as `git status` tells it: what git then says there of its settings may not be
/// what the status went by. So each one printed is a directory below $1's top level.
pub(crate) const SUBMODULES_CHECKED_OUT: &str = r#"top=$(git -C "$1" rev-parse --show-toplevel) ||
  { [ $? -eq 128 ]; exit; }
cd -- "$top" || exit 1
{ git ls-files --stage -z || [ $? -eq 128 ] || printf 'failed\0'; } | xargs -0 sh -c 'top=$1; shift
for entry; do
  case $entry in "160000 "*) ;; failed) exit 1 ;; *) continue ;; esac
  path=${entry#*"$(printf "\t")"}
  GIT_DIR=.git git -C "$path" rev-parse --git-dir > /dev/null 2>&1 || { [ $? -eq 128 ] && continue; exit 1; }
  [ "$(git -C "$path" rev-parse --show-toplevel)" = "$top/$path" ] || exit 1
  printf "%s\0" "$top/$path"
done' _ "$top""#;

/// The top levels SUBMODULES_CHECKED_OUT prints for cwd. Unread where the look failed or ran out of time, or one is not
/// UTF-8.
fn submodules_checked_out<H: Host + ?Sized>(host: &H, cwd: &str) -> Result<Vec<String>, Unread> {
    match host.run_verbatim(&["sh", "-c", SUBMODULES_CHECKED_OUT, "_", cwd], None, DEFAULT_TIMEOUT) {
        Ok(proc) if proc.status == 0 => {
            let printed = String::from_utf8(proc.stdout).map_err(|_| Unread)?;
            Ok(printed.split_terminator('\0').map(String::from).collect())
        }
        _ => Err(Unread),
    }
}

/// What in args, a git command and its own, may name a commit, each without what git may have around a name: both ends of
/// a range, the source of a refspec, the commit of `<commit>^{tree}` or `<commit>:<path>`. No option is among them, nor
/// the message after a `-m` or a path after `--`; the rest may name nothing, as the command itself does. Each names a
/// commit to look at, and none one to leave out, as `^<commit>` and `<commit>..` do for `git rev-list`.
fn revisions<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let before = std::iter::once(&"").chain(args);
    let own = args.iter().zip(before).take_while(|(arg, _)| **arg != "--");
    let operands = own.filter(|(arg, before)| !arg.starts_with('-') && **before != "-m").map(|(arg, _)| arg);
    let names = operands.flat_map(|arg| arg.split("..")).flat_map(|end| end.split(['^', ':']));
    // A `.` is left of `...`, a `+` stands before a refspec that forces.
    names.map(|name| name.trim_start_matches(['.', '+'])).filter(|name| !name.is_empty()).collect()
}

/// That git did not tell what was asked of it.
#[derive(Debug, PartialEq)]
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

    /// Whether any git may name a remote's URL, not only one that reaches a remote: in a partial clone each may fetch,
    /// and with transfer.credentialsInUrl, or a `url.<base>` setting without a value, each may complain of a URL.
    fn any_git_may_name_a_url(&self) -> bool {
        self.promisors().next().is_some()
            || self.0.iter().any(|(name, _)| name == "transfer.credentialsinurl")
            || self.stop_every_git()
    }

    /// Whether a `url.<base>` setting has no value, at which every git that reads a remote's URL stops.
    fn stop_every_git(&self) -> bool {
        self.rewrites().any(|(_, start)| start.is_none())
    }

    /// Whether git, given args, a command and its own, may go on to the submodules of a project that has some, also to one
    /// that is not in the index or not checked out. A fetch may, though fetch.recurseSubmodules may tell it not to, and
    /// whatever merges, as it compares the commits that both sides have of a submodule: `merge`, `merge-tree`, and a `log`
    /// that merges again to show what a merge changed. Any other may, but for `ls-remote`, where a setting that can tell it
    /// to is there, at any value. A fetch or a push that stops before it reaches a remote (stop_every_git) does not.
    /// A diff's patch would by diff.submodule, which git_diff overrides.
    fn may_go_on_to_submodules(&self, args: &[&str]) -> bool {
        let set = |sought: &str| self.0.iter().any(|(name, _)| name == sought);
        match args.first().copied().unwrap_or_default() {
            "ls-remote" => false,
            "fetch" | "push" if self.stop_every_git() => false,
            "fetch" | "merge" | "merge-tree" => true,
            "log" if args.contains(&"--diff-merges=remerge") => true,
            "push" if set("push.recursesubmodules") => true,
            _ => set("submodule.recurse"),
        }
    }

    /// These, with url for origin's.
    fn with_origin(mut self, url: &str) -> Settings {
        self.0.push((format!("remote.{REMOTE}.url"), Some(url.to_string())));
        self
    }

    /// Whether a URL that is set here for git to use holds a login, or may: origin's, a remote's that a partial clone
    /// fetches from, the base of any `url.<base>` setting, and what such a setting makes of the others, whichever of
    /// several git would take.
    fn has_login(&self) -> bool {
        let urls: Vec<&str> =
            std::iter::once(REMOTE).chain(self.promisors()).flat_map(|remote| self.remote_urls(remote)).collect();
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
