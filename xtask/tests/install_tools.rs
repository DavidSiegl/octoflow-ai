//! ci/install-tools.sh, which downloads the pinned CI tools: which tools it fetches for the names it is given, and what
//! it refuses before fetching any.
//!
//! Offline: stubs on PATH stand in for curl, which records each URL it was asked for, for sha256sum, which accepts
//! every archive, and for tar, which writes the member it was asked for as an executable that exits 0. So the pins'
//! URLs and sums are not checked here; Jenkins's Install stage downloads them on every build.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

/// Appends the URL, its last argument, to CURL_LOG and creates the file after -o; exits 22, as curl -f does on an
/// HTTP error, when CURL_FAILS is set.
const CURL_STUB: &str = r#"#!/bin/sh
for arg; do last=$arg; done
echo "$last" >> "$CURL_LOG"
[ -z "${CURL_FAILS:-}" ] || exit 22
while [ $# -gt 0 ]; do
    if [ "$1" = -o ]; then : > "$2"; exit 0; fi
    shift
done
exit 2
"#;

/// Reads its input and accepts it.
const SHA256SUM_STUB: &str = "#!/bin/sh\ncat > /dev/null\n";

/// Writes the member named last, without its folders, into the directory after -C, as a script that exits 0.
const TAR_STUB: &str = r#"#!/bin/sh
while [ $# -gt 0 ]; do
    [ "$1" = -C ] && into=$2
    last=$1
    shift
done
printf '#!/bin/sh\n' > "$into/${last##*/}"
chmod +x "$into/${last##*/}"
"#;

/// Every tool the script pins, in the order it installs them when none is named.
const PINNED: [&str; 5] = ["gitleaks", "cargo-llvm-cov", "cargo-nextest", "cargo-mutants", "cargo-about"];

/// A directory holding the stubs and where the script installs to. Removed when dropped.
struct Install {
    dir: tempfile::TempDir,
    bin: PathBuf,
}

impl Install {
    fn new() -> Install {
        let dir =
            tempfile::Builder::new().prefix("xtask-install-tools-test-").tempdir().expect("a temporary directory");
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).expect("made");
        for (name, script) in [("curl", CURL_STUB), ("sha256sum", SHA256SUM_STUB), ("tar", TAR_STUB)] {
            let path = bin.join(name);
            fs::write(&path, script).expect("written");
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("made executable");
        }
        Install { dir, bin }
    }

    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    /// Run install-tools.sh with args; curl's stub fails every download when curl_fails.
    fn run(&self, args: &[&str], curl_fails: bool) -> Output {
        let path = format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap_or_default());
        let mut command = Command::new("sh");
        command
            .arg(xtask::checkout().join("ci/install-tools.sh"))
            .args(args)
            .env("PATH", path)
            .env("CURL_LOG", self.dir.path().join("curl.log"));
        if curl_fails {
            command.env("CURL_FAILS", "1");
        } else {
            command.env_remove("CURL_FAILS");
        }
        command.output().expect("sh runs")
    }

    /// Run install-tools.sh into tools(), naming names.
    fn install(&self, names: &[&str]) -> Output {
        let tools = self.tools();
        let mut args = vec![tools.to_str().expect("a UTF-8 path")];
        args.extend(names);
        self.run(&args, false)
    }

    /// The URLs curl was asked for, in order.
    fn urls(&self) -> Vec<String> {
        fs::read_to_string(self.dir.path().join("curl.log"))
            .map(|log| log.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// The files in tools(), sorted.
    fn installed(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.tools())
            .expect("tools() exists")
            .map(|entry| entry.expect("an entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Whether each URL is a release archive of the tool beside it.
fn fetched(urls: &[String], tools: &[&str]) -> bool {
    urls.len() == tools.len()
        && urls.iter().zip(tools).all(|(url, tool)| url.ends_with(".tar.gz") && url.contains(tool))
}

#[test]
fn naming_no_tool_installs_every_pinned_one() {
    let install = Install::new();
    let output = install.install(&[]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(fetched(&install.urls(), &PINNED), "{:?}", install.urls());
    let mut all = PINNED.map(String::from).to_vec();
    all.sort();
    assert_eq!(install.installed(), all);
}

#[test]
fn naming_tools_installs_only_those_each_once_in_the_order_first_named() {
    let install = Install::new();
    let output = install.install(&["cargo-about", "gitleaks", "cargo-about"]);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(fetched(&install.urls(), &["cargo-about", "gitleaks"]), "{:?}", install.urls());
    assert_eq!(install.installed(), ["cargo-about", "gitleaks"]);
}

#[test]
fn a_name_that_is_no_pinned_tool_is_refused_before_any_download() {
    let install = Install::new();
    for names in [&["gitleaks", "gitleak"][..], &["cargo-mutants cargo-about"], &[""], &["*"]] {
        let output = install.install(names);
        assert_eq!(output.status.code(), Some(2), "{names:?}");
        assert!(stderr(&output).contains("is not a tool this script pins"), "{names:?}: {}", stderr(&output));
    }
    assert_eq!(install.urls(), Vec::<String>::new());
    assert!(!install.tools().exists());
}

#[test]
fn no_directory_is_a_usage_error() {
    let install = Install::new();
    let output = install.run(&[], false);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("usage: install-tools.sh <dir> [<tool>...]"), "{}", stderr(&output));
}

#[test]
fn a_failed_download_fails_naming_the_tool() {
    let install = Install::new();
    let tools = install.tools();
    let output = install.run(&[tools.to_str().expect("a UTF-8 path"), "gitleaks", "cargo-about"], true);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("could not download gitleaks "), "{}", stderr(&output));
    assert!(fetched(&install.urls(), &["gitleaks"]), "{:?}", install.urls());
    assert_eq!(install.installed(), Vec::<String>::new());
}
