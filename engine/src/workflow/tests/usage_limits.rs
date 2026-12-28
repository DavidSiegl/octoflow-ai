//! An agent that stops at its subscription's usage limit (Agents::usage_limit): its turn waits, its clock standing
//! still, until the limit resets, or tries again at growing intervals without a reset to go by; then the same session
//! is prompted to continue. The human is told once a wait, the turn's record carries it, and the run fails for one that
//! would outlast LIMIT_WAIT_SECONDS. In most tests the agents' answer to usage_limit is scripted; at the end, a run in
//! herdr reads it from the session log of its claude agent.
//!
//! Not here: how a backend tells a usage limit (crate::acp's tests, crate::herdr's, crate::harness's).

use std::cell::RefCell;

use super::*;
use crate::agents::{Activity, LimitStanding, Seen, Waiting};
use crate::constants::{LIMIT_TRY_SECONDS, POLL_SECONDS};
use crate::harness::UsageLimit;
use crate::host::fake::HOST_EPOCH;
use crate::state::StandingWait;

const D: &str = "/proj/.octoflow-ai/runs/20260929-120000-a1b2c3";
const MINUTE: i64 = 60;
const HOUR: i64 = 3600;

fn build_1() -> String {
    format!("{D}/build-1.md")
}

/// A limit that resets seconds after the workflow's clock reads 0, found at an agent that had not worked.
fn resets(seconds: i64) -> Option<UsageLimit> {
    Some(UsageLimit { resets_at: Some(HOST_EPOCH + seconds), refused_at: 0, worked: false })
}

/// A limit that names no reset, found at an agent that had not worked.
fn no_reset() -> Option<UsageLimit> {
    Some(UsageLimit { resets_at: None, refused_at: 0, worked: false })
}

/// How an agent stopped at limit stands, or one that works for None, its last prompt having come when the workflow's
/// clock read prompted.
fn standing(limit: Option<UsageLimit>, prompted: i64) -> LimitStanding {
    let refused_at = (HOST_EPOCH + prompted) * 1000;
    limit.map_or(LimitStanding::Clear, |l| LimitStanding::Reached(UsageLimit { refused_at, ..l }))
}

/// limit, found at an agent that had worked since the limit before.
fn having_worked(limit: Option<UsageLimit>) -> Option<UsageLimit> {
    limit.map(|l| UsageLimit { worked: true, ..l })
}

/// When, on the workflow's clock, each of the Builder's prompts came, and its text.
type Prompts = Rc<RefCell<Vec<(i64, String)>>>;

/// A default run whose Builder answers its first prompts with limits, one each, and the prompt after them with its
/// report. Returns it with the prompts the Builder will have got.
fn limited(limits: Vec<Option<UsageLimit>>) -> (Fixture, Prompts) {
    let f = Fixture::new(vec![("spec", vec![spec_turn()]), ("review", vec![review_turn(1, APPROVE)])]);
    let prompts = script_builder(&f, limits);
    (f, prompts)
}

/// limited's Builder in f, which has none.
fn script_builder(f: &Fixture, limits: Vec<Option<UsageLimit>>) -> Prompts {
    let prompts = Prompts::default();
    let noting = |mut turn: Turn| -> Turn {
        let (prompts, clock) = (Rc::clone(&prompts), Rc::clone(&f.clock));
        Box::new(move |prompt, state, host| {
            prompts.borrow_mut().push((clock.now() as i64, prompt.to_string()));
            turn(prompt, state, host)
        })
    };
    let mut turns: Vec<Turn> = limits.iter().map(|_| noting(idle())).collect();
    turns.push(noting(build_turn(1)));
    f.play("build", turns);
    let answered = Rc::clone(&prompts);
    f.agents.replace_usage_limit(move |_, role| {
        let answered = answered.borrow();
        let Some(last) = answered.last().filter(|_| role == "build") else { return LimitStanding::Clear };
        standing(limits.get(answered.len() - 1).copied().flatten(), last.0)
    });
    prompts
}

/// How many seconds each of prompts but the first came after the one before it.
fn gaps(prompts: &Prompts) -> Vec<i64> {
    prompts.borrow().windows(2).map(|two| two[1].0 - two[0].0).collect()
}

/// The human's notices of the Builder's waits.
fn waits_told(f: &Fixture) -> Vec<String> {
    f.told.titles().into_iter().filter(|t| t.starts_with("Builder is waiting on ")).collect()
}

/// The record of the run's build-1.md turn.
fn build_1_turn(state: &RunState) -> TurnRecord {
    state.turns.iter().find(|t| t.file == "build-1.md").cloned().expect("a build-1.md turn")
}

/// Whether actual is seconds, or up to two polls more: a limit is found, and its end, at a poll.
fn about(actual: i64, seconds: i64) -> bool {
    (seconds..=seconds + 2 * POLL_SECONDS as i64).contains(&actual)
}

#[test]
fn a_limited_turn_waits_for_the_reset_and_the_same_session_continues_and_ends_it() {
    let (f, prompts) = limited(vec![resets(2 * HOUR)]);
    let mut wf = f.workflow(RunSettings { turn_timeout: 60, ..no_pr() });

    assert_eq!(wf.run(), verdict(APPROVE));

    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 2);
    assert!(about(prompts[1].0, 2 * HOUR), "{prompts:?}");
    assert_eq!(prompts[1].1, continue_prompt(&build_1()));
    // The one agent, never started again.
    assert_eq!(starts(&f).iter().filter(|(name, ..)| name == "build-a1b2c3").count(), 1);
    assert_eq!(waits_told(&f), ["Builder is waiting on claude's usage limit, resets 06:00"]);
    assert!(f.told.lines().contains(&"[build] trying its usage limit again: prompting it to continue".into()));
}

#[test]
fn the_wait_s_seconds_are_the_turn_s_outside_wait_and_no_part_of_its_timeout() {
    let (f, _) = limited(vec![resets(HOUR)]);
    let mut wf = f.workflow(RunSettings { turn_timeout: 60, ..no_pr() });

    assert_eq!(wf.run(), verdict(APPROVE));

    let turn = build_1_turn(wf.state());
    let outside = turn.outside_wait_seconds.expect("the wait is recorded");
    assert!((HOUR - 30..=HOUR + POLL_SECONDS as i64).contains(&outside), "{outside}");
    assert_eq!(turn.waiting_on, None);
}

#[test]
fn a_standing_wait_is_the_turn_s_and_names_its_reset_in_local_time() {
    let (f, _) = limited(vec![resets(HOUR)]);
    f.clock.set_zone(jiff::tz::TimeZone::fixed(jiff::tz::offset(2)));
    let interrupt = f.interrupt.clone();
    f.clock.hook(move |now| {
        if now > 600.0 {
            interrupt.raise();
        }
    });

    assert_eq!(f.workflow(no_pr()).run(), Err(Stopped::Interrupted));

    let saved = RunState::from_saved(&f.saved()).expect("a saved run");
    let Some(StandingWait { on, .. }) = build_1_turn(&saved).waiting_on else { panic!("no standing wait") };
    assert_eq!(on, "claude's usage limit, resets 07:00");
}

#[test]
fn a_limit_without_a_reset_still_to_come_is_tried_after_5_10_20_and_then_every_30_minutes() {
    for limit in [no_reset(), resets(-1)] {
        let (f, prompts) = limited(vec![limit; 5]);

        assert_eq!(f.workflow(RunSettings { turn_timeout: 60, ..no_pr() }).run(), verdict(APPROVE));

        let gaps = gaps(&prompts);
        let expected = [5, 10, 20, 30, 30].map(|minutes| minutes * MINUTE);
        assert_eq!(gaps.len(), expected.len());
        assert!(gaps.iter().zip(expected).all(|(gap, minutes)| about(*gap, minutes)), "{gaps:?}");
        // One wait all through, told once.
        assert_eq!(waits_told(&f), ["Builder is waiting on claude's usage limit, trying again at 04:05"]);
    }
}

#[test]
fn an_agent_limited_again_after_it_worked_starts_a_new_wait() {
    let (f, prompts) = limited(vec![no_reset(), no_reset(), having_worked(no_reset())]);

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    let gaps = gaps(&prompts);
    let expected = [5, 10, 5].map(|minutes| minutes * MINUTE);
    assert!(gaps.iter().zip(expected).all(|(gap, minutes)| about(*gap, minutes)), "{gaps:?}");
    assert_eq!(waits_told(&f).len(), 2);
}

/// A run whose turns may take 60s, and whose Builder is limited 57s into its first prompt; each of the two tries after
/// it stands as trying says, given the seconds since its prompt and when that came, and the prompt after them writes
/// the report. Returns it with the prompts the Builder will have got.
fn limited_at_the_last_second(trying: impl Fn(i64, i64) -> LimitStanding + 'static) -> (Fixture, Prompts) {
    let (f, prompts) = limited(vec![no_reset(); 3]);
    let (asked, clock) = (Rc::clone(&prompts), Rc::clone(&f.clock));
    f.agents.replace_usage_limit(move |_, role| {
        let asked = asked.borrow();
        let Some(last) = asked.last().filter(|_| role == "build") else { return LimitStanding::Clear };
        let since = clock.now() as i64 - last.0;
        match asked.len() {
            1 => standing(no_reset().filter(|_| since >= 57), last.0),
            2 | 3 => trying(since, last.0),
            _ => LimitStanding::Clear,
        }
    });
    (f, prompts)
}

#[test]
fn a_try_that_finds_the_limit_standing_takes_none_of_the_turn_s_time() {
    let (f, prompts) = limited_at_the_last_second(|since, prompted| match since {
        0..12 => LimitStanding::Unsettled,
        _ => standing(no_reset(), prompted),
    });

    assert_eq!(f.workflow(RunSettings { turn_timeout: 60, ..no_pr() }).run(), verdict(APPROVE));

    assert_eq!(prompts.borrow().len(), 4);
}

/// Have f's Builder show as working from its nth prompt on, prompts being those it got.
fn hangs_from(f: &Fixture, prompts: &Prompts, nth: usize) {
    let (herdr, asked) = (Rc::clone(&f.herdr), Rc::clone(prompts));
    f.agents.replace_find(move |run, role| {
        let hangs = role == "build" && asked.borrow().len() >= nth;
        let seen = crate::agents::Agents::find(&*herdr, run, role)?;
        Ok(seen.map(|s| if hangs { Seen { activity: Activity::Working, ..s } } else { s }))
    });
}

#[test]
fn an_agent_limited_at_the_end_of_its_turn_before_still_times_out_when_it_hangs() {
    let (f, prompts) = limited(vec![None]);
    hangs_from(&f, &prompts, 1);
    // What it stands at since the turn before, as it has not worked since.
    f.agents.replace_usage_limit(|_, role| match role {
        "build" => LimitStanding::Unsettled,
        _ => LimitStanding::Clear,
    });
    let interrupt = f.interrupt.clone();
    f.clock.hook(move |now| {
        if now > 1000.0 {
            interrupt.raise();
        }
    });

    let message = failure(f.workflow(RunSettings { turn_timeout: 60, ..no_pr() }).run());

    assert!(message.starts_with("the Builder did not write "), "{message}");
    assert!(about(f.clock.now() as i64, 60), "{}", f.clock.now());
}

/// Which of f's log lines say that a limit is tried again or that its wait is over, in order.
fn tries_and_ends(f: &Fixture) -> Vec<&'static str> {
    let line = |line: String| match line.as_str() {
        "[build] trying its usage limit again: prompting it to continue" => Some("try"),
        "[build] its wait for the usage limit is over" => Some("over"),
        _ => None,
    };
    f.told.lines().into_iter().filter_map(line).collect()
}

#[test]
fn the_log_says_once_when_a_wait_ends() {
    // The Builder writes its report as it is tried, before a poll could see it work.
    let (f, _) = limited(vec![no_reset(); 2]);
    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));
    assert_eq!(tries_and_ends(&f), ["try", "try", "over"]);

    // It works for a while on its try, and then runs into another limit.
    let (f, prompts) = limited(vec![no_reset(); 2]);
    let (asked, clock) = (Rc::clone(&prompts), Rc::clone(&f.clock));
    f.agents.replace_usage_limit(move |_, role| {
        let asked = asked.borrow();
        let Some(last) = asked.last().filter(|_| role == "build") else { return LimitStanding::Clear };
        match (asked.len(), clock.now() as i64 - last.0) {
            (1, _) => standing(no_reset(), last.0),
            (2, 30..) => standing(having_worked(no_reset()), last.0),
            _ => LimitStanding::Clear,
        }
    });
    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));
    assert_eq!(tries_and_ends(&f), ["try", "over", "try", "over"]);
}

#[test]
fn a_wait_that_ends_between_two_polls_is_logged_as_over_and_the_next_one_s_record_starts_anew() {
    // The try's agent has worked and stopped at another limit by the first poll after it.
    let (f, _) = limited(vec![no_reset(), having_worked(no_reset())]);
    let interrupt = f.interrupt.clone();
    f.clock.hook(move |now| {
        if now > 400.0 {
            interrupt.raise();
        }
    });

    assert_eq!(f.workflow(no_pr()).run(), Err(Stopped::Interrupted));

    assert_eq!(tries_and_ends(&f), ["try", "over"]);
    let turn = build_1_turn(&RunState::from_saved(&f.saved()).expect("a saved run"));
    let since = turn.waiting_on.expect("a standing wait").since;
    let since = crate::timestamp::epoch_seconds(&since).expect("a time") - HOST_EPOCH;
    assert!(about(since, 5 * MINUTE), "{since}");
    let first = turn.outside_wait_seconds.expect("the first wait is recorded");
    assert!(about(first, 5 * MINUTE), "{first}");
}

#[test]
fn an_agent_that_hangs_on_its_try_still_times_out() {
    let (f, prompts) = limited_at_the_last_second(|_, _| LimitStanding::Unsettled);
    hangs_from(&f, &prompts, 2);

    let message = failure(f.workflow(RunSettings { turn_timeout: 60, ..no_pr() }).run());

    assert!(message.starts_with("the Builder did not write "), "{message}");
    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 2);
    let hung = f.clock.now() as i64 - prompts[1].0;
    let most = LIMIT_TRY_SECONDS as i64 + 60;
    assert!((LIMIT_TRY_SECONDS as i64..=most).contains(&hung), "{hung}");
    assert_eq!(tries_and_ends(&f), ["try", "over"]);
}

#[test]
fn a_wait_s_record_goes_on_through_its_tries() {
    let (f, prompts) = limited(vec![no_reset(); 3]);
    let interrupt = f.interrupt.clone();
    let asked = Rc::clone(&prompts);
    f.clock.hook(move |_| {
        if asked.borrow().len() == 3 {
            interrupt.raise();
        }
    });

    assert_eq!(f.workflow(no_pr()).run(), Err(Stopped::Interrupted));

    let turn = build_1_turn(&RunState::from_saved(&f.saved()).expect("a saved run"));
    let since = turn.waiting_on.expect("a standing wait").since;
    let since = crate::timestamp::epoch_seconds(&since).expect("a time") - HOST_EPOCH;
    assert!(since < MINUTE, "{since}");
    assert_eq!(turn.outside_wait_seconds, None);
}

#[test]
fn a_codex_agent_s_wait_names_codex_and_its_reset_or_when_it_is_tried_again() {
    let codex = || {
        let harnesses = [("build".to_string(), "codex".to_string())].into_iter().collect();
        RunSettings { agents: AgentSettings { harnesses, ..no_pr().agents }, ..no_pr() }
    };
    for (limit, when) in [(no_reset(), "trying again at 04:05"), (resets(2 * HOUR), "resets 06:00")] {
        let (f, _) = limited(vec![limit]);

        assert_eq!(f.workflow(codex()).run(), verdict(APPROVE));

        assert_eq!(waits_told(&f), [format!("Builder is waiting on codex's usage limit, {when}")]);
    }

    let (f, prompts) = limited(vec![resets(7 * HOUR)]);
    let message = failure(f.workflow(codex()).run());
    let named = "the Builder stopped at codex's usage limit, which resets at 2026-10-03 11:00, later than the 6 hours";
    assert!(message.starts_with(named), "{message}");
    assert_eq!(prompts.borrow().len(), 1);
}

#[test]
fn a_reset_more_than_6_hours_away_fails_the_run_at_once() {
    let (f, prompts) = limited(vec![resets(7 * HOUR)]);

    let message = failure(f.workflow(no_pr()).run());

    assert_eq!(
        message,
        "the Builder stopped at claude's usage limit, which resets at 2026-10-03 11:00, later than the 6 hours a run \
         waits; a resume continues the run, and one with --role-agent build=HARNESS continues it with another agent \
         once this claude has quit; see pane w1:p2"
    );
    assert_eq!(prompts.borrow().len(), 1);
    assert!(f.clock.now() < 60.0, "{}", f.clock.now());
    assert_eq!(waits_told(&f), [""; 0]);
}

#[test]
fn tries_that_reach_6_hours_fail_the_run_then() {
    let (f, prompts) = limited(vec![no_reset(); 50]);

    let message = failure(f.workflow(no_pr()).run());

    assert_eq!(
        message,
        "the Builder stopped at claude's usage limit, which did not reset in the 6 hours a run waits; a resume \
         continues the run, and one with --role-agent build=HARNESS continues it with another agent once this claude \
         has quit; see pane w1:p2"
    );
    let prompts = prompts.borrow();
    let last = prompts.last().expect("a prompt").0 - prompts[0].0;
    assert!(about(last, 6 * HOUR), "{last}");
    assert_eq!(waits_told(&f).len(), 1);
}

#[test]
fn a_limited_agent_is_neither_stalled_nor_open_to_the_human_s_message() {
    let (f, _) = limited(vec![resets(HOUR)]);
    let waits: Rc<RefCell<Vec<(String, Waiting)>>> = Rc::default();
    let opened = Rc::clone(&waits);
    f.agents.replace_await_human(move |_, role, why| opened.borrow_mut().push((role.to_string(), why)));

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert!(!f.told.titles().iter().any(|t| t.contains("is idle")), "{:?}", f.told.titles());
    assert!(!waits.borrow().iter().any(|(role, _)| role == "build"), "{:?}", waits.borrow());
}

#[test]
fn a_limit_still_being_recorded_opens_no_interview_to_the_human_s_message() {
    let f = Fixture::new(vec![
        ("spec", vec![idle(), spec_turn()]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    let clock = Rc::clone(&f.clock);
    f.agents.replace_usage_limit(move |_, role| match clock.now() as i64 {
        _ if role != "spec" => LimitStanding::Clear,
        0..5 => LimitStanding::Unsettled,
        5..HOUR => standing(resets(HOUR), 0),
        _ => LimitStanding::Clear,
    });
    let opened: Rc<RefCell<Vec<String>>> = Rc::default();
    let noted = Rc::clone(&opened);
    f.agents.replace_await_human(move |_, role, _| noted.borrow_mut().push(role.to_string()));

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert_eq!(prompts_to(&f, "spec-a1b2c3"), 2);
    assert!(!opened.borrow().contains(&"spec".to_string()), "{opened:?}");
}

#[test]
fn a_limited_interview_waits_as_any_other_turn() {
    let f = Fixture::new(vec![
        ("spec", vec![idle(), spec_turn()]),
        ("build", vec![build_turn(1)]),
        ("review", vec![review_turn(1, APPROVE)]),
    ]);
    let herdr = Rc::clone(&f.herdr);
    f.agents.replace_usage_limit(move |_, role| {
        let prompted = |c: &&Call| matches!(c, Call::Prompt { name, .. } if name == "spec-a1b2c3");
        let prompts = herdr.state().calls.iter().filter(prompted).count();
        standing(resets(HOUR).filter(|_| role == "spec" && prompts == 1), 0)
    });

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert_eq!(prompts_to(&f, "spec-a1b2c3"), 2);
    let told = "Spec Collector is waiting on claude's usage limit, resets 05:00";
    assert_eq!(f.told.titles().iter().filter(|t| *t == told).count(), 1, "{:?}", f.told.titles());
}

#[test]
fn a_run_resumed_out_of_its_wait_prompts_the_session_and_waits_again_only_if_the_limit_still_holds() {
    for still in [true, false] {
        let mut state = saved_run("build", 1, &["spec", "build"]);
        state.prompted = Some("build-1.md".to_string());
        state.pull_request = false;
        let host = Rc::new(FakeHost::default());
        host.write(&format!("{D}/spec.md"), SPEC, false).unwrap();
        let review = vec![("review", vec![review_turn(1, APPROVE)])];
        let f = Fixture::resume(host, state, review, &[], &[("build", "s-build")]);
        let prompts = script_builder(&f, if still { vec![resets(HOUR)] } else { vec![] });
        let mut wf = f.workflow(f.as_saved());
        let mut record = wf.turn_record("build", "build-1.md", Some(HOST_EPOCH - 200));
        let since = crate::timestamp::iso_utc(HOST_EPOCH - 100);
        record.waiting_on = Some(StandingWait { on: "claude's usage limit, resets 05:00".to_string(), since });
        wf.state.turns.open(record);

        assert_eq!(wf.run(), verdict(APPROVE));

        let prompts = prompts.borrow();
        assert_eq!(prompts.len(), if still { 2 } else { 1 });
        assert!(prompts.iter().all(|(_, text)| *text == continue_prompt(&build_1())), "{prompts:?}");
        assert_eq!(waits_told(&f).len(), usize::from(still));
        assert_eq!(build_1_turn(wf.state()).waiting_on, None);
    }
}

/// Lines of a Claude Code session log, as the runs in herdr below have their Builder log them.
const PROMPTED: &str = r#"{"type": "user", "isSidechain": false}"#;
const WORKED: &str = r#"{"type": "assistant", "isSidechain": false, "message": {"model": "claude-opus-5-6"}}"#;

/// The line a claude agent logs at a limit that resets seconds after the workflow's clock reads 0, on the host's clock;
/// log_builder puts the time in place of AT.
fn limit_logged(seconds: i64) -> String {
    let resets_at = HOST_EPOCH + seconds;
    format!(
        r#"{{"type": "assistant", "timestamp": "AT", "isSidechain": false, "error": "rate_limit", "apiError": "usage_limit_reached", "quotaLimits": {{"resetsAt": {resets_at}}}}}"#
    )
}

/// Add lines to the session log of f's Builder, which has started.
fn log_builder(herdr: &crate::herdr::fake::FakeHerdr, host: &FakeHost, lines: &[&str]) {
    let session = herdr.state().sessions["build-a1b2c3"].clone();
    let at = crate::timestamp::iso_utc(host.now().expect("the host's time"));
    let mut h = host.state();
    let log = h.session_logs.entry(("claude".to_string(), session)).or_default();
    lines.iter().for_each(|line| *log += &(line.replace("AT", &at) + "\n"));
}

/// A default run in herdr whose Builder answers as script_logging says. Returns it with the prompts the Builder will
/// have got.
fn logging(answers: Vec<(String, Turn)>) -> (Fixture, Prompts) {
    let f = Fixture::new(vec![("spec", vec![spec_turn()]), ("review", vec![review_turn(1, APPROVE)])]);
    let prompts = script_logging(&f, answers);
    (f, prompts)
}

/// Have f's Builder, which has no turns yet, log each of answers in turn after its prompt, and then play the turn
/// beside it. Returns the prompts it will have got.
fn script_logging(f: &Fixture, answers: Vec<(String, Turn)>) -> Prompts {
    let prompts = Prompts::default();
    let turns = answers.into_iter().map(|(answer, mut turn)| -> Turn {
        let (herdr, prompts, clock) = (Rc::clone(&f.herdr), Rc::clone(&prompts), Rc::clone(&f.clock));
        Box::new(move |prompt, state, host| {
            prompts.borrow_mut().push((clock.now() as i64, prompt.to_string()));
            log_builder(&herdr, host, &[PROMPTED, &answer]);
            turn(prompt, state, host)
        })
    });
    f.play("build", turns.collect());
    prompts
}

/// How often f's Builder's session log has been read.
fn log_reads(herdr: &crate::herdr::fake::FakeHerdr, host: &FakeHost) -> usize {
    let session = herdr.state().sessions["build-a1b2c3"].clone();
    host.state().session_logs_read.iter().filter(|(_, read)| *read == session).count()
}

#[test]
fn a_claude_agent_idle_at_a_limit_in_herdr_is_waited_for_and_its_session_continues() {
    let (f, prompts) = logging(vec![
        (limit_logged(2 * HOUR), idle()),
        (limit_logged(3 * HOUR), idle()),
        (WORKED.to_string(), build_turn(1)),
    ]);
    let mut wf = f.workflow(RunSettings { turn_timeout: 60, ..no_pr() });

    assert_eq!(wf.run(), verdict(APPROVE));

    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 3);
    // The resets are the host's time, which is far from the orchestrator's.
    assert!(about(prompts[1].0, 2 * HOUR) && about(prompts[2].0, 3 * HOUR), "{prompts:?}");
    assert_eq!(prompts[2].1, continue_prompt(&build_1()));
    assert_eq!(starts(&f).iter().filter(|(name, ..)| name == "build-a1b2c3").count(), 1);
    assert_eq!(waits_told(&f), ["Builder is waiting on claude's usage limit, resets 06:00"]);
    assert_eq!(tries_and_ends(&f), ["try", "try", "over"]);
    assert!(!f.told.titles().iter().any(|t| t.contains("is idle")), "{:?}", f.told.titles());
}

#[test]
fn a_working_claude_agent_s_log_is_not_read_in_its_turn() {
    let (f, _) = logging(vec![(WORKED.to_string(), showing("working"))]);
    let (herdr, host) = (Rc::clone(&f.herdr), Rc::clone(&f.host));
    let reads = Rc::new(RefCell::new(None));
    let counted = Rc::clone(&reads);
    f.clock.hook(move |now| {
        if now > 600.0 && counted.borrow().is_none() {
            *counted.borrow_mut() = Some(log_reads(&herdr, &host));
            host.write(&build_1(), "built", false).expect("the report");
        }
    });

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert_eq!(*reads.borrow(), Some(0));
}

#[test]
fn an_idle_claude_agent_without_a_log_that_can_be_read_is_told_as_idle_and_times_out() {
    for unreadable in [false, true] {
        let (f, _) = logging(vec![(limit_logged(HOUR), idle())]);
        match unreadable {
            true => f.host.state().session_logs_error = Some("cat: Permission denied".to_string()),
            false => {
                // Gone before the first look at it.
                let host = Rc::clone(&f.host);
                f.agents.replace_find({
                    let herdr = Rc::clone(&f.herdr);
                    move |run, role| {
                        host.state().session_logs.clear();
                        crate::agents::Agents::find(&*herdr, run, role)
                    }
                });
            }
        }

        let message = failure(f.workflow(RunSettings { turn_timeout: 300, ..no_pr() }).run());

        assert!(message.starts_with("the Builder did not write "), "{message}");
        assert!(about(f.clock.now() as i64, 300), "{}", f.clock.now());
        assert_eq!(waits_told(&f), [""; 0]);
        assert!(f.told.titles().contains(&"Builder is idle without writing build-1.md".to_string()));
    }
}

#[test]
fn a_limited_agent_the_human_gets_going_in_its_pane_is_waited_for_no_longer_and_not_prompted() {
    for activity in ["working", "blocked"] {
        let (f, prompts) = logging(vec![(limit_logged(HOUR), idle())]);
        let (herdr, host) = (Rc::clone(&f.herdr), Rc::clone(&f.host));
        f.clock.hook(move |now| {
            if now > 600.0 {
                herdr.state().statuses.insert("build-a1b2c3".to_string(), activity.to_string());
            }
            // Past the limit's reset.
            if now > HOUR as f64 + 60.0 && host.read(&build_1()).expect("a read").is_none() {
                host.write(&build_1(), "built", false).expect("the report");
            }
        });
        let mut wf = f.workflow(RunSettings { turn_timeout: 2 * HOUR as u64, ..no_pr() });

        assert_eq!(wf.run(), verdict(APPROVE));

        assert_eq!(prompts.borrow().len(), 1, "{activity}");
        assert_eq!(tries_and_ends(&f), ["over"], "{activity}");
        let outside = build_1_turn(wf.state()).outside_wait_seconds.expect("the wait is recorded");
        assert!(about(outside, 600), "{activity}: {outside}");
    }
}

#[test]
fn a_dialog_in_a_limited_agent_s_pane_leaves_its_wait_as_it_was() {
    let unnamed = limit_logged(0).replace("resetsAt", "none");
    for (limit, tried_at, told) in
        [(limit_logged(2 * HOUR), 2 * HOUR, "resets 06:00"), (unnamed, 5 * MINUTE, "trying again at 04:05")]
    {
        let (f, prompts) = logging(vec![(limit, idle()), (WORKED.to_string(), build_turn(1))]);
        let (herdr, asked) = (Rc::clone(&f.herdr), Rc::clone(&prompts));
        f.clock.hook(move |now| {
            if asked.borrow().len() == 1 {
                let activity = if (100.0..130.0).contains(&now) { "blocked" } else { "idle" };
                herdr.state().statuses.insert("build-a1b2c3".to_string(), activity.to_string());
            }
        });

        assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

        assert_eq!(waits_told(&f), [format!("Builder is waiting on claude's usage limit, {told}")]);
        let prompts = prompts.borrow();
        assert_eq!(prompts.len(), 2);
        assert!(about(prompts[1].0, tried_at), "{prompts:?}");
    }
}

#[test]
fn a_try_the_log_has_yet_to_record_is_no_second_limit() {
    let (f, prompts) = logging(vec![(limit_logged(HOUR), idle())]);
    // The first try is logged, with its refusal, only 10 seconds after it.
    let (host, herdr, asked, clock) =
        (Rc::clone(&f.host), Rc::clone(&f.herdr), Rc::clone(&prompts), Rc::clone(&f.clock));
    let unlogged: Turn = Box::new(move |prompt, _, _| {
        asked.borrow_mut().push((clock.now() as i64, prompt.to_string()));
        "idle".to_string()
    });
    let (asked, clock) = (Rc::clone(&prompts), Rc::clone(&f.clock));
    let mut build = build_turn(1);
    let last: Turn = Box::new(move |prompt, state, host| {
        asked.borrow_mut().push((clock.now() as i64, prompt.to_string()));
        build(prompt, state, host)
    });
    f.play("build", vec![unlogged, last]);
    let (asked, logged) = (Rc::clone(&prompts), std::cell::Cell::new(false));
    f.clock.hook(move |now| {
        let tried = asked.borrow().get(1).map(|p| p.0 as f64);
        if tried.is_some_and(|at| now > at + 10.0) && !logged.replace(true) {
            log_builder(&herdr, &host, &[PROMPTED, &limit_logged(2 * HOUR)]);
        }
    });

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert_eq!(waits_told(&f).len(), 1);
    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 3);
    assert!(about(prompts[2].0, 2 * HOUR), "{prompts:?}");
}

#[test]
fn a_try_refused_before_herdr_could_see_it_work_is_taken() {
    let (f, prompts) = logging(vec![
        (limit_logged(HOUR), idle()),
        (limit_logged(2 * HOUR), idle()),
        (WORKED.to_string(), build_turn(1)),
    ]);
    let herdr = Rc::clone(&f.herdr);
    f.herdr.state().wait_with = Some(Box::new(move |name, timeout_ms, until| match name {
        "build-a1b2c3" => Err(crate::herdr::HerdrError::new("timeout", "agent wait timed out")),
        _ => herdr.own_wait(name, timeout_ms, until),
    }));

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    assert_eq!(prompts.borrow().len(), 3);
    assert!(!f.told.lines().iter().any(|line| line.contains("did not take its prompt")), "{:?}", f.told.lines());
}

#[test]
fn a_prompt_refused_before_herdr_could_see_it_work_is_taken_though_herdr_learnt_its_session_only_since() {
    let (f, prompts) = logging(vec![(limit_logged(HOUR), idle()), (WORKED.to_string(), build_turn(1))]);
    let herdr = Rc::clone(&f.herdr);
    f.herdr.state().wait_with = Some(Box::new(move |name, timeout_ms, until| match name {
        "build-a1b2c3" => Err(crate::herdr::HerdrError::new("timeout", "agent wait timed out")),
        _ => herdr.own_wait(name, timeout_ms, until),
    }));
    let (herdr, prompted) = (Rc::clone(&f.herdr), Rc::clone(&prompts));
    f.agents.replace_find(move |run, role| {
        let unknown = role == "build" && prompted.borrow().is_empty();
        let seen = crate::agents::Agents::find(&*herdr, run, role)?;
        Ok(seen.map(|seen| Seen { session: seen.session.filter(|_| !unknown), ..seen }))
    });

    assert_eq!(f.workflow(no_pr()).run(), verdict(APPROVE));

    let prompts = prompts.borrow();
    assert_eq!(prompts.len(), 2);
    assert!(about(prompts[1].0, HOUR), "{prompts:?}");
}

#[test]
fn a_run_resumed_beside_its_limited_agent_prompts_it_at_once_and_waits_only_if_it_is_refused_again() {
    for still in [true, false] {
        let mut state = saved_run("build", 1, &["spec", "build"]);
        state.prompted = Some("build-1.md".to_string());
        state.pull_request = false;
        let host = Rc::new(FakeHost::default());
        host.write(&format!("{D}/spec.md"), SPEC, false).unwrap();
        let review = vec![("review", vec![review_turn(1, APPROVE)])];
        let f = Fixture::resume(host, state, review, &["build"], &[("build", "s-build")]);
        {
            let mut h = f.herdr.state();
            h.statuses.insert("build-a1b2c3".to_string(), "idle".to_string());
            h.sessions.insert("build-a1b2c3".to_string(), "s-build".to_string());
        }
        // Its reset is an hour past.
        log_builder(&f.herdr, &f.host, &[PROMPTED, &limit_logged(-HOUR)]);
        let prompts = script_logging(
            &f,
            match still {
                true => vec![(limit_logged(HOUR), idle()), (WORKED.to_string(), build_turn(1))],
                false => vec![(WORKED.to_string(), build_turn(1))],
            },
        );

        assert_eq!(f.workflow(f.as_saved()).run(), verdict(APPROVE));

        let prompts = prompts.borrow();
        assert_eq!(prompts.len(), if still { 2 } else { 1 });
        assert!(prompts[0].0 < 5, "{prompts:?}");
        assert!(prompts.iter().all(|(_, text)| *text == continue_prompt(&build_1())), "{prompts:?}");
        assert_eq!(waits_told(&f).len(), usize::from(still));
    }
}
