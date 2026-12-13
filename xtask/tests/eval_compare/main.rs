//! `cargo xtask eval-compare`, xtask::eval_compare, over the result files in results/: one config per rule that trips
//! it and nothing else (fewer-passes, task-lost, more-rounds, eval-broken), one whose files are equal, one with a
//! single file, and one with a file of an older version between two equal ones. report.md is their report, pinned.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use xtask::eval_compare::{compare, Rule, ENGINE_ERROR_EXIT};

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/eval_compare/results")
}

fn eval_compare(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xtask")).args(["eval-compare", "--results"]).arg(dir).output().expect("xtask runs")
}

/// A directory holding only the fixture files of configs, removed when dropped.
fn results_of(configs: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("xtask-eval-compare-test-").tempdir().expect("a temporary directory");
    for entry in fs::read_dir(fixtures()).expect("the fixtures are listed") {
        let path = entry.expect("a fixture entry").path();
        let name = path.file_name().and_then(|n| n.to_str()).expect("a fixture's name").to_string();
        if configs.iter().any(|config| name.strip_suffix(".jsonl").is_some_and(|stem| stem[11..] == **config)) {
            fs::copy(&path, dir.path().join(&name)).expect("the fixture is copied");
        }
    }
    dir
}

fn tripped(config: &str) -> Vec<Rule> {
    let comparison = compare(&fixtures()).expect("the fixtures compare");
    comparison.tripped.get(config).cloned().unwrap_or_else(|| panic!("{config} was compared"))
}

#[test]
fn fewer_passes_trips_alone() {
    assert_eq!(tripped("fewer-passes"), [Rule::FewerPasses]);
}

#[test]
fn a_task_lost_trips_alone() {
    // `feature` passed every trial before and is not in the newer file: not run is not lost.
    assert_eq!(tripped("task-lost"), [Rule::TaskLost]);
    let report = compare(&fixtures()).expect("the fixtures compare").report;
    assert!(report.contains("- **task lost**: passed every trial before, none now: bugfix.\n"), "{report}");
}

#[test]
fn more_rounds_trips_alone() {
    assert_eq!(tripped("more-rounds"), [Rule::MoreRounds]);
}

#[test]
fn an_engine_error_trips_eval_broken_alone() {
    // The older file's same trial ended in an engine error too: the rule reads the newer file alone.
    assert_eq!(tripped("eval-broken"), [Rule::EvalBroken]);
}

#[test]
fn equal_records_trip_nothing_and_exit_0() {
    assert_eq!(tripped("equal"), []);
    let dir = results_of(&["equal"]);
    let output = eval_compare(dir.path());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("No regression."), "{output:?}");
}

#[test]
fn a_config_with_one_file_exits_0_and_says_so() {
    assert!(!compare(&fixtures()).expect("the fixtures compare").tripped.contains_key("one-file"));
    let dir = results_of(&["one-file"]);
    let output = eval_compare(dir.path());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("`2026-12-13-one-file.jsonl` only: no earlier version-2 file to compare with."),
        "{stdout}"
    );
}

#[test]
fn a_file_of_an_older_version_is_skipped() {
    // The skipped file between them fails every trial; compared, it would trip fewer passes and task lost. Its lines
    // name the exit status `exit_status`, as a version without engine_exit could, which must not make it unreadable.
    assert_eq!(tripped("old-version"), []);
    let report = compare(&fixtures()).expect("the fixtures compare").report;
    assert!(report.contains("`2026-11-29-old-version.jsonl` → `2026-12-13-old-version.jsonl`"), "{report}");
    assert!(report.contains("Skipped, not all version 2: `2026-12-06-old-version.jsonl`."), "{report}");
}

#[test]
fn harness_versions_show_where_recorded() {
    let report = compare(&fixtures()).expect("the fixtures compare").report;
    assert!(report.contains("Harnesses: claude 2.1.0 (Claude Code) → 2.2.0 (Claude Code)."), "{report}");
    let fewer = report.split("## ").find(|section| section.starts_with("fewer-passes")).expect("its section");
    assert!(!fewer.contains("Harnesses:"), "{fewer}");
}

#[test]
fn the_fixtures_report_is_pinned_and_exits_1() {
    let comparison = compare(&fixtures()).expect("the fixtures compare");
    assert_eq!(comparison.report, include_str!("report.md"));
    assert!(comparison.regressed());
    let output = eval_compare(&fixtures());
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), include_str!("report.md"));
}

#[test]
fn an_unreadable_file_exits_2_naming_it() {
    for (text, why) in
        [("not json\n", "line 1"), ("{\"version\": 2, \"task\": \"docs\", \"engine_exit\": 0}\n", "line 1: it lacks")]
    {
        let dir = results_of(&["equal"]);
        let bad = dir.path().join("2026-12-20-equal.jsonl");
        fs::write(&bad, text).expect("the bad file is written");
        let output = eval_compare(dir.path());
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains(&format!("could not read the result file {}: {why}", bad.display())), "{stderr}");
    }
}

#[test]
fn the_engine_error_exit_is_the_engine_s() {
    assert_eq!(ENGINE_ERROR_EXIT, i64::from(octoflow_engine::constants::EXIT_ERROR));
}
