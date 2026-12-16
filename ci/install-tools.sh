#!/bin/sh
# install-tools.sh <dir> [<tool>...]: put the pinned releases below into <dir>, the tools named or, when none is named,
# all of them, each once, and exit 0. Exit 2 on a name that is none of them, before downloading anything; exit 1, saying
# why on standard error, when one cannot be downloaded, does not match its pinned sha256, cannot be extracted or does
# not run. Jenkins's Install stage runs it, naming none, with a directory the Jenkinsfile puts first on PATH, for tools
# the agent image does not provide; octoflow-gate's ci/octoflow-check.sh names only the gitleaks it runs:
#
# - gitleaks, which the e2e scenarios (engine/e2e) and the test of Host::scan_text (engine/src/host/scan/tests.rs) run
#   for real, failing where there is none. Its version is the one the scenarios' recordings were made with.
# - cargo-llvm-cov and cargo-nextest, with which the Test stage runs the Rust tests and measures their coverage
#   (docs/quality-gate.md). cargo-llvm-cov also needs rustup's llvm-tools component, which the agent image provides.
# - cargo-mutants, with which the quality gate's surviving-mutants check mutation-tests the Rust a change edits.
# - cargo-about, with which the Package stage's packaging/build-binary.sh writes the third-party licenses a release
#   ships.
#
# Each is pinned to the sha256 of its linux x86_64 archive as its release publishes it: gitleaks's in
# gitleaks_<version>_checksums.txt, cargo-nextest's and cargo-about's in the .sha256 file beside the archive, and cargo-llvm-cov's as the
# asset's digest on its GitHub release page, which has no checksums file. cargo-mutants publishes neither, so its
# sha256 is that of the archive as downloaded when it was pinned (2026-10-30). The musl builds of cargo-llvm-cov,
# cargo-nextest and cargo-about are static, so they run whatever C library the agent image has; cargo-mutants releases only a glibc
# build for linux x86_64.
set -eu

# pin TOOL: set version, url, sha256, folder (the archive's top-level folder holding TOOL, empty for its top level) and
# check (the arguments TOOL is run with to show it works) for TOOL, and release, a scratch value of some arms; return 1
# when TOOL is none of the tools this script pins. The one list of them: a new tool is a new arm, and a name to `set --`
# below.
pin() {
    folder=
    case $1 in
    gitleaks)
        version=8.30.1
        url=https://github.com/gitleaks/gitleaks/releases/download/v$version/gitleaks_${version}_linux_x64.tar.gz
        sha256=551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
        check=version
        ;;
    cargo-llvm-cov)
        version=0.9.1
        release=https://github.com/taiki-e/cargo-llvm-cov/releases/download/v$version
        url=$release/cargo-llvm-cov-x86_64-unknown-linux-musl.tar.gz
        sha256=3fca950394a3c49457657c158b1619cec8dfd2647ae5b48746734c0ab969a522
        check="llvm-cov --version"
        ;;
    cargo-nextest)
        version=0.9.148
        release=https://github.com/nextest-rs/nextest/releases/download/cargo-nextest-$version
        url=$release/cargo-nextest-$version-x86_64-unknown-linux-musl.tar.gz
        sha256=bf92cb81450872d960ffa13857a83084d557ec0cdc141663d263bb23ef756f97
        check="nextest --version"
        ;;
    cargo-mutants)
        version=27.1.0
        release=https://github.com/sourcefrog/cargo-mutants/releases/download/v$version
        url=$release/cargo-mutants-x86_64-unknown-linux-gnu.tar.gz
        sha256=dfe6dc37d0342c891d2829b5a695aa57c2d0edecef7e7d0399a30cc6e206411e
        check="mutants --version"
        ;;
    cargo-about)
        version=0.9.3
        folder=cargo-about-$version-x86_64-unknown-linux-musl
        url=https://github.com/EmbarkStudios/cargo-about/releases/download/$version/$folder.tar.gz
        sha256=3ad1e94ea1e63d69d1961f4fb15ccbbe9575d906111f96d2cb4dce6df48f71b4
        check=--version
        ;;
    *) return 1 ;;
    esac
}

[ $# -ge 1 ] || { echo "usage: install-tools.sh <dir> [<tool>...]" >&2; exit 2; }
dir=$1
shift
[ $# -gt 0 ] || set -- gitleaks cargo-llvm-cov cargo-nextest cargo-mutants cargo-about
for tool in "$@"; do
    pin "$tool" || {
        echo "install-tools.sh: $tool is not a tool this script pins" >&2
        exit 2
    }
done

archive=$(mktemp)
trap 'rm -f "$archive"' EXIT
mkdir -p "$dir"

# Each named tool once, in the order first named; a name, having passed pin, holds no space.
installed=" "
for tool in "$@"; do
    case $installed in *" $tool "*) continue ;; esac
    installed="$installed$tool "
    pin "$tool"
    curl -fsSL -o "$archive" "$url" || {
        echo "install-tools.sh: could not download $tool $version from $url" >&2
        exit 1
    }
    echo "$sha256  $archive" | sha256sum -c --quiet - || {
        echo "install-tools.sh: the $tool $version archive does not match its pinned sha256" >&2
        exit 1
    }
    if [ -n "$folder" ]; then
        member="$folder/$tool" strip=1
    else
        member=$tool strip=0
    fi
    tar -xzf "$archive" -C "$dir" --strip-components="$strip" "$member" || {
        echo "install-tools.sh: could not extract $tool from its $version archive" >&2
        exit 1
    }
    # shellcheck disable=SC2086 # $check is the tool's arguments, split on purpose; none globs.
    "$dir/$tool" $check || {
        echo "install-tools.sh: $tool $version, as installed, does not run" >&2
        exit 1
    }
done
