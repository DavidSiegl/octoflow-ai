#!/bin/sh
# Print the desktop app's update manifest for release TAG, the latest.json Tauri's updater reads
# (https://v2.tauri.app/plugin/updater/#static-json-file): `version`, TAG without its leading v; `notes`, NOTES_FILE's
# text; `pub_date`, now, in UTC as RFC 3339; and `platforms`, `linux-x86_64` for the AppImage and `darwin-aarch64` for
# the macOS app's tarball, each with the `url` of TAG's release asset in $GH_REPO (owner/name) and as its `signature`
# the text of LINUX_SIG or MACOS_SIG, the `.sig` file `tauri signer sign` wrote beside that asset. Without the MACOS_SIG
# argument, `platforms` holds `linux-x86_64` alone, for a release whose macOS app is not there yet. Each file's text
# loses its trailing newlines. Exits 0 having printed it; exits 1, saying why on standard error, when a file cannot be
# read or awk fails; exits 2 on a usage error, GH_REPO unset or TAG not a v followed by a version included.
#
#   GH_REPO=OWNER/NAME ci/updater-manifest.sh TAG NOTES_FILE LINUX_SIG [MACOS_SIG]
#
# .github/workflows/macos-binary.yml's updater-linux and updater jobs run it and upload what it prints as the release's
# latest.json, after the assets and signatures it names. Needs only sh, cat, date and awk: the Jenkins agent, where
# xtask/tests/updater_manifest.rs runs it, has no jq.
set -eu

usage="usage: GH_REPO=OWNER/NAME updater-manifest.sh TAG NOTES_FILE LINUX_SIG [MACOS_SIG]"
[ $# -eq 3 ] || [ $# -eq 4 ] || { echo "$usage" >&2; exit 2; }
[ -n "${GH_REPO:-}" ] || { echo "$usage" >&2; exit 2; }
tag=$1
case "$tag" in
    v[0-9]*) ;;
    *) echo "updater-manifest.sh: $tag is not a release tag, v and a version" >&2; exit 2 ;;
esac

read_file() {
    cat "$1" || { echo "updater-manifest.sh: cannot read $2 from $1" >&2; exit 1; }
}
notes=$(read_file "$2" "the release notes")
linux_sig=$(read_file "$3" "the AppImage's signature")
assets="https://github.com/$GH_REPO/releases/download/$tag"
# An empty macos_url leaves macOS out.
macos_url=
macos_sig=
if [ $# -eq 4 ]; then
    macos_url="$assets/octoflow-desktop-macos-arm64.app.tar.gz"
    macos_sig=$(read_file "$4" "the macOS app's signature")
fi
pub_date=$(date -u +%Y-%m-%dT%H:%M:%SZ) || { echo "updater-manifest.sh: cannot read the time" >&2; exit 1; }

# The values reach awk through its environment, which, unlike -v, leaves their backslashes as they are. quote writes
# one as a JSON string (RFC 8259, section 7): `"` and `\` escaped, and every control character below U+0020; any other
# byte, UTF-8 included, as it is.
VERSION=${tag#v} NOTES=$notes PUB_DATE=$pub_date \
    LINUX_URL="$assets/octoflow-desktop-linux-x86_64.AppImage" LINUX_SIG=$linux_sig \
    MACOS_URL=$macos_url MACOS_SIG=$macos_sig \
    awk '
    function quote(s,    out, i, c) {
        out = ""
        for (i = 1; i <= length(s); i++) {
            c = substr(s, i, 1)
            if (c == "\\" || c == "\"") out = out "\\" c
            else if (c in control) out = out control[c]
            else out = out c
        }
        return "\"" out "\""
    }
    function platform(url, sig) {
        return "{\"signature\": " quote(sig) ", \"url\": " quote(url) "}"
    }
    BEGIN {
        for (i = 1; i < 32; i++) control[sprintf("%c", i)] = sprintf("\\u%04x", i)
        control["\t"] = "\\t"; control["\n"] = "\\n"; control["\r"] = "\\r"
        print "{"
        print "  \"version\": " quote(ENVIRON["VERSION"]) ","
        print "  \"notes\": " quote(ENVIRON["NOTES"]) ","
        print "  \"pub_date\": " quote(ENVIRON["PUB_DATE"]) ","
        print "  \"platforms\": {"
        macos = ENVIRON["MACOS_URL"] != ""
        print "    \"linux-x86_64\": " platform(ENVIRON["LINUX_URL"], ENVIRON["LINUX_SIG"]) (macos ? "," : "")
        if (macos) print "    \"darwin-aarch64\": " platform(ENVIRON["MACOS_URL"], ENVIRON["MACOS_SIG"])
        print "  }"
        print "}"
    }' || { echo "updater-manifest.sh: awk cannot write the manifest" >&2; exit 1; }
