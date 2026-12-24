//! The secret scan before each push and each local quality round (Host::scan_secrets): gitleaks over what the push
//! would publish, or over the change alone, with the rules taken from the run's base, and the `gitleaks:allow` comments
//! the change adds; and the same rules over a text the run is about to post on GitHub (Host::scan_text).

use std::fmt;

use super::{checked, Completed, Host, DEFAULT_TIMEOUT, IN_DIR};
use crate::constants::{GITLEAKS_ALLOW, GITLEAKS_EXTEND_DEPTH, GITLEAKS_INSTALL, GITLEAKS_TIMEOUT, REMOTE};
use crate::error::{shortened, OrchestratorError};
use crate::quality::Leak;
use serde_json::Value;

/// A push refused because what it would publish holds secrets, as Host::refuse_leaks finds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaksFound {
    /// What the scan found; never empty.
    pub leaks: Vec<Leak>,
    /// Where gitleaks wrote its report.
    pub report_path: String,
}

impl LeaksFound {
    /// How many secrets gitleaks found, as a clause: "gitleaks found 2 secrets".
    pub fn found(&self) -> String {
        let n = self.leaks.len();
        format!("gitleaks found {n} secret{}", if n == 1 { "" } else { "s" })
    }
}

impl fmt::Display for LeaksFound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (found, report) = (self.found(), &self.report_path);
        write!(f, "{found} in what the push would publish, so nothing was pushed (report: {report}):")?;
        self.leaks.iter().try_for_each(|leak| write!(f, "\n- {leak}"))
    }
}

/// Which of the commits reachable from the one scanned a secret scan reads (Host::scan_secrets).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scanned {
    /// Those no origin ref reaches: what a push of the commit would publish.
    Unpublished,
    /// Those the run's base does not reach: the change alone, for a snapshot judged where it is, which publishes
    /// nothing, so the commits below the base, the human's, are none of its concern.
    SinceBase,
}

impl Scanned {
    /// Why a run whose scans read these commits needs gitleaks, as a clause that opens an error.
    pub(super) fn why_gitleaks(self) -> &'static str {
        match self {
            Scanned::Unpublished => "this run pushes, and every push is scanned for secrets first",
            Scanned::SinceBase => "the quality gate scans each snapshot for secrets before it judges it",
        }
    }
}

/// Host::scan_secrets, which says what it does.
pub(super) fn scan_secrets<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    base: &str,
    scanned: Scanned,
    report_path: &str,
) -> Result<Vec<Leak>, OrchestratorError> {
    let pushed = |e: OrchestratorError| OrchestratorError(format!("nothing was pushed: {e}"));
    let BaseRules { directory: rules, config, ignore } = write_base_rules(host, cwd, base, report_path, pushed)?;
    let source = format!("{}/gitleaks-source", report_dir(report_path));
    // gitleaks also reads <source>/.gitleaksignore, which in the working tree the change could write: it scans from an
    // empty directory, the repository named by GIT_DIR. And a report an earlier scan left would be read as this one's.
    let clear = ["sh", "-c", "rm -rf -- \"$1\" \"$2\" && mkdir -p -- \"$1\"", "_", &source, report_path];
    host.check(&clear, None, DEFAULT_TIMEOUT)?;
    let git_dir = host.git(cwd, &["rev-parse", "--absolute-git-dir"])?;
    let on = host.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
    let failed = match scanned {
        Scanned::Unpublished => {
            format!("gitleaks could not scan what the push would publish{on}, so nothing was pushed")
        }
        Scanned::SinceBase => format!("gitleaks could not scan the change{on}, so nothing judged it"),
    };
    let excluded = match scanned {
        Scanned::Unpublished => format!("--remotes={REMOTE}"),
        Scanned::SinceBase => base.to_string(),
    };
    let empty_tree = host.git(cwd, &["hash-object", "-t", "tree", "/dev/null"])?;
    let git_env = scan_git_env(git_dir.trim(), empty_tree.trim());
    let range = fixed_range(host, &git_env, &source, commit, &excluded)?;
    if let Some(merge) = range.octopus {
        let short: String = merge.chars().take(12).collect();
        return Err(OrchestratorError(format!(
            "{failed}: merge {short} has three or more parents, and git shows no diff of what such a merge adds; \
             merge its branches one at a time"
        )));
    }
    let log_opts = format!("{PATCH_OPTS} {}", range.revisions);
    let log_flag = format!("--log-opts={log_opts}");
    let mut argv = vec!["sh", "-c", IN_DIR, "_", &rules];
    argv.extend(git_env.iter().map(String::as_str));
    // --platform none: gitleaks logs an error for an origin URL it cannot make links to findings of, such as
    // `me@server:r.git`, which bytes_read would take for a failed read.
    argv.extend(["gitleaks", "git", &log_flag, "--platform", "none", "--redact", "--no-banner", "--no-color"]);
    argv.extend(["--exit-code", "1", "--report-format", "json", "--report-path", report_path, "--config", &config]);
    argv.extend(["--gitleaks-ignore-path", &ignore, &source]);
    let proc = host.run(&argv, None, GITLEAKS_TIMEOUT)?;
    let mut leaks = reported(host, &proc, report_path, &failed)?;
    let patch = scanned_patch(host, &git_env, &source, &log_opts)?;
    if bytes_read(&proc.stderr) != Some(vec![crate::patch::added_bytes(&patch)]) {
        return Err(OrchestratorError(format!("{failed}: {NOT_ALL_READ}")));
    }
    leaks.extend(allow_comments(&patch)?);
    Ok(leaks)
}

/// The options with which both reads of a scan, gitleaks' and scanned_patch's, have `git log -p` show every line the
/// commits add, whatever git's configuration says: the byte check cannot see what both leave out. In order: a merge's
/// own changes, a file as it is and not as a textconv driver shows it, the files of a commit without parents
/// (log.showRoot), no lines between two hunks (diff.interHunkContext), which are not added, and a submodule's commit as
/// one line, always (diff.submodule, diff.ignoreSubmodules, submodule.<name>.ignore).
const PATCH_OPTS: &str = "--diff-merges=remerge --no-textconv --root --inter-hunk-context=0 --submodule=short \
                          --ignore-submodules=none";

/// The commits a scan reads, as fixed_range finds them.
struct FixedRange {
    /// The arguments that select them for `git log`, separated by spaces: ids alone, unless there are none to read.
    revisions: String,
    /// The id of one of them with three or more parents.
    octopus: Option<String>,
}

/// The commits reachable from commit but not from excluded, a revision or `--remotes=<remote>`, as they are now: a ref
/// that moves later, as when another run pushes or the user fetches, does not change what revisions selects. git runs
/// in source under git_env (scan_git_env).
fn fixed_range<H: Host + ?Sized>(
    host: &H,
    git_env: &[String],
    source: &str,
    commit: &str,
    excluded: &str,
) -> Result<FixedRange, OrchestratorError> {
    let mut argv: Vec<&str> = git_env.iter().map(String::as_str).collect();
    argv.extend(["git", "-C", source, "rev-list", "--topo-order", "--boundary", "--parents"]);
    argv.extend([commit, "--not", excluded]);
    let listed = host.check(&argv, None, GITLEAKS_TIMEOUT)?;
    // A line is a commit's id and its parents'. The commits come first, commit itself before the rest; then, each after
    // a "-", their parents outside the range, which reach all that excluded takes out of it.
    let (outside, inside): (Vec<&str>, Vec<&str>) = listed.lines().partition(|line| line.starts_with('-'));
    let id = |line: &str| line.trim_start_matches('-').split(' ').next().unwrap_or_default().to_string();
    let octopus = inside.iter().find(|line| line.split(' ').count() > 3).map(|line| id(line));
    let revisions = match inside.first() {
        None => format!("{commit} --not {commit}"),
        Some(tip) => std::iter::once(id(tip))
            .chain(outside.iter().map(|line| format!("^{}", id(line))))
            .collect::<Vec<_>>()
            .join(" "),
    };
    Ok(FixedRange { revisions, octopus })
}

/// Why a scan that found nothing, or not all, does not judge: what follows the failed of its error.
const NOT_ALL_READ: &str = "it did not read all of it, as when its git fails or prints a warning";

/// How many bytes each gitleaks run whose log stderr holds read, in order; None when one logged an error, as a run does
/// whose git printed anything on standard error. gitleaks exits as after a whole scan even so, and also when its git
/// died early, which shows only in a number lower than what there was to read.
fn bytes_read(stderr: &str) -> Option<Vec<u64>> {
    if stderr.lines().any(|line| line.split_whitespace().nth(1) == Some("ERR")) {
        return None;
    }
    // As in "3:08PM INF scanned ~34 bytes (34 bytes) in 163ms".
    let sizes = stderr.lines().filter_map(|line| line.split_once(" INF scanned ~")?.1.split(' ').next());
    sizes.map(|size| size.parse().ok()).collect()
}

/// The file name scan_text scans its text under, which a project's rules may match by `path`, as they do any file's.
/// Only gitleaks and its report see it: a text's Leak has no file, and a fingerprint without the name.
const TEXT_NAME: &str = "posted-text";

/// Runs a gitleaks command on standard input committed as the file NAME in a new repository, REPO, and exits as it
/// does: `sh -c SCAN_COMMITTED _ REPO NAME REPORT RULES COMMAND...`, with COMMAND run in the directory RULES. REPO
/// and REPORT are deleted first; REPO, which holds the text, is the caller's to delete. When a step before COMMAND
/// fails, COMMAND does not run, there is no REPORT, and the exit status is that step's.
///
/// Before COMMAND, gitleaks scans REPO by one rule that matches a whole file, and quotes what it matched, not
/// redacted, in REPO/proof.json, for read_whole. That proof is needed because gitleaks takes a git that fails, or
/// that prints a warning, for one that shows no change: it finds nothing and exits 0. It is a proof of its own run
/// only; bytes_read tells whether COMMAND, a `gitleaks git` of REPO, read as much. COMMAND does not apply that rule
/// itself, as a global allowlist among the project's rules that matches in the text would drop the proof.
///
/// git reads no configuration but REPO/config and no variable of the user's but where its own programs are, so that
/// nothing set for the project's repository changes or stops the diff. safe.directory is for a file system that
/// gives REPO another owner; the attribute has git show a text with a NUL as text too.
const SCAN_COMMITTED: &str = r#"repo=$1 name=$2 report=$3 rules=$4; shift 4
unset $(env | LC_ALL=C sed -n '/^GIT_EXEC_PATH=/d; s/^\(GIT_[A-Za-z0-9_]*\)=.*/\1/p')
export GIT_CONFIG_NOSYSTEM=1 GIT_ATTR_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$repo/config"
rm -rf -- "$repo" "$report" && mkdir -p -- "$repo/.git/info" &&
    printf '%s\n' '[safe]' 'directory = *' '[core]' 'attributesFile = /dev/null' \
        '[user]' 'name = octoflow' 'email = octoflow' > "$repo/config" &&
    printf '%s\n' '[[rules]]' 'id = "whole"' "regex = '(?s)^.*$'" > "$repo/proof.toml" &&
    echo '* diff' > "$repo/.git/info/attributes" && git init -q --template= -- "$repo" &&
    blob=$(git -C "$repo" hash-object -w --stdin) &&
    git -C "$repo" update-index --add --cacheinfo "100644,$blob,$name" &&
    git -C "$repo" commit -q -m "$name" && cd -- "$rules" &&
    gitleaks git --ignore-gitleaks-allow --no-banner --no-color --exit-code 0 --report-format json \
        --report-path "$repo/proof.json" --config "$repo/proof.toml" --gitleaks-ignore-path "$repo" "$repo" &&
    "$@""#;

/// Whether proof, the report SCAN_COMMITTED leaves in REPO/proof.json, says that gitleaks read all of text in one
/// piece.
fn read_whole(proof: &str, text: &str) -> bool {
    let Ok(Value::Array(found)) = serde_json::from_str::<Value>(proof) else {
        return false;
    };
    // gitleaks leaves out the line breaks at both ends of what it quotes. A finding's lines would not do: they are off
    // where a match starts or ends in a line break.
    let whole = Some(text.trim_matches('\n'));
    found.iter().any(|f| f["Match"].as_str().map(|quoted| quoted.trim_matches('\n')) == whole)
}

/// ignore, a .gitleaksignore, with TEXT_NAME put before each entry for a text, `:<rule>:<line>`, which makes it the
/// fingerprint gitleaks gives the finding; every other line as it is.
fn naming_text(ignore: &str) -> String {
    let named = |line: &str| match line.trim_start() {
        entry if entry.starts_with(':') => format!("{TEXT_NAME}{entry}\n"),
        _ => format!("{line}\n"),
    };
    ignore.lines().map(named).collect()
}

/// Host::scan_text, which says what it does.
///
/// The text is scanned as a commit, not by `gitleaks stdin`, which cuts a long text into chunks and misses a secret
/// across a cut, and scans nothing of a text that starts like a binary file ("SQLite", "%PDF"). Of a diff gitleaks
/// scans each run of added lines, here the whole text, in one piece.
pub(super) fn scan_text<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    text: &str,
    base: &str,
    report_path: &str,
) -> Result<Vec<Leak>, OrchestratorError> {
    // git shows no diff of an empty file, so there would be no proof that gitleaks read it.
    if text.is_empty() {
        return Ok(vec![]);
    }
    let on = host.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
    let failed = format!("gitleaks could not scan the text{on}");
    // Not every caller is a run, whose start has checked it.
    if let Some(problem) = host.gitleaks_problem() {
        return Err(OrchestratorError(format!("{failed}: {problem}: {GITLEAKS_INSTALL}")));
    }
    let BaseRules { directory, config, ignore } = write_base_rules(host, cwd, base, report_path, |e| e)?;
    let ignored = host.read(&ignore)?.unwrap_or_default();
    host.write(&ignore, &naming_text(&ignored), false)?;
    let repo = format!("{}/gitleaks-text", report_dir(report_path));
    let mut argv = vec!["sh", "-c", SCAN_COMMITTED, "_", &repo, TEXT_NAME, report_path, &directory];
    // --ignore-gitleaks-allow: a `gitleaks:allow` in the text would hide the secret on its line, silently.
    argv.extend(["gitleaks", "git", "--ignore-gitleaks-allow", "--redact", "--no-banner", "--no-color"]);
    argv.extend(["--exit-code", "1", "--report-format", "json", "--report-path", report_path, "--config", &config]);
    argv.extend(["--gitleaks-ignore-path", &ignore, &repo]);
    let proc = host.run(&argv, Some(text), GITLEAKS_TIMEOUT);
    let proof = host.read(&format!("{repo}/proof.json"));
    host.check(&["rm", "-rf", "--", &repo], None, DEFAULT_TIMEOUT)?;
    let proc = proc?;
    let mut leaks = reported(host, &proc, report_path, &failed)?;
    // SCAN_COMMITTED's two runs, the one that proves it read the text whole and the one that judges it.
    let as_much = matches!(bytes_read(&proc.stderr).as_deref(), Some([proof, command]) if proof == command);
    if !as_much || !read_whole(&proof?.unwrap_or_default(), text) {
        return Err(OrchestratorError(format!("{failed}: {NOT_ALL_READ}")));
    }
    for leak in &mut leaks {
        leak.file.clear();
        leak.commit.clear();
        leak.fingerprint = format!(":{}:{}", leak.rule, leak.line);
    }
    Ok(leaks)
}

/// The findings of the gitleaks run that exited as proc says and wrote its JSON report to report_path, run with
/// `--exit-code 1`. Errors, each opening with failed, which says what could not be scanned: gitleaks exited other than
/// 0 or 1, wrote no report or one that is not a list of findings, or exited 1 with an empty one, as it does when it
/// cannot load its config.
fn reported<H: Host + ?Sized>(
    host: &H,
    proc: &Completed,
    report_path: &str,
    failed: &str,
) -> Result<Vec<Leak>, OrchestratorError> {
    let last = proc.stderr.trim().rsplit('\n').next().unwrap_or_default();
    let said = shortened(if last.is_empty() { "nothing" } else { last }, 160);
    if proc.status != 0 && proc.status != 1 {
        return Err(OrchestratorError(format!("{failed}: it exited with status {}: {said}", proc.status)));
    }
    let text = host.read(report_path)?;
    let leaks = match &text {
        None => None,
        Some(text) => findings(text)
            .map_err(|e| OrchestratorError(format!("{failed}: its report {report_path} cannot be read: {e}")))?,
    };
    match leaks {
        Some(leaks) if proc.status == 0 || !leaks.is_empty() => Ok(leaks),
        _ => Err(OrchestratorError(format!(
            "{failed}: it exited with status {} and wrote {}: {said}",
            proc.status,
            if text.is_none() { "no report" } else { "no finding" }
        ))),
    }
}

/// The Leaks of a gitleaks JSON report, text; None when it is no list. Errors, saying why: text is not JSON, or a
/// finding in the list lacks a field or has one of another type.
fn findings(text: &str) -> Result<Option<Vec<Leak>>, String> {
    let Value::Array(items) = serde_json::from_str::<Value>(text).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    items
        .iter()
        .map(|f| {
            let field = |key: &str| f.get(key).ok_or_else(|| format!("{key:?}"));
            let string = |key: &str| field(key)?.as_str().map(String::from).ok_or(format!("{key} is no string"));
            // RuleID, File, then StartLine: the first of them missing is the one named.
            let (rule, file) = (string("RuleID")?, string("File")?);
            let line = match field("StartLine")? {
                Value::Number(n) => n.as_u64().or_else(|| n.as_f64().filter(|x| *x >= 0.0).map(|x| x.trunc() as u64)),
                Value::String(s) => super::decimal_int(s).and_then(|n| u64::try_from(n).ok()),
                _ => None,
            };
            let line = line.ok_or("StartLine is no line number")?;
            Ok(Leak { rule, file, line, commit: string("Commit")?, fingerprint: string("Fingerprint")? })
        })
        .collect::<Result<Vec<Leak>, String>>()
        .map(Some)
}

/// What gitleaks reads of the commits log_opts selects: their `git log -p`, each commit's patch after its id on a line
/// of its own that starts with a NUL. git runs as gitleaks runs it, in source under git_env (scan_git_env), so both get
/// the same patches.
fn scanned_patch<H: Host + ?Sized>(
    host: &H,
    git_env: &[String],
    source: &str,
    log_opts: &str,
) -> Result<Vec<u8>, OrchestratorError> {
    let mut argv: Vec<&str> = git_env.iter().map(String::as_str).collect();
    argv.extend(["git", "-C", source, "-c", "core.quotePath=false", "log", "-p", "-U0", "--no-color"]);
    argv.extend(["--no-ext-diff", "--src-prefix=a/", "--dst-prefix=b/", "--format=%x00%H"]);
    argv.extend(log_opts.split_whitespace());
    checked(host, &argv, host.run_verbatim(&argv, None, GITLEAKS_TIMEOUT)?)
}

/// A Leak for each line holding `gitleaks:allow` that patch, scanned_patch's, adds, read by crate::patch::added_lines.
/// Errors: as added_lines'.
fn allow_comments(patch: &[u8]) -> Result<Vec<Leak>, OrchestratorError> {
    let mut leaks = vec![];
    // A NUL inside a line of a patch starts no commit.
    let mut text = b"\n".to_vec();
    text.extend(patch);
    for block in split_bytes(&text, b"\n\0").into_iter().skip(1) {
        let (commit, patch) = match block.iter().position(|&b| b == b'\n') {
            Some(i) => (&block[..i], &block[i + 1..]),
            None => (block, &b""[..]),
        };
        let commit = String::from_utf8_lossy(commit);
        for (path, lines) in crate::patch::added_lines(patch)?.iter() {
            for (line, added) in lines {
                if contains(added, GITLEAKS_ALLOW.as_bytes()) {
                    leaks.push(Leak {
                        rule: "gitleaks-allow".into(),
                        file: path.to_string(),
                        line: *line,
                        commit: commit.to_string(),
                        fingerprint: format!("{commit}:{path}:gitleaks-allow:{line}"),
                    });
                }
            }
        }
    }
    Ok(leaks)
}

/// The settings of git's configuration the secret scan overrides, by scan_git_env, besides attr.tree. Each keeps git
/// from what makes gitleaks read nothing and still exit 0: a warning on standard error for a ref named as a commit's
/// id, which git reads as that commit all the same, and colours in the patch.
const SCAN_GIT_CONFIG: [(&str, &str); 2] = [("core.warnAmbiguousRefs", "false"), ("color.diff", "false")];

/// git's traces, each of which can go to standard error, where any line makes gitleaks read nothing. Off as "0" and not
/// unset, which would let trace2's be turned on by git's configuration.
const GIT_TRACES: [&str; 13] = [
    "GIT_TRACE",
    "GIT_TRACE_FSMONITOR",
    "GIT_TRACE_PACKET",
    "GIT_TRACE_PACKFILE",
    "GIT_TRACE_PACK_ACCESS",
    "GIT_TRACE_PERFORMANCE",
    "GIT_TRACE_REFS",
    "GIT_TRACE_SETUP",
    "GIT_TRACE_SHALLOW",
    "GIT_TRACE_CURL",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
];

/// The `env` prefix under which the secret scan runs git, and gitleaks, which runs git: the repository at git_dir,
/// with no tree's attributes, so that no .gitattributes the change commits or the base holds decides how git diffs a
/// file; git diffs as text every file it takes for text by its content. empty_tree is the repository's empty tree.
/// $GIT_DIR/info/attributes and core.attributesFile still apply, which only the repository's or the user's own files
/// set, never a change. SCAN_GIT_CONFIG applies, and GIT_TRACES are off. GIT_DIFF_OPTS, which would
/// put lines around the added ones into a patch, is unset.
///
/// Each commit has its own parents, not those a grafts file gives it. The file GIT_GRAFT_FILE names cannot exist, which
/// leaves the clone's own out without a word; for one that does, if only /dev/null, git prints a hint on standard error,
/// after which gitleaks reads nothing. Only the scan's git gets it: a gc that a fetch or a merge starts would delete
/// the history that only the clone's grafts file keeps.
///
/// GIT_DIR, from a directory outside the working tree, leaves out the working tree's .gitattributes. attr.tree goes in
/// as GIT_CONFIG_COUNT sets config, so that it reaches the git gitleaks starts and overrides the user's. GIT_WORK_TREE,
/// GIT_ATTR_SOURCE and GIT_CONFIG_PARAMETERS (which `git -c` exports, read after GIT_CONFIG_COUNT) would bring a
/// tree's attributes back, and are unset.
fn scan_git_env(git_dir: &str, empty_tree: &str) -> Vec<String> {
    let mut env: Vec<String> =
        ["env", "-u", "GIT_WORK_TREE", "-u", "GIT_ATTR_SOURCE", "-u", "GIT_CONFIG_PARAMETERS", "-u", "GIT_DIFF_OPTS"]
            .map(String::from)
            .into();
    env.extend([format!("GIT_DIR={git_dir}"), "GIT_GRAFT_FILE=/dev/null/grafts".to_string()]);
    env.extend(GIT_TRACES.map(|trace| format!("{trace}=0")));
    let config: Vec<(&str, &str)> = [("attr.tree", empty_tree)].into_iter().chain(SCAN_GIT_CONFIG).collect();
    env.push(format!("GIT_CONFIG_COUNT={}", config.len()));
    for (i, (key, value)) in config.iter().enumerate() {
        env.extend([format!("GIT_CONFIG_KEY_{i}={key}"), format!("GIT_CONFIG_VALUE_{i}={value}")]);
    }
    env
}

/// The gitleaks rules a secret scan reads, written from base beside report_path (write_base_rules).
struct BaseRules {
    /// The directory holding base's .gitleaks.toml and the files it extends, at their paths from the repository's
    /// top level: the working directory to run gitleaks in, which reads an `[extend] path` from there.
    directory: String,
    /// The path to give gitleaks as --config, in directory.
    config: String,
    /// The path to give gitleaks as --gitleaks-ignore-path: base's .gitleaksignore, empty where base has none.
    ignore: String,
}

/// The directory of report_path, a path in the run's directory.
fn report_dir(report_path: &str) -> &str {
    report_path.rsplit_once('/').map_or(report_path, |(d, _)| d)
}

/// Write base's gitleaks rules beside report_path, in the directory gitleaks-rules and the file gitleaksignore,
/// replacing whatever they held: base's .gitleaks.toml, or gitleaks' defaults where base has none, and its
/// .gitleaksignore. Each file it extends with `[extend] path`, and each one that file extends in turn, as far as
/// GITLEAKS_EXTEND_DEPTH says gitleaks reads, is written from base at that path in the directory: gitleaks reads such a
/// path from its working directory, and base's authors write it from the repository's top level, so every file
/// gitleaks reads is base's.
///
/// Errors, failing closed, each passed through refused, which may say what the failure leaves undone: a file in the
/// chain is refused by extended_file or base_rules_file, or extends what is no file in base or a file already in the
/// chain, or base's .gitleaksignore is refused by base_rules_file, each naming the file; git cannot read base; the
/// files cannot be written.
fn write_base_rules<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    base: &str,
    report_path: &str,
    refused: impl Fn(OrchestratorError) -> OrchestratorError,
) -> Result<BaseRules, OrchestratorError> {
    let directory = report_dir(report_path);
    let (rules, ignore) = (format!("{directory}/gitleaks-rules"), format!("{directory}/gitleaksignore"));
    let written = write_rules_chain(host, cwd, base, &rules).and_then(|config| {
        let ignored = base_rules_file(host, cwd, base, ".gitleaksignore")?;
        host.write(&ignore, &ignored.unwrap_or_default(), false)?;
        Ok(config)
    });
    let config = written.map_err(refused)?;
    Ok(BaseRules { directory: rules, config, ignore })
}

/// write_base_rules' chain of rules files, written into the directory rules; returns the path of the first, for
/// --config. Errors: as write_base_rules', the .gitleaksignore's aside, none passed through refused.
fn write_rules_chain<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    base: &str,
    rules: &str,
) -> Result<String, OrchestratorError> {
    host.check(&["rm", "-rf", "--", rules], None, DEFAULT_TIMEOUT)?;
    let mut chain = vec![".gitleaks.toml".to_string()];
    let refused =
        |chain: &[String], why: String| base_rules_refused(base, &format!("{} {why}", chain[chain.len() - 1]));
    let config = format!("{rules}/{}", chain[0]);
    let mut spelled = chain[0].clone();
    let mut text =
        base_rules_file(host, cwd, base, &chain[0])?.unwrap_or_else(|| "[extend]\nuseDefault = true\n".to_string());
    loop {
        host.write(&format!("{rules}/{spelled}"), &text, false)?;
        if chain.len() > GITLEAKS_EXTEND_DEPTH as usize {
            return Ok(config);
        }
        let Some(extended) = extended_file(&text).map_err(|why| refused(&chain, why))? else {
            return Ok(config);
        };
        // gitleaks opens the path as spelled, and the copy is written so; every directory on the way is one this
        // makes, so the path reaches that copy, which in base is at the path's normal form.
        let name = normpath(&extended);
        if chain.contains(&name) {
            let round = [chain.as_slice(), std::slice::from_ref(&name)].concat().join(" -> ");
            return Err(refused(&chain, format!("extends {extended:?}, which comes back round: {round}")));
        }
        text = match base_rules_file(host, cwd, base, &name)? {
            Some(text) => text,
            None => return Err(refused(&chain, format!("extends {extended:?}, which is no file in base"))),
        };
        chain.push(name);
        spelled = extended;
    }
}

/// base's file at name, one the secret scan takes its rules from, as file_at gives it, as text; None where base has
/// none. Errors, failing closed as base_rules_refused says: base has a symbolic link there, whose target this does not
/// follow, or a file that is not UTF-8; and as file_at's.
fn base_rules_file<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    base: &str,
    name: &str,
) -> Result<Option<String>, OrchestratorError> {
    match blob_at(host, cwd, base, name)? {
        None => Ok(None),
        Some((_, true)) => {
            Err(base_rules_refused(base, &format!("{name} is a symbolic link in base, and only a file is read there")))
        }
        Some((bytes, false)) => {
            String::from_utf8(bytes).map(Some).map_err(|_| base_rules_refused(base, &format!("{name} is not UTF-8")))
        }
    }
}

/// What Host::file_at gives for path, and whether commit has a symbolic link there, whose bytes are then the path it
/// points to; None where file_at gives None. Errors: as file_at's.
pub(super) fn blob_at<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    path: &str,
) -> Result<Option<(Vec<u8>, bool)>, OrchestratorError> {
    // Each entry is `<mode> <type> <object>\t<path>`; a directory's type is tree, a symbolic link's mode 120000. A path
    // ending in "/", or none, lists a directory's entries instead, so only an entry at path itself counts.
    let literal = format!(":(top,literal){path}");
    let listing = host.git_verbatim(cwd, &["ls-tree", "--full-tree", "-z", commit, "--", &literal])?;
    let entry = listing.split(|&b| b == 0).next().unwrap_or_default();
    let (fields, listed) = match entry.iter().position(|&b| b == b'\t') {
        Some(i) => (&entry[..i], &entry[i + 1..]),
        None => (entry, &b""[..]),
    };
    let mut fields = fields.split(|&b| b == b' ');
    let (mode, kind, blob) = (fields.next().unwrap_or_default(), fields.next(), fields.next());
    let (Some(b"blob"), Some(blob)) = (kind, blob) else {
        return Ok(None);
    };
    if listed != path.as_bytes() {
        return Ok(None);
    }
    let blob = String::from_utf8_lossy(blob);
    Ok(Some((host.git_verbatim(cwd, &["cat-file", "blob", &blob])?, mode == b"120000")))
}

/// The error the secret scan fails closed with when it cannot take its rules from base, a commit, as gitleaks would
/// read them; why names the file and says what is wrong with it, and follows "its".
fn base_rules_refused(base: &str, why: &str) -> OrchestratorError {
    let short: String = base.chars().take(12).collect();
    OrchestratorError(format!("the secret scan takes its rules from base {short}, but its {why}"))
}

/// The path of the file that config, a gitleaks config's text, extends with `[extend] path`, as config spells it, from
/// the repository's top level, from which a gitleaks run there reads it; None where config extends none (no [extend],
/// no path, or an empty one). gitleaks reads its config's keys whatever their case, so `[Extend] Path` counts too.
///
/// Errors, saying why in words that follow the config file's name: config is not TOML, gives [extend] or its path
/// twice in letters that differ only in case, or one that is not a table or a string, or the path is absolute, holds a
/// NUL, or leaves the repository (`..`).
fn extended_file(config: &str) -> Result<Option<String>, String> {
    let parsed = crate::workflow_file::parse_toml(config).map_err(|e| format!("is not TOML: {e}"))?;
    let path = match gitleaks_key(&parsed, "extend", true)? {
        Some(extend) => gitleaks_key(extend, "path", false)?,
        None => None,
    };
    let Some(path) = path.and_then(Value::as_str).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let name = normpath(path);
    let why = if path.starts_with('/') {
        "is an absolute path"
    } else if path.contains('\0') {
        "holds a NUL"
    } else if name == ".." || name.starts_with("../") {
        "leaves the repository"
    } else if name == "." {
        "is the top level, no file"
    } else {
        return Ok(Some(path.to_string()));
    };
    Err(format!("extends {path:?}, which {why}"))
}

/// table's entry for key, a lower-case key of a gitleaks config, in whatever case table spells it, as gitleaks reads
/// it; None where table has none. Errors, saying why as extended_file's do: table spells key more than one way, or its
/// entry is not a table (a_table) or a string (not a_table).
fn gitleaks_key<'a>(table: &'a Value, key: &str, a_table: bool) -> Result<Option<&'a Value>, String> {
    let found: Vec<&Value> = match table.as_object() {
        Some(map) => map.iter().filter(|(k, _)| k.to_lowercase() == key).map(|(_, v)| v).collect(),
        None => vec![],
    };
    if found.len() > 1 {
        return Err(format!("gives {key} {} times, in letters that differ only in case", found.len()));
    }
    let Some(value) = found.first() else {
        return Ok(None);
    };
    let fits = if a_table { value.as_object().is_some() } else { value.as_str().is_some() };
    if !fits {
        return Err(format!("gives a {key} that is not a {}", if a_table { "table" } else { "string" }));
    }
    Ok(Some(value))
}

/// path in its normal form, as posixpath.normpath gives it: "." and empty components dropped, each ".." taking the one
/// before it away where there is one to take, and "." for nothing; one leading "/" kept, or two, as POSIX allows.
fn normpath(path: &str) -> String {
    if path.is_empty() {
        return ".".to_string();
    }
    let slashes = path.len() - path.trim_start_matches('/').len();
    let lead = match slashes {
        0 => "",
        2 => "//",
        _ => "/",
    };
    let mut parts: Vec<&str> = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if lead.is_empty() && (parts.is_empty() || parts.last() == Some(&"..")) => parts.push(part),
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let joined = format!("{lead}{}", parts.join("/"));
    if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

/// Whether needle occurs in haystack.
fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// bytes split at each occurrence of separator, empty parts kept: empty bytes are one empty part.
fn split_bytes<'a>(bytes: &'a [u8], separator: &[u8]) -> Vec<&'a [u8]> {
    let mut parts = vec![];
    let mut start = 0;
    let mut i = 0;
    while i + separator.len() <= bytes.len() {
        if &bytes[i..i + separator.len()] == separator {
            parts.push(&bytes[start..i]);
            i += separator.len();
            start = i;
        } else {
            i += 1;
        }
    }
    parts.push(&bytes[start..]);
    parts
}

#[cfg(test)]
mod tests;
