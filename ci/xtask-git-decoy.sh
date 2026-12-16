#!/bin/sh
# Run xtask's tests, from the repository's top level, with git's repository variables (GIT_DIR, GIT_INDEX_FILE,
# GIT_WORK_TREE, GIT_OBJECT_DIRECTORY: xtask's GIT_REPOSITORY_ENV) pointing at a decoy repository made for the run, as a
# git hook would have them point at the checkout; and write the verdict to target/xtask-git-decoy/junit.xml as a JUnit
# report of one test, xtask-git-decoy.untouched. It fails when a test failed, or when the decoy changed afterwards (any
# file of it: its refs, HEAD, index, objects, work tree), naming the files that did. Exits 0 whether or not it fails,
# the gate judging the report, as ci/rustfmt.sh does; exits non-zero, with no report, when the decoy could not be made
# or read, or the tests did not build or nextest could not run them.
#
#   ci/xtask-git-decoy.sh
#
# The Jenkinsfile's Test stage runs it, and so does gate.toml's [[test]]. xtask's tests start every git and script
# through xtask::command, which removes those variables, so that, run from a hook, they work on their temporary
# repositories rather than on the checkout the hook names (xtask/src/process.rs); xtask's process/tests.rs pins the
# removal, but only a run like this one fails when a test starts git without it (todo/185). Needs cargo-nextest.
set -eu

# -P: as ci/rustfmt.sh does.
cd -P "$(dirname "$0")/.."
out=target/xtask-git-decoy
mkdir -p "$out"
rm -f "$out/junit.xml"

# This script's own git commands, run from a hook too, work on the decoy they make, read no config but its own, and
# commit as nobody in particular.
unset GIT_DIR GIT_INDEX_FILE GIT_WORK_TREE GIT_OBJECT_DIRECTORY
decoy=$(mktemp -d "${TMPDIR:-/tmp}/xtask-git-decoy.XXXXXX")
trap 'rm -rf "$decoy"' EXIT
decoy_git() {
    GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null git -C "$decoy" -c user.name=decoy -c user.email=decoy@example.com \
        "$@"
}
decoy_git init --quiet -b main
echo "A decoy: a test that changes this repository ran git on the hook's repository." > "$decoy/README"
decoy_git add README
decoy_git commit --quiet -m decoy

# Every file of the decoy with its sha256, one per line sorted by path, to compare before and after the tests.
# Written to a file before sorting, not piped, so that set -e stops a find that fails (sh has no pipefail).
snapshot() {
    (cd "$decoy" && find . -type f -exec sha256sum {} +) > "$1.unsorted"
    LC_ALL=C sort -k2 "$1.unsorted" > "$1"
}
snapshot "$out/before"

status=0
GIT_DIR="$decoy/.git" GIT_WORK_TREE="$decoy" GIT_INDEX_FILE="$decoy/.git/index" \
    GIT_OBJECT_DIRECTORY="$decoy/.git/objects" \
    cargo nextest run --locked -p xtask --no-fail-fast --config-file ci/nextest.toml || status=$?
# nextest exits 100 when tests ran and some failed (nextest-metadata's NextestExitCode::TEST_RUN_FAILED); any other
# failure means the tests did not run.
if [ "$status" -ne 0 ] && [ "$status" -ne 100 ]; then
    echo "xtask-git-decoy.sh: the xtask tests did not run (cargo nextest exited $status)" >&2
    exit 1
fi
snapshot "$out/after"

# Whether the decoy changed: cmp exits 1 when the snapshots differ, and more on an error, which stops the script.
differs=0
cmp -s "$out/before" "$out/after" || differs=$?
[ "$differs" -le 1 ] || { echo "xtask-git-decoy.sh: could not compare the decoy's snapshots" >&2; exit 1; }
if [ "$differs" -eq 1 ]; then
    # The paths, from the decoy's top, of each file added, removed or changed, escaped for XML: & first, as the
    # others' escapes hold one. Only to name them: sha256sum escapes a name holding a backslash or a newline, which
    # this leaves out, so the list may come out short or empty.
    changed=$(diff "$out/before" "$out/after" | sed -n 's/^[<>] [0-9a-f]* *\.\///p' | LC_ALL=C sort -u |
        sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' -e 's/"/\&quot;/g' | paste -sd ' ' -)
    message="a test changed the decoy repository GIT_DIR named: ${changed:-files whose names sha256sum escapes}"
    failure="<failure message=\"$message\">Start git, and any script that runs it, through xtask::command.</failure>"
elif [ "$status" -ne 0 ]; then
    message="xtask's tests failed with GIT_DIR naming a decoy repository"
    failure="<failure message=\"$message\">See nextest's output for which; a test that ran git on the decoy may fail rather than change it. Start git, and any script that runs it, through xtask::command.</failure>"
else
    failure=
fi
[ -z "$failure" ] || echo "xtask-git-decoy.sh: $message" >&2
testcase="<testcase classname=\"xtask-git-decoy\" name=\"untouched\">$failure</testcase>"
printf '<testsuites><testsuite name="xtask-git-decoy" tests="1">%s</testsuite></testsuites>\n' "$testcase" > "$out/junit.xml"
