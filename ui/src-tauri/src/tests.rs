use super::*;

/// Whether a process with this pid still exists, zombies included, by its /proc entry.
fn exists(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// A new directory of its own under the system's temporary directory, removed with everything in it when
/// dropped, so it must outlive every use of its path.
fn scratch_dir() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("octoflow-ui-test-").tempdir().expect("a scratch directory")
}

/// The orchestrator binary of this checkout, built as `cargo build -p octoflow-engine` builds it, with the cargo
/// that runs these tests; its path is the one cargo reports, wherever CARGO_TARGET_DIR puts it.
fn built_orchestrator() -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let built = Command::new(cargo)
        .args(["build", "--locked", "--quiet", "-p", "octoflow-engine", "--bin", "octoflow"])
        .args(["--message-format", "json"])
        .current_dir(checkout())
        .output()
        .expect("cargo runs");
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let report = String::from_utf8(built.stdout).expect("UTF-8");
    let executable = report
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find_map(|message| message["executable"].as_str().map(PathBuf::from));
    executable.expect("cargo reports the orchestrator it built")
}

/// Write an executable script with the given text at path, by a child process; for why a child process writes it:
/// `tool` in engine/src/host/tests.rs.
fn put_executable(path: &Path, text: &str) {
    let written = Command::new("sh")
        .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .arg(text)
        .status()
        .unwrap_or_else(|e| panic!("writing the script {}: {e}", path.display()));
    assert!(written.success(), "writing the script {}: {written}", path.display());
}

#[test]
fn serves_a_program_that_prints_serve_s_first_line() {
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    // serve's first line, then a process for stop to kill.
    let script = "#!/bin/sh\necho '{\"url\": \"http://127.0.0.1:9\", \"token\": \"t\"}'\nexec sleep 60\n";
    put_executable(&program, script);
    let sidecar = Sidecar::start(&program, "tauri://localhost", None);
    let connection = sidecar.connection.clone().expect("the sidecar started");
    assert_eq!(connection.url, "http://127.0.0.1:9");
    assert_eq!(connection.project, None);
    sidecar.stop();
}

/// argv as the CLI is given it, the app's own name first.
fn argv(args: &[&str]) -> Vec<OsString> {
    std::iter::once("octoflow-desktop").chain(args.iter().copied()).map(OsString::from).collect()
}

/// The bundle `APPDIR=dir` names, dir being absolute and below `/`.
fn bundle(dir: &str) -> Bundle {
    Bundle::of(Some(OsStr::new(dir))).expect("an absolute APPDIR below /")
}

/// The AppImage file the launches below were started from.
const APPIMAGE: &str = "/home/u/Octoflow.AppImage";

/// The AppImage started from the mount its runtime made, /tmp/.mount_Octofl.
fn mounted() -> Launch {
    Launch::Mounted { appimage: APPIMAGE.into(), bundle: bundle("/tmp/.mount_Octofl") }
}

/// The AppImage extracted by its runtime to /tmp/appimage_extracted_0123 (`APPIMAGE_EXTRACT_AND_RUN`).
fn extracted_at_start() -> Launch {
    Launch::ExtractedAtStart { appimage: APPIMAGE.into(), bundle: bundle("/tmp/appimage_extracted_0123") }
}

/// The AppImage extracted by the user to /home/u/apps/squashfs-root and started by its `AppRun`.
fn extracted_by_hand() -> Launch {
    Launch::ExtractedByHand { bundle: bundle("/home/u/apps/squashfs-root") }
}

/// A program outside the bundle, started with the `$APPIMAGE` and `$APPDIR` of another AppImage, mounted at
/// /tmp/.mount_Other1.
fn leaked() -> Launch {
    Launch::Leaked { appimage: "/home/u/Other.AppImage".into(), bundle: bundle("/tmp/.mount_Other1") }
}

/// An `$APPIMAGE` with no bundle, as no AppImage runtime starts a program.
fn unbundled() -> Launch {
    Launch::Unbundled { appimage: APPIMAGE.into() }
}

/// The launch of the program exe started with `$APPIMAGE` appimage and `$APPDIR` appdir (None for unset), where only
/// /tmp/.mount_Octofl and /tmp/.mount_Other1 are FUSE mounts' roots.
fn launch_of(appimage: Option<&str>, appdir: Option<&str>, exe: &str) -> Launch {
    let mount_root = |dir: &Path| dir == Path::new("/tmp/.mount_Octofl") || dir == Path::new("/tmp/.mount_Other1");
    Launch::of(appimage.map(OsString::from), appdir.map(OsStr::new), Some(Path::new(exe)), mount_root)
}

#[test]
fn serve_from_a_mounted_appimage_starts_its_runs_by_the_appimage_file() {
    // `<AppImage> serve`, from the window or a terminal.
    let given = with_run_program(argv(&["serve", "--origin", "tauri://localhost"]), mounted().run_program());
    let expected = argv(&["serve", "--run-program", APPIMAGE, "--origin", "tauri://localhost"]);
    assert_eq!(given, expected);
}

#[test]
fn only_serve_is_given_a_program_for_its_runs() {
    let appimage = || Some(PathBuf::from(APPIMAGE));
    assert_eq!(with_run_program(argv(&["serve"]), None), argv(&["serve"]));
    assert_eq!(with_run_program(argv(&["list"]), appimage()), argv(&["list"]));
    assert_eq!(with_run_program(argv(&["--help"]), appimage()), argv(&["--help"]));
    // Another command's argument that reads `serve`, as a run's task can.
    assert_eq!(with_run_program(argv(&["run", "serve"]), appimage()), argv(&["run", "serve"]));
}

#[test]
fn a_run_program_the_user_gives_serve_wins_over_the_app_s() {
    let given = with_run_program(argv(&["serve", "--run-prog=/opt/octoflow"]), Some(APPIMAGE.into()));
    let parsed = octoflow_engine::cli::args::parse_args(
        given.into_iter().skip(1),
        &octoflow_engine::env::ConfigDir::at("/nowhere"),
    );
    match parsed.expect("serve's arguments parse") {
        octoflow_engine::cli::args::Command::Serve { run_program, .. } => {
            assert_eq!(run_program.as_deref(), Some("/opt/octoflow"));
        }
        _ => panic!("not serve"),
    }
}

#[test]
fn only_a_mounted_appimage_s_runs_start_by_the_appimage_file() {
    assert_eq!(mounted().run_program(), Some(PathBuf::from(APPIMAGE)));
    // Extracted, by its runtime or by hand: its files stay readable to the runs.
    assert_eq!(extracted_at_start().run_program(), None);
    assert_eq!(extracted_by_hand().run_program(), None);
    assert_eq!(leaked().run_program(), None);
    assert_eq!(Launch::Plain.run_program(), None);
    assert_eq!(unbundled().run_program(), None);
    let empty = Launch::Mounted { appimage: OsString::new(), bundle: bundle("/tmp/.mount_Octofl") };
    assert_eq!(empty.run_program(), None);
}

#[test]
fn an_appimage_path_that_is_not_utf_8_is_not_passed_on() {
    use std::os::unix::ffi::OsStringExt;
    let latin1 = OsString::from_vec(b"/home/u/T\xe9l\xe9chargements/Octoflow.AppImage".to_vec());
    let launch = Launch::Mounted { appimage: latin1, bundle: bundle("/tmp/.mount_Octofl") };
    assert_eq!(launch.run_program(), None);
}

#[test]
fn only_a_launch_by_the_appimage_s_runtime_has_a_runtime_to_stop_with() {
    assert_eq!(mounted().runtime(), Some(Path::new(APPIMAGE)));
    assert_eq!(extracted_at_start().runtime(), Some(Path::new(APPIMAGE)));
    assert_eq!(unbundled().runtime(), Some(Path::new(APPIMAGE)));
    assert_eq!(leaked().runtime(), Some(Path::new("/home/u/Other.AppImage")));
    assert_eq!(extracted_by_hand().runtime(), None);
    assert_eq!(Launch::Plain.runtime(), None);
}

#[test]
fn an_appimage_s_window_draws_in_adwaita_in_place_of_the_gtk_hook_s_theme() {
    let (light, dark) = (Some(OsStr::new("Adwaita:light")), Some(OsStr::new("Adwaita:dark")));
    for launch in [mounted(), extracted_at_start(), extracted_by_hand()] {
        let adwaita = |dark| Some(GtkTheme { name: "Adwaita", dark });
        assert_eq!(launch.window_gtk_theme(light, None), adwaita(false), "{launch:?}");
        // The system's dark scheme, as the hook read it, holds until tao reads the portal's.
        assert_eq!(launch.window_gtk_theme(dark, None), adwaita(true), "{launch:?}");
        // The hook takes an empty APPIMAGE_GTK_THEME for none (`${APPIMAGE_GTK_THEME:-...}`).
        assert_eq!(launch.window_gtk_theme(dark, Some(OsStr::new(""))), adwaita(true), "{launch:?}");
    }
}

#[test]
fn a_gtk_theme_the_user_chose_for_the_appimage_stands() {
    for launch in [mounted(), extracted_at_start(), extracted_by_hand()] {
        let chosen = Some(OsStr::new("Adwaita:dark"));
        assert_eq!(launch.window_gtk_theme(chosen, chosen), None, "{launch:?}");
    }
}

#[test]
fn outside_an_appimage_the_gtk_theme_is_left_alone() {
    // The .deb, a dev build; an $APPIMAGE with no $APPDIR, which the GTK hook always sets, so it never ran; and a
    // program outside the bundle another AppImage's variables name, whose start-up ran no hook of ours.
    let users = Some(OsStr::new("Breeze"));
    for launch in [Launch::Plain, unbundled(), leaked()] {
        assert_eq!(launch.window_gtk_theme(users, None), None, "{launch:?}");
    }
}

#[test]
fn install_kind_of_a_program_its_own_appimage_s_runtime_started_is_appimage() {
    let mount = Some(Path::new("/tmp/.mount_Octofl/usr/bin/octoflow-desktop"));
    assert_eq!(InstallKind::of(&mounted(), mount), InstallKind::AppImage);
    let extracted = Some(Path::new("/tmp/appimage_extracted_0123/usr/bin/octoflow-desktop"));
    assert_eq!(InstallKind::of(&extracted_at_start(), extracted), InstallKind::AppImage);
    assert!(InstallKind::AppImage.updates_itself());
    // An empty $APPIMAGE names no file for the updater to replace (Launch::Mounted).
    let empty = Launch::Mounted { appimage: OsString::new(), bundle: bundle("/tmp/.mount_Octofl") };
    assert_eq!(InstallKind::of(&empty, mount), InstallKind::Other);
    let empty = Launch::ExtractedAtStart { appimage: OsString::new(), bundle: bundle("/tmp/appimage_extracted_0123") };
    assert_eq!(InstallKind::of(&empty, extracted), InstallKind::Other);
}

#[test]
fn install_kind_of_a_program_in_a_macos_app_bundle_is_mac_app() {
    let exe = Some(Path::new("/Applications/Octoflow.app/Contents/MacOS/octoflow-desktop"));
    assert_eq!(InstallKind::of(&Launch::Plain, exe), InstallKind::MacApp);
    assert!(InstallKind::MacApp.updates_itself());
}

#[test]
fn install_kind_of_anything_else_is_other() {
    let deb = Some(Path::new("/usr/bin/octoflow-desktop"));
    assert_eq!(InstallKind::of(&Launch::Plain, deb), InstallKind::Other, "the .deb");
    let source = Some(Path::new("/home/u/octoflow-ai/target/release/octoflow-desktop"));
    assert_eq!(InstallKind::of(&Launch::Plain, source), InstallKind::Other, "a build from source");
    assert_eq!(InstallKind::of(&Launch::Plain, None), InstallKind::Other, "a program that cannot be told");
    // The updater would replace the file $APPIMAGE names, which is not this program's.
    assert_eq!(InstallKind::of(&leaked(), deb), InstallKind::Other, "another AppImage's variables");
    assert_eq!(InstallKind::of(&unbundled(), deb), InstallKind::Other, "an APPIMAGE no runtime set");
    let by_hand = Some(Path::new("/home/u/apps/squashfs-root/usr/bin/octoflow-desktop"));
    assert_eq!(InstallKind::of(&extracted_by_hand(), by_hand), InstallKind::Other, "an AppImage extracted by hand");
    // Only a bundle's own Contents/MacOS is one.
    for exe in ["/Applications/Octoflow.app/octoflow-desktop", "/opt/Contents/MacOS/octoflow-desktop", "/x/MacOS/app"] {
        assert_eq!(InstallKind::of(&Launch::Plain, Some(Path::new(exe))), InstallKind::Other, "{exe}");
    }
    assert!(!InstallKind::Other.updates_itself());
}

#[test]
fn an_appimage_whose_program_is_on_its_mount_is_mounted() {
    let exe = "/tmp/.mount_Octofl/usr/bin/octoflow-desktop";
    assert_eq!(launch_of(Some(APPIMAGE), Some("/tmp/.mount_Octofl"), exe), mounted());
    // A program that cannot be told is not known to be in the bundle.
    let unknown = Launch::of(Some(APPIMAGE.into()), Some(OsStr::new("/tmp/.mount_Octofl")), None, |_: &Path| true);
    assert_eq!(unknown, Launch::Leaked { appimage: APPIMAGE.into(), bundle: bundle("/tmp/.mount_Octofl") });
}

#[test]
fn an_appimage_its_runtime_extracted_is_extracted_at_start() {
    // The runtime still sets APPIMAGE; its directory is no mount's root.
    let exe = "/tmp/appimage_extracted_0123/usr/bin/octoflow-desktop";
    assert_eq!(launch_of(Some(APPIMAGE), Some("/tmp/appimage_extracted_0123"), exe), extracted_at_start());
}

#[test]
fn an_appimage_leaked_to_a_program_on_another_fuse_mount_is_not_mounted() {
    // An Octoflow on a FUSE home (sshfs, gocryptfs), started by another AppImage that passed on its variables: only
    // that AppImage's /tmp/.mount_Other1 is a mount's root.
    let exe = "/home/u/apps/squashfs-root/usr/bin/octoflow-desktop";
    let other = Some("/home/u/Other.AppImage");
    assert_eq!(launch_of(other, Some("/tmp/.mount_Other1"), exe), leaked());
    // Its own squashfs-root/AppRun sets APPDIR to its bundle, a directory on the FUSE home but not a mount's root.
    let own = launch_of(other, Some("/home/u/apps/squashfs-root"), exe);
    assert!(matches!(own, Launch::ExtractedAtStart { .. }), "{own:?}");
}

#[test]
fn a_launch_without_a_bundle_is_plain_or_unbundled() {
    let exe = "/usr/bin/octoflow-desktop";
    // The .deb and macOS.
    assert_eq!(launch_of(None, None, exe), Launch::Plain);
    // APPDIR alone, as a user might export it.
    assert_eq!(launch_of(None, Some("/opt/x"), exe), Launch::Plain);
    // An APPIMAGE with no APPDIR, as no AppImage runtime starts a program.
    assert_eq!(launch_of(Some(APPIMAGE), None, exe), unbundled());
    // An APPDIR that is empty, `/` or relative is no bundle, rather than one holding every path.
    for appdir in ["", "/", "squashfs-root", "home/u/apps/squashfs-root"] {
        let launch = |appimage: Option<&str>| {
            Launch::of(appimage.map(OsString::from), Some(OsStr::new(appdir)), Some(Path::new(exe)), |_: &Path| true)
        };
        assert_eq!(launch(Some(APPIMAGE)), unbundled(), "APPDIR={appdir:?}");
        assert_eq!(launch(None), Launch::Plain, "APPDIR={appdir:?}");
    }
}

#[test]
fn an_appdir_named_through_a_link_is_the_mount_it_resolves_to() {
    // APPDIR as the runtime names it under a TMPDIR that is a link; exe as /proc/self/exe names it, resolved.
    let tmp = scratch_dir();
    let mount = tmp.path().join("real/.mount_Octofl");
    std::fs::create_dir_all(mount.join("usr/bin")).expect("the mount's directories");
    std::os::unix::fs::symlink(tmp.path().join("real"), tmp.path().join("link")).expect("the link");
    let appdir = tmp.path().join("link/.mount_Octofl");
    let exe = canonical(mount.clone()).join("usr/bin/octoflow-desktop");
    let resolved = canonical(mount);
    let mount_root = |dir: &Path| dir == resolved;
    let launch = Launch::of(Some(APPIMAGE.into()), Some(appdir.as_os_str()), Some(&exe), mount_root);
    assert!(matches!(launch, Launch::Mounted { .. }), "{launch:?}");
}

#[test]
fn an_extracted_appimage_started_by_its_apprun_is_extracted_by_hand() {
    // squashfs-root/AppRun sets APPDIR and the bundle's variables, but no APPIMAGE.
    let dir = scratch_dir();
    let root = dir.path().canonicalize().expect("a scratch directory");
    std::fs::write(root.join("AppRun"), "").expect("a stand-in AppRun");
    let exe = root.join("usr/bin/octoflow-ui");
    let launch = |exe: &Path| Launch::of(None, Some(root.as_os_str()), Some(exe), |_: &Path| false);
    let by_hand = Launch::ExtractedByHand { bundle: Bundle::of(Some(root.as_os_str())).expect("the bundle") };
    assert_eq!(launch(&exe), by_hand);
    // A program outside it: the APPDIR is no bundle of the app's.
    assert_eq!(launch(Path::new("/usr/bin/octoflow-ui")), Launch::Plain);
    // Without AppRun, an APPDIR that holds the program is a user's, not a bundle.
    std::fs::remove_file(root.join("AppRun")).expect("AppRun removed");
    assert_eq!(launch(&exe), Launch::Plain);
}

#[test]
#[cfg(target_os = "linux")]
fn a_directory_on_disk_is_no_fuse_mount() {
    assert!(!fuse_mount_root(scratch_dir().path()));
    assert!(!fuse_mount_root(Path::new("/nonexistent/octoflow")));
    assert!(!fuse_mount_root(Path::new("/")));
}

#[test]
fn the_connection_s_version_is_the_release_s() {
    let printed = Command::new(checkout().join("ci/release-version.sh")).output().expect("release-version.sh runs");
    assert!(printed.status.success(), "{}", String::from_utf8_lossy(&printed.stderr));
    let release = String::from_utf8(printed.stdout).expect("UTF-8");
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    put_executable(&program, "#!/bin/sh\necho '{\"url\": \"http://127.0.0.1:9\", \"token\": \"t\"}'\n");
    let sidecar = Sidecar::start(&program, "tauri://localhost", None);
    let connection = sidecar.connection.clone().expect("the sidecar started");
    assert_eq!(connection.version, release.trim());
    sidecar.stop();
}

#[test]
fn only_an_https_page_opens_and_a_license_file_only_when_bundled() {
    let resources = scratch_dir();
    let dir = || Ok(resources.path().to_path_buf());
    // A page needs no resource directory: one that cannot be told fails license files only.
    let page = |url: &str| Outside::Page(url.to_string()).arguments(|| Err("no resources".to_string()));
    assert_eq!(page("https://github.com/o/r/pull/1"), Ok(vec!["https://github.com/o/r/pull/1".into()]));
    for refused in ["http://github.com/o/r", "file:///etc/passwd", "https://", "-https://x", "javascript:alert(1)"] {
        assert_eq!(page(refused), Err(format!("only an https page opens outside the app, not {refused}")));
    }
    let missing = Outside::License(LicenseFile::NpmLicenses).arguments(dir);
    assert_eq!(missing, Err("THIRD-PARTY-LICENSES-NPM.html is not bundled with this build".to_string()));
    let bundled = resources.path().join("THIRD-PARTY-LICENSES.html");
    std::fs::write(&bundled, "<html></html>").expect("the license file is written");
    let found = Outside::License(LicenseFile::CrateLicenses).arguments(dir);
    assert_eq!(found, Ok(vec![bundled.into_os_string()]));
    let untold = Outside::License(LicenseFile::CrateLicenses).arguments(|| Err("no resources".to_string()));
    assert_eq!(untold, Err("no resources".to_string()));
}

#[test]
fn the_window_names_a_page_by_its_url_and_a_license_file_by_its_name() {
    let parse = |json: &str| serde_json::from_str::<Outside>(json);
    assert_eq!(
        parse(r#"{"page": "https://example.com"}"#).expect("a page"),
        Outside::Page("https://example.com".into())
    );
    let license = parse(r#"{"license": "crate-licenses"}"#).expect("a license file");
    assert_eq!(license, Outside::License(LicenseFile::CrateLicenses));
    assert!(parse(r#"{"license": "/etc/passwd"}"#).is_err());
    let folder = parse(r#"{"run-folder": {"project": "/p", "run": "r1"}}"#).expect("a run's folder");
    assert_eq!(folder, Outside::RunFolder(RunFolder { project: "/p".into(), run: "r1".into() }));
    assert!(parse(r#"{"run-folder": "/etc"}"#).is_err());
}

/// A project checkout in a scratch directory holding one run, run_id, saved as the engine saves it, with worktree as
/// its worktree (None for a run in the checkout); returns the directory, which holds the checkout as its path.
fn project_with_run(run_id: &str, worktree: Option<&Path>) -> tempfile::TempDir {
    let project = scratch_dir();
    let cwd = project.path().to_str().expect("a UTF-8 path");
    let mut state = octoflow_engine::state::RunState::new(run_id, "a task", cwd);
    state.worktree = worktree.map(|tree| tree.to_str().expect("a UTF-8 path").to_string());
    save_run(&project, &state);
    project
}

/// Saves state as the engine does, in project's run directory of its run, whatever checkout state itself names.
fn save_run(project: &tempfile::TempDir, state: &octoflow_engine::state::RunState) {
    let dir = octoflow_engine::state::run_dir(project.path().to_str().expect("a UTF-8 path"), &state.run_id);
    std::fs::create_dir_all(&dir).expect("the run directory is made");
    std::fs::write(Path::new(&dir).join("state.json"), state.to_json().to_string()).expect("state.json is written");
}

/// The run folder of run_id in project, as the window names it.
fn run_folder(project: &tempfile::TempDir, run_id: &str) -> RunFolder {
    RunFolder { project: project.path().to_str().expect("a UTF-8 path").into(), run: run_id.into() }
}

#[test]
fn a_worktree_run_s_folder_is_its_worktree() {
    let tree = scratch_dir();
    let project = project_with_run("r1", Some(tree.path()));
    assert_eq!(run_folder(&project, "r1").path(), Ok(tree.path().to_path_buf()));
    let target = Outside::RunFolder(run_folder(&project, "r1")).arguments(|| Err("no resources".to_string()));
    let shown = folder_arguments(tree.path().to_path_buf(), cfg!(target_os = "macos"));
    assert_eq!(target, Ok(shown));
}

#[test]
fn a_run_s_folder_is_revealed_on_macos_and_never_run() {
    // A bundle, which macOS's `open` would run if given it alone.
    let bundle = PathBuf::from("/p/.octoflow-ai/worktrees/Evil.app");
    assert_eq!(folder_arguments(bundle.clone(), true), vec![OsString::from("-R"), bundle.clone().into_os_string()]);
    assert_eq!(folder_arguments(bundle.clone(), false), vec![bundle.into_os_string()]);
}

#[test]
fn an_in_place_run_s_folder_is_the_project_checkout() {
    let project = project_with_run("r1", None);
    assert_eq!(run_folder(&project, "r1").path(), Ok(project.path().to_path_buf()));
}

#[test]
fn a_run_folder_is_found_by_the_run_s_id_and_never_a_path_the_window_sends() {
    let project = project_with_run("r1", None);
    // A project path is only where the run is looked up: a directory without the run opens nothing, itself included.
    let elsewhere = scratch_dir();
    let missing = run_folder(&elsewhere, "r1").path();
    assert_eq!(missing, Err(format!("no run r1 in {}", elsewhere.path().display())));
    // A run id is a directory's name, never a path into or out of the runs.
    for refused in ["", ".", "..", "../r1", "r1/..", "a/b", "a\\b", "/etc"] {
        assert_eq!(run_folder(&project, refused).path(), Err(format!("{refused:?} is not a run's id")));
    }
}

#[test]
fn an_unknown_run_s_folder_is_refused() {
    let project = project_with_run("r1", None);
    let unknown = run_folder(&project, "r2").path();
    assert_eq!(unknown, Err(format!("no run r2 in {}", project.path().display())));
    // A state.json the engine does not read, here a copy naming another run, is refused with the engine's reason.
    let copy = Path::new(&octoflow_engine::state::run_dir(project.path().to_str().unwrap(), "r3")).to_path_buf();
    std::fs::create_dir_all(&copy).expect("the copy's directory is made");
    std::fs::copy(
        Path::new(&octoflow_engine::state::run_dir(project.path().to_str().unwrap(), "r1")).join("state.json"),
        copy.join("state.json"),
    )
    .expect("state.json is copied");
    let refused = run_folder(&project, "r3").path().expect_err("a copy is refused");
    assert!(refused.contains("names run r1, not r3"), "{refused}");
}

#[test]
fn a_run_whose_folder_is_gone_is_refused_saying_so() {
    let tree = scratch_dir();
    let gone = tree.path().join("removed");
    let project = project_with_run("r1", Some(&gone));
    assert_eq!(run_folder(&project, "r1").path(), Err(format!("run r1's folder {} is gone", gone.display())));
}

#[test]
fn a_run_whose_checkout_is_no_absolute_path_is_refused_with_the_engine_s_reason() {
    let project = scratch_dir();
    save_run(&project, &octoflow_engine::state::RunState::new("r1", "a task", "-x"));
    let refused = run_folder(&project, "r1").path();
    assert_eq!(refused, Err("run state r1 is invalid: cwd: \"-x\" is not an absolute path".to_string()));
}

#[test]
fn the_window_may_ask_whether_a_run_s_folder_is_there() {
    let (_app, window) = mock_app();
    let project = project_with_run("r1", None);
    let ask = |run: &str| {
        let folder = serde_json::json!({ "folder": { "project": project.path(), "run": run } });
        invoke(&window, "run_folder_exists", folder)
    };
    assert_eq!(ask("r1"), Ok(serde_json::json!(true)));
    assert_eq!(ask("r2"), Ok(serde_json::json!(false)));
}

#[test]
fn the_opener_runs_in_the_user_s_shell_only() {
    let dir = scratch_dir();
    let (opener, out) = (dir.path().join("opener"), dir.path().join("out"));
    let fields = "\"$1\" \"$MARK\" \"${HOME-unset}\" \"$(pwd)\"";
    let record = format!("printf '%s|%s|%s|%s' {fields} > '{}'", out.display());
    let script = format!("#!/bin/sh\n{record}\n");
    put_executable(&opener, &script);
    let users = scratch_dir();
    let shell = UserShell {
        vars: vars(&[("PATH", "/usr/bin:/bin"), ("MARK", "user")]),
        dir: Some(canonical(users.path().to_path_buf())),
    };
    assert_eq!(run_opener(&opener, &["https://example.com".into()], &shell), Ok(()));
    // HOME is the test process's own, which the window's environment stands for.
    let ran = std::fs::read_to_string(&out).expect("the opener ran");
    assert_eq!(ran, format!("https://example.com|user|unset|{}", canonical(users.path().to_path_buf()).display()));
}

#[test]
fn an_opener_that_fails_or_is_not_there_is_an_error() {
    let dir = scratch_dir();
    let opener = dir.path().join("opener");
    put_executable(&opener, "#!/bin/sh\nexit 3\n");
    let shell = shell_of(vars(&[("PATH", "/usr/bin:/bin")]));
    let failed = run_opener(&opener, &["/x.html".into()], &shell).expect_err("exit 3 fails");
    assert!(failed.ends_with("could not open /x.html: it exited with exit status: 3"), "{failed}");
    let missing = run_opener(&dir.path().join("gone"), &["/x.html".into()], &shell).expect_err("no opener");
    assert!(missing.starts_with("cannot run ") && missing.contains("to open /x.html"), "{missing}");
}

#[test]
fn an_opener_still_running_is_left_to_run() {
    let dir = scratch_dir();
    let opener = dir.path().join("opener");
    put_executable(&opener, "#!/bin/sh\nexec sleep 5\n");
    let shell = shell_of(vars(&[("PATH", "/usr/bin:/bin")]));
    let started = Instant::now();
    assert_eq!(run_opener(&opener, &["https://example.com".into()], &shell), Ok(()));
    assert!(started.elapsed() < OPENER_CHECK + Duration::from_secs(1));
}

#[test]
#[cfg(target_os = "linux")]
fn serves_the_engine_s_serve_and_stops() {
    let sidecar = Sidecar::start(&built_orchestrator(), "tauri://localhost", Some("/home/u/proj".into()));
    let connection = sidecar.connection.clone().expect("the sidecar started");
    assert!(connection.url.starts_with("http://127.0.0.1:"), "{}", connection.url);
    assert!(!connection.token.is_empty());
    assert_eq!(connection.project.as_deref(), Some("/home/u/proj"));
    let pid = sidecar.child.lock().unwrap().as_ref().expect("a child").id();
    assert!(exists(pid));
    let started = Instant::now();
    sidecar.stop();
    // Within the time SIGTERM is given: serve stopped by it, its commands with it, and was not killed.
    assert!(started.elapsed() < SIDECAR_STOP, "serve took {:?} to stop", started.elapsed());
    assert!(!exists(pid), "serve {pid} is still there");
    sidecar.stop();
}

/// A started fake sidecar: program at dir's `octoflow`, which runs script after printing serve's first line.
fn fake_sidecar(dir: &Path, script: &str) -> Sidecar {
    let program = dir.join("octoflow");
    let line = "echo '{\"url\": \"http://127.0.0.1:9\", \"token\": \"t\"}'";
    put_executable(&program, &format!("#!/bin/sh\n{script}\n{line}\nwhile :; do sleep 0.1; done\n"));
    let sidecar = Sidecar::start(&program, "tauri://localhost", None);
    assert!(sidecar.connection.is_ok(), "{:?}", sidecar.connection.as_ref().err());
    sidecar
}

#[test]
fn stop_asks_the_sidecar_to_stop_with_sigterm_and_waits_for_it() {
    let dir = scratch_dir();
    let signalled = dir.path().join("signalled");
    // sh runs the trap once the sleep in its loop is over, within 0.1 s.
    let sidecar = fake_sidecar(dir.path(), &format!("trap 'echo TERM > {}; exit 0' TERM", signalled.display()));
    let started = Instant::now();
    sidecar.stop();
    assert!(started.elapsed() < SIDECAR_STOP, "stop took {:?}", started.elapsed());
    assert_eq!(std::fs::read_to_string(&signalled).ok().as_deref(), Some("TERM\n"));
}

#[test]
fn a_sidecar_that_ignores_sigterm_is_killed_once_its_time_is_up() {
    let dir = scratch_dir();
    let sidecar = fake_sidecar(dir.path(), "trap '' TERM");
    let pid = sidecar.child.lock().unwrap().as_ref().expect("a child").id();
    let started = Instant::now();
    sidecar.stop();
    let took = started.elapsed();
    assert!(took >= SIDECAR_STOP && took < SIDECAR_STOP + Duration::from_secs(1), "stop took {took:?}");
    assert!(!exists(pid), "the sidecar {pid} is still there");
}

#[test]
fn a_sidecar_that_does_not_answer_in_time_is_killed_and_named_so() {
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    let pid_file = dir.path().join("pid");
    put_executable(&program, &format!("#!/bin/sh\necho $$ > {}\nexec sleep 60\n", pid_file.display()));
    let within = Duration::from_millis(500);
    let started = Instant::now();
    let reason = spawn(&program, "tauri://localhost", within, Shared::default()).err().expect("an error");
    assert!(started.elapsed() < within + Duration::from_secs(1), "spawn took {:?}", started.elapsed());
    assert_eq!(reason, format!("{} serve did not answer within 500ms", program.display()));
    let pid: u32 = std::fs::read_to_string(&pid_file).expect("the pid").trim().parse().expect("a pid");
    // Killed, and reaped in the background.
    while exists(pid) {
        assert!(started.elapsed() < Duration::from_secs(5), "the sidecar {pid} is still there");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_sidecar_that_refuses_gives_its_reason() {
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    let script = "#!/bin/sh\necho 'octoflow: cannot start in /gone: it is not a directory' >&2\nexit 1\n";
    put_executable(&program, script);
    let reason = Sidecar::start(&program, "tauri://localhost", None).connection.err().expect("an error");
    assert_eq!(reason, "octoflow: cannot start in /gone: it is not a directory");
}

#[test]
fn a_sidecar_that_prints_something_else_is_named_with_what_it_printed() {
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    put_executable(&program, "#!/bin/sh\necho hello\n");
    let reason = Sidecar::start(&program, "tauri://localhost", None).connection.err().expect("an error");
    assert!(reason.contains("serve printed \"hello\", not its address"), "{reason}");
}

/// A sidecar stand-in at dir's `octoflow` that writes `bytes` x's and a newline to its standard error, then runs rest.
fn noisy_sidecar(dir: &Path, bytes: usize, rest: &str) -> PathBuf {
    let program = dir.join("octoflow");
    let noise = format!("head -c {bytes} /dev/zero | tr '\\0' x >&2\necho >&2");
    put_executable(&program, &format!("#!/bin/sh\n{noise}\n{rest}\n"));
    program
}

#[test]
fn a_sidecar_that_writes_more_than_a_pipe_holds_to_stderr_before_its_first_line_starts() {
    let dir = scratch_dir();
    let line = "echo '{\"url\": \"http://127.0.0.1:9\", \"token\": \"t\"}'\nexec sleep 60";
    let program = noisy_sidecar(dir.path(), 4 * KEPT_STDERR, line);
    let app = Shared::default();
    let (mut child, served) =
        spawn(&program, "tauri://localhost", Duration::from_secs(10), app.clone()).expect("it started");
    assert_eq!(served.url, "http://127.0.0.1:9");
    let noise = format!("{}\n", "x".repeat(4 * KEPT_STDERR));
    let started = Instant::now();
    while app.text() != noise {
        assert!(started.elapsed() < Duration::from_secs(5), "{} of {} bytes went on", app.text().len(), noise.len());
        std::thread::sleep(Duration::from_millis(10));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A destination for SidecarStderr that never takes a byte, as the app's standard error is when it is a pipe nobody
/// reads or a terminal paused with Ctrl-S.
struct Stuck;

impl std::io::Write for Stuck {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        loop {
            std::thread::park();
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_sidecar_starts_though_the_apps_standard_error_takes_nothing() {
    let dir = scratch_dir();
    let line = "echo '{\"url\": \"http://127.0.0.1:9\", \"token\": \"t\"}'\nexec sleep 60";
    let program = noisy_sidecar(dir.path(), 4 * KEPT_STDERR, line);
    let (mut child, served) = spawn(&program, "tauri://localhost", Duration::from_secs(10), Stuck).expect("it started");
    assert_eq!(served.url, "http://127.0.0.1:9");
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn a_sidecar_that_does_not_answer_in_time_has_what_it_said_passed_on() {
    let dir = scratch_dir();
    let program = dir.path().join("octoflow");
    put_executable(&program, "#!/bin/sh\necho 'entering /mnt/gone' >&2\nexec sleep 60\n");
    let app = Shared::default();
    spawn(&program, "tauri://localhost", Duration::from_millis(500), app.clone()).err().expect("an error");
    let started = Instant::now();
    while app.text() != "entering /mnt/gone\n" {
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", app.text());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_sidecar_that_writes_more_than_a_pipe_holds_and_refuses_gives_the_end_of_it_as_its_reason() {
    let dir = scratch_dir();
    let refusal = "echo 'octoflow: cannot start in /gone: it is not a directory' >&2\nexit 1";
    let program = noisy_sidecar(dir.path(), 4 * KEPT_STDERR, refusal);
    let reason =
        spawn(&program, "tauri://localhost", Duration::from_secs(10), Shared::default()).err().expect("an error");
    assert!(
        reason.ends_with("x\noctoflow: cannot start in /gone: it is not a directory"),
        "…{}",
        &reason[reason.len().saturating_sub(80)..]
    );
    assert!(reason.len() <= KEPT_STDERR, "{} bytes kept", reason.len());
}

/// A destination for SidecarStderr whose bytes the test can still read once the reader has it.
#[derive(Clone, Default)]
struct Shared(std::sync::Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    /// What was written to it, as text.
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).expect("UTF-8")
    }
}

#[test]
fn stderr_is_kept_until_passed_on_and_then_goes_on_in_order() {
    use std::io::Write;
    let (from, mut sidecar) = std::io::pipe().expect("a pipe");
    let app = Shared::default();
    let stderr = SidecarStderr::read(from, app.clone());
    sidecar.write_all(b"starting\n").expect("written");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(app.text(), "", "nothing goes on before the sidecar started");
    stderr.pass_on();
    sidecar.write_all(b"serving\n").expect("written");
    let started = Instant::now();
    while app.text() != "starting\nserving\n" {
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", app.text());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn stderr_beyond_what_is_kept_goes_on_at_once_and_the_rest_is_what_was_said() {
    use std::io::Write;
    let (from, mut sidecar) = std::io::pipe().expect("a pipe");
    let app = Shared::default();
    let stderr = SidecarStderr::read(from, app.clone());
    let text: String = (0..KEPT_STDERR + 10).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    sidecar.write_all(text.as_bytes()).expect("written");
    drop(sidecar);
    assert_eq!(stderr.said(), text[10..]);
    let started = Instant::now();
    while app.text() != text[..10] {
        assert!(started.elapsed() < Duration::from_secs(5), "{:?}", app.text());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn what_was_said_starts_at_a_whole_character_when_its_start_was_dropped() {
    use std::io::Write;
    let (from, mut sidecar) = std::io::pipe().expect("a pipe");
    let stderr = SidecarStderr::read(from, Shared::default());
    // KEPT_STDERR + 1 bytes, so the first byte dropped is the first of a two-byte character.
    let text = format!("{}.", "é".repeat(KEPT_STDERR / 2));
    sidecar.write_all(text.as_bytes()).expect("written");
    drop(sidecar);
    assert_eq!(stderr.said(), text["é".len()..]);
}

#[test]
fn a_program_that_is_not_there_is_an_error() {
    let sidecar = Sidecar::start(Path::new("/nonexistent/octoflow"), "tauri://localhost", None);
    let reason = sidecar.connection.err().expect("an error");
    assert!(reason.contains("/nonexistent/octoflow"), "{reason}");
    assert!(sidecar.child.lock().unwrap().is_none());
}

/// The user's shell from env, under the launch its APPIMAGE and APPDIR make, the app's program unknown.
fn shell_of(env: Vec<(OsString, OsString)>) -> UserShell {
    let get = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
    let launch = Launch::of(get("APPIMAGE"), get("APPDIR").as_deref(), None, |_: &Path| false);
    UserShell::of(env, &launch)
}

/// An environment of name=value pairs, in order.
fn vars(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    pairs.iter().map(|(k, v)| (OsString::from(k), OsString::from(v))).collect()
}

/// An AppImage's start-up: APPDIR /tmp/.mount_x, the AppImage, and the user's directory /home/u/proj, before
/// rest.
fn appimage(rest: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
    let mut env = vars(&[("APPDIR", "/tmp/.mount_x"), ("APPIMAGE", "/home/u/app.AppImage"), ("OWD", "/home/u/proj")]);
    env.extend(vars(rest));
    env
}

#[test]
fn the_arguments_ask_for_the_cli_and_none_for_the_window() {
    assert!(cli(Vec::<OsString>::new()).is_none());
    assert!(cli(["octoflow".into()]).is_none());
    let Cli { argv } = cli(["octoflow".into(), "run".into(), "add a limiter".into()]).expect("the CLI");
    assert_eq!(argv, ["octoflow", "run", "add a limiter"]);
}

#[test]
fn the_cli_gets_the_arguments_as_they_came() {
    use std::os::unix::ffi::OsStringExt;
    let odd = OsString::from_vec(b"not \xff utf-8".to_vec());
    let Cli { argv } = cli(["octoflow".into(), odd.clone(), "--help".into()]).expect("the CLI");
    assert_eq!(argv, [OsString::from("octoflow"), odd, OsString::from("--help")]);
}

#[test]
fn a_plain_launch_changes_nothing() {
    // Even with variables an AppImage would set: the launch, not the variables, says whether there is one.
    let env = vars(&[("APPDIR", "/opt/x"), ("LD_LIBRARY_PATH", "/opt/x/lib"), ("PYTHONHOME", "/opt/x"), ("OWD", "/")]);
    assert_eq!(UserShell::of(env.clone(), &Launch::Plain), UserShell { vars: env.clone(), dir: None });
    assert_eq!(UserShell::of(env.clone(), &unbundled()), UserShell { vars: env, dir: None });
}

#[test]
fn a_mounted_appimage_leaves_its_bundle() {
    // As the runtime starts the window: on its mount, in the directory the user started the AppImage in.
    let env = vars(&[("PYTHONHOME", "/tmp/.mount_Octofl/usr/"), ("OWD", "/home/u/proj"), ("HOME", "/home/u")]);
    let shell = UserShell::of(env, &mounted());
    assert_eq!(shell, UserShell { vars: vars(&[("HOME", "/home/u")]), dir: Some("/home/u/proj".into()) });
}

#[test]
fn an_appimage_extracted_by_hand_leaves_its_bundle_too() {
    let env = vars(&[("PYTHONHOME", "/home/u/apps/squashfs-root/usr/"), ("PWD", "/u/p")]);
    let shell = UserShell::of(env, &extracted_by_hand());
    assert_eq!(shell, UserShell { vars: vars(&[("PWD", "/u/p")]), dir: Some("/u/p".into()) });
}

#[test]
fn an_appimage_its_runtime_extracted_leaves_its_bundle_too() {
    let env =
        vars(&[("PYTHONHOME", "/tmp/appimage_extracted_0123/usr/"), ("OWD", "/home/u/proj"), ("HOME", "/home/u")]);
    let shell = UserShell::of(env, &extracted_at_start());
    assert_eq!(shell, UserShell { vars: vars(&[("HOME", "/home/u")]), dir: Some("/home/u/proj".into()) });
}

#[test]
fn the_bundle_is_appdir_and_what_it_resolves_to() {
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.path().join("real/app/usr/lib")).expect("an AppDir");
    std::fs::write(dir.path().join("real/app/AppRun"), "").expect("a stand-in AppRun");
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link")).expect("a link");
    let (real, link) = (dir.path().join("real/app"), dir.path().join("link/app"));
    let real = real.canonicalize().expect("the AppDir resolves");
    // As AppRun.wrapped writes them: from /proc/self/exe, resolved; the GTK hook's from APPDIR, as it is.
    let path_list = format!("{}/usr/lib/:{}/usr/lib:", real.display(), link.display());
    let python_home = format!("{}/usr/", real.display());
    let env = vars(&[
        ("APPDIR", link.to_str().unwrap()),
        ("APPIMAGE", "/a.AppImage"),
        ("LD_LIBRARY_PATH", &path_list),
        ("PYTHONHOME", &python_home),
        ("HOME", "/home/u"),
    ]);
    assert_eq!(shell_of(env).vars, vars(&[("HOME", "/home/u")]));
    // A program named resolved is in the bundle APPDIR names through the link.
    let launch = Launch::of(None, Some(link.as_os_str()), Some(&real.join("usr/bin/x")), |_: &Path| false);
    assert!(matches!(launch, Launch::ExtractedByHand { .. }), "{launch:?}");
}

#[test]
fn under_an_appimage_the_directory_is_the_users() {
    let shell = shell_of(appimage(&[("PWD", "/home/u")]));
    assert_eq!(shell, UserShell { vars: vars(&[("PWD", "/home/u")]), dir: Some("/home/u/proj".into()) });
}

#[test]
fn under_an_extracted_appimage_the_directory_is_pwd() {
    let env = vars(&[("APPDIR", "/tmp/appimage_extracted_x"), ("APPIMAGE", "/a.AppImage"), ("PWD", "/home/u/proj")]);
    let shell = shell_of(env);
    assert_eq!(shell, UserShell { vars: vars(&[("PWD", "/home/u/proj")]), dir: Some("/home/u/proj".into()) });
}

#[test]
fn under_an_appimage_without_owd_or_pwd_the_directory_stays() {
    let env = vars(&[("APPDIR", "/tmp/.mount_x"), ("APPIMAGE", "/a.AppImage"), ("HOME", "/home/u")]);
    assert_eq!(shell_of(env), UserShell { vars: vars(&[("HOME", "/home/u")]), dir: None });
}

#[test]
fn each_path_list_loses_the_bundles_entries_and_keeps_the_users_in_order() {
    for name in APPIMAGE_PATH_LISTS {
        let mixed = "/tmp/.mount_x/usr/lib:/usr/local/lib:/tmp/.mount_x:/usr/lib::/tmp/.mount_xy/lib";
        let shell = shell_of(appimage(&[(name, mixed), ("HOME", "/home/u")]));
        // The empty entry is the user's: the current directory, in a PATH.
        let expected = vars(&[(name, "/usr/local/lib:/usr/lib::/tmp/.mount_xy/lib"), ("HOME", "/home/u")]);
        assert_eq!(shell.vars, expected, "{name}");
    }
}

#[test]
fn a_path_list_of_only_the_bundles_entries_is_unset() {
    for name in APPIMAGE_PATH_LISTS {
        // AppRun's prefixing of an unset variable leaves an empty entry at the end.
        let shell = shell_of(appimage(&[(name, "/tmp/.mount_x/usr/lib:/tmp/.mount_x/usr/lib64:")]));
        assert_eq!(shell.vars, vec![], "{name}");
    }
}

#[test]
fn a_path_list_keeps_the_users_value_as_it_was() {
    for name in APPIMAGE_PATH_LISTS {
        let shell = shell_of(appimage(&[(name, "/tmp/.mount_x/usr/lib/:/usr/lib::/lib:")]));
        assert_eq!(shell.vars, vars(&[(name, "/usr/lib::/lib:")]), "{name}");
    }
}

#[test]
fn the_gtk_hooks_system_data_dir_is_the_start_ups() {
    let hooked = "/tmp/.mount_x/usr/share/:/tmp/.mount_x/usr/share:/usr/share:";
    assert_eq!(shell_of(appimage(&[("XDG_DATA_DIRS", hooked)])).vars, vec![]);
    let users = "/tmp/.mount_x/usr/share/:/tmp/.mount_x/usr/share:/usr/share:/usr/share:/opt/share";
    assert_eq!(
        shell_of(appimage(&[("XDG_DATA_DIRS", users)])).vars,
        vars(&[("XDG_DATA_DIRS", "/usr/share:/opt/share")])
    );
    // Only XDG_DATA_DIRS gets the hook's entry.
    let other = shell_of(appimage(&[("LD_LIBRARY_PATH", "/tmp/.mount_x/usr/lib:/usr/share")]));
    assert_eq!(other.vars, vars(&[("LD_LIBRARY_PATH", "/usr/share")]));
}

#[test]
fn a_lone_process_serial_number_is_a_finder_launch() {
    assert!(is_finder_launch(&["-psn_0_12345".into()]));
    assert!(!is_finder_launch(&["-psn_0_12345".into(), "list".into()]));
    assert!(!is_finder_launch(&["list".into()]));
    assert!(!is_finder_launch(&[]));
}

#[test]
fn a_setting_in_the_bundle_is_unset_and_the_users_own_kept() {
    for name in APPIMAGE_PATHS {
        // The GTK hook writes `$APPDIR//usr/...`.
        for bundled in ["/tmp/.mount_x/usr", "/tmp/.mount_x//usr/lib", "/tmp/.mount_x"] {
            let shell = shell_of(appimage(&[(name, bundled)]));
            assert_eq!(shell.vars, vec![], "{name}={bundled}");
        }
        let shell = shell_of(appimage(&[(name, "/opt/python")]));
        assert_eq!(shell.vars, vars(&[(name, "/opt/python")]), "{name}");
    }
}

#[test]
fn what_only_the_appimage_sets_is_unset() {
    for name in APPIMAGE_ONLY {
        let shell = shell_of(appimage(&[(name, "Adwaita:dark"), ("HOME", "/home/u")]));
        assert_eq!(shell.vars, vars(&[("HOME", "/home/u")]), "{name}");
    }
}

/// Set for the process `the_process_takes_the_users_shell` starts: that run of the test stands in for the app,
/// enters a shell and execs into sh, which prints what it got. It changes the environment with another thread alive,
/// as `ENTERS_CLI`'s says is safe.
const ENTERS_SHELL: &str = "OCTOFLOW_UI_TEST_ENTERS_SHELL";

#[test]
fn the_process_takes_the_users_shell() {
    use std::os::unix::process::CommandExt;
    if std::env::var_os(ENTERS_SHELL).is_some() {
        let mut users = vars(&[("KEPT", "kept"), ("CHANGED", "the user's"), ("ADDED", "added")]);
        // By which the exec below finds sh.
        users.extend(std::env::var_os("PATH").map(|path| (OsString::from("PATH"), path)));
        UserShell { vars: users, dir: Some("/".into()) }.enter().expect("the shell entered");
        let print = "pwd; echo \"$KEPT,$CHANGED,$ADDED,${DROPPED-unset},${HOME-unset}\"";
        let e = Command::new("sh").args(["-c", print]).exec();
        panic!("cannot exec sh: {e}");
    }
    let out = Command::new(std::env::current_exe().expect("the test binary"))
        .args(["tests::the_process_takes_the_users_shell", "--exact"])
        .env(ENTERS_SHELL, "1")
        .env("KEPT", "kept")
        .env("CHANGED", "the bundle's")
        .env("DROPPED", "dropped")
        .env("HOME", "/home/u")
        .env_remove("ADDED")
        .output()
        .expect("the test binary runs");
    let printed = String::from_utf8_lossy(&out.stdout);
    assert!(printed.ends_with("/\nkept,the user's,added,unset,unset\n"), "{printed}");
}

/// Set for the process `serve_starts_its_runs_by_the_appimage_the_app_was_started_from` starts: that run of the test
/// stands in for an app started from its AppImage's mount, and enters the CLI. Entering changes the environment, which
/// is safe only while no other thread reads it: libtest runs the test on a thread of its own, named after it, and its
/// main thread meanwhile only waits for the result.
const ENTERS_CLI: &str = "OCTOFLOW_UI_TEST_ENTERS_CLI";

#[test]
fn serve_starts_its_runs_by_the_appimage_the_app_was_started_from() {
    let appimage = "/home/u/Octoflow.AppImage";
    if std::env::var_os(ENTERS_CLI).is_some() {
        let cli = Cli { argv: vec!["octoflow".into(), "serve".into()] };
        let exe = std::env::current_exe().expect("the test binary");
        let mount = exe.parent().expect("the test binary's directory").canonicalize().expect("its directory resolved");
        let argv = cli.enter(|dir: &Path| dir == mount).expect("the user's shell entered");
        assert_eq!(argv, ["octoflow", "serve", "--run-program", appimage].map(OsString::from));
        assert_eq!(std::env::var_os("APPIMAGE"), None, "the user's shell has no APPIMAGE");
        return;
    }
    // The test binary's own directory as the bundle, the AppImage's mount, which the predicate the child gives
    // `Cli::enter` takes for a FUSE mount's root.
    let exe = std::env::current_exe().expect("the test binary");
    let appdir = exe.parent().expect("the test binary's directory");
    let out = Command::new(&exe)
        .args(["tests::serve_starts_its_runs_by_the_appimage_the_app_was_started_from", "--exact"])
        .env(ENTERS_CLI, "1")
        .env("APPIMAGE", appimage)
        .env("APPDIR", appdir)
        .env("OWD", "/")
        .output()
        .expect("the test binary runs");
    let printed = String::from_utf8_lossy(&out.stdout);
    // A filter that matches no test, as after a rename, runs none and succeeds too.
    assert!(
        out.status.success() && printed.contains("test result: ok. 1 passed"),
        "{printed}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_directory_since_removed_is_refused_with_nothing_changed() {
    let gone = UserShell { vars: Vec::new(), dir: Some("/nonexistent/proj".into()) };
    assert_eq!(gone.enter(), Err("cannot start in /nonexistent/proj: it is not a directory".to_string()));
    assert!(std::env::vars_os().next().is_some(), "the environment was emptied");
}

#[test]
fn only_the_appimage_file_itself_is_the_runtime() {
    let dir = scratch_dir();
    let appimage = dir.path().join("x.AppImage");
    std::fs::write(&appimage, "").expect("a stand-in AppImage");
    assert!(is_appimage(Some(&appimage), Some(&appimage)));
    assert!(!is_appimage(Some(&appimage), Some(Path::new("/bin/sh"))), "a parent that is a shell");
    assert!(!is_appimage(None, Some(&appimage)), "no APPIMAGE");
    assert!(!is_appimage(Some(&appimage), None), "a parent whose executable cannot be read");
}

#[test]
fn the_appimage_named_through_a_link_is_the_runtime_too() {
    let dir = scratch_dir();
    let appimage = dir.path().join("x.AppImage");
    std::fs::write(&appimage, "").expect("a stand-in AppImage");
    let link = dir.path().join("link.AppImage");
    std::os::unix::fs::symlink(&appimage, &link).expect("a link to it");
    assert!(is_appimage(Some(&link), Some(&appimage)));
}

#[test]
#[cfg(target_os = "linux")]
fn the_death_signal_is_asked_for_only_under_the_appimage() {
    use nix::sys::prctl::{get_pdeathsig, set_pdeathsig};
    use nix::sys::signal::Signal;
    // This process's parent, the test runner, stands in for the runtime. The request armed below only sends this
    // process SIGTERM should the runner die first, and is withdrawn before the assertions.
    let runner = std::fs::read_link(format!("/proc/{}/exe", nix::unistd::getppid())).expect("the runner's exe");
    let dir = scratch_dir();
    let other = dir.path().join("x.AppImage");
    std::fs::write(&other, "").expect("a stand-in AppImage");
    stop_with_appimage_runtime(None).expect("no APPIMAGE");
    let without = get_pdeathsig();
    stop_with_appimage_runtime(Some(&other)).expect("another AppImage");
    let elsewhere = get_pdeathsig();
    stop_with_appimage_runtime(Some(&runner)).expect("the death signal set");
    let under = get_pdeathsig();
    set_pdeathsig(None).expect("the death signal withdrawn");
    assert_eq!(without.expect("the death signal read"), None, "no APPIMAGE");
    assert_eq!(elsewhere.expect("the death signal read"), None, "a parent that is not the AppImage");
    assert_eq!(under.expect("the death signal read"), Some(Signal::SIGTERM));
}

/// Set, to any value, for the process `a_cli_gets_sigterm_when_its_appimage_runtime_dies` starts: that process
/// stands in for the app.
#[cfg(target_os = "linux")]
const STAND_IN: &str = "OCTOFLOW_UI_TEST_STAND_IN";

/// Whether the process with this pid is running: it exists and is no zombie.
#[cfg(target_os = "linux")]
fn running(pid: u32) -> bool {
    // /proc/<pid>/stat: pid (comm) state …, comm holding no ')' here.
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    stat.rsplit_once(") ").is_some_and(|(_, rest)| !rest.starts_with('Z'))
}

#[test]
#[cfg(target_os = "linux")]
fn a_cli_gets_sigterm_when_its_appimage_runtime_dies() {
    use std::io::Read;
    use std::os::unix::process::CommandExt;
    // The stand-in for the app: a run of this test with STAND_IN set, whose parent is a shell named as the AppImage.
    // It asks for its signal and execs into sleep, which stands in for the CLI.
    if std::env::var_os(STAND_IN).is_some() {
        // Its APPIMAGE and no APPDIR: Unbundled, whose runtime the CLI stops with as Cli::enter asks.
        let launch = Launch::current(None, |_: &Path| false);
        stop_with_appimage_runtime(launch.runtime()).expect("the death signal set");
        let e = Command::new("sleep").arg("30").exec();
        panic!("cannot exec sleep: {e}");
    }
    let test = std::env::current_exe().expect("the test binary");
    // The runtime: a shell that starts the stand-in, prints its pid, and waits for its standard input to close. The
    // stand-in's output, where its test harness reports a failure, goes to this test's standard error.
    let mut runtime = Command::new("sh")
        .args(["-c", "\"$0\" \"$1\" --exact >&2 & echo $!; read _"])
        .arg(&test)
        .arg("tests::a_cli_gets_sigterm_when_its_appimage_runtime_dies")
        .env(STAND_IN, "1")
        .env("APPIMAGE", "/bin/sh")
        .env_remove("APPDIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("sh runs");
    let mut out = String::new();
    let mut stdout = runtime.stdout.take().expect("the runtime's output");
    let mut byte = [0u8];
    while stdout.read(&mut byte).expect("the runtime's output read") == 1 && byte[0] != b'\n' {
        out.push(byte[0] as char);
    }
    let cli: u32 = out.trim().parse().unwrap_or_else(|e| panic!("the stand-in's pid, not {out:?}: {e}"));
    // The kernel names the process sleep only once its exec is over, the CLI running. Until then the pid can read as
    // a zombie and then running again, an exec from a thread other than the main one (GitHub issue #650), which the
    // wait below would take for the CLI ending.
    let started = std::time::Instant::now();
    while std::fs::read_to_string(format!("/proc/{cli}/comm")).unwrap_or_default() != "sleep\n" {
        assert!(started.elapsed().as_secs() < 30, "the stand-in never became the CLI");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    drop(runtime.stdin.take());
    runtime.wait().expect("the runtime exits");
    let died = std::time::Instant::now();
    while running(cli) && died.elapsed().as_secs() < 2 {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let left = running(cli);
    if left {
        Command::new("kill").arg(cli.to_string()).status().expect("kill runs");
    }
    assert!(!left, "the CLI still runs 2 s after its runtime died");
}

/// Set, to the orchestrator's path, for the process `serve_ends_when_the_app_dies_unannounced` starts: that process
/// stands in for the app, starting the orchestrator's serve as its sidecar.
#[cfg(target_os = "linux")]
const SIDECAR_STAND_IN: &str = "OCTOFLOW_UI_TEST_SIDECAR_STAND_IN";

#[test]
#[cfg(target_os = "linux")]
fn serve_ends_when_the_app_dies_unannounced() {
    // The stand-in for the app: a run of this test with SIDECAR_STAND_IN set, which starts serve as its sidecar,
    // prints `serve <pid>`, and waits to be killed.
    if let Some(orchestrator) = std::env::var_os(SIDECAR_STAND_IN) {
        let sidecar = Sidecar::start(Path::new(&orchestrator), "tauri://localhost", None);
        let pid = sidecar.child.lock().unwrap().as_ref().map(Child::id);
        println!("serve {}", pid.expect("serve started"));
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    /// The stand-in, killed and waited for when dropped, so that a failure before the test kills it leaves it, and
    /// with it the serve it started, running no longer.
    struct StandIn(Child);
    impl Drop for StandIn {
        fn drop(&mut self) {
            // One already killed and waited for is gone, which is all this is for.
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let test = std::env::current_exe().expect("the test binary");
    let mut app = StandIn(
        Command::new(test)
            .args(["tests::serve_ends_when_the_app_dies_unannounced", "--exact", "--nocapture", "--test-threads=1"])
            .env(SIDECAR_STAND_IN, built_orchestrator())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the stand-in runs"),
    );
    // After libtest's own output, which puts the test's name on the pid's line.
    let out = BufReader::new(app.0.stdout.take().expect("the stand-in's output"));
    let mut lines = out.lines().map(|line| line.expect("the stand-in's output read"));
    let pid = |line: String| line.split_once("serve ").and_then(|(_, pid)| pid.parse().ok());
    let serve: u32 = lines.find_map(pid).expect("the stand-in prints serve's pid");
    // As at a crash, an OOM kill or a logout's SIGKILL: no RunEvent::Exit, so no Sidecar::stop.
    app.0.kill().expect("the stand-in killed");
    app.0.wait().expect("the stand-in waited for");
    let died = Instant::now();
    while running(serve) && died.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let left = running(serve);
    if left {
        Command::new("kill").args(["-9", &serve.to_string()]).status().expect("kill runs");
    }
    assert!(!left, "serve {serve} still runs 10 s after the app died");
}

#[test]
fn only_the_apps_own_pages_are_in_the_app() {
    let url = |s: &str| tauri::Url::parse(s).unwrap();
    assert!(in_app(&url("tauri://localhost/"), "tauri://localhost"));
    assert!(in_app(&url("tauri://localhost/index.html#run"), "tauri://localhost"));
    assert!(in_app(&url("http://localhost:1420/"), "http://localhost:1420"));
    assert!(in_app(&url("http://localhost/"), "http://localhost"));
    assert!(!in_app(&url("https://github.com/o/r/pull/1"), "tauri://localhost"));
    assert!(!in_app(&url("http://localhost:1421/"), "http://localhost:1420"));
    assert!(!in_app(&url("file:///etc/passwd"), "tauri://localhost"));
    assert!(!in_app(&url("tauri://localhost.evil.example/"), "tauri://localhost"));
}

/// The app as `run` builds it, on Tauri's mock runtime, and its main window, opened from tauri.conf.json as the app
/// opens it once it runs, for an install that does not update itself. The app is not run, so no sidecar starts: the
/// server command has no state to answer from.
fn mock_app() -> (tauri::App<tauri::test::MockRuntime>, tauri::WebviewWindow<tauri::test::MockRuntime>) {
    mock_app_of(tauri::generate_context!(), InstallKind::Other)
}

/// As mock_app, but the app built from context, for an install of kind.
fn mock_app_of(
    context: tauri::Context<tauri::test::MockRuntime>,
    kind: InstallKind,
) -> (tauri::App<tauri::test::MockRuntime>, tauri::WebviewWindow<tauri::test::MockRuntime>) {
    let app = app(tauri::test::mock_builder(), context, kind).expect("the app builds on the mock runtime");
    let main = app.config().app.windows.iter().find(|w| w.label == "main").expect("tauri.conf.json has a main window");
    let window = tauri::WebviewWindowBuilder::from_config(app.handle(), main)
        .and_then(|builder| builder.build())
        .expect("the main window opens on the mock runtime");
    (app, window)
}

/// What the app's page gets back from invoking command with body, from the page window shows.
fn invoke(
    window: &tauri::WebviewWindow<tauri::test::MockRuntime>,
    command: &str,
    body: serde_json::Value,
) -> Result<serde_json::Value, serde_json::Value> {
    let request = tauri::webview::InvokeRequest {
        cmd: command.into(),
        callback: tauri::ipc::CallbackFn(0),
        error: tauri::ipc::CallbackFn(1),
        url: window.url().expect("the window shows a page"),
        body: tauri::ipc::InvokeBody::Json(body),
        headers: Default::default(),
        invoke_key: tauri::test::INVOKE_KEY.to_string(),
    };
    tauri::test::get_ipc_response(window, request).map(|body| body.deserialize().expect("a JSON response"))
}

#[test]
fn a_development_build_s_pages_are_its_dev_servers() {
    // cargo builds the app without tauri's custom-protocol feature, as `tauri dev` does; only `tauri build` adds it.
    assert!(tauri::is_dev());
    let (app, window) = mock_app();
    assert_eq!(webview_origin(app.config()), "http://localhost:1420");
    assert_eq!(window.url().unwrap().origin().ascii_serialization(), "http://localhost:1420");
}

#[test]
fn a_build_without_a_dev_server_serves_its_pages_by_its_own_protocol() {
    let config = tauri::Config::default();
    assert_eq!(config.build.dev_url, None);
    assert_eq!(webview_origin(&config), "tauri://localhost");
}

#[test]
fn the_app_keeps_its_window_on_its_own_pages() {
    use tauri::plugin::Plugin;
    let (app, window) = mock_app();
    // The mock runtime runs no navigation hook when its webview navigates (its create_webview drops the pending
    // webview's navigation_handler), so the guard's hook is asked directly, of the app's window, and the app is asked
    // whether it holds a plugin of the guard's name.
    let mut guard = stay_in_app::<tauri::test::MockRuntime>();
    let url = |s: &str| tauri::Url::parse(s).unwrap();
    assert!(guard.on_navigation(window.as_ref(), &url("http://localhost:1420/index.html")));
    assert!(!guard.on_navigation(window.as_ref(), &url("https://github.com/o/r/pull/1")));
    assert!(!guard.on_navigation(window.as_ref(), &url("tauri://localhost/")));
    assert!(app.handle().remove_plugin(guard.name()), "the app has no {} plugin", guard.name());
}

#[test]
fn the_window_may_open_the_dialog_plugin_s_open_dialog_and_no_other() {
    let (_app, window) = mock_app();
    // Given no options, the open command refuses its arguments before it shows a dialog: an error that only a known
    // command the capability allows gets to.
    let refused = invoke(&window, "plugin:dialog|open", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.contains("missing required key options"), "{refused}");
    let refused = invoke(&window, "plugin:dialog|save", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.contains("not allowed"), "{refused}");
}

#[test]
fn the_window_may_draw_itself_in_each_theme_its_page_names() {
    let (_app, window) = mock_app();
    // As ui/src/theme.ts names them; the mock window keeps no theme, so what is checked is that the command is known,
    // allowed and takes each name. On Linux null reads the desktop's settings portal, and succeeds whether or not the
    // test's session has one.
    for theme in [serde_json::json!("light"), serde_json::json!("dark"), serde_json::Value::Null] {
        assert_eq!(invoke(&window, "draw_theme", serde_json::json!({ "theme": theme })), Ok(serde_json::Value::Null));
    }
}

#[test]
fn the_system_s_theme_is_dark_only_when_the_portal_prefers_dark() {
    // The settings portal's color-scheme: 0 no preference, 1 prefer dark, 2 prefer light.
    assert_eq!(theme_to_draw(None, || Ok(1)), Ok(tauri::Theme::Dark));
    assert_eq!(theme_to_draw(None, || Ok(2)), Ok(tauri::Theme::Light));
    assert_eq!(theme_to_draw(None, || Ok(0)), Ok(tauri::Theme::Light));
}

#[test]
fn a_fixed_theme_is_drawn_without_asking_the_portal() {
    for theme in [tauri::Theme::Light, tauri::Theme::Dark] {
        assert_eq!(theme_to_draw(Some(theme), || panic!("the portal is asked for a fixed theme")), Ok(theme));
    }
}

#[test]
fn the_system_s_theme_is_not_guessed_when_the_portal_cannot_be_read() {
    let unread = "the settings portal did not give its color-scheme: no portal".to_string();
    assert_eq!(theme_to_draw(None, || Err(unread.clone())), Err(unread));
}

#[cfg(target_os = "linux")]
#[test]
fn the_portal_s_color_scheme_is_read_however_many_variants_wrap_it() {
    use gtk::glib::{ToVariant, Variant};
    // Read's answer, `(v)` holding a `v` holding the number; ReadOne's, `(v)` holding the number.
    let read = Variant::tuple_from_iter([Variant::from_variant(&Variant::from_variant(&1u32.to_variant()))]);
    let read_one = Variant::tuple_from_iter([Variant::from_variant(&2u32.to_variant())]);
    assert_eq!(color_scheme_of(&read), Ok(1));
    assert_eq!(color_scheme_of(&read_one), Ok(2));
    let text = Variant::tuple_from_iter([Variant::from_variant(&"dark".to_variant())]);
    assert_eq!(color_scheme_of(&text), Err("the settings portal's color-scheme is 'dark', not a number".to_string()));
}

#[test]
fn the_window_s_ask_to_open_a_page_outside_is_refused_unless_https() {
    let (_app, window) = mock_app();
    let target = serde_json::json!({ "target": { "page": "http://example.com" } });
    let refused = serde_json::json!("only an https page opens outside the app, not http://example.com");
    assert_eq!(invoke(&window, "open_outside", target), Err(refused));
}

/// Serve each path of files with its bytes, as `200 OK` to a GET of it over plain HTTP on 127.0.0.1, any other as `404`,
/// to as many requests as come, from a thread that outlives the test; returns the server's address, `http://<host:port>`.
fn serve_files(files: Vec<(&'static str, Vec<u8>)>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port on 127.0.0.1");
    let address = format!("http://{}", listener.local_addr().expect("the listener's address"));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // A request's head, up to the blank line ending it; a GET has no body.
            let mut head = Vec::new();
            let mut byte = [0u8];
            while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|n| n == 1) {
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head);
            let path = head.split_whitespace().nth(1).unwrap_or_default();
            let (code_and_reason, body) = match files.iter().find(|(served, _)| *served == path) {
                Some((_, body)) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", &b""[..]),
            };
            let reply =
                format!("HTTP/1.1 {code_and_reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            // A client gone before the reply is the client's failure, which its test reports.
            let _ = stream.write_all(reply.as_bytes()).and_then(|()| stream.write_all(body));
        }
    });
    address
}

/// The app's context, tauri.conf.json's, with the updater fetching latest.json from endpoint, a plain HTTP address, as
/// a test's server has no certificate where tauri.conf.json's endpoint is https.
fn context_with_endpoint(endpoint: String) -> tauri::Context<tauri::test::MockRuntime> {
    let mut context: tauri::Context<tauri::test::MockRuntime> = tauri::generate_context!();
    let updater = context.config_mut().plugins.0.get_mut("updater").expect("tauri.conf.json configures the updater");
    updater["endpoints"] = serde_json::json!([endpoint]);
    updater["dangerousInsecureTransportProtocol"] = serde_json::json!(true);
    context
}

/// A `.sig` file's text as `tauri signer sign` writes it, base64 of a minisign signature, well formed and naming the key
/// of tauri.conf.json's public key (key ID F519D5E83361F720), but whose signatures are all zero bytes: a download
/// signed with it reaches the signature check and fails there.
const FORGED_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUldRZzkyRXo2TlVaOVFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzY1ODAwMDAwCWZpbGU6cGFja2FnZQpBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQT09Cg==";

/// The public key, as tauri.conf.json's `plugins.updater.pubkey` holds one, of a minisign key pair made for these tests
/// only, whose secret half signed the TEST_SIGNED_* signatures: an Ed25519 key from the seed
/// sha256("octoflow-ui test updater key"), key ID the first 8 bytes of sha256("key id"), written as minisign writes a
/// key, by a short Python script using the `cryptography` package.
const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDI5MzJFNjJFRUVFQjIyNTgKUldSWUl1dnVMdVl5S2NidGRTSzRzVXFvdm9Ddkg1eVR0ZXhqQU9sMlpteW1CTjlQSGZZVzBQRk4K";

/// `.sig` files' text, as `tauri signer sign` writes one, by TEST_PUBKEY's key over the bytes `not an AppImage`
/// (prehashed, minisign's `ED`), whose trusted comments, which their global signatures cover, read
/// `timestamp:1765800000\tfile:package` (no version, as Tauri CLI 2.12.4 writes them) and
/// `timestamp:1765800000\tfile:package\tversion:1.0.0`.
const TEST_SIGNED_WITHOUT_VERSION: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSWUl1dnVMdVl5S1VBRndqek1jSlV5Tk9xbkJhUkpJUjdjQnIzbk1IS0tGVDArbjJ5TVpTVkxZbTVZeW8vU0g3Vm9XN1gxS1loUHYxZndmQkhzM2NlbmVBclhRV21yMkFNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzY1ODAwMDAwCWZpbGU6cGFja2FnZQoxYk1KUU1pZGp0eWpraVEzNVZrYmxuanpmTE9pUWVuU2trNjhQRUxmWWFKaTlOL1E5QktML1JCRytyenE2ZmcreVB3ekpSN0d1RElxaWxSYlkwcXdEdz09Cg==";
const TEST_SIGNED_FOR_1_0_0: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSWUl1dnVMdVl5S1VBRndqek1jSlV5Tk9xbkJhUkpJUjdjQnIzbk1IS0tGVDArbjJ5TVpTVkxZbTVZeW8vU0g3Vm9XN1gxS1loUHYxZndmQkhzM2NlbmVBclhRV21yMkFNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzY1ODAwMDAwCWZpbGU6cGFja2FnZQl2ZXJzaW9uOjEuMC4wCjB6ajdhL0hudVNTeWFIbWRkUG1kODh4NDFPUlNWUTRkeUZVWG9QT3lna0FONWNLNkthekx3b2RPRXQ2bEh2L1laSWxTNTZWbXlmZXFnbG5LNHlITUNnPT0K";

/// The mock app with its updater on a server whose latest.json, as the release's `updater` job writes it, announces
/// version, with notes, and for each platform a test may run on a download, the bytes `not an AppImage`, under
/// signature; with pubkey, the updater checks signatures against it in place of tauri.conf.json's key. The app is an
/// AppImage's, which installs a release.
fn mock_app_announcing(
    version: &str,
    signature: &str,
    pubkey: Option<&str>,
) -> (tauri::App<tauri::test::MockRuntime>, tauri::WebviewWindow<tauri::test::MockRuntime>) {
    let package = format!("{}/package", serve_files(vec![("/package", b"not an AppImage".to_vec())]));
    let platform = serde_json::json!({ "url": package, "signature": signature });
    let manifest = serde_json::json!({
        "version": version,
        "notes": "Runs resume faster.",
        "pub_date": "2026-12-15T12:00:00Z",
        "platforms": { "linux-x86_64": platform, "linux-aarch64": platform, "darwin-aarch64": platform },
    });
    let server = serve_files(vec![("/latest.json", manifest.to_string().into_bytes())]);
    let mut context = context_with_endpoint(format!("{server}/latest.json"));
    if let Some(pubkey) = pubkey {
        let updater =
            context.config_mut().plugins.0.get_mut("updater").expect("tauri.conf.json configures the updater");
        updater["pubkey"] = serde_json::json!(pubkey);
    }
    mock_app_of(context, InstallKind::AppImage)
}

#[test]
fn no_update_is_offered_for_a_release_not_above_the_build_s_version() {
    // The test's build is a dev build, whose engine version is 0.0.0.
    assert_eq!(octoflow_engine::VERSION, "0.0.0");
    let (_app, window) = mock_app_announcing("0.0.0", FORGED_SIGNATURE, None);
    assert_eq!(invoke(&window, "check_update", serde_json::json!({})), Ok(serde_json::Value::Null));
    let refused = serde_json::json!("no newer release is offered now");
    assert_eq!(invoke(&window, "install_update", serde_json::json!({})), Err(refused));
}

#[test]
fn a_newer_release_is_offered_with_its_version_and_notes() {
    let (_app, window) = mock_app_announcing("9.9.9", FORGED_SIGNATURE, None);
    let offered = serde_json::json!({ "version": "9.9.9", "notes": "Runs resume faster." });
    assert_eq!(invoke(&window, "check_update", serde_json::json!({})), Ok(offered));
}

#[test]
fn the_window_is_told_whether_this_install_updates_itself() {
    for (kind, updates) in [(InstallKind::AppImage, true), (InstallKind::MacApp, true), (InstallKind::Other, false)] {
        let (_app, window) = mock_app_of(tauri::generate_context!(), kind);
        assert_eq!(
            invoke(&window, "updates_itself", serde_json::json!({})),
            Ok(serde_json::json!(updates)),
            "{kind:?}"
        );
    }
}

#[test]
fn an_install_that_does_not_update_itself_refuses_to_install_before_fetching_anything() {
    // The release's server is never reached: a port nothing listens on.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port");
    let context = context_with_endpoint(format!("http://{closed}/latest.json"));
    let (_app, window) = mock_app_of(context, InstallKind::Other);
    let refused = serde_json::json!("this install does not update itself: download the release from its page");
    assert_eq!(invoke(&window, "install_update", serde_json::json!({})), Err(refused));
}

#[test]
fn a_download_whose_signature_does_not_match_is_not_installed() {
    let (_app, window) = mock_app_announcing("9.9.9", FORGED_SIGNATURE, None);
    let refused = invoke(&window, "install_update", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.starts_with("\"cannot install v9.9.9: "), "{refused}");
    assert!(refused.to_lowercase().contains("signature"), "{refused}");
}

#[test]
fn the_app_requires_a_release_s_signature_to_name_its_version() {
    let (app, _window) = mock_app();
    assert_eq!(app.config().plugins.0["updater"]["requireSignedVersion"], serde_json::json!(true));
}

#[test]
fn a_download_whose_signature_names_no_version_is_not_installed() {
    let (_app, window) = mock_app_announcing("9.9.9", TEST_SIGNED_WITHOUT_VERSION, Some(TEST_PUBKEY));
    let refused = invoke(&window, "install_update", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.starts_with("\"cannot install v9.9.9: "), "{refused}");
    assert!(refused.contains("does not specify the version it was signed for"), "{refused}");
}

#[test]
fn a_download_signed_for_another_version_than_announced_is_not_installed() {
    // latest.json rewritten to announce 9.9.9 with an older release's genuinely signed download: a rollback.
    let (_app, window) = mock_app_announcing("9.9.9", TEST_SIGNED_FOR_1_0_0, Some(TEST_PUBKEY));
    let refused = invoke(&window, "install_update", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.starts_with("\"cannot install v9.9.9: "), "{refused}");
    assert!(refused.contains("signed for version 1.0.0 but the update endpoint announced version 9.9.9"), "{refused}");
}

/// tests/fixtures/updater: a download, its `.sig` and a public key, made by the release's `updater` job's own command
/// line (.github/workflows/macos-binary.yml, "Sign the updates"), Tauri CLI 2.12.4's
/// `tauri signer sign --app-version 9.9.9 octoflow-desktop-linux-x86_64.AppImage`, with a key pair made for this test
/// by `tauri signer generate` and then thrown away: never the release key. The download is the bytes `not an AppImage`,
/// what mock_app_announcing serves.
const RELEASE_SIGNED_DOWNLOAD: &[u8] =
    include_bytes!("../tests/fixtures/updater/octoflow-desktop-linux-x86_64.AppImage");
const RELEASE_SIGNED_FOR_9_9_9: &str =
    include_str!("../tests/fixtures/updater/octoflow-desktop-linux-x86_64.AppImage.sig");
const RELEASE_SIGNING_TEST_PUBKEY: &str = include_str!("../tests/fixtures/updater/test-key.pub");

/// The updater's own verdict, `Update::verify`, on the release-signed fixture download offered by a latest.json that
/// announces version, through the app's `updater` and its config (`requireSignedVersion` on) with the fixture's key.
fn verify_release_signed_download_announced_as(version: &str) -> Result<(), tauri_plugin_updater::Error> {
    let (app, _window) = mock_app_announcing(version, RELEASE_SIGNED_FOR_9_9_9, Some(RELEASE_SIGNING_TEST_PUBKEY));
    assert_eq!(app.config().plugins.0["updater"]["requireSignedVersion"], serde_json::json!(true));
    let checked = tauri::async_runtime::block_on(updater(app.handle(), UPDATE_STALL).expect("the updater").check());
    let update = checked.expect("the check").expect("a newer release offered");
    update.verify(RELEASE_SIGNED_DOWNLOAD)
}

#[test]
fn a_download_signed_as_the_release_job_signs_passes_for_its_version_only() {
    assert_eq!(RELEASE_SIGNED_DOWNLOAD, b"not an AppImage");
    verify_release_signed_download_announced_as("9.9.9").expect("the signed version verifies");
    let refused = verify_release_signed_download_announced_as("9.9.10").expect_err("another version is refused");
    assert!(
        matches!(&refused, tauri_plugin_updater::Error::SignedVersionMismatch { signed, announced }
            if signed == "9.9.9" && announced == "9.9.10"),
        "{refused}"
    );
}

#[test]
fn a_check_whose_server_stops_answering_fails_once_it_stalls() {
    // A server that takes the connection and never answers, as a stalled network leaves a download.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port on 127.0.0.1");
    let address = listener.local_addr().expect("the listener's address");
    std::thread::spawn(move || {
        // Each connection held open, unanswered, for as long as the test runs.
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
        }
    });
    let (app, _window) =
        mock_app_of(context_with_endpoint(format!("http://{address}/latest.json")), InstallKind::Other);
    // A second in place of the app's UPDATE_STALL, which check_update and install_update pass, so the test stays short.
    let stall = Duration::from_secs(1);
    let started = Instant::now();
    let checked = tauri::async_runtime::block_on(updater(app.handle(), stall).expect("the updater").check());
    assert!(checked.is_err(), "the check did not fail");
    let waited = started.elapsed();
    // Half of UPDATE_STALL tells the stall given from the app's own, and leaves a loaded machine seconds to spare.
    assert!(waited >= stall && waited < UPDATE_STALL / 2, "failed after {waited:?}");
}

#[test]
fn a_failed_check_says_why() {
    // A port nothing listens on: the server's, closed again.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port");
    let (_app, window) = mock_app_of(context_with_endpoint(format!("http://{closed}/latest.json")), InstallKind::Other);
    let refused = invoke(&window, "check_update", serde_json::json!({})).unwrap_err().to_string();
    assert!(refused.starts_with("\"cannot check for an update: "), "{refused}");
}

#[test]
fn the_window_may_call_none_of_the_updater_plugin_s_own_commands() {
    let (_app, window) = mock_app();
    for command in ["plugin:updater|check", "plugin:updater|download_and_install", "plugin:process|restart"] {
        let refused = invoke(&window, command, serde_json::json!({})).unwrap_err().to_string();
        assert!(refused.contains("not allowed") || refused.contains("not found"), "{command}: {refused}");
    }
}

#[test]
fn the_app_stops_its_sidecar_at_its_exit_and_not_before() {
    let dir = scratch_dir();
    let (app, _window) = mock_app();
    assert!(app.manage(fake_sidecar(dir.path(), "")), "the app built on the mock runtime has a sidecar already");
    let pid = app.state::<Sidecar>().child.lock().unwrap().as_ref().expect("a child").id();
    stop_sidecar_at_exit(app.handle(), RunEvent::Ready);
    assert!(exists(pid), "the sidecar {pid} was stopped before the exit");
    stop_sidecar_at_exit(app.handle(), RunEvent::Exit);
    assert!(!exists(pid), "the sidecar {pid} is still there");
}

/// Set for the process `an_appimage_s_window_unsets_the_gtk_hook_s_theme_before_starting_gtk` starts: that run of
/// the test stands in for the window's process started from an AppImage's mount, and replaces the GTK hook's theme,
/// changing the environment as `ENTERS_CLI`'s says is safe.
#[cfg(target_os = "linux")]
const REPLACES_GTK_THEME: &str = "OCTOFLOW_UI_TEST_REPLACES_GTK_THEME";

#[test]
#[cfg(target_os = "linux")]
fn an_appimage_s_window_unsets_the_gtk_hook_s_theme_before_starting_gtk() {
    // The test binary's own directory as the bundle, the AppImage's mount, as in
    // serve_starts_its_runs_by_the_appimage_the_app_was_started_from.
    let exe = std::env::current_exe().expect("the test binary");
    let appdir = exe.parent().expect("the test binary's directory");
    if std::env::var_os(REPLACES_GTK_THEME).is_some() {
        let mount = appdir.canonicalize().expect("its directory resolved");
        replace_appimage_gtk_theme(|dir: &Path| dir == mount);
        assert_eq!(std::env::var_os("GTK_THEME"), None, "the hook's GTK_THEME is still set");
        return;
    }
    // This process, no AppImage's, is left alone: the environment, which it only reads then, and GTK.
    let before = std::env::var_os("GTK_THEME");
    replace_appimage_gtk_theme(|_: &Path| false);
    assert_eq!(std::env::var_os("GTK_THEME"), before);
    assert!(!gtk::is_initialized(), "GTK was started outside an AppImage");
    let out = Command::new(&exe)
        .args(["tests::an_appimage_s_window_unsets_the_gtk_hook_s_theme_before_starting_gtk", "--exact", "--nocapture"])
        .env(REPLACES_GTK_THEME, "1")
        .env("APPIMAGE", APPIMAGE)
        .env("APPDIR", appdir)
        .env("GTK_THEME", "Adwaita:dark")
        .env_remove("APPIMAGE_GTK_THEME")
        // With no display GTK cannot start, whatever machine runs the test: the window's process says so and runs on.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .expect("the test binary runs");
    let (printed, said) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    // A filter that matches no test, as after a rename, runs none and succeeds too.
    assert!(out.status.success() && printed.contains("test result: ok. 1 passed"), "{printed}{said}");
    assert!(said.contains("octoflow: cannot start GTK to draw the window in Adwaita"), "{said}");
}
