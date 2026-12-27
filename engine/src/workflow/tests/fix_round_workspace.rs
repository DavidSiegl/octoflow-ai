//! The workspace a fix round's resume finds the run in: left open when the resume was typed there, closed otherwise.

use std::cell::RefCell;

use super::pull_request::BRANCH;
use super::resume::session;
use super::watch::{fix_tree, fix_turn, merged, mid_fix, open, FIXED};
use super::*;
use crate::host::CheckOutcome::{Failed, Passed};
use crate::host::{GhError, WatchedPr};
use crate::state::FixCause;

/// The Builder's agent that a stopped run left idle in w1:p2.
const BUILDER: &str = "build-a1b2c3";

/// A run stopped in fix round 1 with workspace w1 open and its Builder still idle there, whose pull request answers each
/// look of the resume as answers says. The resume is typed in pane typed_in, or outside herdr for None.
fn stopped_in_w1(answers: Vec<Result<WatchedPr, GhError>>, typed_in: Option<&str>) -> Fixture {
    let f = mid_fix(FixCause::Checks(vec!["build".into()]), answers, false);
    {
        let mut herdr = f.herdr.state();
        herdr.statuses.insert(BUILDER.into(), "idle".into());
        herdr.agent_panes.insert(BUILDER.into(), "w1:p2".into());
        herdr.own_workspace = typed_in.map(|_| "w1".into());
        herdr.own_pane = typed_in.map(String::from);
    }
    f
}

/// The looks at a pull request that a fix round has to fix, and that is merged and built after it.
fn fixed_then_merged() -> Vec<Result<WatchedPr, GhError>> {
    vec![Ok(open(Failed)), Ok(merged(0, Some(Passed)))]
}

/// Each workspace and split pane opened, in order, with the directory it starts in.
fn places_opened(f: &Fixture) -> Vec<(String, String)> {
    f.herdr.state().cwds.clone()
}

/// The pane each agent was started in, in order.
fn started_in(f: &Fixture) -> Vec<String> {
    let calls = &f.herdr.state().calls;
    calls.iter().filter_map(|c| if let Call::Start { pane, .. } = c { Some(pane.clone()) } else { None }).collect()
}

/// The panes closed one by one, in order.
fn closed_panes(f: &Fixture) -> Vec<String> {
    let calls = &f.herdr.state().calls;
    calls.iter().filter_map(|c| if let Call::ClosePane { pane } = c { Some(pane.clone()) } else { None }).collect()
}

/// The workspaces closed, in order.
fn closed_workspaces(f: &Fixture) -> Vec<String> {
    let calls = &f.herdr.state().calls;
    calls
        .iter()
        .filter_map(|c| if let Call::Close { workspace } = c { Some(workspace.clone()) } else { None })
        .collect()
}

/// Assert that w1 is the one workspace open, and that the log says once why.
fn assert_only_w1_left(f: &Fixture) {
    assert_eq!(f.herdr.state().workspaces, ["w1".to_string()].into());
    let left = "leaving herdr workspace w1 open, as this orchestrator runs in it";
    let lines = f.told.lines();
    assert_eq!(lines.iter().filter(|line| *line == left).count(), 1, "{lines:?}");
}

#[test]
fn a_fix_round_resumed_in_the_run_s_workspace_leaves_it_open_and_works_in_one_of_its_own() {
    let f = stopped_in_w1(fixed_then_merged(), Some("w1:p9"));
    f.play("build", vec![fix_turn(&f, 1)]);

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    // The round's own, in its worktree; it is closed again at the round's end.
    assert_eq!(places_opened(&f), [("workspace".to_string(), fix_tree(&f)), ("split".to_string(), fix_tree(&f))]);
    assert_eq!(started_in(&f), ["w2:p5"]);
    assert_eq!(closed_workspaces(&f)[0], "w2");
    assert_only_w1_left(&f);
}

#[test]
fn the_agents_of_a_workspace_left_open_end_but_the_pane_the_resume_runs_in_does_not() {
    // Typed in the pane the Reviewer has exited from.
    let f = stopped_in_w1(fixed_then_merged(), Some("w1:p3"));
    f.play("build", vec![fix_turn(&f, 1)]);

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    assert_eq!(closed_panes(&f), ["w1:p1", "w1:p2"]);
    assert_only_w1_left(&f);
}

#[test]
fn a_fix_round_resumed_from_elsewhere_closes_the_run_s_workspace() {
    let f = stopped_in_w1(fixed_then_merged(), None);
    let herdr = Rc::clone(&f.herdr);
    let open_then = Rc::new(RefCell::new(None));
    let seen = Rc::clone(&open_then);
    f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::Workspace { .. }) {
            *seen.borrow_mut() = Some(herdr.state().workspaces.len());
        }
    }));
    f.play("build", vec![fix_turn(&f, 1)]);

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    assert_eq!(*open_then.borrow(), Some(0), "w1 was still open as the round opened its own");
    assert_eq!(places_opened(&f)[0], ("workspace".to_string(), fix_tree(&f)));
    assert!(closed_panes(&f).is_empty());
    assert!(f.herdr.state().workspaces.is_empty());
}

#[test]
fn a_fix_round_given_up_by_a_resume_in_the_run_s_workspace_leaves_it_open_to_the_run_s_end() {
    let f = stopped_in_w1(vec![Ok(merged(0, Some(Passed)))], Some("w1:p9"));

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    assert_eq!(f.saved()["watch_fixes"][0]["ended"], "dropped");
    assert_only_w1_left(&f);
}

#[test]
fn a_pane_that_cannot_be_closed_in_a_workspace_left_open_is_only_logged() {
    let f = stopped_in_w1(fixed_then_merged(), Some("w1:p9"));
    f.herdr.state().close_error = Some(crate::herdr::HerdrError::new("internal", "no answer"));
    // The Builder has exited, so the round starts one, whatever became of its old pane.
    f.herdr.state().statuses.clear();
    f.play("build", vec![fix_turn(&f, 1)]);

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    let why = format!("could not close pane w1:p2 of {BUILDER}: herdr internal: no answer");
    assert!(f.told.lines().contains(&why), "{:?}", f.told.lines());
    assert_eq!(started_in(&f), ["w2:p5"]);
}

#[test]
fn a_fix_round_resumed_in_a_workspace_of_the_same_id_in_another_server_closes_the_run_s() {
    let mut f = stopped_in_w1(fixed_then_merged(), Some("w1:p2"));
    f.state.herdr_server = Some(session("octoflow"));
    {
        let mut herdr = f.herdr.state();
        herdr.server = Some(session("work"));
        herdr.foreign_workspaces.insert((session("octoflow"), "w1".into()));
        // The Builder is in the other server, where this one does not find it.
        herdr.statuses.clear();
    }
    f.play("build", vec![fix_turn(&f, 1)]);

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    assert!(f.herdr.state().foreign_workspaces.is_empty());
    assert!(closed_panes(&f).is_empty());
    assert_eq!(f.herdr.state().workspaces, ["w1".to_string()].into());
    assert!(!f.told.lines().iter().any(|line| line.starts_with("leaving ")), "{:?}", f.told.lines());
}

/// Assert that f's resume fails for a Builder still running in the workspace left open, starting and prompting no
/// agent, and that the next one, typed there too once the Builder has exited, finishes the round.
fn assert_waits_for_the_builder_to_exit(mut f: Fixture) {
    f.play("build", vec![fix_turn(&f, 1)]);

    let error = failure(f.workflow(f.as_saved()).run());

    assert!(error.contains(&format!("agent {BUILDER} of the run still runs")), "{error}");
    assert!(started_in(&f).is_empty() && f.herdr.state().prompts.is_empty());
    assert_only_w1_left(&f);

    f.herdr.state().statuses.clear();
    f.herdr.state().close_error = None;
    f.state = RunState::from_saved(&f.saved()).unwrap();
    f.host.state().watched.insert(f.state.pr_url.clone().unwrap(), fixed_then_merged().into());
    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));
    assert_eq!(started_in(&f), ["w2:p5"]);
    assert_only_w1_left(&f);
}

#[test]
fn a_fix_round_starts_only_once_an_agent_whose_pane_cannot_be_closed_has_exited() {
    let f = stopped_in_w1(fixed_then_merged(), Some("w1:p9"));
    f.herdr.state().close_error = Some(crate::herdr::HerdrError::new("internal", "no answer"));
    assert_waits_for_the_builder_to_exit(f);
}

#[test]
fn a_fix_round_starts_only_once_the_agent_that_typed_its_resume_has_exited() {
    assert_waits_for_the_builder_to_exit(stopped_in_w1(fixed_then_merged(), Some("w1:p2")));
}

#[test]
fn a_fix_round_given_up_ends_whole_though_an_agent_of_the_workspace_left_open_runs_on() {
    let f = stopped_in_w1(vec![Ok(merged(0, Some(Passed)))], Some("w1:p2"));

    assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

    let told = format!("agent {BUILDER} of the run still runs");
    assert!(f.told.lines().iter().any(|line| line.contains(&told)), "{:?}", f.told.lines());
    assert_only_w1_left(&f);
}

/// A resume in w1 that gives fix round 1 up and whose save of having left w1 meanwhile happens to, with a commit of the
/// round's on the run's branch; and the resume's error.
fn given_up_as(meanwhile: impl Fn(&FakeHost, &str) + 'static) -> (Fixture, Stopped) {
    let f = stopped_in_w1(vec![Ok(merged(0, Some(Passed)))], Some("w1:p9"));
    f.host.state().branches.insert(BRANCH.into(), FIXED.into());
    let (host, path) = (Rc::clone(&f.host), format!("{}/state.json", f.state.dir()));
    f.herdr.state().before_call = Some(Box::new(move |call| {
        if matches!(call, Call::ClosePane { .. }) {
            meanwhile(&host, &path);
        }
    }));
    let stopped = f.workflow(f.as_saved()).run().expect_err("the save fails");
    (f, stopped)
}

/// Whether f's run moved its branch back to the head the round answered.
fn moved_back(f: &Fixture) -> bool {
    f.told.lines().iter().any(|line| line.starts_with(&format!("moved {BRANCH} back from {FIXED} to ")))
}

#[test]
fn a_fix_round_given_up_is_cleaned_up_though_the_save_after_leaving_the_workspace_fails() {
    let (f, stopped) = given_up_as(|host, path| {
        let full = path.to_string();
        host.state().before_write = Some(Box::new(move |path, _| match path == full {
            true => Err(OrchestratorError("No space left on device".into())),
            false => Ok(()),
        }));
    });
    assert!(matches!(&stopped, Stopped::Failed(e) if e.0.contains("No space left on device")), "{stopped}");
    assert!(moved_back(&f), "{:?}", f.told.lines());
}

#[test]
fn a_run_taken_over_as_it_leaves_the_workspace_leaves_the_round_s_branch_to_its_new_owner() {
    let (f, stopped) = given_up_as(|host, path| {
        let mut saved = RunState::from_text(&host.state().files[path]).unwrap();
        saved.owner.as_mut().expect("a claimed run").pid += 1;
        host.state().files.insert(path.to_string(), saved.to_text());
    });
    assert!(matches!(stopped, Stopped::TakenOver(_)), "{stopped}");
    assert!(!moved_back(&f), "{:?}", f.told.lines());
}

#[test]
fn a_fix_round_whose_resume_cannot_tell_the_run_s_server_from_its_own_closes_nothing_and_starts_no_agent() {
    let mut f = stopped_in_w1(fixed_then_merged(), Some("w1:p9"));
    f.state.herdr_server = Some(session("work"));
    f.herdr.state().reaches_error = Some(crate::herdr::HerdrError::new("internal", "no answer"));

    assert_eq!(failure(f.workflow(f.as_saved()).run()), "herdr internal: no answer");

    assert_eq!(f.herdr.state().calls, []);
    assert_eq!(text(&f.saved(), "workspace_id"), Some("w1".into()));
}
