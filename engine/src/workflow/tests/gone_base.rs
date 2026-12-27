//! A run started on a branch origin does not have: one origin deleted after it was pushed (its pull request merged)
//! is based on origin's default branch instead, and one never pushed is refused, both before the interview; a resumed
//! run keeps the base it recorded.
//!
//! Not here: a branch that is another run's, refused before any of this (other_runs_branch.rs), and the Host calls
//! that ask origin and the clone's config, on real git (crate::host's tests).

use std::cell::RefCell;

use super::proofs::{proving_on, Unscanned};
use super::pull_request::FAST_FORWARD;
use super::tree_setup::{give_origin, impostors};
use super::worktree::{worktree_run, WORKTREE};
use super::*;
use crate::host::tests::Repo;
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;

/// The branch checked out: pushed once, its pull request merged since, and deleted from origin.
const GONE: &str = "todo-tickets-1203";

/// What the run logs when it bases itself on main in GONE's place.
const BASED_ON_MAIN: &str =
    "todo-tickets-1203 is gone from origin (its pull request merged?); the run is based on main, origin's default branch";

/// A FakeHost of /proj on GONE, clean, whose origin has main at UPSTREAM_COMMIT and not GONE; GONE's upstream is still
/// origin's GONE when pushed, else it has none.
fn on_gone(pushed: bool) -> FakeHost {
    let host = FakeHost::new(Some(BASE_COMMIT), GONE);
    {
        let mut s = host.state();
        s.remote.clear();
        s.remote.insert("main".into(), UPSTREAM_COMMIT.into());
        if pushed {
            s.upstream_config.insert(GONE.into(), format!("origin refs/heads/{GONE}"));
        }
    }
    host
}

/// What one spec turn saw of the checkout: the checked-out branch, HEAD's commit (None for none) and the local
/// branches.
type Checkout = (String, Option<String>, Vec<String>);

/// The spec turn, first noting the checked-out branch, HEAD's commit and the local branches as the interview sees
/// them.
fn noting_checkout(seen: &Rc<RefCell<Vec<Checkout>>>) -> Turn {
    let seen = Rc::clone(seen);
    let mut spec = spec_turn();
    Box::new(move |prompt, state, h| {
        let s = h.state();
        seen.borrow_mut().push((s.branch.clone(), s.head.clone(), s.branches.keys().cloned().collect()));
        drop(s);
        spec(prompt, state, h)
    })
}

/// Whether the host ran a git command starting with these arguments.
fn ran(f: &Fixture, start: &[&str]) -> bool {
    f.host.state().git_calls.iter().any(|args| args.starts_with(&strings(start)))
}

#[test]
fn a_worktree_run_on_a_branch_origin_deleted_starts_from_origin_s_default_branch() {
    let f = worktree_run(Rc::new(on_gone(true)), None);
    let mut wf = f.workflow(RunSettings::default());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().base_branch.as_deref(), Some("main"));
    assert!(f.told.lines().iter().any(|l| l.ends_with(BASED_ON_MAIN)), "{:?}", f.told.lines());
    assert!(ran(&f, &["worktree", "add", "--detach", WORKTREE, BASE_COMMIT]));
    let s = f.host.state();
    assert_eq!(s.branch, GONE);
    assert!(!s.git_log.iter().any(|(dir, args)| dir == "/proj" && args[0] == "switch"), "{:?}", s.git_log);
    assert_eq!(s.prs[0].base, "main");
}

#[test]
fn an_in_place_run_on_a_branch_origin_deleted_switches_to_origin_s_default_branch_and_keeps_the_old_one() {
    let host = on_gone(true);
    {
        let mut s = host.state();
        // GONE as a local branch of its own, so it is seen to outlive the switch; origin's main is ahead of the clone's.
        s.branches.insert(GONE.into(), BASE_COMMIT.into());
        s.upstream = Some(UPSTREAM_COMMIT.into());
    }
    let seen = Rc::new(RefCell::new(vec![]));
    let script = vec![
        ("spec", vec![noting_checkout(&seen)]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ];
    let f = Fixture::on(Rc::new(host), new_state(), script);
    let mut wf = f.workflow(RunSettings::default());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().base_branch.as_deref(), Some("main"));
    assert!(f.told.lines().iter().any(|l| l.ends_with(BASED_ON_MAIN)), "{:?}", f.told.lines());
    let (branch, head, branches) = seen.borrow()[0].clone();
    assert_eq!((branch.as_str(), head.as_deref()), ("main", Some(UPSTREAM_COMMIT)));
    assert!(branches.contains(&GONE.to_string()), "{branches:?}");
    assert!(ran(&f, &["branch", "--quiet", "--track", "main", "refs/remotes/origin/main"]));
    assert!(ran(&f, FAST_FORWARD));
    assert!(!ran(&f, &["branch", "--quiet", "-D", GONE]));
    assert_eq!(f.host.state().prs[0].base, "main");
}

#[test]
fn an_in_place_run_with_a_local_default_branch_switches_to_it_and_fast_forwards_it() {
    let host = on_gone(true);
    {
        let mut s = host.state();
        s.branches.insert(GONE.into(), BASE_COMMIT.into());
        s.branches.insert("main".into(), "m0".into());
        s.upstream = Some(UPSTREAM_COMMIT.into());
    }
    let seen = Rc::new(RefCell::new(vec![]));
    let script = vec![
        ("spec", vec![noting_checkout(&seen)]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ];
    let f = Fixture::on(Rc::new(host), new_state(), script);
    assert_eq!(f.workflow(RunSettings::default()).run(), verdict(APPROVE));
    let (branch, head, branches) = seen.borrow()[0].clone();
    assert_eq!((branch.as_str(), head.as_deref()), ("main", Some(UPSTREAM_COMMIT)));
    assert!(branches.contains(&GONE.to_string()), "{branches:?}");
    assert!(!ran(&f, &["branch", "--quiet", "--track"]));
    assert!(ran(&f, &["switch", "--quiet", "main"]) && ran(&f, FAST_FORWARD));
}

#[test]
fn a_fallback_that_fails_records_no_base_so_a_resume_takes_it_again() {
    let host = on_gone(true);
    host.state().changed.insert("/proj/wip.py".into());
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    let mut wf = f.workflow(RunSettings::default());
    assert!(failure(wf.run()).contains("has uncommitted changes"));
    assert_eq!(wf.state().base_branch, None);
    assert_eq!(text(&f.saved(), "base_branch"), None);
    assert_eq!(f.host.state().branch, GONE);
    // The human commits the change and resumes: the run switches to main before the interview, as a new one does.
    f.host.state().changed.clear();
    let seen = Rc::new(RefCell::new(vec![]));
    let resumed = wf.state().clone();
    let script = vec![
        ("spec", vec![noting_checkout(&seen)]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ];
    let f = Fixture::on(Rc::clone(&f.host), resumed, script);
    let mut wf = f.workflow(f.as_saved());
    assert_eq!(wf.run(), verdict(APPROVE));
    assert_eq!(wf.state().base_branch.as_deref(), Some("main"));
    assert_eq!(seen.borrow()[0].0, "main");
}

#[test]
fn a_default_branch_checked_out_in_another_worktree_fails_saying_what_to_do() {
    let host = on_gone(true);
    {
        let mut s = host.state();
        s.branches.insert("main".into(), "m0".into());
        s.worktrees.insert("/elsewhere".into(), "main".into());
    }
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    let mut wf = f.workflow(RunSettings::default());
    let message = failure(wf.run());
    assert!(
        message.starts_with(&format!(
            "could not check out main, origin's default branch, in /proj in place of {GONE}, which is gone from \
             origin: "
        )) && message.contains("'main' is already used by worktree at '/elsewhere'")
            && message.ends_with(
                "; check out the branch the pull request should target, or start the run in a worktree of its own"
            ),
        "{message}"
    );
    assert_eq!(wf.state().base_branch, None);
    assert_eq!(f.host.state().branch, GONE);
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn a_branch_never_pushed_is_refused_before_the_interview() {
    for worktree in [false, true] {
        let host = Rc::new(on_gone(false));
        let f = if worktree { worktree_run(host, None) } else { Fixture::on(host, new_state(), approved()) };
        let mut wf = f.workflow(RunSettings::default());
        assert_eq!(
            failure(wf.run()),
            format!(
                "{GONE} is not on origin, so it cannot be the pull request's base; push it, or check out the branch \
                 the pull request should target"
            ),
            "worktree: {worktree}"
        );
        assert_eq!(wf.state().base_branch, None, "worktree: {worktree}");
        assert_eq!(text(&f.saved(), "base_branch"), None, "worktree: {worktree}");
        assert_eq!(f.host.state().branch, GONE, "worktree: {worktree}");
        assert!(!ran(&f, &["switch"]) && !ran(&f, &["fetch"]), "worktree: {worktree}");
        assert!(f.herdr.state().calls.is_empty(), "worktree: {worktree}");
    }
}

/// A remote may hold a branch whose name git lets no user give one, and a clone checks it out: git fetch would take such
/// a name as an option, and a state.json that holds it does not read.
#[test]
fn a_base_whose_name_is_no_branch_name_is_refused_before_it_is_fetched_or_recorded() {
    let checked_out = || FakeHost::new(Some(BASE_COMMIT), "--prune");
    let default_branch = || {
        let host = on_gone(true);
        host.state().origin_head = Some("--prune".into());
        host
    };
    for worktree in [false, true] {
        for host in [checked_out(), default_branch()] {
            let host = Rc::new(host);
            let f = if worktree { worktree_run(host, None) } else { Fixture::on(host, new_state(), approved()) };
            let mut wf = f.workflow(RunSettings::default());
            assert_eq!(
                failure(wf.run()),
                "origin's branch \"--prune\" cannot be the pull request's base, as git lets no branch be made with \
                 that name; check out the branch the pull request should target",
                "worktree: {worktree}"
            );
            assert_eq!(wf.state().base_branch, None, "worktree: {worktree}");
            assert_eq!(text(&f.saved(), "base_branch"), None, "worktree: {worktree}");
            assert!(!ran(&f, &["switch"]) && !ran(&f, &["fetch"]), "worktree: {worktree}");
            assert!(f.herdr.state().calls.is_empty(), "worktree: {worktree}");
        }
    }
}

#[test]
fn origin_s_default_branch_not_found_fails_naming_the_branch_and_why() {
    let host = on_gone(true);
    host.state().origin_head = None;
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    let message = failure(f.workflow(RunSettings::default()).run());
    assert_eq!(
        message,
        format!(
            "{GONE} is gone from origin, and origin's default branch could not be found to base the run on instead: \
             origin's HEAD names no branch; check out the branch the pull request should target"
        )
    );
    assert_eq!(f.host.state().branch, GONE);
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn origin_not_answering_fails_naming_the_branch_and_why() {
    let host = on_gone(true);
    host.state().list_remote_error = Some("fatal: unable to access 'https://github.com/o/r/'".into());
    let f = Fixture::on(Rc::new(host), new_state(), approved());
    let message = failure(f.workflow(RunSettings::default()).run());
    assert!(message.starts_with(&format!("could not ask origin whether it has {GONE}: ")), "{message}");
    assert!(message.contains("unable to access") && !message.contains("couldn't find remote ref"), "{message}");
    assert!(f.herdr.state().calls.is_empty());
}

#[test]
fn a_resumed_run_keeps_the_base_it_recorded_though_origin_deleted_it() {
    let mut state = saved_run("spec", 0, &["spec"]);
    state.pull_request = true;
    state.base_branch = Some(GONE.into());
    let host = on_gone(true);
    host.state().fetch_error = Some(format!("fatal: couldn't find remote ref {GONE}"));
    let f = Fixture::resume(Rc::new(host), state, approved(), &[], &[]);
    let mut wf = f.workflow(f.as_saved());
    assert!(failure(wf.run()).contains(&format!("could not fetch {GONE} from origin")));
    assert_eq!(wf.state().base_branch.as_deref(), Some(GONE));
    assert!(!ran(&f, &["ls-remote", "--symref"]) && !ran(&f, &["switch"]));
    assert!(!f.told.lines().iter().any(|l| l.contains("is gone from origin")), "{:?}", f.told.lines());
}

#[test]
fn on_real_git_origin_s_default_branch_is_checked_out_whatever_else_has_its_name() {
    let interrupt = Interrupt::new();
    let repo = Repo::with_host(&[("a.txt", "a\n")], ProcessHost::local(&interrupt));
    give_origin(&repo);
    let moved = repo.commit(&[("a.txt", "moved\n")], "moved");
    repo.git(&["push", "--quiet", "origin", "main"]);
    repo.git(&["switch", "--quiet", "-c", GONE, repo.base()]);
    repo.git(&["branch", "--quiet", "-D", "main"]);
    impostors(&repo, repo.base());
    repo.git(&["update-ref", "refs/remotes/origin/main", repo.base()]);

    let state = RunState::new(RUN_ID, TASK, &repo.path);
    proving_on(&Unscanned(&repo.host), &interrupt, state, |wf, _| wf.check_out_in_place_of("main", GONE).unwrap());

    assert_eq!(repo.git(&["symbolic-ref", "HEAD"]).trim(), "refs/heads/main");
    assert_eq!(repo.host.git_head(&repo.path).unwrap(), Some(moved));
    assert_eq!(repo.host.origin_upstream(&repo.path, "main").unwrap().as_deref(), Some("main"));
}
