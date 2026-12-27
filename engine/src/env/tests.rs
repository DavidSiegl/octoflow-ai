use super::*;

fn from(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let pairs: Vec<(String, String)> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    move |name| pairs.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

#[test]
fn path_follows_xdg_config_home() {
    let env = from(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")]);
    let config = ConfigDir::for_env(&env, &|| None);
    assert_eq!(config.path(), format!("/xdg/{CONFIG_DIR_NAME}"));
    assert_eq!(config.setup_checked_path(), format!("/xdg/{CONFIG_DIR_NAME}/setup-checked-acp"));
    let env = from(&[("XDG_CONFIG_HOME", "relative"), ("HOME", "/home/u/")]);
    let config = ConfigDir::for_env(&env, &|| None);
    assert_eq!(config.path(), format!("/home/u/.config/{CONFIG_DIR_NAME}"));
    assert_eq!(config.prompts_dir(), format!("/home/u/.config/{CONFIG_DIR_NAME}/prompts"));
    assert_eq!(config.workflows_dir(), format!("/home/u/.config/{CONFIG_DIR_NAME}/workflows"));
    assert_eq!(config.setup_checked_path(), format!("/home/u/.config/{CONFIG_DIR_NAME}/setup-checked-acp"));
    assert_eq!(ConfigDir::for_env(&from(&[]), &|| None).path(), format!("~/.config/{CONFIG_DIR_NAME}"));
    // Without HOME, the user's home from /etc/passwd, as os.path.expanduser takes it.
    assert_eq!(
        ConfigDir::for_env(&from(&[]), &|| Some("/home/p".into())).path(),
        format!("/home/p/.config/{CONFIG_DIR_NAME}")
    );
    let passwd = "root:x:0:0:root:/root:/bin/sh\nbad line\nu:x:1001:1001::/home/u:/bin/sh\n";
    assert_eq!(home_of(passwd, "1001").as_deref(), Some("/home/u"));
    assert_eq!(home_of(passwd, "7"), None);
    assert!(passwd_home().is_some_and(|home| home.starts_with('/')));
    assert_eq!(ConfigDir::at("/").prompts_dir(), "/prompts");
    assert!(ConfigDir::from_env().path().ends_with(&format!("/{CONFIG_DIR_NAME}")));
}

#[test]
fn child_processes_get_no_pathspec_switches_and_no_other_repository_and_read_commits_as_made() {
    let vars = GIT_PATHSPEC_ENV
        .iter()
        .chain(&GIT_REPOSITORY_ENV)
        .map(|k| (*k, "1"))
        .chain([("GIT_NO_REPLACE_OBJECTS", "0"), ("KEEP_ME", "1"), ("PATH", "/usr/bin")])
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
    let kept = child_env_of(vars);
    assert_eq!(
        kept,
        [("KEEP_ME", "1"), ("PATH", "/usr/bin"), ("GIT_NO_REPLACE_OBJECTS", "1")].map(|(k, v)| (k.into(), v.into()))
    );
    assert!(child_env().iter().all(|(k, _)| !GIT_PATHSPEC_ENV.iter().chain(&GIT_REPOSITORY_ENV).any(|c| k == c)));
}

/// Which of git's own list are handed on, GIT_REPOSITORY_ENV's doc says.
#[test]
fn a_child_process_gets_no_variable_git_calls_local_to_a_repository_but_its_settings() {
    let out = std::process::Command::new("git").args(["rev-parse", "--local-env-vars"]).output().unwrap();
    let listed = String::from_utf8(out.stdout).unwrap();
    let settings = ["GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT"];
    let (set_by_us, _) = COMMITS_AS_MADE;
    for name in listed.lines().filter(|name| !settings.contains(name) && *name != set_by_us) {
        assert!(GIT_REPOSITORY_ENV.contains(&name), "{name}");
    }
}
