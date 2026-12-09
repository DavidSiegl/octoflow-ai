#!/bin/sh
# Exit 0 when the change of a pull request build's HEAD into $CHANGE_TARGET, since their merge base, declares its
# release as a main build reads it (ci/release-changes.sh says how): it adds exactly one change file when it changes
# released paths, and at most one when it changes only docs, tests, CI or repository tooling (NOT_RELEASED below); the
# file has a valid `Level:` line, a name CHANGES_NAME_ERE allows, and no pull request merged it into $CHANGE_TARGET
# first; no change file already on $CHANGE_TARGET is changed, and no file is added under docs/releases/changes/ that
# the release would not read; and engine/Cargo.toml's [package] version is 0.0.0. Says what it found on standard
# output. Exits non-zero, saying why on standard error, when any of that does not hold, when
# there is no merge base, or when git or the version's read fails. Fetches $CHANGE_TARGET from origin first.
#
# Jenkins's Version stage runs it on a pull request build into main. A main build releases the change files added
# since the last release (ci/next-version.sh), so a pull request that changed released paths without one would go
# unreleased; one whose file the release does not read would go unreleased too; and one whose level is invalid would
# fail every main build after it. The tree's version stays 0.0.0, and only a main build stamps the release's
# (ci/stamp-version.sh), so that a dev build is never taken for a release. $CHANGE_BRANCH, the pull request's branch,
# which Jenkins sets, names the change file the error asks for.
set -eu
: "${CHANGE_TARGET:?is unset; only a pull request build has a target}"
git fetch --quiet origin "+refs/heads/$CHANGE_TARGET:refs/remotes/origin/$CHANGE_TARGET"
here=$(dirname "$0")
# shellcheck source=ci/release-tags.sh
. "$here/release-tags.sh"
# shellcheck source=ci/release-changes.sh
. "$here/release-changes.sh"

# The paths whose changes reach no user, as git pathspecs: docs, tests, CI and repository tooling. A change to any
# other path, or a diff that fails, needs a change file, so a path left off errs towards a release. Markdown counts
# as docs only at the top level and under docs/ and evals/: elsewhere it may be embedded in the engine. The engine's
# test-only Rust is every module its parent declares under #[cfg(test)]: tests.rs and tests/, the fake and fixture
# modules, test_support.rs and prompt_parity.rs; the desktop shell's is its tests.rs (ui/src-tauri/src). ci/'s scripts
# and nextest.toml are CI, but not ci/gate.pin: the engine is built with its line (BUILT_IN_PIN). gate.toml,
# pyproject.toml, uv.lock and .python-version, which judge this repository's own changes in Jenkins (pyproject.toml
# holds no release's metadata, only the gate's Markdown linter and its rules), xtask, its chores (the eval runner and
# its bundles), .gitignore, which only tells git what to leave untracked, .copier-answers.yml, the agent-estate
# template's answers that `copier update` renders docs/agents/ from, rustfmt.toml, which says how the source is
# formatted, not what it builds, and .git-blame-ignore-revs, which only git blame reads, are in no release asset.
NOT_RELEASED=":(exclude)docs :(exclude,glob)*.md :(exclude)tests :(exclude)engine/e2e :(exclude)engine/tests
:(exclude,glob)**/tests.rs :(exclude,glob)engine/src/**/tests/** :(exclude,glob)engine/src/**/fake.rs
:(exclude,glob)engine/src/**/fixture.rs :(exclude)engine/src/test_support.rs :(exclude)engine/src/prompt_parity.rs
:(exclude,glob)ui/src/**/*.test.ts :(exclude,glob)ui/src/**/*.test.tsx :(exclude)ui/src/test
:(exclude,glob)ci/*.sh :(exclude)ci/nextest.toml :(exclude)Jenkinsfile :(exclude).github :(exclude)evals
:(exclude)gate.toml :(exclude)pyproject.toml :(exclude)uv.lock :(exclude).python-version
:(exclude)xtask :(exclude).gitignore :(exclude).copier-answers.yml :(exclude)rustfmt.toml
:(exclude).git-blame-ignore-revs"

base=$(git merge-base HEAD "origin/$CHANGE_TARGET") || {
    echo "change-file.sh: HEAD and $CHANGE_TARGET have no merge base" >&2
    exit 1
}

version=$(sh "$here/release-version.sh" HEAD)
if [ "$version" != 0.0.0 ]; then
    echo "change-file.sh: engine/Cargo.toml's version is $version, not 0.0.0: a main build stamps the release's" \
        "version, which it derives from the change files (ci/next-version.sh); set it back to 0.0.0 and declare the" \
        "level in a change file" >&2
    exit 1
fi

# Every change under the directory, read or not, so that a file the release would not read fails here rather than go
# unreleased on main. read lists the files the release reads that the change adds.
changes=$(git -c core.quotePath=false diff --no-renames --name-status "$base" HEAD -- ":(top)$CHANGES_DIR") ||
    { echo "change-file.sh: cannot list the changes under $CHANGES_DIR" >&2; exit 1; }
read=$(git -c core.quotePath=false diff --no-renames --diff-filter=A --name-only "$base" HEAD -- \
    "$CHANGES_PATHSPEC") || { echo "change-file.sh: cannot list the change files added" >&2; exit 1; }
tab=$(printf '\t')
added=
count=0
while IFS=$tab read -r status path; do
    [ -n "$status" ] || continue
    if [ "$status" != A ]; then
        echo "change-file.sh: $path is on $CHANGE_TARGET already, the change file of a merged pull request; a" \
            "change to it is never released, so leave it, and add a file under a name never used" >&2
        exit 1
    fi
    if ! printf '%s\n' "$read" | grep -Fqx -- "$path"; then
        echo "change-file.sh: $path is no change file the release reads: those are .md files directly in" \
            "$CHANGES_DIR/" >&2
        exit 1
    fi
    if ! printf '%s\n' "$path" | LC_ALL=C grep -Eqx -- "$CHANGES_NAME_ERE"; then
        echo "change-file.sh: $path: a change file's name is ASCII letters, digits, '.', '_' and '-' before .md" >&2
        exit 1
    fi
    # Added since the merge base, but merged into the target meanwhile, by a pull request whose branch gave the same
    # name: this one's would merge as a change to that file, which is never released.
    if git cat-file -e "origin/$CHANGE_TARGET:$path" 2>/dev/null; then
        echo "change-file.sh: $path is on $CHANGE_TARGET already, another pull request's change file; name this one" \
            "differently" >&2
        exit 1
    fi
    added=$path
    count=$((count + 1))
done <<EOF
$changes
EOF

if [ "$count" -gt 1 ]; then
    echo "change-file.sh: the change adds $count change files under $CHANGES_DIR/; a pull request adds one" >&2
    exit 1
fi
if [ "$count" -eq 1 ]; then
    level=$(change_level "$added") || exit 1
    echo "change-file.sh: $added releases the change as a $level"
    exit 0
fi

# shellcheck disable=SC2086 # NOT_RELEASED is split into one pathspec per word on purpose.
if git diff --quiet "$base" HEAD -- . $NOT_RELEASED; then
    echo "change-file.sh: the change since $CHANGE_TARGET changes only docs, tests, CI or repository tooling;" \
        "nothing to release"
    exit 0
fi
name='<branch>'
if [ -n "${CHANGE_BRANCH:-}" ]; then
    name=$(printf '%s' "$CHANGE_BRANCH" | LC_ALL=C tr -c 'A-Za-z0-9._-' '[-*]')
fi
echo "change-file.sh: the change since $CHANGE_TARGET changes what is released but adds no change file; add" \
    "$CHANGES_DIR/$name.md, whose first line is Level: patch, Level: minor or Level: major (CLAUDE.md, Releases)," \
    "then a blank line and the release note" >&2
exit 1
