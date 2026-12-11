//! The Interrupt as a value: raised, caught and raised again, its sleeps and the commands' watches. Its signals
//! (by_signals, exit) are engine/tests/signals.rs's, in processes of its own.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::*;

#[test]
fn raised_until_caught_and_raised_again() {
    let interrupt = Interrupt::new();
    assert!(!interrupt.is_raised());
    let clone = interrupt.clone();
    clone.raise();
    assert!(interrupt.is_raised());
    interrupt.catch();
    assert!(!clone.is_raised());
    clone.raise();
    assert!(interrupt.is_raised());
    assert!(format!("{interrupt:?}").contains("raised: 2"));
}

#[test]
fn a_sleep_ends_at_a_raise() {
    let interrupt = Interrupt::new();
    let start = Instant::now();
    interrupt.sleep(Duration::from_millis(50));
    assert!(start.elapsed() >= Duration::from_millis(50));
    let raiser = interrupt.clone();
    let raising = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        raiser.raise();
    });
    let start = Instant::now();
    interrupt.sleep(Duration::from_secs(600));
    assert!(start.elapsed() < Duration::from_secs(60));
    raising.join().unwrap();
    // Pending, it sleeps not at all; caught, it sleeps again.
    interrupt.sleep(Duration::from_secs(600));
    interrupt.catch();
    let start = Instant::now();
    interrupt.sleep(Duration::from_millis(50));
    assert!(start.elapsed() >= Duration::from_millis(50));
}

#[test]
fn a_watch_hears_each_raise_while_it_lasts() {
    let interrupt = Interrupt::new();
    let woken = std::sync::Arc::new(AtomicU32::new(0));
    let counter = woken.clone();
    let watch = interrupt.watch(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    let watch = watch.expect("not pending");
    interrupt.raise();
    interrupt.catch();
    interrupt.raise();
    assert_eq!(woken.load(Ordering::SeqCst), 2);
    assert!(watch.interrupted());
    // Ended, it hears no more.
    interrupt.raise();
    assert_eq!(woken.load(Ordering::SeqCst), 2);
    // While pending, no command is watched, so none starts; once caught, one is, and one that hears no raise says so.
    assert!(interrupt.watch(|| {}).is_none());
    interrupt.catch();
    assert!(!interrupt.watch(|| {}).expect("caught").interrupted());
}

#[test]
fn a_finally_runs_its_commands_and_leaves_it_pending() {
    let interrupt = Interrupt::new();
    // Not pending: nothing changes.
    assert!(interrupt.finally(|| interrupt.watch(|| {}).is_some()));
    assert!(!interrupt.is_raised());
    interrupt.raise();
    assert!(interrupt.finally(|| interrupt.watch(|| {}).is_some()), "a command could not start in the finally");
    assert!(interrupt.is_raised());
    // Raised during it, it is pending after it too.
    interrupt.catch();
    interrupt.finally(|| interrupt.raise());
    assert!(interrupt.is_raised());
}

#[test]
fn a_sleep_too_long_for_the_clock_waits_for_the_raise() {
    let interrupt = Interrupt::new();
    let raiser = interrupt.clone();
    let raising = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(50));
        raiser.raise();
    });
    interrupt.sleep(Duration::MAX);
    raising.join().unwrap();
}

#[test]
fn waiting_for_commands_ends_when_the_last_watch_does_or_at_its_bound() {
    let interrupt = Interrupt::new();
    let start = Instant::now();
    interrupt.wait_for_commands(Duration::from_secs(10));
    assert!(start.elapsed() < Duration::from_secs(1), "no command watches it, so nothing is waited for");

    // A command that stops 100 ms after the raise is waited for, and no longer.
    std::thread::scope(|threads| {
        let watch = interrupt.watch(|| {}).expect("not pending");
        let start = Instant::now();
        threads.spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(watch);
        });
        interrupt.raise();
        interrupt.wait_for_commands(Duration::from_secs(10));
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(100) && waited < Duration::from_secs(5), "waited {waited:?}");
    });

    // One that never stops is waited for until the bound.
    interrupt.catch();
    let _watch = interrupt.watch(|| {}).expect("caught");
    let start = Instant::now();
    interrupt.wait_for_commands(Duration::from_millis(100));
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(100) && waited < Duration::from_secs(5), "waited {waited:?}");
}

#[test]
fn a_child_is_raised_by_its_parent_and_its_finally_leaves_the_parent_raised() {
    let parent = Interrupt::new();
    let child = parent.child();
    assert!(!child.is_raised());
    // What a command watching the child would hear.
    let woken = std::sync::Arc::new(AtomicU32::new(0));
    let counter = woken.clone();
    let watch = child.watch(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    });
    parent.raise();
    assert!(child.is_raised());
    assert_eq!(woken.load(Ordering::SeqCst), 1);
    drop(watch);
    // The child's finally and catch are its own: the parent stays pending through both.
    child.finally(|| assert!(parent.is_raised() && !child.is_raised()));
    child.catch();
    assert!(parent.is_raised());
    // Raised again, the parent raises the caught child again.
    parent.raise();
    assert!(child.is_raised());
    // Dropped, the child hears the parent no more.
    let orphan = Interrupt::clone(&child);
    drop(child);
    orphan.catch();
    parent.raise();
    assert!(!orphan.is_raised());
}

#[test]
fn a_child_made_while_its_parent_is_pending_is_raised_and_waited_for() {
    let parent = Interrupt::new();
    parent.raise();
    std::thread::scope(|threads| {
        let child = parent.child();
        assert!(child.is_raised());
        let start = Instant::now();
        threads.spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(child);
        });
        parent.wait_for_commands(Duration::from_secs(10));
        let waited = start.elapsed();
        assert!(waited >= Duration::from_millis(100) && waited < Duration::from_secs(5), "waited {waited:?}");
    });
}
