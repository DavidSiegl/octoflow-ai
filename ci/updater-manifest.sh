#!/bin/sh
# Print the desktop app's update manifest for release TAG, the latest.json Tauri's updater reads
# (https://v2.tauri.app/plugin/updater/#static-json-file): `version`, TAG without its leading v; `notes`, NOTES_FILE's
# text; `pub_date`, now, in UTC as RFC 3339; and `platforms`, `linux-x86_64` for the AppImage and `darwin-aarch64` for
# the macOS app's tarball, each with the `url` of TAG's release asset in $GH_REPO (owner/name) and as its `signature`
# the text of LINUX_SIG or MACOS_SIG, the `.sig` file `tauri signer sign` wrote beside that asset. Exits 0 having
# printed it; exits 1, saying why on standard error, when a file cannot be read or jq fails; exits 2 on a usage error,
# GH_REPO unset or TAG not a v followed by a version included.
#
#   GH_REPO=OWNER/NAME ci/updater-manifest.sh TAG NOTES_FILE LINUX_SIG MACOS_SIG
#
# .github/workflows/macos-binary.yml's updater job runs it and uploads what it prints as the release's latest.json,
# after the assets and signatures it names. Needs jq, which the runner and the Jenkins agent have.
set -eu

usage="usage: GH_REPO=OWNER/NAME updater-manifest.sh TAG NOTES_FILE LINUX_SIG MACOS_SIG"
[ $# -eq 4 ] || { echo "$usage" >&2; exit 2; }
[ -n "${GH_REPO:-}" ] || { echo "$usage" >&2; exit 2; }
tag=$1
case "$tag" in
    v[0-9]*) ;;
    *) echo "updater-manifest.sh: $tag is not a release tag, v and a version" >&2; exit 2 ;;
esac

# Each read here rather than by jq's --rawfile, so that a missing file is named as such and not as a jq error.
read_file() {
    cat "$1" || { echo "updater-manifest.sh: cannot read $2 from $1" >&2; exit 1; }
}
notes=$(read_file "$2" "the release notes")
linux_sig=$(read_file "$3" "the AppImage's signature")
macos_sig=$(read_file "$4" "the macOS app's signature")
pub_date=$(date -u +%Y-%m-%dT%H:%M:%SZ) || { echo "updater-manifest.sh: cannot read the time" >&2; exit 1; }

assets="https://github.com/$GH_REPO/releases/download/$tag"
jq -n \
    --arg version "${tag#v}" \
    --arg notes "$notes" \
    --arg pub_date "$pub_date" \
    --arg linux_url "$assets/octoflow-desktop-linux-x86_64.AppImage" \
    --arg linux_sig "$linux_sig" \
    --arg macos_url "$assets/octoflow-desktop-macos-arm64.app.tar.gz" \
    --arg macos_sig "$macos_sig" \
    '{
        version: $version,
        notes: $notes,
        pub_date: $pub_date,
        platforms: {
            "linux-x86_64": {signature: $linux_sig, url: $linux_url},
            "darwin-aarch64": {signature: $macos_sig, url: $macos_url}
        }
    }' || { echo "updater-manifest.sh: jq cannot write the manifest" >&2; exit 1; }
