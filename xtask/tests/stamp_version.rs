//! ci/stamp-version.sh, which sets a tree's release version in engine/Cargo.toml and Cargo.lock for a release build:
//! run from a copy of it in a tree without git, beside ci/release-version.sh, which reads the version back.

use std::fs;
use std::path::Path;
use std::process::Output;

/// A Cargo.lock whose engine entry has version, between entries that must keep theirs: a dependency at the same
/// version, and one whose name only starts like the engine's.
fn lock(version: &str) -> String {
    format!(
        "version = 4\n\n[[package]]\nname = \"clap\"\nversion = \"0.0.0\"\nsource = \"registry+x\"\n\n\
         [[package]]\nname = \"octoflow-engine\"\nversion = \"{version}\"\ndependencies = [\n \"clap\",\n]\n\n\
         [[package]]\nname = \"octoflow-engine-x\"\nversion = \"0.0.0\"\n"
    )
}

/// A tree without git holding copies of the scripts, manifest as engine/Cargo.toml and lock as Cargo.lock.
fn tree(manifest: &str, lock: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("xtask-stamp-version-test-").tempdir().expect("a temporary directory");
    for sub in ["ci", "engine"] {
        fs::create_dir(dir.path().join(sub)).expect("made");
    }
    for script in ["ci/stamp-version.sh", "ci/release-version.sh"] {
        fs::copy(xtask::checkout().join(script), dir.path().join(script)).expect("copied");
    }
    fs::write(dir.path().join("engine/Cargo.toml"), manifest).expect("written");
    fs::write(dir.path().join("Cargo.lock"), lock).expect("written");
    dir
}

/// The tree's script, run by sh from the tree's top with args, with no repository around it.
fn run(dir: &Path, script: &str, args: &[&str]) -> Output {
    std::process::Command::new("sh")
        .arg(script)
        .args(args)
        .current_dir(dir)
        .env("GIT_CEILING_DIRECTORIES", dir.parent().expect("a parent"))
        .output()
        .expect("sh runs")
}

fn read(dir: &Path, path: &str) -> String {
    fs::read_to_string(dir.join(path)).expect("read")
}

#[test]
fn the_version_is_stamped_however_cargo_s_toml_spells_it_and_nothing_else_changes() {
    for manifest in [
        "[workspace]\nversion = \"9.9.9\"\n\n[package]\nname = \"p\"\nversion = \"0.0.0\"\n\n\
         [dependencies.x]\nversion = \"8\"\n",
        "[package]\r\nname = \"p\"\r\nversion = \"0.0.0\"\r\n",
        "[package] # the engine\nname = \"p\"\nversion=\"0.0.0\"\n",
        "[package]\nname = \"p\"\n  version = \"0.0.0\"  # the release's, stamped\n",
    ] {
        let dir = tree(manifest, &lock("0.0.0"));
        let output = run(dir.path(), "ci/stamp-version.sh", &["0.122.10"]);
        assert_eq!(output.status.code(), Some(0), "{manifest:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(read(dir.path(), "engine/Cargo.toml"), manifest.replace("\"0.0.0\"", "\"0.122.10\""));
        assert_eq!(read(dir.path(), "Cargo.lock"), lock("0.122.10"));
        let back = run(dir.path(), "ci/release-version.sh", &[]);
        assert_eq!(String::from_utf8_lossy(&back.stdout), "0.122.10\n", "{manifest:?}");
    }
}

#[test]
fn a_version_that_is_no_x_y_z_is_a_usage_error_and_changes_nothing() {
    for args in [&[][..], &["1.2"], &["v1.2.3"], &["1.02.3"], &["1.2.3-rc.1"], &["1.2.3", "4.5.6"]] {
        let manifest = "[package]\nversion = \"0.0.0\"\n";
        let dir = tree(manifest, &lock("0.0.0"));
        let output = run(dir.path(), "ci/stamp-version.sh", args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert_eq!(read(dir.path(), "engine/Cargo.toml"), manifest, "{args:?}");
        assert_eq!(read(dir.path(), "Cargo.lock"), lock("0.0.0"), "{args:?}");
    }
}

#[test]
fn a_file_without_the_version_line_fails_and_neither_file_changes() {
    let without_engine = "version = 4\n\n[[package]]\nname = \"clap\"\nversion = \"0.0.0\"\n";
    for (manifest, lock_text, said) in [
        ("[workspace]\nversion = \"9.9.9\"\n\n[package]\nname = \"p\"\n", lock("0.0.0"), "no [package] version line"),
        ("[package]\nversion = \"0.0.0\"\n", without_engine.to_owned(), "no entry for octoflow-engine"),
    ] {
        let dir = tree(manifest, &lock_text);
        let output = run(dir.path(), "ci/stamp-version.sh", &["1.2.3"]);
        assert_eq!(output.status.code(), Some(1), "{said}");
        assert!(String::from_utf8_lossy(&output.stderr).contains(said), "{}", String::from_utf8_lossy(&output.stderr));
        assert_eq!(read(dir.path(), "engine/Cargo.toml"), manifest, "{said}");
        assert_eq!(read(dir.path(), "Cargo.lock"), lock_text, "{said}");
    }
}
