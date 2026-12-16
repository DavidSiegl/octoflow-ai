//! What a run changed, as /changes and /changes/file give it to the desktop app's Changes tab: the files of the
//! run's whole change or of one round's, and one file's unified diff. Which change that is, is RunChange's to say. Nothing here moves a
//! ref or uses the work dir's index, so a Builder running git in the same work dir at the same time is not disturbed;
//! the only things written are git objects (Host::tree_snapshot).

use serde_json::Value;

use crate::error::OrchestratorError;
use crate::host::{git_diff, is_commit_id, Host, DEFAULT_TIMEOUT, TAIL_MAX_BYTES};
use crate::json::object;
use crate::state::{rounds_prefix, RunState};

/// The most bytes of a file's diff /changes/file gives; a longer diff is cut at the last line end within them.
pub const DIFF_MAX_BYTES: usize = TAIL_MAX_BYTES;

/// Which of a run's changes a client asks for (`?source=`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// The run's whole change.
    Run,
    /// Round k's own change, k from 1: from its snapshot's parent, round k−1's snapshot or base, to its snapshot
    /// (RunState::round_ref).
    Round(u32),
}

impl Source {
    /// The source `?source=` names: `run`, or `round:<k>` for a k from 1 up. Errors: why anything else is no source.
    pub fn of(asked: &str) -> Result<Source, String> {
        if asked == "run" {
            return Ok(Source::Run);
        }
        let round = asked.strip_prefix("round:").and_then(|k| k.parse::<u32>().ok()).filter(|&k| k > 0);
        round.map(Source::Round).ok_or_else(|| format!("source must be run or round:<k>, not {asked:?}"))
    }
}

/// The change a run's Changes tab shows. Of the whole run, picked in the spec's order: the work dir while it exists,
/// else the branch while it exists, else none (Gone); of a round, its snapshot's. NoBase for a run with no base, in a
/// project that is not a git repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunChange {
    /// The change from one git object to another, both fixed, so that a later diff of the same change sees the same
    /// files whatever the Builder does meanwhile. Both are in the project's repository, which a worktree shares its
    /// objects with, so the change can be diffed there after the work dir is gone.
    Shown {
        /// What the change was read from.
        side: Side,
        /// The commit the change starts at: the comparison point (comparison_point), or for a branch where it forks
        /// from that; for a round, its snapshot's parent.
        from: String,
        /// A tree of the work dir, the branch's commit, or the round's snapshot.
        to: String,
        /// The files the change touches, in git's order.
        files: Vec<Changed>,
    },
    /// Neither the work dir nor the branch is on this computer any more.
    Gone,
    /// The run has no base, so no change to show.
    NoBase,
}

/// Where a RunChange::Shown was read from, as /changes names it in `source`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    /// The work dir's tree as committing it would hold it, untracked files included and ignored ones not.
    Worktree,
    /// `base...branch`: the branch's commits since it left base.
    Branch,
    /// A round's snapshot against the one before it, or base.
    Round,
}

/// One file a change touches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    /// Its path in the change, relative to the repository's top level; for a deleted file, where it was.
    pub path: String,
    /// Where a renamed file was; None for any other.
    pub old_path: Option<String>,
    /// What the change did to it.
    pub status: Status,
    /// Lines added; 0 for a binary file.
    pub added: u64,
    /// Lines removed; 0 for a binary file.
    pub removed: u64,
    /// True for a file git takes for binary, whose lines it does not count.
    pub binary: bool,
}

/// What a change did to a file, as `git diff --name-status -M` says; a change of type (a file become a link) counts
/// as Modified.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Added,
    Modified,
    Deleted,
    Renamed,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Status::Added => "added",
            Status::Modified => "modified",
            Status::Deleted => "deleted",
            Status::Renamed => "renamed",
        }
    }
}

impl RunChange {
    /// The change of run, a run of the project at project (its absolute directory), that source names, as the
    /// Changes tab shows it. Writes git objects, a tree of the work dir and its untracked files' blobs, and nothing
    /// else. Errors: run's base or merged base is not a full commit id, as no engine saves (it is never given to git
    /// then); a round with no snapshot (saved_rounds), or whose snapshot has no parent; git or the host fails, as
    /// Host::tree_snapshot does on a nested repository without a commit.
    pub fn of<H: Host + ?Sized>(
        host: &H,
        project: &str,
        run: &RunState,
        source: Source,
    ) -> Result<RunChange, OrchestratorError> {
        let Some(base) = run.base.as_deref().filter(|b| !b.is_empty()) else {
            return Ok(RunChange::NoBase);
        };
        // Held to a commit id, as it goes to git as a revision, where text such as `--output=<path>` is an option.
        if !is_commit_id(base) {
            return Err(OrchestratorError(format!("run {}'s base {base:?} is not a commit id", run.run_id)));
        }
        if let Source::Round(k) = source {
            return round_change(host, project, run, k);
        }
        let point = comparison_point(host, project, run, base)?;
        if let Some(tree) = work_dir_tree(host, run)? {
            // The tree is what committing the work dir would hold, a merge in progress included (git merge-base takes
            // HEAD and MERGE_HEAD as the merge commit they would make): read from where that commit forks from point,
            // so a checkout that lacks point, as an in-place run's base branch after publish merged a newer base, or a
            // conflict round whose merge was aborted, does not list point's own changes, reversed.
            let work_dir = run.work_dir();
            let heads: Vec<String> =
                [host.git_head(work_dir)?, answer(host, work_dir, &["rev-parse", "-q", "--verify", "MERGE_HEAD"])?]
                    .into_iter()
                    .flatten()
                    .collect();
            let from = fork_point(host, project, point, &heads)?;
            return shown(host, Side::Worktree, project, from, tree);
        }
        let Some(branch) = run.branch.as_deref() else { return Ok(RunChange::Gone) };
        let Some(tip) = host.branch_commit(project, branch)? else { return Ok(RunChange::Gone) };
        // point...branch: from where the branch forks from point, also for a branch rewritten off it.
        let from = fork_point(host, project, point, std::slice::from_ref(&tip))?;
        shown(host, Side::Branch, project, from, tip)
    }

    /// The JSON /changes answers with, rounds the numbers of the run's saved rounds (saved_rounds) under
    /// "rounds" in each: {"source", "files"}, source "worktree", "branch" or "round", each file {"path",
    /// "old_path"?, "status", "added", "removed", "binary"} with no counts for a binary one; {"gone": true}; or
    /// {"source": "none", "files": []}.
    pub fn to_json(&self, rounds: &[u32]) -> Value {
        let mut fields = match self {
            RunChange::Shown { side, files, .. } => {
                let source = match side {
                    Side::Worktree => "worktree",
                    Side::Branch => "branch",
                    Side::Round => "round",
                };
                let files = files.iter().map(Changed::to_json).collect();
                vec![("source", Value::from(source)), ("files", Value::Array(files))]
            }
            RunChange::Gone => vec![("gone", Value::from(true))],
            RunChange::NoBase => vec![("source", Value::from("none")), ("files", Value::Array(vec![]))],
        };
        fields.push(("rounds", Value::from(rounds.to_vec())));
        Value::Object(object(fields))
    }

    /// The file of the change at path, as files lists it; None when the change lists no file there, which is every
    /// path for Gone and NoBase.
    pub fn file(&self, path: &str) -> Option<&Changed> {
        match self {
            RunChange::Shown { files, .. } => files.iter().find(|f| f.path == path),
            RunChange::Gone | RunChange::NoBase => None,
        }
    }

    /// The unified diff of file, one of this change's files (RunChange::file), as git prints it with a/ and b/
    /// prefixes whatever the user's config, its bytes that are not UTF-8 replaced, and whether it was cut: a diff
    /// longer than DIFF_MAX_BYTES is cut after its last line end within them. Errors: git fails; None of a change that
    /// lists no files. project is the directory RunChange::of was given.
    pub fn diff<H: Host + ?Sized>(
        &self,
        host: &H,
        project: &str,
        file: &Changed,
    ) -> Result<Option<Diff>, OrchestratorError> {
        let RunChange::Shown { from, to, .. } = self else { return Ok(None) };
        // Both paths of a rename, so that -M pairs them as the listing did.
        let pathspecs: Vec<String> =
            file.old_path.iter().chain([&file.path]).map(|p| format!(":(top,literal){p}")).collect();
        let mut args = vec![
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "-M",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            from.as_str(),
            to.as_str(),
            "--",
        ];
        args.extend(pathspecs.iter().map(String::as_str));
        let out = git_diff(host, project, &args)?;
        Ok(Some(Diff::cut(&out)))
    }
}

/// One file's diff as /changes/file gives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diff {
    /// The unified diff, whole or cut after a line end.
    pub text: String,
    /// True when text is only the diff's first lines, its first DIFF_MAX_BYTES bytes at most.
    pub cut: bool,
}

impl Diff {
    /// git's output, cut as RunChange::diff says.
    fn cut(out: &[u8]) -> Diff {
        if out.len() <= DIFF_MAX_BYTES {
            return Diff { text: String::from_utf8_lossy(out).into_owned(), cut: false };
        }
        // A single line longer than the cap leaves no whole line: nothing of it is given then.
        let end = out[..DIFF_MAX_BYTES].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        Diff { text: String::from_utf8_lossy(&out[..end]).into_owned(), cut: true }
    }
}

impl Changed {
    fn to_json(&self) -> Value {
        let mut fields = vec![("path", Value::from(self.path.as_str()))];
        if let Some(old) = &self.old_path {
            fields.push(("old_path", Value::from(old.as_str())));
        }
        fields.push(("status", Value::from(self.status.name())));
        if !self.binary {
            fields.extend([("added", Value::from(self.added)), ("removed", Value::from(self.removed))]);
        }
        fields.push(("binary", Value::from(self.binary)));
        Value::Object(object(fields))
    }
}

/// The numbers of run's saved rounds, ascending: those with a snapshot under rounds_prefix in project's
/// repository (Workflow::save_round). None for a run with no base, whose project may be no git repository. Errors:
/// git fails.
pub fn saved_rounds<H: Host + ?Sized>(host: &H, project: &str, run: &RunState) -> Result<Vec<u32>, OrchestratorError> {
    if run.base.as_deref().is_none_or(str::is_empty) {
        return Ok(vec![]);
    }
    let prefix = rounds_prefix(&run.run_id);
    let mut rounds: Vec<u32> =
        host.refs(project, &prefix)?.iter().filter_map(|r| r.strip_prefix(&prefix)?.parse().ok()).collect();
    rounds.sort_unstable();
    Ok(rounds)
}

/// The RunChange::Shown of round k of run: from its snapshot's parent to its snapshot, both as commit ids, so a
/// snapshot a resumed round replaces later does not change what a diff of this change shows. Errors: round k has no
/// snapshot, naming it; the snapshot has no parent, as none save_round makes; git fails.
fn round_change<H: Host + ?Sized>(
    host: &H,
    project: &str,
    run: &RunState,
    k: u32,
) -> Result<RunChange, OrchestratorError> {
    let git_ref = run.round_ref(k);
    let commit = |rev: &str| answer(host, project, &["rev-parse", "-q", "--verify", &format!("{rev}^{{commit}}")]);
    let Some(to) = commit(&git_ref)? else {
        return Err(OrchestratorError(format!("run {} has no snapshot of round {k}", run.run_id)));
    };
    let Some(from) = commit(&format!("{to}^1"))? else {
        return Err(OrchestratorError(format!("run {}'s snapshot of round {k}, {to}, has no parent", run.run_id)));
    };
    shown(host, Side::Round, project, from, to)
}

/// A tree of run's work dir (Host::tree_snapshot) while the run's own work dir is there; None when it is not. A
/// worktree is the run's only while its `.git` file is there: a directory left without one, by a `git worktree
/// remove` that failed partway or a cleanup by hand, sits inside the project's work tree, where git would take the
/// whole project checkout for it. One whose `.git` points to a worktree git forgot is in no repository (None too).
fn work_dir_tree<H: Host + ?Sized>(host: &H, run: &RunState) -> Result<Option<String>, OrchestratorError> {
    let work_dir = run.work_dir();
    let there = match run.worktree {
        Some(_) => host.exists(&format!("{work_dir}/.git"))?,
        None => host.exists(work_dir)?,
    };
    if !there {
        return Ok(None);
    }
    host.tree_snapshot(work_dir)
}

/// The commit run's change is compared with: the base publish last merged into the run (RunState::merged_base), so
/// the base's own changes are not taken for the run's; but base when base descends from it, as a watch conflict round
/// moves base forward before its merge, whose tree then holds the newer base already (Workflow::conflict_prompt); and
/// base for a run with none saved. Errors: the saved merged base is not a commit id, as no engine saves (it is never
/// given to git then); git fails.
fn comparison_point<H: Host + ?Sized>(
    host: &H,
    project: &str,
    run: &RunState,
    base: &str,
) -> Result<String, OrchestratorError> {
    let Some(merged) = run.merged_base.as_deref() else { return Ok(base.to_string()) };
    // Held to a commit id, as base is (RunChange::of).
    if !is_commit_id(merged) {
        return Err(OrchestratorError(format!("run {}'s merged base {merged:?} is not a commit id", run.run_id)));
    }
    if host.is_ancestor(project, merged, base)? {
        return Ok(base.to_string());
    }
    Ok(merged.to_string())
}

/// Where commits, one commit or the merge commit of several that git merge-base supposes, fork from point (a commit
/// id), as merge-base in project gives it: point itself when they hold it. point when there are no commits, as for an
/// unborn HEAD, or they share no history with it. Errors: git fails.
fn fork_point<H: Host + ?Sized>(
    host: &H,
    project: &str,
    point: String,
    commits: &[String],
) -> Result<String, OrchestratorError> {
    if commits.is_empty() {
        return Ok(point);
    }
    let mut args = vec!["merge-base", point.as_str()];
    args.extend(commits.iter().map(String::as_str));
    Ok(answer(host, project, &args)?.unwrap_or(point))
}

/// What git args printed in cwd, trimmed; None when git exits 1, which is how `rev-parse -q --verify` and
/// `merge-base` say there is no such commit. Errors: git cannot run, or exits with another status.
fn answer<H: Host + ?Sized>(host: &H, cwd: &str, args: &[&str]) -> Result<Option<String>, OrchestratorError> {
    let proc = host.git_run(cwd, args, DEFAULT_TIMEOUT)?;
    match proc.status {
        0 => Ok(Some(proc.stdout.trim().to_string())),
        1 => Ok(None),
        status => {
            Err(OrchestratorError(format!("git {} in {cwd} exited {status}: {}", args.join(" "), proc.stderr.trim())))
        }
    }
}

/// The RunChange::Shown of the change from from to to, diffed in git_dir, a directory of the project's repository.
fn shown<H: Host + ?Sized>(
    host: &H,
    side: Side,
    git_dir: &str,
    from: String,
    to: String,
) -> Result<RunChange, OrchestratorError> {
    let statuses = name_status(&git_diff(host, git_dir, &["--name-status", "-z", "-M", "--no-ext-diff", &from, &to])?)?;
    let counts = host.changed_line_counts(git_dir, &from, &to)?;
    let files = statuses
        .into_iter()
        .map(|(status, old_path, path)| {
            // numstat names a deleted file by the path it had, as name-status does.
            let count = counts.iter().find(|c| c.path == path);
            Changed {
                path,
                old_path,
                status,
                added: count.map_or(0, |c| c.added),
                removed: count.map_or(0, |c| c.removed),
                binary: count.is_some_and(|c| c.binary),
            }
        })
        .collect();
    Ok(RunChange::Shown { side, from, to, files })
}

/// What `git diff --name-status -z -M` printed, as (status, old path for a rename, path). Errors: it is not git's,
/// or names a path that is not UTF-8.
fn name_status(out: &[u8]) -> Result<Vec<(Status, Option<String>, String)>, OrchestratorError> {
    let bad = || OrchestratorError(format!("git diff --name-status printed {:?}", String::from_utf8_lossy(out)));
    let utf8 = |field: &[u8]| String::from_utf8(field.to_vec()).map_err(|_| bad());
    let mut fields = out.split(|&b| b == 0).filter(|f| !f.is_empty());
    let mut listed = vec![];
    while let Some(letter) = fields.next() {
        let mut path = || fields.next().ok_or_else(bad).and_then(utf8);
        // R and C carry a similarity score after the letter, as R100.
        let entry = match letter.first() {
            Some(b'A') => (Status::Added, None, path()?),
            Some(b'M' | b'T') => (Status::Modified, None, path()?),
            Some(b'D') => (Status::Deleted, None, path()?),
            Some(b'R') => {
                let old = path()?;
                (Status::Renamed, Some(old), path()?)
            }
            // -M finds no copies; a copy would leave its source as it was, so it reads as the new file added.
            Some(b'C') => {
                path()?;
                (Status::Added, None, path()?)
            }
            _ => return Err(bad()),
        };
        listed.push(entry);
    }
    Ok(listed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_status_reads_each_status_and_a_rename_s_two_paths() {
        let out = b"M\0a.py\0A\0new.py\0D\0gone.py\0R100\0old.py\0sub/new name.py\0T\0link\0";
        assert_eq!(
            name_status(out).unwrap(),
            [
                (Status::Modified, None, "a.py".to_string()),
                (Status::Added, None, "new.py".to_string()),
                (Status::Deleted, None, "gone.py".to_string()),
                (Status::Renamed, Some("old.py".to_string()), "sub/new name.py".to_string()),
                (Status::Modified, None, "link".to_string()),
            ]
        );
        for out in [&b"X\0a\0"[..], b"R100\0old\0", b"M\0"] {
            assert!(name_status(out).is_err(), "{out:?}");
        }
    }

    #[test]
    fn a_source_is_run_or_a_round_from_1() {
        assert_eq!(Source::of("run"), Ok(Source::Run));
        assert_eq!(Source::of("round:1"), Ok(Source::Round(1)));
        assert_eq!(Source::of("round:12"), Ok(Source::Round(12)));
        for asked in ["", "round:0", "round:x", "round:-1", "runs"] {
            assert!(Source::of(asked).is_err(), "{asked}");
        }
    }
}
