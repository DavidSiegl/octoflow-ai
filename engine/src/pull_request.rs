//! The texts a run publishes its change with: its branch's name, its commit's note and trailers, and its pull
//! request's body, all from its RunState and handoff files.

use crate::constants::{APPROVE, BRANCH_PREFIX, FINISHED, PR_SECTION_LIMIT, QUALITY_GATE_FAILED};
use crate::handoff::parse_verdict;
use crate::quality::parse_gate;
use crate::state::{judged_by_several, run_key, RunState, StepVerdict};
use crate::summary::turns_table;

/// The `# ` heading on the spec's first non-blank line, without the blanks around it; None when that line is no
/// such heading, or the spec is blank.
pub fn spec_title(spec: &str) -> Option<String> {
    let line = spec.lines().find(|line| !line.trim().is_empty())?.trim();
    let rest = line.strip_prefix('#')?;
    let title = rest.trim_start();
    (title.len() < rest.len() && !title.is_empty()).then(|| title.trim().to_string())
}

/// title as the title of a run's commit and pull request: at most 72 chars, Unicode scalar values rather than what
/// a reader sees as one character (72 is git's and GitHub's customary width for a commit's first line). A longer one
/// is cut at its last blank that leaves room for a "…" after it, which marks the cut, as long as at least half the
/// limit (36 chars) is left before the "…". Otherwise, as when there is no such blank, it is cut inside a word after
/// its first 71 chars, which may split a character built of several chars, such as a flag. Either way the blanks
/// before the "…" are dropped.
pub fn commit_title(title: &str) -> String {
    const LIMIT: usize = 72;
    if title.chars().count() <= LIMIT {
        return title.to_string();
    }
    // A blank among the first LIMIT chars ends a word that fits with the "…" after it, the LIMIT-th's included.
    let window: String = title.chars().take(LIMIT).collect();
    let words =
        window.rfind(char::is_whitespace).map(|i| window[..i].trim_end()).filter(|w| w.chars().count() >= LIMIT / 2);
    let head: String = title.chars().take(LIMIT - 1).collect();
    format!("{}…", words.unwrap_or(head.trim_end()))
}

/// The branch a run publishes its change on: BRANCH_PREFIX, the title lower-cased with each run of characters other
/// than a-z and 0-9 as one "-", cut to 40 characters and without a "-" at its ends, then "-" and the run's key; the
/// key alone when the title leaves nothing.
pub fn branch_name(title: &str, run_id: &str) -> String {
    let mut slug = String::new();
    for c in title.to_lowercase().chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug: String = slug.chars().take(40).collect();
    let slug = slug.trim_matches('-');
    let key = run_key(run_id);
    if slug.is_empty() {
        format!("{BRANCH_PREFIX}{key}")
    } else {
        format!("{BRANCH_PREFIX}{slug}-{key}")
    }
}

/// Whether branch has a name branch_name gives the run of run_id, for some title.
pub fn is_branch_of(branch: &str, run_id: &str) -> bool {
    let key = run_key(run_id);
    let slug = branch.strip_prefix(BRANCH_PREFIX).and_then(|name| name.strip_suffix(key));
    slug.is_some_and(|slug| slug.is_empty() || slug.ends_with('-'))
}

/// The verdict of a run that publishes, which has one by then (Workflow::walk_to_the_end).
fn verdict_text(state: &RunState) -> &str {
    state.verdict.as_deref().expect("a run publishes only once it has a verdict")
}

/// How the run ended, for its pull request, and why it is a draft if it is one for that. A run whose verdicts
/// (RunState::verdicts) came from more than one verdict step names each verdict of the last round, by step; any
/// other names only the run's verdict. The run must have a verdict, as every run that publishes has.
pub fn verdict_line(state: &RunState) -> String {
    match state.verdict.as_deref() {
        Some(FINISHED) => format!("**{FINISHED}**: its workflow has no review step, so no agent reviewed this change."),
        Some(QUALITY_GATE_FAILED) => format!(
            "**{QUALITY_GATE_FAILED}**: its workflow has no review step, and the quality gate still did not pass after \
             the last quality round, so this is a draft."
        ),
        verdict => {
            let n = state.round;
            let rounds = format!("{n} round{}", if n != 1 { "s" } else { "" });
            let last: Vec<&StepVerdict> = state.verdicts.iter().filter(|v| v.round == n).collect();
            // Who the draft sentence names: the step that ended the last round, or the one verdict step.
            let (mut line, judge) = match last.last() {
                Some(judge) if judged_by_several(&state.verdicts) => {
                    let given: Vec<String> = last.iter().map(|v| format!("{} **{}**", v.step, v.verdict)).collect();
                    (format!("Verdicts after {rounds}: {}.", given.join(", ")), judge.step.as_str())
                }
                _ => (format!("Reviewer verdict after {rounds}: **{}**.", verdict_text(state)), "The Reviewer"),
            };
            if verdict != Some(APPROVE) {
                line += &format!("\n\n{judge} still requested changes after the last round, so this is a draft.");
            }
            line
        }
    }
}

/// How the run ended, for its commit message. The run must have a verdict, as every run that publishes has.
pub fn commit_note(state: &RunState) -> String {
    match state.verdict.as_deref() {
        Some(FINISHED | QUALITY_GATE_FAILED) => {
            format!("Orchestrator run {}: {}, unreviewed.", state.run_id, verdict_text(state))
        }
        _ => {
            format!("Orchestrator run {}: {} after {} review round(s).", state.run_id, verdict_text(state), state.round)
        }
    }
}

/// A quality file of a run, as its commit and pull request cite it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QualityFile {
    /// The review round it belongs to.
    pub round: u32,
    pub quality_round: u32,
    pub text: String,
}

/// What the quality gate said of the change a run publishes, for its commit trailers and pull request (provenance,
/// pr_body); Workflow::gate_evidence decides it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateEvidence {
    /// The quality file they cite: the final round's last one, or for an unjudged change the run's last one from any
    /// round; None when there is none to cite.
    pub last: Option<QualityFile>,
    /// True when resume --no-quality-gate turned the gate off and no quality file judges the published code
    /// (Workflow::unjudged): last, if any, judged code the Builder has changed since.
    pub unjudged: bool,
}

/// The git trailers of the run's commit, (key, value) in order: Octoflow-Run, Octoflow-Workflow, an
/// Octoflow-Role per role whose agent ran, in the order they first started, as role=harness/model, model the one
/// its agent ran on as ModelRanOn displays it ("default" for none, "sonnet (opus not offered)"), and with a quality
/// file to cite Octoflow-Gate, how its quality round ended, with ", then turned off" for an unjudged change.
///
/// A role that ran in two harnesses over resumes names the last. docs/design.md says what each trailer means.
pub fn provenance(state: &RunState, quality: &GateEvidence) -> Vec<(String, String)> {
    let s = state;
    let mut trailers =
        vec![("Octoflow-Run".to_string(), s.run_id.clone()), ("Octoflow-Workflow".to_string(), s.workflow.clone())];
    for (role, agent) in s.agents.iter() {
        let kind = &agent.harness;
        trailers.push(("Octoflow-Role".to_string(), format!("{role}={kind}/{}", s.model_ran_on(role))));
    }
    if let Some(last) = &quality.last {
        let q = last.quality_round;
        let rounds = format!("{q} quality round{}", if q != 1 { "s" } else { "" });
        let off = if quality.unjudged { ", then turned off" } else { "" };
        let gate = parse_gate(&last.text).unwrap_or("?");
        trailers.push(("Octoflow-Gate".to_string(), format!("{gate} after {rounds}{off}")));
    }
    trailers
}

/// The paragraph that opens the body of a pull request opened over conflicts with the branch base in the files
/// conflicts, which must not be empty; without_conflict_warning takes it out again.
pub fn conflict_warning(base: &str, conflicts: &[String]) -> String {
    let files: Vec<String> = conflicts.iter().map(|f| format!("> - `{f}`")).collect();
    format!(
        "> [!WARNING]\n> This branch conflicts with `{base}`, so this is a draft. Merge `{base}` into it and resolve \
         the conflicts in:\n{}",
        files.join("\n")
    )
}

/// The length of the line end at body[at..], "\n" or "\r\n"; None where none is.
fn line_end(body: &str, at: usize) -> Option<usize> {
    let rest = body.get(at..)?;
    if rest.starts_with("\r\n") {
        Some(2)
    } else if rest.starts_with('\n') {
        Some(1)
    } else {
        None
    }
}

/// The end of the warning's lines matched at body[at..], each line ending in "\n" or "\r\n" as GitHub's editor
/// leaves them; None when they do not stand there.
fn block_end(body: &str, at: usize, lines: &[&str]) -> Option<usize> {
    let mut pos = at;
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            pos += line_end(body, pos)?;
        }
        if !body.get(pos..)?.starts_with(line) {
            return None;
        }
        pos += line.len();
    }
    Some(pos)
}

/// Whether body[at..] is all line ends that `\r?\n?\Z` takes: nothing, "\n", "\r" or "\r\n".
fn ends_body(body: &str, at: usize) -> bool {
    matches!(body.get(at..), Some("" | "\n" | "\r" | "\r\n"))
}

/// The length of the blank line body[at..] starts with: two line ends as line_end takes them; None where none is.
fn blank_line(body: &str, at: usize) -> Option<usize> {
    line_end(body, at).and_then(|a| line_end(body, at + a).map(|b| a + b))
}

/// body without the warning's lines and the blank line after them, or without them and the rest when they end the
/// body, where they stand at body[at..] as a paragraph of their own: at the start or after a blank line. None when
/// they do not stand there so.
fn without_own_paragraph(body: &str, at: usize, lines: &[&str]) -> Option<String> {
    let opens_paragraph = at == 0 || body[..at].ends_with("\n\n") || body[..at].ends_with("\n\r\n");
    if !opens_paragraph {
        return None;
    }
    let end = block_end(body, at, lines)?;
    if let Some(blank) = blank_line(body, end) {
        return Some(format!("{}{}", &body[..at], &body[end + blank..]));
    }
    ends_body(body, end).then(|| body[..at].to_string())
}

/// body without the blank line at body[at..] and the warning's lines after it, where those lines end the body; None
/// when they do not stand there so.
fn without_closing_paragraph(body: &str, at: usize, lines: &[&str]) -> Option<String> {
    let blank = blank_line(body, at)?;
    let end = block_end(body, at + blank, lines)?;
    ends_body(body, end).then(|| format!("{}{}", &body[..at], &body[end..]))
}

/// body with its first conflict_warning paragraph for base and conflicts removed, and the blank line after it,
/// or before it when it ends the body; body unchanged when it has no such paragraph. Its lines may end in \r\n, as
/// GitHub's editor leaves them, and the paragraph's own lines must be as conflict_warning wrote them.
pub fn without_conflict_warning(body: &str, base: &str, conflicts: &[String]) -> String {
    let warning = conflict_warning(base, conflicts);
    let lines: Vec<&str> = warning.split('\n').collect();
    // The earliest place either form of the paragraph stands, the paragraph of its own first where both do.
    (0..=body.len())
        .filter(|&i| body.is_char_boundary(i))
        .find_map(|at| without_own_paragraph(body, at, &lines).or_else(|| without_closing_paragraph(body, at, &lines)))
        .unwrap_or_else(|| body.to_string())
}

/// text as a collapsible section of the pull request, open or closed, cut at limit characters with a note that it was.
fn details(summary: &str, text: &str, open: bool, limit: usize) -> String {
    let cut;
    let text = if text.chars().count() > limit {
        let kept: String = text.chars().take(limit).collect();
        cut = format!("{kept}\n\n*(truncated; the full file is in the run directory)*");
        cut.as_str()
    } else {
        text
    };
    format!(
        "<details{}>\n<summary>{summary}</summary>\n\n{}\n\n</details>",
        if open { " open" } else { "" },
        text.trim()
    )
}

/// The pull request body's section per review of state's last round, in reviews's order, each open unless it
/// approves. reviews are verdict files, each as (its name, its text), in step order. Each section is named by its
/// file when several verdict steps judge the run (judged_by_several), as verdict_line names them by step, else by
/// the round, and cut at limit characters (details).
fn review_details(state: &RunState, reviews: &[(String, String)], limit: usize) -> Vec<String> {
    let several = judged_by_several(&state.verdicts);
    reviews
        .iter()
        .map(|(name, review)| {
            let summary = if several { format!("Review ({name})") } else { format!("Review (round {})", state.round) };
            details(&summary, review, parse_verdict(review) != Some(APPROVE), limit)
        })
        .collect()
}

/// The pull request's body: the conflict warning and the note on a gate turned off where they apply, how the run ended,
/// `Closes #N` for a run of an issue (RunState::issue), which GitHub honours only for a pull request into its
/// repository's default branch, its provenance as a table, the spec, the last report, the last quality file, the
/// reviews and the run's timings. The spec's section is left out when spec is blank, as it is for a run with no
/// contract step, or one whose spec file is missing or empty. A section longer than PR_SECTION_LIMIT characters is cut
/// there. reviews are the verdict files of the last round, as review_details takes them. quality is what the gate said
/// of the change, as provenance takes it. state must have a verdict, as every run that publishes has.
pub fn pr_body(
    state: &RunState,
    spec: &str,
    report: &str,
    reviews: &[(String, String)],
    quality: &GateEvidence,
) -> String {
    body_cut_at(PR_SECTION_LIMIT, state, spec, report, reviews, quality)
}

/// pr_body with no section cut, for the secret scan: a private key that pr_body cuts short of its END line would be
/// posted in part, and no rule finds that part.
pub fn uncut_pr_body(
    state: &RunState,
    spec: &str,
    report: &str,
    reviews: &[(String, String)],
    quality: &GateEvidence,
) -> String {
    body_cut_at(usize::MAX, state, spec, report, reviews, quality)
}

/// pr_body, each section cut at limit characters.
fn body_cut_at(
    limit: usize,
    state: &RunState,
    spec: &str,
    report: &str,
    reviews: &[(String, String)],
    quality: &GateEvidence,
) -> String {
    let s = state;
    let head = format!("Opened by Octoflow AI run `{}`. {}", s.run_id, verdict_line(s));
    let mut table = vec!["| Commit trailer | Value |".to_string(), "| --- | --- |".to_string()];
    table.extend(provenance(s, quality).into_iter().map(|(key, said)| format!("| {key} | `{said}` |")));
    let mut parts = Vec::new();
    if !s.conflicts.is_empty() {
        let base = s.base_branch.as_deref().expect("conflicts come with a base branch (RunState::conflicts)");
        parts.push(conflict_warning(base, &s.conflicts));
    }
    if quality.unjudged {
        let when = if quality.last.is_some() {
            "after its last analysis, and the Builder changed the code since, so nothing judged the final change"
        } else {
            "before any analysis finished, so nothing judged the change"
        };
        parts.push(format!("> [!NOTE]\n> The quality gate was turned off (`resume --no-quality-gate`) {when}."));
    }
    parts.push(head);
    if let Some(issue) = &s.issue {
        parts.push(format!("Closes #{}", issue.number));
    }
    parts.push(table.join("\n"));
    if !spec.trim().is_empty() {
        parts.push(details("Spec", spec, true, limit));
    }
    parts.push(details(&format!("Builder report (round {})", s.round), report, false, limit));
    if let Some(last) = &quality.last {
        let label = if quality.unjudged {
            format!("round {}, before the last change", last.round)
        } else {
            format!("round {}", last.round)
        };
        parts.push(details(&format!("Quality gate ({label})"), &last.text, false, limit));
    }
    if !matches!(s.verdict.as_deref(), Some(FINISHED | QUALITY_GATE_FAILED)) {
        parts.extend(review_details(s, reviews, limit));
    }
    if !s.turns.is_empty() {
        parts.push(details("Run timings", &turns_table(&s.turns), false, limit));
    }
    parts.join("\n\n") + "\n"
}

#[cfg(test)]
mod tests;
