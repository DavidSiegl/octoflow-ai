//! ci/updater-manifest.sh, which writes the latest.json the desktop app's updater reads from a release: Tauri's static
//! JSON format, with each platform's asset of that tag and its signature's text, for both platforms or Linux alone.

use std::fs;
use std::process::{Command, Output};

/// The signatures `tauri signer sign` writes are one line of base64, with no newline after it.
const LINUX_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IGxpbnV4";
const MACOS_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1hY29z";

/// The script's run from the checkout with GH_REPO owner/name, the tag, and files in a scratch directory holding
/// notes and the two signatures; repo None leaves GH_REPO unset, and with_macos false leaves out the macOS signature's
/// argument.
fn run(repo: Option<&str>, tag: &str, notes: &str, with_macos: bool) -> Output {
    let dir = tempfile::Builder::new().prefix("xtask-updater-manifest-test-").tempdir().expect("a temporary directory");
    let notes_file = dir.path().join("notes.md");
    let linux_sig = dir.path().join("linux.sig");
    let macos_sig = dir.path().join("macos.sig");
    fs::write(&notes_file, notes).expect("written");
    fs::write(&linux_sig, LINUX_SIG).expect("written");
    fs::write(&macos_sig, MACOS_SIG).expect("written");
    let mut command = Command::new("sh");
    command.arg("ci/updater-manifest.sh").arg(tag).arg(&notes_file).arg(&linux_sig);
    if with_macos {
        command.arg(&macos_sig);
    }
    command.current_dir(xtask::checkout()).env_remove("GH_REPO");
    if let Some(repo) = repo {
        command.env("GH_REPO", repo);
    }
    command.output().expect("sh runs")
}

/// The JSON the script printed; panics with its standard error when it did not exit 0 or printed no JSON.
fn printed(output: &Output) -> serde_json::Value {
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("the script prints JSON")
}

/// The manifest for both platforms, of tag and notes in DavidSiegl/octoflow-ai; panics as `printed` does.
fn manifest(tag: &str, notes: &str) -> serde_json::Value {
    printed(&run(Some("DavidSiegl/octoflow-ai"), tag, notes, true))
}

#[test]
fn the_manifest_names_the_version_and_each_platforms_asset_and_signature() {
    let json = manifest("v1.2.3", "Fixes the banner.\n");
    assert_eq!(json["version"], "1.2.3");
    assert_eq!(json["notes"], "Fixes the banner.");
    let platforms = json["platforms"].as_object().expect("platforms is an object");
    assert_eq!(platforms.len(), 2, "{platforms:?}");
    let assets = "https://github.com/DavidSiegl/octoflow-ai/releases/download/v1.2.3";
    assert_eq!(platforms["linux-x86_64"]["url"], format!("{assets}/octoflow-desktop-linux-x86_64.AppImage"));
    assert_eq!(platforms["darwin-aarch64"]["url"], format!("{assets}/octoflow-desktop-macos-arm64.app.tar.gz"));
    // The file's text, not its path.
    assert_eq!(platforms["linux-x86_64"]["signature"], LINUX_SIG);
    assert_eq!(platforms["darwin-aarch64"]["signature"], MACOS_SIG);
}

#[test]
fn without_a_macos_signature_the_manifest_differs_only_in_naming_linux_alone() {
    let mut linux = printed(&run(Some("DavidSiegl/octoflow-ai"), "v1.2.3", "Fixes the banner.\n", false));
    let mut both = manifest("v1.2.3", "Fixes the banner.\n");
    let platforms = linux["platforms"].as_object().expect("platforms is an object");
    assert_eq!(platforms.keys().collect::<Vec<_>>(), ["linux-x86_64"]);
    both["platforms"].as_object_mut().expect("platforms is an object").remove("darwin-aarch64");
    // The two runs may fall in different seconds.
    for json in [&mut linux, &mut both] {
        json.as_object_mut().expect("an object").remove("pub_date").expect("a pub_date");
    }
    assert_eq!(linux, both);
}

#[test]
fn pub_date_is_rfc_3339_in_utc() {
    let json = manifest("v1.2.3", "");
    let date = json["pub_date"].as_str().expect("pub_date is a string");
    date.parse::<jiff::Timestamp>().unwrap_or_else(|e| panic!("{date} is not RFC 3339: {e}"));
    assert!(date.ends_with('Z'), "{date}");
}

#[test]
fn notes_with_quotes_backslashes_and_lines_stay_one_json_string() {
    let notes = "## 1.2.3\n\n- \"Update and restart\" \\ relaunches\n- second line";
    assert_eq!(manifest("v1.2.3", notes)["notes"], notes);
}

#[test]
fn notes_with_control_characters_and_non_ascii_text_stay_one_json_string() {
    let notes = "Tabs\there, a bell \u{7}, a carriage return\r, an escape \u{1b}[0m, and Grüße 🚀";
    assert_eq!(manifest("v1.2.3", notes)["notes"], notes);
}

#[test]
fn a_tag_that_is_not_a_release_or_no_repository_is_a_usage_error() {
    for (repo, tag) in [(Some("o/r"), "1.2.3"), (Some("o/r"), "nightly"), (None, "v1.2.3")] {
        let output = run(repo, tag, "", true);
        assert_eq!(output.status.code(), Some(2), "{repo:?} {tag}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stdout.is_empty(), "{repo:?} {tag}");
    }
}
