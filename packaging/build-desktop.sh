#!/bin/sh
# Build the desktop app in ui/ for release. The app links the engine and is the orchestrator itself, its own sidecar
# and the CLI (ui/src-tauri/src/lib.rs), so it bundles no other binary and needs no checkout. Writes to dist/, each
# with its .sha256: on Linux
# octoflow-desktop-linux-<arch>.deb and .AppImage, on macOS octoflow-desktop-macos-<arch>.dmg, signed ad hoc only. Each
# holds build-binary.sh's third-party licenses, the crates', as THIRD-PARTY-LICENSES.html among the app's resources, and
# beside it as THIRD-PARTY-LICENSES-NPM.html those of the npm packages its window bundles, which
# ui/scripts/npm-licenses.js writes here to dist/octoflow-desktop-npm-licenses.html, the release's copy. The app's
# version is the release's, as ci/release-version.sh reads it. The .deb also installs octoflow's Tab completion for
# bash, zsh and fish, packaging/completions' scripts, and recommends bash-completion, whose loader bash's script
# needs; the build fails on a .deb without the scripts, the licenses or that recommend. The AppImage's bundling, which
# downloads its tools, is tried up to three times before it fails the build. Run build-binary.sh first.
# Jenkins's Package stage builds the Linux app with it, and .github/workflows/macos-binary.yml the macOS one.
set -eu

cd "$(dirname "$0")/.."

case "$(uname -s)" in
    Linux) os=linux build_bundles=deb ;; # The AppImage has a step of its own, below.
    Darwin) os=macos build_bundles=app,dmg ;;
    *) echo "build-desktop.sh: no desktop app is built for $(uname -s)" >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=arm64 ;;
    *) echo "build-desktop.sh: no desktop app is built for $(uname -m)" >&2; exit 1 ;;
esac
notices=dist/octoflow-third-party-licenses.html
npm_notices=dist/octoflow-desktop-npm-licenses.html
[ -f "$notices" ] || { echo "build-desktop.sh: no $notices; run packaging/build-binary.sh first" >&2; exit 1; }

version=$(ci/release-version.sh)

mkdir -p build/desktop
# Under the name Tauri bundles it as, so the config below names a file in ui/src-tauri, which resource paths are
# relative to.
cp "$notices" ui/src-tauri/THIRD-PARTY-LICENSES.html

# Where the .deb installs its shell completion scripts: the vendor directories bash-completion, zsh's compinit and
# fish load a command's completion from on its first Tab. Each is packaging/completions' file of the same name
# (generate.sh there writes them); the config below maps them, and the check of the built .deb looks for them.
deb_completions="usr/share/bash-completion/completions/octoflow usr/share/zsh/vendor-completions/_octoflow
usr/share/fish/vendor_completions.d/octoflow.fish"
deb_files=""
for completion in $deb_completions; do
    # Relative to ui/src-tauri, as Tauri reads a bundled file's source path.
    deb_files="${deb_files:+$deb_files, }\"/$completion\": \"../../packaging/completions/${completion##*/}\""
done

# The package the .deb recommends: bash reads deb_completions' bash script only through bash-completion's loader,
# which minimal and container images leave out. A recommend, not a depend: apt installs it by default, and without
# it only bash's completion is missing. The config below names it, and the check of the built .deb looks for it.
deb_recommends="bash-completion"

# Merged over tauri.conf.json, which bundles nothing, so that cargo test and tauri dev need no license files on
# disk. signingIdentity "-" signs the macOS app ad hoc: macOS reports an unsigned app downloaded onto Apple
# silicon as damaged, and an app signed ad hoc only as from an unidentified developer.
config="$PWD/build/desktop/tauri.release.json"
cat > "$config" <<EOF
{
  "version": "$version",
  "bundle": {
    "active": true,
    "resources": ["THIRD-PARTY-LICENSES.html", "THIRD-PARTY-LICENSES-NPM.html"],
    "linux": { "deb": { "files": { $deb_files }, "recommends": ["$deb_recommends"] } },
    "macOS": { "signingIdentity": "-" }
  }
}
EOF

# AppImage's tools are themselves AppImages; extracting them needs no FUSE on the build machine.
export APPIMAGE_EXTRACT_AND_RUN=1
# Extracted so, an AppImage leaves $TMPDIR/appimage_extracted_<hash> behind, never removed by its runtime: linuxdeploy
# and appimagetool one each a build, and the desktop AppImage one each smoke test. So each of them runs with a TMPDIR
# of its own, build_tmp for the Tauri CLI and smoke_dir for the smoke test, removed when done and, should the
# script stop first, on its exit, a failure, Ctrl-C, SIGHUP or SIGTERM. One a kill -9 leaves in build_tmp is removed
# by the next build. macOS builds no AppImage, and its build's temporary files go the same way, as does the .dmg smoke
# test's smoke_dir, the .dmg detached first.
build_tmp="$PWD/build/desktop/tmp"
# The directory the running or last smoke test works in, the AppImage's TMPDIR or the .dmg's mount point's parent;
# empty until one starts.
smoke_dir=''
# The extractions hold read-only directories, which rm -rf alone cannot empty. A .dmg still mounted at
# $smoke_dir/mnt, by a smoke test that failed or was stopped, is detached first, since its read-only volume cannot be
# emptied either. Only a mounted one: given a path that is no mount point, hdiutil detach could act on the volume
# holding it. A signal arriving during hdiutil attach runs the trap once attach has returned, so a .dmg it attached
# is mounted by then. Should the detach fail, it says so and so does the removal.
remove_temporaries() {
    if [ -n "$smoke_dir" ] && mount | grep -qF " on $smoke_dir/mnt ("; then
        hdiutil detach -quiet -force "$smoke_dir/mnt" \
            || echo "build-desktop.sh: could not detach the .dmg mounted at $smoke_dir/mnt" >&2
    fi
    for dir in "$build_tmp" ${smoke_dir:+"$smoke_dir"}; do
        [ ! -e "$dir" ] || { chmod -R u+rwX "$dir" && rm -rf "$dir"; } \
            || echo "build-desktop.sh: could not remove $dir" >&2
    done
}
# The pids of the AppImage smoke test's serve, the AppImage's runtime, and of the orchestrator it runs, once found;
# empty when none is running. A signal sent to this script alone, rather than to its process group as a Ctrl-C at a
# terminal is, reaches neither of them.
serve_pid='' orchestrator=''
# gone PID: whether process PID has ended: no /proc entry, or a zombie's, state Z after its "(comm) ". Linux only, as
# the AppImage smoke test that sets the pids above is.
gone() {
    [ ! -e "/proc/$1" ] || [ "$(sed -n 's/.*) \(.\).*/\1/p' "/proc/$1/stat" 2>/dev/null)" = Z ]
}
# Stops serve before its directory goes. The orchestrator by its own pid too: the smoke test's failed check may be
# that the runtime's death did not stop it. Waits up to 2 s for both to end, so that neither still writes in the
# directory while it is removed; one that outlives that is left, and the removal may then fail and say so.
clean_up() {
    for pid in $orchestrator $serve_pid; do kill "$pid" 2>/dev/null || true; done
    tries=0
    for pid in $orchestrator $serve_pid; do
        until gone "$pid" || [ "$tries" -ge 20 ]; do tries=$((tries + 1)); sleep 0.1; done
    done
    remove_temporaries
}
trap clean_up EXIT
# Dies of the signal after cleaning up, so that a caller sees how the script ended.
trap 'clean_up; trap - EXIT HUP; kill -HUP $$' HUP
trap 'clean_up; trap - EXIT INT; kill -INT $$' INT
trap 'clean_up; trap - EXIT TERM; kill -TERM $$' TERM
# tauri SUBCOMMAND ARGUMENT...: run the Tauri CLI's build or bundle for the release, in ui/ and with the config above.
tauri() {
    subcommand=$1
    shift
    (cd ui && TMPDIR="$build_tmp" npm run tauri -- "$subcommand" --ci --config "$config" "$@")
}

remove_temporaries
mkdir "$build_tmp"
(
    cd ui
    npm ci --no-audit --no-fund
    # Before the long build, so that a package under a license packaging/about.toml does not accept fails first.
    rm -f "../$npm_notices"
    node scripts/npm-licenses.js "../$npm_notices"
    cp "../$npm_notices" src-tauri/THIRD-PARTY-LICENSES-NPM.html
)
tauri build --bundles "$build_bundles"
if [ "$os" = linux ]; then
    # From the program just built, so that a try costs no build. Its tools come from GitHub, some fetched by
    # linuxdeploy itself, and a connection that fails now works a little later. --verbose: Tauri drops what linuxdeploy
    # says without it. Only the AppImage is tried again, never the .deb: a failed try leaves the program marked as an
    # AppImage's, which the updater in a .deb bundled from it would go by. The next try finds that mark there and warns
    # that it failed to add the bundler type, which does no harm.
    max_tries=3
    try=1
    until tauri bundle --bundles appimage --verbose; do
        if [ "$try" -ge "$max_tries" ]; then
            echo "build-desktop.sh: could not bundle the AppImage in $max_tries tries" >&2
            exit 1
        fi
        echo "build-desktop.sh: try $try of $max_tries to bundle the AppImage failed; the next is in 30 s" >&2
        try=$((try + 1))
        sleep 30
    done
fi
remove_temporaries

# publish EXT FILE: copy FILE, the one bundle of this version Tauri made of a kind, to the name the release gives
# it, dist/octoflow-desktop-<os>-<arch>.EXT, and write its .sha256. FILE is a glob, so none or several of them
# arrive as anything but one existing file.
publish() {
    ext=$1
    shift
    [ $# -eq 1 ] && [ -f "$1" ] || { echo "build-desktop.sh: tauri build made no single $*" >&2; exit 1; }
    name="octoflow-desktop-$os-$arch.$ext"
    cp "$1" "dist/$name"
    if command -v sha256sum >/dev/null 2>&1; then
        (cd dist && sha256sum "$name" > "$name.sha256")
    else
        (cd dist && shasum -a 256 "$name" > "$name.sha256")
    fi
    echo "built dist/$name and dist/$name.sha256"
}

# smoke_cli DIR PROGRAM: run PROGRAM, an absolute path, as the CLI from DIR, as a user would from a project: --help
# exits 0, and workflows exits 0 listing the built-in default, as build-binary.sh asks of the binary. Calls
# smoke_fail, which the caller defines, naming the check, when one fails.
smoke_cli() {
    (cd "$1" && "$2" --help >/dev/null) || smoke_fail "$2 --help did not exit 0"
    (cd "$1" && "$2" workflows >"$1/workflows.out") || smoke_fail "$2 workflows did not exit 0"
    grep -q '^default ' "$1/workflows.out" || smoke_fail "$2 workflows did not list the default workflow"
    rm -f "$1/workflows.out"
}

# smoke_appimage APPIMAGE: run the AppImage, an absolute path, as the CLI from a new directory, as smoke_cli does,
# and check that a program the CLI starts, a stand-in herdr that doctor asks for its version, gets neither the
# bundle's LD_LIBRARY_PATH entries nor PYTHONHOME, and that serve runs in that directory (UserShell in
# ui/src-tauri/src/lib.rs). serve is the one command that needs no herdr and stays up long enough to read its /proc
# entry. Exits 1, naming the check, when one fails.
smoke_appimage() {
    smoke=$(mktemp -d)
    smoke=$(cd "$smoke" && pwd -P)
    smoke_dir=$smoke
    # For the AppImage's extraction (APPIMAGE_EXTRACT_AND_RUN, above). Nothing after this function, the script's last
    # step, makes temporary files.
    export TMPDIR="$smoke"
    # The EXIT trap stops serve.
    smoke_fail() {
        echo "build-desktop.sh: the AppImage as the CLI: $*" >&2
        exit 1
    }
    smoke_cli "$smoke" "$1"

    # The environment the CLI's children get: /proc/<pid>/environ would show only what the app itself was started
    # with, the bundle's, which it replaces once running. doctor's own status is not the check: it finds no herdr.
    mkdir "$smoke/bin" || smoke_fail "could not make $smoke/bin"
    printf '#!/bin/sh\nenv > "%s/herdr.env"\nexit 1\n' "$smoke" >"$smoke/bin/herdr" \
        || smoke_fail "could not write the stand-in herdr"
    chmod 755 "$smoke/bin/herdr" || smoke_fail "could not make the stand-in herdr executable"
    (cd "$smoke" && PATH="$smoke/bin:$PATH" "$1" doctor >/dev/null 2>&1) || true
    [ -s "$smoke/herdr.env" ] || smoke_fail "doctor did not run the herdr on PATH"
    # The bundle is the AppImage's extraction, under TMPDIR.
    if sed -n 's/^LD_LIBRARY_PATH=//p' "$smoke/herdr.env" | tr ':' '\n' | grep -q "^$smoke/"; then
        smoke_fail "the CLI's children get the bundle's LD_LIBRARY_PATH: $(grep '^LD_LIBRARY_PATH=' "$smoke/herdr.env")"
    fi
    for name in PYTHONHOME APPDIR APPIMAGE GTK_PATH; do
        if grep -q "^$name=" "$smoke/herdr.env"; then
            smoke_fail "the CLI's children have $name set: $(grep "^$name=" "$smoke/herdr.env")"
        fi
    done

    (cd "$smoke" && exec "$1" serve >serve.out) &
    serve_pid=$!
    tries=0
    until [ -s "$smoke/serve.out" ]; do
        tries=$((tries + 1))
        [ "$tries" -le 30 ] || smoke_fail "serve printed no address in 30 s"
        kill -0 "$serve_pid" 2>/dev/null || smoke_fail "serve exited before printing its address"
        sleep 1
    done

    # The AppImage's runtime extracts the bundle and starts AppRun, which execs the app, which is the orchestrator:
    # the nearest descendant running $APPDIR/usr/bin/octoflow.
    pids=$serve_pid
    while [ -z "$orchestrator" ] && [ -n "$pids" ]; do
        next=
        for pid in $pids; do
            case "$(readlink "/proc/$pid/exe" 2>/dev/null)" in
                */usr/bin/octoflow) orchestrator=$pid; break ;;
            esac
            # ps exits 1 for a process with no children, which is only a leaf of the walk.
            next="$next $(ps -o pid= --ppid "$pid" || true)"
        done
        pids=$next
    done
    [ -n "$orchestrator" ] || smoke_fail "no process of serve's runs the app's usr/bin/octoflow"
    cwd=$(readlink "/proc/$orchestrator/cwd") || smoke_fail "cannot read the orchestrator's directory"
    [ "$cwd" = "$smoke" ] || smoke_fail "serve runs in $cwd, not the caller's $smoke"

    # The runtime, as timeout or a service manager would stop it: under APPIMAGE_EXTRACT_AND_RUN it stays serve's
    # parent and passes on no signal, so serve stops only by the SIGTERM it asked for at its parent's death
    # (Cli::run in ui/src-tauri/src/lib.rs).
    kill "$serve_pid"
    tries=0
    until gone "$orchestrator"; do
        tries=$((tries + 1))
        [ "$tries" -le 20 ] || smoke_fail "serve still runs 2 s after the AppImage's runtime got SIGTERM"
        sleep 0.1
    done
    # The runtime's status is its death by SIGTERM's; the orchestrator's, an orphan's, reaches no one.
    wait "$serve_pid" || true
    serve_pid='' orchestrator=''
    remove_temporaries
    echo "smoke-tested dist/$(basename "$1") as the CLI"
}

# smoke_dmg DMG: get the CLI from the .dmg, an absolute path, as docs/desktop-app.md tells a Mac user to, and run it from a
# new directory, as smoke_cli does, through a symlink to Contents/MacOS/octoflow in the mounted Octoflow.app: the
# app's own executable, which runs the CLI when given arguments (cli in ui/src-tauri/src/lib.rs). Detaches the .dmg;
# exits 1, naming the check, when one fails.
smoke_dmg() {
    smoke=$(mktemp -d)
    smoke=$(cd "$smoke" && pwd -P)
    smoke_dir=$smoke
    # The EXIT trap detaches the .dmg and removes the directory.
    smoke_fail() {
        echo "build-desktop.sh: the .dmg's app as the CLI: $*" >&2
        exit 1
    }
    mkdir "$smoke/mnt" "$smoke/bin" "$smoke/project" || smoke_fail "could not make directories in $smoke"
    hdiutil attach -quiet -nobrowse -readonly -mountpoint "$smoke/mnt" "$1" || smoke_fail "could not mount $1"
    app="$smoke/mnt/Octoflow.app"
    ln -s "$app/Contents/MacOS/octoflow" "$smoke/bin/octoflow" || smoke_fail "could not link the orchestrator"
    smoke_cli "$smoke/project" "$smoke/bin/octoflow"
    # The volume can be busy for a moment after the processes started from it exit, as Spotlight looks at it.
    tries=0
    until hdiutil detach -quiet "$smoke/mnt"; do
        tries=$((tries + 1))
        if [ "$tries" -ge 5 ]; then
            hdiutil detach -quiet -force "$smoke/mnt" || smoke_fail "could not detach $smoke/mnt"
            break
        fi
        sleep 2
    done
    remove_temporaries
    echo "smoke-tested dist/$(basename "$1") as the CLI, by symlink"
}

# The Cargo workspace's target directory (Cargo.toml at the top), where tauri build writes the shell's bundles.
out="target/release/bundle"
# Each bundle's executable must be octoflow (mainBinaryName in ui/src-tauri/tauri.conf.json): docs/desktop-app.md gives the
# .deb's /usr/bin/octoflow and the .app's Contents/MacOS/octoflow as the CLI.
if [ "$os" = linux ]; then
    for deb in "$out/deb/Octoflow_${version}_"*.deb; do
        # A .deb's paths start with ./ when dpkg-deb built it, and may not when Tauri did.
        files=$(dpkg-deb --contents "$deb" | awk '{print $NF}')
        if ! printf '%s\n' "$files" | grep -Eqx '(\./)?usr/bin/octoflow'; then
            echo "build-desktop.sh: $deb has no usr/bin/octoflow; its usr/bin holds:" >&2
            printf '%s\n' "$files" | grep -E '^(\./)?usr/bin/' >&2 || true
            exit 1
        fi
        for resource in THIRD-PARTY-LICENSES.html THIRD-PARTY-LICENSES-NPM.html; do
            printf '%s\n' "$files" | grep -Eq "/${resource%.html}\\.html\$" \
                || { echo "build-desktop.sh: $deb has no $resource" >&2; exit 1; }
        done
        for completion in $deb_completions; do
            printf '%s\n' "$files" | grep -Fqx -e "$completion" -e "./$completion" \
                || { echo "build-desktop.sh: $deb has no $completion" >&2; exit 1; }
        done
        recommends=$(dpkg-deb --field "$deb" Recommends) \
            || { echo "build-desktop.sh: cannot read $deb's Recommends field" >&2; exit 1; }
        # A comma-separated list, each entry maybe with a version or alternatives: the package's name is enough.
        printf '%s\n' "$recommends" | tr ',|' '\n' | sed 's/^ *//; s/[ (].*//' | grep -Fqx "$deb_recommends" \
            || { echo "build-desktop.sh: $deb does not recommend $deb_recommends; Recommends: $recommends" >&2
                 exit 1; }
    done
    publish deb "$out/deb/Octoflow_${version}_"*.deb
    publish AppImage "$out/appimage/Octoflow_${version}_"*.AppImage
    smoke_appimage "$PWD/dist/octoflow-desktop-$os-$arch.AppImage"
else
    [ -x "$out/macos/Octoflow.app/Contents/MacOS/octoflow" ] \
        || { echo "build-desktop.sh: Octoflow.app has no Contents/MacOS/octoflow" >&2; exit 1; }
    for resource in THIRD-PARTY-LICENSES.html THIRD-PARTY-LICENSES-NPM.html; do
        [ -f "$out/macos/Octoflow.app/Contents/Resources/$resource" ] \
            || { echo "build-desktop.sh: Octoflow.app has no Contents/Resources/$resource" >&2; exit 1; }
    done
    publish dmg "$out/dmg/Octoflow_${version}_"*.dmg
    smoke_dmg "$PWD/dist/octoflow-desktop-$os-$arch.dmg"
fi
