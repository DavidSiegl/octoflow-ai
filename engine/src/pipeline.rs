//! Workflow definitions: a workflow is data, a Pipeline of Steps that roles take turns at, each turn ending when its
//! role writes its handoff file. A Pipeline is valid once constructed: it refuses a definition the engine could not
//! run, naming the problem. docs/architecture.md, "Workflows", has the whole picture.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::LazyLock;

use indexmap::IndexMap;

use crate::constants::{DEFAULT_MAX_FILES, DEFAULT_MAX_LINES, METRICS_FILE, ROLE_LABELS, STATE_FILE, SUMMARY_FILE};
use crate::error::OrchestratorError;
use crate::harness::harness;
use crate::paths::split_extension;
use crate::prompts::template::{fill, parse, placeholders, Piece};
use crate::prompts::{Prompt, Prompts};

/// Run phases that are no step's: the quality loop after a quality-gated step's turn, and the run's last three, past
/// its steps (past_the_steps): publish, then watch for a --watch-pr run (Workflow::watch), then done.
pub const QUALITY: &str = "quality";
pub const PUBLISH: &str = "publish";
pub const WATCH: &str = "watch";
pub const DONE: &str = "done";

/// Whether phase is one after a run's last step, which runs no turn and starts no agent: publish, watch or done.
pub fn past_the_steps(phase: &str) -> bool {
    [PUBLISH, WATCH, DONE].contains(&phase)
}

/// The placeholders a step's prompts may use besides the per-step paths (see Step).
pub const PROMPT_FIELDS: [&str; 9] =
    ["task", "cwd", "n", "change", "approve", "changes", "path", "proofs_dir", "findings"];
/// The per-step paths: (prefix, suffix) around a step's id.
pub const PATH_FIELDS: [(&str, &str); 3] = [("", "_path"), ("prev_", "_path"), ("earlier_", "_paths")];

/// The placeholders a prompt of a workflow whose steps have these ids may use: PROMPT_FIELDS, then each step's
/// PATH_FIELDS names in step order (Step says what each holds), an id given twice adding its names once. Pipeline
/// refuses a prompt that uses any other.
pub fn prompt_placeholders<'a>(step_ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut names: Vec<String> = PROMPT_FIELDS.iter().map(|field| field.to_string()).collect();
    for (name, _) in step_ids.into_iter().flat_map(path_names) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Step id's per-step path placeholders, each with its PATH_FIELDS prefix, in PATH_FIELDS' order.
fn path_names(id: &str) -> impl Iterator<Item = (String, &'static str)> + '_ {
    PATH_FIELDS.iter().map(move |(pre, post)| (format!("{pre}{id}{post}"), *pre))
}

/// Whether name is one the run writes into its directory itself, beside the steps' handoff files: state.json,
/// SUMMARY_FILE, METRICS_FILE, or quality-*, locked-* or proofs-*, the * holding no newline.
pub fn is_run_file(name: &str) -> bool {
    [STATE_FILE, SUMMARY_FILE, METRICS_FILE].contains(&name)
        || ["quality-", "locked-", "proofs-"]
            .iter()
            .any(|prefix| name.strip_prefix(prefix).is_some_and(|rest| !rest.contains('\n')))
}

/// One role's turn in a workflow, which ends when the role writes its handoff file.
///
/// A prompt is filled in with PROMPT_FIELDS, where n is the round, path the turn's own file, proofs_dir the round's
/// directory for the proof step's proofs (Pipeline::proof_step) and findings the verdict file whose request for
/// changes sent the run into round n ("" before round 2), and with three paths for every step X of the workflow:
/// X_path in round n, prev_X_path in round n-1, and earlier_X_paths, rounds 1 to n-1 joined with commas. For a
/// verdict step X, which an earlier verdict step's request for changes may skip in a round, those two hold only the
/// rounds it judged: prev_X_path is its file of the latest, or round n-1's, which no turn wrote, before its first.
///
/// A quality-gated step writes more than one file a round: the answer to quality round q inserts -q<q> before the
/// extension. So for such an X, X_path is the file its current turn writes in its own prompts and its last one of
/// round n in the others', prev_X_path is its last one of round n-1, and earlier_X_paths lists every one before its
/// current turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// Also the run's phase while the step is current.
    pub id: String,
    /// Names the agent, and keys its pane, label and model.
    pub role: String,
    /// The handoff file's name; a {n} in it makes one file per round.
    pub file: String,
    /// Round 1, or a step outside the review loop.
    pub prompt: String,
    /// A later round, for an agent that has seen the earlier ones; None repeats prompt.
    pub again: Option<String>,
    /// A fresh session in a later round gets prompt, then this note on the turns it has not seen, then again when
    /// fresh_repeats_again: when again asks for work that prompt does not.
    pub fresh_note: Option<String>,
    pub fresh_repeats_again: bool,
    /// Paced by the human: no turn timeout, no stall notice, and the pane is focused once the agent is ready.
    pub human_paced: bool,
    /// Changes the working tree; the run's base commit and branch are fixed just before the first such step.
    pub edits: bool,
    /// Makes this a verdict step: its file starts with a VERDICT line, and CHANGES_REQUESTED goes back to the step
    /// with this id in round n+1, until max_rounds (Workflow::after_rejection).
    pub loop_to: Option<String>,
    /// With --quality-gate, each turn is followed by the quality loop, which sends a gate that does not pass back to
    /// this step with QUALITY_FIX_PROMPT, and each verdict step hears how it ended.
    pub quality_gated: bool,
    /// Locks the change as it stands when each of this editing step's turns ends: every file it then changes from
    /// the base. A later turn of another editing step that changes one has it restored, and each verdict step hears
    /// of it (Workflow::hold_locks).
    pub locks: bool,
}

/// A handoff file's name as tokens: Some of each character, None for each {n}, a round or quality round number.
type NameTokens = Vec<Option<char>>;

impl Step {
    /// A step with every optional field at its default: no again, no fresh_note, and every flag off.
    pub fn new(id: &str, role: &str, file: &str, prompt: &str) -> Step {
        Step {
            id: id.to_string(),
            role: role.to_string(),
            file: file.to_string(),
            prompt: prompt.to_string(),
            again: None,
            fresh_note: None,
            fresh_repeats_again: false,
            human_paced: false,
            edits: false,
            loop_to: None,
            quality_gated: false,
            locks: false,
        }
    }

    /// Whether the step writes a file per round: its file has an {n}.
    pub fn per_round(&self) -> bool {
        placeholders(&self.file).is_ok_and(|names| names.iter().any(|n| n == "n"))
    }

    /// Whether a BLOCKED report pauses the turn for the human. A human-paced step has the human at hand already,
    /// and a verdict step's file must start with its verdict.
    pub fn can_block(&self) -> bool {
        !self.human_paced && self.loop_to.is_none()
    }

    /// The handoff file of round n in run_dir; with q other than 0, the answer to quality round q. n may be -1, the
    /// round before round 0, which names the file no turn writes that a prev_ placeholder of round 0 gives.
    pub fn path(&self, run_dir: &str, n: impl Into<i64>, q: u32) -> String {
        format!("{run_dir}/{}", self.name(n, q))
    }

    /// The handoff file's name in round n (as path takes it); with q other than 0, the answer to quality round q,
    /// with -q<q> before the extension.
    pub fn name(&self, n: impl Into<i64>, q: u32) -> String {
        let number = n.into().to_string();
        let name = fill(&self.file, &|field| (field == "n").then(|| number.clone())).unwrap_or(self.file.clone());
        if q == 0 {
            return name;
        }
        let (stem, ext) = split_extension(&name);
        format!("{stem}-q{q}{ext}")
    }

    /// The step's file names as tokens: its file's, and for the gated step its quality answers'.
    fn name_forms(&self) -> Vec<NameTokens> {
        let mut forms = vec![name_tokens(&self.file)];
        if self.quality_gated {
            // As name() does: -q<q> before the extension, where the template splits at the same dot as the filled-in
            // name, since a round number has none.
            let (stem, ext) = split_extension(&self.file);
            let mut tokens = name_tokens(stem);
            tokens.extend([Some('-'), Some('q'), None]);
            tokens.extend(name_tokens(ext));
            forms.push(tokens);
        }
        forms
    }

    /// The step's last file of round n, once the round's quality rounds, if any, are over.
    pub fn last_path(&self, run_dir: &str, n: u32, quality_round: u32) -> String {
        let q = if self.quality_gated { quality_round.saturating_sub(1) } else { 0 };
        self.path(run_dir, n, q)
    }

    /// The step's prompt templates, each with its key in a workflow file: prompt, and again and fresh_note where it
    /// has them.
    pub fn templates(&self) -> Vec<(&'static str, &str)> {
        [("prompt", Some(&self.prompt)), ("again", self.again.as_ref()), ("fresh_note", self.fresh_note.as_ref())]
            .into_iter()
            .filter_map(|(key, template)| Some((key, template?.as_str())))
            .collect()
    }

    /// The names of every placeholder its templates use; one that does not parse adds none.
    pub fn placeholders(&self) -> BTreeSet<String> {
        self.templates().into_iter().flat_map(|(_, t)| placeholders(t).unwrap_or_default()).collect()
    }
}

/// A template as its characters, with None for each field: the {n} of a handoff file's name.
fn name_tokens(template: &str) -> NameTokens {
    let mut tokens = Vec::new();
    for piece in parse(template).unwrap_or_default() {
        match piece {
            Piece::Text(text) => tokens.extend(text.chars().map(Some)),
            Piece::Placeholder(_) => tokens.push(None),
        }
    }
    tokens
}

/// A bot account's login as a run or workflow may name it (PipelineSettings::review_bots), unchanged. Errors: it is
/// blank, empty or only whitespace, which names no bot; worded to follow the name of the flag or key it was given as.
pub fn bot_login(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("it is blank; name a bot's login".to_string());
    }
    Ok(text.to_string())
}

/// What a Pipeline holds besides its name, roles and steps; each defaults as a workflow file that leaves it out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PipelineSettings {
    /// Role key -> the model its agent starts with when no model flag names one.
    pub models: IndexMap<String, String>,
    /// Shown by `workflows`.
    pub description: String,
    /// Role key -> the harness its agent runs in when no agent flag names one; else DEFAULT_HARNESS.
    pub agents: IndexMap<String, String>,
    /// The size of change past which a quality round asks the Builder why (diff_budget): files touched, and lines
    /// added plus lines removed. The workflow's, not the gated step's: the change a quality round judges runs from
    /// the run's base to the snapshot, so it holds every editing step's work, not only the gated step's.
    pub max_files: i64,
    pub max_lines: i64,
    /// A shell command, with {proofs} for the path of a copy of one proof file inside the working tree
    /// (Workflow::run_proof), that runs the proof in the working tree and exits 1 when the proof fails, as pytest
    /// does. With it, each proof the proof step (Pipeline::proof_step) writes in proofs_dir with a review that
    /// requests changes is run, and the review gains the outcomes (Workflow::judge_proofs). None runs none.
    pub proof_command: Option<String>,
    /// Whether a run of the workflow watches its pull request once it is open (RunState::watch_pr), unless run or
    /// drain is given --watch-pr or --no-watch-pr, or the run opens no pull request.
    pub watch_pr: bool,
    /// Whether a run of the workflow that watches its pull request also answers its review threads
    /// (RunState::answer_reviews), unless run or drain is given --answer-reviews or --no-answer-reviews.
    pub answer_reviews: bool,
    /// The logins of the bot accounts whose review comments a run of the workflow answers (RunState::review_bots),
    /// unless run, drain or resume is given --review-bot. Empty heeds no bot.
    pub review_bots: Vec<String>,
}

impl Default for PipelineSettings {
    fn default() -> Self {
        PipelineSettings {
            models: IndexMap::new(),
            description: String::new(),
            agents: IndexMap::new(),
            max_files: DEFAULT_MAX_FILES,
            max_lines: DEFAULT_MAX_LINES,
            proof_command: None,
            watch_pr: false,
            answer_reviews: false,
            review_bots: Vec::new(),
        }
    }
}

/// A named workflow: roles that hand off through files, one step after another.
///
/// A run is in round 0 until its first editing step, round 1 from there, and one round more each time a verdict
/// step loops back. Two pipelines are equal when every part is, their role maps compared in any order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pipeline {
    name: String,
    /// Role key -> pane label. The order lays out the panes: the first role takes the workspace's root pane, the
    /// second a split to its right, and each further one a split below the one before.
    roles: IndexMap<String, String>,
    steps: Vec<Step>,
    settings: PipelineSettings,
}

impl Pipeline {
    /// The workflow of these roles and steps, with the default settings; the problem that makes it unusable, as
    /// "workflow <name>: <problem>", otherwise.
    pub fn new(name: &str, roles: IndexMap<String, String>, steps: Vec<Step>) -> Result<Pipeline, String> {
        Pipeline::with(name, roles, steps, PipelineSettings::default())
    }

    /// new, with settings.
    pub fn with(
        name: &str,
        roles: IndexMap<String, String>,
        steps: Vec<Step>,
        settings: PipelineSettings,
    ) -> Result<Pipeline, String> {
        let p = Pipeline { name: name.to_string(), roles, steps, settings };
        match p.problem() {
            Some(problem) => Err(format!("workflow {name}: {problem}")),
            None => Ok(p),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn roles(&self) -> &IndexMap<String, String> {
        &self.roles
    }

    pub fn steps(&self) -> &[Step] {
        &self.steps
    }

    pub fn settings(&self) -> &PipelineSettings {
        &self.settings
    }

    /// The first problem found that makes the definition unusable, in the order of the checks; None for none.
    fn problem(&self) -> Option<String> {
        if self.steps.is_empty() {
            return Some("has no steps".to_string());
        }
        let checks: [fn(&Pipeline) -> Option<String>; 9] = [
            Pipeline::name_problem,
            Pipeline::role_problem,
            Pipeline::uniqueness_problem,
            Pipeline::step_problem,
            Pipeline::collision_problem,
            Pipeline::loop_problem,
            Pipeline::budget_problem,
            Pipeline::lock_problem,
            Pipeline::proof_problem,
        ];
        checks.iter().find_map(|check| check(self))
    }

    fn budget_problem(&self) -> Option<String> {
        [("max_files", self.settings.max_files), ("max_lines", self.settings.max_lines)]
            .into_iter()
            .find(|(_, value)| *value < 1)
            .map(|(key, _)| format!("{key} must be at least 1"))
    }

    fn proof_problem(&self) -> Option<String> {
        let command = self.settings.proof_command.as_ref()?;
        if self.proof_step().is_none() {
            return Some("proof_command runs the verdict step's proofs, and the workflow has no verdict step".into());
        }
        match placeholders(command) {
            Err(e) => Some(format!("proof_command: {e}")),
            Ok(names) if names != ["proofs"] => {
                Some("proof_command must name the proof file once, as {proofs}, and no other placeholder".into())
            }
            Ok(_) => None,
        }
    }

    /// A locking step that is not the first editing step, or that a verdict loop runs again. Host::lock locks what
    /// the change holds when the step's turn ends, which is only the step's own work when no editing turn came
    /// before it.
    fn lock_problem(&self) -> Option<String> {
        let first_edit = self.first_edit().map(|st| st.id.as_str());
        for st in self.steps.iter().filter(|st| st.locks) {
            if !st.edits {
                return Some(format!("step {} locks the files it changes, so it must edit", st.id));
            }
            if Some(st.id.as_str()) != first_edit {
                return Some(format!(
                    "step {} locks the files it changes, so it must be the first editing step",
                    st.id
                ));
            }
            for verdict in self.verdict_steps() {
                let target = verdict.loop_to.as_deref().and_then(|target| self.index_of(target));
                if let (Some(t), Some(i)) = (target, self.index_of(&st.id)) {
                    if t <= i {
                        return Some(format!(
                            "step {} locks the files it changes, so the verdict loop of step {} must not run it again",
                            st.id, verdict.id
                        ));
                    }
                }
            }
        }
        None
    }

    fn name_problem(&self) -> Option<String> {
        let ids: Vec<&str> = self.steps.iter().map(|st| st.id.as_str()).collect();
        let files: Vec<&str> = self.steps.iter().map(|st| st.file.as_str()).collect();
        for (kind, names) in [("step id", &ids), ("handoff file", &files)] {
            if let Some(dup) = names.iter().find(|x| names.iter().filter(|y| y == x).count() > 1) {
                return Some(format!("duplicate {kind} {dup}"));
            }
        }
        [QUALITY, PUBLISH, WATCH, DONE]
            .iter()
            .filter(|phase| ids.contains(phase))
            .min()
            .map(|reserved| format!("step id {reserved} is reserved for a phase of the run's own"))
    }

    fn role_problem(&self) -> Option<String> {
        for (role, label) in self.roles.iter() {
            if label.is_empty() {
                return Some(format!("role {role} has no label"));
            }
            if !self.steps.iter().any(|st| st.role == *role) {
                return Some(format!("role {role} has no step"));
            }
        }
        for (what, table) in [("a model", &self.settings.models), ("an agent", &self.settings.agents)] {
            if let Some(unknown) = table.keys().filter(|role| !self.roles.contains_key(*role)).min() {
                return Some(format!("{what} is set for role {unknown}, which is not one of the workflow's roles"));
            }
        }
        for (role, name) in self.settings.agents.iter() {
            if let Err(e) = harness(name) {
                return Some(format!("role {role}: {}", e.0));
            }
        }
        None
    }

    /// More than one quality-gated step, or a gated step that cannot be one.
    fn uniqueness_problem(&self) -> Option<String> {
        let ids = |steps: Vec<&Step>| steps.iter().map(|st| st.id.as_str()).collect::<Vec<_>>().join(", ");
        let gated: Vec<&Step> = self.steps.iter().filter(|st| st.quality_gated).collect();
        if gated.len() > 1 {
            return Some(format!("steps {} are each quality-gated; only one may be", ids(gated)));
        }
        let st = gated.first()?;
        if !st.edits {
            return Some(format!("step {} is quality-gated, so it must edit", st.id));
        }
        if !st.per_round() {
            return Some(format!("step {} is quality-gated, so its handoff file needs {{n}}", st.id));
        }
        if st.loop_to.is_some() {
            return Some(format!("step {} is quality-gated, so it cannot be a verdict step", st.id));
        }
        None
    }

    fn step_problem(&self) -> Option<String> {
        let names: Vec<String> = self.path_placeholders().into_iter().map(|(name, _, _)| name).collect();
        if let Some(dup) = names.iter().find(|x| names.iter().filter(|y| y == x).count() > 1) {
            return Some(format!("prompt placeholder {dup} names the files of two steps"));
        }
        let known_names = prompt_placeholders(self.steps.iter().map(|st| st.id.as_str()));
        let known: BTreeSet<&str> = known_names.iter().map(String::as_str).collect();
        let first_edit = self.steps.iter().position(|st| st.edits).unwrap_or(self.steps.len());
        for (i, st) in self.steps.iter().enumerate() {
            if !self.roles.contains_key(&st.role) {
                return Some(format!("step {}: role {} has no label", st.id, st.role));
            }
            if let Some(problem) = template_problem(st, &known) {
                return Some(format!("step {}: {problem}", st.id));
            }
            if st.per_round() && i < first_edit {
                // Round 0 lasts until the first editing step, so such a file would be numbered 0.
                return Some(format!("step {}: a per-round handoff file needs an editing step at or before it", st.id));
            }
            if let Some(problem) = file_name_problem(st) {
                return Some(format!("step {}: {problem}", st.id));
            }
        }
        None
    }

    /// Two steps whose files can have the same name: the later turn would find its file already written.
    fn collision_problem(&self) -> Option<String> {
        for (i, st) in self.steps.iter().enumerate() {
            for other in &self.steps[i + 1..] {
                if let Some(name) = shared_step_name(st, other) {
                    return Some(format!("steps {} and {} can both write {name}", st.id, other.id));
                }
            }
        }
        None
    }

    /// The first verdict step, in step order, whose loop does not go back to an earlier step, skips an earlier
    /// verdict step, runs a step with a fixed file again, or runs no editing step before it; else the first step
    /// from the first verdict step up to the last that edits or is not a verdict step.
    ///
    /// All but the first two keep each round one change, made in the round's loop and judged by every verdict step.
    /// A loop that went back past an earlier verdict step would have the next round's edits judged by the later steps
    /// alone; a loop without an editing step would judge the same change again, with no step answering the findings.
    /// A step between verdict steps would be judged by the later ones alone if it edits, and either way skipped by a
    /// round an earlier verdict step sends back, while Workflow::judged_rounds knows skipped rounds for verdict steps
    /// only, so its next turn's `again` prompt and earlier-file paths would name rounds it never ran.
    fn loop_problem(&self) -> Option<String> {
        let first = self.proof_step()?;
        let first_at = self.index_of(&first.id).unwrap_or_default();
        let problem = self.verdict_steps().find_map(|verdict| {
            let loop_to = verdict.loop_to.as_deref().unwrap_or_default();
            let Some(target) = self.index_of(loop_to) else {
                return Some(format!("step {} loops back to {loop_to}, which is not a step", verdict.id));
            };
            let end = self.index_of(&verdict.id).unwrap_or_default();
            if target >= end {
                return Some(format!("step {} loops back to {loop_to}, which does not come before it", verdict.id));
            }
            if target > first_at {
                return Some(format!(
                    "step {} loops back to {loop_to}, which comes after verdict step {}; a verdict step's loop must \
                     run every earlier verdict step again",
                    verdict.id, first.id
                ));
            }
            let looped = &self.steps[target..=end];
            // A later round finds a fixed file already written and would skip the step.
            if let Some(fixed) = looped.iter().find(|st| !st.per_round()) {
                return Some(format!("step {} is in the review loop, so its handoff file needs {{n}}", fixed.id));
            }
            // The verdict step's own edits precede the findings it sends back, so a step before it must answer them.
            (!self.steps[target..end].iter().any(|st| st.edits))
                .then(|| format!("step {} loops back to {loop_to}, but no step in that loop edits", verdict.id))
        });
        if problem.is_some() {
            return problem;
        }
        let last_at = self.verdict_steps().next_back().and_then(|last| self.index_of(&last.id)).unwrap_or_default();
        let between = self.steps[first_at..last_at].iter().find(|st| st.edits || st.loop_to.is_none())?;
        let at = self.index_of(&between.id).unwrap_or_default();
        // An editing verdict step is its own "before": it judges the round ahead of its edits.
        let next = self.steps[at + 1..].iter().find(|st| st.loop_to.is_some()).unwrap_or(first);
        let before = self.steps[..=at].iter().rev().find(|st| st.loop_to.is_some()).unwrap_or(first);
        Some(if between.edits {
            format!(
                "step {} edits between verdict steps {} and {}, so {} would not judge its change",
                between.id, before.id, next.id, before.id
            )
        } else {
            format!(
                "step {} runs between verdict steps {} and {}, so a round that {} sends back would skip it",
                between.id, before.id, next.id, before.id
            )
        })
    }

    fn index_of(&self, step_id: &str) -> Option<usize> {
        self.steps.iter().position(|st| st.id == step_id)
    }

    /// Each per-step path placeholder, with its prefix and the step whose file it names, in step order.
    pub fn path_placeholders(&self) -> Vec<(String, &'static str, &Step)> {
        self.steps.iter().flat_map(|st| path_names(&st.id).map(move |(name, pre)| (name, pre, st))).collect()
    }

    /// The step of that id; None for an id the workflow has no step of.
    pub fn step(&self, step_id: &str) -> Option<&Step> {
        self.steps.iter().find(|st| st.id == step_id)
    }

    /// The step after the one of that id; None after the last, or for an id the workflow has no step of.
    pub fn after(&self, step_id: &str) -> Option<&Step> {
        self.steps.get(self.index_of(step_id)? + 1)
    }

    /// The roles whose agents a run in phase may still start: those of the steps from the phase's on, and of every
    /// step a verdict step among them can loop back to, with the steps between. The quality phase is the gated step's;
    /// the phases past_the_steps start none; a phase the workflow has no step of gives every role, as a
    /// run there has not shown which steps are behind it.
    pub fn roles_from(&self, phase: &str) -> BTreeSet<&str> {
        let at = match phase {
            phase if past_the_steps(phase) => Some(self.steps.len()),
            QUALITY => self.gated().and_then(|gated| self.index_of(&gated.id)),
            step_id => self.index_of(step_id),
        };
        let mut from = at.unwrap_or(0);
        // A loop target before from brings its steps back into reach, and their own loop targets with them.
        while let Some(back) = self.steps[from..]
            .iter()
            .filter_map(|st| self.index_of(st.loop_to.as_deref()?))
            .min()
            .filter(|&back| back < from)
        {
            from = back;
        }
        self.steps[from..].iter().map(|st| st.role.as_str()).collect()
    }

    pub fn first_edit(&self) -> Option<&Step> {
        self.steps.iter().find(|st| st.edits)
    }

    pub fn last_edit(&self) -> Option<&Step> {
        self.steps.iter().rev().find(|st| st.edits)
    }

    /// Every verdict step, a step with loop_to, in the order a round runs them: the first that does not approve ends
    /// the round (Workflow::take_turn). Empty for a workflow without one.
    pub fn verdict_steps(&self) -> impl DoubleEndedIterator<Item = &Step> {
        self.steps.iter().filter(|st| st.loop_to.is_some())
    }

    /// Each verdict step with the path of its file of round n in run_dir, written or not, in the order a round runs
    /// them. A verdict step's file is never quality-gated, so round n has just this one of it.
    pub fn verdict_files(&self, run_dir: &str, n: u32) -> Vec<(&Step, String)> {
        self.verdict_steps().map(|st| (st, st.path(run_dir, n, 0))).collect()
    }

    /// The verdict step whose findings proof_command's proofs back: the first, the code's reviewer, as acceptance
    /// is judged against the requirements, not proven with tests. None for a workflow without a verdict step.
    pub fn proof_step(&self) -> Option<&Step> {
        self.verdict_steps().next()
    }

    /// Whether step is the proof step (proof_step).
    pub fn proves(&self, step: &Step) -> bool {
        self.proof_step().is_some_and(|proof_step| proof_step.id == step.id)
    }

    pub fn gated(&self) -> Option<&Step> {
        self.steps.iter().find(|st| st.quality_gated)
    }

    /// The step whose file is the change's spec, titling its branch and pull request: a first step with a fixed file
    /// that does not edit; None leaves the task.
    pub fn contract(&self) -> Option<&Step> {
        let first = &self.steps[0];
        (!first.edits && !first.per_round()).then_some(first)
    }

    /// The step a run given its spec (run --spec, crate::spec_file) starts at: the one after the contract step.
    /// Errors: the workflow has no contract step, or no step after it.
    pub fn seeded_start(&self) -> Result<&Step, OrchestratorError> {
        let Some(contract) = self.contract() else {
            return Err(OrchestratorError(format!(
                "workflow {} starts with step {}, which edits or writes a file per round; --spec needs a first step \
                 that writes the spec",
                self.name, self.steps[0].id
            )));
        };
        self.after(&contract.id).ok_or_else(|| {
            OrchestratorError(format!(
                "workflow {} has no step after {}, so with --spec it has nothing to do",
                self.name, contract.id
            ))
        })
    }

    /// The step whose file the run ends on: the verdict step of id judge, the one that gave the run's verdict
    /// (RunState::verdicts' last); for judge None, the first verdict step, the only one of a run saved before that
    /// record, or the last step of a workflow without a verdict step. A judge the workflow has no step of reads as
    /// None.
    pub fn result(&self, judge: Option<&str>) -> &Step {
        judge
            .and_then(|id| self.verdict_steps().find(|st| st.id == id))
            .or_else(|| self.verdict_steps().next())
            .unwrap_or(&self.steps[self.steps.len() - 1])
    }

    pub fn models(&self) -> &IndexMap<String, String> {
        &self.settings.models
    }

    pub fn agents(&self) -> &IndexMap<String, String> {
        &self.settings.agents
    }

    pub fn description(&self) -> &str {
        &self.settings.description
    }

    pub fn max_files(&self) -> i64 {
        self.settings.max_files
    }

    pub fn max_lines(&self) -> i64 {
        self.settings.max_lines
    }

    pub fn proof_command(&self) -> Option<&str> {
        self.settings.proof_command.as_deref()
    }

    pub fn watch_pr(&self) -> bool {
        self.settings.watch_pr
    }

    pub fn answer_reviews(&self) -> bool {
        self.settings.answer_reviews
    }

    pub fn review_bots(&self) -> &[String] {
        &self.settings.review_bots
    }
}

/// What stops the step's file from being read as a template (crate::prompts::template) using {n} alone, or its prompts
/// from being read as templates whose placeholders are all of known: None for nothing.
fn template_problem(step: &Step, known: &BTreeSet<&str>) -> Option<String> {
    match placeholders(&step.file) {
        Err(e) => return Some(format!("file: {e}")),
        Ok(names) if names.iter().any(|name| name != "n") => {
            return Some(format!("handoff file {} may use only {{n}}", step.file));
        }
        Ok(_) => {}
    }
    let empty = |name: &str| known.contains(name).then(String::new);
    step.templates().into_iter().find_map(|(key, template)| fill(template, &empty).err().map(|e| format!("{key}: {e}")))
}

/// What makes the step's handoff file, filled in, no plain name of the step's own: None for nothing.
fn file_name_problem(step: &Step) -> Option<String> {
    let name = step.name(1, 0);
    if name.contains('/') || matches!(name.as_str(), "" | "." | "..") || is_run_file(&name) {
        return Some(format!(
            "handoff file {} must be a plain file name, and not {STATE_FILE}, {SUMMARY_FILE}, {METRICS_FILE}, \
             quality-*, locked-* or proofs-*, which the run writes itself",
            step.file
        ));
    }
    None
}

/// The shortest name that files of both steps can have, or None.
fn shared_step_name(st: &Step, other: &Step) -> Option<String> {
    for a in st.name_forms() {
        for b in other.name_forms() {
            if let Some(name) = shared_name(&a, &b) {
                return Some(name);
            }
        }
    }
    None
}

/// A state of shared_name's automaton for one token list: the position in it, and whether inside a number.
type TokenState = (usize, bool);

/// The shortest name that both token lists give, or None when they share none; of the shortest, the first in
/// character order.
///
/// Each list is matched by a small automaton whose states are (position, inside a number), a number being
/// [1-9][0-9]*, as rounds are. A breadth-first walk over pairs of state sets, one character at a time, finds a name
/// both accept, so the answer is exact: no sampling of rounds. The one approximation is a template that repeats {n},
/// whose numbers are taken as independent; it can only reject more.
fn shared_name(a: &[Option<char>], b: &[Option<char>]) -> Option<String> {
    let mut alphabet: BTreeSet<char> = a.iter().chain(b).flatten().copied().collect();
    alphabet.extend('0'..='9');
    let start = token_closure(BTreeSet::from([(0, false)]));
    let start = (start.clone(), start);
    // Each pair of state sets reached, with the name that first reached it.
    let mut reached: HashMap<(BTreeSet<TokenState>, BTreeSet<TokenState>), String> = HashMap::new();
    reached.insert(start.clone(), String::new());
    let mut queue = VecDeque::from([start]);
    while let Some(pair) = queue.pop_front() {
        let name = reached[&pair].clone();
        if pair.0.contains(&(a.len(), false)) && pair.1.contains(&(b.len(), false)) {
            return Some(name);
        }
        for &c in &alphabet {
            let next = (token_advance(&pair.0, a, c), token_advance(&pair.1, b, c));
            if !next.0.is_empty() && !next.1.is_empty() && !reached.contains_key(&next) {
                reached.insert(next.clone(), format!("{name}{c}"));
                queue.push_back(next);
            }
        }
    }
    None
}

/// The states, with each number also ended: one may end after any digit.
fn token_closure(states: BTreeSet<TokenState>) -> BTreeSet<TokenState> {
    let ended: Vec<TokenState> = states.iter().filter(|(_, inside)| *inside).map(|(i, _)| (i + 1, false)).collect();
    states.into_iter().chain(ended).collect()
}

fn token_advance(states: &BTreeSet<TokenState>, tokens: &[Option<char>], c: char) -> BTreeSet<TokenState> {
    token_closure(states.iter().filter_map(|&state| token_step(state, tokens, c)).collect())
}

/// Where one state goes on the character c, or None when c ends it.
fn token_step((i, inside): TokenState, tokens: &[Option<char>], c: char) -> Option<TokenState> {
    if inside {
        return c.is_ascii_digit().then_some((i, true));
    }
    match tokens.get(i)? {
        // A number starts with a digit other than 0.
        None => ('1'..='9').contains(&c).then_some((i, true)),
        Some(t) => (*t == c).then_some((i + 1, false)),
    }
}

/// The default workflow, its steps worded by prompts: Spec Collector -> Builder <-> Reviewer.
pub fn default_workflow(prompts: &Prompts) -> Pipeline {
    let text = |p: Prompt| prompts.text(p).to_string();
    let mut spec = Step::new("spec", "spec", "spec.md", &text(Prompt::SpecPrompt));
    spec.human_paced = true;
    let mut build = Step::new("build", "build", "build-{n}.md", &text(Prompt::BuildPrompt));
    build.again = Some(text(Prompt::FixPrompt));
    build.fresh_note = Some(text(Prompt::RebuildNote));
    build.fresh_repeats_again = true;
    build.edits = true;
    build.quality_gated = true;
    let mut review = Step::new("review", "review", "review-{n}.md", &text(Prompt::ReviewPrompt));
    review.again = Some(text(Prompt::RecheckPrompt));
    review.fresh_note = Some(text(Prompt::RereviewNote));
    review.loop_to = Some("build".to_string());
    let roles = ROLE_LABELS.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    Pipeline::new("default", roles, vec![spec, build, review]).expect("the default workflow is valid with any prompts")
}

/// The default workflow worded by the built-in prompts.
pub static DEFAULT_WORKFLOW: LazyLock<Pipeline> = LazyLock::new(|| default_workflow(&Prompts::default()));

/// The workflow's steps in order, e.g. spec -> build -> review (back to build).
pub fn workflow_shape(p: &Pipeline) -> String {
    p.steps()
        .iter()
        .map(|st| match &st.loop_to {
            Some(target) => format!("{} (back to {target})", st.id),
            None => st.id.clone(),
        })
        .collect::<Vec<_>>()
        .join(" -> ")
}

#[cfg(test)]
mod tests;
