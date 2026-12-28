//! run --worktree: a run in a git worktree of its own that leaves the project's checkout alone. A worktree run among
//! other runs of the checkout, and the directories its harnesses are granted, are in one_run.rs and harnesses.rs, on
//! worktree_run.
//!
//! Not here: the --worktree flag parsed and reaching the workflow, parse_args', new_state's and main's (crate::cli's
//! tests and crate::cli::args').

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};

use super::proofs::{proving_on, Unscanned};
use super::pull_request::FETCH;
use super::*;
use crate::host::tests::Repo;
use crate::host::{ProcessHost, GIT_STATUS_ARGS};
use crate::interrupt::Interrupt;
use crate::pull_request::commit_note;

/// The worktree of a run --worktree run of the default run.
pub(super) const WORKTREE: &str = "/proj/.octoflow-ai/worktrees/a1b2c3";
/// The default run's branch, for its spec's title.
const RUN_BRANCH: &str = "orchestrator/add-a-token-bucket-rate-limiter-a1b2c3";

/// build_turn, in the run's worktree.
fn worktree_build_turn(n: u32) -> Turn {
    Box::new(move |_, state, host| {
        host.write(&format!("{}/limiter.py", state.work_dir()), &format!("version {n}"), false).unwrap();
        host.write(&state.build_path(n), &format!("report {n}"), false).unwrap();
        "done".to_string()
    })
}

/// A new run --worktree run on host, its roles played by script, by default one the Reviewer approves in round 1,
/// with a Builder that writes in the worktree whatever the script says.
pub(super) fn worktree_run(host: Rc<FakeHost>, script: Option<Script>) -> Fixture {
    let mut state = new_state();
    state.worktree = Some(WORKTREE.to_string());
    let mut script =
        script.unwrap_or_else(|| vec![("spec", vec![spec_turn()]), ("review", vec![review_turn(1, APPROVE)])]);
    script.retain(|(role, _)| *role != "build");
    script.push(("build", vec![worktree_build_turn(1)]));
    Fixture::on(host, state, script)
}

/// A worktree run that an earlier orchestrator took to phase in round rnd, with its branch.
fn saved_worktree_run(phase: &str, rnd: u32) -> RunState {
    let mut state = saved_run(phase, rnd, FULL);
    state.worktree = Some(WORKTREE.to_string());
    state.pull_request = true;
    state.base_branch = Some("main".into());
    state.branch = Some(RUN_BRANCH.into());
    state
}

/// The arguments of each git command run in cwd, in order.
fn git_in(host: &FakeHost, cwd: &str) -> Vec<Vec<String>> {
    host.state().git_log.iter().filter(|(dir, _)| dir == cwd).map(|(_, args)| args.clone()).collect()
}

/// Whether a git command of the host's starts with these arguments.
fn ran(host: &FakeHost, start: &[&str]) -> bool {
    host.state().git_calls.iter().any(|args| args.starts_with(&strings(start)))
}

#[test]
fn dirty_checkout_on_another_branch_is_left_alone() {
    let host = FakeHost::new(Some(BASE_COMMIT), "feature");
    host.state().changed.insert("/proj/wip.py".into());
    // So the base is merged into the run's branch before the push.
    host.state().upstream = Some(UPSTREAM_COMMIT.into());
    let f = worktree_run(Rc::new(host), None);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let in_checkout = git_in(&f.host, "/proj");
    let touches = |a: &Vec<String>| {
        ["switch", "add", "commit", "push"].contains(&a[0].as_str())
            || *a == strings(GIT_STATUS_ARGS)
            || a.starts_with(&strings(&["merge", "--ff-only"]))
    };
    assert!(!in_checkout.iter().any(touches), "{in_checkout:?}");
    let in_worktree = git_in(&f.host, WORKTREE);
    assert!(in_worktree.contains(&strings(&["switch", "-c", RUN_BRANCH, UPSTREAM_COMMIT])));
    let merge = ["merge", "--no-log", "--quiet", "-m", "Merge of origin's branch", UPSTREAM_COMMIT];
    assert!(in_worktree.contains(&strings(&merge)));
    assert!(in_worktree.contains(&push_of(&format!("merge-{UPSTREAM_COMMIT}"), RUN_BRANCH)));
    let first: BTreeSet<&str> = in_worktree.iter().map(|a| a[0].as_str()).collect();
    assert!(["add", "commit"].iter().all(|word| first.contains(word)), "{first:?}");
    assert!(in_worktree.contains(&strings(GIT_STATUS_ARGS)));
    let s = f.host.state();
    assert_eq!(
        (s.branch.as_str(), s.changed.iter().map(String::as_str).collect::<Vec<_>>()),
        ("feature", vec!["/proj/wip.py"])
    );
    assert_eq!((s.prs[0].base.as_str(), s.prs[0].head.as_str()), ("feature", RUN_BRANCH));
}

#[test]
fn worktree_is_added_from_origin_before_the_workspace_opens() {
    let f = worktree_run(Rc::new(FakeHost::default()), None);
    let at_workspace = Rc::new(RefCell::new(vec![]));
    let (record, host, state_path) =
        (Rc::clone(&at_workspace), Rc::clone(&f.host), format!("{}/state.json", f.state.dir()));
    f.herdr.state().before_call = Some(Box::new(move |call| {
        if let Call::Workspace { .. } = call {
            let saved = serde_json::from_str::<Value>(host.state().files.get(&state_path).unwrap()).unwrap();
            let added = host.state().worktrees.contains_key(WORKTREE);
            record.borrow_mut().push((saved.get("worktree").cloned(), added));
        }
    }));
    let mut wf = f.workflow(RunSettings::default());
    assert_eq!(wf.run(), verdict(APPROVE));
    let steps: Vec<(String, Vec<String>)> = f
        .host
        .state()
        .git_log
        .iter()
        .filter(|(_, args)| args[0] == "fetch" || args[0] == "worktree")
        .cloned()
        .collect();
    assert_eq!(
        steps[..2],
        [
            ("/proj".to_string(), strings(FETCH)),
            ("/proj".to_string(), strings(&["worktree", "add", "--detach", WORKTREE, BASE_COMMIT])),
        ]
    );
    assert_eq!(*at_workspace.borrow(), [(Some(Value::from(WORKTREE)), true)]);
    assert_eq!(wf.state().base_branch.as_deref(), Some("main"));
}

#[test]
fn a_relative_origin_url_is_fetched_from_and_pushed_to_as_the_checkout_resolves_it() {
    // On real git, which resolves the URL against the directory it runs in.
    let interrupt = Interrupt::new();
    let repo = Repo::with_host(&[("a.txt", "one\n")], ProcessHost::local(&interrupt));
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
    repo.git(&["remote", "add", "origin", "../outside/origin.git"]);
    let worktree = format!("{}/{}/a1b2c3", repo.path, crate::constants::WORKTREES_DIR);
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.pull_request, state.worktree) = (repo.base.clone(), true, Some(worktree.clone()));
    state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    state.verdict = Some(APPROVE.into());
    // Moves origin's base on and drops the checkout's ref of it, so that only a fetch brings it to the run's branch.
    let move_base = |text: &str| {
        let moved = repo.commit(&[("a.txt", text)], text);
        repo.git(&["push", "--quiet", "origin", "main"]);
        repo.git(&["update-ref", "-d", "refs/remotes/origin/main"]);
        moved
    };
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, _| {
        wf.claim().unwrap();
        wf.open_worktree().unwrap();
        let moved = move_base("two\n");
        wf.switch_to_branch().unwrap();
        assert_eq!(repo.host.git_head(&worktree).unwrap(), Some(moved));

        std::fs::write(format!("{worktree}/b.txt"), "b\n").unwrap();
        let moved = move_base("three\n");
        wf.publish().unwrap();

        let branch = wf.state().branch.clone().unwrap();
        assert_eq!(wf.state().merged_base, Some(moved));
        assert_eq!(repo.host.git(&origin, &["show", &format!("{branch}:b.txt")]).unwrap(), "b\n");
        assert_eq!(repo.host.origin_upstream(&repo.path, &branch).unwrap(), Some(branch));
    });
}

/// On real git, in the checkout and with --worktree.
#[test]
fn a_run_on_main_beside_a_tag_named_main_publishes_against_main() {
    let interrupt = Interrupt::new();
    for in_worktree in [false, true] {
        let repo = Repo::with_host(&[("a.txt", "one\n")], ProcessHost::local(&interrupt));
        let origin = format!("{}/origin.git", repo.outside);
        repo.git(&["tag", "main"]);
        let base = repo.commit(&[("a.txt", "two\n")], "two");
        repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
        repo.git(&["remote", "add", "origin", &origin]);
        let mut state = RunState::new(RUN_ID, TASK, &repo.path);
        (state.base, state.pull_request) = (Some(base.clone()), true);
        state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
        state.worktree = in_worktree.then(|| format!("{}/{}/a1b2c3", repo.path, crate::constants::WORKTREES_DIR));
        state.verdict = Some(APPROVE.into());
        proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, _| {
            wf.claim().unwrap();
            let start = |wf: &mut crate::workflow::Workflow| match in_worktree {
                true => wf.open_worktree().map_err(|e| format!("{e:?}")),
                false => wf.check_repo().map_err(|e| format!("{e:?}")),
            };
            repo.git(&["switch", "--quiet", "--detach"]);
            let e = start(wf).unwrap_err();
            assert!(e.contains("is on a detached HEAD; "), "{e}");
            repo.git(&["switch", "--quiet", "main"]);
            start(wf).unwrap();
            wf.switch_to_branch().unwrap();
            let work_dir = wf.state().work_dir().to_string();
            assert_eq!(repo.host.git_head(&work_dir).unwrap(), Some(base), "in a worktree: {in_worktree}");
            std::fs::write(format!("{work_dir}/b.txt"), "b\n").unwrap();
            wf.publish().unwrap();
            assert_eq!(wf.state().base_branch.as_deref(), Some("main"));
            assert_eq!(wf.state().pr_url.as_deref(), Some("https://github.com/o/r/pull/1"));
        });
    }
}

/// On real git, for a push from the checkout and one from a worktree, to an origin of an absolute URL and of a
/// relative one, in a clone that keeps a tracking ref of every branch and in one that keeps main's alone. Beside the
/// branch is a tag of its name, which stays local even where git is set to push the tags of what it pushes.
#[test]
fn a_pushed_branch_tracks_origin_s_after_the_first_push_and_a_later_one() {
    let interrupt = Interrupt::new();
    for (in_worktree, relative, fetched) in
        [(false, false, "*"), (false, true, "*"), (true, false, "*"), (true, true, "*"), (true, false, "main")]
    {
        let case = format!("in a worktree: {in_worktree}, relative URL: {relative}, fetched: {fetched}");
        let repo = Repo::with_host(&[("a.txt", "one\n")], ProcessHost::local(&interrupt));
        let origin = format!("{}/origin.git", repo.outside);
        repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
        repo.git(&["remote", "add", "origin", if relative { "../outside/origin.git" } else { &origin }]);
        let fetch = format!("+refs/heads/{fetched}:refs/remotes/origin/{fetched}");
        repo.git(&["config", "remote.origin.fetch", &fetch]);
        repo.git(&["config", "push.followTags", "true"]);
        let mut state = RunState::new(RUN_ID, TASK, &repo.path);
        (state.base, state.branch) = (repo.base.clone(), Some(RUN_BRANCH.into()));
        state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
        let mut wd = repo.path.clone();
        if in_worktree {
            wd = format!("{}/{}/a1b2c3", repo.path, crate::constants::WORKTREES_DIR);
            repo.git(&["worktree", "add", "--quiet", "-b", RUN_BRANCH, &wd]);
        } else {
            repo.git(&["switch", "--quiet", "-c", RUN_BRANCH]);
        }
        proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, told| {
            for message in ["first", "later"] {
                repo.host.git(&wd, &["commit", "--quiet", "--allow-empty", "-m", message]).unwrap();
                repo.host.git(&wd, &["tag", "--force", "-a", "-m", "a note", RUN_BRANCH, "HEAD"]).unwrap();
                wf.push_branch(&wd, repo.base(), "leaks.json", None).unwrap();
                let pushed = repo.host.remote_branch_commit(&repo.path, RUN_BRANCH).unwrap();
                assert_eq!(pushed, repo.host.git_head(&wd).unwrap(), "{message}, {case}");
                assert_eq!(repo.host.git(&origin, &["tag"]).unwrap(), "", "{message}, {case}");
                // Read from the config, since git names no upstream it keeps no tracking ref of.
                let section = format!("branch.{RUN_BRANCH}");
                let set = |key: &str| repo.git(&["config", &format!("{section}.{key}")]).trim().to_string();
                let upstream = (set("remote"), set("merge"));
                assert_eq!(upstream, ("origin".into(), format!("refs/heads/{RUN_BRANCH}")), "{message}, {case}");
                // So that the later push has the upstream to set again.
                repo.git(&["config", "--remove-section", &section]);
            }
            assert!(told.lines().is_empty(), "{:?}, {case}", told.lines());
        });
    }
}

/// A repository on RUN_BRANCH, a commit ahead of its main, which a bare origin has; and that commit.
fn on_run_branch(interrupt: &Interrupt) -> (Repo, String) {
    let repo = Repo::with_host(&[("a.txt", "one\n")], ProcessHost::local(interrupt));
    let origin = format!("{}/origin.git", repo.outside);
    repo.git(&["clone", "--quiet", "--bare", &repo.path, &origin]);
    repo.git(&["remote", "add", "origin", &origin]);
    repo.git(&["switch", "--quiet", "-c", RUN_BRANCH]);
    let commit = repo.commit(&[("b.txt", "b\n")], "change");
    (repo, commit)
}

#[test]
fn a_commit_the_branch_gets_during_the_push_is_told_as_local() {
    let interrupt = Interrupt::new();
    let (repo, commit) = on_run_branch(&interrupt);
    // origin's side of the push, which commits here before it takes anything.
    let bin = format!("{}/bin", repo.outside);
    let script = format!(
        "#!/bin/sh\ngit -C '{}' commit --quiet --allow-empty -m meanwhile && exec git-receive-pack \"$1\"\n",
        repo.path
    );
    crate::host::tests::tool(&bin, "receive", &script);
    repo.git(&["config", "remote.origin.receivepack", &format!("{bin}/receive")]);
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.branch) = (repo.base.clone(), Some(RUN_BRANCH.into()));
    state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, told| {
        wf.push_branch(&repo.path, repo.base(), "leaks.json", None).unwrap();
        assert_eq!(repo.host.remote_branch_commit(&repo.path, RUN_BRANCH).unwrap().as_ref(), Some(&commit));
        let local = repo.host.git_head(&repo.path).unwrap().unwrap();
        assert_ne!(local, commit);
        let said = format!(
            "{RUN_BRANCH} moved to {local} during the push, which published {commit}: what it got since is only local"
        );
        assert_eq!(told.lines(), [said]);
    });
}

#[test]
fn a_tracked_branch_rebases_on_a_pull_where_the_config_asks_it_of_a_remote_s() {
    let (repo, _) = on_run_branch(&Interrupt::new());
    for (asked, rebases) in [("never", false), ("local", false), ("remote", true), ("always", true)] {
        repo.git(&["config", "branch.autoSetupRebase", asked]);
        repo.host.track_origin_branch(&repo.path, RUN_BRANCH).unwrap();
        let section = format!("branch.{RUN_BRANCH}");
        let set = repo.git(&["config", "--list"]).contains(&format!("{section}.rebase=true"));
        assert_eq!(set, rebases, "{asked}");
        repo.git(&["config", "--remove-section", &section]);
    }
}

#[test]
fn a_pushed_branch_whose_upstream_cannot_be_set_is_pushed_and_the_failure_logged() {
    let interrupt = Interrupt::new();
    let (repo, commit) = on_run_branch(&interrupt);
    // As another git writing the config leaves it, for as long as it does.
    repo.put(".git/config.lock", "");
    let mut state = RunState::new(RUN_ID, TASK, &repo.path);
    (state.base, state.branch) = (repo.base.clone(), Some(RUN_BRANCH.into()));
    state.origin_urls = repo.host.origin_urls(&repo.path).unwrap();
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, told| {
        wf.push_branch(&repo.path, repo.base(), "leaks.json", None).unwrap();
        assert_eq!(repo.host.remote_branch_commit(&repo.path, RUN_BRANCH).unwrap(), Some(commit));
        let lines = told.lines();
        let said = format!("pushed {RUN_BRANCH}, but could not set its upstream to origin's branch: ");
        assert!(lines.len() == 1 && lines[0].starts_with(&said), "{lines:?}");
    });
}

#[test]
fn agents_work_in_the_worktree() {
    let seen = seen();
    let script = vec![
        ("spec", vec![recording(spec_turn(), &seen)]),
        ("review", vec![recording(review_turn(1, APPROVE), &seen)]),
    ];
    let f = worktree_run(Rc::new(FakeHost::default()), Some(script));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let cwds: Vec<(String, String)> =
        ["workspace", "split", "split"].iter().map(|kind| (kind.to_string(), WORKTREE.to_string())).collect();
    assert_eq!(f.herdr.state().cwds, cwds);
    assert!(seen.borrow()[0].contains(&format!("Read the code in {WORKTREE} first")));
    assert!(seen.borrow()[1].contains(&format!("`git diff --no-relative {BASE_COMMIT}` in {WORKTREE},")));
}

#[test]
fn needs_a_repository_a_branch_and_an_origin() {
    // Each host the run is refused on, and why.
    type Case = (fn() -> FakeHost, &'static str);
    let cases: [Case; 3] = [
        (|| FakeHost::new(None, "main"), "/proj is not a git repository with a commit, which --worktree needs"),
        (|| FakeHost::new(Some(BASE_COMMIT), "HEAD"), "/proj is on a detached HEAD"),
        (
            || {
                let host = FakeHost::default();
                host.state().has_origin = false;
                host
            },
            "/proj has no origin",
        ),
    ];
    for (host, message) in cases {
        for pull_request in [true, false] {
            let f = worktree_run(Rc::new(host()), None);
            let error = failure(f.workflow(RunSettings { pull_request, ..RunSettings::default() }).run());
            assert!(error.contains(message), "{error}");
            assert!(f.herdr.state().calls.is_empty());
            assert!(f.host.state().worktrees.is_empty());
        }
    }
}

#[test]
fn publishing_removes_the_worktree() {
    let f = worktree_run(Rc::new(FakeHost::default()), None);
    let removed = Rc::new(RefCell::new(vec![]));
    let (record, host, state_path) = (Rc::clone(&removed), Rc::clone(&f.host), format!("{}/state.json", f.state.dir()));
    f.host.state().before_git = Some(Box::new(move |cwd, args| {
        if args.starts_with(&["worktree", "remove"]) {
            let saved = serde_json::from_str::<Value>(host.state().files.get(&state_path).unwrap()).unwrap();
            let path = args.last().unwrap().to_string();
            record.borrow_mut().push((cwd.to_string(), path, saved.get("pr_url").map(Value::text)));
        }
    }));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let url = "https://github.com/o/r/pull/7".to_string();
    assert_eq!(*removed.borrow(), [("/proj".to_string(), WORKTREE.to_string(), Some(url))]);
    assert!(f.host.state().git_log.contains(&("/proj".into(), strings(&["worktree", "remove", WORKTREE]))));
    assert!(f.host.state().worktrees.is_empty());
    assert!(!ran(&f.host, &["switch", "--quiet"]));
    assert_eq!(f.herdr.state().calls.last(), Some(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn a_failed_removal_is_only_logged() {
    let host = FakeHost::default();
    host.state().remove_error =
        Some(format!("fatal: '{WORKTREE}' contains modified or untracked files, use --force to delete it"));
    let f = worktree_run(Rc::new(host), None);
    let mut wf = f.workflow(RunSettings::default());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().phase, "done");
    let log = f.told.lines().join("\n");
    assert!(log.contains(&format!("could not remove worktree {WORKTREE}: ")), "{log}");
    assert!(log.contains("use --force to delete it"), "{log}");
    assert!(f.host.state().worktrees.contains_key(WORKTREE));
}

#[test]
fn no_pr_keeps_the_worktree_with_the_change() {
    let f = worktree_run(Rc::new(FakeHost::default()), None);
    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));
    assert!(f.told.lines().contains(&format!("the change is in worktree {WORKTREE}")));
    let s = f.host.state();
    assert_eq!(
        s.worktrees.iter().map(|(p, b)| (p.to_string(), b.clone())).collect::<Vec<_>>(),
        [(WORKTREE.into(), "HEAD".into())]
    );
    assert_eq!(s.changed.iter().collect::<Vec<_>>(), [&format!("{WORKTREE}/limiter.py")]);
    drop(s);
    assert!(!ran(&f.host, &["switch"]) && !ran(&f.host, &["commit"]) && !ran(&f.host, &["push"]));
    assert!(!called(&f, &Call::Close { workspace: "w1".into() }));
}

/// A worktree run the Reviewer approves whose Builder changed nothing git tracks, run to its end.
fn approved_without_change(host: FakeHost) -> Fixture {
    let f = worktree_run(Rc::new(host), None);
    let nothing = writes(|s| s.build_path(1), "the ticket is already done", "done");
    f.herdr.state().script.insert("build".into(), VecDeque::from(vec![nothing]));
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    assert!(f.host.state().prs.is_empty());
    assert!(git_in(&f.host, "/proj").contains(&strings(&["branch", "--quiet", "-D", RUN_BRANCH])));
    assert!(!ran(&f.host, &["commit"]) && !ran(&f.host, &["push"]));
    f
}

#[test]
fn an_approved_run_that_changed_nothing_removes_its_empty_worktree_and_deletes_its_branch() {
    let f = approved_without_change(FakeHost::default());
    assert!(f.host.state().git_log.contains(&("/proj".into(), strings(&["worktree", "remove", WORKTREE]))));
    assert!(f.host.state().worktrees.is_empty());
    let said = format!("branch {RUN_BRANCH} deleted; removed worktree {WORKTREE}");
    assert!(f.told.lines().iter().any(|l| l.ends_with(&said)), "{:?}", f.told.lines());
}

#[test]
fn an_approved_run_whose_worktree_holds_only_the_engine_s_files_removes_it() {
    let host = FakeHost::default();
    host.state().ignored.insert(format!("{WORKTREE}/.octoflow-ai/.gitignore"));
    let f = approved_without_change(host);
    assert!(f.host.state().worktrees.is_empty());
    let said = format!("branch {RUN_BRANCH} deleted; removed worktree {WORKTREE}");
    assert!(f.told.lines().iter().any(|l| l.ends_with(&said)), "{:?}", f.told.lines());
}

#[test]
fn an_approved_run_whose_empty_worktree_git_will_not_remove_keeps_it_detached_and_says_why() {
    let host = FakeHost::default();
    let refusal = "fatal: working trees containing submodules cannot be moved or removed";
    host.state().remove_error = Some(refusal.to_string());
    let f = approved_without_change(host);
    assert_eq!(
        f.host.state().worktrees.iter().map(|(p, b)| (p.to_string(), b.clone())).collect::<Vec<_>>(),
        [(WORKTREE.into(), "HEAD".into())]
    );
    let said = format!(
        "branch {RUN_BRANCH} deleted; worktree {WORKTREE} kept, detached, as git would not remove it: {refusal}"
    );
    assert!(f.told.lines().iter().any(|l| l.ends_with(&said)), "{:?}", f.told.lines());
}

#[test]
fn an_approved_run_that_wrote_only_ignored_files_keeps_its_worktree_detached_and_deletes_its_branch() {
    let host = FakeHost::default();
    host.state().ignored.insert(format!("{WORKTREE}/.scratch/design.md"));
    let f = approved_without_change(host);
    assert_eq!(
        f.host.state().worktrees.iter().map(|(p, b)| (p.to_string(), b.clone())).collect::<Vec<_>>(),
        [(WORKTREE.into(), "HEAD".into())]
    );
    assert!(!ran(&f.host, &["worktree", "remove"]));
    let said = format!("branch {RUN_BRANCH} deleted; what the run wrote is in worktree {WORKTREE}");
    assert!(f.told.lines().iter().any(|l| l.ends_with(&said)), "{:?}", f.told.lines());
}

#[test]
fn a_failed_run_keeps_the_worktree() {
    let script = vec![("spec", vec![spec_turn()]), ("review", vec![review_turn(1, CHANGES_REQUESTED)])];
    let f = worktree_run(Rc::new(FakeHost::default()), Some(script));
    let nothing = writes(|s| s.build_path(1), "nothing to do", "done");
    f.herdr.state().script.insert("build".into(), VecDeque::from(vec![nothing]));
    let error = failure(f.workflow(max_rounds(1)).run());
    assert!(error.contains("changed no files"), "{error}");
    let worktrees = f.host.state().worktrees.clone();
    assert_eq!(
        worktrees.iter().map(|(p, b)| (p.to_string(), b.clone())).collect::<Vec<_>>(),
        [(WORKTREE.into(), RUN_BRANCH.into())]
    );
}

#[test]
fn resume_reuses_the_worktree() {
    let host = FakeHost::default();
    host.state().worktrees.insert(WORKTREE.to_string(), RUN_BRANCH.to_string());
    host.state().changed.insert(format!("{WORKTREE}/limiter.py"));
    let f = Fixture::resume(
        Rc::new(host),
        saved_worktree_run("review", 1),
        vec![("review", vec![review_turn(1, APPROVE)])],
        &[],
        &[],
    );
    f.put(&f.state.build_path(1), "report 1");
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert!(!ran(&f.host, &["worktree", "add"]));
    let note = commit_note(wf.state());
    let commit = strings(&["commit", "--quiet", "-m", "add a rate limiter", "-m", &note]);
    let log = f.host.state().git_log.clone();
    assert!(log.iter().any(|(cwd, args)| cwd == WORKTREE && args.starts_with(&commit)), "{log:?}");
}

#[test]
fn resume_before_the_first_edit_reuses_the_worktree() {
    let host = FakeHost::default();
    host.state().worktrees.insert(WORKTREE.to_string(), "HEAD".to_string());
    let mut state = saved_run("spec", 0, &["spec"]);
    (state.worktree, state.pull_request) = (Some(WORKTREE.into()), true);
    let script = vec![
        ("spec", vec![spec_turn()]),
        ("build", vec![worktree_build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ];
    let f = Fixture::resume(Rc::new(host), state, script, &[], &[]);
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert!(!ran(&f.host, &["worktree", "add"]));
}

#[test]
fn resume_refuses_a_worktree_that_is_gone() {
    for registered in [None, Some("/proj/.octoflow-ai/worktrees/ffffff")] {
        let host = FakeHost::default();
        if let Some(other) = registered {
            host.state().worktrees.insert(other.to_string(), "HEAD".to_string());
        }
        let f = Fixture::resume(Rc::new(host), saved_worktree_run("review", 1), vec![("review", vec![])], &[], &[]);
        let error = failure(f.workflow(f.as_saved()).run());
        let expected = format!("the worktree of run {}, {WORKTREE}, is gone", f.state.run_id);
        assert!(error.contains(&expected), "{error}");
        assert!(f.herdr.state().calls.is_empty());
        assert!(!ran(&f.host, &["worktree", "add"]));
    }
}

#[test]
fn resume_with_a_pull_request_finishes_without_the_worktree() {
    let mut state = saved_worktree_run("publish", 1);
    (state.verdict, state.pr_url) = (Some(APPROVE.into()), Some("https://github.com/o/r/pull/7".into()));
    let f = Fixture::resume(Rc::new(FakeHost::default()), state, vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().phase, "done");
    assert!(!ran(&f.host, &["worktree"]) && !ran(&f.host, &["switch"]));
    assert_eq!(f.herdr.state().calls.last(), Some(&Call::Close { workspace: "w1".into() }));
}

#[test]
fn resume_with_nothing_to_publish_finishes_without_the_worktree() {
    let mut state = saved_worktree_run("publish", 1);
    (state.verdict, state.nothing_to_publish) = (Some(APPROVE.into()), true);
    let host = FakeHost::default();
    // Its directory deleted, but git still has the branch checked out there until a prune.
    host.state().worktrees.insert(WORKTREE.into(), RUN_BRANCH.into());
    host.state().vanished_worktrees.insert(WORKTREE.into());
    host.state().branches.insert(RUN_BRANCH.into(), BASE_COMMIT.into());
    let f = Fixture::resume(Rc::new(host), state, vec![], &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!((wf.state().phase.as_str(), wf.state().branch.as_deref()), ("done", None));
    assert!(git_in(&f.host, "/proj").contains(&strings(&["branch", "--quiet", "-D", RUN_BRANCH])));
    assert!(!ran(&f.host, &["switch"]));
    let said = format!("branch {RUN_BRANCH} deleted");
    assert!(f.told.lines().iter().any(|l| l.ends_with(&said)), "{:?}", f.told.lines());
}

#[test]
fn a_state_saved_without_worktree_resumes_in_place() {
    let mut state = saved_run("review", 1, FULL);
    state.pull_request = true;
    (state.base_branch, state.branch) = (Some("main".into()), Some(RUN_BRANCH.into()));
    let Value::Object(mut saved) = state.to_json() else { unreachable!() };
    saved.remove("worktree");
    let state = RunState::from_saved(&saved).unwrap();
    assert_eq!((state.worktree.as_deref(), state.work_dir()), (None, "/proj"));
    let host = FakeHost::new(Some(BASE_COMMIT), RUN_BRANCH);
    host.state().changed.insert("/proj/limiter.py".into());
    let f = Fixture::resume(Rc::new(host), state, vec![("review", vec![review_turn(1, APPROVE)])], &[], &[]);
    f.put(&f.state.build_path(1), "report 1");
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    let s = f.host.state();
    assert_eq!(s.git_log.iter().map(|(cwd, _)| cwd.as_str()).collect::<BTreeSet<_>>(), BTreeSet::from(["/proj"]));
    assert_eq!(s.git_calls.last(), Some(&strings(&["switch", "--quiet", "main"])));
}
