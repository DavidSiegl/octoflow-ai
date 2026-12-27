//! packaging/build-desktop.sh's calls of the Tauri CLI: what it bundles with which, how often it tries the AppImage,
//! and what its log says when that fails.
//!
//! The script runs from a scratch tree with stubs on PATH for npm, node and the packaging tools, so nothing is built
//! or downloaded and no Tauri CLI runs; Jenkins's Package stage runs the script with the real ones on every pull
//! request. Its smoke tests do run, on stand-ins that answer as the app does. Linux only: the AppImage's reads /proc.
#![cfg(target_os = "linux")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

/// What linuxdeploy says of its failure in NPM_STUB.
const LINUXDEPLOY_ERROR: &str = "ERROR: could not connect to github.com";

/// `npm run tauri -- <arguments>` appends the arguments to $STUBS/tauri.log and writes the bundles --bundles names
/// under target/, as the Tauri CLI does. The AppImage's fails the first $APPIMAGE_FAILURES times it is asked for, with
/// $LINUXDEPLOY_ERROR in the output only when run with --verbose. `npm ci` does nothing.
const NPM_STUB: &str = r#"#!/bin/sh
[ "$1" = run ] || exit 0
shift 3
echo "$*" >> "$STUBS/tauri.log"
verbose='' bundles=''
while [ $# -gt 0 ]; do
    case "$1" in
        --verbose) verbose=yes ;;
        --bundles) bundles=$2 ;;
    esac
    shift
done
out=../target/release/bundle
for bundle in $(echo "$bundles" | tr , ' '); do
    mkdir -p "$out/$bundle"
    case "$bundle" in
        deb) : > "$out/deb/Octoflow_1.2.3_amd64.deb" ;;
        dmg) : > "$out/dmg/Octoflow_1.2.3_aarch64.dmg" ;;
        app)
            contents=$out/macos/Octoflow.app/Contents
            mkdir -p "$contents/MacOS" "$contents/Resources"
            cp "$STUBS/app" "$contents/MacOS/octoflow"
            : > "$contents/Resources/THIRD-PARTY-LICENSES.html"
            : > "$contents/Resources/THIRD-PARTY-LICENSES-NPM.html" ;;
        appimage)
            echo try >> "$STUBS/appimage.log"
            if [ "$(wc -l < "$STUBS/appimage.log")" -le "$APPIMAGE_FAILURES" ]; then
                [ -z "$verbose" ] || echo "$LINUXDEPLOY_ERROR" >&2
                echo 'failed to bundle project: `failed to run linuxdeploy`' >&2
                exit 1
            fi
            cp "$STUBS/app" "$out/appimage/Octoflow_1.2.3_amd64.AppImage" ;;
    esac
done
"#;

/// The app as the smoke tests run it: the CLI's commands, and a serve whose child, the orchestrator, runs
/// usr/bin/octoflow and ends with it.
const APP_STUB: &str = r#"#!/bin/sh
case "$1" in
    workflows) echo 'default  the built-in workflow' ;;
    doctor) herdr --version ;;
    serve)
        mkdir -p "$TMPDIR/app/usr/bin"
        cp /bin/sleep "$TMPDIR/app/usr/bin/octoflow"
        "$TMPDIR/app/usr/bin/octoflow" 60 &
        trap 'kill $!; exit 143' TERM
        echo http://127.0.0.1:1
        wait ;;
esac
"#;

/// Lists what the script requires of the .deb.
const DPKG_DEB_STUB: &str = r#"#!/bin/sh
[ "$1" = --contents ] || { echo bash-completion; exit 0; }
for file in usr/bin/octoflow usr/lib/Octoflow/THIRD-PARTY-LICENSES.html usr/lib/Octoflow/THIRD-PARTY-LICENSES-NPM.html \
    usr/share/bash-completion/completions/octoflow usr/share/zsh/vendor-completions/_octoflow \
    usr/share/fish/vendor_completions.d/octoflow.fish; do
    echo "-rw-r--r-- 0/0 1 2026-01-01 00:00 $file"
done
"#;

/// `attach` puts the app where the .dmg would be mounted, the argument after -mountpoint.
const HDIUTIL_STUB: &str = r#"#!/bin/sh
[ "$1" = attach ] || exit 0
while [ "$1" != -mountpoint ]; do shift; done
mkdir -p "$2/Octoflow.app/Contents/MacOS"
cp "$STUBS/app" "$2/Octoflow.app/Contents/MacOS/octoflow"
"#;

/// Skips the pauses of 10 s and more, the ones between two tries, and logs them in $STUBS/pauses.log.
const SLEEP_STUB: &str = r#"#!/bin/sh
case "$1" in
    [1-9][0-9]*) echo "$1" >> "$STUBS/pauses.log" ;;
    *) exec /bin/sleep "$1" ;;
esac
"#;

/// One run of the script to its end.
struct Build {
    output: Output,
    /// The scratch tree the script ran in. Removed when dropped.
    tree: tempfile::TempDir,
}

impl Build {
    /// The script's run at version 1.2.3 on uname's system and machine, where the first appimage_failures tries to
    /// bundle the AppImage fail.
    fn run(system: &str, machine: &str, appimage_failures: u32) -> Build {
        let tree =
            tempfile::Builder::new().prefix("xtask-build-desktop-test-").tempdir().expect("a temporary directory");
        let root = tree.path();
        for dir in ["packaging", "ci", "dist", "ui/src-tauri", "stubs", "tmp"] {
            fs::create_dir_all(root.join(dir)).expect("made");
        }
        fs::copy(xtask::checkout().join("packaging/build-desktop.sh"), root.join("packaging/build-desktop.sh"))
            .expect("copied");
        fs::write(root.join("dist/octoflow-third-party-licenses.html"), "licenses").expect("written");
        write_executable(&root.join("ci/release-version.sh"), "#!/bin/sh\necho 1.2.3\n");
        let uname = format!("#!/bin/sh\ncase \"$1\" in -s) echo {system} ;; *) echo {machine} ;; esac\n");
        for (name, script) in [
            ("npm", NPM_STUB),
            ("node", "#!/bin/sh\necho licenses > \"$2\"\n"),
            ("app", APP_STUB),
            ("dpkg-deb", DPKG_DEB_STUB),
            ("hdiutil", HDIUTIL_STUB),
            ("sleep", SLEEP_STUB),
            ("uname", uname.as_str()),
        ] {
            write_executable(&root.join("stubs").join(name), script);
        }
        let path = format!("{}:{}", root.join("stubs").display(), std::env::var("PATH").unwrap_or_default());
        let output = Command::new("sh")
            .arg(root.join("packaging/build-desktop.sh"))
            .env("PATH", path)
            .env("STUBS", root.join("stubs"))
            .env("TMPDIR", root.join("tmp"))
            .env("APPIMAGE_FAILURES", appimage_failures.to_string())
            .env("LINUXDEPLOY_ERROR", LINUXDEPLOY_ERROR)
            .output()
            .expect("sh runs");
        Build { output, tree }
    }

    /// The lines of the stubs' log name; none when no stub wrote it.
    fn log(&self, name: &str) -> Vec<String> {
        let text = fs::read_to_string(self.tree.path().join("stubs").join(name)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// The Tauri CLI's calls, in order, without the --ci and --config <file> that each must have.
    fn tauri_calls(&self) -> Vec<String> {
        let config = fs::canonicalize(self.tree.path()).expect("a path").join("build/desktop/tauri.release.json");
        let common = format!(" --ci --config {}", config.display());
        let calls = self.log("tauri.log");
        assert!(calls.iter().all(|call| call.contains(&common)), "{calls:?}");
        calls.iter().map(|call| call.replace(&common, "")).collect()
    }

    fn stderr(&self) -> String {
        String::from_utf8_lossy(&self.output.stderr).into_owned()
    }

    /// Panics with the script's standard error unless it exited 0 and left asset and its .sha256 in dist/.
    fn assert_built(&self, asset: &str) {
        assert_eq!(self.output.status.code(), Some(0), "{}", self.stderr());
        for name in [asset.to_owned(), format!("{asset}.sha256")] {
            assert!(self.tree.path().join("dist").join(&name).is_file(), "no dist/{name}");
        }
    }
}

fn write_executable(path: &Path, script: &str) {
    fs::write(path, script).expect("written");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("made executable");
}

const LINUX_CALLS: [&str; 2] = ["build --bundles deb", "bundle --bundles appimage --verbose"];

#[test]
fn a_linux_build_that_works_the_first_time_bundles_once() {
    let build = Build::run("Linux", "x86_64", 0);
    build.assert_built("octoflow-desktop-linux-x86_64.deb");
    build.assert_built("octoflow-desktop-linux-x86_64.AppImage");
    assert_eq!(build.tauri_calls(), LINUX_CALLS);
    assert!(build.log("pauses.log").is_empty());
}

#[test]
fn an_appimage_that_fails_once_is_bundled_again_without_another_build() {
    let build = Build::run("Linux", "x86_64", 1);
    build.assert_built("octoflow-desktop-linux-x86_64.AppImage");
    assert_eq!(build.tauri_calls(), [LINUX_CALLS[0], LINUX_CALLS[1], LINUX_CALLS[1]]);
    assert_eq!(build.log("pauses.log").len(), 1);
    assert!(build.stderr().contains(LINUXDEPLOY_ERROR), "{}", build.stderr());
}

#[test]
fn an_appimage_that_always_fails_ends_the_build_with_linuxdeploys_words_and_the_number_of_tries() {
    let build = Build::run("Linux", "x86_64", u32::MAX);
    let stderr = build.stderr();
    assert_eq!(build.output.status.code(), Some(1), "{stderr}");
    assert_eq!(stderr.matches(LINUXDEPLOY_ERROR).count(), 3, "{stderr}");
    assert!(stderr.contains("could not bundle the AppImage in 3 tries"), "{stderr}");
    assert_eq!(build.tauri_calls().len(), 4);
    assert_eq!(build.log("pauses.log").len(), 2);
}

#[test]
fn a_macos_build_is_one_call_of_tauri_build() {
    let build = Build::run("Darwin", "arm64", 0);
    build.assert_built("octoflow-desktop-macos-arm64.dmg");
    assert_eq!(build.tauri_calls(), ["build --bundles app,dmg"]);
}
