//! Origin's URLs as real git gives them to a Host, a change of them between two reads, and what a Host says of a
//! failure to reach them.
//!
//! Not here: what is kept and shown of a URL (crate::origin_urls' tests); when a run compares them (crate::workflow's
//! tests, origin_changed.rs).

use super::*;
use crate::host::scan::tests::NO_PARENTS;
use crate::host::tests::{
    commit_partial_submodule, environment, host_refused_by_ssh, host_with_tools, put, refusing_server, tool, Repo,
};
use crate::host::{
    conflicting_files, git_diff, git_status, holds_nothing, sh_over_paths, working_tree, GhError, ProcessHost, Scanned,
};
use crate::interrupt::Interrupt;
use crate::origin_failure::origin_unreachable;
use crate::test_support::TempDir;
use crate::worktree_include::listed_files;

/// A repository whose origin is at url.
fn with_origin(url: &str) -> Repo {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["remote", "add", "origin", url]);
    repo
}

fn urls(repo: &Repo) -> OriginUrls {
    repo.host.origin_urls(&repo.path).unwrap().expect("an origin")
}

#[test]
fn a_url_that_ends_in_a_carriage_return_is_another_and_told_so() {
    let repo = with_origin("/srv/r.git");
    let saved = urls(&repo);
    repo.git(&["remote", "set-url", "origin", "/srv/r.git\r"]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    assert!(message.contains("\nfetch URL: /srv/r.git\\r; when the run started: /srv/r.git\n"), "{message}");
}

#[test]
fn only_a_push_url_that_is_a_relative_path_is_resolved_and_against_the_top_level() {
    let repo = Repo::new(&[("sub/a.txt", "a\n")]);
    repo.git(&["remote", "add", "origin", "/unused"]);
    let top = repo.git(&["rev-parse", "--show-toplevel"]).trim().to_string();
    let sub = format!("{}/sub", repo.path);
    let setting = |url: &str| {
        repo.git(&["remote", "set-url", "origin", url]);
        worktree_push_setting(&repo.host, &urls(&repo), &sub).unwrap()
    };
    for url in ["../origin.git", "origin.git", "./a:b/origin.git"] {
        assert_eq!(setting(url), Some(format!("remote.origin.pushurl={top}/{url}")));
    }
    for url in ["/srv/origin.git", "git@github.com:o/r.git", "https://github.com/o/r.git", "file:///srv/origin.git"] {
        assert_eq!(setting(url), None, "{url}");
    }
}

/// A relative push URL is made absolute for a push from a worktree, which insteadOf then rewrites in its own right.
#[test]
fn a_change_of_where_a_worktree_pushes_alone_is_told() {
    let repo = with_origin("../outside/origin.git");
    let saved = urls(&repo);
    let there = format!("{}/../outside/origin.git", repo.path);
    let relative = ["../outside/origin.git".to_string()];
    let expected = OriginUrls::new(&relative, &relative).with_worktree_push(std::slice::from_ref(&there));
    assert_eq!(saved, expected);
    repo.git(&["config", "url./srv/other.git.insteadOf", &there]);
    let message = saved.changed_to(Some(&urls(&repo)), &repo.path).expect("a change").0;
    let told = format!("\npush URL from a worktree: /srv/other.git; when the run started: {there}\n");
    assert!(message.contains(&told) && !message.contains("\nfetch URL"), "{message}");
}

#[test]
fn a_change_is_told_by_the_urls_that_differ_without_a_login() {
    let repo = with_origin("https://user:s3-cret@h.example/o/r.git");
    let saved = urls(&repo);
    let told = |repo: &Repo| {
        let now = repo.host.origin_urls(&repo.path).unwrap();
        saved.changed_to(now.as_ref(), &repo.path).expect("a change").0
    };
    repo.git(&["remote", "set-url", "--push", "origin", "https://user:s3-cret@p.example/o/r.git"]);
    let message = told(&repo);
    let push = "\npush URL: https://p.example/o/r.git; when the run started: https://h.example/o/r.git\n";
    assert!(message.contains(push) && !message.contains("\nfetch URL"), "{message}");
    assert!(message.contains(&repo.path) && message.contains("resume the run"), "{message}");
    assert!(!message.contains("s3-cret") && !message.contains("user:"), "{message}");

    repo.git(&["remote", "remove", "origin"]);
    let message = told(&repo);
    assert!(message.contains("\nfetch URL: none; when the run started: https://h.example/o/r.git\n"), "{message}");
}

#[test]
fn a_repository_without_an_origin_has_no_urls_and_a_directory_without_one_is_an_error() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    assert_eq!(repo.host.origin_urls(&repo.path), Ok(None));
    assert!(repo.host.origin_urls(&repo.outside).is_err());
}

/// What no error may hold: logins and pieces of them. The end of `p@ss`, which git takes for part of the host, and
/// localhost, which stands in with_logins for the start of a login that git, curl or ssh takes for the host.
///
/// An error names its command, with a commit's id and a temporary path, which are other ones in every run. So whatever a
/// test here says an error lacks must be a text that neither can hold: not hexadecimal alone, nor up to six letters and
/// digits, as a TempDir's name ends in six random ones.
const SECRETS: [&str; 6] = ["t0-ken", "s3-cret", "ss@", "localhost", "cret@", "zzzzzzzz"];

/// Assert that e, the error of case, says why, said, and holds none of SECRETS.
fn assert_without_a_login(e: &str, said: &str, case: &str) {
    assert!(SECRETS.iter().all(|secret| !e.contains(secret)), "{case}: {e}");
    assert!(e.contains(said), "{case}: {e}");
    assert!(e.contains("is left out, as it may show a login"), "{case}: {e}");
}

/// Every error of the Host's own calls that reach origin, in repo, each with what it was doing.
fn errors_of_reaching_origin(repo: &Repo) -> Vec<(&'static str, String)> {
    let (host, cwd) = (&repo.host, &repo.path);
    vec![
        ("fetch", host.fetch(cwd, "main").unwrap_err().0),
        ("ls-remote", host.remote_branch_commit(cwd, "main").unwrap_err().0),
        ("default branch", host.origin_default_branch(cwd).unwrap_err().0),
        ("push", host.git(cwd, &["push", "--quiet", REMOTE, "HEAD:refs/heads/x"]).unwrap_err().0),
        ("delete", host.delete_remote_branch_at(cwd, "x", repo.base()).unwrap_err().0),
    ]
}

/// assert_without_a_login for every call that reaches origin in repo.
fn assert_refused_without_a_login(repo: &Repo, said: &str, case: &str) {
    for (doing, e) in errors_of_reaching_origin(repo) {
        assert_without_a_login(&e, said, &format!("{case}, {doing}"));
    }
}

/// A repository with a commit whose origin's login is refused (host_refused_by_ssh); the TempDir holds its ssh.
fn refused(url: &str) -> (TempDir, Repo) {
    let bin = TempDir::new();
    let repo = Repo::with_host(&[("a.txt", "a\n")], host_refused_by_ssh(&bin.path()));
    repo.git(&["remote", "add", "origin", url]);
    (bin, repo)
}

/// URLs with a login, each beside what the error still says is wrong.
fn with_logins() -> Vec<(String, &'static str)> {
    let server = refusing_server();
    let port = server.rsplit(':').next().expect("a port");
    let (no_password, no_user, failed) = ("could not read Password", "could not read Username", "unable to access");
    let denied = "Permission denied; the rest";
    let mut cases = vec![
        (format!("http://t0-ken@{server}/o/r.git"), no_password),
        (format!("http://u:p@ss@{server}/r.git"), failed),
        (format!("http://localhost:{port}/cret@h/r.git"), no_user),
    ];
    cases.extend(
        [
            ("https://user:s3-cret/r.git", failed),
            ("https://user:s3-cret/r@x.git", failed),
            ("https://user:s3-cret/x@127.0.0.1/r.git", failed),
            ("http://localhost:1?t0-ken@127.0.0.1/r.git", failed),
            ("http://localhost:1#t0-ken@127.0.0.1/r.git", failed),
            ("http://localhost:1/cret@h.example/r.git\r", failed),
            ("ssh://user:s3-cret@h.example/r.git", denied),
            ("ssh://user:p@ss@h.example/r.git", denied),
            ("ssh://user:s3-cret/r.git", denied),
            ("ssh://localhost/cret@h.example/r.git", denied),
            ("git://user:s3-cret@127.0.0.1:1/r.git", "what it said"),
            ("git://localhost:1/cret@h.example/r.git", "Connection refused"),
        ]
        .map(|(url, said)| (url.to_string(), said)),
    );
    cases
}

#[test]
fn no_error_of_reaching_origin_holds_a_login_of_its_url() {
    for (url, said) in with_logins() {
        let (_bin, repo) = refused(&url);
        assert_refused_without_a_login(&repo, said, &url);
    }
}

#[test]
fn no_error_of_reaching_origin_holds_a_login_of_a_setting() {
    for (url, said) in with_logins() {
        let (_bin, repo) = refused("short:r");
        repo.git(&["config", &format!("url.{url}.insteadOf"), "short:r"]);
        assert_refused_without_a_login(&repo, said, &url);
    }
}

#[test]
fn no_error_of_a_push_holds_a_login_of_where_it_goes() {
    for (url, said) in with_logins() {
        for (name, value) in [("remote.origin.pushurl", &*url), (&format!("url.{url}.pushInsteadOf"), "/nowhere")] {
            let (_bin, repo) = refused("/nowhere");
            repo.git(&["config", name, value]);
            let errors = errors_of_reaching_origin(&repo);
            for (doing, e) in errors.iter().filter(|(doing, _)| ["push", "delete"].contains(doing)) {
                assert_without_a_login(e, said, &format!("{url}, {name}, {doing}"));
            }
        }
    }
}

/// The start and the rest of a login may stand on either side of what a `url.<base>` setting puts together.
#[test]
fn no_error_holds_a_login_that_a_setting_and_the_url_make_together() {
    let (_bin, repo) = refused("short:s3-cret@h.example/r.git");
    repo.git(&["config", "url.ssh://user:.insteadOf", "short:"]);
    assert_refused_without_a_login(&repo, "Permission denied", "ssh");
}

/// OpenSSH cuts a long host name short and writes a byte outside ASCII in octal; the ssh here does as it does.
#[test]
fn no_error_holds_a_login_that_ssh_writes_in_a_form_of_its_own() {
    let long = format!("ssh://user:{}/r.git", "z".repeat(180));
    let ssh = "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\nwhile [ $# -gt 2 ]; do shift; done\n\
               host=$(printf %.95s \"$1\" | LC_ALL=C sed 's/\\xe4/\\\\344/g')\n\
               printf 'ssh: Could not resolve hostname %s: Name or service not known\\n' \"$host\" >&2\nexit 255\n";
    for url in [long.as_bytes(), b"ssh://user:s\xe4cret/r.git"] {
        let bin = TempDir::new();
        let repo = Repo::with_host(&[("a.txt", "a\n")], host_refused_by_ssh(&bin.path()));
        tool(&bin.path(), "ssh", ssh);
        let config = format!("{}/.git/config", repo.path);
        let settings = [&std::fs::read(&config).unwrap(), &b"[remote \"origin\"]\n\turl = "[..], url, b"\n"].concat();
        std::fs::write(&config, settings).unwrap();
        for (doing, e) in errors_of_reaching_origin(&repo) {
            assert_without_a_login(&e, "Could not resolve host; the rest", doing);
            assert!(!e.contains("\\344"), "{doing}: {e}");
        }
    }
}

/// A push from a linked worktree of a checkout with a relative origin has its URL from `-c`, which insteadOf rewrites.
#[test]
fn no_error_of_a_push_from_a_worktree_holds_a_login() {
    let (_bin, repo) = refused("../x.git");
    let url = format!("http://t0-ken@{}/x.git", refusing_server());
    repo.git(&["config", &format!("url.{url}.insteadOf"), &format!("{}/../x.git", repo.path)]);
    let worktree = format!("{}/worktree", repo.outside);
    repo.git(&["worktree", "add", "--quiet", "--detach", &worktree]);
    let relative = ["../x.git".to_string()];
    let origin = OriginUrls::new(&relative, &relative);
    let setting = worktree_push_setting(&repo.host, &origin, &repo.path).unwrap().expect("a relative URL");
    let e = repo.host.git(&worktree, &["-c", &setting, "push", REMOTE, "HEAD:refs/heads/x"]).unwrap_err();
    assert_without_a_login(&e.0, "could not read Password", "push");
}

/// Settings with which git names a URL in words of its own, or none of its commands runs.
#[test]
fn no_error_holds_a_login_that_git_complains_of() {
    let url = format!("http://t0-ken:s3-cret@{}/r.git", refusing_server());
    for (judged, said) in [("warn", "uses plaintext credentials"), ("die", "uses plaintext credentials")] {
        let (_bin, repo) = refused(&url);
        repo.git(&["config", "transfer.credentialsInUrl", judged]);
        assert_refused_without_a_login(&repo, said, judged);
        if judged == "die" {
            assert_without_a_login(&repo.host.origin_urls(&repo.path).unwrap_err().0, said, "reading the URLs");
        }
    }
    let (_bin, repo) = refused("/nowhere");
    put(&format!("{}/.git/config", repo.path), "[url \"https://t0-ken@h.example/\"]\n\tinsteadOf\n");
    assert_refused_without_a_login(&repo, "missing value for", "no value");
    let e = repo.host.origin_urls(&repo.path).unwrap_err();
    assert_without_a_login(&e.0, "missing value for", "reading the URLs");
}

/// A clone without its files' contents of a repository with a.txt, changed once, and d/.gitignore; its origin, set
/// after it was made, refuses the login. It has checked out a.txt alone. Its path, and its first commit.
fn partial_clone(repo: &Repo) -> (String, String) {
    let source = Repo::new(&[("a.txt", "a\n"), ("d/.gitignore", "x\n")]);
    source.commit(&[("a.txt", "b\n")], "change");
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = format!("{}/partial", repo.outside);
    let url = format!("file://{}", source.path);
    let args = ["clone", "--quiet", "--no-checkout", "--filter=blob:none", &url, &clone];
    repo.host.git(&repo.outside, &args).unwrap();
    let origin = format!("http://t0-ken@{}/r.git", refusing_server());
    for args in [
        &["sparse-checkout", "set", "--no-cone", "/a.txt"][..],
        &["checkout", "--quiet"],
        &["remote", "set-url", "origin", &origin],
    ] {
        repo.host.git(&clone, args).unwrap();
    }
    (clone, source.base().to_string())
}

/// Any git of a partial clone fetches what it lacks, one in a script and the one before a scan (FETCH_MISSING) too.
#[test]
fn no_error_of_a_partial_clones_fetch_holds_a_login() {
    let (_bin, repo) = refused("/nowhere");
    let (clone, base) = partial_clone(&repo);
    put(&format!("{clone}/d/new"), "new\n");
    let report = format!("{}/report.json", repo.outside);
    let lacked = "HEAD~:a.txt";
    let over_paths = r#"cd -- "$1" && xargs -0 git clean -fdq --"#;
    for (doing, e) in [
        ("scan", repo.host.scan_secrets(&clone, "HEAD", &base, Scanned::SinceBase, &report).unwrap_err()),
        ("show", repo.host.git(&clone, &["show", lacked]).unwrap_err()),
        ("show, verbatim", repo.host.git_verbatim(&clone, &["show", lacked]).unwrap_err()),
        ("restore", repo.host.restore(&clone, "HEAD~", &["a.txt".to_string()]).unwrap_err()),
        ("clean", sh_over_paths(&repo.host, &clone, over_paths, &["d/new"]).unwrap_err()),
        ("include", listed_files(&repo.host, &clone, b"new\n", "HEAD").map(|_| ()).unwrap_err()),
    ] {
        assert_without_a_login(&e.0, "could not read Password", doing);
    }
}

/// A Host whose git fails with said, but lists the settings as the real one does, unless settings_read is false. The
/// TempDir holds that git.
fn host_whose_git_says(said: &str, settings_read: bool) -> (TempDir, ProcessHost) {
    let found = std::process::Command::new("sh").args(["-c", "command -v git"]).output().expect("sh");
    let git = String::from_utf8(found.stdout).expect("git's path");
    let list = if settings_read { format!("exec {} \"$@\"", git.trim()) } else { "exit 128".to_string() };
    let bin = TempDir::new();
    let script =
        format!("#!/bin/sh\ncase \" $* \" in *' config --null --list '*) {list};; esac\necho '{said}' >&2\nexit 128\n");
    tool(&bin.path(), "git", &script);
    let host = host_with_tools(&bin.path());
    (bin, host)
}

#[test]
fn nothing_of_words_nobody_knows_is_shown_where_a_url_has_a_login() {
    let repo = with_origin("https://user:s3-cret@h.example/r.git");
    let (_bin, host) = host_whose_git_says("frobnicate terc-3s flummox 73:33:2d:63", true);
    let e = host.fetch(&repo.path, "main").unwrap_err().0;
    let shown = "failed: what it said is left out, as it may show a login: git has a URL that holds one, or \
                 may. To see it, run by hand: git -C ";
    assert!(e.contains(shown), "{e}");
    assert!(["frobnicate", "terc-3s", "flummox", "73:33:2d:63"].iter().all(|word| !e.contains(word)), "{e}");
}

#[test]
fn an_outage_is_told_where_the_urls_cannot_be_read() {
    let repo = with_origin("https://user:s3-cret@h.example/r.git");
    for (said, outage) in [
        ("fatal: unable to access s3-cret: Could not resolve host: s3-cret", true),
        ("fatal: unable to access s3-cret: The requested URL returned error: 403", false),
    ] {
        let (_bin, host) = host_whose_git_says(said, false);
        let e = host.fetch(&repo.path, "main").unwrap_err();
        assert_without_a_login(&e.0, "could not be read", said);
        assert_eq!(origin_unreachable(&e), outage, "{e}");
    }
}

/// ssh's own exit status, 255, tells nothing of who wrote: the git there may have, before the connection dropped.
#[test]
fn no_error_of_a_connection_that_drops_holds_a_login() {
    let bin = TempDir::new();
    tool(&bin.path(), "ssh", "#!/bin/sh\necho 'fatal: unable to access http://t0-ken@h/' >&2\nexit 255\n");
    let host = host_with_tools(&bin.path()).over_ssh("remote-host");
    let e = host.git(&bin.path(), &["fetch", REMOTE]).unwrap_err();
    assert_without_a_login(&e.0, "unable to access", "fetch");
}

/// The project's machine cannot be reached, so neither can the settings of its git.
#[test]
fn an_error_of_a_machine_that_cannot_be_reached_says_so_and_names_the_command() {
    let bin = TempDir::new();
    let ssh = "#!/bin/sh\necho 'ssh: connect to host box port 22: Network is unreachable' >&2\nexit 255\n";
    tool(&bin.path(), "ssh", ssh);
    let host = host_with_tools(&bin.path()).over_ssh("box");
    let e = host.git("/p", &["status"]).unwrap_err().0;
    assert!(e.contains("Network is unreachable") && e.contains("connect to host"), "{e}");
    assert!(e.ends_with("To see it, run by hand on box: git -C /p status"), "{e}");
}

/// git takes a path for a submodule's URL only when told that it may.
const LOCAL: [&str; 2] = ["-c", "protocol.file.allow=always"];

/// A project with a submodule at lib, and its clone, whose submodule has an origin of its own that refuses its login.
struct WithSubmodule {
    library: Repo,
    source: Repo,
    /// Its host makes and reads the clone.
    repo: Repo,
    clone: String,
    _bin: TempDir,
}

impl WithSubmodule {
    fn new() -> WithSubmodule {
        let (library, source) = (Repo::new(&[("l.txt", "l\n")]), Repo::new(&[("a.txt", "a\n")]));
        source.git(&["branch", "without"]);
        source.git(&[&LOCAL[..], &["submodule", "--quiet", "add", &library.path, "lib"]].concat());
        source.commit(&[], "a submodule");
        let (bin, repo) = refused("/nowhere");
        let clone = format!("{}/clone", repo.outside);
        let args = [&LOCAL[..], &["clone", "--quiet", "--recurse-submodules", &source.path, &clone]].concat();
        repo.host.git(&repo.outside, &args).unwrap();
        let origin = format!("http://t0-ken@{}/lib.git", refusing_server());
        repo.host.git(&format!("{clone}/lib"), &["remote", "set-url", "origin", &origin]).unwrap();
        WithSubmodule { library, source, repo, clone, _bin: bin }
    }

    /// git args in the clone.
    fn git(&self, args: &[&str]) {
        self.repo.host.git(&self.clone, args).unwrap();
    }

    /// The error of a fetch of a commit that has the submodule at a new one, whose l.txt is text.
    fn fetch_a_change(&self, text: &str) -> String {
        self.library.commit(&[("l.txt", text)], "a change");
        self.source.git(&[&LOCAL[..], &["submodule", "--quiet", "update", "--remote"]].concat());
        self.source.commit(&[], "the submodule's change");
        self.repo.host.fetch(&self.clone, "main").unwrap_err().0
    }
}

/// A fetch goes on to a submodule by the URL in the submodule's own settings, which the project's do not have.
#[test]
fn no_error_of_a_fetch_that_goes_on_to_a_submodule_holds_a_login() {
    let project = WithSubmodule::new();
    let assert_hidden = |text: &str, case: &str| {
        assert_without_a_login(&project.fetch_a_change(text), "could not read Password", case);
    };
    assert_hidden("m\n", "checked out");
    project.git(&["config", "--remove-section", "submodule.lib"]);
    assert_hidden("n\n", "without settings");
    // Nothing of it is left in the checkout, but its repository is, and submodule.active, which the clone has set.
    project.git(&["submodule", "--quiet", "deinit", "--force", "lib"]);
    project.git(&["switch", "--quiet", "--create", "without", "origin/without"]);
    assert_hidden("o\n", "not checked out");
}

/// A submodule whose repository is in the checkout, which has no entry of it in its index.
#[test]
fn no_error_of_a_fetch_that_goes_on_to_a_clone_in_the_checkout_holds_a_login() {
    let project = WithSubmodule::new();
    project.git(&["submodule", "--quiet", "deinit", "--force", "lib"]);
    project.git(&["switch", "--quiet", "--create", "without", "origin/without"]);
    let lib = format!("{}/lib", project.clone);
    // Out of the git directory, where git would keep it.
    std::fs::remove_dir_all(format!("{}/.git/modules", project.clone)).unwrap();
    project
        .repo
        .host
        .git(&project.clone, &[&LOCAL[..], &["clone", "--quiet", &project.library.path, "lib"]].concat())
        .unwrap();
    let origin = format!("http://t0-ken@{}/lib.git", refusing_server());
    project.repo.host.git(&lib, &["remote", "set-url", "origin", &origin]).unwrap();
    put(&format!("{}/.gitmodules", project.clone), "[submodule \"lib\"]\n\tpath = lib\n\turl = /nowhere\n");
    assert_without_a_login(&project.fetch_a_change("m\n"), "could not read Password", "a clone in the checkout");
}

/// Half of the submodule's removal by hand: its directory is still there, and HEAD alone still has the rest.
#[test]
fn no_error_of_a_fetch_amid_a_submodules_removal_holds_a_login() {
    let project = WithSubmodule::new();
    let lib = format!("{}/lib", project.clone);
    // As `git submodule add` leaves a clone that was there before: with its repository in it.
    std::fs::remove_file(format!("{lib}/.git")).unwrap();
    std::fs::rename(format!("{}/.git/modules/lib", project.clone), format!("{lib}/.git")).unwrap();
    std::fs::remove_dir(format!("{}/.git/modules", project.clone)).unwrap();
    project.git(&["config", "--file", "lib/.git/config", "--unset", "core.worktree"]);
    project.git(&["rm", "--quiet", "--cached", "lib", ".gitmodules"]);
    std::fs::remove_file(format!("{}/.gitmodules", project.clone)).unwrap();
    assert_without_a_login(&project.fetch_a_change("m\n"), "could not read Password", "amid the removal");
}

/// Give repo a new bare repository as its origin, which has its main; returns that one's path.
fn with_an_origin_of_its_own(repo: &Repo) -> String {
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["init", "--quiet", "--bare", "-b", "main", &origin]);
    repo.git(&["remote", "set-url", "origin", &origin]);
    repo.git(&["push", "--quiet", REMOTE, "main"]);
    origin
}

/// A repository with a clone at lib, whose origin refuses its login, and that no .gitmodules names; its own origin
/// takes what is pushed.
fn with_a_clone_at_lib() -> (TempDir, Repo) {
    let (bin, repo) = refused("/nowhere");
    with_an_origin_of_its_own(&repo);
    let library = Repo::new(&[("l.txt", "l\n")]);
    repo.git(&["clone", "--quiet", &library.path, "lib"]);
    let lib = format!("{}/lib", repo.path);
    let refusing = format!("http://t0-ken@{}/lib.git", refusing_server());
    for args in
        [&["remote", "set-url", "origin", &refusing][..], &["config", "user.name", "t"], &["config", "user.email", "t"]]
    {
        repo.host.git(&lib, args).unwrap();
    }
    put(&format!("{lib}/l.txt"), "m\n");
    repo.host.git(&lib, &["commit", "--quiet", "--all", "-m", "a change that its origin lacks"]).unwrap();
    (bin, repo)
}

/// git goes on by the commits it pushes: neither the checkout nor the index shows the submodule, nor, in the end, a ref.
#[test]
fn no_error_of_a_push_that_goes_on_to_a_submodule_holds_a_login() {
    for (name, value) in [("push.recurseSubmodules", "on-demand"), ("submodule.recurse", "true")] {
        let (_bin, repo) = with_a_clone_at_lib();
        repo.git(&["config", name, value]);
        repo.git(&["switch", "--quiet", "--create", "work"]);
        // git goes on by a branch's name only where the submodule has one of that name.
        repo.git(&["-C", "lib", "branch", "work"]);
        repo.commit(&[], "a submodule");
        repo.git(&["rm", "--quiet", "--cached", "lib"]);
        repo.git(&["commit", "--quiet", "-m", "without it"]);
        let push = |to: &str, src: &str| {
            let refspec = format!("{src}:refs/heads/work");
            repo.host.git(&repo.path, &["push", "--quiet", to, &refspec]).unwrap_err().0
        };
        assert_without_a_login(&push(REMOTE, "work"), "could not read Password", name);
        // And by a commit only where it pushes to a URL.
        let commit = format!("{}^{{commit}}", repo.git(&["rev-parse", "HEAD"]).trim());
        repo.git(&["switch", "--quiet", "main"]);
        repo.git(&["branch", "--quiet", "-D", "work"]);
        let origin = format!("{}/origin.git", repo.outside);
        assert_without_a_login(&push(&origin, &commit), "could not read Password", &format!("{name}, on no ref"));
    }
}

/// The submodule is in the index alone, in no commit.
#[test]
fn no_error_of_a_fetch_that_goes_on_by_the_index_holds_a_login() {
    let (_bin, repo) = with_a_clone_at_lib();
    repo.git(&["add", "lib"]);
    repo.git(&["config", "fetch.recurseSubmodules", "true"]);
    let e = repo.host.fetch(&repo.path, "main").unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "in the index");
}

/// In each clone the submodule is in one place alone that the look must not miss: in the index, or in commits, which
/// the checkout does not show.
#[test]
fn a_submodule_is_found_wherever_the_clone_has_one() {
    let new = || {
        let repo = Repo::new(&[("sub/a.txt", "a\n")]);
        repo.commit(
            &[(".gitmodules", "[submodule \"lib\"]\n\tpath = lib\n\turl = ../lib\n\tignore = all\n")],
            "ignored",
        );
        assert_eq!(has_submodules(&repo.host, &repo.path, Parents::AsMade, &[]), Ok(false), "none yet");
        repo
    };
    let add = |repo: &Repo| repo.git(&["update-index", "--add", "--cacheinfo", "160000", repo.base(), "lib"]);
    let commit = |repo: &Repo, message: &str| repo.git(&["commit", "--quiet", "--allow-empty", "-m", message]);

    let repo = new();
    add(&repo);
    // As the shell of an SSH host may have it; what the engine starts here never does.
    let literal = ["env", "GIT_LITERAL_PATHSPECS=1", "sh", "-c", ANY_SUBMODULE, "_", &repo.path];
    let look = repo.host.run_verbatim(&literal, None, DEFAULT_TIMEOUT).unwrap();
    assert_eq!(look.stdout, b"some\n", "in the index, with literal pathspecs");
    assert_eq!(
        has_submodules(&repo.host, &format!("{}/sub", repo.path), Parents::AsMade, &[]),
        Ok(true),
        "in the index, seen from a subdirectory"
    );
    assert_eq!(
        has_submodules(&repo.host, &format!("{}/.git", repo.path), Parents::AsMade, &[]),
        Ok(true),
        "in the index, seen from .git"
    );

    let repo = new();
    repo.git(&["switch", "--quiet", "--orphan", "other"]);
    add(&repo);
    commit(&repo, "the first");
    repo.git(&["switch", "--quiet", "main"]);
    assert_eq!(has_submodules(&repo.host, &repo.path, Parents::AsMade, &[]), Ok(true), "in a first commit");
    let bare = format!("{}/bare.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &bare]);
    assert_eq!(has_submodules(&repo.host, &bare, Parents::AsMade, &[]), Ok(true), "in a bare repository");

    let repo = new();
    repo.git(&["switch", "--quiet", "--create", "other"]);
    commit(&repo, "one side");
    repo.git(&["switch", "--quiet", "main"]);
    commit(&repo, "the other side");
    repo.git(&["switch", "--quiet", "other"]);
    repo.git(&["merge", "--quiet", "--no-commit", "--no-ff", "main"]);
    add(&repo);
    commit(&repo, "the merge");
    repo.git(&["switch", "--quiet", "main"]);
    assert_eq!(
        has_submodules(&repo.host, &repo.path, Parents::AsMade, &[]),
        Ok(true),
        "in a merge, and in neither of its parents"
    );

    // The commit that drops the submodule has no parents by what the clone keeps beside its commits.
    let cut_off = ["grafts", "commit-graph"].map(|by| {
        let repo = new();
        add(&repo);
        commit(&repo, "with it");
        repo.git(&["rm", "--quiet", "--cached", "lib"]);
        commit(&repo, "without it");
        let without = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
        commit(&repo, "on top of it");
        if by == "grafts" {
            repo.put(".git/info/grafts", &format!("{without}\n"));
        } else {
            repo.git(&["-c", "core.commitGraph=true", "commit-graph", "write", "--reachable"]);
            let graph = format!("{}/.git/objects/info/commit-graph", repo.path);
            repo.host.check(&["python3", "-c", NO_PARENTS, &graph, &without], None, 60).unwrap();
        }
        let list = "git -C \"$1\" rev-list --all 2>/dev/null";
        let by_it = repo.host.check(&["sh", "-c", list, "_", &repo.path], None, 60).unwrap();
        assert_eq!(by_it.lines().skip(1).collect::<Vec<_>>(), [&without], "{by}");
        (by, has_submodules(&repo.host, &repo.path, Parents::AsMade, &[]))
    });
    assert_eq!(cut_off, [("grafts", Ok(true)), ("commit-graph", Ok(true))]);
}

/// A fetch goes by the clone's grafts file, here to commits that no ref reaches: from the one it brings to one that
/// moved the submodule.
#[test]
fn a_fetch_that_goes_on_by_a_grafts_file_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo, library) = with_a_partial_clone_at_lib(&url);
    commit_a_move_of_lib(&repo, &library, "m\n");
    let joined = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["submodule", "--quiet", "absorbgitdirs"]);
    repo.git(&["reset", "--quiet", "--hard", repo.base()]);
    let origin = with_an_origin_of_its_own(&repo);
    let tree = format!("{}^{{tree}}", repo.base());
    // The origin has none of the identity Repo sets, nor need the machine have one.
    let author = ["-C", &origin, "-c", "user.name=t", "-c", "user.email=t@example.com"];
    let new = repo.git(&[&author[..], &["commit-tree", &tree, "-p", repo.base(), "-m", "new"]].concat());
    let new = new.trim();
    repo.git(&["-C", &origin, "update-ref", "refs/heads/main", new]);
    repo.put(".git/info/grafts", &format!("{new} {joined}\n"));
    let e = repo.host.fetch(&repo.path, "main").unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "fetch");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// The clone no longer has what its grafts file cuts off, which a fetch does not miss.
#[test]
fn an_error_of_a_fetch_is_gits_own_where_a_grafts_file_cuts_off_what_is_gone() {
    let (_bin, repo) = refused("/nowhere");
    let gone = repo.base().to_string();
    let first = repo.commit(&[("a.txt", "b\n")], "the first by the grafts file");
    repo.commit(&[("a.txt", "c\n")], "on top of it");
    with_an_origin_of_its_own(&repo);
    repo.put(".git/info/grafts", &format!("{first}\n"));
    // By the grafts file, as no git of the engine's own would.
    let prune = "cd -- \"$1\" && git reflog expire --expire=now --all && git prune --expire=now";
    repo.host.check(&["sh", "-c", prune, "_", &repo.path], None, DEFAULT_TIMEOUT).unwrap();
    assert_ne!(repo.host.git_run(&repo.path, &["cat-file", "-e", &gone], DEFAULT_TIMEOUT).unwrap().status, 0);
    let e = repo.host.fetch(&repo.path, "nosuch").unwrap_err().0;
    assert!(e.contains("couldn't find remote ref refs/heads/nosuch") && !e.contains("left out"), "{e}");
}

/// The `git log` before a scan runs from a script as a fetch does, but goes by the parents the commits were made with.
#[test]
fn a_scan_that_goes_past_a_grafts_file_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = with_lib_moved_on_both_sides(&url);
    let merged = repo.git(&["commit-tree", "main^{tree}", "-p", "main", "-p", "upstream", "-m", "merged"]);
    repo.git(&["rm", "--quiet", "--cached", "lib"]);
    let tree = repo.git(&["write-tree"]);
    let without = repo.git(&["commit-tree", tree.trim(), "-p", merged.trim(), "-m", "without it"]);
    lose(&repo, "upstream:c.txt");
    repo.git(&["branch", "--quiet", "-D", "upstream"]);
    repo.git(&["update-ref", "refs/heads/main", without.trim()]);
    repo.put(".git/info/grafts", &without);
    repo.git(&["config", "remote.origin.promisor", "true"]);
    let report = format!("{}/report.json", repo.outside);
    let scan = repo.host.scan_secrets(&repo.path, "HEAD", repo.base(), Scanned::SinceBase, &report);
    let e = scan.unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "scan");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// `git rev-list` would leave out what a range starts at, and all before it.
#[test]
fn what_a_command_names_is_looked_at_whole() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    repo.git(&["update-index", "--add", "--cacheinfo", "160000", repo.base(), "lib"]);
    let tree = repo.git(&["write-tree"]);
    let with_one = repo.git(&["commit-tree", tree.trim(), "-p", "HEAD", "-m", "a submodule"]);
    repo.git(&["read-tree", "HEAD"]);
    let c = with_one.trim();
    let named = |arg: &str| {
        has_submodules(&repo.host, &repo.path, Parents::AsMade, &revisions(&["a-command", "--option", arg]))
    };
    let (with, with_two) = (format!("--with={c}"), format!("--with=HEAD:{c}"));
    for arg in ["HEAD", "a message: it..", "--", "[", "gone:lib", "main@{u}", "main@{99}", &with, &with_two] {
        assert_eq!(named(arg), Ok(false), "{arg}");
    }
    for args in [["commit", "-m", c], ["diff", "--", c]] {
        assert_eq!(has_submodules(&repo.host, &repo.path, Parents::AsMade, &revisions(&args)), Ok(false), "{args:?}");
    }
    for arg in [
        c,
        &format!("{c}..HEAD"),
        &format!("HEAD...{c}"),
        &format!("^{c}"),
        &format!("{c}^!"),
        &format!("{c}^{{commit}}:refs/heads/x"),
        &format!("+{c}:refs/heads/x"),
        &format!("{c}:a.txt"),
    ] {
        assert_eq!(named(arg), Ok(true), "{arg}");
    }
}

/// Its trees are origin's to give, which the look does not ask, so it cannot tell.
#[test]
fn a_look_for_submodules_reaches_no_origin() {
    let source = Repo::new(&[("a.txt", "a\n")]);
    source.git(&["config", "uploadpack.allowFilter", "true"]);
    let clone = format!("{}/clone", source.outside);
    let url = format!("file://{}", source.path);
    source.git(&["clone", "--quiet", "--no-checkout", "--filter=tree:0", &url, &clone]);
    let lacking = || source.host.git(&clone, &["rev-list", "--objects", "--all", "--missing=print"]).unwrap();
    let before = lacking();
    assert!(before.contains('?'), "{before}");
    assert_eq!(has_submodules(&source.host, &clone, Parents::AsMade, &[]), Err(Unread));
    assert_eq!(lacking(), before);
    source.git(&["-C", &clone, "remote", "set-url", "origin", "/nowhere"]);
    let e = source.host.fetch(&clone, "main").unwrap_err().0;
    assert!(e.contains(SUBMODULES_UNREAD) && !e.contains(HAS_SUBMODULES), "{e}");
}

#[test]
fn a_git_that_goes_on_to_no_submodule_says_why_it_was_refused() {
    let project = WithSubmodule::new();
    let hook = "#!/bin/sh\necho 'GH006: Protected branch update failed' >&2\nexit 1\n";
    tool(&format!("{}/.git/hooks", project.source.path), "pre-receive", hook);
    let (host, clone) = (&project.repo.host, &project.clone);
    let push = || host.git(clone, &["push", "--quiet", REMOTE, "HEAD:refs/heads/x"]).unwrap_err().0;
    let e = push();
    assert!(e.contains("GH006: Protected branch update failed") && !e.contains("left out"), "{e}");
    project.git(&["config", "push.recurseSubmodules", "on-demand"]);
    let e = push();
    assert!(e.contains("remote rejected") && e.contains(HAS_SUBMODULES) && !e.contains("GH006:"), "{e}");

    project.git(&["remote", "set-url", "origin", "/nowhere"]);
    let e = host.remote_branch_commit(clone, "main").unwrap_err().0;
    assert!(e.contains("'/nowhere' does not appear to be a git repository") && !e.contains("left out"), "{e}");
}

/// Make a clone at path in repo, without its files' contents, of a repository whose latest commit removes a file, and
/// stage it as a submodule at the commit its HEAD is at, so that any git which asks whether it changed runs a status in
/// it. That status, for which it is left as a soft reset and a new file leave it, needs the removed file, so it fetches
/// from origin, which is at url then.
fn add_partial_submodule(repo: &Repo, path: &str, url: &str) {
    let library = Repo::new(&[("l.txt", "l\n"), ("old.txt", "old\n")]);
    library.git(&["rm", "--quiet", "old.txt"]);
    library.commit(&[], "without old.txt");
    library.git(&["config", "uploadpack.allowFilter", "true"]);
    repo.git(&["clone", "--quiet", "--filter=blob:none", &format!("file://{}", library.path), path]);
    repo.git(&["-C", path, "remote", "set-url", "origin", url]);
    repo.git(&["-C", path, "reset", "--quiet", "--soft", "HEAD~"]);
    put(&format!("{}/{path}/new.txt", repo.path), "new\n");
    repo.git(&["-C", path, "add", "new.txt"]);
    let (parent, name) = path.rsplit_once('/').unwrap_or((".", path));
    repo.git(&["-C", parent, "add", name]);
}

/// The errors of each `git status` of the engine's in cwd.
fn errors_of_status(repo: &Repo, cwd: &str) -> [String; 2] {
    [git_status(&repo.host, cwd).unwrap_err().0, holds_nothing(&repo.host, cwd).unwrap_err().0]
}

/// git runs a status of its own in each submodule, by the submodule's own settings.
#[test]
fn a_status_is_judged_by_the_settings_of_each_submodule_it_goes_into() {
    let refusing = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = refused("/nowhere");
    repo.commit(&[("sub/b.txt", "b\n")], "a directory");
    add_partial_submodule(&repo, "a lib", &refusing);
    for cwd in [repo.path.clone(), format!("{}/sub", repo.path)] {
        for e in errors_of_status(&repo, &cwd) {
            assert_without_a_login(&e, "could not read Password", &cwd);
        }
    }
    // The project is a partial clone too, whose own origin has no login.
    repo.git(&["config", "remote.origin.promisor", "true"]);
    for e in errors_of_status(&repo, &repo.path) {
        assert_without_a_login(&e, "could not read Password", "a partial project");
    }
}

#[test]
fn a_status_is_judged_by_the_settings_of_a_submodules_submodule() {
    let refusing = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = refused("/nowhere");
    let middle = Repo::new(&[("m.txt", "m\n")]);
    repo.git(&["clone", "--quiet", &middle.path, "middle"]);
    add_partial_submodule(&repo, "middle/lib", &refusing);
    repo.git(&["add", "middle"]);
    for e in errors_of_status(&repo, &repo.path) {
        assert_without_a_login(&e, "could not read Password", "nested");
    }
}

/// The errors of the engine's other commands that have git run a status in a submodule, and of its script that does, in
/// repo, each with what it was doing.
fn errors_of_asking_whether_a_submodule_changed(repo: &Repo) -> Vec<(&'static str, String)> {
    let (host, cwd) = (&repo.host, &repo.path);
    let commit = ["commit", "--quiet", "-m", "a submodule"];
    vec![
        ("add", host.git(cwd, &["add", "--all"]).unwrap_err().0),
        ("switch", host.git(cwd, &["switch", "-c", "other", "HEAD"]).unwrap_err().0),
        ("diff", git_diff(host, cwd, &["--name-only", "-z", "--diff-filter=U"]).unwrap_err().0),
        ("a script", working_tree(host, cwd).unwrap_err().0),
        // The first has the submodule to commit; git asks whether it changed once there is nothing else to.
        ("commit", host.git(cwd, &commit).and_then(|_| host.git(cwd, &commit)).unwrap_err().0),
    ]
}

#[test]
fn every_command_that_asks_whether_a_submodule_changed_is_judged_by_its_settings() {
    let server = refusing_server();
    let (_bin, repo) = refused("/nowhere");
    add_partial_submodule(&repo, "lib", &format!("http://t0-ken@{server}/lib.git"));
    for (doing, e) in errors_of_asking_whether_a_submodule_changed(&repo) {
        assert_without_a_login(&e, "could not read Password", doing);
    }

    let (_bin, repo) = refused("/nowhere");
    add_partial_submodule(&repo, "lib", &format!("http://{server}/lib.git"));
    for (doing, e) in errors_of_asking_whether_a_submodule_changed(&repo) {
        assert!(e.contains("failed in submodule lib") && !e.contains("left out"), "{doing}: {e}");
    }
}

/// As `git submodule` leaves one: its repository is in the project's, whose settings of it name its working tree.
#[test]
fn a_submodule_whose_repository_is_in_the_projects_is_judged_by_its_settings() {
    let server = refusing_server();
    for (login, said) in [("t0-ken@", "is left out"), ("", "failed in submodule lib")] {
        let (_bin, repo) = refused("/nowhere");
        add_partial_submodule(&repo, "lib", &format!("http://{login}{server}/lib.git"));
        put(&format!("{}/.gitmodules", repo.path), "[submodule \"lib\"]\n\tpath = lib\n\turl = /nowhere\n");
        repo.git(&["submodule", "--quiet", "absorbgitdirs"]);
        assert!(std::fs::metadata(format!("{}/lib/.git", repo.path)).unwrap().is_file());
        for e in errors_of_status(&repo, &repo.path) {
            assert!(e.contains(said) && !e.contains("t0-ken"), "{e}");
            assert_eq!(e.contains("left out"), !login.is_empty(), "{e}");
        }
    }
}

/// git goes into the submodule that the commit has, though neither the index nor the checkout shows one.
#[test]
fn a_reset_that_may_go_into_a_submodule_of_its_commit_says_so_in_place_of_gits_words() {
    let (_bin, repo) = refused("/nowhere");
    let tree = format!("{}/worktree", repo.outside);
    repo.git(&["worktree", "add", "--quiet", "--detach", &tree]);
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let commit = commit_partial_submodule(&repo, &tree, &url);
    // On no ref, as a pull request's head may be once its branch moved on.
    repo.git(&["update-ref", "refs/heads/main", repo.base()]);
    repo.git(&["read-tree", "HEAD"]);
    let reset = || repo.host.git(&tree, &["reset", "--quiet", "--hard", &commit]);
    repo.git(&["config", "submodule.recurse", "true"]);
    let e = reset().unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "reset");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
    repo.git(&["config", "--unset", "submodule.recurse"]);
    reset().unwrap();
}

/// A repository with a submodule at lib, whose origin is at url: a clone that lacks its files' contents, unchanged all the
/// same, as its one file is written by hand. The library it is a clone of, too, and the TempDir that holds the
/// repository's ssh.
fn with_a_partial_clone_at_lib(url: &str) -> (TempDir, Repo, Repo) {
    let library = Repo::new(&[("l.txt", "l\n")]);
    library.git(&["config", "uploadpack.allowFilter", "true"]);
    let (bin, repo) = refused("/nowhere");
    let from = format!("file://{}", library.path);
    repo.git(&["clone", "--quiet", "--no-checkout", "--filter=blob:none", &from, "lib"]);
    repo.git(&["-C", "lib", "read-tree", "HEAD"]);
    repo.put("lib/l.txt", "l\n");
    repo.git(&["-C", "lib", "update-index", "--refresh"]);
    repo.git(&["-C", "lib", "remote", "set-url", "origin", url]);
    repo.git(&["config", "submodule.lib.active", "true"]);
    repo.commit(&[(".gitmodules", "[submodule \"lib\"]\n\tpath = lib\n\turl = /nowhere\n")], "a submodule");
    (bin, repo, library)
}

/// The branch checked out has the submodule's directory and no entry of it; git tries the one of the branch it goes to
/// before it writes the index.
#[test]
fn a_switch_that_may_go_into_a_submodule_of_its_commit_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo, library) = with_a_partial_clone_at_lib(&url);
    commit_a_move_of_lib(&repo, &library, "m\n");
    let commit = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["switch", "--quiet", "--create", "without"]);
    repo.git(&["rm", "--quiet", "--cached", "lib"]);
    repo.git(&["commit", "--quiet", "-m", "without it"]);
    repo.git(&["config", "submodule.recurse", "true"]);
    for args in [&["switch", "--quiet", "main"][..], &["switch", "-c", "other", &commit]] {
        let e = repo.host.git(&repo.path, args).unwrap_err().0;
        assert_without_a_login(&e, "could not read Password", &format!("{args:?}"));
        assert!(e.contains(HAS_SUBMODULES), "{e}");
        assert_eq!(repo.git(&["ls-files", "lib"]), "");
    }
}

/// What is merged removed the submodule, so the index has none by the time the conflict in another file ends the merge.
#[test]
fn an_abort_of_a_merge_that_may_go_into_a_submodule_of_head_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo, _library) = with_a_partial_clone_at_lib(&url);
    repo.git(&["switch", "--quiet", "--create", "upstream"]);
    repo.git(&["rm", "--quiet", "--cached", "lib"]);
    repo.put("a.txt", "theirs\n");
    repo.git(&["add", "a.txt"]);
    repo.git(&["commit", "--quiet", "-m", "without it"]);
    let upstream = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["switch", "--quiet", "main"]);
    repo.put("a.txt", "ours\n");
    repo.git(&["commit", "--quiet", "-m", "ours", "a.txt"]);
    repo.git(&["config", "submodule.recurse", "true"]);
    let e = repo.host.merge_upstream(&repo.path, "upstream", &upstream).map(|_| ()).unwrap_err().0;
    assert!(e.contains("merge --abort"), "{e}");
    assert_without_a_login(&e, "could not read Password", "abort");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// Move the submodule that with_a_partial_clone_at_lib made in repo to a commit that its clone lacks, whose l.txt is text,
/// and commit that.
fn commit_a_move_of_lib(repo: &Repo, library: &Repo, text: &str) {
    let newer = library.commit(&[("l.txt", text)], "a change");
    repo.git(&["update-index", "--cacheinfo", "160000", &newer, "lib"]);
    repo.git(&["commit", "--quiet", "-m", "the submodule's change"]);
}

/// with_a_partial_clone_at_lib's repository, without the library, where main, which is checked out, and upstream each moved
/// the submodule to a commit that its clone lacks. Each changed another line of c.txt too, and upstream added new.txt.
/// The submodule is not checked out.
fn with_lib_moved_on_both_sides(url: &str) -> (TempDir, Repo) {
    let (bin, repo, library) = with_a_partial_clone_at_lib(url);
    repo.commit(&[("c.txt", "1\n2\n3\n4\n5\n")], "a file");
    repo.git(&["submodule", "--quiet", "absorbgitdirs"]);
    repo.git(&["switch", "--quiet", "--create", "upstream"]);
    put(&format!("{}/c.txt", repo.path), "theirs\n2\n3\n4\n5\n");
    put(&format!("{}/new.txt", repo.path), "theirs\n");
    repo.git(&["add", "c.txt", "new.txt"]);
    commit_a_move_of_lib(&repo, &library, "m\n");
    repo.git(&["switch", "--quiet", "main"]);
    put(&format!("{}/c.txt", repo.path), "1\n2\n3\n4\nours\n");
    repo.git(&["add", "c.txt"]);
    commit_a_move_of_lib(&repo, &library, "n\n");
    std::fs::remove_dir_all(format!("{}/lib", repo.path)).unwrap();
    std::fs::create_dir(format!("{}/lib", repo.path)).unwrap();
    (bin, repo)
}

/// Delete the object that name, as `<commit>:<path>`, names in repo, so that a git that reads it fails.
fn lose(repo: &Repo, name: &str) {
    let id = repo.git(&["rev-parse", name]);
    let (dir, file) = id.trim().split_at(2);
    std::fs::remove_file(format!("{}/.git/objects/{dir}/{file}", repo.path)).unwrap();
}

/// git compares the submodule's commits of both sides in its repository, though it is not checked out and
/// submodule.recurse is not set; an untracked file is what the merge fails by.
#[test]
fn a_merge_that_may_go_into_a_submodule_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = with_lib_moved_on_both_sides(&url);
    let upstream = repo.git(&["rev-parse", "upstream"]).trim().to_string();
    repo.put("new.txt", "in the way\n");
    let e = repo.host.merge_upstream(&repo.path, "upstream", &upstream).map(|_| ()).unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "merge");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// A file that git merges after the submodule is what each fails by: git's merges go through the paths from the last.
#[test]
fn a_merge_that_touches_no_checkout_says_so_too() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = with_lib_moved_on_both_sides(&url);
    let merged = repo.git(&["commit-tree", "main^{tree}", "-p", "main", "-p", "upstream", "-m", "merged"]);
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["init", "--quiet", "--bare", "-b", "main", &origin]);
    repo.git(&["remote", "set-url", "origin", &origin]);
    repo.git(&["push", "--quiet", "--no-recurse-submodules", "origin", "main", "upstream"]);
    lose(&repo, "upstream:c.txt");
    let Err(GhError::Failed(e)) = conflicting_files(&repo.host, &repo.path, "main", "upstream") else {
        panic!("the merge did not fail");
    };
    assert_without_a_login(&e.0, "could not read Password", "merge-tree");
    assert!(e.0.contains("merge-tree") && e.0.contains(HAS_SUBMODULES), "{e}");

    // Only in a partial clone does a scan have git merge first.
    repo.git(&["remote", "set-url", "origin", "/nowhere"]);
    repo.git(&["config", "remote.origin.promisor", "true"]);
    let report = format!("{}/report.json", repo.outside);
    let scan = repo.host.scan_secrets(&repo.path, merged.trim(), "main", Scanned::SinceBase, &report);
    let e = scan.unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "scan");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// The user's diff.submodule would have git look for the commits in the submodule's repository. A lost file is what the
/// diff fails by, after that.
#[test]
fn a_diff_goes_into_no_submodule_whatever_the_users_settings() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo) = with_lib_moved_on_both_sides(&url);
    let diff = |paths: &[&str]| git_diff(&repo.host, &repo.path, &[&["main", "upstream", "--"], paths].concat());
    let of_lib = diff(&["lib"]).unwrap();
    assert!(String::from_utf8_lossy(&of_lib).contains("\n+Subproject commit "));
    lose(&repo, "upstream:new.txt");
    for format in ["log", "diff"] {
        repo.git(&["config", "diff.submodule", format]);
        assert_eq!(diff(&["lib"]).unwrap(), of_lib, "{format}");
        let e = diff(&["lib", "new.txt"]).unwrap_err().0;
        assert!(e.contains("unable to read") && !e.contains("t0-ken"), "{format}: {e}");
    }
}

/// With submodule.propagateBranches git makes the branch in each submodule of the commit it starts at, too.
#[test]
fn a_branch_that_may_go_into_a_submodule_of_its_commit_says_so_in_place_of_gits_words() {
    let url = format!("http://t0-ken@{}/lib.git", refusing_server());
    let (_bin, repo, library) = with_a_partial_clone_at_lib(&url);
    commit_a_move_of_lib(&repo, &library, "m\n");
    let commit = repo.git(&["rev-parse", "HEAD"]).trim().to_string();
    repo.git(&["submodule", "--quiet", "absorbgitdirs"]);
    repo.git(&["reset", "--quiet", "--hard", repo.base()]);
    repo.git(&["update-ref", "refs/remotes/origin/work", &commit]);
    repo.git(&["config", "submodule.recurse", "true"]);
    repo.git(&["config", "submodule.propagateBranches", "true"]);
    let args = ["branch", "--quiet", "work", "refs/remotes/origin/work"];
    let e = repo.host.git(&repo.path, &args).unwrap_err().0;
    assert_without_a_login(&e, "could not read Password", "branch");
    assert!(e.contains(HAS_SUBMODULES), "{e}");
}

/// Assert that the error of each git in repo, by its args, says what stands beside them, in words of git's own.
fn assert_gits_own(repo: &Repo, cases: &[(&[&str], &str)]) {
    for (args, said) in cases {
        let e = repo.host.git(&repo.path, args).unwrap_err().0;
        assert!(e.contains(said) && !e.contains("left out"), "{args:?}: {e}");
    }
}

/// The project's origin has a login, which none of these names.
#[test]
fn an_error_in_a_project_that_never_had_a_submodule_is_gits_own_with_submodule_recurse_set() {
    let (_bin, repo) = refused("https://user:s3-cret@h.example/r.git");
    // The name of a directory too.
    repo.git(&["switch", "--quiet", "--create", "docs"]);
    repo.commit(&[("docs/d.txt", "d\n"), ("a.txt", "b\n")], "docs");
    repo.git(&["switch", "--quiet", "main"]);
    repo.put("docs/mine.txt", "mine\n");
    repo.put("a.txt", "mine\n");
    repo.git(&["config", "submodule.recurse", "true"]);
    assert_gits_own(
        &repo,
        &[
            (&["reset", "--quiet", "--hard", "gone"], "ambiguous argument 'gone'"),
            (&["switch", "--quiet", "gone"], "invalid reference: gone"),
            (&["switch", "--quiet", "docs"], "would be overwritten by checkout"),
            (&["switch", "-c", "main", "HEAD"], "a branch named 'main' already exists"),
            (&["merge", "--quiet", "-m", "a message", "gone"], "gone - not something we can merge"),
            (&["merge", "--quiet", "-m", "a message", "docs"], "would be overwritten by merge"),
            (&["merge", "--abort"], "There is no merge to abort"),
            (&["branch", "--quiet", "main", "docs"], "a branch named 'main' already exists"),
            (&["rev-parse", "--verify", "gone"], "Needed a single revision"),
        ],
    );
    put(&format!("{}/.git/index", repo.path), "no index");
    assert_gits_own(
        &repo,
        &[(&["status"], "index file"), (&["reset", "--quiet", "--merge", "refs/heads/docs"], "index file")],
    );
}

#[test]
fn an_error_of_a_git_that_goes_into_no_submodule_is_gits_own_without_submodule_recurse() {
    let (_bin, repo) = refused("https://user:s3-cret@h.example/r.git");
    repo.git(&["update-index", "--add", "--cacheinfo", "160000", repo.base(), "lib"]);
    assert_gits_own(
        &repo,
        &[
            (&["reset", "--quiet", "--hard", "gone"], "ambiguous argument 'gone'"),
            (&["switch", "--quiet", "gone"], "invalid reference: gone"),
            (&["branch", "--quiet", "main", "HEAD"], "a branch named 'main' already exists"),
        ],
    );
}

/// Neither the words of a commit's message nor a directory without a working tree keeps the look from telling that there
/// is no submodule.
#[test]
fn an_error_is_gits_own_whatever_a_message_names_and_where_nothing_is_checked_out() {
    let (_bin, repo) = refused("https://user:s3-cret@h.example/r.git");
    repo.git(&["config", "submodule.recurse", "true"]);
    let hook = format!("{}/.git/hooks/pre-commit", repo.path);
    tool(&format!("{}/.git/hooks", repo.path), "pre-commit", "#!/bin/sh\necho 'lint failed: a' >&2\nexit 1\n");
    repo.put("a.txt", "b\n");
    repo.git(&["add", "a.txt"]);
    for title in ["Show the upstream for main@{u}", "main@{99}", "HEAD@{push}"] {
        assert_gits_own(&repo, &[(&["commit", "--quiet", "-m", title, "-m", "note"], "lint failed: a")]);
    }
    std::fs::remove_file(hook).unwrap();
    assert_gits_own(&repo, &[(&["rev-parse", "--verify", "main@{99}"], "log for 'main' only has")]);

    let bare = format!("{}/bare.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &bare]);
    repo.host.git(&bare, &["config", "submodule.recurse", "true"]).unwrap();
    for dir in [bare, format!("{}/.git", repo.path), format!("{}/.git/refs", repo.path)] {
        let e = repo.host.git(&dir, &["rev-parse", "--show-toplevel"]).unwrap_err().0;
        assert!(e.contains("must be run in a work tree"), "{dir}: {e}");
    }
}

/// With submodule.recurse set, as for every other git, but this one goes into none.
#[test]
fn an_error_of_ls_remote_is_gits_own_in_a_project_with_a_submodule() {
    let (_bin, repo) = refused("/nowhere");
    repo.git(&["update-index", "--add", "--cacheinfo", "160000", repo.base(), "lib"]);
    repo.git(&["config", "submodule.recurse", "true"]);
    assert_gits_own(&repo, &[(&["ls-remote", "origin"], "'/nowhere' does not appear to be a git repository")]);
}

/// A repository whose ssh is refused as `t0-kengit@github.com`, as it writes a password that ends in `git` before a host
/// that is github.com; its origin is at /nowhere. The TempDir holds its ssh.
fn refused_with_git_at_github() -> (TempDir, Repo) {
    let ssh_says =
        "#!/bin/sh\n[ \"$1\" = -G ] && exit 1\necho 't0-kengit@github.com: Permission denied' >&2\nexit 255\n";
    let (bin, repo) = refused("/nowhere");
    tool(&bin.path(), "ssh", ssh_says);
    (bin, repo)
}

/// The setting for another URL gives a reason of the project's own to leave words out.
#[test]
fn words_that_may_be_of_a_submodules_origin_are_not_taken_for_those_of_the_projects() {
    for own_reason in [false, true] {
        let (_bin, repo) = refused_with_git_at_github();
        let origin = format!("{}/origin.git", repo.outside);
        repo.git(&["init", "--quiet", "--bare", "-b", "main", &origin]);
        repo.git(&["remote", "set-url", "origin", &origin]);
        repo.git(&["push", "--quiet", REMOTE, "main"]);
        let library = Repo::new(&[("l.txt", "l\n")]);
        repo.git(&["clone", "--quiet", &library.path, "lib"]);
        repo.git(&[
            "-C",
            "lib",
            "-c",
            "user.name=t",
            "-c",
            "user.email=t",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "m",
        ]);
        repo.git(&["-C", "lib", "remote", "set-url", "origin", "ssh://user:t0-kengit@github.com/lib.git"]);
        repo.commit(&[], "a submodule");
        if own_reason {
            repo.git(&["config", "url.https://u:s3-cret@h.example/.insteadOf", "short:"]);
        }
        repo.git(&["config", "submodule.recurse", "true"]);
        let fetch = repo.host.fetch(&repo.path, "main").unwrap_err().0;
        repo.git(&["config", "push.recurseSubmodules", "on-demand"]);
        let push = repo.host.git(&repo.path, &["push", "--quiet", REMOTE, "main:refs/heads/main"]).unwrap_err().0;
        for (doing, e) in [("fetch", fetch), ("push", push)] {
            let case = format!("{doing}, a reason of its own: {own_reason}");
            assert_without_a_login(&e, "Permission denied", &case);
            assert!(!e.contains("git@github.com"), "{case}: {e}");
        }
    }
}

/// Also where the login of another URL has the rest left out, and what is shown is picked from the words known.
#[test]
fn a_project_without_submodules_still_sees_github_as_ssh_names_it() {
    let (_bin, repo) = refused("git@github.com:o/r.git");
    for own_reason in [false, true] {
        if own_reason {
            repo.git(&["config", "url.https://u:s3-cret@h.example/.insteadOf", "short:"]);
        }
        for (doing, e) in errors_of_reaching_origin(&repo) {
            assert!(e.contains("git@github.com") && e.contains("left out") == own_reason, "{doing}: {e}");
        }
    }
}

/// A login may end in `git`, before a host that is github.com.
#[test]
fn a_projects_own_reason_to_leave_words_out_tells_nothing_of_a_submodules_origin() {
    let (_bin, repo) = refused_with_git_at_github();
    add_partial_submodule(&repo, "lib", "ssh://user:t0-kengit@github.com/lib.git");
    repo.git(&["config", "remote.origin.promisor", "true"]);
    repo.git(&["config", "url.https://u:s3-cret@h.example/.insteadOf", "short:"]);
    for e in errors_of_status(&repo, &repo.path) {
        assert_without_a_login(&e, "Permission denied", "a project with a reason of its own");
        assert!(!e.contains("git@github.com"), "{e}");
    }
}

/// One whose top level git gives as another directory: which submodules there are in it is not looked for.
#[test]
fn a_status_whose_submodule_cannot_be_looked_at_gives_that_as_the_reason() {
    let server = refusing_server();
    for login in ["t0-ken@", ""] {
        let (_bin, repo) = refused("/nowhere");
        add_partial_submodule(&repo, "lib", &format!("http://{login}{server}/lib.git"));
        let elsewhere = format!("{}/elsewhere", repo.outside);
        std::fs::create_dir(&elsewhere).unwrap();
        put(&format!("{elsewhere}/new.txt"), "new\n");
        repo.git(&["-C", "lib", "config", "core.worktree", &elsewhere]);
        for e in errors_of_status(&repo, &repo.path) {
            assert_without_a_login(&e, SUBMODULES_UNREAD, &format!("a working tree elsewhere, login {login:?}"));
            assert!(e.contains("To see it, run by hand: git -C "), "{e}");
        }
    }
}

#[test]
fn an_error_of_a_status_where_no_url_has_a_login_is_gits_own() {
    let assert_gits_own = |repo: &Repo, said: &str| {
        for e in errors_of_status(repo, &repo.path) {
            assert!(e.contains(said) && !e.contains("left out"), "{e}");
        }
    };
    let server = refusing_server();
    let (_bin, repo) = refused("/nowhere");
    add_partial_submodule(&repo, "lib", &format!("http://{server}/lib.git"));
    assert_gits_own(&repo, &format!("could not read Username for 'http://{server}'"));
    assert_gits_own(&repo, "failed in submodule lib");

    // One that is not checked out, whose directory git would take for the project's, is no submodule to go into.
    std::fs::remove_dir_all(format!("{}/lib", repo.path)).unwrap();
    std::fs::create_dir(format!("{}/lib", repo.path)).unwrap();
    add_partial_submodule(&repo, "other", &format!("http://{server}/other.git"));
    assert_gits_own(&repo, "failed in submodule other");

    std::fs::remove_dir_all(format!("{}/other/.git", repo.path)).unwrap();
    put(&format!("{}/other/.git", repo.path), "gitdir: /nowhere\n");
    assert_gits_own(&repo, "not a git repository: /nowhere");

    put(&format!("{}/.git/index", repo.path), "no index");
    assert_gits_own(&repo, "index file");
}

/// `clone --recurse-submodules` sets submodule.active in a project without a submodule too.
#[test]
fn a_project_that_never_had_a_submodule_is_told_why_it_was_refused() {
    let (_bin, repo) = refused("/nowhere");
    for (name, value) in
        [("submodule.active", "."), ("submodule.recurse", "true"), ("push.recurseSubmodules", "on-demand")]
    {
        repo.git(&["config", name, value]);
    }
    let (host, cwd) = (&repo.host, &repo.path);
    for e in [
        host.fetch(cwd, "main").unwrap_err().0,
        host.fetch(cwd, "no-local-branch").unwrap_err().0,
        host.git(cwd, &["push", "--quiet", REMOTE, "HEAD:refs/heads/x"]).unwrap_err().0,
        host.delete_remote_branch_at(cwd, "x", repo.base()).unwrap_err().0,
    ] {
        assert!(e.contains("'/nowhere' does not appear to be a git repository") && !e.contains("left out"), "{e}");
    }
}

/// git stops before it reads a URL, and says what to do.
#[test]
fn an_error_of_a_repository_that_git_refuses_is_gits_own() {
    let repo = with_origin("/nowhere");
    let settings = format!("{}/gitconfig", repo.outside);
    put(&settings, "[transfer]\n\tcredentialsInUrl = die\n");
    let set = [("GIT_CONFIG_GLOBAL", &*settings), ("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")];
    let host = ProcessHost::in_environment(environment(None, &set).into_iter(), &Interrupt::new());
    for e in [host.git(&repo.path, &["status"]).unwrap_err(), host.fetch(&repo.path, "main").unwrap_err()] {
        assert!(e.0.contains("git config --global --add safe.directory") && !e.0.contains("left out"), "{e}");
    }
}

/// Where the settings have no URL to fetch from, git takes it from a file, a push URL beside it or not.
#[test]
fn no_error_holds_a_login_of_a_url_that_is_in_no_setting() {
    for push_url in [None, Some("/nowhere")] {
        let (_bin, repo) = refused("/nowhere");
        repo.git(&["remote", "remove", "origin"]);
        put(
            &format!("{}/.git/remotes/origin", repo.path),
            &format!("URL: http://t0-ken@{}/r.git\n", refusing_server()),
        );
        if let Some(url) = push_url {
            repo.git(&["config", "remote.origin.pushurl", url]);
        }
        let e = repo.host.fetch(&repo.path, "main").unwrap_err().0;
        assert_without_a_login(&e, "could not read Password", &format!("{push_url:?}"));
    }
    // A git that reaches no origin names it too, for the branch's upstream.
    let (_bin, repo) = refused("/nowhere");
    repo.git(&["remote", "remove", "origin"]);
    put(&format!("{}/.git/remotes/origin", repo.path), "URL: http://t0-ken:pass@127.0.0.1:1/r.git\n");
    for (name, value) in
        [("transfer.credentialsInUrl", "die"), ("branch.main.remote", REMOTE), ("branch.main.merge", "refs/heads/main")]
    {
        repo.git(&["config", name, value]);
    }
    let e = repo.host.git(&repo.path, &["status"]).unwrap_err().0;
    assert_without_a_login(&e, "uses plaintext credentials", "status");
}

#[test]
fn an_error_where_no_url_has_a_login_is_gits_own() {
    let server = refusing_server();
    for (url, said) in [
        ("git@h.example:o/r.git", "git@h.example: Permission denied (publickey,password).\nfatal: Could not read"),
        ("ssh://git@h.example/o/r@2.git", "git@h.example: Permission denied (publickey,password).\nfatal: Could"),
        ("ssh://me@h.example/r.git", "me@h.example: Permission denied (publickey,password).\nfatal: Could"),
        (&format!("http://{server}/r.git"), &format!("could not read Username for 'http://{server}'")),
    ] {
        let (_bin, repo) = refused(url);
        repo.git(&["config", "url.git@h.example:.insteadOf", "https://h.example/"]);
        assert!(repo.host.fetch(&repo.path, "main").unwrap_err().0.contains(said), "{url}");
    }
}

#[test]
fn an_error_of_a_git_that_names_no_url_is_gits_own() {
    let (_bin, repo) = refused("https://user:s3-cret@h.example/r.git");
    let e = repo.host.git(&repo.path, &["rev-parse", "--verify", "gone"]).unwrap_err();
    assert!(e.0.ends_with("fatal: Needed a single revision"), "{e}");
}
