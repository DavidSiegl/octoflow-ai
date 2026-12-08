//! ci/change-notes.sh, which gives a release the notes of the change files ci/next-version.sh derived its version
//! from.

mod release_repo;

use release_repo::{change, Repo};

/// What the script printed at the repository's HEAD; panics with its standard error when it did not exit 0.
fn printed(repo: &Repo) -> String {
    let output = repo.run("ci/change-notes.sh", &[]);
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn one_note_is_printed_as_it_is_without_its_level_line() {
    let repo = Repo::new();
    repo.merge("a-change", &change("patch", "Fixes a thing.\n\n- and another\n\n\n"));
    assert_eq!(printed(&repo), "Fixes a thing.\n\n- and another\n");
}

#[test]
fn several_notes_come_under_their_branches_headings_in_path_order() {
    let repo = Repo::new();
    repo.merge("zeta", &change("patch", "Zeta's note.\n"));
    repo.merge("alpha", &change("minor", "Alpha's note.\n"));
    // An empty note adds nothing.
    repo.merge("quiet", &change("patch", ""));
    assert_eq!(printed(&repo), "# alpha\n\nAlpha's note.\n\n# zeta\n\nZeta's note.\n\n# Pull requests\n");
}

#[test]
fn one_note_among_empty_ones_is_printed_as_it_is() {
    let repo = Repo::new();
    repo.merge("quiet", &change("patch", ""));
    repo.merge("loud", &change("patch", "Loud's note.\n"));
    assert_eq!(printed(&repo), "Loud's note.\n");
}

#[test]
fn nothing_is_printed_without_a_note_or_without_a_release() {
    let repo = Repo::new();
    // Nothing to release.
    assert_eq!(printed(&repo), "");
    repo.merge("quiet", &change("patch", ""));
    repo.merge("level-only", "Level: minor\n");
    assert_eq!(printed(&repo), "");
    // A change file released before does not come back.
    repo.merge("released", &change("patch", "Released before.\n"));
    repo.tag("v0.10.0");
    repo.commit(&[], "after the release");
    assert_eq!(printed(&repo), "");

    // Nor in a re-run of an older build after a newer release.
    let repo = Repo::new();
    repo.merge("older", &change("patch", "Older's note.\n"));
    let older = repo.head();
    repo.merge("newer", &change("minor", "Newer's note.\n"));
    repo.tag("v0.10.0");
    repo.git(&["checkout", "--quiet", &older]);
    assert_eq!(printed(&repo), "");
}

#[test]
fn a_change_file_without_a_valid_level_prints_nothing_and_fails() {
    let repo = Repo::new();
    repo.merge("good", &change("patch", "Good's note.\n"));
    repo.merge("bad", &change("tiny", "Bad's note.\n"));
    let output = repo.run("ci/change-notes.sh", &[]);
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(1), &b""[..]));
    assert!(String::from_utf8_lossy(&output.stderr).contains("docs/releases/changes/bad.md"));
}

#[test]
fn a_crlf_note_is_printed_with_lf_line_ends_and_a_blank_note_adds_nothing() {
    let repo = Repo::new();
    repo.merge("windows", "Level: patch\r\n\r\nWindows's note.\r\n\r\n- and more\r\n\r\n");
    repo.merge("blank", &change("patch", "  \n\t\n"));
    assert_eq!(printed(&repo), "Windows's note.\n\n- and more\n");
}

#[test]
fn a_highest_release_that_is_no_x_y_z_version_fails() {
    let repo = Repo::new();
    repo.commit(&[], "two parts");
    repo.tag("v1.0");
    repo.merge("a-change", &change("patch", "A note.\n"));
    let output = repo.run("ci/change-notes.sh", &[]);
    assert_eq!((output.status.code(), output.stdout.as_slice()), (Some(1), &b""[..]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("change-notes.sh: the highest release, v1.0, is no x.y.z version"), "{stderr}");
}

#[test]
fn a_call_with_arguments_is_a_usage_error() {
    let repo = Repo::new();
    let output = repo.run("ci/change-notes.sh", &["0.9.0"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).starts_with("usage: change-notes.sh"));
}
