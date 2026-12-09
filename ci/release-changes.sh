# shellcheck shell=sh
# Sourced, not run: what the next release of the git repository the current directory is in takes, for
# ci/next-version.sh (its version) and ci/change-notes.sh (its notes), and what a change file is, for
# ci/change-file.sh, which checks a pull request's. Needs ci/release-tags.sh sourced first, and the repository's
# release tags fetched: an ancestry check needs the tag locally.
#
# A pull request that changes released paths adds one change file directly in docs/releases/changes/, named <branch>.md
# with each character of the branch's name other than an ASCII letter, a digit, `.`, `_` and `-` made `-` (a gate-pin
# raise's is named after the release it pins instead: CLAUDE.md, Releases). Its first line is `Level: patch`,
# `Level: minor` or `Level: major`, as CLAUDE.md's Releases section says which; a blank line and the release note in
# Markdown, which may be empty, follow.
# Every `.md` file directly in that directory is a change file; files of other names, and those in subdirectories, are
# not read. A release takes every change file added since the release it raises, so a build that folds several merges
# releases them all at once. A path is a change file's for good: the files stay after their release, and one rewritten
# in place is not added, so a later change under a released file's name is never released. Each function says why it
# failed on standard error, prefixed with the name of the script that sourced it.

# The directory the change files are in, relative to the repository's top level.
CHANGES_DIR=docs/releases/changes
# The change files, as a git pathspec that means the same from any directory of the repository.
CHANGES_PATHSPEC=":(top,glob)$CHANGES_DIR/*.md"
# The paths a change file may have, as an extended regular expression for `LC_ALL=C grep -Ex`: a name of ASCII letters,
# digits, `.`, `_` and `-`, as every branch's name with its other characters made `-` is, so that git lists it unquoted
# and no shell splits or globs it. ci/change-file.sh refuses a pull request that adds a change file of any other name.
# CHANGES_DIR holds no character special to the expression.
# shellcheck disable=SC2034 # Read by ci/change-file.sh, which sources this.
CHANGES_NAME_ERE="$CHANGES_DIR/[A-Za-z0-9._-]+\.md"

# release_base: print the version, without the `v`, of the release HEAD's next release raises: the highest plain
# version tag (ci/release-tags.sh) that is HEAD or an ancestor of it, an x.y.z version without leading zeros. Prints
# nothing when a release tag other than that one contains HEAD, as a re-run of an older main build finds after a newer
# release: what it would release is released. Returns 1 when no release tag is HEAD or an ancestor of it, the highest
# one is no x.y.z version, or git fails.
release_base() {
    tags=$(git tag --merged HEAD) || { echo "${0##*/}: cannot list the tags HEAD contains" >&2; return 1; }
    released=$(printf '%s\n' "$tags" | released_versions) ||
        { echo "${0##*/}: cannot sort the released versions" >&2; return 1; }
    base=$(printf '%s\n' "$released" | tail -n 1)
    [ -n "$base" ] || { echo "${0##*/}: no release tag is HEAD or an ancestor of it" >&2; return 1; }
    # Without leading zeros, which the shell's arithmetic would read as octal.
    printf '%s\n' "$base" | grep -Eqx '(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)' ||
        { echo "${0##*/}: the highest release, v$base, is no x.y.z version" >&2; return 1; }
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
    # Without rename detection, a change file moved in from elsewhere counts as added; without quoting, a non-ASCII
    # name comes out as the path git show reads.
    files=$(git -c core.quotePath=false diff --no-renames --diff-filter=A --name-only "v$base" HEAD -- \
        "$CHANGES_PATHSPEC") ||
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
# `Level:` line and the blank line after it, with LF line ends and without blank lines at its end; nothing for a note
# of white space alone. Returns 1 as change_level does.
change_notes() {
    change_level "$1" >/dev/null || return 1
    text=$(git show "HEAD:$1") || { echo "${0##*/}: cannot read $1 at HEAD" >&2; return 1; }
    # Lines up to the last that is not blank, kept until then because a blank one may still have text after it.
    printf '%s\n' "$text" | awk '
        { sub(/\r$/, "") }
        NR == 1 || (NR == 2 && /^[[:space:]]*$/) { next }
        { line[++n] = $0; if (/[^[:space:]]/) last = n }
        END { for (i = 1; i <= last; i++) print line[i] }'
}
