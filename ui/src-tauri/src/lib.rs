//! The desktop shell: a window over the orchestrator's `serve`, and the orchestrator itself, whose engine it links
//! (`octoflow_engine`). Started with arguments, the app is the orchestrator's CLI: see `cli`. Started with none, it
//! opens its window and starts itself, as `serve`, as its sidecar, which it stops when it exits and which ends with it
//! however it ends. The webview talks to the sidecar's server over HTTP; the shell hands it the server's address and
//! token, through the `server` command, and opens links and a run's folder outside the app, through `open_outside`
//! (and tells whether a run's folder is there to open, through `run_folder_exists`). It also checks for a
//! newer release and installs it, through `check_update` and `install_update`.
//!
//! The app is built for Linux and macOS only; no Windows build exists or is meant to (the user's ruling, 2026-12-03).

use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{Manager, RunEvent};
use tauri_plugin_updater::UpdaterExt;

/// The top of the checkout this app was built in, two directories above its crate's.
fn checkout() -> PathBuf {
    canonical(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
}

/// The environment and working directory the shell that started the app had, as far as they can be recovered: what
/// the app's process takes as its own when it is the CLI (`UserShell::enter`), the sidecar included, so that the
/// engine, and every process it starts, sees the user's libraries, Python and project rather than the bundle's. The
/// process that shows the window keeps its environment, which GTK and WebKit need.
///
/// Only an AppImage changes them. Its start-up (linuxdeploy's `AppRun`, its GTK hook and AppImageKit's
/// `AppRun.wrapped`, as measured from v0.25.0's) points path lists and Python and GTK settings into the bundle,
/// sets a few variables of its own, and starts the app in `$APPDIR/usr`. It names the bundle both as `$APPDIR` and
/// as what that resolves to, which `AppRun.wrapped` writes, so the two differ when `TMPDIR` is a link. The same
/// start-up runs when a user starts an AppImage they extracted (`squashfs-root/AppRun`), with no `APPIMAGE` set.
/// The user's directory survives in `OWD`,
/// which the runtime sets when it mounts the AppImage but not when it extracts it (`APPIMAGE_EXTRACT_AND_RUN`, as
/// on a machine without FUSE), and in `PWD`, which `AppRun`, a bash script, checks against its directory at start,
/// before `AppRun.wrapped` changes it. Elsewhere, macOS and the .deb included, the environment and directory are
/// the app's own.
#[derive(Debug, PartialEq)]
struct UserShell {
    /// The whole environment, in the order it came.
    vars: Vec<(OsString, OsString)>,
    /// The working directory to start in; None to keep the app's own.
    dir: Option<PathBuf>,
}

/// Path lists the AppImage's start-up prefixes with entries in the bundle, followed by the user's value, or by an
/// empty entry when the user had none. The GTK hook first sets GSETTINGS_SCHEMA_DIR, GI_TYPELIB_PATH,
/// GIO_MODULE_DIR and GTK_PATH to the bundle's alone, so the user's value of those four is already lost and they
/// end up unset.
const APPIMAGE_PATH_LISTS: &[&str] = &[
    "LD_LIBRARY_PATH",
    "PATH",
    "PYTHONPATH",
    "PERLLIB",
    "QT_PLUGIN_PATH",
    "XDG_DATA_DIRS",
    "GSETTINGS_SCHEMA_DIR",
    "GI_TYPELIB_PATH",
    "GIO_MODULE_DIR",
    "GTK_PATH",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
];

/// Entries outside the bundle that the start-up puts in a path list's prefix, after the bundle's own: the GTK hook's
/// `/usr/share` in XDG_DATA_DIRS. Only the first such entry is the start-up's; another is the user's.
const APPIMAGE_PREFIX_ENTRIES: &[(&str, &str)] = &[("XDG_DATA_DIRS", "/usr/share")];

/// Variables the AppImage's start-up sets to a path in the bundle, overwriting the user's; a value outside the
/// bundle is the user's own.
const APPIMAGE_PATHS: &[&str] =
    &["PYTHONHOME", "GTK_DATA_PREFIX", "GTK_EXE_PREFIX", "GTK_IM_MODULE_FILE", "GDK_PIXBUF_MODULE_FILE"];

/// Variables the AppImage's start-up sets whatever the user had, to values that do not name the bundle, so the
/// user's own value, if any, is already lost: unset whatever they hold. GTK_THEME is the GTK hook's
/// `Adwaita:light` or `Adwaita:dark`, set over any GTK_THEME of the user's (who sets APPIMAGE_GTK_THEME to choose
/// it); PYTHONDONTWRITEBYTECODE is AppImageKit's `1`.
const APPIMAGE_ONLY: &[&str] = &["GTK_THEME", "PYTHONDONTWRITEBYTECODE", "APPDIR", "APPIMAGE", "ARGV0", "OWD"];

/// An AppImage's bundle, the directory its start-up names as `$APPDIR`: the mount the runtime made for it, or the
/// directory it was extracted to.
#[derive(Debug, PartialEq)]
struct Bundle {
    /// `$APPDIR` resolved (`dir`), and as named, which differ when `TMPDIR` is a link; everything under either is in
    /// the bundle.
    roots: [PathBuf; 2],
}

impl Bundle {
    /// The bundle appdir, `$APPDIR`, names; None when it is unset, not absolute, or `/`, which would put every path in
    /// the bundle.
    fn of(appdir: Option<&OsStr>) -> Option<Bundle> {
        let appdir = PathBuf::from(appdir?);
        (appdir.is_absolute() && appdir.parent().is_some())
            .then(|| Bundle { roots: [canonical(appdir.clone()), appdir] })
    }

    /// Whether path is in the bundle, by its name alone: path is not resolved.
    fn contains(&self, path: &Path) -> bool {
        self.roots.iter().any(|root| path.starts_with(root))
    }

    /// The bundle's directory, its links resolved, or as `$APPDIR` names it when they cannot be (it is not there, or
    /// not searchable).
    fn dir(&self) -> &Path {
        &self.roots[0]
    }
}

/// How this process was started, as far as an AppImage goes, read once from its environment (`Launch::of`). The four
/// things an AppImage changes follow from it: the user's shell (`UserShell::of`), the program `serve` starts its runs
/// by (`Launch::run_program`), the runtime whose death stops the CLI (`Launch::runtime`), and the GTK theme the window
/// draws in (`Launch::window_gtk_theme`).
#[derive(Debug, PartialEq)]
enum Launch {
    /// No AppImage's start-up: no `$APPIMAGE`, and no bundle that holds the program and its `AppRun`. As for the .deb,
    /// macOS, a dev build, or an `$APPDIR` a user exported. Its shell is the app's own, its runs start by serve's own
    /// program, and its CLI stops with no parent.
    Plain,
    /// `$APPIMAGE` set, but no bundle: `$APPDIR` unset or not one (`Bundle::of`), a launch no AppImage runtime makes.
    /// As Plain, but its CLI still stops with a parent that is the file `$APPIMAGE` names (`runtime`), as
    /// the app's did before it told launches apart.
    Unbundled {
        /// `$APPIMAGE`, as for `Mounted`.
        appimage: OsString,
    },
    /// The AppImage's runtime mounted it and started the program on the mount: `$APPIMAGE` set, and the program in
    /// the bundle, whose directory is a FUSE mount's root. Its runs start by appimage (`run_program`). The runtime
    /// has execed the program, so it is no parent to stop with, but the CLI still asks, as for `ExtractedAtStart`.
    Mounted {
        /// `$APPIMAGE`: the AppImage file, as the runtime names it; possibly empty or not UTF-8.
        appimage: OsString,
        bundle: Bundle,
    },
    /// The user extracted it and started its `squashfs-root/AppRun`: no `$APPIMAGE`, the program in the bundle, and
    /// the bundle's `AppRun` there. Its runs start by serve's own program, whose files stay readable.
    ExtractedByHand { bundle: Bundle },
    /// The runtime extracted it at start-up (`APPIMAGE_EXTRACT_AND_RUN`, as on a machine without FUSE) and stays the
    /// program's parent, passing on no signal: `$APPIMAGE` set, and the program in the bundle, which is no FUSE
    /// mount's root. Its CLI stops with the runtime (`runtime`); its runs start by serve's own program.
    ExtractedAtStart {
        /// `$APPIMAGE`, as for `Mounted`.
        appimage: OsString,
        bundle: Bundle,
    },
    /// An `$APPIMAGE` and `$APPDIR` that another AppImage passed on to a program outside its bundle, as the .deb's or
    /// one on a FUSE home (sshfs, gocryptfs), or to a program that cannot be told. As ExtractedAtStart, but no
    /// start-up of this program's own ran: its runs must not start by that other program, its shell drops that
    /// bundle's entries as the user's shell would not have had them, and its GTK theme is the environment's.
    Leaked {
        /// `$APPIMAGE`, as for `Mounted`: the other AppImage's.
        appimage: OsString,
        bundle: Bundle,
    },
}

impl Launch {
    /// This process's launch, from its `$APPIMAGE` and `$APPDIR`, its program being exe (None when it cannot be
    /// told), mount_root telling whether a directory is a FUSE mount's root (`fuse_mount_root`).
    fn current(exe: Option<&Path>, mount_root: impl Fn(&Path) -> bool) -> Launch {
        Launch::of(std::env::var_os("APPIMAGE"), std::env::var_os("APPDIR").as_deref(), exe, mount_root)
    }

    /// The launch of a program exe (None when it cannot be told) started with `$APPIMAGE` appimage and `$APPDIR`
    /// appdir (None when unset), mount_root telling whether a directory is a FUSE mount's root (`fuse_mount_root`).
    /// Reads whether the bundle holds an `AppRun`.
    fn of(
        appimage: Option<OsString>,
        appdir: Option<&OsStr>,
        exe: Option<&Path>,
        mount_root: impl Fn(&Path) -> bool,
    ) -> Launch {
        let Some(bundle) = Bundle::of(appdir) else {
            return appimage.map_or(Launch::Plain, |appimage| Launch::Unbundled { appimage });
        };
        let in_bundle = exe.is_some_and(|exe| bundle.contains(exe));
        match appimage {
            Some(appimage) if in_bundle && mount_root(bundle.dir()) => Launch::Mounted { appimage, bundle },
            Some(appimage) if in_bundle => Launch::ExtractedAtStart { appimage, bundle },
            Some(appimage) => Launch::Leaked { appimage, bundle },
            None if in_bundle && appdir_marker(bundle.dir()) => Launch::ExtractedByHand { bundle },
            None => Launch::Plain,
        }
    }

    /// The AppImage's bundle; None for Plain and Unbundled.
    fn bundle(&self) -> Option<&Bundle> {
        match self {
            Launch::Plain | Launch::Unbundled { .. } => None,
            Launch::Mounted { bundle, .. }
            | Launch::ExtractedByHand { bundle }
            | Launch::ExtractedAtStart { bundle, .. }
            | Launch::Leaked { bundle, .. } => Some(bundle),
        }
    }

    /// The program `serve` starts its runs and resumes by: under `Mounted`, the AppImage file. The mount ends with the
    /// process the runtime started, the app's window or a `serve` started from a terminal, and a run still to page in
    /// some of its program would then die by SIGBUS; the AppImage file starts the same program in a mount of the
    /// run's own. None, for serve's own program, otherwise, and for an `$APPIMAGE` that is empty or not UTF-8, which
    /// serve, whose paths are strings, would refuse along with the whole sidecar.
    fn run_program(&self) -> Option<PathBuf> {
        match self {
            Launch::Mounted { appimage, .. } if !appimage.is_empty() && appimage.to_str().is_some() => {
                Some(PathBuf::from(appimage))
            }
            _ => None,
        }
    }

    /// The file `$APPIMAGE` names, under every launch that has one: the CLI stops when its parent is that file and
    /// dies (`stop_with_appimage_runtime`). None under Plain and ExtractedByHand.
    fn runtime(&self) -> Option<&Path> {
        match self {
            Launch::Mounted { appimage, .. }
            | Launch::ExtractedAtStart { appimage, .. }
            | Launch::Leaked { appimage, .. }
            | Launch::Unbundled { appimage } => Some(Path::new(appimage)),
            Launch::Plain | Launch::ExtractedByHand { .. } => None,
        }
    }

    /// The GTK theme the window starts in, in place of hook_theme, the `GTK_THEME` the AppImage's GTK hook set, which
    /// the window's process must then unset (`replace_appimage_gtk_theme`): Adwaita, dark when hook_theme is
    /// `Adwaita:dark`, under a launch whose program is in the bundle whose start-up ran the hook (Mounted,
    /// ExtractedAtStart, ExtractedByHand), when the user chose no theme, chosen being their `APPIMAGE_GTK_THEME` (None
    /// or empty for none). None otherwise, where the environment's theme stands: the user's choice, which the hook
    /// made `GTK_THEME`, or no hook of this program's ran.
    #[cfg(any(test, target_os = "linux"))]
    fn window_gtk_theme(&self, hook_theme: Option<&OsStr>, chosen: Option<&OsStr>) -> Option<GtkTheme> {
        let hook_ran =
            matches!(self, Launch::Mounted { .. } | Launch::ExtractedAtStart { .. } | Launch::ExtractedByHand { .. });
        let chose = chosen.is_some_and(|theme| !theme.is_empty());
        (hook_ran && !chose).then(|| GtkTheme { name: "Adwaita", dark: hook_theme == Some(OsStr::new("Adwaita:dark")) })
    }
}

/// The theme an AppImage's window starts GTK in (`Launch::window_gtk_theme`). GTK 3 ignores the theme the window is
/// given, `gtk-application-prefer-dark-theme`, while `GTK_THEME` is set, so the AppImage's GTK hook's is replaced by
/// this. The bundle's GTK draws no theme but its own Adwaita ("Custom themes are broken", says linuxdeploy-plugin-gtk's
/// hook).
#[cfg(any(test, target_os = "linux"))]
#[derive(Debug, PartialEq)]
struct GtkTheme {
    /// `gtk-theme-name`.
    name: &'static str,
    /// `gtk-application-prefer-dark-theme` at start: the system's scheme as the hook read it, from the settings portal
    /// or else gsettings, which holds until tao reads the portal's when it opens the window, or the window is given a
    /// theme (`draw_theme`); tao asks the portal only, so without one this keeps a dark system dark.
    dark: bool,
}

impl UserShell {
    /// The shell that started this process.
    fn current() -> UserShell {
        UserShell::of(std::env::vars_os(), &Launch::current(std::env::current_exe().ok().as_deref(), fuse_mount_root))
    }

    /// The user's shell, recovered from the app's environment vars, the app started as launch says. Under an
    /// AppImage (any launch but Plain): each path list in APPIMAGE_PATH_LISTS keeps only the user's value
    /// (`users_path_list`) and is unset when that is empty; each of APPIMAGE_PATHS is unset when it is in the bundle;
    /// each of APPIMAGE_ONLY is unset; and the directory is `OWD`, else `PWD`, else the app's own. Otherwise vars and
    /// the app's directory as they are.
    fn of(vars: impl IntoIterator<Item = (OsString, OsString)>, launch: &Launch) -> UserShell {
        let vars: Vec<(OsString, OsString)> = vars.into_iter().collect();
        let Some(bundle) = launch.bundle() else {
            return UserShell { vars, dir: None };
        };
        let in_bundle = |path: &Path| bundle.contains(path);
        let get = |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        let dir = get("OWD").or_else(|| get("PWD")).map(PathBuf::from);
        let vars = vars
            .into_iter()
            .filter_map(|(name, value)| {
                let Some(name_str) = name.to_str() else { return Some((name, value)) };
                if APPIMAGE_ONLY.contains(&name_str) {
                    return None;
                }
                if APPIMAGE_PATHS.contains(&name_str) {
                    return (!in_bundle(Path::new(&value))).then_some((name, value));
                }
                if APPIMAGE_PATH_LISTS.contains(&name_str) {
                    let users = users_path_list(name_str, &value, in_bundle);
                    return (!users.is_empty()).then_some((name, users));
                }
                Some((name, value))
            })
            .collect();
        UserShell { vars, dir }
    }

    /// Make this process's environment and working directory the shell's: each variable the shell lacks removed,
    /// each it holds set where the process's differs, and the directory entered when the shell names one. Call it
    /// before the process starts another thread, which might read the environment meanwhile. Errors, saying which
    /// directory and why: the shell's directory is not one, with nothing changed; or it cannot be entered, with the
    /// environment already the shell's.
    fn enter(&self) -> Result<(), String> {
        if let Some(gone) = self.dir.as_ref().filter(|dir| !dir.is_dir()) {
            return Err(format!("cannot start in {}: it is not a directory", gone.display()));
        }
        let own: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let value_in = |vars: &[(OsString, OsString)], name: &OsStr| {
            vars.iter().find(|(k, _)| k == name).map(|(_, value)| value.clone())
        };
        for (name, _) in own.iter().filter(|(name, _)| value_in(&self.vars, name).is_none()) {
            std::env::remove_var(name);
        }
        for (name, value) in self.vars.iter().filter(|(name, value)| value_in(&own, name).as_ref() != Some(value)) {
            std::env::set_var(name, value);
        }
        match &self.dir {
            Some(dir) => std::env::set_current_dir(dir).map_err(|e| format!("cannot start in {}: {e}", dir.display())),
            None => Ok(()),
        }
    }
}

/// Whether appdir holds the `AppRun` every AppImage's bundle starts with.
fn appdir_marker(appdir: &Path) -> bool {
    appdir.join("AppRun").is_file()
}

/// The user's own value of the path list name, from value as the AppImage's start-up left it: without the prefix
/// the start-up added (its leading entries in_bundle, and the entry APPIMAGE_PREFIX_ENTRIES names for name after
/// them) and without any other entry in_bundle. Empty when nothing of the user's is left: when they had none, which
/// the start-up marks with a lone empty entry after its prefix, or when the start-up overwrote it
/// (APPIMAGE_PATH_LISTS). The user's own empty entries are kept.
fn users_path_list(name: &str, value: &OsStr, in_bundle: impl Fn(&Path) -> bool) -> OsString {
    let mut start_up_entry =
        APPIMAGE_PREFIX_ENTRIES.iter().find(|(list, _)| *list == name).map(|(_, entry)| Path::new(entry));
    let mut entries = std::env::split_paths(value).peekable();
    let mut prefixed = false;
    while let Some(entry) = entries.peek() {
        if in_bundle(entry) {
            prefixed = true;
        } else if prefixed && start_up_entry == Some(entry.as_path()) {
            start_up_entry = None;
        } else {
            break;
        }
        entries.next();
    }
    let kept: Vec<PathBuf> = entries.filter(|entry| !in_bundle(entry)).collect();
    // Rejoining entries split at the separator cannot meet one that holds it.
    std::env::join_paths(kept).expect("entries without a separator")
}

/// The orchestrator's CLI, ready to take over the app's process.
pub struct Cli {
    /// The whole command line, the app's own name first.
    argv: Vec<OsString>,
}

/// What argv, the app's command line with its own name first, asks for: with any argument, the CLI, given exactly
/// that command line; with none, or on macOS only the one a Finder launch may pass (`is_finder_launch`), None, for
/// the window.
pub fn cli(argv: impl IntoIterator<Item = OsString>) -> Option<Cli> {
    let argv: Vec<OsString> = argv.into_iter().collect();
    let args = argv.get(1..).unwrap_or_default();
    if args.is_empty() || cfg!(target_os = "macos") && is_finder_launch(args) {
        return None;
    }
    Some(Cli { argv })
}

/// Whether args are only the process serial number, `-psn_<n>`, that macOS may pass an app opened from the Finder,
/// as on the first, quarantined launch.
fn is_finder_launch(args: &[OsString]) -> bool {
    matches!(args, [only] if only.to_str().is_some_and(|arg| arg.starts_with("-psn_")))
}

impl Cli {
    /// Run the engine's CLI (`octoflow_engine::cli::main`) as this process, after `Cli::enter`, and end the process
    /// as the orchestrator's own program ends: with the CLI's exit status, or by the SIGTERM or SIGHUP that
    /// interrupted it. Returns never: when the user's directory is gone, prints why on standard error and exits 1. Call
    /// it on the main thread before anything else starts a thread or opens a window: it changes the process's
    /// environment and starts its signal handling.
    pub fn run(self) -> ! {
        match self.enter(fuse_mount_root) {
            Ok(argv) => octoflow_engine::interrupt::exit(octoflow_engine::cli::main(argv)),
            Err(why) => {
                eprintln!("octoflow: {why}");
                std::process::exit(1)
            }
        }
    }

    /// Make this process the CLI's: in the user's shell's environment and directory (`UserShell`), and returns the
    /// command line to run the engine's CLI with. Under an AppImage run without FUSE the process the caller started is
    /// the AppImage's runtime, which stays this one's parent and passes on no signal sent to it: the CLI gets SIGTERM
    /// when the runtime dies, whatever signal stopped it (`stop_with_appimage_runtime`). A `serve`, the app's sidecar
    /// or one the user started, starts its runs by `Launch::run_program`'s choice (`with_run_program`), mount_root
    /// telling whether a directory is a FUSE mount's root (`fuse_mount_root`). Prints on standard error what it cannot
    /// do and runs on without. Errors, saying why, when the user's directory cannot be entered (`UserShell::enter`).
    /// Call it before the process starts another thread.
    fn enter(self, mount_root: impl Fn(&Path) -> bool) -> Result<Vec<OsString>, String> {
        let exe = std::env::current_exe();
        // An app that cannot tell its own program leaves serve to start its runs by its own: say so, as those runs may
        // die with the AppImage's mount.
        if let Err(e) = &exe {
            eprintln!("octoflow: cannot tell the app's own program, so runs start by serve's: {e}");
        }
        // Read before the user's shell is entered, which has neither $APPIMAGE nor $APPDIR.
        let launch = Launch::current(exe.ok().as_deref(), mount_root);
        let runtime = launch.runtime();
        // A CLI that outlives the runtime is still better than none: say so and run it.
        #[cfg(target_os = "linux")]
        if let Err(e) = stop_with_appimage_runtime(runtime) {
            eprintln!("octoflow: the CLI will not stop when the AppImage that started it does: {e}");
        }
        // Only Linux has the death signal, and AppImages.
        #[cfg(not(target_os = "linux"))]
        let _ = runtime;
        let argv = with_run_program(self.argv, launch.run_program());
        UserShell::of(std::env::vars_os(), &launch).enter()?;
        Ok(argv)
    }
}

/// argv, the CLI's command line with the app's own name first, given `--run-program runs_by` right after `serve`
/// when the command is serve and runs_by is Some; otherwise argv as it is. A `--run-program` of the user's, in any
/// form clap takes, comes after it and wins, as the last of a flag given twice does (`args_override_self` in the
/// engine's `cli/args.rs`).
fn with_run_program(argv: Vec<OsString>, runs_by: Option<PathBuf>) -> Vec<OsString> {
    let Some(runs_by) = runs_by.filter(|_| argv.get(1).is_some_and(|command| command == "serve")) else {
        return argv;
    };
    let mut argv = argv;
    argv.splice(2..2, ["--run-program".into(), runs_by.into_os_string()]);
    argv
}

/// When this process's parent is the AppImage's runtime that started it, appimage being that runtime's file
/// (`Launch::runtime`; None for a launch with none), ask the kernel to send this process SIGTERM when that parent
/// dies; when the parent died before the request, end this process now by SIGTERM, as the request would have.
/// Elsewhere, nothing. The runtime stays the parent under `APPIMAGE_EXTRACT_AND_RUN` (a machine without FUSE): it
/// forks, runs the app in the child, waits, and passes on no signal sent to it. A mounted AppImage's runtime execs
/// the app instead, so the app's parent is the caller's own, whose death must not stop the CLI. Errors when the
/// kernel refuses the request or the signal.
#[cfg(target_os = "linux")]
fn stop_with_appimage_runtime(appimage: Option<&Path>) -> nix::Result<()> {
    use nix::sys::signal::{raise, Signal};
    use nix::unistd::getppid;
    let parent = getppid();
    // A parent whose executable cannot be read is taken for no runtime: the CLI then runs as it always has.
    let parent_exe = std::fs::read_link(format!("/proc/{parent}/exe")).ok();
    if !is_appimage(appimage, parent_exe.as_deref()) {
        return Ok(());
    }
    nix::sys::prctl::set_pdeathsig(Signal::SIGTERM)?;
    // prctl(2): a parent that died before the request sends nothing, and this process has another parent since.
    if getppid() != parent {
        raise(Signal::SIGTERM)?;
    }
    Ok(())
}

/// Whether exe, a process's executable as `/proc/<pid>/exe` names it, is the file appimage, `$APPIMAGE`, names: the
/// AppImage, which is its own runtime. False when either is unknown.
#[cfg(any(test, target_os = "linux"))]
fn is_appimage(appimage: Option<&Path>, exe: Option<&Path>) -> bool {
    match (appimage, exe) {
        (Some(appimage), Some(exe)) => canonical(appimage.to_path_buf()) == canonical(exe.to_path_buf()),
        _ => false,
    }
}

/// path made absolute with its links resolved, or path itself when it does not exist.
fn canonical(path: PathBuf) -> PathBuf {
    path.canonicalize().unwrap_or(path)
}

/// The line `serve` prints first: where its server listens, and the token every request needs.
#[derive(Deserialize)]
struct Served {
    url: String,
    token: String,
}

/// What the webview is given by the `server` command: how to reach the sidecar, the project to open first, and the
/// release version.
#[derive(Clone, Serialize)]
struct Connection {
    url: String,
    token: String,
    /// The project the app opens first: the checkout a development build was built in (`Sidecar::of_app`); None for
    /// any other build, which belongs to no checkout.
    project: Option<String>,
    /// The release version, the linked engine's (`octoflow_engine::VERSION`), as the About dialog shows it.
    version: &'static str,
}

/// How long the sidecar is given to start and print its first line (`spawn`). Starting reads no more than the app's
/// configuration and binds a port, but the user's directory it enters may be on a slow network mount.
const SIDECAR_START: Duration = Duration::from_secs(15);

/// How long `Sidecar::stop` gives the sidecar to stop after SIGTERM before it kills it: SIGTERM has serve stop the
/// commands it runs, an ACP adapter's install among them, and wait for them to be gone, which a kill would not. Above
/// serve's own wait for them (STOP_COMMANDS_WAIT), so that the app never kills serve while it waits.
const SIDECAR_STOP: Duration = Duration::from_secs(2);
const _: () = assert!(
    octoflow_engine::serve::STOP_COMMANDS_WAIT.as_millis() < SIDECAR_STOP.as_millis(),
    "serve's wait for its commands must end before the app kills serve"
);

/// The sidecar: its process while it runs, and how to reach it, or why it could not be started.
struct Sidecar {
    /// None once it has been stopped, or when it never started. Its standard input is a pipe nothing writes to, held
    /// here so that the sidecar stops when the app's process ends without stopping it (`spawn`).
    child: Mutex<Option<Child>>,
    connection: Result<Connection, String>,
}

impl Sidecar {
    /// The app itself as its sidecar: `Sidecar::start` with this process's executable, which is the CLI when given
    /// arguments (`cli`), and so chooses the program its runs start by (`Cli::enter`), with the checkout the app was
    /// built in as the project of a development build (`tauri dev`), none otherwise. When the executable cannot be
    /// told, that is the connection's reason.
    fn of_app(origin: &str) -> Sidecar {
        let project = tauri::is_dev().then(|| checkout().display().to_string());
        match std::env::current_exe() {
            Ok(app) => Sidecar::start(&app, origin, project),
            Err(e) => {
                let reason = format!("cannot tell the app's own program: {e}");
                Sidecar { child: Mutex::new(None), connection: Err(reason) }
            }
        }
    }

    /// Start program's `serve`, answering requests from origin, and read the server's first line within
    /// SIDECAR_START (`spawn`); project is the one the window opens first. The sidecar inherits the app's environment
    /// and directory, and takes the user's shell itself, as the CLI does (`Cli::enter`). A sidecar that cannot be
    /// started, or prints no such line in time, keeps the reason as its connection.
    fn start(program: &Path, origin: &str, project: Option<String>) -> Sidecar {
        match spawn(program, origin, SIDECAR_START, std::io::stderr()) {
            Ok((child, served)) => {
                let version = octoflow_engine::VERSION;
                let connection = Connection { url: served.url, token: served.token, project, version };
                Sidecar { child: Mutex::new(Some(child)), connection: Ok(connection) }
            }
            Err(reason) => Sidecar { child: Mutex::new(None), connection: Err(reason) },
        }
    }

    /// Stop the sidecar and wait for it: SIGTERM, which serve stops by (SIDECAR_STOP says what that buys), then
    /// SIGKILL when it is still running SIDECAR_STOP later; nothing when it is not running. Says on the app's standard
    /// error when it had to kill it.
    fn stop(&self) {
        let mut child = self.child.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(mut child) = child.take() else { return };
        let pid = child.id();
        // A sidecar already gone cannot be signalled, nor need it be; any other failure is settled by the kill below.
        let _ = nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), nix::sys::signal::Signal::SIGTERM);
        let asked = Instant::now();
        let why = loop {
            match child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if asked.elapsed() < SIDECAR_STOP => std::thread::sleep(Duration::from_millis(20)),
                Ok(None) => break format!("it still runs {SIDECAR_STOP:?} after SIGTERM"),
                Err(e) => break format!("cannot tell whether it stopped: {e}"),
            }
        };
        eprintln!("octoflow: serve {pid} is killed: {why}");
        // It may have exited since, which is what killing it is for.
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The started sidecar, program's `serve` answering origin, and its first line, read within answer_within; Err with
/// why, the sidecar killed: it cannot be started; it prints no line within answer_within, which says so, the sidecar
/// left to be reaped in the background as it may not die at once (a process waiting on a hung network mount); or that
/// line is not `serve`'s, with what the sidecar wrote to its standard error (`SidecarStderr::said`), as `serve` and the
/// CLI say why they refuse (`Cli::run`), else what it printed instead. The standard error of a sidecar that started,
/// or did not answer in time, goes on to stderr_to, the app's, what it wrote before then included (`SidecarStderr`);
/// spawn never waits for stderr_to to take it. A started sidecar's standard input is a pipe nothing writes to, which
/// ends when its Child is dropped or the app's process ends, however it ends: serve, given --until-stdin-closes, then
/// stops (`stop_when_stdin_closes` in the engine's serve.rs).
fn spawn(
    program: &Path,
    origin: &str,
    answer_within: Duration,
    stderr_to: impl std::io::Write + Send + 'static,
) -> Result<(Child, Served), String> {
    let mut child = Command::new(program)
        .args(["serve", "--until-stdin-closes", "--origin", origin])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {}: {e}", program.display()))?;
    let stderr = child.stderr.take().map(|stderr| SidecarStderr::read(stderr, stderr_to));
    let read = match child.stdout.take() {
        Some(stdout) => {
            // On a thread of its own, which a sidecar that never prints leaves blocked until the sidecar dies.
            let (sender, line) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut line = String::new();
                let read = BufReader::new(stdout).read_line(&mut line).map(|_| line);
                // The receiver gone, after answer_within, the line is wanted no more.
                let _ = sender.send(read.map_err(|e| e.to_string()));
            });
            match line.recv_timeout(answer_within) {
                Ok(read) => read,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    // It may have exited since, which is what killing it is for; what the reaper fails to wait for is
                    // lost to no one.
                    let _ = child.kill();
                    std::thread::spawn(move || child.wait());
                    // What it said before it hung goes to the app's log; the reason names the hang.
                    if let Some(stderr) = stderr {
                        stderr.pass_on();
                    }
                    return Err(format!("{} serve did not answer within {answer_within:?}", program.display()));
                }
                // Only a reader that panicked sends nothing.
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err("its first line was lost".to_string()),
            }
        }
        None => Err("its standard output is not a pipe".to_string()),
    };
    let served = read.and_then(|line| {
        serde_json::from_str::<Served>(&line)
            .map_err(|e| format!("{} serve printed {:?}, not its address: {e}", program.display(), line.trim()))
    });
    match served {
        Ok(served) => {
            if let Some(stderr) = stderr {
                stderr.pass_on();
            }
            Ok((child, served))
        }
        Err(printed) => {
            let _ = child.kill();
            let _ = child.wait();
            let said = stderr.map(SidecarStderr::said).unwrap_or_default();
            Err(if said.is_empty() { printed } else { said })
        }
    }
}

/// How much of what a sidecar writes to its standard error before its first line `SidecarStderr` keeps for the reason
/// it did not start, in bytes: the last ones, as much as a Linux pipe held when nothing read it until then.
const KEPT_STDERR: usize = 64 * 1024;

/// A sidecar's standard error, read from its start on a thread of its own, so that a sidecar writing more than its pipe
/// holds before its first line is never blocked by it. Until it is passed on, the last KEPT_STDERR bytes read are kept
/// for the reason the sidecar did not start, and what overflows them goes on at once; once passed on, all of it goes
/// on as it is read. What reaches the destination is in the order the sidecar wrote it, written on a thread of its own
/// too, so that neither the sidecar nor whoever passes it on waits for a destination that takes nothing (a pipe nobody
/// reads, a terminal paused with Ctrl-S): what it has not taken yet waits in memory.
struct SidecarStderr {
    /// What is kept for the reason, at most KEPT_STDERR bytes, oldest first; None once passed on. The reader and
    /// whoever passes it on send to `to` only while holding it, so what they send goes in the order it was read.
    kept: std::sync::Arc<Mutex<Option<std::collections::VecDeque<u8>>>>,
    /// The bytes for the destination, written in the order sent.
    to: std::sync::mpsc::Sender<Vec<u8>>,
    reader: std::thread::JoinHandle<()>,
}

impl SidecarStderr {
    /// Start reading the sidecar's standard error, from, keeping what it reads or passing it on to to (SidecarStderr),
    /// until from ends or fails to read, which leaves the rest unread. Bytes to fails to take are dropped: they are
    /// lost to no one but the log.
    fn read(
        mut from: impl std::io::Read + Send + 'static,
        mut to: impl std::io::Write + Send + 'static,
    ) -> SidecarStderr {
        let (sender, written) = std::sync::mpsc::channel::<Vec<u8>>();
        // Ends once the reader and the SidecarStderr have both let go of their senders.
        std::thread::spawn(move || {
            for bytes in written {
                let _ = to.write_all(&bytes);
            }
        });
        let kept = std::sync::Arc::new(Mutex::new(Some(std::collections::VecDeque::new())));
        let (reading, sending) = (std::sync::Arc::clone(&kept), sender.clone());
        let reader = std::thread::spawn(move || {
            let mut buf = [0; 8192];
            loop {
                let n = match from.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                };
                let mut kept = reading.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                // A send fails only when the writer panicked, which leaves nothing to write to.
                let _ = match kept.as_mut() {
                    Some(kept) => {
                        kept.extend(&buf[..n]);
                        let over = kept.len().saturating_sub(KEPT_STDERR);
                        if over == 0 {
                            continue;
                        }
                        sending.send(kept.drain(..over).collect())
                    }
                    None => sending.send(buf[..n].to_vec()),
                };
            }
        });
        SidecarStderr { kept, to: sender, reader }
    }

    /// What was kept goes on to the destination, and all the rest as it is read, until the sidecar's standard error
    /// ends. Returns at once, whether or not the destination has taken it.
    fn pass_on(self) {
        let mut kept = self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(kept) = kept.take().filter(|kept| !kept.is_empty()) {
            let _ = self.to.send(kept.into());
        }
    }

    /// What was kept, as text with surrounding whitespace trimmed, once the sidecar's standard error has ended; empty
    /// when it wrote nothing to it. Call it after the sidecar is gone: it waits for every process holding its standard
    /// error to have closed it, which a sidecar that started no process of its own holds alone.
    fn said(self) -> String {
        // A reader that panicked leaves what it had kept.
        let _ = self.reader.join();
        let kept =
            Vec::from(self.kept.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take().unwrap_or_default());
        // What was kept may start inside a character whose first bytes went on: up to three UTF-8 continuation bytes.
        let cut = kept.iter().take(3).take_while(|b| **b & 0xC0 == 0x80).count();
        String::from_utf8_lossy(&kept[cut..]).trim().to_string()
    }
}

/// Whether dir is the root of a FUSE mount, as a mounted AppImage's `$APPDIR` is (`/tmp/.mount_<name><random>`):
/// on FUSE, and on another device than its parent. A directory below a mount's root, as an extracted AppImage on an
/// sshfs home is, is not one. False when that cannot be told, as for a directory that is not there, and off Linux,
/// where there are no AppImages.
fn fuse_mount_root(dir: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use nix::sys::statfs::{statfs, FUSE_SUPER_MAGIC};
        use std::os::unix::fs::MetadataExt;
        let device = |path: &Path| std::fs::metadata(path).map(|meta| meta.dev()).ok();
        let on_fuse = statfs(dir).is_ok_and(|fs| fs.filesystem_type() == FUSE_SUPER_MAGIC);
        on_fuse && dir.parent().and_then(device).zip(device(dir)).is_some_and(|(parent, own)| parent != own)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        false
    }
}

/// The origin of the webview's pages, as config, the app's, gives it, which the sidecar must answer: Vite's dev server
/// under `tauri dev`, else the custom protocol the bundled frontend is served by.
fn webview_origin(config: &tauri::Config) -> String {
    if tauri::is_dev() {
        if let Some(url) = &config.build.dev_url {
            return url.origin().ascii_serialization();
        }
    }
    "tauri://localhost".to_string()
}

/// Whether url is one of the app's own pages, at origin (webview_origin's): scheme, host and port compared by hand,
/// since `tauri://localhost`, of a scheme `url` does not know, has an opaque origin.
fn in_app(url: &tauri::Url, origin: &str) -> bool {
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    format!("{}://{}{port}", url.scheme(), url.host_str().unwrap_or_default()) == origin
}

/// The sidecar's Connection, or why it could not be started.
#[tauri::command]
fn server(sidecar: tauri::State<'_, Sidecar>) -> Result<Connection, String> {
    sidecar.connection.clone()
}

/// What the window can have opened outside the app, as it asks `open_outside` for it: `{"page": "<url>"}`, a web page
/// in the system's browser; `{"license": "crate-licenses"}` (or `npm-licenses`), a third-party license file a
/// packaged app bundles among its resources (packaging/build-desktop.sh), in its HTML viewer; or
/// `{"run-folder": {"project": "<checkout>", "run": "<run id>"}}`, a run's folder in the system's file manager
/// (RunFolder). A page must be an `https` URL, and a file or folder is named, never given by its path, so that
/// nothing the window sends opens a program, a local file or another scheme's handler.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Outside {
    Page(String),
    License(LicenseFile),
    RunFolder(RunFolder),
}

/// A run's folder, where its agents work: its worktree, or else the project's checkout (`RunState::work_dir`), named
/// by the run. project, the checkout the window shows the run in, is only where the run's saved state is looked up
/// (`run_dir`); the folder is ever only what that state saves, so no path the window sends is opened.
#[derive(Clone, Debug, Deserialize, PartialEq)]
struct RunFolder {
    project: String,
    /// The run's full id, its directory's name under the project's runs.
    run: String,
}

impl RunFolder {
    /// The run's folder, as its state.json in project saves it. Errors, saying so: a run that is not one path segment
    /// (empty, `.`, `..`, or holding `/` or `\`); no such run in project; a state.json that cannot be read, or that
    /// the engine does not read (`SavedRun::state`, which also refuses one naming another run); a saved folder that is
    /// not an absolute path; and a folder that is not a directory now, as a closed run's removed worktree is not.
    fn path(&self) -> Result<PathBuf, String> {
        let RunFolder { project, run } = self;
        if run.is_empty() || run == "." || run == ".." || run.contains(['/', '\\']) {
            return Err(format!("{run:?} is not a run's id"));
        }
        let dir = octoflow_engine::state::run_dir(project, run);
        let text = match std::fs::read(Path::new(&dir).join(octoflow_engine::constants::STATE_FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(format!("no run {run} in {project}")),
            Err(e) => return Err(format!("cannot read run {run}'s state: {e}")),
        };
        let saved = octoflow_engine::state::SavedRun::read(0, &dir, &text);
        let state = saved.state().map_err(|e| e.0)?;
        let folder = Path::new(state.work_dir());
        // A relative folder would be taken from the app's own directory, and one starting with `-` as the opener's flag.
        // The engine's read refuses such a worktree, but not such a checkout (`RunState::cwd`).
        if !folder.is_absolute() {
            return Err(format!("run {run} saves its folder as {}, not an absolute path", folder.display()));
        }
        if !folder.is_dir() {
            return Err(format!("run {run}'s folder {} is gone", folder.display()));
        }
        Ok(folder.to_path_buf())
    }
}

/// Whether folder's run has a folder to open, as `open_outside` would find it (RunFolder::path), so the window shows
/// its Open folder only then. Reads the run's state.json off the main thread.
#[tauri::command(async)]
fn run_folder_exists(folder: RunFolder) -> bool {
    folder.path().is_ok()
}

/// A third-party license file a packaged app bundles, by the name the window gives it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum LicenseFile {
    CrateLicenses,
    NpmLicenses,
}

impl Outside {
    /// The opener's arguments for it, the target last: a page's URL as `tauri::Url` writes it, a license file's path
    /// in the app's resource directory, which resources gives, called for a license file only, or a run's folder as
    /// folder_arguments shows it. Errors, saying so: a page that is not an `https` URL with a host; resources' error; a
    /// license file the directory does not hold, as in any build but a packaged one; RunFolder::path's.
    fn arguments(&self, resources: impl FnOnce() -> Result<PathBuf, String>) -> Result<Vec<OsString>, String> {
        let file = match self {
            Outside::Page(page) => {
                return match tauri::Url::parse(page) {
                    Ok(url) if url.scheme() == "https" && url.host().is_some() => Ok(vec![url.as_str().into()]),
                    _ => Err(format!("only an https page opens outside the app, not {page}")),
                }
            }
            Outside::RunFolder(folder) => return Ok(folder_arguments(folder.path()?, cfg!(target_os = "macos"))),
            Outside::License(LicenseFile::CrateLicenses) => "THIRD-PARTY-LICENSES.html",
            Outside::License(LicenseFile::NpmLicenses) => "THIRD-PARTY-LICENSES-NPM.html",
        };
        let path = resources()?.join(file);
        if !path.is_file() {
            return Err(format!("{file} is not bundled with this build"));
        }
        Ok(vec![path.into_os_string()])
    }
}

/// The opener's arguments that show folder in the file manager and never run it, for macOS's `open` when macos, else
/// for `xdg-open`: on macOS `-R`, which reveals the folder in the Finder, since `open` runs a directory that is a
/// bundle (an `X.app`, an Installer `.pkg`) rather than showing it, and a run's saved state may name one; elsewhere
/// the folder alone, which `xdg-open` hands to the `inode/directory` handler, the file manager.
fn folder_arguments(folder: PathBuf, macos: bool) -> Vec<OsString> {
    let reveal = macos.then(|| OsString::from("-R"));
    reveal.into_iter().chain([folder.into_os_string()]).collect()
}

/// Open target outside the app, with the system's default handler, as the user's own shell would: in the user's
/// environment (`UserShell`), not the window's, whose AppImage variables would start the browser against the bundle's
/// libraries. Errors, as a line for the window to show: Outside::arguments', among them that a license file's
/// directory, the app's resources, cannot be told; or run_opener's.
#[tauri::command(async)]
fn open_outside<R: tauri::Runtime>(app: tauri::AppHandle<R>, target: Outside) -> Result<(), String> {
    let resources = || app.path().resource_dir().map_err(|e| format!("cannot tell where the app's resources are: {e}"));
    run_opener(Path::new(OPENER), &target.arguments(resources)?, &UserShell::current())
}

/// Draw window in theme, `light` or `dark`, or in the system's for null: its title bar, which the page's styles cannot
/// reach, and on macOS also what the web view takes as the system's (`prefers-color-scheme`), as the theme is the app's
/// appearance there. On Linux null draws the window in the theme the desktop's settings portal names at the call
/// (theme_to_draw), as tao would take null there as light. GTK's setting is process-wide, and WebKitGTK likely takes
/// the web view's `prefers-color-scheme` from it, which no desktop has confirmed yet. When the portal cannot be read,
/// null leaves the window as it is and says why on standard error. Runs off the main thread, so a slow portal does not
/// stall the window. Errors, as a line for the window to show: the window refused the theme.
#[tauri::command(async)]
fn draw_theme<R: tauri::Runtime>(window: tauri::WebviewWindow<R>, theme: Option<tauri::Theme>) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    let theme = match theme_to_draw(theme, portal_color_scheme) {
        Ok(theme) => Some(theme),
        Err(e) => {
            eprintln!("octoflow: the window keeps its theme, as the system's cannot be read: {e}");
            return Ok(());
        }
    };
    window.set_theme(theme).map_err(|e| format!("cannot draw the window in the theme: {e}"))
}

/// The theme to give a Linux window for picked: picked itself, or for the system's (None) the one the desktop asks apps
/// for, from color_scheme, which reads the settings portal's `org.freedesktop.appearance` `color-scheme` and is called
/// for None only: dark for 1 (prefer dark), else light (0, no preference, or 2, prefer light), as tao reads it when it
/// opens the window (tao 0.37.2, platform_impl/linux/portal.rs). Errors: color_scheme's.
#[cfg(any(test, target_os = "linux"))]
fn theme_to_draw(
    picked: Option<tauri::Theme>,
    color_scheme: impl FnOnce() -> Result<u32, String>,
) -> Result<tauri::Theme, String> {
    match picked {
        Some(theme) => Ok(theme),
        None => Ok(if color_scheme()? == 1 { tauri::Theme::Dark } else { tauri::Theme::Light }),
    }
}

/// How long portal_color_scheme waits for the portal, in milliseconds.
#[cfg(target_os = "linux")]
const PORTAL_TIMEOUT_MS: i32 = 2000;

/// The settings portal's `org.freedesktop.appearance` `color-scheme` on the session bus
/// (https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Settings.html), waiting at most
/// PORTAL_TIMEOUT_MS. Errors, saying so: no session bus, no portal or no answer in time, or color_scheme_of's.
#[cfg(target_os = "linux")]
fn portal_color_scheme() -> Result<u32, String> {
    use gtk::gio;
    use gtk::glib::{ToVariant, VariantTy};
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE)
        .map_err(|e| format!("cannot reach the session bus: {e}"))?;
    let reply = bus
        .call_sync(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.Settings",
            "Read",
            Some(&("org.freedesktop.appearance", "color-scheme").to_variant()),
            Some(VariantTy::new("(v)").expect("(v) is a variant type")),
            gio::DBusCallFlags::NONE,
            PORTAL_TIMEOUT_MS,
            gio::Cancellable::NONE,
        )
        .map_err(|e| format!("the settings portal did not give its color-scheme: {e}"))?;
    color_scheme_of(&reply)
}

/// The number in reply, the `(v)` the settings portal's `Read` answers with. Errors, saying so: a value that is not
/// a `u32`.
#[cfg(target_os = "linux")]
fn color_scheme_of(reply: &gtk::glib::Variant) -> Result<u32, String> {
    // Read puts the value in a variant inside the `v`, for compatibility with its first portals, where ReadOne puts
    // it in the `v` alone; taking off every variant reads either.
    let mut value = reply.child_value(0);
    while let Some(inner) = value.as_variant() {
        value = inner;
    }
    value.get::<u32>().ok_or_else(|| format!("the settings portal's color-scheme is {value}, not a number"))
}

/// The program that opens a URL or a file with the system's default handler.
const OPENER: &str = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };

/// How long run_opener waits for the opener to fail. `xdg-open` and `open` exit once they have handed the target
/// over, but `xdg-open` on a desktop it does not know runs `$BROWSER` itself and waits for it.
const OPENER_CHECK: Duration = Duration::from_secs(2);

/// Run opener on arguments, its target last, in shell's environment and directory (the app's own when shell names
/// none, or one that is no longer a directory), its standard input closed and its output the app's, and return once
/// it has exited successfully or OPENER_CHECK has passed; one still running then is waited for in the background, so
/// it leaves no zombie. Errors, naming the target: opener cannot be started, or exits failing within OPENER_CHECK.
fn run_opener(opener: &Path, arguments: &[OsString], shell: &UserShell) -> Result<(), String> {
    let shown = arguments.last().map(|target| target.to_string_lossy()).unwrap_or_default();
    let mut command = Command::new(opener);
    command.args(arguments).env_clear().envs(shell.vars.iter().map(|(name, value)| (name, value))).stdin(Stdio::null());
    // Under an AppImage the app's own directory is in the bundle's mount, which goes when the app quits, while a
    // browser the opener starts lives on.
    if let Some(dir) = shell.dir.as_ref().filter(|dir| dir.is_dir()) {
        command.current_dir(dir);
    }
    let mut child = command.spawn().map_err(|e| format!("cannot run {} to open {shown}: {e}", opener.display()))?;
    let started = Instant::now();
    while started.elapsed() < OPENER_CHECK {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(status)) => {
                return Err(format!("{} could not open {shown}: it exited with {status}", opener.display()))
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(format!("cannot tell whether {} opened {shown}: {e}", opener.display())),
        }
    }
    // What the reaper fails to wait for is lost to no one: the opener runs on.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// A release newer than this build, as `check_update` offers it to the window: its version, `x.y.z`, and its release
/// notes in Markdown, null when latest.json gives none.
#[derive(Clone, Debug, PartialEq, Serialize)]
struct Offer {
    version: String,
    notes: Option<String>,
}

/// What this install of the app is, as far as updating it goes, told once at start (`run`) and managed by the app,
/// where `install_update` and `updates_itself` read it. Tauri's updater replaces only an AppImage or a macOS app
/// (https://v2.tauri.app/plugin/updater/); anything else belongs to a package manager, or to whoever built it. Not kept
/// with an offer, which the window saves across runs: the AppImage, the `.deb` and an extracted copy of one app share the
/// window's storage.
#[derive(Clone, Copy, Debug, PartialEq)]
enum InstallKind {
    /// Started by its own AppImage's runtime, mounted or extracted at start-up, so `$APPIMAGE` names the file this
    /// program came from, which the updater replaces; never an empty `$APPIMAGE`, which names no file.
    AppImage,
    /// Run from a macOS app bundle: the program is `<name>.app/Contents/MacOS/<program>`.
    MacApp,
    /// Anything else: a `.deb`, a build from source, an AppImage extracted by hand, or a program that inherited another
    /// AppImage's `$APPIMAGE`, which the updater would overwrite.
    Other,
}

impl InstallKind {
    /// This process's install kind, its program being exe (None when it cannot be told), mount_root telling whether a
    /// directory is a FUSE mount's root (`fuse_mount_root`).
    fn current(exe: Option<&Path>, mount_root: impl Fn(&Path) -> bool) -> InstallKind {
        InstallKind::of(&Launch::current(exe, mount_root), exe)
    }

    /// The install kind of a program exe (None when it cannot be told) started as launch.
    fn of(launch: &Launch, exe: Option<&Path>) -> InstallKind {
        if let Launch::Mounted { appimage, .. } | Launch::ExtractedAtStart { appimage, .. } = launch {
            if !appimage.is_empty() {
                return InstallKind::AppImage;
            }
        }
        let in_mac_app = exe.and_then(Path::parent).is_some_and(|macos| {
            let contents = macos.parent();
            let app = contents.and_then(Path::parent);
            macos.file_name() == Some(OsStr::new("MacOS"))
                && contents.and_then(Path::file_name) == Some(OsStr::new("Contents"))
                && app.and_then(Path::extension) == Some(OsStr::new("app"))
        });
        if in_mac_app {
            InstallKind::MacApp
        } else {
            InstallKind::Other
        }
    }

    /// Whether Tauri's updater can install a release in place of this install: an AppImage's or a macOS app's.
    fn updates_itself(&self) -> bool {
        *self != InstallKind::Other
    }
}

/// How long the updater waits for a connection, and then for any byte of an answer, before its request fails: long
/// enough for a slow network, short enough that a stalled download fails rather than holding the window, which the
/// close guard keeps inert and unclosable while the update installs (CloseGuard's leave), for good. A slow download
/// that keeps sending is not cut off.
const UPDATE_STALL: Duration = Duration::from_secs(30);

/// The updater of this build, on tauri.conf.json's `plugins.updater` (latest.json's address and the public key a
/// download's signature must match), taking a release as newer when its version is above the engine's
/// (`octoflow_engine::VERSION`): the release version this build carries, `0.0.0` in a dev build, which
/// ci/stamp-version.sh replaces in a release's. Not the app's own version, which the updater would compare by
/// default: tauri.conf.json takes that from ui/package.json, and only packaging/build-desktop.sh sets it to the
/// release's. Its requests fail once they wait stall for a connection or a byte: UPDATE_STALL for the app's commands.
/// Errors, as a line: the updater cannot be set up, as on a platform it does not support.
fn updater<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    stall: Duration,
) -> Result<tauri_plugin_updater::Updater, String> {
    let current = semver::Version::parse(octoflow_engine::VERSION)
        .map_err(|e| format!("this build's version {} is not x.y.z: {e}", octoflow_engine::VERSION))?;
    app.updater_builder()
        .version_comparator(move |_, release| release.version > current)
        .configure_client(move |client| client.connect_timeout(stall).read_timeout(stall))
        .build()
        .map_err(|e| format!("cannot set up the updater: {e}"))
}

/// The release latest.json announces, when it is newer than this build (`updater`), else null. A dev build checks as
/// any other; the window does not ask one to (UpdateBanner). Errors, as a line: the updater cannot be set up,
/// latest.json cannot be fetched or read, or it announces a newer release with no download for this platform.
#[tauri::command]
async fn check_update<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Result<Option<Offer>, String> {
    let update = updater(&app, UPDATE_STALL)?.check().await.map_err(|e| format!("cannot check for an update: {e}"))?;
    Ok(update.map(|update| Offer { version: update.version, notes: update.body }))
}

/// Whether `install_update` can install a release in place of this install (`InstallKind::updates_itself`, of the
/// kind the app manages); where it cannot, the window links the release's page instead.
#[tauri::command]
fn updates_itself(kind: tauri::State<'_, InstallKind>) -> bool {
    kind.updates_itself()
}

/// Install the release latest.json announces now, when it is newer than this build, and restart the app on it:
/// download it, check its signature against tauri.conf.json's public key, put it in place of the running AppImage or
/// macOS app, and ask for the restart, which comes after the command has answered (null), through the app's exit,
/// which stops the sidecar (`stop_sidecar_at_exit`). The release is checked again, so it may be newer than the one
/// `check_update` offered. Call it only once the window may close (CloseGuard): runs go on through the restart, as they
/// do when the window closes, but what the window holds unsaved is lost. Errors, as a line, the app left on the version
/// it runs: this install does not update itself (the kind the app manages, `InstallKind`), checked before anything is
/// fetched; no newer release is announced now; or the updater cannot be set up, or the check, the download, the
/// signature or the install fails.
#[tauri::command]
async fn install_update<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    kind: tauri::State<'_, InstallKind>,
) -> Result<(), String> {
    // Off an AppImage the updater would write the release over the program it runs, or over the file another
    // AppImage's $APPIMAGE names, whatever the window asked.
    if !kind.updates_itself() {
        return Err("this install does not update itself: download the release from its page".to_string());
    }
    let checked =
        updater(&app, UPDATE_STALL)?.check().await.map_err(|e| format!("cannot check for the update: {e}"))?;
    let update = checked.ok_or("no newer release is offered now")?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| format!("cannot install v{}: {e}", update.version))?;
    app.request_restart();
    Ok(())
}

/// Under an AppImage whose GTK hook chose the window's theme, unset the hook's `GTK_THEME` and start GTK drawing in
/// the theme `Launch::window_gtk_theme` names, so the theme the window is given (`draw_theme`) reaches its title bar;
/// elsewhere, nothing. mount_root tells whether a directory is a FUSE mount's root (`fuse_mount_root`). Call it on the
/// main thread before anything else starts GTK or a thread. Says on standard error what it cannot do, and runs on: GTK
/// cannot start, which the window then fails on too, or has no settings.
#[cfg(target_os = "linux")]
fn replace_appimage_gtk_theme(mount_root: impl Fn(&Path) -> bool) {
    use gtk::prelude::GtkSettingsExt;
    let launch = Launch::current(std::env::current_exe().ok().as_deref(), mount_root);
    let hook_theme = std::env::var_os("GTK_THEME");
    let chosen = std::env::var_os("APPIMAGE_GTK_THEME");
    let Some(theme) = launch.window_gtk_theme(hook_theme.as_deref(), chosen.as_deref()) else {
        return;
    };
    std::env::remove_var("GTK_THEME");
    // Started here, GTK's settings exist before tao's event loop starts it again, which then does nothing
    // (gtk::init). Set by the app, the theme's name outranks the desktop's, which the bundle cannot draw.
    if let Err(e) = gtk::init() {
        eprintln!("octoflow: cannot start GTK to draw the window in {}: {e}", theme.name);
        return;
    }
    match gtk::Settings::default() {
        Some(settings) => {
            settings.set_gtk_theme_name(Some(theme.name));
            settings.set_gtk_application_prefer_dark_theme(theme.dark);
        }
        None => eprintln!("octoflow: GTK has no settings to draw the window in {}", theme.name),
    }
}

/// The navigation guard: it lets a webview navigate only to its app's own pages (`in_app`), at the origin the app's
/// configuration gives it (`webview_origin`), and refuses every other origin, whatever link the page follows.
fn stay_in_app<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::<R>::new("stay-in-app")
        .on_navigation(|webview, url| in_app(url, &webview_origin(webview.config())))
        .build()
}

/// The app on builder's runtime, built from context and not yet run: under the capability of
/// capabilities/default.json, kept to the app's origin (`stay_in_app`), with the plugins and commands its page calls.
/// Only once it runs does it open the window context's configuration describes and start the sidecar
/// (`Sidecar::of_app`). builder is `tauri::Builder::default()` for the app itself, and Tauri's mock runtime's for the
/// tests; context is tauri.conf.json's (`tauri::generate_context!`), which a test may change, as to point the updater
/// at a server of its own; kind is this install's (`InstallKind::current` for the app itself), which the app manages.
/// Errors as `tauri::Builder::build` does, among them a `plugins.updater` the updater cannot read.
fn app<R: tauri::Runtime>(
    builder: tauri::Builder<R>,
    context: tauri::Context<R>,
    kind: InstallKind,
) -> tauri::Result<tauri::App<R>> {
    builder
        .plugin(stay_in_app())
        // Its init script also makes window.alert and window.confirm calls of its message command, which the
        // capability does not grant, and confirm a Promise: ui/eslint.config.js refuses them (no-alert).
        .plugin(tauri_plugin_dialog::init())
        // The system's notifications, which the window shows through its notify command (useAskNotices).
        .plugin(tauri_plugin_notification::init())
        // Tauri's updater, which check_update and install_update drive; none of its own commands is granted.
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(kind)
        .setup(|app| {
            app.manage(Sidecar::of_app(&webview_origin(app.config())));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            server,
            open_outside,
            run_folder_exists,
            draw_theme,
            check_update,
            updates_itself,
            install_update
        ])
        .build(context)
}

/// What the app does at each event of its run: at its exit, stop the sidecar app manages (`Sidecar::stop`), which
/// must be managed by then; at any other, nothing.
fn stop_sidecar_at_exit<R: tauri::Runtime>(app: &tauri::AppHandle<R>, event: RunEvent) {
    if let RunEvent::Exit = event {
        app.state::<Sidecar>().stop();
    }
}

/// Run the app until its window closes, then stop the sidecar. Call it on the main thread before any other thread
/// starts: under an AppImage it changes the process's environment (`replace_appimage_gtk_theme`).
pub fn run() {
    #[cfg(target_os = "linux")]
    replace_appimage_gtk_theme(fuse_mount_root);
    let kind = InstallKind::current(std::env::current_exe().ok().as_deref(), fuse_mount_root);
    app(tauri::Builder::default(), tauri::generate_context!(), kind)
        .expect("error while building the app")
        .run(stop_sidecar_at_exit);
}

#[cfg(test)]
mod tests;
