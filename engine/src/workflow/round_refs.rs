//! Round snapshots: the work dir as each round's last editing turn left it, kept as a local ref, so the desktop app's
//! Changes tab can show each round's own change (crate::serve::changes). The run itself never reads them.

use super::Workflow;

impl Workflow<'_> {
    /// Save the work dir as round n's snapshot under RunState::round_ref(n), replacing what an earlier editing turn of
    /// round n saved there, so the ref ends up holding the work dir as the round's last editing turn left it. Its
    /// parent is round n−1's snapshot, or base for round 1 or where round n−1 has none. Nothing for a run with no
    /// base. The work dir's index, HEAD and branch stay as they are (Host::store_snapshot).
    ///
    /// A failure is only logged: the snapshot is a view for the human, which the run never waits on.
    pub(super) fn save_round(&self, n: u32) {
        let s = &self.state;
        let Some(base) = s.base.as_deref().filter(|b| !b.is_empty()) else { return };
        let (work_dir, git_ref) = (s.work_dir(), s.round_ref(n));
        let saved = || {
            let before = s.round_ref(n.saturating_sub(1));
            let parent = match n > 1 && self.host.refs(work_dir, &before)?.contains(&before) {
                true => before,
                false => base.to_string(),
            };
            self.host.store_snapshot(work_dir, &parent, &git_ref, &format!("round {n} of run {}", s.run_id))
        };
        if let Err(e) = saved() {
            self.human.log(&format!("could not save round {n}'s snapshot as {git_ref}; the run goes on: {e}"));
        }
    }
}
