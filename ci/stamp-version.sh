#!/bin/sh
# Set the release version of the tree this script is in to VERSION, an x.y.z version without leading zeros: the
# [package] version of engine/Cargo.toml and of its entry in Cargo.lock, so that the build compiles VERSION into
# --version, About and the ACP hello (CARGO_PKG_VERSION), ci/release-version.sh reads it for the bundles' names, and
# cargo's --locked steps still accept the lock. Changes nothing else in either file. Exits 0 having set it; exits 1,
# saying why on standard error, when a file cannot be read or written, or either has no such version line: neither
# is written when one cannot be read, and a file that cannot be written is left as it was; exits 2 on a usage error.
#
#   ci/stamp-version.sh VERSION
#
# The tree itself holds 0.0.0 (ci/change-file.sh): the Jenkinsfile stamps ci/next-version.sh's version into a main
# build's workspace before Package, and .github/workflows/macos-binary.yml its tag's. Neither commits it. Needs no
# cargo and no network: `cargo update --workspace` would read the registry's index, which neither a Jenkins
# workspace's fresh CARGO_HOME nor the macOS runner has cached yet.
set -eu

[ $# -eq 1 ] || { echo "usage: stamp-version.sh VERSION" >&2; exit 2; }
version=$1
printf '%s\n' "$version" | grep -Eqx '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)' ||
    { echo "stamp-version.sh: $version is no x.y.z version" >&2; exit 2; }
top=$(dirname "$0")/..
manifest=$top/engine/Cargo.toml
lock=$top/Cargo.lock
# The engine's package, engine/Cargo.toml's [package] name; the one member of the workspace that carries the release
# version.
package=octoflow-engine

# The first version line of the [package] table, as ci/release-version.sh reads it, keeping its spacing and comment.
new_manifest=$(awk -v version="$version" '
    /^[[:space:]]*\[/ { table = $0; sub(/[[:space:]]*#.*/, "", table); gsub(/[[:space:]]/, "", table) }
    table == "[package]" && !done && /^[[:space:]]*version[[:space:]]*=[[:space:]]*"/ {
        sub(/"[^"]*"/, "\"" version "\""); done = 1
    }
    { print }
    END { exit !done }' "$manifest") ||
    { echo "stamp-version.sh: no [package] version line in $manifest, or it cannot be read" >&2; exit 1; }
# The version line of the lock's entry for package, which follows its name line.
new_lock=$(awk -v version="$version" -v name="name = \"$package\"" '
    named && /^version = "/ { $0 = "version = \"" version "\""; done = 1 }
    { named = ($0 == name) }
    { print }
    END { exit !done }' "$lock") ||
    { echo "stamp-version.sh: no entry for $package in $lock, or it cannot be read" >&2; exit 1; }

# write FILE TEXT: replace FILE with TEXT and a line end, through a temporary file moved over it, so that a failure
# leaves FILE whole; ends the script, saying so, on one.
write() {
    if ! { printf '%s\n' "$2" > "$1.stamp" && mv "$1.stamp" "$1"; }; then
        echo "stamp-version.sh: cannot write $1" >&2
        exit 1
    fi
}

# Both are written only once both are known.
write "$manifest" "$new_manifest"
write "$lock" "$new_lock"
echo "stamp-version.sh: engine/Cargo.toml and Cargo.lock say $version"
