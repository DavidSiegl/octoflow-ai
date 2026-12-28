//! The secret scan before each push and each local quality round (Host::scan_secrets): gitleaks over what the push
//! would publish, or over the change alone, with the rules taken from the run's base, and the `gitleaks:allow` comments
//! the change adds; and the same rules over a text the run is about to post on GitHub (Host::scan_text).

use std::fmt;

use super::process::Parents;
use super::published::{not_reached_by, Published};
use super::{checked, checked_script, git_argv, git_test, git_with_stdin, Completed, Host, DEFAULT_TIMEOUT};
use crate::constants::{GITLEAKS_ALLOW, GITLEAKS_EXTEND_DEPTH, GITLEAKS_INSTALL, GITLEAKS_TIMEOUT};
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

/// Why a run that pushes needs gitleaks, for Host::check_gitleaks: a clause that opens its error.
pub const PUSH_SCANS: &str = "this run pushes, and every push is scanned for secrets first";
/// PUSH_SCANS for a run that is gated and does not push.
pub const GATE_SCANS: &str = "the quality gate scans each snapshot for secrets before it judges it";

/// Which of the commits reachable from the one scanned a secret scan reads (Host::scan_secrets).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scanned<'p> {
    /// Those origin does not have, by what it said (Host::published): what a push of the commit would publish. What
    /// only a branch since deleted or rewritten there had is among them.
    Unpublished(&'p Published),
    /// Those the run's base does not reach: the change alone, for a snapshot judged where it is, which publishes
    /// nothing, so the commits below the base, the human's, are none of its concern.
    SinceBase,
}

/// Host::scan_secrets, which says what it does.
pub(super) fn scan_secrets<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    base: &str,
    scanned: Scanned<'_>,
    report_path: &str,
) -> Result<Vec<Leak>, OrchestratorError> {
    let pushed = |e: OrchestratorError| OrchestratorError(format!("nothing was pushed: {e}"));
    let BaseRules { directory: rules, config, ignore } = write_base_rules(host, cwd, base, report_path, pushed)?;
    let on = host.ssh_target().map(|t| format!(" on {t}")).unwrap_or_default();
    let failed = match scanned {
        Scanned::Unpublished(_) => {
            format!("gitleaks could not scan what the push would publish{on}, so nothing was pushed")
        }
        Scanned::SinceBase => format!("gitleaks could not scan the change{on}, so nothing judged it"),
    };
    let excluded = match scanned {
        Scanned::Unpublished(published) => not_reached_by(&published.tips),
        Scanned::SinceBase => not_reached_by([&base.to_string()]),
    };
    let range = fixed_range(host, cwd, commit, &excluded)?;
    if let Some(merge) = range.octopus {
        let short: String = merge.chars().take(12).collect();
        return Err(OrchestratorError(format!(
            "{failed}: merge {short} has three or more parents, and git shows no diff of what such a merge adds; \
             merge its branches one at a time"
        )));
    }
    let log_opts = format!("--diff-merges=remerge {}", range.revisions);
    let repo = format!("{}/gitleaks-commits", report_dir(report_path));
    let objects = borrow_commits(host, cwd, &repo, &log_opts, report_path)?;
    let log_flag = format!("--log-opts={log_opts}");
    let mut argv = vec!["sh", "-c", IN_BORROWING_REPO, "_", &repo, &objects, &rules];
    argv.extend(["gitleaks", "git", &log_flag, "--redact", "--no-banner", "--no-color", "--exit-code", "1"]);
    argv.extend(["--report-format", "json", "--report-path", report_path, "--config", &config]);
    argv.extend(["--gitleaks-ignore-path", &ignore, &repo]);
    let proc = host.run(&argv, None, GITLEAKS_TIMEOUT);
    let patch = scanned_patch(host, &repo, &objects, &log_opts);
    host.check(&["rm", "-rf", "--", &repo], None, DEFAULT_TIMEOUT)?;
    let proc = proc?;
    let mut leaks = reported(host, &proc, report_path, &failed)?;
    let patch = patch?;
    if bytes_read(&proc.stderr) != Some(vec![crate::patch::added_bytes(&patch)]) {
        return Err(OrchestratorError(format!("{failed}: {NOT_ALL_READ}")));
    }
    leaks.extend(allow_comments(&patch)?);
    Ok(leaks)
}

/// Lines of sh after which git, and what starts git, reads no configuration but $repo/config, no attributes but the
/// repository's own, and no variable of the user's but where its own programs are: so nothing set for the project's
/// repository, by the user or in the clone, changes what git shows or has it print a warning. It speaks English, by
/// which gitleaks tells a harmless warning of git's from an error.
macro_rules! own_git {
    () => {
        r#"unset $(env | LC_ALL=C sed -n '/^GIT_EXEC_PATH=/d; s/^\(GIT_[A-Za-z0-9_]*\)=.*/\1/p')
export GIT_CONFIG_NOSYSTEM=1 GIT_ATTR_NOSYSTEM=1 GIT_CONFIG_GLOBAL="$repo/config" LC_ALL=C
"#
    };
}

/// Makes the bare repository REPO, deleting what was there, for a scan of a clone's commits: `sh -c
/// MAKE_BORROWING_REPO _ REPO SHALLOW FORMAT`, FORMAT being the clone's object format and SHALLOW the file that lists
/// where its history was cut off, copied if there is one. REPO has no objects and no refs: IN_BORROWING_REPO lends it
/// the clone's. So nothing the clone says of its commits, in refs, grafts or a commit-graph, reaches the scan.
/// safe.directory is for a file system that gives REPO another owner.
const MAKE_BORROWING_REPO: &str = concat!(
    "repo=$1 shallow=$2 format=$3\n",
    own_git!(),
    r#"rm -rf -- "$repo" && mkdir -p -- "$repo" &&
    git init -q --bare --template= --object-format="$format" -- "$repo" &&
    printf '%s\n' '[safe]' 'directory = *' '[core]' 'attributesFile = /dev/null' 'commitGraph = false' \
        >> "$repo/config" &&
    { [ ! -e "$shallow" ] || cp -- "$shallow" "$repo/shallow"; }"#
);

/// Runs COMMAND in the directory DIR, its git reading MAKE_BORROWING_REPO's REPO with the objects in OBJECTS, a
/// clone's: `sh -c IN_BORROWING_REPO _ REPO OBJECTS DIR COMMAND...`.
const IN_BORROWING_REPO: &str = concat!(
    "repo=$1 objects=$2 dir=$3; shift 3\n",
    own_git!(),
    r#"export GIT_OBJECT_DIRECTORY="$objects"; cd -- "$dir" && exec "$@""#
);

/// The settings by any of which git takes a clone for a partial one, as `git config --get-regexp` matches their names.
const PARTIAL_CLONE: &str = r"^(remote\..*\.(promisor|partialclonefilter)|extensions\.partialclone)$";

/// Has git fetch what a partial clone lacks of what `git log -p LOG_ARG...`, a scan's, reads: `sh -c FETCH_MISSING _
/// REPO OBJECTS CLONE CONFIG LOG_ARG...`, with REPO as MAKE_BORROWING_REPO made it, which must be made again before the
/// scan, OBJECTS the clone's objects, CLONE its git directory (a linked worktree's own) and CONFIG its configuration
/// file.
///
/// The same `git log` reads there, so git merges a merge's parents again as the scan does, and fetches each object it
/// lacks as a fetch in the clone would, by the user's and the clone's configuration, whose `includeIf "gitdir:"` go by
/// CLONE. But REPO is its common directory and an empty working tree: it finds no attributes, grafts or refs of the
/// clone's. What else of the configuration changes which objects it reads, or has it start a program or fail, is set
/// here to what the scan goes by, on the command line, which wins over any file. It is to run after Parents::AsMade's
/// in_sh, which also keeps a gc from starting: one would find no refs in REPO and delete the clone's commits.
///
/// git fetches both sides of each file it is to count the changed lines of (--shortstat). Not `git diff-tree
/// --output=/dev/null`: git 2.36.0, the oldest `doctor` takes, crashes in that at the second commit.
const FETCH_MISSING: &str = r#"repo=$1 objects=$2 clone=$3 config=$4; shift 4
# Of the user's variables, those by which git would find other commits, objects, attributes or settings than the scan's,
# or fetch nothing. The rest may say how to reach origin.
unset GIT_SHALLOW_FILE GIT_ALTERNATE_OBJECT_DIRECTORIES GIT_ATTR_SOURCE GIT_CONFIG GIT_COMMON_DIR \
    GIT_NO_LAZY_FETCH
cd -- "$repo" && git config --file config include.path "$config" || exit
# git takes these from REPO's own file alone, not from one it includes.
for name in extensions.partialClone extensions.worktreeConfig; do
    value=$(git --git-dir="$clone" config "$name") || continue
    git config --file config "$name" "$value" || exit
done
export GIT_DIR="$clone" GIT_COMMON_DIR="$repo" GIT_WORK_TREE="$repo" GIT_OBJECT_DIRECTORY="$objects" GIT_ATTR_NOSYSTEM=1
git -c attr.tree= -c core.attributesFile=/dev/null -c merge.default= -c merge.renames=true -c merge.renameLimit=-1 \
    -c merge.directoryRenames=conflict -c merge.renormalize=false -c log.date=default -c format.pretty=medium \
    log --shortstat --format= --root --no-relative --no-ext-diff --no-textconv --no-show-signature -O/dev/null \
    "$@" > /dev/null"#;

/// Make repo (MAKE_BORROWING_REPO) for a scan of the commits of cwd's repository that log_opts selects, and delete the
/// report an earlier scan left at report_path, which would be read as this one's; the directory of that repository's
/// objects, for IN_BORROWING_REPO. In a partial clone, whose git fetches an object it lacks when it needs one, what the
/// scan reads is fetched first: repo's git cannot, as it knows neither origin nor the user's credentials.
fn borrow_commits<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    repo: &str,
    log_opts: &str,
    report_path: &str,
) -> Result<String, OrchestratorError> {
    host.check(&["rm", "-f", "--", report_path], None, DEFAULT_TIMEOUT)?;
    let paths = ["objects", "shallow", "config"].map(|name| ["--git-path", name]).concat();
    let asked = [&["rev-parse", "--path-format=absolute"], &paths[..], &["--git-dir", "--show-object-format"]].concat();
    let said = host.git(cwd, &asked)?;
    let [objects, shallow, config, clone, format] = said.lines().collect::<Vec<_>>()[..] else {
        return Err(OrchestratorError(format!("git rev-parse in {cwd} printed {said:?}, not four paths and a format")));
    };
    let make = || host.check(&["sh", "-c", MAKE_BORROWING_REPO, "_", repo, shallow, format], None, DEFAULT_TIMEOUT);
    make()?;
    if git_test(host, cwd, &["config", "--get-regexp", PARTIAL_CLONE])? {
        let script = Parents::AsMade.in_sh() + FETCH_MISSING;
        let mut argv = vec!["sh", "-c", &script, "_", repo, objects, clone, config];
        argv.extend(log_opts.split(' '));
        let log = [&["log", "--shortstat"], &log_opts.split(' ').collect::<Vec<_>>()[..]].concat();
        checked_script(host, cwd, &argv, &git_argv(cwd, &log), host.run(&argv, None, GITLEAKS_TIMEOUT)?)?;
        make()?;
    }
    Ok(objects.to_string())
}

/// The commits a scan reads, as fixed_range finds them.
struct FixedRange {
    /// The arguments that select them for `git log`, separated by spaces: ids alone.
    revisions: String,
    /// The id of one of them with three or more parents.
    octopus: Option<String>,
}

/// The commits of cwd's repository reachable from commit, not from excluded, revisions as not_reached_by writes them,
/// as they are now: a ref that moves later, as when another run pushes or the user fetches, does not change what
/// revisions selects.
fn fixed_range<H: Host + ?Sized>(
    host: &H,
    cwd: &str,
    commit: &str,
    excluded: &str,
) -> Result<FixedRange, OrchestratorError> {
    let args = ["rev-list", "--topo-order", "--boundary", "--parents", commit, "--stdin"];
    let listed = git_with_stdin(host, cwd, &args, excluded, GITLEAKS_TIMEOUT)?;
    // A line is a commit's id and its parents'. The commits come first, commit itself before the rest; then, each after
    // a "-", their parents outside the range, which reach all that excluded takes out of it.
    let (outside, inside): (Vec<&str>, Vec<&str>) = listed.lines().partition(|line| line.starts_with('-'));
    let id = |line: &str| line.trim_start_matches('-').split(' ').next().unwrap_or_default().to_string();
    let octopus = inside.iter().find(|line| line.split(' ').count() > 3).map(|line| id(line));
    let revisions = match inside.first() {
        None => {
            let tip = host.git(cwd, &["rev-parse", "--verify", &format!("{commit}^{{commit}}")])?;
            format!("{0} ^{0}", tip.trim())
        }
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
/// git reads as own_git says, its configuration REPO/config. safe.directory is for a file system that
/// gives REPO another owner; the attribute has git show a text with a NUL as text too.
const SCAN_COMMITTED: &str = concat!(
    "repo=$1 name=$2 report=$3 rules=$4; shift 4\n",
    own_git!(),
    r#"rm -rf -- "$repo" "$report" && mkdir -p -- "$repo/.git/info" &&
    printf '%s\n' '[safe]' 'directory = *' '[core]' 'attributesFile = /dev/null' \
        '[user]' 'name = octoflow' 'email = octoflow' > "$repo/config" &&
    printf '%s\n' '[[rules]]' 'id = "whole"' "regex = '(?s)^.*$'" > "$repo/proof.toml" &&
    echo '* diff' > "$repo/.git/info/attributes" && git init -q --template= -- "$repo" &&
    blob=$(git -C "$repo" hash-object -w --stdin) &&
    git -C "$repo" update-index --add --cacheinfo "100644,$blob,$name" &&
    git -C "$repo" commit -q -m "$name" && cd -- "$rules" &&
    gitleaks git --ignore-gitleaks-allow --no-banner --no-color --exit-code 0 --report-format json \
        --report-path "$repo/proof.json" --config "$repo/proof.toml" --gitleaks-ignore-path "$repo" "$repo" &&
    "$@""#
);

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
/// of its own that starts with a NUL. git reads repo and objects as gitleaks' does (IN_BORROWING_REPO), so both get the
/// same patches.
fn scanned_patch<H: Host + ?Sized>(
    host: &H,
    repo: &str,
    objects: &str,
    log_opts: &str,
) -> Result<Vec<u8>, OrchestratorError> {
    let mut git = vec!["git", "-C", repo, "-c", "core.quotePath=false", "log", "-p", "-U0", "--format=%x00%H"];
    git.extend(log_opts.split(' '));
    let argv = [&["sh", "-c", IN_BORROWING_REPO, "_", repo, objects, repo], &git[..]].concat();
    checked(host, &git, host.run_verbatim(&argv, None, GITLEAKS_TIMEOUT)?)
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
pub(in crate::host) mod tests;
