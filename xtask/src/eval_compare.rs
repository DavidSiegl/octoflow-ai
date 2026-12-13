//! `cargo xtask eval-compare [--results DIR]`: tell whether a configuration's newest eval did worse than its previous
//! one. DIR, evals/results/ by default, holds the result files `cargo xtask eval` writes, `<date>-<config>.jsonl`
//! ([`crate::eval`]); for each config, the newest file is compared with the newest one before it, both of
//! [`RECORD_VERSION`], and a Markdown report goes to standard output: per config, pass counts, mean rounds and mean
//! tokens per task, older → newer, the harness versions the lines record, and each [`Rule`] that tripped.
//! docs/design.md, Evals, says what the rules are for.
//!
//! Exit status: 0 when no config regressed, a config with no earlier file included; 1 when one did; 2 for a usage
//! error, a directory or result file that cannot be read, or a report that cannot be written.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::eval::{count, mean, tenths, RECORD_VERSION, RESULTS_SUBDIR};
use crate::Error;

const USAGE: &str = "usage: cargo xtask eval-compare [--results DIR]";
/// The engine's exit status for an error of its own, `EXIT_ERROR`, copied since the xtask does not build the engine,
/// and held to it by a test.
pub const ENGINE_ERROR_EXIT: i64 = 1;
/// What a table cell or a harness version shows for a side that has none.
const ABSENT: &str = "—";

/// A way the newer file of a config can have done worse than the older one; each counts as a regression alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rule {
    /// The newer file passes at least 2 fewer trials than the older one, whatever their trial counts.
    FewerPasses,
    /// A task in both files that passed every trial in the older one passes none in the newer one.
    TaskLost,
    /// The mean rounds over the newer file's trials that have rounds is 0.5 or more above the older file's.
    MoreRounds,
    /// A trial of the newer file has `engine_exit` ENGINE_ERROR_EXIT, whatever the older file holds.
    EvalBroken,
}

impl fmt::Display for Rule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Rule::FewerPasses => "fewer passes",
            Rule::TaskLost => "task lost",
            Rule::MoreRounds => "more rounds",
            Rule::EvalBroken => "eval broken",
        })
    }
}

/// What [`compare`] found in a results directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// The Markdown report, ending in a line end.
    pub report: String,
    /// Each config that had an earlier file to compare with, to the rules its newer file tripped, in Rule's order;
    /// empty when none did. A config with fewer than two version-2 files is not here.
    pub tripped: BTreeMap<String, Vec<Rule>>,
}

impl Comparison {
    /// Whether some config tripped a rule.
    pub fn regressed(&self) -> bool {
        self.tripped.values().any(|rules| !rules.is_empty())
    }
}

/// The command line `cargo xtask eval-compare [--results DIR]`, as the module's comment says; DIR is taken relative
/// to the current directory, and the default is this checkout's evals/results/.
pub fn main(argv: &[String]) -> i32 {
    let dir = match argv {
        [] => crate::checkout().join(RESULTS_SUBDIR),
        [flag, dir] if flag == "--results" => PathBuf::from(dir),
        [flag] if flag == "-h" || flag == "--help" => {
            let help =
                writeln!(io::stdout(), "{USAGE}\n\nCompare each config's newest eval results with its previous.");
            return if help.is_err() { 2 } else { 0 };
        }
        _ => {
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let comparison = match compare(&dir) {
        Ok(comparison) => comparison,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    if let Err(e) = io::stdout().write_all(comparison.report.as_bytes()) {
        eprintln!("error: could not write the report: {e}");
        return 2;
    }
    i32::from(comparison.regressed())
}

/// Compare, for each config with result files in dir, its newest file of RECORD_VERSION with the newest of that
/// version before it. Files whose name is not `YYYY-MM-DD-<config>.jsonl` are ignored; a file holding any line of
/// another version is skipped, whatever that version's keys, and the report names it when it is newer than the older
/// file compared. Errors: dir cannot be listed, or a result file cannot be read, has a line that is not JSON or has
/// no number `version`, or has a line of RECORD_VERSION without a string `task`, a boolean `passed` or an integer
/// `engine_exit`; the message names the file.
pub fn compare(dir: &Path) -> Result<Comparison, Error> {
    let listed = |e: io::Error| Error(format!("could not read the directory {}: {e}", dir.display()));
    let mut by_config: BTreeMap<String, Vec<ResultFile>> = BTreeMap::new();
    for entry in fs::read_dir(dir).map_err(listed)? {
        let path = entry.map_err(listed)?.path();
        if let Some(file) = ResultFile::read(&path)? {
            by_config.entry(file.config.clone()).or_default().push(file);
        }
    }
    let mut sections = vec![];
    let mut tripped: BTreeMap<String, Vec<Rule>> = BTreeMap::new();
    for (config, mut files) in by_config {
        files.sort_by(|a, b| a.date.cmp(&b.date));
        let (current, skipped): (Vec<&ResultFile>, Vec<&ResultFile>) = files.iter().partition(|f| f.current);
        let section = match current[..] {
            [.., older, newer] => {
                let findings = findings(older, newer);
                tripped.insert(config.clone(), findings.iter().map(|(rule, _)| *rule).collect());
                let skipped: Vec<&ResultFile> = skipped.into_iter().filter(|f| f.date > older.date).collect();
                compared_section(older, newer, &skipped, &findings)
            }
            [only] => {
                let note = format!("`{}` only: no earlier version-{RECORD_VERSION} file to compare with.", only.name);
                single_section(&note, &skipped)
            }
            [] => single_section(&format!("No version-{RECORD_VERSION} file."), &skipped),
        };
        sections.push(format!("## {config}\n\n{section}"));
    }
    let regressed: Vec<&str> = tripped.iter().filter(|(_, rules)| !rules.is_empty()).map(|(c, _)| c.as_str()).collect();
    let summary = match (&sections[..], &regressed[..]) {
        ([], _) => format!("No result files in {}.", dir.display()),
        (_, []) => "No regression.".to_string(),
        (_, configs) => format!("Regression in: {}.", configs.join(", ")),
    };
    let report =
        std::iter::once(format!("# Eval comparison\n\n{summary}\n")).chain(sections).collect::<Vec<_>>().join("\n");
    Ok(Comparison { report, tripped })
}

/// One result file, `<date>-<config>.jsonl`, as compare reads it.
struct ResultFile {
    /// The file's name, without its directory.
    name: String,
    /// YYYY-MM-DD, from the name.
    date: String,
    /// The config the eval ran with, from the name: config_name's, or its --config.
    config: String,
    /// Whether every line has `version` RECORD_VERSION.
    current: bool,
    /// One per trial, in the file's order; empty when not current, whose lines are not read past their version.
    lines: Vec<Line>,
}

/// What compare reads of a result line (Eval::record), and nothing of the keys it does not need.
struct Line {
    /// The name of the task under evals/tasks/ the trial ran.
    task: String,
    /// Whether the hidden test accepted what the run left.
    passed: bool,
    /// The engine's exit status for the run; minus the signal's number when a signal ended it.
    engine_exit: i64,
    /// None for null or absent, as a run without metrics.json has.
    rounds: Option<u64>,
    /// The four counts summed; None for null, absent, or not four counts.
    tokens: Option<u64>,
    /// The harness kinds to their versions; empty on lines from before they were recorded.
    harnesses: BTreeMap<String, String>,
}

impl Line {
    /// The result line text, of `version` RECORD_VERSION; None for one of another version, which may name its keys
    /// otherwise, so nothing past its version is read. Errors: why text is not a result line, as a message.
    fn parse(text: &str) -> Result<Option<Line>, String> {
        let json: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        let Some(version) = json["version"].as_u64() else { return Err("it lacks a number version".to_string()) };
        if version != RECORD_VERSION {
            return Ok(None);
        }
        let (Some(task), Some(passed), Some(engine_exit)) =
            (json["task"].as_str(), json["passed"].as_bool(), json["engine_exit"].as_i64())
        else {
            return Err("it lacks a string task, a boolean passed or an integer engine_exit".to_string());
        };
        let tokens =
            ["input", "output", "cache_read", "cache_write"].iter().map(|key| json["tokens"][key].as_u64()).sum();
        let harnesses = json["harnesses"].as_object().into_iter().flatten();
        Ok(Some(Line {
            task: task.to_string(),
            passed,
            engine_exit,
            rounds: json["rounds"].as_u64(),
            tokens,
            harnesses: harnesses.filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        }))
    }
}

impl ResultFile {
    /// The result file at path; None when its name is not one. Errors: as compare's.
    fn read(path: &Path) -> Result<Option<ResultFile>, Error> {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return Ok(None) };
        let Some(stem) = name.strip_suffix(".jsonl") else { return Ok(None) };
        let (date, config) = stem.split_at_checked(10).unwrap_or((stem, ""));
        let dated =
            date.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
        let Some(config) = config.strip_prefix('-').filter(|c| dated && !c.is_empty()) else { return Ok(None) };
        let unreadable = |why: String| Error(format!("could not read the result file {}: {why}", path.display()));
        let text = fs::read_to_string(path).map_err(|e| unreadable(e.to_string()))?;
        let mut current = true;
        let mut lines = vec![];
        for (i, text) in text.lines().enumerate().filter(|(_, text)| !text.trim().is_empty()) {
            match Line::parse(text).map_err(|why| unreadable(format!("line {}: {why}", i + 1)))? {
                Some(line) => lines.push(line),
                None => current = false,
            }
        }
        if !current {
            lines.clear();
        }
        Ok(Some(ResultFile {
            name: name.to_string(),
            date: date.to_string(),
            config: config.to_string(),
            current,
            lines,
        }))
    }

    /// The tasks of the file's lines, in the order they first appear.
    fn tasks(&self) -> Vec<&str> {
        tasks_of(&self.lines)
    }

    fn of_task<'a>(&'a self, task: &'a str) -> impl Iterator<Item = &'a Line> + 'a {
        self.lines.iter().filter(move |line| line.task == task)
    }
}

/// The tasks of lines, each once, in the order they first appear.
fn tasks_of<'a>(lines: impl IntoIterator<Item = &'a Line>) -> Vec<&'a str> {
    let mut tasks: Vec<&str> = vec![];
    for line in lines {
        if !tasks.contains(&line.task.as_str()) {
            tasks.push(&line.task);
        }
    }
    tasks
}

/// The rules newer trips against older, in Rule's order, each with the sentence that says how.
fn findings(older: &ResultFile, newer: &ResultFile) -> Vec<(Rule, String)> {
    let mut found = vec![];
    let passes = |file: &ResultFile| file.lines.iter().filter(|line| line.passed).count();
    let (old_passes, new_passes) = (passes(older), passes(newer));
    if new_passes + 2 <= old_passes {
        found.push((
            Rule::FewerPasses,
            format!(
                "{new_passes} of {} trials passed, down from {old_passes} of {}.",
                newer.lines.len(),
                older.lines.len()
            ),
        ));
    }
    let lost: Vec<&str> = older
        .tasks()
        .into_iter()
        .filter(|task| older.of_task(task).all(|line| line.passed))
        .filter(|task| newer.of_task(task).next().is_some() && newer.of_task(task).all(|line| !line.passed))
        .collect();
    if !lost.is_empty() {
        found.push((Rule::TaskLost, format!("passed every trial before, none now: {}.", lost.join(", "))));
    }
    let rounds = |file: &ResultFile| {
        let known: Vec<u64> = file.lines.iter().filter_map(|line| line.rounds).collect();
        (known.iter().sum::<u64>(), known.len() as u64)
    };
    let ((old_sum, old_n), (new_sum, new_n)) = (rounds(older), rounds(newer));
    // new_sum/new_n - old_sum/old_n >= 1/2, in integers, so that a mean such as 4/3 is not rounded across the line.
    if old_n > 0 && new_n > 0 && 2 * new_sum * old_n >= 2 * old_sum * new_n + old_n * new_n {
        let (old_mean, new_mean) = (old_sum as f64 / old_n as f64, new_sum as f64 / new_n as f64);
        found.push((Rule::MoreRounds, format!("mean rounds {old_mean:.2} → {new_mean:.2}, up 0.5 or more.")));
    }
    let broken: Vec<&Line> = newer.lines.iter().filter(|line| line.engine_exit == ENGINE_ERROR_EXIT).collect();
    if !broken.is_empty() {
        let tasks = tasks_of(broken.iter().copied());
        found.push((
            Rule::EvalBroken,
            format!(
                "{} of {} trials ended with the engine's own error (engine_exit {ENGINE_ERROR_EXIT}): {}.",
                broken.len(),
                newer.lines.len(),
                tasks.join(", ")
            ),
        ));
    }
    found
}

/// A config's section for two files compared: their names, the harnesses where recorded, the table, the files
/// skipped and the rules tripped.
fn compared_section(
    older: &ResultFile,
    newer: &ResultFile,
    skipped: &[&ResultFile],
    findings: &[(Rule, String)],
) -> String {
    let mut parts = vec![format!("`{}` → `{}`", older.name, newer.name)];
    if let Some(harnesses) = harnesses_line(older, newer) {
        parts.push(harnesses);
    }
    parts.push(table(older, newer));
    parts.extend(skipped_line(skipped));
    parts.push(if findings.is_empty() {
        "No rule tripped.".to_string()
    } else {
        let bullets: Vec<String> = findings.iter().map(|(rule, how)| format!("- **{rule}**: {how}")).collect();
        format!("Rules tripped:\n\n{}", bullets.join("\n"))
    });
    parts.iter().map(|part| format!("{part}\n")).collect::<Vec<_>>().join("\n")
}

/// A config's section with nothing compared: note, and the files skipped.
fn single_section(note: &str, skipped: &[&ResultFile]) -> String {
    let parts: Vec<String> = std::iter::once(note.to_string()).chain(skipped_line(skipped)).collect();
    parts.iter().map(|part| format!("{part}\n")).collect::<Vec<_>>().join("\n")
}

fn skipped_line(skipped: &[&ResultFile]) -> Option<String> {
    let names: Vec<String> = skipped.iter().map(|file| format!("`{}`", file.name)).collect();
    (!names.is_empty()).then(|| format!("Skipped, not all version {RECORD_VERSION}: {}.", names.join(", ")))
}

/// "Harnesses: claude 1 → 2, codex — → 0.9.", each kind either file's lines record with its versions old → new
/// (several joined by " / " when a file's lines differ); None when neither file records any.
fn harnesses_line(older: &ResultFile, newer: &ResultFile) -> Option<String> {
    fn versions(file: &ResultFile) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut by_kind: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
        for (kind, version) in file.lines.iter().flat_map(|line| &line.harnesses) {
            by_kind.entry(kind).or_default().insert(version);
        }
        by_kind
    }
    let (old, new) = (versions(older), versions(newer));
    let kinds: BTreeSet<&str> = old.keys().chain(new.keys()).copied().collect();
    if kinds.is_empty() {
        return None;
    }
    let shown = |side: &BTreeMap<&str, BTreeSet<&str>>, kind: &str| {
        side.get(kind).map_or(ABSENT.to_string(), |set| set.iter().copied().collect::<Vec<_>>().join(" / "))
    };
    let each: Vec<String> =
        kinds.iter().map(|kind| format!("{kind} {} → {}", shown(&old, kind), shown(&new, kind))).collect();
    Some(format!("Harnesses: {}.", each.join(", ")))
}

/// A Markdown table, a row per task of either file (the newer's first, in the order they appear) and one for them
/// all when there are several: passed of runs, mean rounds and mean tokens, each older → newer, a mean as
/// [`crate::eval::table`] writes it.
fn table(older: &ResultFile, newer: &ResultFile) -> String {
    let mut tasks = newer.tasks();
    tasks.extend(older.tasks().into_iter().filter(|task| !newer.tasks().contains(task)));
    let cells = |lines: &[&Line]| {
        if lines.is_empty() {
            return [ABSENT, ABSENT, ABSENT].map(String::from);
        }
        let passed = lines.iter().filter(|line| line.passed).count();
        [
            format!("{passed}/{}", lines.len()),
            mean(lines.iter().map(|line| line.rounds.map(|n| n as f64)), tenths),
            mean(lines.iter().map(|line| line.tokens.map(|n| n as f64)), count),
        ]
    };
    let row = |name: &str, old: &[&Line], new: &[&Line]| {
        let (old, new) = (cells(old), cells(new));
        let pairs: Vec<String> = old.iter().zip(&new).map(|(o, n)| format!("{o} → {n}")).collect();
        format!("| {name} | {} |", pairs.join(" | "))
    };
    let mut rows = vec!["| task | passed | rounds | tokens |".to_string(), "|---|---|---|---|".to_string()];
    for task in &tasks {
        rows.push(row(task, &older.of_task(task).collect::<Vec<_>>(), &newer.of_task(task).collect::<Vec<_>>()));
    }
    if tasks.len() > 1 {
        rows.push(row("all", &older.lines.iter().collect::<Vec<_>>(), &newer.lines.iter().collect::<Vec<_>>()));
    }
    rows.join("\n")
}
