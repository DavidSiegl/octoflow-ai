#!/bin/sh
# Print the release notes of the version ci/next-version.sh derives for HEAD, from the same change files
# (ci/release-changes.sh): when one of them has a note, that note as it is; when several have, each under a `# <name>`
# heading of its own, the file's name without `.md` (its branch, as a rule: CLAUDE.md, Releases), in the order of
# their paths, and a last heading, `# Pull requests`, over what GitHub appends. A file whose note is empty or white
# space alone adds nothing. Prints nothing when there is nothing to release, or no note. Needs the release tags
# fetched. Exits 0 having printed the notes; exits 1, saying why on standard error, as ci/next-version.sh does;
# exits 2 on a usage error.
#
#   ci/change-notes.sh
#
# The Jenkinsfile's Release stage gives GitHub what it prints as the release's own words, which GitHub puts before the
# notes it generates from the pull requests.
set -eu

[ $# -eq 0 ] || { echo "usage: change-notes.sh" >&2; exit 2; }
# shellcheck source=ci/release-tags.sh
. "$(dirname "$0")/release-tags.sh"
# shellcheck source=ci/release-changes.sh
. "$(dirname "$0")/release-changes.sh"

files=$(release_changes) || exit 1

# Every note is read before anything is printed, so that a file that fails prints no notes; one path a line, so that
# no name is split or globbed. headed holds each note under its heading, a blank line between one note and the next
# heading; count says how many there are.
count=0
headed=
only=
while IFS= read -r f; do
    [ -n "$f" ] || continue
    note=$(change_notes "$f") || exit 1
    [ -n "$note" ] || continue
    name=${f##*/}
    [ "$count" -eq 0 ] || headed="$headed

"
    headed=$(printf '%s# %s\n\n%s' "$headed" "${name%.md}" "$note")
    count=$((count + 1))
    only=$note
done <<EOF
$files
EOF

case "$count" in
0) ;;
1) printf '%s\n' "$only" ;;
*) printf '%s\n\n# Pull requests\n' "$headed" ;;
esac
