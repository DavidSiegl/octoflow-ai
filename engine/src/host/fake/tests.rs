//! FakeHost plays what the Workflow tests ask of it, with Host's own steps running on its git.

use super::*;
use crate::host::{git_status, GhError, PullRequest, PushError, PushTo, UpstreamMerge, PUSH_SCANS};

/// What host's origin has, at the URLs it has now.
fn published(host: &FakeHost) -> Published {
    host.published("/proj", "HEAD", &host.origin_urls("/proj").unwrap().unwrap()).unwrap()
}

fn proj(name: &str) -> String {
    format!("/proj/{name}")
}

#[test]
fn files_written_outside_the_run_directory_are_changes() {
    let host = FakeHost::default();
    host.write(&proj("app.py"), "x", false).unwrap();
    host.write(&proj(".octoflow-ai/runs/r/state.json"), "{}", true).unwrap();
    host.write(&proj(&format!("{WORKTREES_DIR}/a1/f.py")), "y", false).unwrap();
    let s = host.state();
    assert_eq!(s.writes.len(), 3);
    assert_eq!(s.mtime_kept, [proj(".octoflow-ai/runs/r/state.json")]);
    let changed: Vec<&String> = s.changed.iter().collect();
    assert_eq!(changed, [&proj(&format!("{WORKTREES_DIR}/a1/f.py")), &proj("app.py")]);
    drop(s);
    assert_eq!(git_status(&host, &proj("")).unwrap().lines().count(), 2);
    host.git("/proj", &["commit", "--quiet", "-m", "x", "-m", "note"]).unwrap();
    assert!(host.state().changed.is_empty());
    assert_eq!(host.git_head("/proj").unwrap(), Some(commit_on(BASE_COMMIT)));
}

#[test]
fn the_host_s_clock_is_far_from_the_workflow_s() {
    let host = FakeHost::default();
    assert_eq!(host.now().unwrap(), HOST_EPOCH);
    let clock = Rc::new(FakeClock::default());
    host.state().clock = Some(Rc::clone(&clock));
    clock.set(42.9);
    assert_eq!(host.now().unwrap(), HOST_EPOCH + 42);
    host.write("/proj/review-1.md", "x", false).unwrap();
    clock.set(50.0);
    assert_eq!(host.mtime("/proj/review-1.md").unwrap(), HOST_EPOCH + 42);
    assert_eq!(host.mtime("/proj/never-written.md").unwrap(), HOST_EPOCH + 50);
    host.rename("/proj/review-1.md", "/proj/review-1.rejected.md").unwrap();
    assert_eq!(host.read("/proj/review-1.md").unwrap(), None);
    assert_eq!(host.mtime("/proj/review-1.rejected.md").unwrap(), HOST_EPOCH + 42);
    host.delete("/proj/review-1.rejected.md");
    assert!(host.state().changed.contains("/proj/review-1.rejected.md"));
}

#[test]
fn host_s_fetch_and_fast_forward_run_on_its_git() {
    let host = FakeHost::default();
    host.state().upstream = Some("def456".into());
    host.fast_forward("/proj", "main").unwrap();
    assert_eq!(host.git_head("/proj").unwrap().as_deref(), Some("def456"));
    assert_eq!(
        host.state().git_calls[0],
        ["fetch", "--quiet", "--no-tags", "origin", "+refs/heads/main:refs/remotes/origin/main"]
    );
    host.state().diverged = true;
    let e = host.fast_forward("/proj", "main").unwrap_err();
    assert!(e.0.starts_with("main has diverged from origin/main; reconcile it first."), "{e}");
    host.state().fetch_error = Some("fatal: offline".into());
    let e = host.fetch("/proj", "main").unwrap_err();
    assert_eq!(
        e.0,
        "could not fetch main from origin: git -C /proj fetch --quiet --no-tags origin \
         +refs/heads/main:refs/remotes/origin/main failed: fatal: offline"
    );
}

#[test]
fn a_conflicting_merge_is_aborted_on_the_fake_too() {
    let host = FakeHost::default();
    {
        let mut s = host.state();
        s.upstream = Some("def456".into());
        s.conflicts = vec!["app.py".into()];
    }
    let upstream = host.fetch("/proj", "main").unwrap();
    assert_eq!(
        host.merge_upstream("/proj", "main", &upstream).unwrap(),
        UpstreamMerge { conflicts: vec!["app.py".into()], merged: None }
    );
    let s = host.state();
    assert!(!s.merge_head && s.changed.is_empty());
    drop(s);
    host.state().conflicts.clear();
    assert_eq!(
        host.merge_upstream("/proj", "main", &upstream).unwrap(),
        UpstreamMerge { conflicts: vec![], merged: Some("def456".into()) }
    );
    assert_eq!(host.git_head("/proj").unwrap().as_deref(), Some("merge-def456"));
    assert_eq!(
        host.merge_upstream("/proj", "main", &upstream).unwrap(),
        UpstreamMerge { conflicts: vec![], merged: None }
    );
    host.state().merge_head = true;
    assert!(host.abort_merge("/proj").unwrap());
}

#[test]
fn pushes_scan_first_and_land_on_its_origin() {
    let host = FakeHost::default();
    host.state().branches.insert("orchestrator/x".to_string(), "c1".to_string());
    let published = published(&host);
    host.push_branch(
        "/proj",
        "/proj",
        PushTo { commit: "c1", branch: "orchestrator/x", over: None },
        "abc123",
        "/r/leaks.json",
        &published,
    )
    .unwrap();
    let scan = Scan {
        commit: "c1".into(),
        base: "abc123".into(),
        published: Some(published.clone()),
        report_path: "/r/leaks.json".into(),
    };
    assert_eq!(host.state().scans, [scan]);
    assert_eq!(host.remote_branch_commit("/proj", "orchestrator/x").unwrap().as_deref(), Some("c1"));
    host.state().leaks = vec![Leak {
        rule: "github-pat".into(),
        file: "limiter.py".into(),
        line: 3,
        commit: SCANNED.into(),
        fingerprint: "c0ffee:limiter.py:github-pat:3".into(),
    }];
    host.state().branches.insert("b".to_string(), "c2".to_string());
    let Err(PushError::Leaks(found)) = host.push_branch(
        "/proj",
        "/proj",
        PushTo { commit: "c2", branch: "b", over: None },
        "abc123",
        "/r/leaks.json",
        &published,
    ) else {
        panic!("no leak")
    };
    assert_eq!(found.leaks[0].commit, "c2");
    assert!(host.read("/r/leaks.json").unwrap().unwrap().contains(FAKE_TOKEN));
    assert!(host.remote_branch_commit("/proj", "b").unwrap().is_none());
    host.check_gitleaks(PUSH_SCANS).unwrap();
    host.state().gitleaks_missing = true;
    assert!(host.check_gitleaks(PUSH_SCANS).unwrap_err().0.contains("install gitleaks"));
}

#[test]
fn prune_s_git_steps() {
    let host = FakeHost::default();
    {
        let mut s = host.state();
        s.remote.insert("orchestrator/x".to_string(), "c1".to_string());
        s.tracking.insert("orchestrator/x".into());
        s.branches.insert("orchestrator/x".to_string(), "c0".to_string());
        s.ancestors.insert(("c0".into(), "c1".into()));
        s.ahead.insert("orchestrator/x".into(), 2);
        s.missing_commits.insert("c9".into());
    }
    assert!(host.delete_remote_branch_at("/proj", "orchestrator/x", "c0").unwrap_err().0.contains("stale info"));
    host.delete_remote_branch_at("/proj", "orchestrator/x", "c1").unwrap();
    assert!(host.state().tracking.is_empty() && host.state().remote.keys().eq(["main"]));
    host.state().tracking.insert("orchestrator/y".into());
    host.delete_tracking_ref("/proj", "orchestrator/y").unwrap();
    assert!(host.state().tracking.is_empty());
    assert_eq!(host.branch_commit("/proj", "orchestrator/x").unwrap().as_deref(), Some("c0"));
    assert_eq!(host.branch_commit("/proj", "orchestrator/none").unwrap(), None);
    assert!(host.is_ancestor("/proj", "c0", "c1").unwrap() && !host.is_ancestor("/proj", "c1", "c0").unwrap());
    assert_eq!(host.commits_beyond("/proj", "c1", "orchestrator/x").unwrap(), 2);
    assert!(host.has_commit("/proj", "c1").unwrap() && !host.has_commit("/proj", "c9").unwrap());
    host.delete_branch("/proj", "orchestrator/x").unwrap();
    assert!(host.state().branches.is_empty());
}

#[test]
fn worktrees_see_their_own_branch_and_changes() {
    let host = FakeHost::new(Some("abc123"), "feature");
    let wt = proj(&format!("{WORKTREES_DIR}/a1b2c3"));
    host.add_worktree("/proj", &wt, "abc123").unwrap();
    assert!(host.is_worktree("/proj", &wt).unwrap());
    let branches = host.checked_out_branches("/proj").unwrap();
    assert_eq!(branches.iter().collect::<Vec<_>>(), [(&"feature".to_string(), &vec!["/proj".to_string()])]);
    assert_eq!(host.checked_out_branch(&wt).unwrap(), None);
    host.git(&wt, &["switch", "-c", "orchestrator/x", "origin/main"]).unwrap();
    assert_eq!(host.checked_out_branch(&wt).unwrap().as_deref(), Some("orchestrator/x"));
    host.write(&format!("{wt}/f.py"), "x", false).unwrap();
    host.write("/proj/mine.py", "x", false).unwrap();
    assert_eq!(git_status(&host, &wt).unwrap(), format!("?? {wt}/f.py\n"));
    assert_eq!(git_status(&host, "/proj").unwrap(), "?? /proj/mine.py\n");
    host.git(&wt, &["commit", "--quiet", "-m", "x", "-m", "note"]).unwrap();
    assert_eq!(host.state().changed.len(), 1);
    host.state().remove_error = Some("fatal: contains modified or untracked files".into());
    assert!(host.remove_worktree("/proj", &wt, false).unwrap_err().0.contains("untracked"));
    host.state().remove_error = None;
    host.remove_worktree("/proj", &wt, true).unwrap();
    assert!(!host.is_worktree("/proj", &wt).unwrap());
    assert_eq!(host.git("/proj", &["switch", "--quiet", "main"]).unwrap(), "");
    assert_eq!(host.checked_out_branch("/proj").unwrap().as_deref(), Some("main"));
    assert_eq!(host.git("/proj", &["remote", "get-url", "origin"]).unwrap(), "git@github.com:o/r.git\n");
    host.state().has_origin = false;
    assert_eq!(host.git_run("/proj", &["remote", "get-url", "origin"], 60).unwrap().status, 2);
}

#[test]
fn locked_files_play_on_the_snapshots() {
    let host = FakeHost::default();
    host.write("/proj/tests/test_a.py", "assert f()\n", false).unwrap();
    host.write("/proj/app.py", "tested\n", false).unwrap();
    let locked = host.lock("/proj", "abc123", "refs/orchestrator/a1/locked/tests").unwrap();
    assert_eq!(locked, ["app.py", "tests/test_a.py"]);
    host.write("/proj/app.py", "weakened\n", false).unwrap();
    host.delete("/proj/tests/test_a.py");
    let (differ, diff) = host.locked_changes("/proj", "refs/orchestrator/a1/locked/tests", &locked).unwrap();
    assert_eq!(differ, ["app.py", "tests/test_a.py"]);
    assert_eq!(
        diff,
        "--- app.py: tested\n\n+++ app.py: weakened\n\n--- tests/test_a.py: assert f()\n\n+++ tests/test_a.py: None\n"
    );
    host.restore("/proj", "refs/orchestrator/a1/locked/tests", &differ).unwrap();
    assert_eq!(host.read("/proj/app.py").unwrap().as_deref(), Some("tested\n"));
    assert_eq!(host.read("/proj/tests/test_a.py").unwrap().as_deref(), Some("assert f()\n"));
    assert_eq!(host.state().restores.len(), 1);
    host.write("/proj/new.py", "x", false).unwrap();
    let again = host.lock("/proj", "abc123", "refs/orchestrator/a1/locked/new").unwrap();
    host.delete("/proj/new.py");
    host.write("/proj/new.py", "y", false).unwrap();
    host.restore("/proj", "refs/orchestrator/a1/locked/new", &again).unwrap();
    assert_eq!(host.read("/proj/new.py").unwrap().as_deref(), Some("x"));
    assert_eq!(host.refs("/proj", "refs/orchestrator/a1/").unwrap().len(), 2);
    assert!(host.delete_refs("/proj", "refs/orchestrator/a1/").unwrap());
    assert!(host.state().refs.is_empty());
    assert!(!host.delete_refs("/proj", "refs/orchestrator/a1/").unwrap());
    assert_eq!(host.snapshot("/proj", "abc123", "s").unwrap(), "snap3");
}

#[test]
fn a_tree_snapshot_is_restored_over_what_changed_since() {
    let host = FakeHost::default();
    host.write("/proj/app.py", "before\n", false).unwrap();
    host.write("/proj/gone.py", "kept\n", false).unwrap();
    let tree = host.tree_snapshot("/proj").unwrap().unwrap();
    host.write("/proj/app.py", "after\n", false).unwrap();
    host.delete("/proj/gone.py");
    host.write("/proj/stray.txt", "added\n", false).unwrap();
    host.write("/proj/.octoflow-ai/runs/r/state.json", "{}\n", false).unwrap();
    host.write("/elsewhere.txt", "outside\n", false).unwrap();
    host.restore_tree("/proj", &tree).unwrap();
    let read = |path: &str| host.read(path).unwrap();
    assert_eq!(
        [read("/proj/app.py"), read("/proj/gone.py"), read("/proj/stray.txt")],
        [Some("before\n".into()), Some("kept\n".into()), None]
    );
    assert_eq!(
        [read("/proj/.octoflow-ai/runs/r/state.json"), read("/elsewhere.txt")],
        [Some("{}\n".into()), Some("outside\n".into())]
    );
}

#[test]
fn the_change_s_files_and_counts() {
    let host = FakeHost::default();
    host.state().diff = "diff --git a/f.py b/f.py\n+++ b/f.py\n@@ -0,0 +1,2 @@\n+a\n+b\n".into();
    let counts = host.changed_line_counts("/proj", "abc123", "snap1").unwrap();
    assert_eq!(
        counts,
        [ChangedFile { base_path: "f.py".into(), path: "f.py".into(), added: 2, removed: 0, binary: false }]
    );
    host.state().line_counts = Some(vec![]);
    assert!(host.changed_line_counts("/proj", "abc123", "snap1").unwrap().is_empty());
    host.state().committed.insert(("abc123".into(), "pyproject.toml".into()), "[project]\n".into());
    assert_eq!(host.file_at("/proj", "abc123", "pyproject.toml").unwrap().as_deref(), Some(&b"[project]\n"[..]));
    assert_eq!(host.file_at("/proj", "snap1", "pyproject.toml").unwrap(), None);
    assert_eq!(host.state().file_reads.len(), 2);
}

#[test]
fn pull_requests_through_host_s_views() {
    let host = FakeHost::default();
    let url = "https://github.com/o/r/pull/7";
    let head = "a".repeat(40);
    let pr = serde_json::from_str::<Value>(&format!(
        "{{\"state\": \"OPEN\", \"headRefOid\": \"{head}\", \"closedAt\": null}}"
    ));
    host.state().pull_requests.insert(url.into(), FakePr::Prints(pr.unwrap()));
    let read = host.pull_request("/proj", url).unwrap();
    assert_eq!(read, PullRequest { state: "OPEN".into(), head_ref_oid: "a".repeat(40), closed_at: None });
    host.state().pull_requests.insert(url.into(), FakePr::Fails(Completed::new(4, "", "gh auth login")));
    assert!(matches!(host.pull_request_merge("/proj", url), Err(GhError::Unusable(_))));
    assert_eq!(host.state().gh_calls.len(), 2);
    assert_eq!(host.create_pr("/proj", "main", "b", "T", "body", true).unwrap(), url);
    let opened =
        OpenedPr { base: "main".into(), head: "b".into(), title: "T".into(), body: "body".into(), draft: true };
    assert_eq!(host.state().prs[0], opened);
    host.edit_pr_body("/proj", url, "new").unwrap();
    host.mark_pr_ready("/proj", url).unwrap();
    let edits = [PrEdit::Body { url: url.into(), body: "new".into() }, PrEdit::Ready { url: url.into() }];
    assert_eq!(host.state().pr_edits, edits);
}

#[test]
fn run_states_and_session_logs() {
    let host = FakeHost::default();
    host.write("/proj/.octoflow-ai/runs/r1/state.json", "{\"run_id\": \"r1\"}", false).unwrap();
    host.write("/proj/.octoflow-ai/runs/r1/spec.md", "spec", false).unwrap();
    host.write("/proj/.octoflow-ai/runs/r2/state.json", "{\"run_id\": \"r2\"}", false).unwrap();
    host.state().ages.insert("r2".into(), 400);
    let states = host.run_states("/proj").unwrap();
    let ages: Vec<u64> = states.iter().map(SavedRun::age).collect();
    assert_eq!(ages, [0, 400]);
    host.state().session_logs.insert(("claude".into(), "s1".into()), "log".into());
    assert_eq!(host.session_log("claude", "s1", None).unwrap().as_deref(), Some(&b"log"[..]));
    assert_eq!(host.session_log("pi", "s1", None).unwrap(), None);
}

#[test]
fn a_run_file_s_last_lines_are_cut_as_tail_n_cuts_them() {
    // The same cases serve's a_file_s_last_lines_are_read_by_lines_and_a_malformed_lines_is_refused gives tail -n.
    let host = FakeHost::default();
    let dir = "/proj/.octoflow-ai/runs/r1";
    host.write(&format!("{dir}/run.log"), "one\ntwo\nthree\n", false).unwrap();
    host.write(&format!("{dir}/build.acp.log"), "a\nb", false).unwrap();
    let read = |name: &str, lines: Option<u32>| host.read_inside(dir, name, lines).unwrap();
    let text = |s: &str| RunFileText::Text(s.as_bytes().to_vec());
    assert_eq!(read("run.log", None), text("one\ntwo\nthree\n"));
    assert_eq!(read("run.log", Some(2)), text("two\nthree\n"));
    assert_eq!(read("run.log", Some(2000)), text("one\ntwo\nthree\n"));
    assert_eq!(read("build.acp.log", Some(1)), text("b"));
    assert_eq!(read("build.acp.log", Some(2)), text("a\nb"));
    assert_eq!(read("nosuch.log", Some(2)), RunFileText::Missing);
}

#[test]
fn a_run_file_s_last_lines_are_cut_to_tail_max_bytes_as_the_real_host_cuts_them() {
    let host = FakeHost::default();
    let dir = "/proj/.octoflow-ai/runs/r1";
    for (i, (text, lines, tail)) in crate::host::tests::byte_capped_tails().into_iter().enumerate() {
        host.write(&format!("{dir}/build.acp.log"), &text, false).unwrap();
        let read = host.read_inside(dir, "build.acp.log", Some(lines)).unwrap();
        assert_eq!(read, RunFileText::Text(tail), "case {i}");
    }
}

#[test]
#[should_panic(expected = "FakeHost ran a real process")]
fn a_real_process_fails_the_test() {
    let _ = FakeHost::default().run(&["true"], None, 60);
}

#[test]
#[should_panic(expected = "unscripted gh command")]
fn an_unscripted_gh_command_fails_the_test() {
    let _ = FakeHost::default().gh_run("/proj", &["pr", "list"]);
}

#[test]
#[should_panic(expected = "unplayed git command")]
fn an_unplayed_git_command_fails_the_test() {
    let _ = FakeHost::default().git("/proj", &["stash"]);
}

#[test]
fn push_branch_scans_and_lands_the_branch_s_commit() {
    let host = FakeHost::new(Some("abc123"), "orchestrator/x");
    let published = published(&host);
    host.push_branch(
        "/proj",
        "/proj",
        PushTo { commit: "abc123", branch: "orchestrator/x", over: None },
        "base0",
        "/r/leaks.json",
        &published,
    )
    .unwrap();
    let s = host.state();
    assert_eq!(s.scans.iter().map(|scan| scan.commit.as_str()).collect::<Vec<_>>(), ["abc123"]);
    assert_eq!(s.remote.get("orchestrator/x").map(String::as_str), Some("abc123"));
    assert!(s.tracking.contains("orchestrator/x"));
}

#[test]
fn a_branch_s_commit_is_what_branches_holds_else_head_s_where_it_is_checked_out() {
    let host = FakeHost::new(Some("abc123"), "main");
    {
        let mut s = host.state();
        s.worktrees.insert(proj(&format!("{WORKTREES_DIR}/a1")), "orchestrator/x".into());
        s.worktrees.insert(proj(&format!("{WORKTREES_DIR}/b2")), "HEAD".into());
        s.branches.insert("main".to_string(), "c0".into());
    }
    let verified = |b: &str| host.git_run("/proj", &["rev-parse", "--verify", &format!("refs/heads/{b}")], 60).unwrap();
    for (b, commit) in [("main", Some("c0")), ("orchestrator/x", Some("abc123")), ("HEAD", None), ("none", None)] {
        assert_eq!(host.branch_commit("/proj", b).unwrap().as_deref(), commit, "{b}");
        let said = verified(b);
        match commit {
            Some(commit) => assert_eq!((said.status, said.stdout), (0, format!("{commit}\n")), "{b}"),
            None => assert_eq!(said.status, 128, "{b}"),
        }
    }
}

#[test]
fn pruning_forgets_a_worktree_whose_directory_is_gone() {
    let host = FakeHost::new(Some("abc123"), "main");
    let wt = proj(&format!("{WORKTREES_DIR}/a1b2c3"));
    host.add_worktree("/proj", &wt, "abc123").unwrap();
    host.state().vanished_worktrees.insert(wt.clone());
    assert!(!host.is_worktree("/proj", &wt).unwrap());
    assert!(host.git("/proj", &["worktree", "list", "--porcelain"]).unwrap().contains("prunable"));
    host.prune_worktrees("/proj").unwrap();
    assert!(host.state().worktrees.is_empty());
}
