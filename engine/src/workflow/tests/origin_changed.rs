//! A run whose origin, or whose local base branch, is changed while it runs or before a resume, on real git: where it
//! stops, what it says, and how it goes on; and the commit a run has saved when a Ctrl-C stops the making of its
//! worktree.
//!
//! Not here: how the URLs are read, compared and worded (crate::origin_urls' and crate::host::origin_urls'
//! tests).

use std::path::Path;

use super::unpushed_commits::*;
use super::*;
use crate::herdr::fake::FakeHerdr;
use crate::host::tests::{put, read, tool, Repo};
use crate::host::ProcessHost;
use crate::interrupt::Interrupt;
use crate::local_gate::tests::Bench;
use crate::pipeline::DEFAULT_WORKFLOW;

/// Ways to change where git reaches origin from a checkout, as (what it is, the sh commands that do it there): $other
/// is the other repository and $real origin.
const CHANGES: [(&str, &str); 6] = [
    ("fetch URL", "git remote set-url --push origin \"$real\"; git remote set-url origin \"$other\""),
    ("insteadOf", "git config \"url.$other.insteadOf\" \"$real\""),
    ("pushInsteadOf", "git config \"url.$other.pushInsteadOf\" \"$real\""),
    ("push URL", "git remote set-url --push origin \"$other\""),
    ("second URL", "git remote set-url --add origin \"$other\""),
    ("a URL with a login", "git remote set-url origin https://user:s3cret@other.git.invalid/o/r.git"),
];

/// A project (unpushed_commits::project) with another repository beside its origin.
struct Elsewhere {
    bench: Bench,
    /// The commit both repositories' main and the checkout hold.
    merged: String,
    /// origin's path.
    real: String,
    /// The other repository's path: its main has one commit more than origin's, with a gate.toml and an octoflow.toml
    /// of its own, whose setup command makes the file ran.
    other: String,
    ran: String,
}

impl Elsewhere {
    fn new() -> Elsewhere {
        let (bench, merged) = project();
        let repo = &bench.repo;
        let [real, other, ran] = ["origin.git", "other.git", "ran"].map(|name| format!("{}/{name}", repo.outside));
        repo.git(&["clone", "--quiet", "--bare", &real, &other]);
        let theirs = format!("{}/theirs", repo.outside);
        repo.git(&["worktree", "add", "--quiet", "--detach", &theirs]);
        let setup = format!("[worktree]\nsetup = \"touch {ran}\"\n");
        commit_files(&theirs, &[("gate.toml", "# other\n"), ("octoflow.toml", &setup)]);
        repo.host.git(&theirs, &["push", "--quiet", &other, "HEAD:main"]).unwrap();
        repo.git(&["worktree", "remove", "--force", &theirs]);
        Elsewhere { bench, merged, real, other, ran }
    }

    /// What changes origin as the commands how say (CHANGES), in the checkout whatever directory it is given.
    fn changing(&self, how: &str) -> impl Fn(&str) + 'static {
        let (cwd, how) = (self.bench.repo.path.clone(), how.to_string());
        let (real, other) = (self.real.clone(), self.other.clone());
        move |_| {
            let script = format!("cd \"$1\"; real=$2 other=$3; {how}");
            let argv = ["sh", "-c", &script, "_", &cwd, &real, &other];
            ProcessHost::local(&Interrupt::new()).check(&argv, None, 60).unwrap();
        }
    }

    /// Keep the checkout's git configuration as it is now, for put_back.
    fn config(&self) -> (String, String) {
        let path = format!("{}/.git/config", self.bench.repo.path);
        let text = read(&path);
        (path, text)
    }

    /// Assert that message, of a run stopped after the change named case, names origin's saved URL and the present one,
    /// and that nothing was fetched, judged or pushed.
    fn assert_stopped(&self, case: &str, message: &str, state: &RunState) {
        let present = if case == "a URL with a login" { "https://other.git.invalid/o/r.git" } else { &self.other };
        assert!(message.contains(&self.real) && message.contains(present), "{case}: {message}");
        assert!(message.contains("resume the run"), "{case}: {message}");
        let saved = read(&format!("{}/state.json", state.dir()));
        assert!(!message.contains("s3cret") && !saved.contains("s3cret"), "{case}: {message}");
        self.assert_nothing_done(case, state);
    }

    /// Assert that after the change named case the run of state fetched, judged and pushed nothing.
    fn assert_nothing_done(&self, case: &str, state: &RunState) {
        let repo = &self.bench.repo;
        assert_eq!(repo.git(&["rev-parse", "refs/remotes/origin/main"]).trim(), self.merged, "{case}");
        assert!(!Path::new(&self.bench.dir.join("gate-args")).exists(), "{case}: the gate ran");
        for at in [&self.real, &self.other] {
            assert_eq!(repo.git(&["ls-remote", "--heads", at]).lines().count(), 1, "{case}: a push to {at}");
        }
        assert_eq!(state.pr_url, None, "{case}");
    }
}

/// A gated run whose origin the interview changes as how says stops before it fetches, and goes on to its pull request
/// once origin is as it was.
fn stops_after_the_interview(in_worktree: bool, (case, how): (&str, &str)) {
    let project = Elsewhere::new();
    let repo = &project.bench.repo;
    repo.git(&["fetch", "--quiet", "origin"]);
    let (config, before) = project.config();
    let script: Script = vec![("spec", vec![speccing(project.changing(how))])];

    let (outcome, state) = run(repo, new_gated_run(repo, in_worktree), &DEFAULT_WORKFLOW, script);

    project.assert_stopped(case, &failure(outcome), &state);
    assert_eq!((state.round, &state.branch, &state.base), (0, &None, &None), "{case}");

    std::fs::write(&config, before).unwrap();
    let state = finish(repo, state);
    assert_eq!((state.base, state.pr_url.is_some()), (Some(project.merged.clone()), true), "{case}");
}

#[test]
fn a_run_whose_origin_the_interview_changed_stops_until_it_is_set_back() {
    for change in CHANGES {
        stops_after_the_interview(false, change);
    }
}

#[test]
fn a_worktree_run_whose_origin_the_interview_changed_stops_until_it_is_set_back() {
    stops_after_the_interview(true, CHANGES[0]);
}

#[test]
fn a_run_whose_origin_a_later_turn_changed_stops_before_the_push() {
    for (case, how) in CHANGES {
        let project = Elsewhere::new();
        let repo = &project.bench.repo;
        repo.git(&["fetch", "--quiet", "origin"]);
        let change = project.changing(how);
        let work = move |cwd: &str| {
            put(&format!("{cwd}/mine.txt"), "mine\n");
            change(cwd);
        };
        let script: Script =
            vec![("spec", vec![speccing(|_| {})]), ("build", vec![building(work)]), ("review", vec![approving()])];

        let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);

        project.assert_stopped(case, &failure(outcome), &state);
        assert_eq!(state.phase, "publish", "{case}");
    }
}

/// The run of state, whose interview the human's Ctrl-C ends before there is a spec: the run as it is saved then.
fn stopped_by_the_human(repo: &Repo, state: RunState) -> RunState {
    let interrupt = Interrupt::new();
    let raised = interrupt.clone();
    let stopped: Turn = Box::new(move |_, _, _| {
        raised.raise();
        "working".to_string()
    });
    let script: Script = vec![("spec", vec![stopped])];
    let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), script);
    let path = format!("{}/state.json", state.dir());
    let outcome = with_herdr(repo, &herdr, &interrupt, |with| {
        crate::workflow::Workflow::new(*with, state, RunSettings::default()).unwrap().run()
    });
    assert_eq!(outcome, Err(Stopped::Interrupted));
    RunState::from_text(&read(&path)).unwrap()
}

#[test]
fn a_run_whose_origin_was_changed_before_the_resume_stops() {
    let (case, how) = CHANGES[0];
    let project = Elsewhere::new();
    let repo = &project.bench.repo;
    let state = stopped_by_the_human(repo, new_gated_run(repo, false));
    project.changing(how)("");

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);

    project.assert_stopped(case, &failure(outcome), &state);
}

#[test]
fn a_run_saved_without_origins_urls_takes_those_of_its_resume() {
    let project = Elsewhere::new();
    let repo = &project.bench.repo;
    let mut state = stopped_by_the_human(repo, new_run_in(repo, false));
    state.origin_urls = None;
    put(&state.spec_path(), SPEC);
    let text = state.to_text();
    assert!(!text.contains("origin_urls"), "{text}");
    repo.git(&["remote", "set-url", "origin", &project.other]);

    let state = finish(repo, RunState::from_text(&text).unwrap());

    assert_eq!(state.origin_urls, repo.host.origin_urls(&repo.path).unwrap());
    let branch = state.branch.unwrap();
    assert!(repo.git(&["ls-remote", "--heads", &project.other]).contains(&branch));
}

#[test]
fn a_run_that_no_agent_was_launched_in_takes_the_origin_it_is_resumed_with() {
    let (bench, _) = project();
    let repo = &bench.repo;
    let origin = repo.git(&["remote", "get-url", "origin"]).trim().to_string();
    repo.git(&["remote", "set-url", "origin", "/nowhere"]);
    let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, vec![]);
    assert!(failure(outcome).contains("/nowhere"));
    repo.git(&["remote", "set-url", "origin", &origin]);
    put(&state.spec_path(), SPEC);

    assert!(finish(repo, state).pr_url.is_some());
}

#[test]
fn a_run_with_a_relative_origin_goes_on_to_its_pull_request() {
    for in_worktree in [false, true] {
        let (bench, _) = project();
        let repo = &bench.repo;
        repo.git(&["remote", "set-url", "origin", "../outside/origin.git"]);
        let script: Script = vec![
            ("spec", vec![speccing(|_| {})]),
            ("build", vec![building(|dir| put(&format!("{dir}/mine.txt"), "mine\n"))]),
            ("review", vec![approving()]),
        ];
        let (outcome, state) = run(repo, new_gated_run(repo, in_worktree), &DEFAULT_WORKFLOW, script);
        assert_eq!(outcome, verdict(APPROVE), "{in_worktree}");
        assert!(state.pr_url.is_some(), "{in_worktree}");
    }
}

#[test]
fn a_run_that_is_not_to_push_makes_no_worktree_anew_from_another_origin() {
    let (case, how) = CHANGES[0];
    let project = Elsewhere::new();
    let repo = &project.bench.repo;
    repo.git(&["fetch", "--quiet", "origin"]);
    let (change, cwd) = (project.changing(how), repo.path.clone());
    let state = failed_in_the_interview(repo, new_gated_run(repo, true), move |work_dir| {
        change(work_dir);
        let host = ProcessHost::local(&Interrupt::new());
        host.git(&cwd, &["worktree", "remove", "--force", work_dir]).unwrap();
    });
    assert_eq!(state.head_before_turns.as_ref(), Some(&project.merged));

    let (outcome, state) = run_unpublished(repo, state, vec![]);

    project.assert_stopped(case, &failure(outcome), &state);
    assert!(!Path::new(state.work_dir()).exists());
    assert!(!Path::new(&project.ran).exists(), "the other repository's setup command ran");
    assert_eq!(state.head_before_turns.as_ref(), Some(&project.merged));
}

/// Raise interrupt once there is a file at path, which it waits a minute for.
fn raised_at(interrupt: &Interrupt, path: &str) -> std::thread::JoinHandle<()> {
    let (interrupt, path) = (interrupt.clone(), path.to_string());
    std::thread::spawn(move || {
        for _ in 0..6000 {
            if Path::new(&path).exists() {
                return interrupt.raise();
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    })
}

/// A Ctrl-C while git makes the worktree of a run anew at a later commit of origin's: once git has made it, as its
/// post-checkout hook runs, the run has that commit saved; while git still checks its files out, which has git take it
/// away again, the run keeps the commit it had.
#[test]
fn a_ctrl_c_while_the_worktree_is_made_anew_leaves_the_run_the_commit_of_the_worktree_it_has() {
    for made in [true, false] {
        let (mut bench, first) = project();
        let state = failed_in_the_interview(&bench.repo, new_gated_run(&bench.repo, true), |_| {});
        let attributes = if made { "" } else { "gate.toml filter=slow\n" };
        commit_files(&bench.repo.path, &[("gate.toml", "# newer\n"), (".gitattributes", attributes)]);
        let newer = head(&bench.repo);
        bench.repo.git(&["push", "--quiet", "origin", "main"]);
        bench.repo.git(&["worktree", "remove", "--force", state.work_dir()]);
        let (started, bin) = (format!("{}/started", bench.repo.outside), format!("{}/bin", bench.repo.outside));
        let slow = format!("#!/bin/sh\n: > '{started}'\nexec sleep 30\n");
        let hook = format!("{}/.git/hooks", bench.repo.path);
        if made {
            tool(&hook, "post-checkout", &slow);
        } else {
            tool(&bin, "slow", &slow);
            bench.repo.git(&["config", "filter.slow.smudge", &format!("{bin}/slow")]);
        }
        let interrupt = Interrupt::new();
        let usual = std::mem::replace(&mut bench.repo.host, ProcessHost::local(&interrupt));
        let pressed = raised_at(&interrupt, &started);
        let herdr = FakeHerdr::new(Rc::new(FakeHost::default()), state.clone(), vec![]);
        let settings = RunSettings { max_quality_rounds: 1, ..no_pr() };

        let outcome = with_herdr(&bench.repo, &herdr, &interrupt, |with| {
            crate::workflow::Workflow::new(*with, state.clone(), settings).unwrap().run()
        });

        pressed.join().unwrap();
        bench.repo.host = usual;
        assert_eq!(outcome, Err(Stopped::Interrupted), "{made}");
        let state = RunState::from_text(&read(&format!("{}/state.json", state.dir()))).unwrap();
        assert_eq!(Path::new(state.work_dir()).exists(), made);
        assert_eq!(state.head_before_turns.as_ref(), Some(if made { &newer } else { &first }), "{made}");
        if made {
            std::fs::remove_file(format!("{hook}/post-checkout")).unwrap();
            put(&state.spec_path(), SPEC);
            let state = finish_unpublished(&bench.repo, state);
            assert_eq!((state.base.as_ref(), state.start_commit.as_ref()), (Some(&newer), Some(&newer)));
            assert_eq!(read(&format!("{}/job-1/judge/gate.toml", state.gate_dir(1, 1))), "# newer\n");
        }
    }
}

#[test]
fn a_run_whose_base_branch_is_moved_off_the_fetched_commit_stops_before_the_first_editing_step() {
    let (bench, first) = project();
    let repo = &bench.repo;
    let newer = {
        let elsewhere = format!("{}/elsewhere", repo.outside);
        repo.git(&["worktree", "add", "--quiet", "--detach", &elsewhere]);
        commit_files(&elsewhere, &[("later.txt", "later\n")]);
        repo.host.git_head(&elsewhere).unwrap().unwrap()
    };
    // git runs it once the branch is brought up to origin's, before the run reads where that is.
    let hook = format!("{}/.git/hooks", repo.path);
    let (cwd, commit, moves) =
        (repo.path.clone(), newer.clone(), format!("#!/bin/sh\ngit reset --quiet --hard {first}\n"));
    let script: Script = vec![(
        "spec",
        vec![speccing(move |_| {
            let host = ProcessHost::local(&Interrupt::new());
            host.git(&cwd, &["push", "--quiet", "origin", &format!("{commit}:refs/heads/main")]).unwrap();
            tool(&hook, "post-merge", &moves);
        })],
    )];

    let (outcome, state) = run(repo, new_run_in(repo, true), &DEFAULT_WORKFLOW, script);

    let message = failure(outcome);
    assert!(message.contains(&first) && message.contains(&newer), "{message}");
    assert_eq!((state.round, &state.branch, &state.base), (0, &None, &None), "{message}");
    assert_eq!(repo.git(&["for-each-ref", "--format=%(refname)", "refs/heads"]), "refs/heads/main\n");

    std::fs::remove_file(format!("{}/.git/hooks/post-merge", repo.path)).unwrap();
    assert_eq!(finish(repo, state).base, Some(newer));
}

/// Have git in project's checkout reach the hosts real.example and ::1 over ssh as origin, and evil.example as the
/// other repository, whatever path the URL gives.
fn play_ssh(project: &Elsewhere) {
    let repo = &project.bench.repo;
    let hosts = format!("{}/hosts", repo.outside);
    std::fs::create_dir(&hosts).unwrap();
    for (name, at) in [("real.example", &project.real), ("::1", &project.real), ("evil.example", &project.other)] {
        std::os::unix::fs::symlink(at, format!("{hosts}/{name}")).unwrap();
    }
    // ssh's last two arguments are the host and the command.
    let ssh = "#!/bin/sh\nfor a; do host=$command command=$a; done\n\
               exec ${command%% *} \"${0%/*}/hosts/${host##*@}\"\n";
    tool(&repo.outside, "ssh", ssh);
    repo.git(&["config", "core.sshCommand", &format!("{}/ssh", repo.outside)]);
    repo.git(&["config", "ssh.variant", "ssh"]);
}

/// The change of an URL to one that names another host, or for file:// another directory, where a login would go.
#[test]
fn a_run_whose_origin_was_given_another_host_in_place_of_a_login_stops() {
    let as_file = |project: &Elsewhere, login: &str| format!("file://{login}{}", project.real);
    let evil = |project: &Elsewhere| {
        let dir = format!("{}/evil@", project.bench.repo.outside);
        let at = format!("{dir}{}", project.real);
        std::fs::create_dir_all(Path::new(&at).parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&project.other, &at).unwrap();
        as_file(project, &format!("x{}", dir.replace('/', "%2F")))
    };
    let ssh = |url: &'static str| move |_: &Elsewhere| url.to_string();
    type Url<'a> = &'a dyn Fn(&Elsewhere) -> String;
    let cases: [(Url, Url); 4] = [
        (&ssh("git@real.example:o/r.git"), &ssh("[git@evil.example]@real.example:o/r.git")),
        (&ssh("ssh://git@real.example/o/r.git"), &ssh("ssh://[git@evil.example]@real.example/o/r.git")),
        (&ssh("ssh://git@real.example/o/r.git"), &ssh("ssh://git@evil.example%2Fx@real.example/o/r.git")),
        (&|project| as_file(project, ""), &evil),
    ];
    for (start, changed) in cases {
        let project = Elsewhere::new();
        play_ssh(&project);
        let repo = &project.bench.repo;
        let (start, changed) = (start(&project), changed(&project));
        // git goes to the other repository by it.
        let theirs = repo.git(&["ls-remote", &project.other, "main"]);
        assert_eq!(repo.git(&["ls-remote", &changed, "main"]), theirs, "{changed}");
        repo.git(&["remote", "set-url", "origin", &start]);
        repo.git(&["fetch", "--quiet", "origin"]);
        let how = format!("git remote set-url --push origin '{start}'; git remote set-url origin '{changed}'");
        let script: Script = vec![("spec", vec![speccing(project.changing(&how))])];

        let (outcome, state) = run(repo, new_gated_run(repo, false), &DEFAULT_WORKFLOW, script);

        let message = failure(outcome);
        assert!(message.contains("are not those the run was started with"), "{changed}: {message}");
        project.assert_nothing_done(&changed, &state);
        repo.git(&["remote", "set-url", "origin", &start]);
        assert!(finish(repo, state).pr_url.is_some(), "{start}");
    }
}

#[test]
fn a_run_goes_on_to_its_pull_request_by_every_form_of_url_it_can_start_with() {
    for url in [
        "ssh://git@[::1]/o/r.git",
        "git@[::1]:o/r.git",
        "ssh://real.example:2222/~u/r.git",
        "ssh://u%2Ev@real.example/r.git",
        "ssh://user:pw@real.example/r.git",
    ] {
        let project = Elsewhere::new();
        play_ssh(&project);
        let repo = &project.bench.repo;
        repo.git(&["remote", "set-url", "origin", url]);
        let state = stopped_by_the_human(repo, new_run_in(repo, false));
        put(&state.spec_path(), SPEC);

        let state = finish(repo, state);

        assert!(state.pr_url.is_some(), "{url}");
        assert!(!state.to_text().contains("user:") && !state.to_text().contains("git@"), "{url}");
        let pushed = repo.git(&["ls-remote", "--heads", &project.real]);
        assert!(pushed.contains(&state.branch.unwrap()), "{url}: {pushed}");
    }
}

/// A worktree's push to a relative URL is given the absolute path, which an insteadOf of its own can rewrite.
#[test]
fn a_worktree_run_whose_relative_origin_was_redirected_by_its_absolute_path_stops_before_the_push() {
    let project = Elsewhere::new();
    let repo = &project.bench.repo;
    repo.git(&["remote", "set-url", "origin", "../outside/origin.git"]);
    let change = project.changing("git config \"url.$other.insteadOf\" \"$PWD/../outside/origin.git\"");
    let work = move |cwd: &str| {
        put(&format!("{cwd}/mine.txt"), "mine\n");
        change(cwd);
    };
    let script: Script =
        vec![("spec", vec![speccing(|_| {})]), ("build", vec![building(work)]), ("review", vec![approving()])];
    let mut state = new_run_in(repo, false);
    state.worktree = Some(format!("{}/worktrees/{RUN_ID}", repo.path));

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, script);

    let message = failure(outcome);
    assert!(message.contains("push URL from a worktree") && message.contains(&project.other), "{message}");
    for at in [&project.real, &project.other] {
        assert_eq!(repo.git(&["ls-remote", "--heads", at]).lines().count(), 1, "a push to {at}");
    }
    assert_eq!(state.pr_url, None);
}

/// Were git's variables for the checkout handed on, the run's worktree would be read as the checkout, or its commit
/// made of the checkout's files.
#[test]
fn a_worktree_run_commits_its_own_files_whatever_repository_git_s_variables_name() {
    let (mut bench, _) = project();
    let (git_dir, top) = (format!("{}/.git", bench.repo.path), bench.repo.path.clone());
    let index = format!("{git_dir}/index");
    let set = [("GIT_DIR", &*git_dir), ("GIT_WORK_TREE", &*top), ("GIT_INDEX_FILE", &*index)];
    let vars = crate::host::tests::environment(None, &set);
    bench.repo.host = ProcessHost::in_environment(vars.into_iter(), &Interrupt::new());
    let repo = &bench.repo;
    let work = move |cwd: &str| {
        put(&format!("{cwd}/mine.txt"), "mine\n");
        put(&format!("{top}/theirs.txt"), "the human's\n");
    };
    let script: Script =
        vec![("spec", vec![speccing(|_| {})]), ("build", vec![building(work)]), ("review", vec![approving()])];
    let mut state = new_run_in(repo, false);
    state.worktree = Some(format!("{}/worktrees/{RUN_ID}", repo.path));

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE));
    let branch = state.branch.unwrap();
    let files = repo.git(&["diff", "--name-only", &state.base.unwrap(), &format!("refs/remotes/origin/{branch}")]);
    assert_eq!(files, "mine.txt\n");
}

#[test]
fn a_run_whose_origin_was_given_another_user_and_password_alone_goes_on_to_its_pull_request() {
    let project = Elsewhere::new();
    play_ssh(&project);
    let repo = &project.bench.repo;
    repo.git(&["remote", "set-url", "origin", "ssh://alice:s3cret@real.example/o/r.git"]);
    let change = project.changing("git remote set-url origin ssh://bob:t0ken@real.example/o/r.git");
    let script: Script = vec![
        ("spec", vec![speccing(change)]),
        ("build", vec![building(|cwd| put(&format!("{cwd}/mine.txt"), "mine\n"))]),
        ("review", vec![approving()]),
    ];

    let (outcome, state) = run(repo, new_run_in(repo, false), &DEFAULT_WORKFLOW, script);

    assert_eq!(outcome, verdict(APPROVE));
    assert!(state.pr_url.is_some());
    let saved = state.to_text();
    assert!(saved.contains("ssh://real.example/o/r.git") && !saved.contains("s3cret"), "{saved}");
}
