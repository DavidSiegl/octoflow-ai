//! Locked files (Step::locks): the locking step's files held as it left them, restored after every other editing
//! turn that changes them, and each verdict step told what was restored.

use std::collections::BTreeSet;

use indexmap::IndexMap;

use super::step_prompt::RunView;
use super::{Outcome, Stopped, Workflow};
use crate::error::OrchestratorError;
use crate::json::Object;
use crate::paths::{file_name, split_extension};
use crate::pipeline::Step;
use crate::prompts::Prompt;
use crate::run_refs::shared_with;
use crate::state::Restored;

impl Workflow<'_> {
    /// After the editing step's turn in round n: restore the files other steps locked that the turn changed, then lock
    /// the step's own files if it locks them: those that differ from where the run's work starts
    /// (RunState::work_start). So never one that only commits from before the work changed, but for a run whose start
    /// commit a resume moved to its base (Workflow::take_owed_base): there, the files that commits of the interview
    /// changed are locked too. A resume before the run moves on does it again, harmlessly.
    ///
    /// Errors: git fails, saving fails, or the step locks before the run has a base, which goto rules out.
    pub(super) fn hold_locks(&mut self, step: &Step, n: u32) -> Outcome<()> {
        let file = format!("locked-{}.diff", split_extension(file_name(&self.view().own_path(step, n))).0);
        let saved = self.state.restored.iter().find(|r| r.file == file).cloned();
        let record = match saved {
            Some(record) => Some(record),
            None => self.locked_changes(step, n, &file)?,
        };
        let work_dir = self.state.work_dir().to_string();
        // A saved record is restored again: an orchestrator may have stopped before or while restoring it.
        for (locker, paths) in record.iter().flat_map(|r| r.paths.iter()) {
            self.host.restore(&work_dir, &self.state.lock_ref(locker), paths)?;
            self.human.log(&format!(
                "[{}] restored {}, which step {locker} locked; the changes are in {file}",
                step.role,
                paths.join(", ")
            ));
        }
        if step.locks {
            let Some(start) = self.state.work_start().map(str::to_string) else {
                return Err(Stopped::Failed(OrchestratorError("a lock before the run has a base".into())));
            };
            let locked = self.host.lock(&work_dir, &start, &self.state.lock_ref(&step.id))?;
            let count = locked.len();
            self.state.locked.insert(step.id.clone(), locked);
            self.save()?;
            self.human.log(&format!("[{}] locked {count} files for the steps after it", step.role));
        }
        Ok(())
    }

    /// The record of what the step's turn in round n changed in other steps' locked files, saved with its diff
    /// written to file in the run directory; None when it changed none of them.
    fn locked_changes(&mut self, step: &Step, n: u32, file: &str) -> Outcome<Option<Restored>> {
        let s = &self.state;
        let mut paths = IndexMap::new();
        let mut diffs = String::new();
        for (locker, locked) in s.locked.iter().filter(|(locker, _)| **locker != step.id) {
            let (differ, diff) = self.host.locked_changes(s.work_dir(), &s.lock_ref(locker), locked)?;
            if !differ.is_empty() {
                paths.insert(locker.clone(), differ);
                diffs.push_str(&diff);
            }
        }
        if paths.is_empty() {
            return Ok(None);
        }
        self.host.write(&format!("{}/{file}", s.dir()), &diffs, false)?;
        let record = Restored { round: n, file: file.to_string(), paths, unknown: Object::new() };
        self.state.restored.push(record.clone());
        self.save()?;
        Ok(Some(record))
    }

    /// At the run's end in done, delete the refs of its locked files, unless another run shares them (shared_with),
    /// which is logged; a failure is only logged too. Its rounds' snapshots stay, for the Changes tab, until the run is
    /// closed (RunState::refs_prefix).
    pub(super) fn clean_up_locks(&self) {
        let s = &self.state;
        if s.locked.is_empty() {
            return;
        }
        let prefix = s.locks_prefix();
        let deleted = shared_with(self.host, &s.cwd, s, &[]).and_then(|shared| match shared {
            Some(why) => {
                self.human.log(&format!("kept the refs under {prefix}: {why}"));
                Ok(())
            }
            None => self.host.delete_refs(&s.cwd, &prefix).map(drop),
        });
        if let Err(e) = deleted {
            self.human.log(&format!("could not delete the refs under {prefix}: {e}"));
        }
    }
}

/// What a run's records say of the locked files restored.
impl RunView<'_> {
    /// What a verdict step hears of the locked files restored in round n: LOCKED_NOTE after a blank line; "" when
    /// none was. Errors: the prompt cannot be filled in.
    pub(super) fn locks_note(&self, n: u32) -> Result<String, OrchestratorError> {
        let records: Vec<&Restored> = self.state.restored.iter().filter(|r| r.round == n).collect();
        if records.is_empty() {
            return Ok(String::new());
        }
        let paths: BTreeSet<&str> =
            records.iter().flat_map(|r| r.paths.values().flatten().map(String::as_str)).collect();
        let lockers: BTreeSet<&str> = records.iter().flat_map(|r| r.paths.keys().map(String::as_str)).collect();
        let paths: Vec<String> = paths.iter().map(|p| format!("`{p}`")).collect();
        let dir = self.state.dir();
        let diff_paths: Vec<String> = records.iter().map(|r| format!("{dir}/{}", r.file)).collect();
        let lockers: Vec<&str> = lockers.into_iter().collect();
        let note = self.prompts.fill(
            Prompt::LockedNote,
            &[("paths", &paths.join(", ")), ("steps", &lockers.join(", ")), ("diff_paths", &diff_paths.join(", "))],
        )?;
        Ok(format!("\n\n{note}"))
    }
}
