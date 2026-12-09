#!/bin/sh
# Print the version a build of HEAD, a commit of main in the git repository the current directory is in, releases:
# the highest release HEAD contains raised by the highest level among the change files added since
# (ci/release-changes.sh, which says what those are). Patch raises x.y.z to x.y.(z+1), minor to x.(y+1).0, major to
# (x+1).0.0. Prints nothing when there is nothing to release: no change file added since, or a release tag above
# that one already contains HEAD (a re-run of an older build). Needs the release tags fetched. Exits 0 having
# printed the version or nothing; exits 1, saying why on standard error, when no release tag is HEAD or an ancestor
# of it, the highest one is no x.y.z version, a change file has no valid `Level:` line (naming it), or git fails;
# exits 2 on a usage error.
#
#   ci/next-version.sh
#
# The Jenkinsfile runs it on main's builds: the version it prints is stamped into the tree before Package
# (ci/stamp-version.sh) and released by the Release stage; nothing printed, nothing is released.
set -eu

[ $# -eq 0 ] || { echo "usage: next-version.sh" >&2; exit 2; }
# shellcheck source=ci/release-tags.sh
. "$(dirname "$0")/release-tags.sh"
# shellcheck source=ci/release-changes.sh
. "$(dirname "$0")/release-changes.sh"

base=$(release_base) || exit 1
[ -n "$base" ] || exit 0
files=$(release_changes) || exit 1
[ -n "$files" ] || exit 0

# The highest level, ranked patch 1, minor 2, major 3; every file is checked, so that an invalid one fails the build
# whatever the others say.
# One path a line, as git listed them, so that no name is split or globbed whatever it holds.
rank=0
while IFS= read -r f; do
    level=$(change_level "$f") || exit 1
    case "$level" in
    patch) [ "$rank" -ge 1 ] || rank=1 ;;
    minor) [ "$rank" -ge 2 ] || rank=2 ;;
    major) rank=3 ;;
    esac
done <<EOF
$files
EOF

major=${base%%.*}
rest=${base#*.}
minor=${rest%%.*}
patch=${rest#*.}
case "$rank" in
1) echo "$major.$minor.$((patch + 1))" ;;
2) echo "$major.$((minor + 1)).0" ;;
3) echo "$((major + 1)).0.0" ;;
esac
