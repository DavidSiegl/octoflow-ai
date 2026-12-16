//! The proof step's proofs (Pipeline::proof_step, Pipeline::proof_command): what the records of their runs
//! (RunState::proofs, crate::state::ProofRun) say, and the section of a review that says what they showed.

use crate::constants::PROOF_COPIES_DIR;
use crate::state::ProofRun;

/// The heading of the section Workflow::judge_proofs appends to a review, which a Reviewer's own section is unlikely
/// to take.
pub const PROOFS_HEADING: &str = "## Proofs the orchestrator ran";
/// Seconds one proof may run.
pub const PROOF_TIMEOUT: u64 = 300;
/// Seconds past a proof's own limit, which its script enforces with GNU timeout, before the host kills the script
/// itself (Workflow::run_proof).
pub const PROOF_GRACE: u64 = 30;
/// How many lines of its output the review quotes.
pub const PROOF_TAIL_LINES: usize = 10;
/// A shell script that removes the directory "$1" names and everything under it, if it exists, failing as rm does.
/// Write permission is given back first, as far as chmod can: a proof may leave a directory it made read-only, as a
/// test of a permission error does.
pub const REMOVE_TREE_SCRIPT: &str = r#"{ [ ! -e "$1" ] || chmod -R u+rwX -- "$1" 2>/dev/null; }; rm -rf -- "$1""#;

/// The number of the finding a proof file is for: the first number in its name, as in test_3_rate.py; None for a name
/// without one.
pub fn proof_finding(file: &str) -> Option<u64> {
    let start = file.find(|c: char| c.is_ascii_digit())?;
    let mut n: u64 = 0;
    for c in file[start..].chars() {
        let Some(d) = c.to_digit(10) else { break };
        n = n.saturating_mul(10).saturating_add(d.into());
    }
    Some(n)
}

/// What one run of a proof found, before it is recorded as a ProofRun.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProofOutcome {
    /// As ProofRun::demonstrated.
    pub demonstrated: bool,
    /// As ProofRun::said.
    pub said: String,
    /// As ProofRun::moved.
    pub moved: bool,
}

impl ProofRun {
    /// Whether the run passed: exited 0, neither failing nor erroring.
    pub fn passed(&self) -> bool {
        proof_outcome(&self.said) == "it passes"
    }
}

/// How a proof exited, from a record's said: "it fails", "it passes" or how it errored.
pub fn proof_outcome(said: &str) -> &str {
    said.split('\n').next().unwrap_or_default().trim_end_matches(':')
}

/// The lines a proof printed last, from a record's said, fenced and indented under its list item; none when it
/// printed nothing.
pub fn proof_output(said: &str) -> Vec<String> {
    let Some((_, printed)) = said.split_once('\n') else { return Vec::new() };
    let mut out = vec![String::new(), "  ````".to_string()];
    out.extend(printed.split('\n').map(|line| format!("  {line}")));
    out.push("  ````".to_string());
    out
}

/// The section Workflow::judge_proofs appends to a review: for each of proofs, the round's first runs in
/// RunState::proofs, whether it demonstrates its finding, and the review's numbered findings left without one, which
/// stand as unproven. command ran each in cwd.
pub fn proofs_section(command: &str, cwd: &str, review: &str, proofs: &[ProofRun]) -> String {
    let mut out = vec![
        PROOFS_HEADING.to_string(),
        String::new(),
        format!(
            "The orchestrator ran each proof with `{command}` in {cwd}, from a copy of its directory under \
             `{cwd}/{PROOF_COPIES_DIR}/`, removed after each run; a path to a proof in its output is the copy's. A \
             proof that fails demonstrates its finding; one that passes or errors does not."
        ),
    ];
    for p in proofs {
        let finding = p.finding.map_or("no finding".to_string(), |n| format!("finding {n}"));
        let demonstrated = if p.demonstrated { "demonstrated" } else { "not demonstrated" };
        out.push(String::new());
        out.push(format!("- `{}` ({finding}): {demonstrated}, {}.", p.file, proof_outcome(&p.said)));
        out.extend(proof_output(&p.said));
    }
    let proven: Vec<Option<i128>> = proofs.iter().map(|p| p.finding.map(i128::from)).collect();
    let unproven: Vec<String> =
        numbered_findings(review).into_iter().filter(|k| !proven.contains(&Some(*k))).map(|k| k.to_string()).collect();
    if !unproven.is_empty() {
        out.push(String::new());
        out.push(format!("Findings without a proof, unproven: {}.", unproven.join(", ")));
    }
    out.join("\n") + "\n"
}

/// The number of each line of review that starts with one and ". ", as re.findall(r"^(\d+)\. ", review,
/// re.MULTILINE) finds them: lines end at "\n" alone, and the digits are ASCII ones.
fn numbered_findings(review: &str) -> Vec<i128> {
    review
        .split('\n')
        .filter_map(|line| {
            let digits: Vec<u32> = line.chars().map_while(|c| c.to_digit(10)).collect();
            let rest = &line[line.char_indices().nth(digits.len()).map_or(line.len(), |(i, _)| i)..];
            (!digits.is_empty() && rest.starts_with(". "))
                .then(|| digits.iter().fold(0i128, |n, d| n.saturating_mul(10).saturating_add((*d).into())))
        })
        .collect()
}

#[cfg(test)]
mod tests;
