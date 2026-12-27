//! Where a resumed run takes its steps: on its branch, where it says how to take over commits made off it; and which
//! worktree a --worktree run takes them in, whole runs on real git with a real origin: its own, and
//! one that is not its own stays as it is until the human did what the error says, after which the run goes on to its
//! pull request.
//!
//! Not here: a fix round's worktree (run_end_worktree.rs); which worktree is the run's own (crate::run_worktree's
//! tests).

use super::pull_request::BRANCH;
use super::run_end_worktree::Project;
use super::unpushed_commits::{approving, building, project, run, speccing, working};
use super::watch::round;
use super::*;
use crate::constants::{PROJECT_DIR, WORKTREES_DIR};
use crate::host::tests::{put, read, tool, Repo};
use crate::local_gate::tests::Bench;
use crate::pipeline::DEFAULT_WORKFLOW;
use crate::workflow::Workflow;
use std::os::unix::fs::PermissionsExt;

/// Where a run stopped.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    /// In the interview, before it has a branch.
    Spec,
    /// In the Builder's turn of round 1, its worktree clean.
    Build,
    /// In the review of round 1, the Builder's mine.txt not committed.
    Review,
    /// Approved, mine.txt committed on its branch, which origin refused.
    Publish,
}

const STEPS: [Step; 4] = [Step::Spec, Step::Build, Step::Review, Step::Publish];

/// How the state of a stopped run came to lead to a worktree that is not the run's own.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Led {
    /// The run's own was moved out of the project, with what it holds, and the state names where to.
    Moved,
    /// It was moved so, and a symbolic link to it is at the run's own place, which the state names.
    Linked,
    /// As Linked, but it was moved by `mv`, so that git has it registered at the run's own place still.
    Renamed,
    /// The run's own is in its place; the state names one made by hand on a branch of its own.
    ByHand,
}

fn building_mine() -> Turn {
    building(|wd| put(&format!("{wd}/mine.txt"), "mine\n"))
}

/// The --worktree run started in the project under the spelling cwd that stopped at step.
fn stopped_at(repo: &Repo, cwd: &str, step: Step) -> RunState {
    let mut state = RunState::new(RUN_ID, TASK, cwd);
    state.worktree = Some(state.own_worktree(cwd));
    stopped(repo, state, step)
}

/// The new run of state in repo's project, stopped at step.
fn stopped(repo: &Repo, state: RunState, step: Step) -> RunState {
    let empty = |path_of: fn(&RunState) -> String| working(path_of, "", |_| {});
    let script: Script = match step {
        Step::Spec => vec![("spec", vec![empty(RunState::spec_path)])],
        Step::Build => vec![("spec", vec![speccing(|_| {})]), ("build", vec![empty(|s| s.build_path(1))])],
        Step::Review => vec![
            ("spec", vec![speccing(|_| {})]),
            ("build", vec![building_mine()]),
            // Asked for its verdict once more.
            ("review", vec![empty(|s| s.review_path(1)), empty(|s| s.review_path(1))]),
        ],
        Step::Publish => {
            vec![("spec", vec![speccing(|_| {})]), ("build", vec![building_mine()]), ("review", vec![approving()])]
        }
    };
    let hooks = format!("{}/hooks", repo.git(&["remote", "get-url", "origin"]).trim());
    if step == Step::Publish {
        // Refuses every push.
        tool(&hooks, "pre-receive", "#!/bin/sh\nexit 1\n");
    }
    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, script);
    failure(outcome);
    if step == Step::Publish {
        std::fs::remove_file(format!("{hooks}/pre-receive")).unwrap();
    }
    for empty in [state.spec_path(), state.build_path(1), state.review_path(1)] {
        if std::fs::read(&empty).is_ok_and(|text| text.is_empty()) {
            std::fs::remove_file(&empty).unwrap();
        }
    }
    state
}

/// The turns a run stopped at step still takes.
fn rest(step: Step) -> Script {
    let mut script: Script =
        vec![("spec", vec![speccing(|_| {})]), ("build", vec![building_mine()]), ("review", vec![approving()])];
    script.drain(..STEPS.iter().position(|s| *s == step).unwrap());
    script
}

/// What the human does about the commits on the run's branch, which it is given, that its start lacks.
type MoveBack = dyn Fn(&Astray, &str);

/// A stopped run whose state leads to another worktree.
struct Astray {
    bench: Bench,
    state: RunState,
    /// The path of that worktree.
    other: String,
}

impl Astray {
    fn new(step: Step, led: Led) -> Astray {
        Astray::of(project().0, step, led)
    }

    /// new, in bench's project.
    fn of(bench: Bench, step: Step, led: Led) -> Astray {
        let repo = &bench.repo;
        let mut state = stopped_at(repo, &repo.path, step);
        let (own, other) = (state.own_worktree(&repo.path), format!("{}/other", repo.outside));
        if led == Led::ByHand {
            repo.git(&["worktree", "add", "--quiet", "-b", "theirs", &other]);
        } else if led == Led::Renamed {
            std::fs::rename(&own, &other).unwrap();
        } else {
            repo.git(&["worktree", "move", &own, &other]);
        }
        if matches!(led, Led::Linked | Led::Renamed) {
            std::os::unix::fs::symlink(&other, &own).unwrap();
        } else {
            state.worktree = Some(other.clone());
        }
        Astray { bench, state, other }
    }

    fn own(&self) -> String {
        self.state.own_worktree(&self.bench.repo.path)
    }

    fn git_there(&self, args: &[&str]) -> String {
        self.bench.repo.host.git(&self.other, args).unwrap()
    }

    /// What is checked out in the other worktree, its commit and its changes.
    fn other_holds(&self) -> [String; 3] {
        [&["rev-parse", "--symbolic-full-name", "HEAD"][..], &["rev-parse", "HEAD"], &["status", "--porcelain"]]
            .map(|args| self.git_there(args))
    }

    /// What the other worktree holds, and the project's and origin's branches with their commits.
    fn all(&self) -> ([String; 3], String, String) {
        let git = |args: &[&str]| self.bench.repo.git(args);
        (self.other_holds(), git(&["for-each-ref", "refs/heads/"]), git(&["ls-remote", "--heads", "origin"]))
    }

    /// Resume the run, which is refused with nothing changed and no role started: the error.
    fn refused(&self) -> String {
        let before = self.all();
        let started = (self.state.turns.len(), self.state.agents.len());
        // No turn is played: one would fail the run otherwise.
        let (outcome, saved) = run(&self.bench.repo, self.state.clone(), &DEFAULT_WORKFLOW, vec![]);
        let error = failure(outcome);
        let why = format!("does not work in worktree {}, which is not its own", self.other);
        assert!(error.contains(&why) && error.ends_with(" and resume the run"), "{error}");
        assert_eq!(self.all(), before);
        assert_eq!((saved.turns.len(), saved.agents.len()), started);
        error
    }

    /// Do what error says, in its order: move_back is what the human does about the commits on the run's branch, asked
    /// for when it is Some; bring_over names the files in the other worktree that are the run's change.
    fn do_as_told(&mut self, error: &str, move_back: Option<&MoveBack>, bring_over: &[&str]) {
        let branch = self.state.branch.clone();
        // The error's command that starts so, as pasted into a shell in the project.
        let paste = |start: &str| {
            let command = error.split('`').find(|quoted| quoted.starts_with(start)).unwrap();
            let there = format!("cd '{}' && {command} 2>&1", self.bench.repo.path);
            self.bench.repo.host.check(&["sh", "-c", &there], None, 60).unwrap();
        };
        let mut rest = error;
        let mut told = |step: &str| match rest.split_once(step) {
            Some((_, after)) => {
                rest = after;
                true
            }
            None => false,
        };
        if let Some(branch) = &branch {
            if told(&format!("check something other than {branch} out there, ")) {
                self.git_there(&["switch", "--quiet", "--detach"]);
            }
            if let Some(move_back) = move_back {
                assert!(told(&format!("if the commits on {branch} that ")), "{error}");
                let start = self.state.start_commit.clone().unwrap();
                assert!(told(&format!("move {branch} back to {start}, ")), "{error}");
                move_back(self, branch);
            }
        }
        if told("remove that link") {
            std::fs::remove_file(self.own()).unwrap();
            paste("git worktree repair ");
        } else {
            let state_json = format!("{}/state.json", self.state.dir());
            assert!(told(&format!("set \"worktree\" to \"{}\" in {state_json}", self.own())), "{error}");
            self.state.worktree = Some(self.state.own_worktree(&self.bench.repo.path));
        }
        if told("make the run's own worktree by `") {
            let cwd = &self.bench.repo.path;
            assert!(rest.contains(&format!("in {cwd}, bring over what in {} is the run's change", self.other)));
            paste("git worktree add ");
            for name in bring_over {
                put(&format!("{}/{name}", self.own()), &read(&format!("{}/{name}", self.other)));
            }
        }
    }

    /// Resume the run, which stopped at step, to its pull request: the files of the change origin then has.
    fn finish(&self, step: Step) -> Vec<String> {
        let repo = &self.bench.repo;
        let (outcome, state) = run(repo, self.state.clone(), &DEFAULT_WORKFLOW, rest(step));
        assert_eq!(outcome, verdict(APPROVE), "{step:?}");
        assert!(state.pr_url.is_some());
        let branch = state.branch.unwrap();
        let pushed = repo.host.remote_branch_commit(&repo.path, &branch).unwrap().expect("pushed");
        let files = repo.git(&["diff", "--name-only", &state.base.unwrap(), &pushed]);
        files.lines().map(str::to_string).collect()
    }
}

/// A run stopped at step is refused each worktree that its state leads to and that is not its own, clean or holding a
/// file more, and goes on as told.
fn goes_on_as_told(step: Step) {
    for (led, changed) in [(Led::Moved, false), (Led::Linked, true), (Led::Renamed, true), (Led::ByHand, true)] {
        let mut a = Astray::new(step, led);
        if changed {
            put(&format!("{}/notes.txt", a.other), "theirs\n");
        }
        let error = a.refused();
        // The commit of a run that stopped at its push is its own, and stays.
        let own_commit = |_: &Astray, _: &str| {};
        let move_back: Option<&MoveBack> = if step == Step::Publish { Some(&own_commit) } else { None };
        a.do_as_told(&error, move_back, if step == Step::Review { &["mine.txt"] } else { &[] });
        let holds = a.other_holds();

        assert_eq!(a.finish(step), ["mine.txt"], "{led:?}");

        assert_eq!(a.other_holds(), holds, "{led:?}");
    }
}

#[test]
fn a_run_resumed_in_its_interview_works_in_no_worktree_but_its_own_and_goes_on_as_told() {
    goes_on_as_told(Step::Spec);
}

#[test]
fn a_run_resumed_in_its_build_works_in_no_worktree_but_its_own_and_goes_on_as_told() {
    goes_on_as_told(Step::Build);
}

#[test]
fn a_run_resumed_in_its_review_works_in_no_worktree_but_its_own_and_goes_on_as_told() {
    goes_on_as_told(Step::Review);
}

#[test]
fn a_run_resumed_at_its_push_works_in_no_worktree_but_its_own_and_goes_on_as_told() {
    goes_on_as_told(Step::Publish);
}

#[test]
fn a_run_saved_as_published_or_with_nothing_to_publish_takes_a_step_in_no_worktree_but_its_own() {
    for published in [true, false] {
        let mut a = Astray::new(Step::Review, Led::ByHand);
        if published {
            a.state.pr_url = Some("https://github.com/o/r/pull/1".into());
        } else {
            a.state.nothing_to_publish = true;
        }
        a.refused();
    }
}

#[test]
fn a_run_goes_on_as_told_whatever_a_shell_makes_of_its_branch_s_name() {
    let mut a = Astray::new(Step::Build, Led::Moved);
    let (made, named) = (a.state.branch.clone().unwrap(), "orchestrator/x;false&'y-a1b2c3");
    a.bench.repo.git(&["branch", "-m", &made, named]);
    a.state.branch = Some(named.into());
    let error = a.refused();
    a.do_as_told(&error, None, &[]);

    assert_eq!(a.finish(Step::Build), ["mine.txt"]);
}

#[test]
fn a_run_resumed_as_told_leaves_out_a_commit_made_on_its_branch_in_the_other_worktree() {
    for step in [Step::Build, Step::Review] {
        let mut a = Astray::new(step, Led::Moved);
        put(&format!("{}/private.txt", a.other), "theirs\n");
        a.git_there(&["add", "private.txt"]);
        a.git_there(&["commit", "--quiet", "-m", "theirs"]);
        let error = a.refused();
        let move_back = |a: &Astray, branch: &str| {
            let git = |args: &[&str]| a.bench.repo.git(args);
            git(&["branch", "kept", branch]);
            git(&["branch", "--quiet", "--force", branch, a.state.start_commit.as_deref().unwrap()]);
        };
        a.do_as_told(&error, Some(&move_back), if step == Step::Review { &["mine.txt"] } else { &[] });

        assert_eq!(a.finish(step), ["mine.txt"], "{step:?}");
        assert_eq!(a.bench.repo.git(&["show", "kept:private.txt"]), "theirs\n");
    }
}

/// A run goes on, from the interview, where it makes its worktree, and from the review, in its own worktree with link,
/// a directory of the project's, or "" for the project itself, a symbolic link.
fn goes_on_behind_a_link(link: &str) {
    for step in [Step::Spec, Step::Review] {
        let (bench, _) = project();
        let repo = &bench.repo;
        let target = format!("{}/linked", repo.outside);
        let cwd = if link.is_empty() {
            std::os::unix::fs::symlink(&repo.path, &target).unwrap();
            target
        } else {
            std::fs::create_dir_all(&target).unwrap();
            let at = format!("{}/{link}", repo.path);
            std::fs::create_dir_all(std::path::Path::new(&at).parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&target, &at).unwrap();
            repo.path.clone()
        };
        let state = stopped_at(repo, &cwd, step);

        let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, rest(step));

        assert_eq!(outcome, verdict(APPROVE), "{step:?}");
        assert!(state.pr_url.is_some(), "{step:?}");
    }
}

#[test]
fn a_run_goes_on_in_its_own_worktree_of_a_project_reached_through_a_link() {
    goes_on_behind_a_link("");
}

#[test]
fn a_run_goes_on_in_its_own_worktree_with_the_project_s_own_directory_a_link() {
    goes_on_behind_a_link(PROJECT_DIR);
}

#[test]
fn a_run_goes_on_in_its_own_worktree_with_the_worktrees_directory_a_link() {
    goes_on_behind_a_link(WORKTREES_DIR);
}

// -- The setup of a worktree the human made ----------------------------------------------------------------------

/// A project whose main and origin's have files as well, and what they ignore there: made, by a setup command, and
/// .env files.
fn project_with(files: &[(&str, &str)]) -> Bench {
    let (bench, _) = project();
    bench.repo.commit(&[files, &[(".gitignore", "made\n.env*\n")]].concat(), "setup");
    bench.repo.git(&["push", "--quiet", "origin", "main"]);
    bench
}

/// An octoflow.toml whose setup adds a line to made each time it runs, and then runs more.
fn setup(more: &str) -> String {
    format!("[worktree]\nsetup = \"echo ran >> made{more}\"\n")
}

/// A run that stopped at step and whose own worktree the human then made as the error said, bringing over mine.txt from
/// the review on, and an .env of their own: nothing has gone on in it yet.
fn made_by_hand(bench: Bench, step: Step) -> Astray {
    let mut a = Astray::of(bench, step, Led::Moved);
    let (outcome, saved) = run(&a.bench.repo, a.state.clone(), &DEFAULT_WORKFLOW, vec![]);
    let error = failure(outcome);
    assert!(error.contains("make the run's own worktree by `git worktree add "), "{error}");
    a.state = saved;
    // The commit of a run that stopped at its push is its own, and stays.
    let own_commit: &MoveBack = &|_, _| {};
    let move_back = (step == Step::Publish).then_some(own_commit);
    a.do_as_told(&error, move_back, if step == Step::Review { &["mine.txt"] } else { &[] });
    put(&format!("{}/.env", a.own()), "by hand\n");
    a
}

/// A run stopped in its build, or in its review, goes on in a worktree made as told that is set up once before a role
/// starts, what was brought over left as it was: by a setup command when command says so, and by files the project's
/// .worktreeinclude lists when listed does.
fn sets_up_once(command: bool, listed: bool) {
    let (toml, include) = (setup(""), ".env\n.env.test\n");
    for step in [Step::Build, Step::Review] {
        let mut files = vec![];
        files.extend(command.then_some(("octoflow.toml", toml.as_str())));
        files.extend(listed.then_some((".worktreeinclude", include)));
        let bench = project_with(&files);
        for name in [".env", ".env.test"] {
            put(&format!("{}/{name}", bench.repo.path), "the checkout's\n");
        }
        let a = made_by_hand(bench, step);
        let found = seen();
        let looks = |mut turn: Turn| -> Turn {
            let found = Rc::clone(&found);
            Box::new(move |prompt, state, host| {
                let holds = |name: &str| std::fs::read_to_string(format!("{}/{name}", state.work_dir()));
                let there = ["made", ".env", ".env.test"].map(|name| holds(name).unwrap_or_default());
                found.borrow_mut().push(there.concat());
                turn(prompt, state, host)
            })
        };
        let script = rest(step).into_iter().map(|(role, turns)| (role, turns.into_iter().map(looks).collect()));

        let (outcome, state) = run(&a.bench.repo, a.state.clone(), &DEFAULT_WORKFLOW, script.collect());

        let case = format!("{step:?} {command} {listed}");
        assert_eq!(outcome, verdict(APPROVE), "{case}");
        let ran = if command { "ran\n" } else { "" };
        let copied = if listed { "the checkout's\n" } else { "" };
        let want = format!("{ran}by hand\n{copied}");
        assert!(!found.borrow().is_empty() && found.borrow().iter().all(|there| *there == want), "{case} {found:?}");
        assert!(!state.tree_by_hand && state.setup_owed.is_none() && state.brought_over.is_empty(), "{case}");
        let pushed = a.bench.repo.host.remote_branch_commit(&a.bench.repo.path, &state.branch.unwrap()).unwrap();
        let changed = a.bench.repo.git(&["diff", "--name-only", &state.base.unwrap(), &pushed.unwrap()]);
        assert_eq!(changed, "mine.txt\n", "{case}");
    }
}

#[test]
fn a_worktree_made_as_told_is_set_up_by_its_command_once_before_a_role_starts() {
    sets_up_once(true, false);
}

#[test]
fn a_worktree_made_as_told_has_the_listed_files_before_a_role_starts_but_for_those_brought_over() {
    sets_up_once(false, true);
}

#[test]
fn a_worktree_made_as_told_is_set_up_by_its_command_and_with_the_listed_files_before_a_role_starts() {
    sets_up_once(true, true);
}

#[test]
fn what_the_setup_of_a_worktree_made_as_told_leaves_unignored_stops_the_run_until_it_is_gone() {
    let a = made_by_hand(
        project_with(&[("octoflow.toml", &setup("; [ ! -e .env ] || [ -e .env.no ] || touch junk.txt"))]),
        Step::Review,
    );
    let mut state = a.state.clone();
    for _ in 0..2 {
        let (outcome, saved) = run(&a.bench.repo, state, &DEFAULT_WORKFLOW, vec![]);
        let error = failure(outcome);
        assert!(error.contains("left changes git would commit into the run's change, in junk.txt;"), "{error}");
        state = saved;
    }
    assert_eq!(state.brought_over, ["mine.txt"]);
    std::fs::remove_file(format!("{}/junk.txt", a.own())).unwrap();
    put(&format!("{}/.env.no", a.own()), "");

    let (outcome, state) = run(&a.bench.repo, state, &DEFAULT_WORKFLOW, rest(Step::Review));

    assert_eq!(outcome, verdict(APPROVE));
    assert!(state.pr_url.is_some());
}

#[test]
fn a_run_that_only_has_to_push_goes_on_in_a_worktree_made_as_told() {
    let a = made_by_hand(project_with(&[("octoflow.toml", &setup(""))]), Step::Publish);
    assert_eq!(a.finish(Step::Publish), ["mine.txt"]);
}

/// Call body with a run's Workflow, its own worktree, made by hand and open to all, and the project, whose
/// .worktreeinclude lists .env and secrets/, the checkout's and the worktree's each of its own.
fn with_listed_files_brought_over(body: impl FnOnce(&Project, &mut Workflow, &str)) {
    let p = Project::new();
    p.repo.commit(&[(".gitignore", ".env\nsecrets/\n"), (".worktreeinclude", ".env\nsecrets/\n")], "listed");
    p.repo.git(&["push", "--quiet", "origin", "main"]);
    let tree = p.own();
    p.repo.git(&["worktree", "add", "--quiet", "-b", BRANCH, &tree]);
    p.repo.git(&["push", "--quiet", "origin", BRANCH]);
    std::fs::set_permissions(&tree, std::fs::Permissions::from_mode(0o755)).unwrap();
    for name in [".env", "secrets/key"] {
        put(&format!("{}/{name}", p.repo.path), "the checkout's\n");
        put(&format!("{tree}/{name}"), "by hand\n");
    }
    p.play(&p.repo.path, &tree, vec![], |wf, _| body(&p, wf, &tree));
}

#[test]
fn a_worktree_made_as_told_is_open_to_the_user_alone_with_every_listed_file_brought_over() {
    // Also where the checkout has none of them.
    for in_checkout in [true, false] {
        with_listed_files_brought_over(|p, wf, tree| {
            if !in_checkout {
                std::fs::remove_file(format!("{}/.env", p.repo.path)).unwrap();
                std::fs::remove_file(format!("{}/secrets/key", p.repo.path)).unwrap();
            }
            wf.state.tree_by_hand = true;

            wf.set_up_tree().unwrap();

            let mode = std::fs::metadata(tree).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{in_checkout}");
            assert_eq!(read(&format!("{tree}/secrets/key")), "by hand\n");
        });
    }
}

#[test]
fn a_fix_round_s_second_try_at_the_setup_leaves_what_was_brought_over_as_it_was() {
    with_listed_files_brought_over(|p, wf, tree| {
        // As a first try that failed leaves it; and as a refusal does that came after an earlier tree's failed.
        for by_hand in [false, true] {
            let brought_over = if by_hand { vec![] } else { vec![".env".into(), "secrets/key".into()] };
            (wf.state.setup_owed, wf.state.brought_over) = (Some(p.repo.base().into()), brought_over);
            wf.state.tree_by_hand = by_hand;
            let head = p.branch_commits().1.unwrap();
            wf.state.watch_fixes = vec![round(&head, None)];

            wf.open_fix_tree(&head).unwrap();

            for name in [".env", "secrets/key"] {
                assert_eq!(read(&format!("{tree}/{name}")), "by hand\n", "{by_hand}");
            }
            assert!(wf.state.setup_owed.is_none() && !wf.state.tree_by_hand);
        }
    });
}

// -- A run off its branch ----------------------------------------------------------------------------------------

/// Resume a run that stopped at step, in a worktree or in the checkout, off its branch at a commit on top of it, or
/// beside its last one when beside says so: it stops, and goes on to its pull request once the human did what the
/// error says.
fn takes_over_commits_made_off_its_branch(step: Step, in_worktree: bool, beside: bool) {
    let (bench, _) = project();
    let repo = &bench.repo;
    let state = if in_worktree { stopped_at(repo, &repo.path, step) } else { stopped_in_the_checkout(repo, step) };
    let (tree, branch) = (state.work_dir().to_string(), state.branch.clone().unwrap());
    let git = |args: &[&str]| repo.host.git(&tree, args).unwrap().trim().to_string();
    let off = |args: &[&str]| {
        git(&[&["switch", "--quiet"], args].concat());
        put(&format!("{tree}/more.txt"), "more\n");
        git(&["add", "more.txt"]);
        git(&["commit", "--quiet", "-m", "more"]);
        git(&["rev-parse", "HEAD"])
    };
    let at = if beside {
        git(&["commit", "--quiet", "--allow-empty", "-m", "on the run's branch"]);
        off(&["--detach", &format!("{branch}~1")])
    } else {
        off(&["-c", "try-fix"])
    };

    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, vec![]);

    let on = if beside { "HEAD" } else { "try-fix" };
    let how = if beside { "`git cherry-pick` of each".into() } else { format!("`git merge --ff-only {at}`") };
    let told = format!(
        "{tree} is on {on}, not {branch}, which holds this run's change; check out {branch}, take over the commits there \
         that {branch} lacks (`git log {branch}..{at}`) if they are the run's, by {how}, and resume"
    );
    assert_eq!(failure(outcome), told);

    git(&["switch", "--quiet", &branch]);
    if beside {
        git(&["cherry-pick", &at]);
    } else {
        git(&["merge", "--quiet", "--ff-only", &at]);
    }
    let (outcome, state) = run(repo, state, &DEFAULT_WORKFLOW, rest(step));

    assert_eq!(outcome, verdict(APPROVE), "{step:?}");
    let pushed = repo.host.remote_branch_commit(&repo.path, &branch).unwrap().expect("pushed");
    let files = repo.git(&["diff", "--name-only", &state.base.unwrap(), &pushed]);
    assert_eq!(files, "mine.txt\nmore.txt\n", "{step:?}");
}

/// stopped_at for a run in repo's checkout.
fn stopped_in_the_checkout(repo: &Repo, step: Step) -> RunState {
    stopped(repo, RunState::new(RUN_ID, TASK, &repo.path), step)
}

/// takes_over_commits_made_off_its_branch for each place a run that stopped at step can be off its branch.
fn takes_over_commits_wherever_made(step: Step) {
    for in_worktree in [true, false] {
        takes_over_commits_made_off_its_branch(step, in_worktree, false);
    }
    takes_over_commits_made_off_its_branch(step, true, true);
}

#[test]
fn a_run_resumed_in_its_build_off_its_branch_goes_on_with_the_commits_taken_over_as_told() {
    takes_over_commits_wherever_made(Step::Build);
}

#[test]
fn a_run_resumed_in_its_review_off_its_branch_goes_on_with_the_commits_taken_over_as_told() {
    takes_over_commits_wherever_made(Step::Review);
}

#[test]
fn a_run_resumed_at_its_push_off_its_branch_goes_on_with_the_commits_taken_over_as_told() {
    takes_over_commits_wherever_made(Step::Publish);
}

#[test]
fn a_run_resumed_off_its_branch_where_nothing_was_committed_is_told_only_to_check_it_out() {
    let (bench, _) = project();
    let state = stopped_at(&bench.repo, &bench.repo.path, Step::Build);
    let (tree, branch) = (state.work_dir().to_string(), state.branch.clone().unwrap());
    bench.repo.host.git(&tree, &["switch", "--quiet", "--detach"]).unwrap();
    let (outcome, _) = run(&bench.repo, state, &DEFAULT_WORKFLOW, vec![]);
    let told = format!("{tree} is on HEAD, not {branch}, which holds this run's change; check out {branch} and resume");
    assert_eq!(failure(outcome), told);
}
