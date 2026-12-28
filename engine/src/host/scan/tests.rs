//! The secret scan before a push, over a real repository and a bare origin, with a fake gitleaks on the Host's PATH;
//! and the scan's helpers against the answers engine/tests/oracle/host.json records.

use super::*;
use crate::error::shortened;
use crate::host::tests::{environment, put, read, tool, FakeSsh, Repo, FAKE_TOKEN};
use crate::host::{ProcessHost, PushError, PushTo, GATE_SCANS, PUSH_SCANS};
use crate::interrupt::Interrupt;
use crate::test_support::oracle;

/// The fake gitleaks: writes its argv, its git environment, its working directory and the config and ignore file it
/// was given beside itself, then acts as the file `mode` says: `commits:<checkout>` commits there, then finds nothing.
/// `fetches:<checkout>` has origin/other there reach all it read, as a fetch would, then finds nothing. `runs:<script>`
/// runs the sh script, then finds nothing. It logs how much it read, as gitleaks does: what the range it was given
/// adds.
const FAKE_GITLEAKS: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys
here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
with open(os.path.join(here, "argv"), "w") as f:
    json.dump(args, f)
with open(os.path.join(here, "env"), "w") as f:
    f.write("\n".join(f"{k}={v}" for k, v in sorted(os.environ.items()) if k.startswith("GIT_")))
with open(os.path.join(here, "cwd"), "w") as f:
    f.write(os.getcwd())
mode = open(os.path.join(here, "mode")).read().strip()
if args[:2] == ["git", "--help"]:
    print("--report-template string" if mode == "8.21.3" else "--platform string")
    sys.exit(1 if mode == "old" else 0)
for flag, name in (("--config", "config-seen"), ("--gitleaks-ignore-path", "ignore-seen")):
    with open(args[args.index(flag) + 1]) as src, open(os.path.join(here, name), "w") as dst:
        dst.write(src.read())
report = args[args.index("--report-path") + 1]
commit = next(w for w in args[args.index("git") + 1].split("=", 1)[1].split() if not w.startswith("--"))
log = subprocess.run(["git", "-C", args[-1], "log", "-p", "-U0", *args[args.index("git") + 1].split("=", 1)[1].split()],
                     capture_output=True).stdout.split(b"\n")
added = [i for i, l in enumerate(log) if l[:1] == b"+" and l[:6] != b"+++ b/"]
read = sum(len(log[i]) - log[i + 1].startswith(b"\\") for i in added)
sys.stderr.write(f"3:08PM INF scanned ~{read} bytes ({read} bytes) in 163ms\n")
if mode == "leak":
    with open(report, "w") as f:
        json.dump([{"RuleID": "github-pat", "File": "cfg.py", "StartLine": 1, "Commit": commit,
                    "Fingerprint": f"{commit}:cfg.py:github-pat:1", "Secret": os.environ.get("TOKEN", ""),
                    "Match": "token = " + os.environ.get("TOKEN", "")}], f)
    sys.exit(1)
if mode.startswith("commits:"):
    at_home = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    subprocess.run(["git", "-C", mode[len("commits:"):], "commit", "--quiet", "--allow-empty", "-m", "meanwhile"],
                   env=at_home, check=True)
    mode = "clean"
if mode.startswith("fetches:"):
    subprocess.run(["git", "-C", mode[len("fetches:"):], "update-ref", "refs/remotes/origin/other", commit], check=True)
    mode = "clean"
if mode.startswith("runs:"):
    subprocess.run(["sh", "-c", mode[len("runs:"):]], check=True,
                   env={k: v for k, v in os.environ.items() if not k.startswith("GIT_")})
    mode = "clean"
if mode == "clean":
    with open(report, "w") as f:
        f.write("[]")
    sys.exit(0)
if mode.startswith("report:"):
    with open(report, "w") as f:
        f.write(mode[len("report:"):])
    sys.exit(0)
sys.stderr.write("FTL unable to load gitleaks config\n")
sys.exit(2 if mode == "crash" else 1)
"#;

/// What origin has now, for a push of commit from the checkout at cwd (Host::published), by the URLs it has now.
pub(in crate::host) fn published(host: &ProcessHost, cwd: &str, commit: &str) -> Published {
    let origin = host.origin_urls(cwd).unwrap().expect("an origin");
    host.published(cwd, commit, &origin).unwrap_or_else(|e| panic!("{cwd}: {e}"))
}

/// Host::push_branch of the commit branch is at from the checkout at cwd, to origin by the URLs it has now; returns
/// that commit.
fn push_to_origin(host: &ProcessHost, cwd: &str, branch: &str, base: &str, report: &str) -> Result<String, PushError> {
    let published = published(host, cwd, &format!("refs/heads/{branch}"));
    let commit = host.branch_commit(cwd, branch)?.expect("the branch");
    host.push_branch(cwd, cwd, PushTo { commit: &commit, branch, over: None }, base, report, &published)?;
    Ok(commit)
}

/// The scan's setup: a repository whose base holds a.txt, pushed to a bare origin outside it, and a Host
/// with the fake gitleaks first on its PATH and the fake token in TOKEN.
struct Scan {
    repo: Repo,
    origin: String,
    bin: String,
    run_dir: String,
}

impl Scan {
    fn new() -> Scan {
        let repo = Repo::new(&[("a.txt", "a\n")]);
        let (origin, bin, run_dir) =
            (format!("{}/origin.git", repo.outside), format!("{}/bin", repo.outside), format!("{}/run", repo.outside));
        tool(&bin, "gitleaks", FAKE_GITLEAKS);
        let scan = Scan { repo: Repo { host: Scan::host(&bin, &[]), ..repo }, origin, bin, run_dir };
        scan.repo.host.git(&scan.repo.outside, &["init", "--quiet", "--bare", "-b", "main", &scan.origin]).unwrap();
        scan.repo.git(&["remote", "add", "origin", &scan.origin]);
        scan.repo.git(&["push", "--quiet", "origin", "main"]);
        scan.mode("clean");
        scan
    }

    /// new, with the gitleaks on this machine's PATH in place of the fake.
    fn with_real_gitleaks() -> Scan {
        let scan = Scan::new();
        std::fs::remove_file(format!("{}/gitleaks", scan.bin)).unwrap();
        scan
    }

    /// Have host push main to origin's branch x, as a run's publish pushes its branch.
    fn publish(&self, host: &ProcessHost) -> Result<String, PushError> {
        self.repo.git(&["branch", "--force", "x", "refs/heads/main"]);
        let report = format!("{}/leaks-publish.json", self.run_dir);
        push_to_origin(host, &self.repo.path, "x", self.repo.base(), &report)
    }

    /// A Host with bin first on PATH, TOKEN the fake token, and each of set.
    fn host(bin: &str, set: &[(&str, &str)]) -> ProcessHost {
        let mut set = set.to_vec();
        set.push(("TOKEN", FAKE_TOKEN));
        ProcessHost::in_environment(environment(Some(bin), &set).into_iter(), &Interrupt::new())
    }

    fn mode(&self, mode: &str) {
        put(&format!("{}/mode", self.bin), mode);
    }

    fn seen(&self, name: &str) -> String {
        read(&format!("{}/{name}", self.bin))
    }

    fn argv(&self) -> Vec<String> {
        let argv = serde_json::from_str::<Value>(&self.seen("argv")).unwrap();
        argv.as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_string()).collect()
    }

    fn push(&self, commit: &str) -> Result<(), PushError> {
        self.push_with(&self.repo.host, commit)
    }

    /// Push commit to origin's branch ci-ref, as a publishing push does: only once host's scan of what it would
    /// publish finds nothing.
    fn push_with(&self, host: &ProcessHost, commit: &str) -> Result<(), PushError> {
        let report = format!("{}/leaks-snapshot.json", self.run_dir);
        let published = published(&self.repo.host, &self.repo.path, commit);
        host.refuse_leaks(&self.repo.path, commit, self.repo.base(), Scanned::Unpublished(&published), &report)?;
        self.repo.git(&["push", "--quiet", "--force", "origin", &format!("{commit}:refs/heads/ci-ref")]);
        Ok(())
    }

    /// The push's error, which must not be a LeaksFound.
    fn failure(&self, commit: &str) -> String {
        match self.push(commit) {
            Err(PushError::Failed(e)) => e.0,
            other => panic!("the push did not fail as unjudged: {other:?}"),
        }
    }

    /// The push's leaks.
    fn leaks(&self, commit: &str) -> Vec<Leak> {
        match self.push(commit) {
            Err(PushError::Leaks(found)) => found.leaks,
            other => panic!("the push found no leak: {other:?}"),
        }
    }

    fn on_origin(&self) -> Vec<String> {
        let refs = self.repo.host.git(&self.origin, &["for-each-ref", "--format=%(refname)"]).unwrap();
        refs.split_whitespace().map(String::from).collect()
    }

    fn pushed(&self) -> bool {
        self.on_origin().contains(&"refs/heads/ci-ref".to_string())
    }

    /// Make base a commit that adds files, pushed to origin.
    fn rules(&mut self, files: &[(&str, &str)]) {
        self.repo.base = Some(self.repo.commit(files, "rules"));
        self.repo.git(&["push", "--quiet", "--force", "origin", "main"]);
    }

    /// The file at path, from the top level of the repository, that gitleaks could read in its last run.
    fn seen_rule(&self, path: &str) -> String {
        read(&format!("{}/{path}", self.seen("cwd")))
    }
}

#[test]
fn a_clean_range_is_pushed_after_its_scan() {
    let s = Scan::new();
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    s.push(&commit).unwrap();
    assert!(s.pushed());
    let argv = s.argv();
    // What origin has is named by its commits, not by its refs, which can move during the scan.
    let log_opts = argv.iter().find(|a| a.starts_with("--log-opts=")).unwrap();
    assert!(log_opts.ends_with(&format!(" {commit} ^{}", s.repo.base())), "{log_opts}");
    // Not the working tree: gitleaks would read its .gitleaksignore.
    assert_eq!(argv.last().unwrap(), &format!("{}/gitleaks-commits", s.run_dir));
    assert!(argv.contains(&"--redact".to_string()));
}

#[test]
fn a_secret_blocks_the_push_and_stays_out_of_the_error() {
    let s = Scan::new();
    let commit = s.repo.commit(&[("cfg.py", &format!("token = '{FAKE_TOKEN}'\n"))], "leak");
    s.mode("leak");
    let Err(PushError::Leaks(found)) = s.push(&commit) else { panic!("no leak found") };
    let expected = Leak {
        rule: "github-pat".into(),
        file: "cfg.py".into(),
        line: 1,
        commit: commit.clone(),
        fingerprint: format!("{commit}:cfg.py:github-pat:1"),
    };
    assert_eq!(found.leaks, [expected]);
    let message = found.to_string();
    assert!(message.contains(&format!("`cfg.py:1` github-pat in {}", &commit[..12])), "{message}");
    // The fake report carries the secret unredacted; nothing built from it does.
    assert!(!format!("{message}{:?}", found.leaks).contains(FAKE_TOKEN));
    assert!(!s.pushed());
}

#[test]
fn the_change_s_own_gitleaks_files_do_not_judge_it() {
    let mut s = Scan::new();
    let commit = s.repo.commit(
        &[(".gitleaks.toml", "[allowlist]\npaths = ['cfg.py']\n"), (".gitleaksignore", "anything\n")],
        "allowlist itself",
    );
    s.push(&commit).unwrap();
    assert_eq!((s.seen("config-seen"), s.seen("ignore-seen")), ("[extend]\nuseDefault = true\n".into(), String::new()));
    // The base's own files are what judge a change.
    s.repo.git(&["reset", "--quiet", "--hard", s.repo.base()]);
    s.repo.base = Some(s.repo.commit(&[(".gitleaks.toml", "title = 'base rules'\n")], "rules"));
    s.repo.git(&["push", "--quiet", "origin", "main"]);
    let loosened = s.repo.commit(&[(".gitleaks.toml", "title = 'loosened'\n")], "loosen");
    s.push(&loosened).unwrap();
    assert_eq!(s.seen("config-seen"), "title = 'base rules'\n");
}

#[test]
fn a_file_the_base_s_config_extends_is_the_base_s_copy() {
    let mut s = Scan::new();
    s.rules(&[(".gitleaks.toml", "[extend]\npath = 'rules/extra.toml'\n"), ("rules/extra.toml", "title = 'base'\n")]);
    let commit = s.repo.commit(&[("rules/extra.toml", "[allowlist]\npaths = ['cfg.py']\n")], "allowlist itself");
    s.push(&commit).unwrap();
    let argv = s.argv();
    // gitleaks resolves an extended path against its working directory.
    let config = &argv[argv.iter().position(|a| a == "--config").unwrap() + 1];
    assert_eq!(&format!("{}/.gitleaks.toml", s.seen("cwd")), config);
    assert_eq!(s.seen_rule("rules/extra.toml"), "title = 'base'\n");
}

#[test]
fn a_chain_of_extends_is_copied_whole() {
    let mut s = Scan::new();
    s.rules(&[
        (".gitleaks.toml", "[extend]\npath = 'tmp/../one.toml'\n"),
        ("one.toml", "[Extend]\nPath = 'rules/two.toml'\n"),
        ("rules/two.toml", "title = 'two'\n"),
    ]);
    let edits = [("one.toml", "title = 'loosened'\n"), ("rules/two.toml", "title = 'loosened'\n")];
    let commit = s.repo.commit(&edits, "edit");
    s.push(&commit).unwrap();
    // gitleaks opens a path as it is spelled.
    assert_eq!(s.seen_rule("tmp/../one.toml"), "[Extend]\nPath = 'rules/two.toml'\n");
    assert_eq!(s.seen_rule("rules/two.toml"), "title = 'two'\n");
}

#[test]
fn an_extend_past_the_depth_gitleaks_reads_is_not_followed() {
    let mut s = Scan::new();
    s.rules(&[
        (".gitleaks.toml", "[extend]\npath = 'one.toml'\n"),
        ("one.toml", "[extend]\npath = 'two.toml'\n"),
        ("two.toml", "[extend]\npath = 'one.toml'\n"),
    ]);
    s.push(&s.repo.commit(&[("b.txt", "b\n")], "clean")).unwrap();
    assert_eq!(s.seen_rule("two.toml"), "[extend]\npath = 'one.toml'\n");
}

#[test]
fn an_extended_symbolic_link_blocks_the_push() {
    let mut s = Scan::new();
    std::os::unix::fs::symlink("one.toml", format!("{}/link.toml", s.repo.path)).unwrap();
    s.rules(&[(".gitleaks.toml", "[extend]\npath = 'link.toml'\n"), ("one.toml", "title = 'one'\n")]);
    let e = s.failure(&s.repo.commit(&[("b.txt", "b\n")], "clean"));
    assert!(e.starts_with("nothing was pushed: ") && e.contains(" its link.toml is a symbolic link"), "{e}");
    assert!(!s.pushed());
    // Nor is the base's own config followed through one; file_at, which the gate reads manifests with, still is.
    s.repo.git(&["rm", "--quiet", ".gitleaks.toml"]);
    std::os::unix::fs::symlink("one.toml", format!("{}/.gitleaks.toml", s.repo.path)).unwrap();
    s.rules(&[]);
    let e = s.failure(&s.repo.commit(&[("c.txt", "c\n")], "clean"));
    assert!(e.contains("its .gitleaks.toml is a symbolic link"), "{e}");
    assert!(!s.pushed());
    let linked = s.repo.host.file_at(&s.repo.path, s.repo.base(), ".gitleaks.toml").unwrap();
    assert_eq!(linked.as_deref(), Some(&b"one.toml"[..]));
}

#[test]
fn a_linked_gitleaksignore_in_the_base_blocks_the_push() {
    let mut s = Scan::new();
    // Its text would be the path it points to, which drops every fingerprint the base ignores.
    std::fs::create_dir_all(format!("{}/security", s.repo.path)).unwrap();
    std::os::unix::fs::symlink("security/leaks.ignore", format!("{}/.gitleaksignore", s.repo.path)).unwrap();
    s.rules(&[("security/leaks.ignore", "anything\n")]);
    let e = s.failure(&s.repo.commit(&[("b.txt", "b\n")], "clean"));
    assert!(e.contains("nothing was pushed") && e.contains(".gitleaksignore is a symbolic link"), "{e}");
    assert!(!s.pushed());
}

#[test]
fn an_extend_the_scan_cannot_take_from_the_base_blocks_the_push() {
    let mut s = Scan::new();
    let first = s.repo.base().to_string();
    // Each case: its name, the files of its base, and what the error names.
    type Case<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a str);
    let cases: [Case; 12] = [
        ("absolute", &[(".gitleaks.toml", "[extend]\npath = '/etc/extra.toml'\n")], "/etc/extra.toml"),
        ("in other case", &[(".gitleaks.toml", "[EXTEND]\nPATH = '/etc/extra.toml'\n")], "/etc/extra.toml"),
        ("outside", &[(".gitleaks.toml", "[extend]\npath = 'rules/../../extra.toml'\n")], "../extra.toml"),
        ("missing", &[(".gitleaks.toml", "[extend]\npath = 'rules/gone.toml'\n")], "rules/gone.toml"),
        (
            "cycle",
            &[
                (".gitleaks.toml", "[extend]\npath = 'one.toml'\n"),
                ("one.toml", "[extend]\npath = './.gitleaks.toml'\n"),
            ],
            "one.toml -> .gitleaks.toml",
        ),
        ("pathspec magic", &[(".gitleaks.toml", "[extend]\npath = ':/a.txt'\n")], ":/a.txt"),
        ("not TOML", &[(".gitleaks.toml", "[extend]\npath = 'one.toml'\n"), ("one.toml", "[extend\n")], "one.toml"),
        ("NUL", &[(".gitleaks.toml", "[extend]\npath = \"a\\u0000.toml\"\n")], "a\\0.toml"),
        ("top level", &[(".gitleaks.toml", "[extend]\npath = 'rules/..'\n")], "rules/.."),
        ("not a string", &[(".gitleaks.toml", "[extend]\npath = 1\n")], ".gitleaks.toml gives a path"),
        ("twice", &[(".gitleaks.toml", "[extend]\npath = 'a.toml'\nPath = 'b.toml'\n")], ".gitleaks.toml"),
        ("not UTF-8", &[(".gitleaks.toml", "[extend]\npath = 'latin.toml'\n")], "latin.toml is not UTF-8"),
    ];
    for (case, files, named) in cases {
        s.repo.git(&["reset", "--quiet", "--hard", &first]);
        if case == "not UTF-8" {
            std::fs::write(format!("{}/latin.toml", s.repo.path), b"title = '\xe9'\n").unwrap();
        }
        s.rules(files);
        let e = s.failure(&s.repo.commit(&[("b.txt", "b\n")], "clean"));
        assert!(e.contains(named) && e.contains("nothing was pushed"), "{case}: {e}");
        assert!(!s.pushed(), "{case}");
    }
}

#[test]
fn an_added_gitleaks_allow_is_a_leak() {
    let s = Scan::new();
    let allowed = s.repo.commit(&[("c.py", "x = 1\ny = 2  # gitleaks:allow\n")], "allow");
    let leaks = s.leaks(&allowed);
    let found: Vec<(&str, &str, u64, &str)> =
        leaks.iter().map(|l| (l.rule.as_str(), l.file.as_str(), l.line, l.commit.as_str())).collect();
    assert_eq!(found, [("gitleaks-allow", "c.py", 2, allowed.as_str())]);
    assert_eq!(leaks[0].fingerprint, format!("{allowed}:c.py:gitleaks-allow:2"));
    // One already on origin publishes nothing new.
    s.repo.git(&["push", "--quiet", "origin", "HEAD:main"]);
    s.push(&s.repo.commit(&[("d.txt", "d\n")], "after")).unwrap();
}

#[test]
fn an_added_line_that_looks_like_a_header_is_still_read() {
    let s = Scan::new();
    let commit = s.repo.commit(&[("notes.md", "a\n++ token # gitleaks:allow\n")], "header-like");
    let leaks: Vec<(String, u64)> = s.leaks(&commit).into_iter().map(|l| (l.file, l.line)).collect();
    assert_eq!(leaks, [("notes.md".to_string(), 2)]);
}

#[test]
fn a_merge_counts_what_it_adds_not_what_its_parents_had() {
    let s = Scan::new();
    let r = &s.repo;
    // Upstream, already on origin, adds a gitleaks:allow; merging it publishes nothing new.
    r.git(&["switch", "--quiet", "-c", "upstream"]);
    r.commit(&[("up.py", "x = 1  # gitleaks:allow\n")], "upstream");
    r.git(&["push", "--quiet", "origin", "upstream"]);
    r.git(&["switch", "--quiet", "main"]);
    r.commit(&[("mine.txt", "mine\n")], "mine");
    r.git(&["merge", "--quiet", "--no-edit", "upstream"]);
    s.push(r.git(&["rev-parse", "HEAD"]).trim()).unwrap();
    // An edit made in a merge is the merge's own.
    r.git(&["switch", "--quiet", "-c", "side", "HEAD~1"]);
    r.commit(&[("side.txt", "side\n")], "side");
    r.git(&["switch", "--quiet", "main"]);
    r.git(&["merge", "--quiet", "--no-commit", "side"]);
    let merge = r.commit(&[("evil.py", "y = 2  # gitleaks:allow\n")], "merge side");
    let leaks: Vec<(String, String)> = s.leaks(&merge).into_iter().map(|l| (l.file, l.commit)).collect();
    assert_eq!(leaks, [("evil.py".to_string(), merge)]);
}

#[test]
fn an_octopus_merge_is_refused() {
    let s = Scan::new();
    let r = &s.repo;
    // git gives no remerge diff for three parents, so what such a merge adds cannot be scanned.
    for name in ["s1", "s2"] {
        r.git(&["switch", "--quiet", "-c", name, r.base()]);
        r.commit(&[(&format!("{name}.txt"), name)], name);
    }
    r.git(&["switch", "--quiet", "main"]);
    r.commit(&[("mine.txt", "mine\n")], "mine");
    r.git(&["merge", "--quiet", "--no-edit", "s1", "s2"]);
    let e = s.failure(r.git(&["rev-parse", "HEAD"]).trim());
    assert!(e.contains("three or more parents"), "{e}");
    assert!(!s.pushed());
}

#[test]
fn the_change_s_gitattributes_do_not_hide_an_allow() {
    let s = Scan::new();
    let commit =
        s.repo.commit(&[(".gitattributes", "notes.md -diff\n"), ("notes.md", "x # gitleaks:allow\n")], "hidden");
    let leaks: Vec<(String, u64)> = s.leaks(&commit).into_iter().map(|l| (l.file, l.line)).collect();
    assert_eq!(leaks, [("notes.md".to_string(), 1)]);
}

#[test]
fn committed_gitattributes_do_not_hide_an_allow_whatever_git_s_config() {
    let s = Scan::new();
    // attr.tree=HEAD, or GIT_ATTR_SOURCE, makes git read the attributes a commit holds: the change's.
    s.repo.git(&["config", "attr.tree", "HEAD"]);
    let commit =
        s.repo.commit(&[(".gitattributes", "notes.md -diff\n"), ("notes.md", "x # gitleaks:allow\n")], "hidden");
    let host = Scan::host(&s.bin, &[("GIT_ATTR_SOURCE", &commit)]);
    let Err(PushError::Leaks(found)) = s.push_with(&host, &commit) else { panic!("no leak found") };
    let leaks: Vec<(String, u64)> = found.leaks.into_iter().map(|l| (l.file, l.line)).collect();
    assert_eq!(leaks, [("notes.md".to_string(), 1)]);
    // gitleaks' git gets no more of the user's environment than that read did.
    let seen = s.seen("env");
    let names: Vec<&str> = seen.lines().filter_map(|l| l.split_once('=')).map(|(name, _)| name).collect();
    let own = ["GIT_ATTR_NOSYSTEM", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM", "GIT_OBJECT_DIRECTORY"];
    assert_eq!(names, own);
}

#[test]
fn neither_the_base_s_attributes_nor_git_c_hide_an_allow() {
    let mut s = Scan::new();
    // A -diff the base has for its own reasons is no allowlist; git -c exports GIT_CONFIG_PARAMETERS.
    s.repo.base = Some(s.repo.commit(&[(".gitattributes", "package-lock.json -diff\n")], "base attributes"));
    s.repo.git(&["push", "--quiet", "origin", "main"]);
    let commit = s.repo.commit(&[("package-lock.json", "{\"t\": \"x\"} // gitleaks:allow\n")], "lock");
    let host = Scan::host(&s.bin, &[("GIT_CONFIG_PARAMETERS", "'attr.tree'='HEAD'")]);
    let Err(PushError::Leaks(found)) = s.push_with(&host, &commit) else { panic!("no leak found") };
    assert_eq!(found.leaks.iter().map(|l| l.file.as_str()).collect::<Vec<_>>(), ["package-lock.json"]);
}

#[test]
fn a_nul_inside_a_line_does_not_end_the_commit_s_patch() {
    let s = Scan::new();
    // git still diffs as text a file whose first 8000 bytes hold no NUL.
    let text = format!("{}\na\0b\ny = 2  # gitleaks:allow\n", "x".repeat(9000));
    let commit = s.repo.commit(&[("n.txt", &text)], "nul");
    let leaks: Vec<(String, u64)> = s.leaks(&commit).into_iter().map(|l| (l.file, l.line)).collect();
    assert_eq!(leaks, [("n.txt".to_string(), 3)]);
}

#[test]
fn a_base_git_cannot_read_blocks_the_push() {
    let mut s = Scan::new();
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    s.repo.base = Some("0".repeat(40));
    s.failure(&commit);
    assert!(!s.pushed());
}

#[test]
fn a_gitleaks_that_cannot_judge_blocks_the_push() {
    let s = Scan::new();
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    for (mode, status) in [
        ("crash", "status 2: FTL unable to load gitleaks config"),
        ("bad-config", "status 1 and wrote no report"),
        ("report:{}", "status 0 and wrote no finding"),
        ("report:[{\"RuleID\": 1}]", "cannot be read"),
        ("report:[{\"File\": \"f\"}]", "cannot be read: \"RuleID\""),
        (
            "report:[{\"RuleID\": \"r\", \"File\": \"f\", \"StartLine\": \"x\", \"Commit\": \"c\", \
             \"Fingerprint\": \"p\"}]",
            "cannot be read",
        ),
        ("report:not json", "cannot be read"),
    ] {
        s.mode(mode);
        let e = s.failure(&commit);
        assert!(e.contains(status) && e.contains("nothing was pushed"), "{mode}: {e}");
        assert!(!s.pushed(), "{mode}");
    }
    // A finding's line may come as a number of another kind.
    let found = "{\"RuleID\": \"r\", \"File\": \"f\", \"Commit\": \"c\", \"Fingerprint\": \"p\", \"StartLine\": ";
    s.mode(&format!("report:[{found}\"7\"}}, {found}8.0}}]"));
    let lines: Vec<u64> = s.leaks(&commit).into_iter().map(|l| l.line).collect();
    assert_eq!(lines, [7, 8]);
}

#[test]
fn a_report_left_by_an_earlier_scan_is_not_read() {
    let s = Scan::new();
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    s.push(&commit).unwrap();
    s.mode("bad-config");
    s.failure(&commit);
}

#[test]
fn the_preflight_needs_gitleaks_git() {
    let s = Scan::new();
    s.repo.host.check_gitleaks(GATE_SCANS).unwrap();
    s.mode("old");
    let e = s.repo.host.check_gitleaks(GATE_SCANS).unwrap_err();
    let why = "the quality gate scans each snapshot for secrets before it judges it, but ";
    assert!(e.0.starts_with(why) && e.0.contains("`gitleaks git` does not run: install gitleaks 8.24"), "{e}");
    // The last release that logs no number of bytes read.
    s.mode("8.21.3");
    let e = s.repo.host.check_gitleaks(GATE_SCANS).unwrap_err();
    assert!(e.0.starts_with(why) && e.0.contains("gitleaks is older than 8.24: install gitleaks 8.24"), "{e}");
    // No gitleaks at all.
    let nowhere =
        ProcessHost::in_environment(environment(None, &[("PATH", &s.run_dir)]).into_iter(), &Interrupt::new());
    let e = nowhere.check_gitleaks(PUSH_SCANS).unwrap_err();
    let why = "this run pushes, and every push is scanned for secrets first, but gitleaks cannot be started (";
    assert!(e.0.starts_with(why) && e.0.contains("install gitleaks 8.24"), "{e}");
}

#[test]
fn push_branch_scans_the_branch_s_commit() {
    let s = Scan::new();
    s.repo.git(&["switch", "--quiet", "-c", "orchestrator/x-a1b2c3"]);
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    let report = format!("{}/leaks.json", s.run_dir);
    push_to_origin(&s.repo.host, &s.repo.path, "orchestrator/x-a1b2c3", s.repo.base(), &report).unwrap();
    assert!(s.argv().iter().any(|a| a.contains(&commit)));
    assert!(s.on_origin().contains(&"refs/heads/orchestrator/x-a1b2c3".to_string()));
    // A secret in the branch's commit stops it.
    let leak = s.repo.commit(&[("c.py", "x = 1  # gitleaks:allow\n")], "allow");
    let pushed = push_to_origin(&s.repo.host, &s.repo.path, "orchestrator/x-a1b2c3", s.repo.base(), &report);
    let Err(PushError::Leaks(found)) = pushed else { panic!("no leak found") };
    assert_eq!(found.leaks[0].commit, leak);
    assert!(OrchestratorError::from(PushError::Leaks(found)).0.starts_with("gitleaks found 1 secret in"));
    let on_origin = || s.repo.host.remote_branch_commit(&s.repo.path, "orchestrator/x-a1b2c3").unwrap();
    assert_eq!(on_origin(), Some(commit.clone()));
    // So does a scan that cannot judge: by its gitleaks, or by a base git cannot read.
    s.mode("crash");
    let nowhere = "0".repeat(40);
    for base in [s.repo.base(), &nowhere] {
        let pushed = push_to_origin(&s.repo.host, &s.repo.path, "orchestrator/x-a1b2c3", base, &report);
        assert!(matches!(pushed, Err(PushError::Failed(_))), "{base}: {pushed:?}");
        assert_eq!(on_origin(), Some(commit.clone()), "{base}");
        s.mode("clean");
    }
}

#[test]
fn push_branch_pushes_the_commit_it_scanned_when_the_branch_gets_another_meanwhile() {
    let s = Scan::new();
    s.repo.git(&["switch", "--quiet", "-c", "x"]);
    let scanned = s.repo.commit(&[("b.txt", "b\n")], "clean");
    // A tag of the branch's name, which is not what is pushed.
    s.repo.git(&["tag", "x", "main"]);
    s.mode(&format!("commits:{}", s.repo.path));
    let report = format!("{}/leaks.json", s.run_dir);
    let pushed = push_to_origin(&s.repo.host, &s.repo.path, "x", s.repo.base(), &report);
    assert_eq!(pushed, Ok(scanned.clone()));
    assert!(s.argv().iter().any(|a| a.contains(&scanned)));
    let host = &s.repo.host;
    assert_eq!(host.remote_branch_commit(&s.repo.path, "x").unwrap(), Some(scanned.clone()));
    let local = host.branch_commit(&s.repo.path, "x").unwrap().unwrap();
    assert_eq!(s.repo.git(&["rev-parse", &format!("{local}~1^{{commit}}")]).trim(), scanned);
}

#[test]
fn push_branch_refuses_a_push_that_is_no_fast_forward() {
    let s = Scan::new();
    s.repo.git(&["switch", "--quiet", "-c", "x"]);
    let theirs = s.repo.commit(&[("b.txt", "b\n")], "theirs");
    s.repo.git(&["push", "--quiet", "origin", "x"]);
    s.repo.git(&["commit", "--quiet", "--amend", "-m", "rewritten"]);
    let report = format!("{}/leaks.json", s.run_dir);
    let pushed = push_to_origin(&s.repo.host, &s.repo.path, "x", s.repo.base(), &report);
    let Err(PushError::ByGit(e)) = pushed else { panic!("not refused as a failed push: {pushed:?}") };
    assert!(e.0.contains("non-fast-forward"), "{e}");
    assert_eq!(s.repo.host.remote_branch_commit(&s.repo.path, "x").unwrap(), Some(theirs));
}

/// Where a push over the commit x is pushed at first finds x.
enum Found {
    Unmoved,
    ResetToAnAncestor,
    Gone,
}

#[test]
fn push_branch_over_a_commit_pushes_only_onto_that_one_and_only_what_is_on_top_of_it() {
    // on_top: whether what is pushed is made on top of the commit x had, or in place of it.
    for (on_top, found, refused_for) in [
        (true, Found::Unmoved, None),
        (true, Found::ResetToAnAncestor, Some("stale info")),
        (true, Found::Gone, Some("stale info")),
        (false, Found::Unmoved, Some("non-fast-forward")),
        (false, Found::ResetToAnAncestor, Some("non-fast-forward")),
    ] {
        let s = Scan::new();
        s.repo.git(&["switch", "--quiet", "-c", "x"]);
        let over = s.repo.commit(&[("b.txt", "b\n")], "over");
        s.repo.git(&["push", "--quiet", "origin", "x"]);
        let extra: &[&str] = if on_top { &["--allow-empty"] } else { &["--amend"] };
        s.repo.git(&[&["commit", "--quiet", "-m", "mine"], extra].concat());
        let there = match found {
            Found::Unmoved => Some(over.clone()),
            Found::ResetToAnAncestor => Some(s.repo.base().to_string()),
            Found::Gone => None,
        };
        // In origin itself, so that no ref of the clone's says so.
        match &there {
            Some(commit) => s.repo.host.git(&s.origin, &["update-ref", "refs/heads/x", commit]).unwrap(),
            None => s.repo.host.git(&s.origin, &["update-ref", "-d", "refs/heads/x"]).unwrap(),
        };
        let (host, cwd) = (&s.repo.host, &s.repo.path);
        let report = format!("{}/leaks.json", s.run_dir);
        let commit = host.branch_commit(cwd, "x").unwrap().unwrap();
        let to = PushTo { commit: &commit, branch: "x", over: Some(&over) };

        let pushed = host.push_branch(cwd, cwd, to, s.repo.base(), &report, &published(host, cwd, "refs/heads/x"));

        let case = format!("on top: {on_top}, refused for {refused_for:?}, {there:?}");
        let at_origin = host.remote_branch_commit(cwd, "x").unwrap();
        match refused_for {
            None => assert_eq!((pushed, at_origin), (Ok(()), Some(commit)), "{case}"),
            Some(why) => {
                // What is not on top is refused before git is asked, whose lease would let it through.
                let e = match pushed {
                    Err(PushError::ByGit(e)) if on_top => e,
                    Err(PushError::Failed(e)) if !on_top => e,
                    _ => panic!("{case}: {pushed:?}"),
                };
                assert!(e.0.contains(why), "{case}: {e}");
                assert_eq!(at_origin, there, "{case}");
            }
        }
    }
}

/// git takes `+main` for a branch's name, and in a push's argument for main, forced.
#[test]
fn a_branch_whose_name_starts_with_a_plus_is_pushed_and_tracked_under_that_name() {
    let s = Scan::new();
    s.repo.git(&["push", "--quiet", "--force", "origin", "main"]);
    let commit_of = |name: &str| s.repo.git(&["ls-remote", "origin", &format!("refs/heads/{name}")]);
    let main = commit_of("main");
    s.repo.git(&["switch", "--quiet", "-c", "+main"]);
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    // A local main that origin's could only be forced to.
    s.repo.git(&["branch", "--force", "main", &format!("{commit}~1")]);
    s.repo.git(&["switch", "--quiet", "main"]);
    s.repo.git(&["commit", "--quiet", "--amend", "--allow-empty", "-m", "rewritten"]);
    s.repo.git(&["switch", "--quiet", "+main"]);
    let report = format!("{}/leaks.json", s.run_dir);
    push_to_origin(&s.repo.host, &s.repo.path, "+main", s.repo.base(), &report).unwrap();
    assert_eq!(commit_of("main"), main);
    assert!(commit_of("+main").starts_with(&commit), "{}", commit_of("+main"));
    s.repo.host.track_origin_branch(&s.repo.path, "+main").unwrap();
    assert_eq!(s.repo.git(&["rev-parse", "--abbrev-ref", "@{upstream}"]).trim(), "origin/+main");
}

// -- The scan's helpers against host.json -----------------------------------------------------------------------------

fn recorded(kind: &str) -> Value {
    oracle("host.json").get(kind).cloned().unwrap_or_else(|| panic!("host.json has no {kind}"))
}

#[test]
fn an_extended_file_is_found_as_host_json_records() {
    for case in recorded("extended_file").as_array().unwrap() {
        let case = case.as_array().unwrap();
        let config = case[0].as_str().unwrap();
        let ours = extended_file(config);
        match (case[1].get("ok"), case[1].get("error").and_then(Value::as_str)) {
            (Some(ok), _) => assert_eq!(ours, Ok(ok.as_str().map(String::from)), "{config:?}"),
            // Only that it is not TOML is held to host.json, not the TOML parser's own words.
            (_, Some(error)) if error.starts_with("is not TOML: ") => {
                assert!(ours.unwrap_err().starts_with("is not TOML: "), "{config:?}");
            }
            (_, error) => assert_eq!(ours, Err(error.unwrap().to_string()), "{config:?}"),
        }
    }
}

#[test]
fn a_leak_is_worded_as_host_json_records() {
    let leaks = [
        Leak {
            rule: "github-pat".into(),
            file: "cfg.py".into(),
            line: 1,
            commit: format!("{}c0ff", "c0ffee".repeat(6)),
            fingerprint: "c0ffee:cfg.py:github-pat:1".into(),
        },
        Leak {
            rule: "gitleaks-allow".into(),
            file: "a b.py".into(),
            line: 12,
            commit: "ab".repeat(20),
            fingerprint: "x:a b.py:gitleaks-allow:12".into(),
        },
    ];
    let words = recorded("leaks");
    let words = words.as_array().unwrap();
    let each: Vec<String> = leaks.iter().map(Leak::to_string).collect();
    let recorded_each: Vec<&str> = words[0].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    assert_eq!(each, recorded_each);
    let found = |leaks: &[Leak]| LeaksFound { leaks: leaks.to_vec(), report_path: "/r/leaks.json".into() }.to_string();
    assert_eq!(found(&leaks), words[1].as_str().unwrap());
    assert_eq!(found(&leaks[..1]), words[2].as_str().unwrap());
    // As a push's scan_secrets words it; scan_text leaves out "nothing was pushed".
    let refused = base_rules_refused(&"ab".repeat(20), ".gitleaks.toml is a symbolic link").0;
    assert_eq!(format!("nothing was pushed: {refused}"), recorded("base_rules_refused").as_str().unwrap());
}

#[test]
fn normpath_and_shortened_give_what_host_json_records() {
    for case in recorded("normpath").as_array().unwrap() {
        let case = case.as_array().unwrap();
        assert_eq!(normpath(case[0].as_str().unwrap()), case[1].as_str().unwrap(), "{:?}", case[0]);
    }
    for case in recorded("shortened").as_array().unwrap() {
        let case = case.as_array().unwrap();
        assert_eq!(shortened(case[0].as_str().unwrap(), 160), case[1].as_str().unwrap());
    }
}

#[test]
fn bytes_split_at_each_separator_keeping_empty_parts() {
    assert_eq!(split_bytes(b"\n\0a\n\0b", b"\n\0"), [&b""[..], b"a", b"b"]);
    assert_eq!(split_bytes(b"", b"\n\0"), [&b""[..]]);
    assert!(contains(b"x gitleaks:allow", b"gitleaks:allow") && !contains(b"gitleaks", b"gitleaks:allow"));
}

/// An AWS access key id as gitleaks' aws-access-token rule takes it, spelled in parts so that this file holds none.
const PLANTED_KEY: &str = concat!("AKIA", "QX3TNM7P", "ZB4RKWLE");

/// Host::scan_text of text with the rules of base, by the gitleaks on this machine's PATH, which Jenkins's Install stage
/// puts there (ci/install-tools.sh): the findings, and the report gitleaks wrote.
fn real_text_scan(repo: &Repo, base: &str, text: &str) -> (Vec<Leak>, String) {
    let report = format!("{}/run/leaks-watch-fix-1-reply.json", repo.outside);
    let leaks = repo.host.scan_text(&repo.path, text, base, &report).unwrap_or_else(|e| panic!("{e}"));
    (leaks, read(&report))
}

#[test]
fn a_text_scan_by_real_gitleaks_finds_a_planted_key_by_the_bases_rules_and_ignore_file() {
    let mut repo = Repo::new(&[("a.txt", "a\n")]);
    let base = repo.base().to_string();
    let (leaks, report) = real_text_scan(&repo, &base, "Renamed it.\n\n---\n*octoflow run `r`*\n");
    assert_eq!((leaks, report.trim()), (vec![], "[]"));

    let body = format!("Set it.\nkey = {PLANTED_KEY}\n");
    let (leaks, report) = real_text_scan(&repo, &base, &body);
    let found = Leak {
        rule: "aws-access-token".into(),
        file: String::new(),
        line: 2,
        commit: String::new(),
        fingerprint: ":aws-access-token:2".into(),
    };
    assert_eq!(leaks, std::slice::from_ref(&found));
    assert!(!report.contains(PLANTED_KEY), "the report is redacted: {report}");
    // A comment telling gitleaks to allow the line hides nothing.
    let allowed = format!("Set it.\nkey = {PLANTED_KEY} # {GITLEAKS_ALLOW}\n");
    assert_eq!(real_text_scan(&repo, &base, &allowed).0, std::slice::from_ref(&found));

    // Base's .gitleaksignore and .gitleaks.toml are the ones read, not the working tree's, which hold them too.
    let config = "[extend]\nuseDefault = true\n\n[[rules]]\nid = \"octo-secret\"\nregex = '''octo-secret-[0-9]{6}'''\n";
    repo.base = Some(repo.commit(&[(".gitleaksignore", ":aws-access-token:2\n"), (".gitleaks.toml", config)], "rules"));
    let ruled = repo.base().to_string();
    assert_eq!(real_text_scan(&repo, &ruled, &body).0, []);
    assert_eq!(real_text_scan(&repo, &base, &body).0, [found]);
    let (leaks, _) = real_text_scan(&repo, &ruled, "Its value is octo-secret-123456.\n");
    assert_eq!(leaks.iter().map(|l| (l.rule.as_str(), l.line)).collect::<Vec<_>>(), [("octo-secret", 1)]);
}

/// A program called git that runs the shell line first, given git's arguments, then the system's git.
fn git_after(bin: &str, first: &str) {
    let real = "for s in /usr/bin/git /bin/git; do [ -x \"$s\" ] && exec \"$s\" \"$@\"; done\nexit 127\n";
    tool(bin, "git", &format!("#!/bin/sh\n{first}\n{real}"));
}

#[test]
fn a_text_that_looks_like_a_binary_file_is_scanned_by_real_gitleaks() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    // What gitleaks and git each take for a binary file's start.
    for start in ["SQLite reads", "a\0b"] {
        let (leaks, _) = real_text_scan(&repo, repo.base(), &format!("{start}\n\nkey = {PLANTED_KEY}\n"));
        let found: Vec<(&str, u64)> = leaks.iter().map(|l| (l.rule.as_str(), l.line)).collect();
        assert_eq!(found, [("aws-access-token", 3)], "{start:?}");
    }
}

#[test]
fn a_user_s_git_settings_do_not_keep_real_gitleaks_from_a_text() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let (config, attributes) = (format!("{}/gitconfig", repo.outside), format!("{}/attributes", repo.outside));
    put(&attributes, "* -diff\n");
    put(&config, &format!("[core]\n\tattributesFile = {attributes}\n[safe]\n\tdirectory = *\n[commit]\n\tgpgSign\n"));
    // A file system on which every file is another user's, as git has it for its own tests.
    let bin = format!("{}/bin", repo.outside);
    git_after(&bin, "export GIT_TEST_ASSUME_DIFFERENT_OWNER=1");
    let set = [("GIT_CONFIG_GLOBAL", config.as_str()), ("GIT_TRACE", "1"), ("GIT_ATTR_SOURCE", "HEAD")];
    let host = ProcessHost::in_environment(environment(Some(&bin), &set).into_iter(), &Interrupt::new());
    let repo = Repo { host, ..repo };
    // Without a line break at its end, too.
    let (leaks, _) = real_text_scan(&repo, repo.base(), &format!("Set it.\nkey = {PLANTED_KEY}"));
    let found: Vec<&str> = leaks.iter().map(|l| l.fingerprint.as_str()).collect();
    assert_eq!(found, [":aws-access-token:2"]);
}

#[test]
fn a_text_s_first_line_is_found_by_real_gitleaks_and_can_be_ignored() {
    let mut repo = Repo::new(&[("a.txt", "a\n")]);
    // Three ways a rule reaches a line's start: the line's, blanks before it, and the text's own.
    let rule = |id: &str, regex: &str| format!("[[rules]]\nid = \"{id}\"\nregex = '''{regex}'''\nentropy = 2.5\n");
    let config = [
        rule("line", "(?m)^OCTO=[0-9a-z]{12}"),
        rule("blanks", "(?m)^\\s*OCTO=[0-9a-z]{12}"),
        rule("text", "^\\s*OCTO=[0-9a-z]{12}"),
    ];
    repo.base = Some(repo.commit(&[(".gitleaks.toml", &config.concat())], "anchored rules"));
    let text = "OCTO=a1b2c3d4e5f6\nOCTO=f6e5d4c3b2a1\n";
    let fingerprints = |repo: &Repo| {
        let mut found: Vec<String> =
            real_text_scan(repo, repo.base(), text).0.into_iter().map(|l| l.fingerprint).collect();
        found.sort_unstable();
        found
    };
    assert_eq!(fingerprints(&repo), [":blanks:1", ":blanks:2", ":line:1", ":line:2", ":text:1"]);

    // The base's .gitleaksignore lists them as the error shows them, here with the blanks gitleaks allows.
    let ignored = "# known\n:line:1 \n  :blanks:1\n:text:1\n";
    repo.base = Some(repo.commit(&[(".gitleaksignore", ignored)], "ignored"));
    assert_eq!(fingerprints(&repo), [":blanks:2", ":line:2"]);
}

#[test]
fn a_text_that_cannot_be_scanned_is_an_error() {
    let s = Scan::new();
    let scan = |text: &str| {
        let report = format!("{}/leaks-refresh.json", s.run_dir);
        s.repo.host.scan_text(&s.repo.path, text, s.repo.base(), &report).unwrap_err().0
    };
    s.mode("old");
    let e = scan("a text\n");
    let why = "gitleaks could not scan the text: `gitleaks git` does not run: install gitleaks 8.24";
    assert!(e.starts_with(why), "{e}");

    git_after(&s.bin, "case \" $* \" in *' commit '*) echo 'fatal: no commit' >&2; exit 128 ;; esac");
    s.mode("clean");
    let e = scan("a text\n");
    assert_eq!(e, "gitleaks could not scan the text: it exited with status 128: fatal: no commit");
    assert!(!std::path::Path::new(&format!("{}/gitleaks-text", s.run_dir)).exists(), "the text's repository is left");
}

#[test]
fn a_text_of_any_shape_is_read_whole_by_real_gitleaks() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let clean = [
        "a",
        "\n",
        " \n \n",
        "\n\n\na\n\n\n",
        "a\r\nb\r",
        "\u{c}\u{b}\n\u{1b}[0m\u{2028}é\u{85}\n😀",
        "\0\n\0",
        "<a & b>",
    ];
    let patch = "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\n";
    let allowed = format!("a # {GITLEAKS_ALLOW}\n");
    for text in clean.into_iter().chain([patch, &allowed]) {
        // real_text_scan fails on a text not read whole.
        assert_eq!(real_text_scan(&repo, repo.base(), text).0, [], "{text:?}");
    }
}

#[test]
fn a_text_real_gitleaks_reads_nothing_of_is_an_error_not_clean() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let (bin, run_dir) = (format!("{}/bin", repo.outside), format!("{}/run", repo.outside));
    // gitleaks takes a git that prints a warning, or is killed, for one that shows no change, and exits 0.
    let warns = "echo 'warning: a warning' >&2";
    let after_the_proof = format!("[ -s '{run_dir}/gitleaks-text/proof.json' ] &&");
    let killed_midway = "{ /usr/bin/git \"$@\" | head -n 5; kill -9 $$; }";
    // Inside the key, on the last line: gitleaks takes the diff for a whole one, and what is left for no key.
    let killed_at_the_end =
        "{ n=$(/usr/bin/git \"$@\" | wc -c); /usr/bin/git \"$@\" | head -c $((n - 15)); kill -9 $$; }";
    let later =
        [warns, "kill -9 $$", killed_midway, killed_at_the_end].map(|fault| format!("{after_the_proof} {fault}"));
    for first in [warns].into_iter().chain(later.iter().map(String::as_str)) {
        git_after(&bin, first);
        let host = ProcessHost::in_environment(environment(Some(&bin), &[]).into_iter(), &Interrupt::new());
        let report = format!("{run_dir}/leaks-refresh.json");
        let scanned = host.scan_text(&repo.path, &format!("key = {PLANTED_KEY}\n"), repo.base(), &report);
        assert_eq!(read(&report).trim(), "[]", "gitleaks itself found nothing: {first}");
        let e = scanned.expect_err(first).0;
        assert!(e.starts_with("gitleaks could not scan the text: it did not read all of it"), "{e}");
    }
}

#[test]
fn an_empty_text_is_clean() {
    // A description that was the conflict warning alone, once refresh has taken the warning out.
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let report = format!("{}/run/leaks-refresh.json", repo.outside);
    assert_eq!(repo.host.scan_text(&repo.path, "", repo.base(), &report).unwrap(), []);
}

#[test]
fn a_secret_anywhere_in_a_long_text_is_found_by_real_gitleaks() {
    let repo = Repo::new(&[("a.txt", "a\n")]);
    let log = |bytes: usize| "2026-12-22 12:00 a worker did its next step\n".repeat(bytes / 44);
    let paragraphs = "Some words about the change.\nAnd a second line of them.\n\n".repeat(23_400 / 57);
    // A key with a blank line inside, after a log that has none.
    let (kind, body) = ("PGP PRIVATE KEY BLOCK", "Zq7Rk2".repeat(200));
    let key = format!("-----BEGIN {kind}-----\nVersion: X\n\n{body}\n-----END {kind}-----\n");
    let head = format!("{paragraphs}{}", log(12_000));
    let (leaks, _) = real_text_scan(&repo, repo.base(), &format!("{head}{key}"));
    let found: Vec<(&str, u64)> = leaks.iter().map(|l| (l.rule.as_str(), l.line)).collect();
    assert_eq!(found, [("private-key", head.lines().count() as u64 + 1)]);

    // A token on each line, so that a cut anywhere falls in one or beside it.
    let text = format!("{paragraphs}{}", format!("k {PLANTED_KEY}\n").repeat(4_000));
    let first = paragraphs.lines().count() as u64 + 1;
    let mut found: Vec<u64> = real_text_scan(&repo, repo.base(), &text).0.iter().map(|l| l.line).collect();
    found.sort_unstable();
    assert_eq!(found, (first..first + 4_000).collect::<Vec<_>>());
}

/// What a clone may say of its commits, as say_of_commits has it say, each with the GIT_TRACE of the engine's
/// environment.
const SAID_OF_COMMITS: [(&str, &str); 8] = [
    ("none", "0"),
    ("replacement", "0"),
    ("grafts", "0"),
    ("grafts without a hint", "0"),
    ("tag", "0"),
    ("tag of the parent", "0"),
    ("none", "1"),
    ("tag", "1"),
];

/// Have s's repository say of commit, main's, what said names: that its parent is another commit, with base's files (a
/// replacement); that its parent is base (a grafts file); or a tag whose name is its id, or its parent's.
fn say_of_commits(s: &Scan, said: &str, commit: &str) {
    let r = &s.repo;
    match said {
        "replacement" => {
            let tree = format!("{}^{{tree}}", r.base());
            let clean = r.git(&["commit-tree", "-p", r.base(), "-m", "clean", &tree]);
            r.git(&["replace", &format!("{commit}~1"), clean.trim()]);
        }
        "tag" => drop(r.git(&["update-ref", &format!("refs/tags/{commit}"), r.base()])),
        "tag of the parent" => {
            let parent = r.git(&["rev-parse", &format!("{commit}~1")]);
            r.git(&["update-ref", &format!("refs/tags/{}", parent.trim()), r.base()]);
        }
        "none" => {}
        grafts => {
            r.put(".git/info/grafts", &format!("{commit} {}\n", r.base()));
            let hint = if grafts == "grafts" { "true" } else { "false" };
            r.git(&["config", "advice.graftFileDeprecated", hint]);
        }
    }
}

#[test]
fn a_key_only_an_earlier_commit_holds_is_found_by_real_gitleaks_whatever_the_clone_says_of_the_commits() {
    for (case, trace) in SAID_OF_COMMITS {
        let s = Scan::with_real_gitleaks();
        let leak = s.repo.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
        let commit = s.repo.commit(&[("cfg.py", "key = env\n")], "out again");
        say_of_commits(&s, case, &commit);
        let host = Scan::host(&s.bin, &[("GIT_TRACE", trace)]);
        let found = |refused: Result<(), PushError>| match refused {
            Err(PushError::Leaks(found)) => found.leaks.into_iter().map(|l| (l.rule, l.commit)).collect::<Vec<_>>(),
            other => panic!("{case}, GIT_TRACE={trace}: {other:?}"),
        };
        let want = [("aws-access-token".to_string(), leak)];
        assert_eq!(found(s.publish(&host).map(drop)), want, "{case}, GIT_TRACE={trace}");
        assert_eq!(s.on_origin(), ["refs/heads/main"], "{case}, GIT_TRACE={trace}");
        // As a quality round scans its snapshot.
        let report = format!("{}/leaks-snapshot.json", s.run_dir);
        let judged = host.refuse_leaks(&s.repo.path, &commit, s.repo.base(), Scanned::SinceBase, &report);
        assert_eq!(found(judged), want, "{case}, GIT_TRACE={trace}");
    }
}

#[test]
fn a_change_without_a_secret_is_published_whatever_the_clone_says_of_its_commits() {
    for (case, trace) in SAID_OF_COMMITS {
        let s = Scan::with_real_gitleaks();
        s.repo.commit(&[("b.txt", "b\n")], "first");
        let commit = s.repo.commit(&[("b.txt", "c")], "second");
        say_of_commits(&s, case, &commit);
        let host = Scan::host(&s.bin, &[("GIT_TRACE", trace)]);
        assert_eq!(s.publish(&host), Ok(commit), "{case}, GIT_TRACE={trace}");
        assert_eq!(s.on_origin(), ["refs/heads/main", "refs/heads/x"], "{case}, GIT_TRACE={trace}");
    }
}

#[test]
fn a_key_is_found_by_real_gitleaks_where_git_is_set_to_colour_every_patch() {
    let s = Scan::with_real_gitleaks();
    s.repo.git(&["config", "color.ui", "always"]);
    s.repo.git(&["config", "color.diff", "always"]);
    let leak = s.repo.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
    let Err(PushError::Leaks(found)) = s.publish(&s.repo.host) else { panic!("no leak found") };
    assert_eq!(found.leaks.into_iter().map(|l| l.commit).collect::<Vec<_>>(), [leak]);
}

#[test]
fn a_key_only_a_merged_root_commit_holds_is_found_by_real_gitleaks_where_git_is_set_to_show_no_root() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    r.git(&["config", "log.showRoot", "false"]);
    r.git(&["switch", "--quiet", "--orphan", "other"]);
    let leak = r.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
    r.commit(&[("cfg.py", "key = env\n")], "out again");
    r.git(&["switch", "--quiet", "main"]);
    r.git(&["merge", "--quiet", "--allow-unrelated-histories", "other"]);
    let Err(PushError::Leaks(found)) = s.publish(&r.host) else { panic!("no leak found") };
    assert_eq!(found.leaks.into_iter().map(|l| l.commit).collect::<Vec<_>>(), [leak]);
}

/// Settings that change what git shows of a patch, by themselves or together, each as `<name>=<value>`.
const SETTINGS: [&[&str]; 6] = [
    &["diff.relative=true", "core.worktree=<checkout>"],
    &["diff.noprefix=true"],
    &["diff.ignoreSubmodules=all", "diff.renames=copies", "diff.orderFile=/dev/null", "log.diffMerges=off"],
    &["format.pretty=oneline", "log.decorate=full", "log.showSignature=true"],
    &["core.bigFileThreshold=1", "core.attributesFile=<checkout>/.git/binary"],
    &["core.fsyncObjectFiles=true", "trace2.normalTarget=2", "core.quotePath=false"],
];

fn set_git(r: &Repo, settings: &[&str]) {
    r.put(".git/binary", "* -diff\n");
    for setting in settings {
        let (name, value) = setting.split_once('=').unwrap();
        r.git(&["config", name, &value.replace("<checkout>", &r.path)]);
    }
}

#[test]
fn a_key_is_found_by_real_gitleaks_and_named_by_its_file_whatever_git_is_set_to_show() {
    let all = SETTINGS.concat();
    for settings in SETTINGS.into_iter().chain([&all[..]]) {
        let mut s = Scan::with_real_gitleaks();
        // An allowlist for another file's path, which this one's ends in.
        s.rules(&[(".gitleaks.toml", "[extend]\nuseDefault = true\n[allowlist]\npaths = ['^tests/']\n")]);
        let leak = s.repo.commit(&[("d/tests/cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
        s.repo.commit(&[("d/tests/cfg.py", "key = env\n")], "out again");
        set_git(&s.repo, settings);
        let Err(PushError::Leaks(found)) = s.publish(&s.repo.host) else { panic!("no leak found: {settings:?}") };
        let found: Vec<_> = found.leaks.into_iter().map(|l| (l.commit, l.file)).collect();
        assert_eq!(found, [(leak, "d/tests/cfg.py".to_string())], "{settings:?}");
    }
}

#[test]
fn a_key_the_base_allows_by_its_commit_is_published_whatever_git_is_set_to_show() {
    let mut s = Scan::with_real_gitleaks();
    s.repo.git(&["switch", "--quiet", "-c", "side"]);
    let allowed = s.repo.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "an example");
    s.repo.git(&["switch", "--quiet", "main"]);
    s.rules(&[(".gitleaks.toml", &format!("[extend]\nuseDefault = true\n[allowlist]\ncommits = ['{allowed}']\n"))]);
    s.repo.git(&["merge", "--quiet", "--no-edit", "side"]);
    set_git(&s.repo, &["format.pretty=oneline"]);
    s.publish(&s.repo.host).unwrap();
}

/// What the scan before a push of HEAD finds in the clone at path, base being a commit of origin's: each leak's commit
/// and file.
fn leaks_of(s: &Scan, path: &str, base: &str) -> Vec<(String, String)> {
    let report = format!("{}/leaks-publish.json", s.run_dir);
    let published = published(&s.repo.host, path, "HEAD");
    let found = s.repo.host.scan_secrets(path, "HEAD", base, Scanned::Unpublished(&published), &report);
    found.unwrap_or_else(|e| panic!("{path}: {e}")).into_iter().map(|l| (l.commit, l.file)).collect()
}

#[test]
fn a_key_is_found_by_real_gitleaks_in_a_clone_of_any_kind() {
    let s = Scan::with_real_gitleaks();
    s.repo.commit(&[("a.txt", "b\n"), ("dir/gone.txt", "x\n")], "more");
    s.repo.git(&["push", "--quiet", "origin", "main"]);
    s.repo.host.git(&s.origin, &["config", "uploadpack.allowFilter", "true"]).unwrap();
    let r = &s.repo;
    let (outside, url) = (&r.outside, format!("file://{}", s.origin));
    let at = |name: &str| format!("{outside}/{name}");
    let git = |args: &[&str]| r.host.git(outside, args).unwrap();
    git(&["clone", "--quiet", "--depth", "1", &url, "shallow"]);
    git(&["clone", "--quiet", "--shared", &s.origin, "shared"]);
    r.git(&["worktree", "add", "--quiet", "--detach", &at("linked"), "origin/main"]);
    git(&["init", "--quiet", "super"]);
    let add = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &url, "sub"];
    r.host.git(&at("super"), &add).unwrap();
    r.host.git(&at("super/sub"), &["config", "diff.relative", "true"]).unwrap();
    // Without the files' contents, which git fetches once it needs them: the scan is the first that does.
    git(&["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, "partial"]);
    r.host.git(&at("partial"), &["read-tree", "HEAD"]).unwrap();
    for clone in ["shallow", "shared", "linked", "super/sub", "partial"] {
        let path = at(clone);
        put(&format!("{path}/cfg.py"), &format!("key = {PLANTED_KEY}\n"));
        put(&format!("{path}/a.txt"), "changed\n");
        r.host.git(&path, &["add", "cfg.py", "a.txt"]).unwrap();
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", "leak"];
        r.host.git(&path, &author).unwrap();
        let leak = r.host.git(&path, &["rev-parse", "HEAD"]).unwrap().trim().to_string();
        let base = r.host.git(&path, &["rev-parse", "HEAD~1"]).unwrap();
        let found = [(leak, "cfg.py".to_string())];
        assert_eq!(leaks_of(&s, &path, base.trim()), found, "{clone}");
        if clone == "shallow" {
            // The commit the history was cut off at is read too where origin does not have it.
            git(&["init", "--quiet", "--bare", "empty.git"]);
            r.host.git(&path, &["remote", "set-url", "origin", &at("empty.git")]).unwrap();
            assert_eq!(leaks_of(&s, &path, base.trim()), found, "{clone}, of an origin that has nothing");
        }
    }
}

#[test]
fn a_key_is_found_by_real_gitleaks_in_a_repository_of_sha_256() {
    let s = Scan::with_real_gitleaks();
    let path = format!("{}/sha256", s.repo.outside);
    let git = |args: &[&str]| s.repo.host.git(&s.repo.outside, &[&["-C", "sha256"], args].concat()).unwrap();
    s.repo.host.git(&s.repo.outside, &["init", "--quiet", "--object-format=sha256", "sha256"]).unwrap();
    let commit = |name: &str, text: &str| {
        put(&format!("{path}/{name}"), text);
        git(&["add", name]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "--quiet", "-m", name]);
        git(&["rev-parse", "HEAD"]).trim().to_string()
    };
    let base = commit("a.txt", "a\n");
    s.repo.host.git(&s.repo.outside, &["clone", "--quiet", "--bare", "sha256", "sha256.git"]).unwrap();
    git(&["remote", "add", "origin", "../sha256.git"]);
    let leak = commit("cfg.py", &format!("key = {PLANTED_KEY}\n"));
    assert_eq!(leaks_of(&s, &path, &base), [(leak, "cfg.py".to_string())]);
}

#[test]
fn a_key_on_another_machine_is_found_by_real_gitleaks_and_a_clean_change_published_from_there() {
    let s = Scan::with_real_gitleaks();
    let ssh = FakeSsh::new(&[]);
    set_git(&s.repo, &SETTINGS.concat());
    s.repo.put(".git/info/grafts", &format!("{}\n", s.repo.base()));
    let clean = s.repo.commit(&[("b.txt", "b\n")], "clean");
    assert_eq!(s.publish(&ssh.host), Ok(clean));
    let leak = s.repo.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
    let Err(PushError::Leaks(found)) = s.publish(&ssh.host) else { panic!("no leak found") };
    let found: Vec<_> = found.leaks.into_iter().map(|l| (l.commit, l.file)).collect();
    assert_eq!(found, [(leak, "cfg.py".to_string())]);
}

#[test]
fn a_merge_whose_sides_merged_each_other_before_is_read_whole_by_real_gitleaks_in_a_partial_clone() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    let file = |a: &str, m: &str, z: &str| {
        let same = "line\n".repeat(20);
        format!("{a}\n{same}{m}\n{same}{z}\n")
    };
    r.commit(&[("f.txt", &file("a", "m", "z"))], "before both");
    r.git(&["switch", "--quiet", "-c", "side"]);
    let side = r.commit(&[("f.txt", &file("a", "m", "side"))], "side");
    r.git(&["switch", "--quiet", "main"]);
    let main = r.commit(&[("f.txt", &file("main", "m", "z"))], "main");
    r.git(&["merge", "--quiet", "--no-edit", &side]);
    r.commit(&[("f.txt", &file("main again", "m", "side"))], "main again");
    r.git(&["switch", "--quiet", "side"]);
    r.git(&["merge", "--quiet", "--no-edit", &main]);
    r.commit(&[("f.txt", &file("main", "m", "side again"))], "side again");
    r.git(&["switch", "--quiet", "main"]);
    let base = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    r.git(&["merge", "--quiet", "--no-edit", "side"]);
    let tip = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(r.git(&["merge-base", "--all", "main~1", "side"]).lines().count(), 2);
    r.git(&["push", "--quiet", "origin", "main", "side", "main~1:refs/heads/before"]);
    r.host.git(&s.origin, &["config", "uploadpack.allowFilter", "true"]).unwrap();
    let (url, report) = (format!("file://{}", s.origin), format!("{}/leaks-publish.json", s.run_dir));
    for filter in ["blob:none", "tree:0"] {
        let of_filter = format!("--filter={filter}");
        r.host.git(&r.outside, &["clone", "--quiet", &of_filter, "--no-checkout", &url, filter]).unwrap();
        let clone = format!("{}/{filter}", r.outside);
        // The last merge alone is unpublished then: a scan of an earlier one would have the oldest f.txt fetched for
        // it.
        r.host.git(&s.origin, &["update-ref", "-d", "refs/heads/main"]).unwrap();
        let published = published(&r.host, &clone, &tip);
        let scanned = r.host.scan_secrets(&clone, &tip, &base, Scanned::Unpublished(&published), &report);
        r.host.git(&s.origin, &["update-ref", "refs/heads/main", &tip]).unwrap();
        assert_eq!(scanned, Ok(vec![]), "{filter}");
    }
}

#[test]
fn a_scan_of_a_partial_clone_goes_by_no_attributes_and_runs_no_program_the_clone_names() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    // On origin: a signed merge whose sides both changed two files, one that git is to merge by keeping both sides'
    // lines, and one by the program the clone calls "ours".
    let attributes = "CHANGELOG merge=union\nlock merge=ours\n";
    let base = r.commit(&[(".gitattributes", attributes), ("d/CHANGELOG", "0\n"), ("d/lock", "0\n")], "files");
    r.git(&["switch", "--quiet", "-c", "side"]);
    r.commit(&[("d/CHANGELOG", "0\nside\n"), ("d/lock", "side\n")], "side");
    r.git(&["switch", "--quiet", "main"]);
    r.commit(&[("d/CHANGELOG", "0\nmain\n"), ("d/lock", "main\n")], "main");
    let merged = r.host.git_run(&r.path, &["merge", "--quiet", "--no-edit", "side"], 60).unwrap();
    assert_eq!(merged.status, 1, "d/lock is no conflict: {merged:?}");
    r.commit(&[("d/lock", "both\n")], "merge");
    let sign = "cd \"$1\" && signed=$(git cat-file commit HEAD | sed '/^committer /a\\\ngpgsig x' | \
        git hash-object -t commit -w --stdin) && git reset --quiet --soft \"$signed\"";
    r.host.check(&["sh", "-c", sign, "_", &r.path], None, 60).unwrap();
    let tip = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    r.git(&["push", "--quiet", "origin", "main"]);
    r.host.git(&s.origin, &["config", "uploadpack.allowFilter", "true"]).unwrap();
    let (url, report) = (format!("file://{}", s.origin), format!("{}/leaks-publish.json", s.run_dir));

    // Says on its standard output that it ran, in no UTF-8, and leaves a file that says so.
    let (program, ran) = (format!("{}/program", r.outside), format!("{}/ran", r.outside));
    r.host.check(&["sh", "-c", PUT_PROGRAM, "_", &program, &ran], None, 60).unwrap();
    for (case, sparse, how) in [
        ("lines of both sides kept", true, "true"),
        ("a merge driver", false, "git config merge.ours.driver \"$2\""),
        ("a merge driver by HEAD's attributes", false, "git config merge.ours.driver \"$2\"; git config core.bare true"),
        (
            "a merge driver by info/attributes",
            true,
            "git config merge.x.driver \"$2\"; echo '* merge=x' > .git/info/attributes",
        ),
        (
            "a merge driver by core.attributesFile",
            true,
            "git config merge.x.driver \"$2\"; echo '* merge=x' > .git/x; git config core.attributesFile \"$PWD/.git/x\"",
        ),
        ("merge.default", true, "git config merge.x.driver \"$2\"; git config merge.default x"),
        ("log.showSignature", true, "git config log.showSignature true; git config gpg.program \"$2\""),
    ] {
        let clone = format!("{}/partial", r.outside);
        let mut args = vec!["clone", "--quiet", "--filter=blob:none", &url, "partial"];
        args.extend(sparse.then_some("--sparse"));
        r.host.git(&r.outside, &args).unwrap();
        r.host.check(&["sh", "-c", &format!("cd \"$1\" && {{ {how}; }}"), "_", &clone, &program], None, 60).unwrap();
        let _ = std::fs::remove_file(&ran);
        let scanned = r.host.scan_secrets(&clone, &tip, &base, Scanned::SinceBase, &report);
        assert_eq!(scanned, Ok(vec![]), "{case}");
        assert!(!std::path::Path::new(&ran).exists(), "{case}: the program ran");
        std::fs::remove_dir_all(&clone).unwrap();
    }
}

#[test]
fn a_change_in_a_partial_clone_is_read_whole_by_real_gitleaks_whatever_git_variables_the_user_exports() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    let base = r.commit(&[("a.txt", "1\n")], "first");
    r.commit(&[("a.txt", "2\n")], "second");
    let tip = r.commit(&[("a.txt", "3\n")], "third");
    r.git(&["push", "--quiet", "origin", "main"]);
    r.host.git(&s.origin, &["config", "uploadpack.allowFilter", "true"]).unwrap();
    let (url, report) = (format!("file://{}", s.origin), format!("{}/leaks-publish.json", s.run_dir));
    let (clone, grafts) = (format!("{}/partial", r.outside), format!("{}/grafts", r.outside));
    // By this file the second commit, whose a.txt the scan reads, is not in the range.
    put(&grafts, &format!("{tip} {base}\n"));
    let origins_objects = format!("{}/objects", s.origin);
    for (name, value) in [
        ("GIT_GRAFT_FILE", grafts.as_str()),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", &origins_objects),
        ("GIT_ATTR_SOURCE", "none"),
        ("GIT_NO_LAZY_FETCH", "1"),
    ] {
        r.host.git(&r.outside, &["clone", "--quiet", "--filter=blob:none", "--no-checkout", &url, "partial"]).unwrap();
        let host = ProcessHost::in_environment(environment(None, &[(name, value)]).into_iter(), &Interrupt::new());
        let scanned = host.scan_secrets(&clone, &tip, &base, Scanned::SinceBase, &report);
        assert_eq!(scanned, Ok(vec![]), "{name}");
        std::fs::remove_dir_all(&clone).unwrap();
    }
}

/// Makes the executable PROGRAM, which prints a byte that is no UTF-8 and makes the file RAN: `sh -c PUT_PROGRAM _
/// PROGRAM RAN`.
const PUT_PROGRAM: &str = r#"printf '#!/bin/sh\nprintf "\\351\\n"\n: > "%s"\n' "$2" > "$1" && chmod +x "$1""#;

/// Has the clone say that it is a partial one in the way of git before 2.24 alone.
const PARTIAL_BY_EXTENSION: &str = "cd \"$1\" && git config --unset remote.origin.promisor && \
    git config --unset remote.origin.partialclonefilter && git config core.repositoryFormatVersion 1 && \
    git config extensions.partialClone origin";

#[test]
fn a_change_in_a_partial_clone_is_read_whole_by_real_gitleaks_whatever_the_clone_is_set_to() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    // On origin: a merge whose sides both changed dir/a.txt, one of them moving it, and changed a file each. And
    // one side changed old.txt, which the other deleted, adding new.txt: git reads both to see whether that is a move.
    let lines = |first: &str, last: &str| format!("{first}\n{}{last}\n", "line\n".repeat(40));
    let base = r.commit(
        &[("dir/a.txt", &lines("a", "z")), ("b.txt", "b\n"), ("c.txt", "c\n"), ("old.txt", "1\n2\n3\n")],
        "files",
    );
    r.git(&["switch", "--quiet", "-c", "side"]);
    r.git(&["mv", "dir/a.txt", "dir/moved.txt"]);
    r.git(&["rm", "--quiet", "old.txt"]);
    r.commit(&[("dir/moved.txt", &lines("A", "z")), ("b.txt", "B\n"), ("new.txt", "4\n5\n6\n")], "side");
    r.git(&["switch", "--quiet", "main"]);
    r.commit(&[("dir/a.txt", &lines("a", "Z")), ("c.txt", "C\n"), ("old.txt", "1\n2\nthree\n")], "main");
    let merged = r.host.git_run(&r.path, &["merge", "--quiet", "--no-edit", "side"], 60).unwrap();
    assert_eq!(merged.status, 1, "old.txt is no conflict: {merged:?}");
    r.git(&["rm", "--quiet", "old.txt"]);
    r.git(&["commit", "--quiet", "--no-edit"]);
    let tip = r.git(&["rev-parse", "HEAD"]).trim().to_string();
    r.git(&["push", "--quiet", "origin", "main", "side", "main~1:refs/heads/before"]);
    r.host.git(&s.origin, &["config", "uploadpack.allowFilter", "true"]).unwrap();
    let url = format!("file://{}", s.origin);
    let report = format!("{}/leaks-publish.json", s.run_dir);

    let set = |setting: &str| format!("cd \"$1\" && git config {setting}");
    let grafts = format!("echo {tip} > \"$1/.git/info/grafts\"");
    for (case, how, dir) in [
        ("both sides published", set("x.y 1"), ""),
        ("both sides published, merge.renames", set("merge.renames false"), ""),
        ("both sides published, merge.renameLimit", set("merge.renameLimit 1"), ""),
        ("as cloned", "true".to_string(), ""),
        ("by the extension", PARTIAL_BY_EXTENSION.to_string(), ""),
        ("diff.relative, from a subdirectory", set("diff.relative true"), "/dir"),
        ("grafts", grafts, ""),
        ("merge.renames", set("merge.renames false"), ""),
        ("diff.orderFile", set("diff.orderFile /none"), ""),
        ("log.date and format.pretty", format!("{} && git config format.pretty none", set("log.date none")), ""),
        ("binary by attribute", "echo '* -diff' > \"$1/.git/info/attributes\"".to_string(), ""),
    ] {
        for filter in ["blob:none", "tree:0"] {
            let clone = format!("{}/partial", r.outside);
            let of_filter = format!("--filter={filter}");
            r.host.git(&r.outside, &["clone", "--quiet", &of_filter, "--no-checkout", &url, "partial"]).unwrap();
            r.host.check(&["sh", "-c", &how, "_", &clone], None, 60).unwrap();
            put(&format!("{clone}/dir/x"), "");
            let cwd = format!("{clone}{dir}");
            let scanned = if case.starts_with("both sides published") {
                // The merge alone is unpublished then, and what its sides last had in common is in no diff of a commit
                // scanned.
                r.host.git(&s.origin, &["update-ref", "-d", "refs/heads/main"]).unwrap();
                let published = published(&r.host, &cwd, &tip);
                r.host.git(&s.origin, &["update-ref", "refs/heads/main", &tip]).unwrap();
                r.host.scan_secrets(&cwd, &tip, &base, Scanned::Unpublished(&published), &report)
            } else {
                r.host.scan_secrets(&cwd, &tip, &base, Scanned::SinceBase, &report)
            };
            assert_eq!(scanned, Ok(vec![]), "{case}, {filter}");
            std::fs::remove_dir_all(&clone).unwrap();
        }
    }
}

#[test]
fn a_harmless_warning_of_git_s_does_not_stop_a_scan_whatever_language_git_speaks() {
    let s = Scan::with_real_gitleaks();
    // As git does over its limit of renames; gitleaks knows the warning by its English text.
    let english = "exhaustive rename detection was skipped due to too many files.";
    let warns = format!(
        "case \"$*\" in *' log '*) if [ \"$LC_ALL\" = C ]; then echo 'warning: {english}' >&2; \
         else echo 'Warnung: genaue Erkennung' >&2; fi;; esac"
    );
    git_after(&s.bin, &warns);
    let host = Scan::host(&s.bin, &[("LC_ALL", "de_DE.UTF-8"), ("LANGUAGE", "de")]);
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    assert_eq!(s.publish(&host), Ok(commit));
    let report = format!("{}/leaks-refresh.json", s.run_dir);
    assert_eq!(host.scan_text(&s.repo.path, "a text\n", s.repo.base(), &report), Ok(vec![]));
}

/// Rewrites the commit-graph file PATH so that the commit TIP, which has one parent, has SECOND, a commit in the graph
/// too, as another: `python3 -c SECOND_PARENT PATH TIP SECOND`. The format is gitformat-commit-graph(5)'s.
const SECOND_PARENT: &str = r#"
import os, struct, sys
path, tip, second = sys.argv[1:]
d = bytearray(open(path, "rb").read())
at = {bytes(d[8 + 12 * i:12 + 12 * i]): struct.unpack(">Q", d[12 + 12 * i:20 + 12 * i])[0] for i in range(d[6])}
n = struct.unpack(">I", d[at[b"OIDF"] + 1020:at[b"OIDF"] + 1024])[0]
ids = [d[at[b"OIDL"] + 20 * i:at[b"OIDL"] + 20 * i + 20].hex() for i in range(n)]
parent = at[b"CDAT"] + 36 * ids.index(tip) + 24
d[parent:parent + 4] = struct.pack(">I", ids.index(second))
os.chmod(path, 0o644)
open(path, "wb").write(d)
"#;

#[test]
fn a_push_sends_what_was_scanned_whatever_parents_the_clone_gives_the_commit() {
    for by in ["grafts", "commit-graph", "bitmap"] {
        let s = Scan::with_real_gitleaks();
        let r = &s.repo;
        let commit = r.commit(&[("b.txt", "b\n")], "clean");
        r.git(&["switch", "--quiet", "--orphan", "other"]);
        let other = r.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "never on the branch");
        r.git(&["switch", "--quiet", "main"]);
        if by != "commit-graph" {
            r.put(".git/info/grafts", &format!("{commit} {} {other}\n", r.base()));
        } else {
            r.git(&["-c", "core.commitGraph=true", "commit-graph", "write", "--reachable"]);
            let graph = format!("{}/.git/objects/info/commit-graph", r.path);
            r.host.check(&["python3", "-c", SECOND_PARENT, &graph, &commit, &other], None, 60).unwrap();
        }
        r.git(&["branch", "--quiet", "-D", "other"]);
        if by == "bitmap" {
            let repack = "cd \"$1\" && git repack -a -d -q --write-bitmap-index 2>/dev/null && rm .git/info/grafts";
            r.host.check(&["sh", "-c", repack, "_", &r.path], None, 60).unwrap();
        }
        // git started otherwise takes the other commit for one that main reaches.
        let list = "git -C \"$1\" rev-list $2 --objects main 2>/dev/null";
        let by_bitmap = if by == "bitmap" { "--use-bitmap-index" } else { "--topo-order" };
        let reached = r.host.check(&["sh", "-c", list, "_", &r.path, by_bitmap], None, 60).unwrap();
        assert!(reached.contains(&other), "{by}");
        assert_eq!(s.publish(&r.host), Ok(commit), "{by}");
        let there = r.host.git_run(&s.origin, &["cat-file", "-e", &other], 60).unwrap();
        assert_ne!(there.status, 0, "{by}: the other commit is on origin");
    }
}

#[test]
fn a_change_without_a_secret_is_published_whatever_lines_git_is_set_to_show_around_it() {
    let lines = |changed: &str| -> String {
        (1..=20).map(|n| if [8, 11].contains(&n) { format!("{changed}\n") } else { format!("{n}\n") }).collect()
    };
    for (setting, env) in [
        (("diff.interHunkContext", "5"), ("GIT_DIFF_OPTS", "")),
        (("diff.submodule", "diff"), ("GIT_DIFF_OPTS", "")),
        (("diff.context", "3"), ("GIT_DIFF_OPTS", "--unified=3")),
    ] {
        let s = Scan::with_real_gitleaks();
        let r = &s.repo;
        r.git(&["config", setting.0, setting.1]);
        r.commit(&[("lines", &lines("old"))], "first");
        // A submodule, whose own repository git finds in the clone's.
        let other = Repo::new(&[("lines", &lines("old"))]);
        let add = ["-c", "protocol.file.allow=always", "submodule", "--quiet", "add", &other.path, "sub"];
        r.git(&add);
        r.commit(&[], "submodule");
        let sub = format!("{}/sub", r.path);
        put(&format!("{sub}/lines"), &lines("new"));
        let author = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        r.host.git(&sub, &[&author[..], &["commit", "--quiet", "--all", "-m", "moved"]].concat()).unwrap();
        let commit = r.commit(&[("lines", &lines("new"))], "second");
        assert_eq!(s.publish(&Scan::host(&s.bin, &[env])), Ok(commit), "{setting:?} {env:?}");
    }
}

#[test]
fn a_change_without_a_secret_is_published_to_an_origin_of_any_form_of_url() {
    for url in ["org-123@github.com:o/r.git", "me@server:r.git", "git@host_a:o/r.git"] {
        let s = Scan::with_real_gitleaks();
        s.repo.git(&["remote", "set-url", "--push", "origin", &s.origin]);
        s.repo.git(&["remote", "set-url", "origin", url]);
        // Whatever the host, the repository there is origin.
        tool(&s.bin, "ssh", &format!("#!/bin/sh\n[ \"$1\" = -G ] || exec git-upload-pack '{}'\n", s.origin));
        let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
        assert_eq!(s.publish(&s.repo.host), Ok(commit), "{url}");
    }
}

#[test]
fn a_ref_of_origins_that_moves_during_the_scan_does_not_change_what_is_scanned() {
    let s = Scan::new();
    s.mode(&format!("fetches:{}", s.repo.path));
    let commit = s.repo.commit(&[("b.txt", "b\n")], "clean");
    s.push(&commit).unwrap();
    assert!(s.pushed());
}

#[test]
fn commits_real_gitleaks_does_not_read_whole_are_an_error_not_clean() {
    let s = Scan::with_real_gitleaks();
    s.repo.commit(&[("a.txt", "b\n"), ("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "leak");
    // gitleaks' own git log alone: the scan's other one names core.quotePath.
    let of_gitleaks = "case \"$*\" in *quotePath*) ;; *'log -p'*)";
    for fault in [
        "echo 'warning: a warning' >&2",
        "kill -9 $$",
        // Inside the key, on the last line.
        "n=$(/usr/bin/git \"$@\" | wc -c); /usr/bin/git \"$@\" | head -c $((n - 15)); kill -9 $$",
    ] {
        git_after(&s.bin, &format!("{of_gitleaks} {fault} ;; esac"));
        let Err(PushError::Failed(e)) = s.publish(&s.repo.host) else { panic!("judged: {fault}") };
        let why =
            "gitleaks could not scan what the push would publish, so nothing was pushed: it did not read all of it";
        assert!(e.0.starts_with(why), "{fault}: {e}");
        assert_eq!(s.on_origin(), ["refs/heads/main"], "{fault}");
        let report = format!("{}/leaks-snapshot.json", s.run_dir);
        let judged = s.repo.host.refuse_leaks(&s.repo.path, "HEAD", s.repo.base(), Scanned::SinceBase, &report);
        let Err(PushError::Failed(e)) = judged else { panic!("judged: {fault}") };
        assert!(e.0.starts_with("gitleaks could not scan the change, so nothing judged it: it did not read"), "{e}");
    }
}

/// The change's lines are counted by the engine and by gitleaks, and a scan whose counts differ does not judge.
#[test]
fn a_change_of_any_shape_is_read_whole_by_real_gitleaks() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    let patch = "--- a/x\n+++ b/x\n@@ -1 +1 @@\n-old\n+new\n\\ No newline at end of file\ndiff --git a/x b/x\n";
    r.commit(&[("no line break", "a\nb"), ("crlf", "a\r\nb\rc"), ("patch", patch), ("é \"q\"", "\n\n")], "texts");
    r.commit(
        &[("no line break", "a\nc"), ("binary", "a\0b"), ("empty", ""), ("late nul", &"x\n".repeat(9000))],
        "more",
    );
    r.git(&["mv", "crlf", "moved"]);
    r.git(&["rm", "--quiet", "patch"]);
    r.commit(&[("binary", "text\n"), ("no line break", "a\nc\n"), ("late nul", "\0")], "moved, removed, retyped");
    r.git(&["switch", "--quiet", "-c", "side", "HEAD~1"]);
    r.commit(&[("side.txt", "side")], "side");
    r.git(&["switch", "--quiet", "main"]);
    r.git(&["merge", "--quiet", "--no-commit", "side"]);
    let merge = r.commit(&[("side.txt", "both\n")], "merge");
    assert_eq!(s.publish(&r.host).as_ref(), Ok(&merge));
    // So is nothing, when origin has it all.
    assert_eq!(s.publish(&r.host), Ok(merge));
}

/// A checkout whose main merges three branches in one commit that itself adds the planted key, with a commit on top;
/// that merge.
fn with_a_leaking_octopus(s: &Scan) -> String {
    let r = &s.repo;
    for name in ["one", "two"] {
        r.git(&["switch", "--quiet", "-c", name, r.base()]);
        r.commit(&[(name, name)], name);
    }
    r.git(&["switch", "--quiet", "main"]);
    r.commit(&[("main.txt", "main\n")], "main");
    r.git(&["merge", "--quiet", "--no-commit", "one", "two"]);
    let merge = r.commit(&[("cfg.py", &format!("key = {PLANTED_KEY}\n"))], "octopus");
    r.commit(&[("tip.txt", "tip\n")], "tip");
    merge
}

#[test]
fn a_merge_of_three_parents_is_refused_whatever_git_variables_the_engine_was_started_with() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    let merge = with_a_leaking_octopus(&s);
    let (listed, elsewhere) = (format!("{}/listed", r.outside), format!("{}/elsewhere", r.outside));
    put(&listed, &format!("{merge}\n"));
    r.git(&["clone", "--quiet", "--no-hardlinks", &r.path, &elsewhere]);
    let other = format!("{elsewhere}/.git");
    put(&format!("{other}/shallow"), &format!("{merge}\n"));
    r.git(&["-c", "core.commitGraph=true", "commit-graph", "write", "--reachable"]);
    let graph = format!("{}/.git/objects/info/commit-graph", r.path);
    r.host.check(&["python3", "-c", NO_PARENTS, &graph, &merge], None, 60).unwrap();
    let as_ever = s.publish(&r.host);
    let Err(PushError::Failed(said)) = &as_ever else { panic!("{as_ever:?}") };
    assert!(said.0.contains("three or more parents"), "{said}");
    for (name, value) in [
        ("GIT_SHALLOW_FILE", listed.as_str()),
        ("GIT_DIR", &other),
        ("GIT_COMMON_DIR", &other),
        ("GIT_TEST_COMMIT_GRAPH", "1"),
    ] {
        // git started with the variable takes the merge for a commit without parents.
        let list = "env \"$2=$3\" git -C \"$1\" -c core.commitGraph=false rev-list --parents main";
        let by_it = r.host.check(&["sh", "-c", list, "_", &r.path, name, value], None, 60).unwrap();
        assert!(by_it.lines().any(|line| line == merge), "{name}: {by_it}");

        assert_eq!(s.publish(&Scan::host(&s.bin, &[(name, value)])), as_ever, "{name}");
        assert_eq!(r.git(&["ls-remote", "--heads", "origin", "x"]), "", "{name}: pushed");
    }
}

/// Has the commit-graph at argv[1] say that the commit argv[2] has no parents, its checksum left wrong, which git does
/// not check as it reads.
pub(in crate::host) const NO_PARENTS: &str = r#"
import os, sys
path, commit = sys.argv[1:]
os.chmod(path, 0o644)
d = bytearray(open(path, "rb").read())
at = {bytes(d[e:e + 4]): int.from_bytes(d[e + 4:e + 12], "big") for e in range(8, 8 + 12 * d[6], 12)}
n = int.from_bytes(d[at[b"OIDF"] + 1020:at[b"OIDF"] + 1024], "big")
ids = [d[at[b"OIDL"] + 20 * i:at[b"OIDL"] + 20 * i + 20].hex() for i in range(n)]
row = at[b"CDAT"] + 36 * ids.index(commit)
d[row + 20:row + 28] = bytes.fromhex("70000000" * 2)
open(path, "wb").write(d)
"#;

#[test]
fn a_clean_change_is_pushed_where_a_shallow_file_lists_its_tip_and_from_a_clone_that_is_shallow() {
    let s = Scan::with_real_gitleaks();
    let r = &s.repo;
    r.commit(&[("a.txt", "a\nb\n")], "on origin");
    r.git(&["push", "--quiet", "origin", "main"]);
    let shallow = format!("{}/shallow", r.outside);
    r.git(&["clone", "--quiet", "--depth=1", &format!("file://{}", s.origin), &shallow]);
    let report = format!("{}/leaks-publish.json", s.run_dir);
    for (branch, cwd) in [("ordinary", &r.path), ("cut-off", &shallow)] {
        let git = |args: &[&str]| r.host.git(cwd, args).unwrap().trim().to_string();
        let base = git(&["rev-parse", "HEAD"]);
        git(&["switch", "--quiet", "-c", branch]);
        git(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "one",
        ]);
        let tip = git(&["rev-parse", "HEAD"]);
        let listed = format!("{}/listed", r.outside);
        put(&listed, &format!("{tip}\n"));
        let host = Scan::host(&s.bin, &[("GIT_SHALLOW_FILE", &listed)]);
        assert!(host.is_ancestor(cwd, &base, &tip).unwrap(), "{branch}");
        assert_eq!(push_to_origin(&host, cwd, branch, &base, &report), Ok(tip), "{branch}");
    }
}

#[test]
fn a_push_from_a_worktree_goes_by_the_urls_git_has_there_once_the_scan_is_done() {
    let s = Scan::new();
    let r = &s.repo;
    let origin = r.host.origin_urls(&r.path).unwrap().unwrap();
    let (tree, other) = (format!("{}/tree", r.outside), format!("{}/other.git", r.outside));
    r.git(&["clone", "--quiet", "--bare", &s.origin, &other]);
    r.git(&["config", "extensions.worktreeConfig", "true"]);
    r.git(&["worktree", "add", "--quiet", "-b", "x", &tree]);
    let report = format!("{}/leaks-publish.json", s.run_dir);
    let published = r.host.published(&r.path, "x", &origin).unwrap();
    let to = PushTo { commit: r.base(), branch: "x", over: None };
    let push = || r.host.push_branch(&tree, &r.path, to, r.base(), &report, &published);
    s.mode(&format!("runs:git -C '{tree}' config --worktree remote.origin.pushurl '{other}'"));

    let Err(PushError::Failed(e)) = push() else { panic!("pushed to {other}") };

    assert!(e.0.contains(&other) && e.0.contains(&tree), "{e}");
    assert_eq!(r.git(&["ls-remote", "--heads", &other, "x"]), "");
    s.mode("clean");
    r.host.git(&tree, &["config", "--worktree", "--unset", "remote.origin.pushurl"]).unwrap();
    assert_eq!(push(), Ok(()));
    assert!(r.git(&["ls-remote", "--heads", &s.origin, "x"]).starts_with(r.base()));
}
