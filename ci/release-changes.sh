# shellcheck shell=sh
# Sourced, not run: what the next release of the git repository the current directory is in takes, for
# ci/next-version.sh (its version) and ci/change-notes.sh (its notes). Needs ci/release-tags.sh sourced first, and the
# repository's release tags fetched: an ancestry check needs the tag locally.
#
# A pull request that changes released paths adds one change file under docs/releases/changes/ (named <branch>.md).
# Its first line is `Level: patch`, `Level: minor` or `Level: major`, as CLAUDE.md's Releases section says which; a
# blank line and the release note in Markdown, which may be empty, follow. A release takes every change file added
# since the release it raises, so a build that folds several merges releases them all at once. Each function says why
# it failed on standard error, prefixed with the name of the script that sourced it.

# The directory the change files are in, relative to the repository's top level.
CHANGES_DIR=docs/releases/changes

# release_base: print the version, without the `v`, of the release HEAD's next release raises: the highest plain
# version tag (ci/release-tags.sh) that is HEAD or an ancestor of it. Prints nothing when a release tag other than
# that one contains HEAD, as a re-run of an older main build finds after a newer release: what it would release is
# released. Returns 1 when no release tag is HEAD or an ancestor of it, or git fails.
release_base() {
    tags=$(git tag --merged HEAD) || { echo "${0##*/}: cannot list the tags HEAD contains" >&2; return 1; }
    released=$(printf '%s\n' "$tags" | released_versions) ||
        { echo "${0##*/}: cannot sort the released versions" >&2; return 1; }
    base=$(printf '%s\n' "$released" | tail -n 1)
    [ -n "$base" ] || { echo "${0##*/}: no release tag is HEAD or an ancestor of it" >&2; return 1; }
    tags=$(git tag --contains HEAD) || { echo "${0##*/}: cannot list the tags that contain HEAD" >&2; return 1; }
    later=$(printf '%s\n' "$tags" | released_versions) ||
        { echo "${0##*/}: cannot sort the released versions" >&2; return 1; }
    for v in $later; do
        [ "$v" = "$base" ] || return 0
    done
    echo "$base"
}

# release_changes: print the change files HEAD's next release takes, one path a line relative to the top level, in
# the order of their paths: those added between release_base's tag and HEAD and still there at HEAD. Prints nothing
# when there are none, or release_base prints nothing. Returns 1 when release_base fails, or git does.
release_changes() {
    base=$(release_base) || return 1
    [ -n "$base" ] || return 0
    # Without rename detection, a change file moved in from elsewhere counts as added.
    files=$(git diff --no-renames --diff-filter=A --name-only "v$base" HEAD -- "$CHANGES_DIR/") ||
        { echo "${0##*/}: cannot list the change files added since v$base" >&2; return 1; }
    [ -z "$files" ] || printf '%s\n' "$files"
}

# change_level FILE: print the level of the change file at path FILE, as HEAD holds it: patch, minor or major.
# Returns 1, naming FILE and saying why, when HEAD has no such file or its first line is no valid `Level:` line.
change_level() {
    text=$(git show "HEAD:$1") || { echo "${0##*/}: cannot read $1 at HEAD" >&2; return 1; }
    # A CRLF line end is the same line.
    first=$(printf '%s\n' "$text" | head -n 1 | tr -d '\r')
    case "$first" in
    "Level: patch" | "Level: minor" | "Level: major") echo "${first#Level: }" ;;
    *)
        echo "${0##*/}: $1: its first line is \"$first\", not Level: patch, Level: minor or Level: major" >&2
        return 1
        ;;
    esac
}

# change_notes FILE: print the release note of the change file at path FILE, as HEAD holds it: what follows its
# `Level:` line and the blank line after it, without blank lines at its end; nothing for an empty note. Returns 1 as
# change_level does.
change_notes() {
    change_level "$1" >/dev/null || return 1
    text=$(git show "HEAD:$1") || { echo "${0##*/}: cannot read $1 at HEAD" >&2; return 1; }
    notes=$(printf '%s\n' "$text" | sed '1d; 2{/^[[:space:]]*$/d;}')
    [ -z "$notes" ] || printf '%s\n' "$notes"
}
