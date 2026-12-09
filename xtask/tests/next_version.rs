//! ci/next-version.sh, which derives the version a build of main releases: the highest release HEAD contains, raised
//! by the highest level among the change files merged since.

mod release_repo;

use release_repo::{change, Repo};
use std::process::Output;

/// The script's run at the repository's HEAD.
fn run(repo: &Repo) -> Output {
    repo.run("ci/next-version.sh", &[])
}

/// What the script printed at the repository's HEAD; panics with its standard error when it did not exit 0.
fn printed(repo: &Repo) -> String {
    let output = run(repo);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The script's exit code and standard error at the repository's HEAD, its standard output asserted empty.
fn failed(repo: &Repo) -> (Option<i32>, String) {
    let output = run(repo);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn each_level_raises_the_highest_release_by_its_own_part() {
    for (level, version) in [("patch", "0.9.1\n"), ("minor", "0.10.0\n"), ("major", "1.0.0\n")] {
        let repo = Repo::new();
        repo.merge("a-change", &change(level, "a note\n"));
        assert_eq!(printed(&repo), version, "{level}");
    }
}

#[test]
fn the_highest_level_of_several_wins_in_a_folded_build() {
    // Main's builds fold the merges queued meanwhile into one: its derivation takes every change file since v0.9.0.
    let repo = Repo::new();
    repo.merge("first", &change("patch", ""));
    repo.merge("second", &change("minor", ""));
    repo.merge("third", &change("patch", ""));
    assert_eq!(printed(&repo), "0.10.0\n");
    repo.merge("fourth", &change("major", ""));
    assert_eq!(printed(&repo), "1.0.0\n");
}

#[test]
fn only_change_files_added_since_the_highest_release_count() {
    // 0.10.0 sorts above 0.9.1 as a version, not as text; a tag that is no plain version is no release.
    let repo = Repo::new();
    repo.merge("released-minor", &change("minor", ""));
    repo.tag("v0.10.0");
    repo.tag("v0.9.1");
    repo.merge("next", &change("patch", ""));
    repo.tag("v0.11.0-rc.1");
    repo.tag("nightly");
    assert_eq!(printed(&repo), "0.10.1\n");
}

#[test]
fn no_change_file_since_the_highest_release_releases_nothing() {
    let repo = Repo::new();
    // HEAD is the release itself.
    assert_eq!(printed(&repo), "");
    repo.commit(&[("docs/guide.md", "words\n")], "docs only");
    assert_eq!(printed(&repo), "");
}

#[test]
fn a_re_run_of_an_older_build_after_a_newer_release_releases_nothing() {
    let repo = Repo::new();
    repo.merge("older", &change("patch", ""));
    let older = repo.head();
    repo.merge("newer", &change("minor", ""));
    repo.tag("v0.10.0");
    repo.git(&["checkout", "--quiet", &older]);
    assert_eq!(printed(&repo), "");
    // The build that released, run again.
    repo.git(&["checkout", "--quiet", "v0.10.0"]);
    assert_eq!(printed(&repo), "");
}

#[test]
fn a_change_file_without_a_valid_level_fails_naming_it() {
    let repo = Repo::new();
    repo.merge("good", &change("patch", ""));
    repo.merge("bad", &change("huge", "a note\n"));
    let (code, stderr) = failed(&repo);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("docs/releases/changes/bad.md: its first line is \"Level: huge\""), "{stderr}");

    let repo = Repo::new();
    repo.merge("no-level", "just a note\n");
    let (code, stderr) = failed(&repo);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("docs/releases/changes/no-level.md: its first line is \"just a note\""), "{stderr}");
}

#[test]
fn only_md_files_directly_in_the_directory_are_change_files() {
    let repo = Repo::new();
    repo.commit(
        &[("docs/releases/changes/.gitkeep", ""), ("docs/releases/changes/old/notes.md", "no level\n")],
        "files that are no change files",
    );
    repo.merge("a-change", &change("patch", ""));
    assert_eq!(printed(&repo), "0.9.1\n");
}

#[test]
fn a_change_file_with_a_non_ascii_name_counts() {
    let repo = Repo::new();
    repo.merge("übersetzung", &change("minor", ""));
    assert_eq!(printed(&repo), "0.10.0\n");
}

#[test]
fn a_crlf_level_line_is_valid() {
    let repo = Repo::new();
    repo.merge("windows", "Level: minor\r\n\r\na note\r\n");
    assert_eq!(printed(&repo), "0.10.0\n");
}

#[test]
fn a_repository_without_a_release_tag_fails() {
    let repo = Repo::new();
    repo.git(&["tag", "-d", "v0.9.0"]);
    repo.merge("a-change", &change("patch", ""));
    let (code, stderr) = failed(&repo);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("no release tag is HEAD or an ancestor of it"), "{stderr}");
}

#[test]
fn a_highest_release_that_is_no_x_y_z_version_fails() {
    let repo = Repo::new();
    repo.commit(&[], "two parts");
    repo.tag("v1.0");
    repo.merge("a-change", &change("patch", ""));
    let (code, stderr) = failed(&repo);
    assert_eq!(code, Some(1));
    assert!(stderr.contains("the highest release, v1.0, is no x.y.z version"), "{stderr}");
}

#[test]
fn a_call_with_arguments_is_a_usage_error() {
    let repo = Repo::new();
    let output = repo.run("ci/next-version.sh", &["0.9.0"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage: next-version.sh"));
}

#[test]
fn a_run_from_a_subdirectory_reads_the_same_change_files() {
    let repo = Repo::new();
    repo.merge("a-change", &change("minor", ""));
    let output = repo.run_in("docs/releases", "ci/next-version.sh", &[]);
    assert_eq!(String::from_utf8_lossy(&output.stdout), "0.10.0\n", "{}", String::from_utf8_lossy(&output.stderr));
}

#[test]
fn a_change_file_name_with_white_space_or_a_glob_is_one_path_and_expands_to_nothing() {
    // ci/change-file.sh refuses such names; a merge that bypassed it must still not split or glob them, which would
    // fail the build or take released files again (review 484, S1).
    let repo = Repo::new();
    repo.merge("old", &change("major", ""));
    repo.tag("v1.0.0");
    repo.commit(
        &[("docs/releases/changes/a b.md", &change("patch", "")), ("docs/releases/changes/*.md", &change("patch", ""))],
        "odd names",
    );
    assert_eq!(printed(&repo), "1.0.1\n");
}
