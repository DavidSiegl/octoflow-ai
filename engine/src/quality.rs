//! What the engine reads of the gate's report, and the quality files only the engine writes (a build that failed, a
//! snapshot that holds secrets).
//!
//! A quality round reads the gate's word and what failed it from quality.json (read_report), whose format is the
//! gate's: the schema/quality-v1.json or quality-v2.json of the octoflow-gate release ci/gate.pin names, as
//! docs/quality-gate.md's "The report as a contract" says. Since schema_version 2 the gate also writes one for a change
//! it could not judge (read_unjudged). From a quality file it reads them only where there is no quality.json (parse_gate,
//! gate_failures): the files the engine writes itself, a build that archived none, and a quality file written before
//! its round was recorded (Workflow::quality). That reading is the engine's copy of the quality file's format, the
//! gate's QualityReport.markdown and its sections; engine/tests/oracle/quality.json, the expected reading of recorded
//! gate files, holds it to that format.

use std::fmt;

use indexmap::IndexMap;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::OrchestratorError;
use crate::handoff::first_line_word;

/// The words of the gate line, the file's first non-blank one. Only the engine writes BUILD_FAILED, for a gate that
/// could not judge (could_not_judge_report), as a release before 0.72.0 also wrote it for a Jenkins build that ended
/// before its Gate stage.
pub const QUALITY_OK: &str = "OK";
pub const QUALITY_ERROR: &str = "ERROR";
pub const QUALITY_BUILD_FAILED: &str = "BUILD_FAILED";
/// Only the engine writes LEAK too: gitleaks found a secret in the quality round's snapshot, so the gate did not judge
/// it (leak_report).
pub const QUALITY_LEAK: &str = "LEAK";
/// The quality.json schema_versions read_report and read_unjudged read: the gate's schema/quality-v1.json and
/// quality-v2.json. A judged report of 2 is one of 1 but for the number; 2 adds the unjudged report (read_unjudged).
pub const QUALITY_SCHEMA_VERSIONS: [u64; 2] = [1, 2];
/// The gate of a quality.json, from schema_version 2 on, for a change the gate could not judge (read_unjudged). No
/// quality file the engine reads carries it: for such a change the engine writes its own (could_not_judge_report).
pub const QUALITY_UNJUDGED: &str = "UNJUDGED";
/// The headings of the sections gate_failures reads, besides its numbered findings.
pub const QUALITY_FAILED_CONDITIONS: &str = "## Failed conditions";
pub const QUALITY_FAILING_TESTS: &str = "## Failing tests";
/// leak_report's section, numbering each Leak as its Display gives it.
pub const QUALITY_SECRETS_FOUND: &str = "## Secrets found";
/// Leads the findings to weigh, in a section of the gate's or the orchestrator's checks'.
pub const QUALITY_TO_WEIGH_NOTE: &str =
    "These do not fail the gate. Fix each, or say in your report why it should stand.";
/// The most findings a quality file lists, numbered as one list, and the most failing tests; the rest are counted.
pub const QUALITY_FINDINGS_LIMIT: usize = 50;

/// The characters that end a line in some reader of the quality file: a Markdown renderer's line ends, and the
/// vertical tab, form feed, file, group and record separators, NEL, U+2028 and U+2029, at which other readers break
/// lines too; the gate's `text::LINE_BREAKS`.
const LINE_BREAKS: [char; 10] = ['\n', '\r', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}', '\u{2029}'];

/// text as a quality file writes it within one of its lines, such as one item of a list: each of LINE_BREAKS written
/// as an escape, `\x` and two hex digits up to U+00FF, `\u` and four beyond, as the gate's `text::one_line`
/// writes it, so a list item the engine adds reads back as the one line the gate's would; anything else as it is.
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if !LINE_BREAKS.contains(&c) {
            out.push(c);
        } else if (c as u32) <= 0xff {
            out.push_str(&format!("\\x{:02x}", c as u32));
        } else {
            out.push_str(&format!("\\u{:04x}", c as u32));
        }
    }
    out
}

/// The gate on the quality file's first non-blank line, one of the QUALITY_ words, tolerating Markdown emphasis
/// around it; None for a file without one.
pub fn parse_gate(quality: &str) -> Option<&'static str> {
    first_line_word(quality, "GATE", &[QUALITY_OK, QUALITY_ERROR, QUALITY_BUILD_FAILED, QUALITY_LEAK])
}

/// The quality file with line as a paragraph of its own right after its gate line, the first non-blank one; after
/// its last line when it has none.
pub fn under_gate_line(quality: &str, line: &str) -> String {
    let mut lines: Vec<&str> = quality.split('\n').collect();
    let at = lines.iter().position(|x| !x.trim().is_empty()).unwrap_or(lines.len() - 1);
    lines.splice(at + 1..at + 1, ["", line]);
    lines.join("\n")
}

/// A secret gitleaks found in a commit a push would publish or in a text the run would post, or a `gitleaks:allow`
/// comment the push would add. It holds where the secret is, never the secret: nothing built from a Leak can carry it
/// into a log, a prompt, a pull request or state.json.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Leak {
    /// gitleaks' RuleID, or "gitleaks-allow" for the comment.
    pub rule: String,
    /// The path in that commit; empty for a text scanned on its own (Host::scan_text).
    pub file: String,
    /// Its line there, or in the text, from 1.
    pub line: u64,
    /// The full sha of the commit that adds it; empty for a text scanned on its own.
    pub commit: String,
    /// gitleaks' Fingerprint, which a .gitleaksignore at the base can list: commit:file:rule:line, or :rule:line for a
    /// text scanned on its own, which then matches that rule on that line of every text scanned.
    pub fingerprint: String,
}

impl fmt::Display for Leak {
    /// Where it is, its rule, the commit's first 12 characters and its fingerprint.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let commit: String = self.commit.chars().take(12).collect();
        write!(f, "`{}:{}` {} in {commit} (fingerprint `{}`)", self.file, self.line, self.rule, self.fingerprint)
    }
}

/// The quality file of a round whose snapshot holds secrets: QUALITY_LEAK, intro, and the leaks numbered, each where
/// it is, its rule and its fingerprint, never the secret.
pub fn leak_report(leaks: &[Leak], intro: &str) -> String {
    let mut lines = vec![format!("GATE: {QUALITY_LEAK}"), String::new(), intro.to_string(), String::new()];
    lines.push(QUALITY_SECRETS_FOUND.to_string());
    lines.push(String::new());
    lines.extend(leaks.iter().enumerate().map(|(k, leak)| one_line(&format!("{}. {leak}", k + 1))));
    lines.join("\n") + "\n"
}

/// The quality file of a local gate that could not judge the change (crate::local_gate::LocalVerdict::CouldNotJudge):
/// GATE: BUILD_FAILED, then intro, then said, the gate's word on why, unless it is empty.
pub fn could_not_judge_report(intro: &str, said: &str) -> String {
    let mut out: Vec<String> = [&format!("GATE: {QUALITY_BUILD_FAILED}"), "", intro].map(|s| s.to_string()).to_vec();
    if !said.is_empty() {
        out.extend(["", "## What the gate said", "", "````", said, "````"].map(String::from));
    }
    out.join("\n") + "\n"
}

/// What a quality file says failed the gate, in a form two quality rounds can be compared by.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateFailures {
    /// The failed conditions, as the file words them.
    pub conditions: Vec<String>,
    /// By check, the first word of a finding's rule, or "tests" for a failing test: finding_fingerprint of each
    /// finding that fails the gate, and of each failing test, in the file's order. Findings to weigh are left out. A
    /// secret, under "gitleaks", is finding_fingerprint(path, "gitleaks <rule>", "") with "-<k>" added for the k-th
    /// secret of that rule in that file, its line and commit left out, so that two rounds compare by how many each
    /// has.
    pub fingerprints: IndexMap<String, Vec<String>>,
}

impl GateFailures {
    /// Whether these failures are the earlier ones again: something failed, nothing that failed before was fixed,
    /// and nothing new failed. A finding counts as the same wherever it moved (finding_fingerprint), a condition only
    /// when its words are.
    pub fn repeats(&self, earlier: &GateFailures) -> bool {
        let now = self.all();
        !now.is_empty() && now == earlier.all()
    }

    /// Count fingerprint as a failure of check, after the ones it has.
    pub fn add(&mut self, check: &str, fingerprint: String) {
        self.fingerprints.entry(check.to_string()).or_default().push(fingerprint);
    }

    fn all(&self) -> std::collections::BTreeSet<&str> {
        let findings = self.fingerprints.values().flatten();
        self.conditions.iter().chain(findings).map(String::as_str).collect()
    }
}

/// A short hash that names a finding however its line moves: the first 16 hex digits of the SHA-256 of its path
/// (empty for a finding about the whole change), its rule and its message without ASCII digits, since a line number
/// in it moves too, joined by NULs.
pub fn finding_fingerprint(path: Option<&str>, rule: &str, message: &str) -> String {
    let message: String = message.chars().filter(|c| !c.is_ascii_digit()).collect();
    let key = [path.unwrap_or(""), rule, &message].join("\0");
    let digest = Sha256::digest(key.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// What the quality file, as the gate, RunFindings::added_to_file and leak_report write it, says failed the gate: its failed
/// conditions, the numbered findings before a QUALITY_TO_WEIGH_NOTE in each section, its failing tests, and its
/// secrets under the check "gitleaks", each as the k-th secret of its rule in its file, wherever its line moved and
/// whichever snapshot held it, so that a round which removes one of a file's two keys of a kind is not the same
/// again.
pub fn gate_failures(quality: &str) -> GateFailures {
    let mut failures = GateFailures::default();
    let mut secrets: IndexMap<String, usize> = IndexMap::new();
    let (mut section, mut weighing) = ("", false);
    for line in quality.split('\n') {
        if line.starts_with("## ") {
            (section, weighing) = (line, false);
        } else if line == QUALITY_TO_WEIGH_NOTE {
            weighing = true;
        } else if section == QUALITY_FAILED_CONDITIONS && line.starts_with("- ") {
            failures.conditions.push(line[2..].to_string());
        } else if let (true, Some(name)) = (section == QUALITY_FAILING_TESTS, failing_test(line)) {
            failures.add("tests", test_fingerprint(name));
        } else if let (true, Some((path, rule))) = (section == QUALITY_SECRETS_FOUND, secret_found(line)) {
            let rule = format!("gitleaks {rule}");
            let key = format!("{path}\0{rule}");
            let count = secrets.get(&key).copied().unwrap_or(0) + 1;
            secrets.insert(key, count);
            failures.add("gitleaks", format!("{}-{count}", finding_fingerprint(Some(path), &rule, "")));
        } else if let (false, Some(finding)) = (weighing, numbered_finding(line)) {
            let check = finding.rule.split(' ').next().unwrap_or_default();
            failures.add(check, finding_fingerprint(finding.path, finding.rule, finding.message));
        }
    }
    failures
}

/// The fingerprint GateFailures counts a failing test by: finding_fingerprint of its name, as the quality file writes
/// it within its line (one_line), under the check "tests".
fn test_fingerprint(name: &str) -> String {
    finding_fingerprint(Some(name), "tests", "")
}

/// What a report of the gate says of a change: its gate, QUALITY_OK or QUALITY_ERROR, or one of the words only the
/// engine writes, and what failed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Judgement {
    /// The gate word, as a quality file's GATE line holds it.
    pub gate: &'static str,
    /// What failed the gate.
    pub failures: GateFailures,
}

/// The judgement of quality.json, a judged report as the gate's schema/quality-v1.json and quality-v2.json describe it:
/// its gate, its failed conditions,
/// the fingerprint quality.json gives each finding that fails the gate, under its check, and each failing test, as
/// gate_failures reads them from the quality file. Unlike the quality file, quality.json lists every finding and
/// test, so a report over QUALITY_FINDINGS_LIMIT yields more fingerprints than its quality file. Fields the engine
/// does not read are not checked.
///
/// Errors: as of_known_schema's; a field it reads is missing or of another type, or its gate is not OK or ERROR.
pub fn read_report(json: &str) -> Result<Judgement, OrchestratorError> {
    let report: Report = of_known_schema(json)?;
    let gate = match report.gate.as_str() {
        QUALITY_OK => QUALITY_OK,
        QUALITY_ERROR => QUALITY_ERROR,
        other => return Err(OrchestratorError(format!("quality.json's gate is {other}, neither OK nor ERROR"))),
    };
    let mut failures = GateFailures { conditions: report.failed_conditions, ..GateFailures::default() };
    for finding in report.findings.into_iter().filter(|f| f.fails) {
        failures.add(&finding.check, finding.fingerprint);
    }
    for test in report.failing_tests.unwrap_or_default() {
        failures.add("tests", test_fingerprint(&one_line(&test.name)));
    }
    Ok(Judgement { gate, failures })
}

/// Why the gate could not judge the change, as quality.json, an unjudged report of the gate's
/// schema/quality-v2.json, gives it: its reason, the message the gate also prints after `error: ` on standard error.
/// Fields the engine does not read are not checked.
///
/// Errors: as of_known_schema's; its gate is not QUALITY_UNJUDGED, which the error names; it has no reason that is a
/// string, or one that is blank, which would leave the Builder nothing to mend.
pub fn read_unjudged(json: &str) -> Result<String, OrchestratorError> {
    let report: UnjudgedReport = of_known_schema(json)?;
    if report.gate != QUALITY_UNJUDGED {
        return Err(OrchestratorError(format!("quality.json's gate is {}, not {QUALITY_UNJUDGED}", report.gate)));
    }
    if report.reason.trim().is_empty() {
        return Err(OrchestratorError("quality.json's reason is blank".into()));
    }
    Ok(report.reason)
}

/// json, a quality.json, read as T once its schema_version is shown to be one of QUALITY_SCHEMA_VERSIONS.
///
/// Errors: json is not a JSON object; its schema_version is missing or none of QUALITY_SCHEMA_VERSIONS, which the
/// error names, for the engine never guesses at a format it does not know; it does not deserialize as T.
fn of_known_schema<T: serde::de::DeserializeOwned>(json: &str) -> Result<T, OrchestratorError> {
    let malformed = |e: serde_json::Error| OrchestratorError(format!("quality.json does not follow its schema: {e}"));
    let report: serde_json::Value = serde_json::from_str(json).map_err(malformed)?;
    match report.get("schema_version") {
        Some(v) if v.as_u64().is_some_and(|v| QUALITY_SCHEMA_VERSIONS.contains(&v)) => {}
        found => {
            let found = found.map_or("no schema_version".to_string(), |v| format!("schema_version {v}"));
            let [first, last] = QUALITY_SCHEMA_VERSIONS;
            return Err(OrchestratorError(format!(
                "quality.json has {found}, and this engine reads only schema_version {first} or {last}: the gate \
                 release that judged the run (the one the run's base pins in ci/gate.pin, else the one built into \
                 this engine) writes a report this engine cannot read; pin a release that writes schema_version \
                 {last} in the base's ci/gate.pin, or use an octoflow that reads {found}"
            )));
        }
    }
    serde_json::from_value(report).map_err(malformed)
}

/// What read_unjudged reads of quality.json; serde leaves out the fields it does not name.
#[derive(Deserialize)]
struct UnjudgedReport {
    gate: String,
    reason: String,
}

/// What read_report reads of quality.json; serde leaves out the fields it does not name.
#[derive(Deserialize)]
struct Report {
    gate: String,
    failed_conditions: Vec<String>,
    findings: Vec<ReportFinding>,
    failing_tests: Option<Vec<ReportTest>>,
}

#[derive(Deserialize)]
struct ReportFinding {
    check: String,
    fails: bool,
    fingerprint: String,
}

#[derive(Deserialize)]
struct ReportTest {
    name: String,
}

/// A numbered finding of a quality file, as the gate's `report::numbered` writes it.
struct NumberedFinding<'a> {
    path: Option<&'a str>,
    rule: &'a str,
    message: &'a str,
}

/// line as a numbered finding, where, then severity, rule and message: what the regular expression
/// `\d+\. (?:`(?P<path>.+?)(?::\d+| \(the whole file\))`|The change as a whole:) \S+ (?P<rule>.+?): (?P<message>.*)`
/// matches in all of it, the path as short as the rest allows; None for any other line.
fn numbered_finding(line: &str) -> Option<NumberedFinding<'_>> {
    let rest = number_and_dot(line)?;
    if let Some(rest) = rest.strip_prefix("The change as a whole:") {
        return severity_rule_message(rest).map(|(rule, message)| NumberedFinding { path: None, rule, message });
    }
    let quoted = rest.strip_prefix('`')?;
    // The shortest path first: each place the path may end, in order.
    for (end, _) in quoted.char_indices().skip(1).chain([(quoted.len(), ' ')]) {
        let (path, after) = quoted.split_at(end);
        if path.contains('\n') {
            return None;
        }
        let closed = after
            .strip_prefix(':')
            .and_then(|digits| {
                let n = digits.len() - digits.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                (n > 0).then(|| &digits[n..])
            })
            .or_else(|| after.strip_prefix(" (the whole file)"))
            .and_then(|tail| tail.strip_prefix('`'));
        if let Some((rule, message)) = closed.and_then(severity_rule_message) {
            return Some(NumberedFinding { path: Some(path), rule, message });
        }
    }
    None
}

/// The rest of line after `\d+\. `, the digits ASCII ones; None when it does not start so.
fn number_and_dot(line: &str) -> Option<&str> {
    let digits = line.len() - line.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    (digits > 0).then(|| line[digits..].strip_prefix(". ")).flatten()
}

/// The rule and message of ` \S+ (?P<rule>.+?): (?P<message>.*)` matched in all of text: a blank, the severity, a
/// blank, then the rule up to the first ": " after its first character, and the message.
fn severity_rule_message(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix(' ')?;
    let severity = text.len() - text.trim_start_matches(|c: char| !c.is_whitespace()).len();
    if severity == 0 {
        return None;
    }
    let rest = text[severity..].strip_prefix(' ')?;
    let first = rest.chars().next().filter(|c| *c != '\n')?;
    let at = rest[first.len_utf8()..].find(": ")? + first.len_utf8();
    let (rule, message) = (&rest[..at], &rest[at + 2..]);
    (!rule.contains('\n') && !message.contains('\n')).then_some((rule, message))
}

/// The test's name in a failing test's line, `- `(?P<name>.+)`: .*` matched in all of it, the name as long as the
/// rest allows; None for any other line.
fn failing_test(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("- `")?;
    let end = rest.rfind("`: ").filter(|&end| end > 0)?;
    (!line.contains('\n')).then_some(&rest[..end])
}

/// The path and rule of a numbered Leak under QUALITY_SECRETS_FOUND, `\d+\. `(?P<path>.+):\d+` (?P<rule>\S+) in \S+
/// \(fingerprint `.*`\)` matched in all of it, the path as long as the rest allows; None for any other line. Its
/// commit and fingerprint name the round's snapshot, new in each round.
fn secret_found(line: &str) -> Option<(&str, &str)> {
    if line.contains('\n') {
        return None;
    }
    let quoted = number_and_dot(line)?.strip_prefix('`')?;
    // The longest path first: each ":" it may end at, from the last.
    let ends: Vec<usize> = quoted.match_indices(':').map(|(i, _)| i).filter(|&i| i > 0).collect();
    for &end in ends.iter().rev() {
        let digits = &quoted[end + 1..];
        let n = digits.len() - digits.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let Some(tail) = (n > 0).then(|| digits[n..].strip_prefix("` ")).flatten() else { continue };
        let rule_len = tail.len() - tail.trim_start_matches(|c: char| !c.is_whitespace()).len();
        let Some(commit) = (rule_len > 0).then(|| tail[rule_len..].strip_prefix(" in ")).flatten() else { continue };
        let commit_len = commit.len() - commit.trim_start_matches(|c: char| !c.is_whitespace()).len();
        let fingerprint = &commit[commit_len..];
        if commit_len > 0
            && fingerprint.len() >= " (fingerprint ``)".len()
            && fingerprint.starts_with(" (fingerprint `")
            && fingerprint.ends_with("`)")
        {
            return Some((&quoted[..end], &tail[..rule_len]));
        }
    }
    None
}

#[cfg(test)]
mod tests;
