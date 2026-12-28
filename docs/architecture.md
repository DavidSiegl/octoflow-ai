# Architecture

A map of the code for someone about to change it. Usage is in [usage.md](usage.md), and the reasons behind
resume and stale-run detection are in [design.md](design.md). Code is named by symbol, not line, so this stays
true as lines move.

## The quality gate

The quality gate is not here: it is [octoflow-gate](https://github.com/DavidSiegl/octoflow-gate), a project of its own,
whose release a project's `ci/gate.pin` names. The engine runs it on the project's host (`local_gate`, below;
[quality gate](quality-gate.md)) and reads the report it writes
([the report as a contract](quality-gate.md#the-report-as-a-contract)); this repository's Jenkins runs it on the
engine's own changes.

## `engine/`: the engine

The orchestrator, `octoflow-engine` in the top-level Cargo workspace: a library crate and the `octoflow` binary
(`engine/src/main.rs`). A `state.json` carries its format, and a run an earlier release saved in another format is
refused (`state::format_problem`). A table the engine keeps by name in an order of its own, a workflow's roles or a
run's models and agents, is indexmap's `IndexMap<String, V>`, which iterates and serializes in insertion order. By
module:

| Module | What it holds |
|---|---|
| `json` | JSON is serde_json's `Value`, an object keeping its keys' order (`json::Object`, made by `json::object`), with `ValueExt`'s `is_set`, `text` and `kind` for a value read from a file. |
| `constants`, `error`, `env`, `paths`, `git_names` | The constants, `OrchestratorError`, with `shortened` and `closest_name`, the "did you mean" of an unknown name, for messages; `child_env`, `ci_credentials` and `parse_env_file`; `ConfigDir` is `config_dir` and where its files are, and `data_dir` the orchestrator's directory under `$XDG_DATA_HOME` (else `~/.local/share`); `file_name` and `split_extension`, the parts of a path the engine names files by, and `replace_local_file`, which replaces a file of this machine through a temporary file and a rename; `is_commit_id` and `is_branch_name`, whether git would take a text for one, asked before git gets it. |
| `prompts` | The built-in prompts, `Prompts` (by `Prompt`, each filled in by `Prompts::fill`), `load_prompts`, `prompt_problem` and `saved_prompts`; `template`, the language of prompts, handoff file names and `proof_command`: `{name}` and the doubled braces `{{` and `}}`, nothing else. |
| `pipeline`, `workflow_file` | `Step`, `Pipeline` with all its checks, `default_workflow`; `WORKFLOWS`, `find_workflow`, `parse_workflow`, `load_workflow_file`, `workflow_files`, `named_workflow`, `workflow_definition`, `workflow_toml` and `run_pipeline`; `prompt_placeholders`, the names a step's prompt may use; and for the app's workflow editor `read_workflow` (an `EditableWorkflow`), `check_workflow` (a `WorkflowCheck`), `save_workflow` and `delete_workflow`, which fail with a `WorkflowEditError`. |
| `project_file` | `setup_command`, the command the project's `octoflow.toml`, as a commit has it, names for preparing a worktree. |
| `worktree_include` | `patterns_at`, the patterns the project's `.worktreeinclude`, as a commit has it, holds, and `listed_files`, which ignored files of the checkout they have copied into a worktree and which are left out there. |
| `state` | `RunState`, saved by serde with `"format": 2` (`STATE_FORMAT`) first, or `"format": 3` (`ACP_STATE_FORMAT`) for a run whose `backend` is ACP and the fields of a `state.json` it does not know kept, after its own, with what every reader asks of a run (`done`, `pipeline`, `in_quality`, `harness`, a role's harness); its records typed as `AgentRecord`, `TurnRecord`, `Owner` (whose `Display`, "pid X on Y", is in `workflow/owner.rs`), `QualityRound`, `Blocked`, `Restored` and `ProofRun`, every field required that the engine writes, and theirs it does not know kept as `RunState`'s are, a record that does not read making the state unreadable; `QualityGate`, the run's quality gate (`Never`, `On`, `TurnedOff`), saved as the keys `quality_job` and `quality_gate_disabled` as before it; `format_problem`, why a `state.json` of another format, or of a format not its backend's, is not read; `SavedRun`, a [saved run](../GLOSSARY.md) as `Host::run_states` reads it back, whose `state` a command acts on and which refuses an unreadable one, and whose `shown` list and show print; `find_run`, the saved run a run reference names. |
| `origin_urls` | `OriginUrls`, what a run saves of the URLs git reaches `origin` by, and `changed_to`, the error when those of now are others; `url_shown`, what is shown of such a URL; and `may_hold_login`, whether one may have a login. It asks no git: `Host::origin_urls` does, and `hiding_logins` (both `host/origin_urls.rs`) leaves all but `known_words` out of what a failed git said where such a URL may have a login, or where one it may have used is not known, as a submodule's. |
| `origin_failure` | The words of git, ssh, curl and gh that the engine knows: `origin_unreachable` tells by them an outage of `origin` from a final answer, and `known_words` is what is shown of a text that may name a login. |
| `handoff`, `quality` | `parse_verdict` and `parse_blocked`; the quality-file reader, `parse_gate`, `gate_failures`, `finding_fingerprint`, and the engine's own quality files, `leak_report` and `build_failed_report`. |
| `host`, `patch` | `Host`, a trait whose every operation is a provided method built on running one command (`exec`), so a fake overrides only what it plays: `ProcessHost`, the machine reached by real processes, here or over `ssh -o BatchMode=yes` with `ssh_sharing_options`' shared connection, each command again on a connection of its own once the target's server refuses a session on it, each command in a process group of its own, its output read to the end on threads of their own, and the whole group killed with SIGKILL when it runs out of time; the secret scan (`scan_secrets`, of the commits a push would publish, which `origin` lacks by its own answer in `Published`, or of those since a base, as `Scanned` says, and `scan_text`, of a text the run would post, finding `quality`'s `Leak`s, `LeaksFound`); `ChangedFile`, `RunFile`, the pull request views with `GhError::Unusable` when gh cannot be used where the project is, and `PushError::Leaks` with the `LeaksFound`. Output kept verbatim is bytes, and a path git prints is refused when it is not UTF-8. `FakeHost` (`host/fake.rs`, tests only) is the tests' `Host`, git played one command at a time through `git_run`, its other commands real processes when a test sets `processes`, its time read from a `FakeClock` there. `added_lines` and `added_bytes` read the patches the secret scan's `scanned_patch` asks `git log -p` for: the first for `allow_comments`, the second to check that gitleaks read as much. |
| `agents` | The agent backend, so the workflow, `close` and serve name roles and runs and never a backend's terms: `Agents`, what a run's orchestrator drives its agents through (`bind` a new run to where its agents will run, `open` and `close` the run's place, `open` keeping the one the run saved only where the backend can reach it, `close_unless_inside` the place of a run that is failing, unless the orchestrator itself runs in it, `next_record` and `start` a role's agent, `wait_ready`, `find` as a `Seen` with its `Activity`, `prompt`, `wait_taken`, `show`, and `whereabouts`, the agent's place in words for messages), failing with `AgentError` (`Refused` when the backend turned the call down, `Failed` otherwise); `RunPlaces`, what anything else does to a run's agents from its saved state (`place`, `end`). A backend keeps what it needs in fields of `RunState` only it writes; list, show and serve still read herdr's (the module's doc says which). |
| `human` | `Human`, what a run tells the human watching it, as notifications and log lines, and `Notify`, where a notification is shown (`LocalHuman`'s, in `workflow/system.rs`, is herdr's, or for a run over ACP `DesktopNotify`'s, the desktop's own `notify-send` or `osascript`); a module of its own so that the workflow, the agent backend and herdr each depend on it rather than on one another. |
| `acp` | `AcpAgents`, the `Agents` and `RunPlaces` of a run whose agents speak the [Agent Client Protocol](https://agentclientprotocol.com) as child processes of its orchestrator, each started as its harness's `acp_launch` says (`AcpLaunch`, with its `ModeSetting`), with `answer`, `message` and `stop`, which the run's socket asks for, and `await_human` (`Agents::await_human`), which journals that the run waits on the human's message; `acp/connection.rs`, one agent's JSON-RPC over stdio, a thread of its own reading what it sends, each agent spawned from the main thread to die with it on Linux (PR_SET_PDEATHSIG); `acp/journal.rs`, each role's `<role>.events.jsonl`, what its agents did, for the app (`PROTOCOL`); `acp/groups.rs`, each agent's process group recorded as `<role>.acp.group`, and `end_leftovers`, which ends a group an orchestrator killed before left; `acp/socket.rs`, the run's Unix socket (`sock/run.sock`, or `/tmp/octoflow-<uid>/<hash of the run directory>.sock` when that path is too long; its path in `socket`), a version handshake and the commands `answer`, `message` and `stop`, and `ask`, a client's one command to it; `replay`, a journal's current session as serve gives it; `session_usage` and `usage_file`, the tokens of each prompt an agent answered, which `count_tokens` reads for an ACP run in place of a session log; `probe`, a harness's agent started as an ACP run starts it and asked `initialize`, its `SelfReport` the identity and the login it reports (codex-acp's `_auth/status_update`), which the app's setup checks by. `run` and `resume` use it with the hidden `--acp` (`Target::acp`), which serve passes to every run it starts. |
| `acp_adapter` | `Installs`, the installs of an ACP adapter (`harness::Adapter`: claude's, codex's) that its harness's ACP runs start (`AcpProgram::Adapter`): under the data directory's `<harness>-acp`, a Node release (`Pins`, its version and each platform's sha256 from its `SHASUMS256.txt`) and the adapter at the version and integrity hashes of `engine/acp-adapters/<harness>/package.json` and `package-lock.json`, built in; `install` downloads Node through `HttpClient`, checks its sha256, and runs its npm `ci --ignore-scripts` against that lockfile, under a lock, into a temporary directory renamed into place, then removes other pins' installs of that adapter but the newest, which runs of the engine before a pin raise may still use, a removal that fails being the `Install`'s `leftover`, not an error; `installed` is the one for the current pins, if there; `logged_in` whether codex has a login, as its agent reports it (`acp::probe`'s `SelfReport`) or an API key it logs in with (`Adapter::environment`). |
| `harness`, `herdr` | The agent harnesses: `HARNESSES`, one row per harness of all the engine knows of it: its permission, resume and directory arguments and its session logs, found by `harness(kind)`, each `Harness` giving its `permission_args`, its `launch` (the arguments, and for opencode the environment its pane's shell exports beside every agent's), its `acp_launch` for an ACP run (an `AcpProgram`, on PATH or an installed `Adapter`, which `acp_adapter` installs) and, from its `SessionLog`, `session_usage`; `AgentSettings`. `Herdr`, a trait of the commands a run gives herdr, `export` among them, which types variables into a pane's shell before its agent starts (the CLI's argv, JSON and error codes are `ProcessHerdr`'s alone, so a fake plays agents, not the protocol), and through its supertrait `Workspaces` the workspace calls `close` makes too (`workspace_exists`, `close_workspace`, each in a given server, None for the environment's); `herdr::agents` makes every `Herdr` an `Agents` and every `Workspaces` a `RunPlaces`, the pane layout, the workspace's open and close and herdr's codes kept there; `HerdrError` with herdr's code, `Agent` (herdr's record, its session included), `Direction`; `ProcessHerdr` runs the CLI here as `ProcessHost` runs a command, forwarding `--machine`, and has the commands no `Workflow` gives: `ssh_target` and `machine`, `Notify` (`LocalHuman`'s notices), and the `AgentConsole` serve reads and types into a run's agents through (`read`, `submit`, `send_keys`), each named by an `AgentAddress`, its herdr name and its run's server. `workspace_label` names a run's workspace. `HerdrServer` is which of this machine's herdr servers the CLI reaches, by `HERDR_SOCKET_PATH` and `HERDR_SESSION`: `Herdr::server` gives the one a run opens its workspace in, which the run saves as `RunState.herdr_server`, and `Herdr::reaches` whether a saved one is the server the commands reach, as herdr resolves both to a socket. `FakeHerdr` (`herdr/fake.rs`, tests only) is the tests' `Herdr`, a role's turns scripted as closures; a turn that raises the run's `Interrupt` fails its prompt, as the human's Ctrl-C does. |
| `http`, `local_gate`, `pypi`, `crates_io`, `package_index` | `Http`, the one seam to PyPI and crates.io: one GET, its whole 2xx answer, or `HttpError` with the status or, for no answer, why none came; `quote` writes its URLs' parts; `HttpClient` sends it with ureq, through the proxy `http_proxy` or `https_proxy` names unless `no_proxy` names the host (with CONNECT, for an http URL too), trusting the certificates of the places `SSL_CERT_FILE` and `SSL_CERT_DIR` name, else of the system's as openssl-probe finds them, each read by rustls-native-certs (`root_certs`). `local_gate` is the quality gate a run with `--quality-gate local` has: its `preflight` (the host can fetch and run the gate), `set_up`, which writes a project's missing starter `gate.toml` for `doctor --setup-gate` and serve, and, for `--pin-gate`, its missing `ci/gate.pin`, and `start`, which starts a job on the host, detached, that fetches the octoflow-gate release the run's base pins into the host's cache, checked against its sha256, and runs it on a checkout of the snapshot by the base's settings: a `Judging`, whose `verdict` is None while the job runs and then a `LocalVerdict`, and whose `stop` ends it. `PyPI` asks the Python Package Index, and `CratesIo` asks crates.io as it asks PyPI, with a User-Agent naming the project; both are a `PackageIndex`, which answers what it knows of a package as an `IndexedPackage`, and `PackageIndexes` holds one of each for the new-dependencies check. The tests' `FakePyPI` (`pypi/fake.rs`) and `FakeCratesIo` (`crates_io/fake.rs`) play the servers behind `Http`, so every URL, answer and error of `PyPI` and `CratesIo` runs in them; `http/tests.rs` runs `HttpClient` against a local server. |
| `host_job` | `HostJob`, a command that may take many minutes, run on the host detached from the engine: `start`, `ended`, `stop` and its log. `next_dir` makes each job a directory of its own, from which `stop_left` stops one a dead engine left, as a resume, `close` and `prune` do. The local gate, the copy of a worktree's listed files and its setup command run as jobs. |
| `checks` | The orchestrator's checks: `RunChange`, `Finding`, `CheckFindings`, `OrchestratorCheck`, `orchestrator_checks`, `judge_run` with the `RunFindings` it adds to a build's report, `diff_budget`, `unexpected_paths`, and in `checks::dependencies` `new_dependencies` with `DEPENDENCY_ECOSYSTEMS`, `python_dependencies` (pyproject.toml's lists, uv's indexes and sources, `uv.lock`), `cargo_dependencies` (a Cargo workspace's manifests and `Cargo.lock`), `PackageSource`, `package_key` and `spec_names`. |
| `workflow`, `run_worktree`, `run_branch`, `runs`, `interrupt`, `spec_file` | `Workflow`, the phase machine (below): a run in the project's checkout or a worktree, its owner (`workflow/owner.rs`, `RunOwner`: the run claimed, saved while still its own and released, a save that finds another owner stopping it `TakenOver`), blocked reports, a seeded spec, locked files (`workflow/locks.rs`), proofs (`workflow/proof_runs.rs`), a step's prompt (`workflow/step_prompt.rs`, `RunView`), calls that reach `origin` tried again through a short outage of it (`workflow/origin.rs`, `reaching_origin`, which `prune` uses too) and the quality gate's rounds (`workflow/quality_rounds.rs`: a snapshot of the change scanned for secrets, the local gate started on it and its `Judging` polled to a verdict, the orchestrator's checks added, and the loop back to the gated step) and a new worktree's setup, the listed files copied and the setup command run (`workflow/tree_setup.rs`): given its `Collaborators` (`Host`, `Agents`, `Clocks`, `Human`, who is notified and told the run's progress, the `Interrupt`, `pid_alive` and `pid_started`, and the `PyPI` its checks ask) and `RunSettings`, `run` ends in a verdict or `Stopped` (`Failed`, `TakenOver` when another orchestrator took the run over, `Interrupted` for a Ctrl-C). `RunState::health`, whether an orchestrator drives a run, and `SavedRun::condition`, where a saved run stands as one case (`Condition`: unreadable, closed, running, stale, failed or finished), which list shows and every command that acts on a run decides on, `pid_alive`, `pid_started` and `local_host`; `Interrupt`, the Ctrl-C, which the Workflow checks at each pause and which stops the command a `ProcessHost` or `ProcessHerdr` waits on (its group gets SIGINT, then SIGKILL, in `run_process`), raised by the thread `by_signals` starts for SIGINT, SIGTERM and SIGHUP, each unless it was ignored at start, after which `interrupt::exit` ends the program by the first SIGTERM or SIGHUP; `SystemClocks` and `LocalHuman` (`workflow/system.rs`), the real run's clocks, whose sleep a Ctrl-C ends, and human, notified on this machine or the run's `--machine` and told on stderr; `SpecFile` and `read_spec_file`, run --spec's spec, which `RunSettings::spec` gives a run that starts at `Pipeline::seeded_start`. `workflow/fixture.rs` (tests only) is the tests' `Fixture`, which makes a `Workflow` on the fakes and resumes it, and `saved_run`, with `Told`, the human as the tests read it, and `host/fake.rs`'s `FakeClock` as the Workflow's `Clocks`. `run_worktree` tells whether the worktree a run's state names is the run's own, the only one that the run's end, a fix round's end, `close` and `prune` remove, and `refused_worktree` why a step or a fix round may not work in it; `run_branch` tells whether the branch a run saved is deleted with it, for `close` and a run's end with nothing to publish. |
| `cli` | The `octoflow` program (`engine/src/main.rs`, which ends by `interrupt::exit`): `main`, which calls `by_signals` once it has read the arguments, for every command but `serve`, and its commands; `run_command` dispatches them, and `herdrless_command` those that need no herdr pane, `workflows` and `doctor`, given a `Local` (this machine's `Host`, a herdr maker and the current directory). `cli::args` is `parse_args` on clap (`Command`, with `Target`, `Settings` and `Starts`, the flag groups several commands share), `check_flag_values` and `check_spec_args`; `cli::complete` is `answer_shell`, which `main` and the desktop binary's `main` call first: with the variable OCTOFLOW_COMPLETE set, clap_complete answers the shell's Tab from `parser`, RUN's candidates being the line's project's runs (`LineTarget`, `run_candidates`), and exits; `cli::start` is `new_state`, `resumable_state` (with `resume_quality_limit`) and `resumed_state`, which moves a run saved with the removed Jenkins gate onto the local one, saying so, and turns the gate on or off by `turn_quality_gate_on` and `_off` (`workflow/gate_switch.rs`); `cli::resume_check` is `resume_gate`, whether resume takes a saved run up, and `resumable`, whether it would find something left to do there, which list and serve ask too; `Connected` is what a command is given once `connect` has reached herdr and the host, the Workflow's `Collaborators`, standard output and error, the `RunWorkflow` that drives a run (`run_workflow`), and the `ChildRuns` that keep drain's runs going as child `run` processes, several at once with `--jobs` (`cli::child_runs`: `ProcessChildren`, which pipes and prefixes a child's output when given a prefix and passes on a SIGTERM or SIGHUP), so the tests run commands on the fixture's fakes, script runs in place of `Workflow::run` and play drain's children in-process; `finish`, `resume_command` and the interrupted note end it. `cli::listing` is `list`'s and `show`'s (`run_record`, which builds the typed `RunRecord` that `list --json` and serve serialize, `run_rows`, `run_outcome`, `run_round`, `print_runs`, `fill_pr_states`, `show_run`); `cli::prune` is `prune_branches`, `pull_request_pending`, `sweep_summary` and `sweep_branches`, which a `run` that opens a pull request calls first; `cli::sweep` is the [sweep](../GLOSSARY.md) close and forget make without a run named: `Sweeper`, what both talk to for one run or a sweep (`Sweeper::of` a `Connected`, or serve's), with `find`, the run a reference names among those its `RunScope` reads, and `sweep`, which drives a command's `Step` over the runs a `Sweep` names (every run, a dry run of every run, or those an earlier dry run gave), reading each again at its turn, but for a dry run, and printing its lines and count; `cli::close` is `close_run`, `close_all` and `stop_running`, which stops every running ACP run, or one named, through its socket for the desktop app's Stop all and a run's Stop, each given a `Sweeper` and the runs' `RunPlaces`, and deciding each run's close before doing it (`decide`, a `Plan`), so that `--dry-run` says what the real close would do, and whose `RunClosed` serializes as serve's `POST /close` answers it, and reads back from the body that closes a preview; a run's agents' place is checked and ended through `RunPlaces`, for herdr the workspace in the server its state saved, and `close_all` gives each run's `Outcome`; `cli::forget` is `forget_command` and `forget_all`, which delete closed runs' directories through `Host::forget_run`, a sweep holding the project's forget lock throughout, and leave every other run, and a closed one whose branch prune has yet to delete (`prune::awaits_prune`), its `RunForgotten` serializing as serve's `POST /forget` answers it; `cli::workflows` is `workflows_command`; `cli::refresh` is `ConflictCheck`, `has_conflict`, `refresh_conflict` and `refresh_command`; close, prune, refresh and drain leave an unreadable saved run alone and say why (`SavedRun::problem`); `cli::drain` is `drain_command`, whose `drain_ready` keeps up to `--jobs` runs of a `Backlog` going (`start_run`, `record_end`), each run's end read once from its saved state and its child's exit as an `Outcome` (`read_outcome`, `run_end`) for the backlog to record, the specs' backlog being `SpecBacklog`, and `refreshed_headers`, and `cli::drain::queue` the queue of specs and their tickets (`Queued`, `Kind`, `read_queue`, `ticket_number`, `check_spec_cycles`, `cycle_through`, `header_field`, `with_header_field`); `cli::doctor` is `check_setup`, `check_acp_setup` (the app's checks for runs over ACP: each harness on PATH and answering `initialize` in place of herdr's checks) and `report_checks`, and `doctor --setup-gate`'s call of `local_gate::set_up`. A Ctrl-C outside a Workflow fails the command it stops, which `main` takes for the interrupt (exit status 130). |
| `serve` | `serve`, on tiny_http (below): `serve_command`, `RunServer` (a thread per request), `project_host` and the `Reached` project it gives (its host, this machine's herdr as `AgentConsole` for its runs in herdr, and `SweepConnect`, the host and herdr `RunPlaces` each sweep gets under an Interrupt of its own); in `serve::start` `RunRequest` (`POST /run`'s body and the `run` command it is), `StartWait`, `Started` and `offered_workflows`; in `serve::url` `urlsplit` and `parse_qsl`, a request target's path and query; in `serve::setup` `Setup`, the desktop app's setup checks and marker, and `project_checks`, the checks for app runs over ACP; in `serve::workflows` the workflow editor's endpoints; in `serve::close_choice` `CloseChoice`, what the app does with running runs when its window closes; in `serve::pr_states` `PrStates`, what `/pr-states` keeps; in `serve::runs` `ProjectRuns`, `AgentInput`, `plain_name`, `RunReadError`, `RunWatch` and its `Event`s (`sse_event`). |
| `pull_request`, `summary`, `proofs`, `timestamp` | `spec_title`, `branch_name`, `is_branch_of`, `verdict_line`, `commit_note`, `provenance`, `pr_body` and `without_conflict_warning`; `run_summary`, `run_metrics`, `turns_table`, `turn_lines`, `turn_tokens`, `format_duration` and `format_age`; `iso_utc`, `epoch_time` and `epoch_seconds`, times read and written by jiff, in a module that imports none of the crate's so `state` may use them; `ProofRun`'s operations (the record itself is `state`'s), and `proofs_section`. |

Its tests are each module's `<module>/tests.rs`, and checks against fixed expectations: `engine/tests/oracle/` holds
what the engine must give for a set of inputs, and the e2e recordings (`engine/e2e/recorded/`) are read as they are:
every `state.json` they hold reads into `RunState` and writes back byte for byte, every workflow the repository
defines parses to the definition `oracle/workflows.json` holds, every recorded run's commit note, trailers, pull
request body and `summary.md` come out as recorded, `metrics.json` as the recordings hold it, and every prompt the
scenarios recorded is made of the engine's templates (`prompt_parity.rs`). `host/tests.rs` and `host/scan/tests.rs`
run `Host` on real git in temporary repositories, with gh, gitleaks and ssh played by scripts on the `Host`'s `PATH`,
which `ProcessHost` takes from the environment it is given rather than the process's; `Host::scan_text`'s test runs the
real gitleaks the machine has on its `PATH`. `harness/tests.rs` holds the launch arguments of every harness but
opencode, which takes its model and directory as config, for every permission mode, model, session and directory,
and the token counts of sample session logs, to `oracle/harness.json`;
`herdr/tests.rs` replays every herdr command the e2e scenarios recorded through `ProcessHerdr`, and checks each
recorded agent start against the launch arguments of the run's state as last saved before it. `workflow/tests.rs`
and its submodules run `Workflow` on `FakeHost`, `FakeHerdr`, `FakeClock` and `FakePyPI`; `workflow/fixture.rs`'s
`FakeGate` plays the local gate's job on the `FakeHost`. `checks/tests.rs` runs `judge_run` on every quality file the
e2e recordings held (the oracle's `checks.json`), from the quality.md the scenario's gate wrote, gives the recorded
file, and reads the same failures from the judgement it adds them to.

## The phase machine

```
spec ──▶ build ⇄ review ──▶ publish ──▶ done
          ⇅
       quality   (with --quality-gate)
```

That is the default workflow's; in general a run's `phase` is the id of its current step, or `quality`, `publish`,
`watch` (with --watch-pr) or `done`. `Workflow::run` starts from the saved `phase` and `round`; a new run is a resume
from the first step. Before anything else, `check_start` checks that the run can finish: `check_alone` refuses a run in
the checkout while another one there is live (a worktree run neither refuses nor counts); `hold_origin` saves
`origin`'s URLs in the state (`origin_urls`, an `OriginUrls`) until the first agent is launched, and from then on
refuses a run whose `origin` has others, a watching one too (each URL saved as `kept`, in `origin_urls.rs`, says; and,
for a relative push URL, what a push from a worktree, given the absolute path, goes to); in round 0 (before its first
editing step), a worktree run's `open_worktree` checks for a branch and an `origin`, fetches the base branch and adds
the worktree at `origin`'s (or finds it from before), a run that opens a pull request checks by
`check_origin_on_github`, before anything is fetched or a worktree made, that `gh` finds a GitHub repository at `origin`
(`Host::github_repository`, which shows `gh` that remote alone), a run that pushes or is gated checks that gitleaks
runs, `check_gate` checks the working tree and `local_gate::preflight`, and for an in-place run `check_repo`
fast-forwards the base branch; `open_worktree` and `check_repo` record the checked-out branch as the base by
`base_to_take`, which refuses the branch of another run that is not closed, or of a closed one that `origin` lacks by
`git ls-remote`, and then, by `base_on_origin`, takes `origin`'s default branch in place of a branch `origin` deleted
whose upstream still names it (`check_repo` switching an in-place checkout to it before recording it) and refuses one
never pushed (an in-place `--no-pr` run records no base, and is not checked); in a later round, a worktree run's
`check_worktree` refuses a run whose worktree is gone unless the run is `published` (`pr_url` set, or `push_only`
`pushed`). `owe_setup` saves in the state, before a worktree is made or moved to a later base, that its setup is owed
(`setup_owed`, the commit of `origin`'s base branch whose `.worktreeinclude` and `octoflow.toml` say which files to
copy and which command to run, if any), and `set_up_tree` (`workflow/tree_setup.rs`), last before the first step,
after `switch_to_branch` moved the worktree and before a watch's fix round opens its agent, copies the files and runs
the command, each a job waited for by `await_job`, and clears it: so a resume sets up exactly the trees whose setup
did not finish. A worktree the human makes as the run's error told them (`tree_by_hand`, saved with that refusal) is
owed its setup too, which the resume does before a role starts, sparing the files and changes they had put there
(`brought_over`). `Host::fetch` gives the commit `origin`'s branch is at, and the run reads the branch by that commit
from then on, never by the short name `origin/<branch>`, which a tag or a local branch may have too. Each fetch of the
run runs in the project's checkout, where a relative `origin` URL resolves, and goes, as `gh`'s lookup of `origin`
does, through `reaching_origin` (`workflow/origin.rs`), which waits out a short outage of `origin`; each read of
`origin` by git runs under `ORIGIN_READ` (`host.rs`), whose git and ssh limits end a stalled try in an error
`reaching_origin` tries again on, as it does the host's kill of a try at `NETWORK_TIMEOUT`. `Workflow::reaching_origin`
compares `origin`'s URLs with the saved ones before each try, `Host::push_branch` between its secret scan and the push,
and a watch before each look at its pull request. Before each scan of a push, `Workflow::published` asks `origin` that
way what it has (`Host::published`, `host/published.rs`), and the scan and the push go by that answer.
Then `walk` takes the steps in order, in `work_dir`:

- Each step's turn is `take_turn` and `step_turn`, prompted with `RunView::step_prompt`'s texts
  (`workflow/step_prompt.rs`): a read of the run's state, workflow, prompts and files, through `placeholder` and the
  quality, locks and proofs notes, that needs no Workflow. A human-paced step, the default's `spec`, has no timeout or stall notice and focuses its pane.
- `goto` makes the next step current and saves it. Before the first editing step, the default's `build`,
  `switch_to_branch` fast-forwards the base branch again, saves the branch's name and `start_commit`, the commit it
  starts from, and creates it (in a worktree run, from `origin`'s base branch fetched again, without touching the
  checkout); in the checkout that commit must hold the one just fetched (`updated_base`), or the run stops; a branch of
  that name the run did not save is an error, and so is HEAD on any other ref. Then round 1 starts. `base`, which the
  change is judged against, is that commit too, except in a run with the gate that is to push: there it is the newest
  commit of `origin`'s base branch that HEAD holds (`base_of_work_from`), and in one with the gate that is not to push,
  where HEAD was when the run was first started (`base_where_started`). What tells the run's own work,
  `tracked_unchanged`, the locked files and `close`, goes by `start_commit`, but `tracked_unchanged` by `base` in a run
  that is not to push; what the orchestrator's checks and the Reviewer hold against the spec, by
  `RunView::earlier_commits` too.
- `quality`, after each turn of the quality-gated step when the gate is on: `quality` writes `quality-N-Q.md`.
  `judged_snapshot` commits a snapshot of the change, has gitleaks scan what it adds to the base, and has the
  local gate (`local_gate::start`) judge it; a resume judges a new snapshot. The round's quality file is the
  gate's `quality.md`, or the engine's when the gate could not judge the change or gitleaks found a secret. `await_job`
  asks the job until `QUALITY_TIMEOUT`, keeping the heartbeat going, and a Ctrl-C or a failure stops the job.
  A gate that does not pass goes back to the gated step, whose answer is `build-N-qQ.md` in the default.
- The verdict step, the default's `review`, records `verdict`; `CHANGES_REQUESTED` goes back to its loop target in the
  next round until `max_rounds` (`RunSettings::max_rounds` for a human-paced one), resetting `quality_round`. A workflow
  without a verdict step records `FINISHED` once its last step is done, which counts as `APPROVE` (`SUCCEEDED`) for the
  exit status and the draft, while `verdict_line` and `commit_note` say that no agent reviewed the change. With the
  gate, a last quality round that did not pass (`gate_passed`) records `QUALITY_GATE_FAILED` instead, which does not
  count.
- `publish`, only with a pull request: `publish` commits, merges `origin`'s base branch in (recording `conflicts` and
  aborting when it conflicts, else `merged_base`, the commit merged, when it made a merge commit), pushes and records
  `published_commit`, the commit pushed, and `pr_url`, skipping any step already done but the push, which a resume
  repeats until the pull request is open. After `resume --no-pr` (`push_only`) it merges nothing and opens nothing: it
  commits, pushes and records `push_only` as `pushed`. Then `leave_work_dir` checks the base branch out again, or in a
  worktree run removes the worktree if it is the run's own (`run_worktree`), only logging a failure.
- `done`: `end_done_run` counts tokens and writes the summary and metrics, `owner` is cleared,
  and with a pull request `Agents::close` ends the run's place, herdr's workspace.

A failure goes through `close_unused_place`, which ends the place of a run that launched no agent, and then
`release`, which records `error`. Each role's turn is `turn`: it takes a handoff file that
already exists, and otherwise gets the agent ready through `agent` (`How`: `New`, `Alive`, `Resumed` or `Restarted`; an
exited agent is resumed into its saved session only if its record's `kind` is the role's harness now, and otherwise
starts fresh), prompts it with what `prompt_for` picks, and polls for the file in `await_handoff`, where
`tell_human` notifies the human of a blocked or stalled agent once. A verdict step's file without a `VERDICT` first
line goes to `retry` (in `verdict_turn`), which moves it aside and, once per file (`retried`), prompts the role
again with `RETRY_VERDICT_PROMPT`; `retrying` names the file while that turn is under way, so a resume sends the
retry prompt, not the step's own. A file of a step that can block (`Step::can_block`: neither human-paced nor the
verdict step) whose first line is `BLOCKED:` (`parse_blocked`) goes to `block`, which saves `blocked` and then
moves it aside to `.blocked-K`; `unblocked` then has `block_answer` notify the human and wait for the file again,
as often as it comes back `BLOCKED:`, with `BLOCKED_PROMPT`, no timeout and no stall notice, and a resume with
`blocked` set finishes an undone move (`finish_block`) and goes back into that wait. `step_prompt` appends
`BLOCKED_NOTE` and `WAITING_NOTE` to every prompt of such a step, and before them, to every prompt of the
quality-gated step in a gated run, `QUALITY_FOLLOWS_NOTE` with the turn's deadline (`turn_timeout`), or
`QUALITY_FOLLOWS_NO_LIMIT_NOTE` for a turn with none: a human-paced step's, or any under `--timeout 0`. While the role's waiting file (`waiting_path`, `<stem>.waiting` beside its handoff file) stands,
`await_handoff` moves the turn's deadline on with the clock and tells no stall, telling the human of each wait as it
starts (`waiting_on`). So it does while the agent waits for its usage limit to reset (`poll_limit`, a `LimitWait`), which
the backend tells (`Agents::usage_limit`), and then prompts it with `CONTINUE_PROMPT`; `written` deletes one left behind once the file is written (`Host::remove`). `save` checks the owner before every write and stops the run as `Stopped::TakenOver`
after a takeover; `heartbeat` keeps `state.json` fresh while a turn runs. `written` and `quality` open a turn's
record in `turns` (`turn_record`, started by `Host::now`) and `end_turn` closes it at the handoff file's
`Host::mtime`, or at the start when that mtime reads earlier; both read the project host. The end of `run` and
`release` write `summary.md` (`run_summary`,
with `turns_table`), except after a takeover; `pr_body` adds the same table and `show` prints `turn_lines`. A run
that is done first counts each agent turn's tokens (`count_tokens`: `Host::session_log` reads the session's log
where its harness's `SessionLog` says its harness keeps one, and `turn_tokens` sums the answers within the turn), then writes
`metrics.json` (`run_metrics`), with the quality rounds `quality` records in `quality_rounds` by `gate_failures`;
the `metrics` command prints every run's (`Host::run_metrics`), with those of the runs `forget` deleted, which
`Host::forget_run` keeps in `.octoflow-ai/metrics-archive.jsonl` first.

## Workflows

A workflow is data: a `Pipeline` with a name, its roles in pane order (role key to pane label) and a tuple of
`Step`s, and optionally a `proof_command`. A step names its id (also its phase), its role, its handoff file (fixed
like `spec.md`, or one per round like `build-{n}.md`), a first prompt, a later-round prompt (`again`) and a note for
a fresh session in a later round (`fresh_note`), and the flags `human_paced`, `edits`, `loop_to` (which makes it a
verdict step), `quality_gated` and `locks`. Prompts take `{task}`, `{cwd}`, `{n}`, `{change}`, `{path}`,
`{proofs_dir}`, `{findings}` and, for every step `X`, `{X_path}`, `{prev_X_path}` and `{earlier_X_paths}`.
`Pipeline` validates itself when constructed and refuses the definition, naming the problem, such as a duplicate id, a
loop target that does not come earlier, two gated steps or an unknown placeholder.

A workflow may have several verdict steps (`Pipeline::verdict_steps`), such as a Tech Lead's review back to the Builder
and then a Product Manager's acceptance back to the Builder too. A round runs them in order and ends at the first that
does not approve (`Workflow::after_rejection`): before round `max_rounds` the run goes back to that step's loop target
in the next round, and in round `max_rounds` it goes on past the last verdict step, so a later verdict step never judges
a change an earlier one rejected; but a human-paced verdict step is always asked: in round `max_rounds` the run goes on
to it, and its request for changes there raises `max_rounds` by one. Every verdict step judges the change a round ends
with, because `loop_problem` refuses a loop target after the first verdict step, as a loop must run every earlier
verdict step again; a loop with no editing step, which would judge the same change again; and any step between the first
verdict step and the last that is not one, whose edits the earlier ones would not judge and whose rounds an earlier
verdict step's send-back would skip, untracked by `judged_rounds`.
One round counter, and one `max_rounds`, serve them all, so `{n}`, `build-{n}.md` and the quality loop are as with
one. `RunState.verdicts` records each verdict step's verdict per round (`RunState::record_verdict`), and
`RunState.verdict`, the run's verdict, turns to `CHANGES_REQUESTED` at a request for changes and to `APPROVE` only
when the last verdict step approves, so a state saved mid-round keeps the round before's. A verdict step's first turn
gets its first prompt even in a later round, and its `{prev_X_path}` and `{earlier_X_paths}` name only the rounds it
judged; `{findings}` names the verdict files that sent the run into the round, for the loop target's `again`: more
than one when the last round's request went on to a human-paced step that requested changes too. A state saved
before there were those records has none and loads all the same, its one verdict step taken to have judged every round.
The first verdict step is the proof step (`Pipeline::proof_step`), the only one whose proofs
`proof_command` runs. `list` names the step that sent a run back when several judged it (`RunRecord::verdict_words`), and
`list --json` and serve's `/runs` carry the records as `verdicts` and those words as `verdict_words`.

The quality-gated step is the one the gate follows: its answer to quality round Q inserts `-qQ` before its file's
extension, other steps' prompts name its last report of the round, and `QUALITY_PASSED_NOTE` or
`QUALITY_UNRESOLVED_NOTE` ends each verdict step's prompt. The contract step, a first step with a fixed file that
does not edit, titles the branch and the pull request; without one the task does. The pull request body holds the
commit's provenance trailers as a table (`provenance`), the contract, the last editing step's last report, the
last quality file and the last round's verdict files, one per verdict step that judged it; with more than one
verdict step, its verdict line (`verdict_line`) names each verdict of the last round.

A locking step (`locks`: the first editing step, which no verdict loop runs again, so that what it locks is
its own work) locks the change as it stands when each of its turns ends: `Host::lock` snapshots the tree into the
local ref `refs/orchestrator/<run id>/locked/<step>`, which nothing pushes and `done` deletes, and `RunState.locked`
saves the paths that differ from the base. After every other editing turn, `Workflow::hold_locks` writes the turn's
changes to those paths to `locked-<turn's file>.diff` in the run directory, saves a record of them in
`RunState::restored`, and then restores the paths from the ref (`Host::restore`, the working tree only, a path the ref
lacks deleted); a resume restores a saved record again. That happens before the quality round, so the gate judges
the locked files, and `LOCKED_NOTE` tells each verdict step which files of its round were restored and where the
diffs are.

After every editing turn, once its locks are held, `Workflow::save_round` saves the work dir as round n's snapshot
in the local ref `refs/orchestrator/<run id>/round/<n>` (`Host::store_snapshot`: a commit on round n−1's snapshot, or
on the base for round 1, with no other ref moved and the index left alone), replacing what an earlier turn of the
round saved, so it holds the round as its last editing turn left it. The run never reads them: they are the Changes
tab's view of each round (`/changes?source=round:<k>`). A failure is only logged. `done` deletes the locks' refs and
keeps these; `close` deletes both. A run saved without `refs_by_id`, by an earlier release, has the run's key in place
of its id in these names, so it may share them: `done` and `close` then delete none that another run needs
(`run_refs::shared_with`).

A workflow with a `proof_command`, such as `python -m pytest -q {proofs}`, has its proof step back findings with
tests in `{proofs_dir}`, `RunState.proofs_dir(n)` in the run directory, so they never enter the snapshot or the
commit. After a review that requests changes, `Workflow::judge_proofs` runs each proof file with the command in the
working tree (`run_proof`: exit status 1 is a failing proof, which demonstrates the finding its name's first number
names; 0 passes and anything else errors, neither demonstrating), saves the outcomes in `RunState.proofs`, and
appends `proofs_section` under `PROOFS_HEADING` to the review; a resume runs no proof of a round that has records,
and appends the section only where the review lacks it. A proof runs from a copy of its directory inside the tree
it judges, `<work_dir>/.octoflow-ai/proofs/<round that wrote it>/`, so that pytest, looking upwards from it for its
configuration, meets the working tree's first (`run_proof` has the details); the review and the notes name the proof
where the verdict step wrote it, and say where it ran. The tree is left as the proof found it, ignored files aside:
`run_proof` snapshots it before the proof (`Host::tree_snapshot`) and afterwards puts back every file that differs
(`Host::restore_tree`), so nothing a proof writes elsewhere in the tree, such as a coverage file or a `__pycache__`,
reaches the commit; outside a git repository, or where git cannot snapshot the tree, nothing is put back. A
proof runs under GNU `timeout` where there is one, which stops its whole process group. A demonstrated proof is run
again in every later round until it passes or its file is gone: `Workflow::rerun_proofs`, right before the verdict
step's turn and so after the editing steps' turns and the quality loop, runs each carried proof (`carried_proofs`: its
last run failed, or a rerun found it erroring; one whose file a rerun found gone, as a proof the Builder moved into the
project is, is listed once as moved and carried no further) from the proofs directory of the round that wrote it, and
records the outcome in `RunState.proofs` with the round it ran in and, as `written`, the round that wrote it
(required: a record without it is refused with its `state.json`); a resume runs no proof again once the
round's reruns are recorded. `CARRIED_PROOFS_NOTE`, after the quality and locks notes, tells the verdict step which
proofs still fail or now error, with their last lines, and which now pass, and asks it to weigh one that does not pass
as a finding that stands unless a report shows the proof itself is wrong; the reruns leave the reviews themselves alone.
`PROOFS_NOTE` ends the next round's prompt of the step the review loops back to, naming every carried proof, from
whichever round wrote it.

`WORKFLOWS` names the built-in workflows, which `find_workflow` gives worded by a run's prompts: `default`
(`default_workflow`, every text a built-in prompt) and `design`, `peer-review`, `quick` and `product-team`, workflow files under
`engine/src/workflows/` that the binary embeds and parses as it would a user's, so a prompt file words the steps
they `use`. Other workflows are TOML files: `run --workflow NAME` finds
`NAME.toml` in `workflows_dir` (`~/.config/octoflow-ai/workflows/`), and `run --workflow-file` takes
one by path; usage's [Your own workflows](usage.md#your-own-workflows) gives the format. A file's
step can `use` a default step and override some of its fields; a role without a label keeps the default
workflow's label for its key, or else is named after the key; a role's `model` sits under every model flag,
and its `agent` (`Pipeline::agents`, one of `HARNESS_NAMES`) under `--agent` and `--role-agent`. A
file cannot take a built-in workflow's name; `load_workflow_file` says to delete or rename one that does. `Pipeline` also rejects a prompt or file that is not a template of
known placeholders (`template_problem`, by `crate::prompts::template`), and a handoff file outside the run
directory or named like the run's own
`state.json`, `summary.md`, `metrics.json`, `quality-*` and `locked-*` files, and two steps whose files can share a name in some round (`Step::name_forms`,
`shared_name` and `collision_problem`, an exact check). `state.json` saves
the workflow's name and its canonical definition (`workflow_definition`), built in or not, which a resume
rebuilds the `Pipeline` from, so that neither editing nor deleting the file, nor a release that changes the
built-in of its name, changes a started run. One saved without a definition, as earlier releases saved a built-in one, resumes
on the resuming engine's built-in of its name; one saved before workflows existed loads as `default`. Panes: the first role takes the root pane, the second
splits right of it and each further one splits down from the one before; a workflow file's roles are in the
order its steps first use them. The tests define three more workflows
that run on this engine: Builder ⇄ Reviewer with the task as the contract, Spec Collector → Test Writer →
Builder ⇄ Reviewer, and an Implementer ⇄ Reviewer whose gated step writes `impl-N.md`.

## serve

`serve_command` (`engine/src/serve.rs`) starts a `RunServer` on tiny_http, on a free port of `127.0.0.1`, which hands
each request to a thread of its own (`respond`: the Security checks below, a CORS preflight, and the reply sent; an
admitted request's `Route`, parsed once from its method and path, is answered by `Endpoints::answer`, which knows no
HTTP and gives JSON or the event stream to send); prints `{"url", "token"}` as one line; and serves until SIGINT or
SIGTERM, or, given the hidden `--until-stdin-closes`, until its standard input closes (`stop_when_stdin_closes`, which
sends serve SIGTERM: how the desktop app's sidecar ends with the app), then returns 0. `crate::cli::main` runs it before
it starts the other commands' signal handling, and `serve_command` blocks SIGINT and SIGTERM and waits for them itself,
so that SIGHUP keeps its default. Stopping the `RunServer` (dropping it) ends every event stream and raises the
`Interrupt` its projects' `ProcessHost`s run their commands by, so a poll an SSH round trip holds up ends too. Like
`doctor`, it needs no herdr pane. It reads the projects' files and writes none but the local quality gate's, by
`POST /setup/gate` (`local_gate::set_up`); it makes the gate's cache directory, by `/gate` and `/setup`; it installs
the ACP adapters in the orchestrator's data directory, by `POST /setup/adapter` (`acp_adapter`); it changes otherwise
only what a run's agent is given to read, by `/agent/input`, as the human would type it into the agent's pane; the
desktop app's setup marker, `setup-checked-acp` in its configuration directory (`ConfigDir`), by
`POST /setup/checked`, and its close choice, `close-choice` there, by `POST /close-choice`; the runs `POST /stop` stops, as
a Ctrl-C would; the workflow files in that directory's `workflows`, by `POST /workflow/save` and `/workflow/delete`;
and, by `POST /run` and `POST /resume`, which runs started, as the human would start one from a terminal.

- **Projects.** Each request names its project by `cwd`, a directory on this machine: the app runs no project on
  another machine, which is the CLI's `--machine`. The server connects each once through `project_host`: the
  `Host` that reaches it, the directory resolved, and this machine's herdr as the `AgentConsole` (`herdr.rs`) of
  the project's runs in herdr, those the CLI started and those an app before 0.94.0 started. It keeps them as a
  `ProjectRuns`, with `target_args` for the records' resume commands. A run in herdr saves in its state which herdr
  server of this machine its workspace is in (`herdr_server`: the engine's `HERDR_SOCKET_PATH` and `HERDR_SESSION`,
  each set or unset), and the console sends each command to an agent with exactly those two variables, whatever
  session serve itself runs in or none. Only a run saved before runs saved it is reached in the session serve's own
  environment picks: `HERDR_SOCKET_PATH`'s, else `HERDR_SESSION`'s, else the default one. Reading a project sends
  herdr nothing, so the app needs no herdr; when a run's herdr cannot be reached, `/agent` and `/agent/input` answer
  502 and say to follow the run and resume it from the CLI.
- **Starting a run.** `POST /run` (`serve/start.rs`, `ProjectRuns::start`) makes a run id as `run` would
  (`new_run_id`) and starts `run --run-id ID --cwd DIR …` with the hidden ACP flag (`Target::acp`) detached
  (`host::spawn_detached`): a double fork with `setsid` between, the middle process passing the run's pid back over
  a pipe and exiting, so serve neither parents nor reaps the run, which outlives it, whose stdin is `/dev/null` and
  whose output goes to `run.log` in the run directory, which serve makes for it first (`run` takes a `--run-id`
  whose directory holds only that log). The program is the one serve was given with the hidden `--run-program`,
  while it is there, else serve's own. The desktop app's CLI gives its AppImage file to every `serve`, its window's
  sidecar and one started from a terminal alike, while it runs from the AppImage's FUSE mount (`run_program` and
  `with_run_program` in `ui/src-tauri/src/lib.rs`, whose doc says when that mount ends); `Cli::enter` chooses before it
  enters the user's shell, which has neither `APPIMAGE` nor `APPDIR` to tell it. The hidden `--run-id` lets serve then
  wait for exactly that run: its `state.json` saved answers 201; its pid gone without one answers 422 with the log's
  last lines; neither within 30 seconds (`START_WAIT`) answers 202. The run's agents are its own children over ACP, and
  it listens on its socket (`acp/socket.rs`) for the app's answers and `stop`. `POST /resume` starts an app run's
  `resume` the same way and waits for it alike; a run in herdr resumes from the CLI.
- **Endpoints.** Every request needs the token, and every one but `/setup/checked` and the workflow ones names the
  project by `?cwd=`:

  | Endpoint | Gives |
  |---|---|
  | `/runs` | `{"version": 1, "runs": [...]}`, `list --json`'s document (`run_record` of each of `Host::run_states_inside`, Security below) |
  | `/pr-states` | by run id, the state of each of those runs' pull requests: `{"state", "draft", "checked_at"}` from `Host::pull_request_state` (one `gh pr view` each), or `{"error"}` when it failed; each answer, a failed one too, is given again for 5 minutes, a merged one's while serve runs (`serve::pr_states`, `PR_STATE_KEPT`), so the app's runs list, which asks as it shows and a little over every 5 minutes after, runs gh at most that often; a URL that begins with `-` is refused, not handed to gh as a flag. `list --pr-state` keeps its own lookup (`fill_pr_states`) |
  | `/files?run=ID` | `{"run", "files"}`: the files in the run's directory that stay inside it (`Host::run_files_inside`, Security below), oldest first, each `{"name", "mtime", "size"}`, size in bytes |
  | `/file?run=ID&name=NAME` | `{"run", "name", "text"}` for one of them, read through `Host::read_inside`: whole, or its last lines only with `&lines=N`, and of those no more than its last MiB (`TAIL_MAX_BYTES` says what is kept), cut on the project's host |
  | `/changes?run=ID&source=run` or `round:<k>` | what the run changed, for the app's Changes tab (`serve::changes`): `{"source": "worktree", "files"}`, the work dir's tree as committing it would hold it (`Host::tree_snapshot`), while the work dir exists; else `{"source": "branch", "files"}`, the branch, while the branch exists. Either is read from where its HEAD (with `MERGE_HEAD`, a merge in progress counted as the commit it would make) or the branch forks from the commit compared with, so a checkout that lacks that commit does not list its changes reversed. That commit is the base publish last merged into the run (`merged_base` in state.json), so the base's own changes are not listed, also after the run's pull request merged; or `base`, where the run has none saved or `base` descends from it, as a watch conflict round's does; else `{"gone": true}`; `{"source": "none", "files": []}` for a run with no base. Each file is `{"path", "old_path"?, "status", "added", "removed", "binary"}`, a binary one without counts. With `source=round:<k>`, `{"source": "round", "files"}`, round k's own change, from its snapshot's parent (round k−1's snapshot, or the base) to its snapshot (`refs/orchestrator/<run id>/round/<k>`); a round with no snapshot is refused with 404, naming it. Every answer carries `"rounds"`, the numbers of the rounds saved, ascending |
  | `/changes/file?run=ID&source=run&path=PATH` | `{"run", "path", "text", "cut"}`: the unified diff of a file the last `/changes` of the run listed, as that change held it (the change now, when serve has not been asked for one since it started), cut after a line end at its first MiB (`DIFF_MAX_BYTES`); 403 for any path it does not list, so no file is read by a path the page made up. Neither route moves a ref or uses the work dir's index: it writes nothing but git objects |
  | `/agent?run=ID&role=ROLE` | for a run in herdr, `{"run", "role", "text"}`: the last lines (`&lines=N`, 200 by default) of what the run's agent of the role shows, through `herdr agent read` |
  | `POST /agent/input?run=ID&role=ROLE` | for a run in herdr, types the JSON body's `{"text"}` into that agent as a prompt (`herdr agent prompt`), or presses its `{"keys"}` (`herdr agent send-keys`) |
  | `/agent/events?run=ID&role=ROLE&after=N` | for a run over ACP, `{"run", "role", "session_start", "events", "answerable"}`: the current session of the role's journal (`acp::replay`) after event `N`, and whether the run listens on its socket |
  | `POST /agent/answer`, `POST /agent/message` (`?run=ID&role=ROLE`) | for a run over ACP, the body's `{"request", "option"}` answers a permission, `{"text", "attachments"}` is the human's message while the run waits on them, `attachments` optional and the text blank only with some; both through the run's socket (`acp::ask`), whose protocol attachments do not change: serve appends an `Attached files:` list of their paths to the text, each the project's real path, then `.octoflow-ai/runs/<id>/attachments/` and a name `save` wrote (`<n>-<safe name>`), so that nothing the run's agents can write (a file or directory name in the project, the state's `cwd`) or the client names is spelt into the human's message (`serve::attachments::message_text`); a run whose `attachments/` is reached through a link anywhere below the project's real path is refused (403). It refuses, sending nothing, a path whose name is not one `save` writes, that is not a plain file (a link) directly in that run's `attachments/` once links and `..` in its directory are resolved (403), and files over 25 MiB together (413). A project opened through a symlink gets the real path, which may lie outside the spelling its agents were granted |
  | `POST /agent/attachment?run=ID&role=ROLE&name=NAME` | saves the body, a file's raw bytes, in the run directory's `attachments/` as `<n>-<name>`, n the next free number and name reduced to safe characters (`serve::attachments::save`), and answers `{"path", "bytes"}`, its absolute path and size; its body may be 10 MiB (`MAX_ATTACHMENT_BYTES`), every other POST's 64 KiB (`MAX_BODY_BYTES`). 400 for an empty body, 404 for no such run or role, 409 for a run that is not running. Nothing deletes an attachment; it goes with the run directory |
  | `/events` | a `text/event-stream` of `record`, `files`, `problem` and `listed` events; see Events below |
  | `/setup` | `{"checks", "passed", "adapters"}`: `doctor`'s checks of the project (`serve::setup`), each `{"name", "level", "ok", "detail", "fix"}` of the checks for runs over ACP (`check_acp_setup`), and whether every `required` one is ok; it does not connect the project, so one that cannot be reached is a failed check; `adapters` are `{"agent", "installed", "megabytes", "installing", "error", "warning"}` for each ACP adapter (`Setup::adapters`): with how the latest install serve started goes |
  | `/setup/adapters` | `{"adapters"}`: the adapters as `/setup` gives them, with no check run, which the dialog polls while an install runs |
  | `/setup/checked`, `POST /setup/checked` | `{"checked"}`: whether the dialog need not open by itself (`Setup::checked`: the setup marker is there and the adapter of the default harness, claude, is installed for the current pins); the POST writes the marker |
  | `POST /setup/adapter?agent=NAME` | 202 `{"installing": true}`: starts installing harness NAME's ACP adapter (`acp_adapter`) in a thread of its own, unless an install of it runs, and answers at once; the install takes minutes, and what it could not remove of the old installs is the adapter's `warning`; 400 for a NAME without one, 500 for an install that cannot start |
  | `POST /setup/gate` | `{"files": [{"path", "written"}], "notes"}`: writes the project's missing starter `gate.toml` (`local_gate::set_up`), and no pin, `written` false when it kept one; `notes` are the lines `gate init` said besides (`SetUpReport::notes`), such as the nextest profile a `.config/nextest.toml` it kept needs, `[]` when it said nothing |
  | `/gate` | `{"problem"}`: why the project's machine cannot run the local quality gate, in the words of a gated run's own check (`local_gate::machine_problem`), null when it can; 502 when that cannot be found out |
  | `/workflows` | `{"workflows", "agents"}`: each workflow `run --workflow` offers from serve's configuration directory, with its description, whether its runs watch their pull request (`watch_pr`) and answer its reviews (`answer_reviews`), and its roles' labels, harnesses and models, and the harnesses there are |
  | `/workflow?name=NAME` | `{"name", "built_in", "path", "text", "hand_written", "definition"}`: one workflow to edit (`read_workflow`), `path` and `text` null for a built-in one; 404 for no such workflow, 422 `{"error", "path", "text"}` for a file that does not load, its text the `base` a delete of it takes |
  | `POST /workflow/check` | `{"problem", "placeholders"}` for the body's `{"name", "definition"}` (`check_workflow`), `problem` null when there is none |
  | `POST /workflow/save` | writes the body's `{"name", "definition", "base"}` in canonical form (`save_workflow`) and answers 201 `{"path"}`; 409 when the file is no longer `base`, the text the editor opened (null for a new workflow), 410 when `base`'s file was removed since, 422 for a problem |
  | `POST /workflow/delete` | removes the file of the body's `{"name", "base"}` (`delete_workflow`) and answers `{"path"}`; 400 for a built-in workflow, 404, and 409 and 410 as for a save |
  | `POST /run` | starts the run its JSON body asks for (task or issue, workflow, agent, model, role_agents, role_models, permission_mode, no_pr, worktree, quality_gate, watch_pr and answer_reviews: null for the workflow's) and answers `{"run"}`; see Starting a run above |
  | `POST /resume?run=ID` | resumes the app's run ID as `POST /run` starts one and answers `{"run"}`; 409 for a run in herdr, which resumes from the CLI, and for one whose earlier resume, answered 202, is still starting |
  | `POST /close` | with the body `{"dry_run": true}` says what closing each of the project's runs would do, as `close --all --dry-run` does; with `{"close": [{"run", "detail", "discarded"}]}`, that dry run's `closed` runs, closes those and no other, each only while it would still close as previewed (`close_all` in `cli/close.rs` says how closely); answers `{"runs": [{"run", "outcome", "detail", "discarded"}]}`, from `close_all`'s `RunClosed`s (`ProjectRuns::close_all`, in serve's own process, not a `close` command) |
  | `POST /forget` | with the body `{"dry_run": true}` says what forgetting each of the project's runs would do, as `forget --all --dry-run` does; with `{"forget": ["RUN", ...]}`, that dry run's `forgotten` runs, forgets those and no other, each only while forget may still delete it, read again at its turn (`Sweep::Given`); answers `{"runs": [{"run", "outcome", "detail"}]}`, from `forget_all`'s `RunForgotten`s (`ProjectRuns::forget_all`, in serve's own process) |
  | `POST /stop` | with the body `{"dry_run": true}` says which of the project's ACP runs are running, which the app's Stop all would stop; with `{"dry_run": false}` stops each through its socket, as a Ctrl-C stops a CLI run, and waits for it to be released as interrupted; with `run=ID`, only that run, for the Stop in its header (403 for a run id that is not a plain name, 404 for no such run, 409 for a run in herdr or one whose state.json reads only in part, `{"runs": []}` for one no longer running); answers `{"runs": [{"run", "error"}]}`, from `stop_running`'s `RunStopped`s (`ProjectRuns::stop`, in serve's own process); runs in herdr are left alone |
  | `/close-choice`, `POST /close-choice` | `{"choice"}`: what the app does with running runs when its window closes, `ask`, `keep` or `stop` (`CloseChoice`); the POST saves it |

  `RunServer`'s doc comment is the authority on them.
- **Events.** Each `/events` stream has its own `RunWatch`. It polls `run_states_inside` every second (`SERVE_POLL`), and compares what it reads with what the stream
  last sent. A run whose record changed, other than in what ages (`RunRecord::settled`), gets a `record` event, and one whose
  files changed a `files` event; a run whose `state.json` is gone gets a `record` event with `null`. The first
  poll sends every run; the first that reads the project ends with a `listed` event, once, so that a client
  that reconnected can drop the runs it still shows and was not told of. An unfinished run's files are read on every poll, a finished or failed run's only when
  its record changes. A project that cannot be read gives one `problem` event, and another with `null` once it
  can. A stream with nothing to send writes an SSE comment instead, so a client that has gone is noticed at the
  next poll.
- **Security.** Any local user can connect to a port on `127.0.0.1`, and any web page can ask the browser to.
  So `RunServer` checks every request, in this order. It answers 403 to a `Host` header that is
  not `127.0.0.1:<port>` or `localhost:<port>`, which is how a DNS-rebinding page's requests arrive. It also
  answers 403 to an `Origin` that is not the server's own or one given with `--origin`. The Tauri shell passes
  its webview's origin: `tauri://localhost`, or Vite's dev server under `tauri dev`. It then wants
  the token, 32 random bytes as `secrets.token_urlsafe` wrote them, compared in constant time as bytes
  (`same_bytes`). It may come as `Authorization: Bearer` or,
  for an `EventSource`, which cannot set headers, as `?token=`; without it the answer is 401. A CORS preflight
  (`OPTIONS`) carries no token, so it gets only the `Host` and `Origin` checks, and a 204 that allows `GET` and
  `POST` with `Authorization` and `Content-Type`. `Access-Control-Allow-Origin` echoes only an origin that passed. `ProjectRuns` lets a
  run id or file name be only a plain name (`plain_name`: no `/`, not `.` or `..`) and refuses `state.json`.
  It refuses such a path before anything is read (`RunReadError::Refused`), which the server answers with 403. A
  symbolic link is followed only as far as it stays inside: a file that, links resolved, is not in its run
  directory, links resolved, and every file of a run directory that is not in the project's `.octoflow-ai/runs`,
  are refused with 403 by `/file` and left out of `/files` and the event stream's `files` events. A run whose
  `state.json` is refused so is no run: `/runs` and the stream's `record` events leave it out, as a run without a
  `state.json`, `POST /close` and `POST /forget` neither list nor act on it (`RunScope::Inside`), and `/agent` answers
  404. A run whose `state.json` names a run other than its directory's name is that directory's run, unreadable
  (`SavedRun::read`), as the CLI lists it, so nothing acts on the run it names. The links are resolved on the
  project's host, over SSH too (`Host::run_states_inside`, `run_state_inside`, `run_files_inside` and
  `read_inside`); the engine's own reads of a run's files and states still follow them. An agent is named only by its
  run and role, which `ProjectRuns` looks up in the run's `state.json`, so a client can read or type into no other
  herdr agent; a POST body is read to at most 64 KiB (`MAX_BODY_BYTES`), an attachment's to 10 MiB. An attachment is
  written only in its run's `attachments/`, a directory itself and not a link, under a name of safe characters and a
  number it does not take from another (`O_EXCL`), and a message names only plain files directly in that
  directory under names `save` writes, spelt from the project's real path and the run's constant place below it, so
  no client writes elsewhere and the list names no
  other file and carries no text but those paths. The run's own agent, which can write in the run directory, cannot
  lead an upload out by putting a link at `attachments/`: `save` opens the directory once, refusing a link, and lists
  it, creates the file and removes a cut one through that descriptor. A link at a directory above it (`.octoflow-ai`,
  `runs`, the run's own) is still followed (`TODO.md`, "An upload follows a link above `attachments/`").
  `POST /run` runs a command a client chose only within `run`'s flags: the program is serve's own, each flag's value is joined to its flag and the task comes
  after `--`, so no value is taken for another flag, and the words are the process's arguments, never passed through
  a shell.
- **Streams.** An event stream to an HTTP/1.1 client is chunked, so that it ends with its last chunk at a stop; to
  an HTTP/1.0 client it ends with the connection. The malformed requests tiny_http answers abruptly or
  silently are `TODO.md`'s Open issue "serve answers some malformed requests abruptly or silently".

## The desktop app: `ui/`

A Vite + React + TypeScript frontend in `ui/src/`, in a Tauri 2 shell in `ui/src-tauri/` (`create-tauri-app`'s
layout). Tauri rather than Electron, as it shows the frontend in the system's own webview rather than bundling a
browser, at a far smaller download.

- **Shell.** `src-tauri/src/lib.rs` links the engine (`octoflow-engine`), so the app's executable, `octoflow`
  (`mainBinaryName` in `tauri.conf.json`), is the orchestrator too. In `setup` it starts its sidecar,
  `Sidecar::of_app`: its own executable as `serve --until-stdin-closes --origin <the webview's origin>`, which is the
  CLI below. It reads the first line and keeps the URL, the token and the project, or why it failed, which is what the
  sidecar wrote to standard error when it wrote anything, for the `server` command; the project is the checkout the app
  was built in for a development build (`tauri dev`), null otherwise. That `Connection` also carries the release
  version, the engine's `octoflow_engine::VERSION`, which `--version` prints too. With no checkout and no project
  open when it last closed, the frontend asks for a project folder. It stops the sidecar on `RunEvent::Exit`, with
  SIGTERM and, if it still runs `SIDECAR_STOP` later, SIGKILL (`Sidecar::stop`); serve's stop waits, for less than
  that (`STOP_COMMANDS_WAIT`), for the commands it runs, an adapter install's npm among them, to be gone, so that none
  outlives it. The sidecar's standard input is a pipe the app holds, so serve stops too when the app dies without that
  event. A sidecar that prints no first line within `SIDECAR_START` is killed, and that is the `Connection`'s reason
  (`spawn`). The webview's CSP
  allows connections only to itself, Tauri's IPC and `http://127.0.0.1`. Every link that leaves the app, About's and
  each run's pull request, is an `OutsideLink` (`ui/src/components/OutsideLink.tsx`), which asks the shell's
  `open_outside` command for an `Outside`: an `https` page by its URL (anything else is refused) or a bundled license
  file by its name, never a path. The shell runs `xdg-open` (on macOS `open`) on it in the user's shell's environment
  (`UserShell`): run in the window's, an AppImage's would start the browser against the bundle's libraries. That
  is also why no opener plugin is used: it opens in the window's process's environment.
- **CLI.** Started with arguments, `main.rs` runs none of that: before GTK or WebKit start a thread, `lib.rs`'s
  `cli` takes the command line and `Cli::run` runs the engine's `cli::main` with it in the app's own process, and
  ends as the engine's `octoflow` does (`interrupt::exit`), so the terminal, the exit status and the signals
  sent to the app are the CLI's; a user's directory that is gone prints why and exits 1. So the AppImage is the
  CLI too. Run without FUSE, the process its caller started is the AppImage's runtime, which stays the CLI's
  parent and passes on no signal: the CLI asks for SIGTERM when that parent dies (`stop_with_appimage_runtime`,
  prctl(2)'s parent-death signal), so whatever stops the runtime stops it by SIGTERM. On macOS, a lone `-psn_`
  argument, which a Finder launch may pass, opens the window. The app is built for Linux and macOS only (`lib.rs`'s
  crate doc).
- **The user's shell.** Before the engine starts, `Cli::enter` makes the process's environment and directory
  `UserShell`'s (`UserShell::enter`), not the ones the app was started with; the sidecar, being the CLI, does so
  itself. Only an AppImage makes them differ: its `AppRun` points path lists, `PYTHONHOME` and GTK's variables
  into the bundle and starts the app in `$APPDIR/usr`, and so does an extracted one's `squashfs-root/AppRun`.
  `UserShell` drops the bundle's entries and variables (its constants list them), naming the bundle by `$APPDIR`
  and by what that resolves to, and names the directory the AppImage was started from, `OWD`, or `PWD` where an
  extracted AppImage sets no `OWD`, so the engine, which reads the process's environment and directory where it
  needs them, and every process it starts see the user's. The process that shows the window keeps the bundle's,
  which its GTK needs. Decided against: serving the window in the app's own process (`TODO.md`, Open issues, "The
  desktop app as the terminal client too").
- **Frontend.** `api.ts` types the protocol: `RunRecord` mirrors the engine's (`cli/listing.rs`), `RunRequest` is `POST /run`'s body, and
  `Api` builds the URLs and makes the requests. `hooks.ts`'s `useRunStream` opens the `EventSource` and folds its
  events into a `RunsState` with `runs.ts`'s `applyEvent`. A project starts from no runs. A reconnect keeps the runs
  shown, so that an open run's detail stays mounted, until the new stream's `listed` drops those it did not send. `runs.ts` also holds `progress` (every stage of a run from its start: its steps, `quality` after
  each step the quality loop follows, `publish` when the run opens a pull request, each with its turns and its
  state; the overview's `StepProgress` and the run detail's `RunMap` both draw it) and the wording helpers, which follow `format_age` and `run_round`. A `RunEntry` keeps when its record
  arrived, so `heartbeatAge` ticks with `useNow` between events. `projectTabs.ts`'s `useProjectTabs` keeps the open projects, one tab each, and which of them reopen at
  the next start. The components are `OpenProjectDialog` (the tab strip's "+"), `RunsOverview`,
  `RunForm` (a new run, selected once `POST /run` answers; its Edit… and New… open `WorkflowEditor`), `SetupDialog`, `About` (the logo's button opens it),
  `NeedsYouDialog` (what the open projects' runs ask of the user, `runs.ts`'s `runAsks`, over whatever the window shows; `App` lifts each tab's run view, the run and its detail's tab and agent, so that it can leave out what the user is looking at and its Open run can show the agent's tab; `hooks.ts`'s `useAskNotices` tells the desktop of a new ask while the window is not focused, through `AppWindow` and `tauri-plugin-notification`'s `notify` command),
  `CleanUpDialog`, `ForgetDialog` (the overview's "Delete closed runs…"; both preview their sweep, then apply it, through `hooks.ts`'s `usePreviewedSweep`), `SettingsDialog` (the top bar's "Settings…",
  where the close choice is set), and `WorkflowsDialog` (the top bar's "Workflows…", which reaches no project) with its
  `WorkflowEditor`, each a `Dialog` (modal: the window behind it inert; Escape does what the front one's `onEscape` says, and it gives the focus back on closing), `CloseGuard` (asks, when the window is closed with typed work unsaved, which the editor and the run form hold in `UnsavedWork` (`ui/src/unsaved.ts`), whether to drop it, and with ACP runs running, whether to keep them running or stop them; Tauri's `onCloseRequested` in the webview, no close handler in Rust; its `leave` asks the same for `UpdateBanner`), `UpdateBanner` (offers a newer release, checked through the shell's `check_update` at start and at most once a day, and installs it through `install_update` as `CloseGuard`'s `leave` takes the app out, the window held meanwhile), `RunDetail`,
  `AgentPanes`, `StepProgress`, `RunMap` (the run as an octopus, hand-written SVG: `runMap.ts` places the arms and
  shapes them, and a `requestAnimationFrame` loop sways them unless the viewer prefers reduced motion), `Conversation` (an
  ACP run's agent tab: its journal as text, collapsed thoughts, tool calls and permission buttons, and a message box
  while the run waits on the human) and
  `RunFileView`, which renders a `.md` file with `react-markdown` and `remark-gfm`, raw HTML skipped, any other as
  plain text, and fetches it again whenever its mtime or its size changes.
- **Tests.** Vitest with React Testing Library in jsdom: `App.test.tsx` replays `test/recorded-stream.json`
  through `test/fakes.ts`'s `FakeEventSource`, with `fetch` stubbed. The recording is the events a real
  `serve` sent over a scripted run: the e2e test `app_event_stream` (below) fails when serve no longer sends them,
  and `recording.test.ts` when a record in them has other keys than `api.ts`'s `RunRecord` and the types in it, so a
  key added or dropped on either side fails a build. `runs.test.ts` and `runMap.test.ts` cover the pure helpers, `RunMap.test.tsx` the map as a reader gets it,
  `Workflows.test.tsx` the workflow list and editor against `stubServer`'s workflow endpoints, and `CloseGuard.test.tsx` the close dialog and the setting, closing a `FakeWindow`. `cargo test -p octoflow-ui` starts
  and stops a real sidecar.

## Tests

`cargo test --workspace` runs every test but the desktop app's frontend's (`npm test` in `ui/`, Tooling below): the
engine's (above), the desktop shell's and xtask's, among them `xtask/tests/fetch_gate.rs` and
`xtask/tests/change_file.rs`, which cover the scripts of `ci/` they are named for.

`engine/e2e/` (package `octoflow-e2e`) holds the e2e scenarios, which run the engine as a program, with nothing of
it imported; they are the only test of a run from start to verdict. Each scenario in `tests/e2e/scenarios.rs`
scripts a `World` (`tests/e2e/world.rs`): a git project on `main` with a bare `origin` beside it, the fake herdr, gh
and ssh first on `PATH` and the real gitleaks after them (TODO.md says what a missing one does), a fake octoflow-gate for the local gate's job, and PyPI
behind an HTTPS proxy, served from the test process (`tests/e2e/servers.rs`). The fakes are `[[bin]]` targets of the
package (`src/bin/`, their logic in `src/fakes.rs`), so that its test finds them by `CARGO_BIN_EXE_*`; they and the
test share the ledger (`src/ledger.rs`, under `flock`). The World runs `E2E_ENGINE`'s binary when that is set, as
Jenkins's Test stage sets it to the build it made for coverage, else builds the checkout's with cargo, killing and
resuming it where the scenario says, and records, normalized by `src/normalize.rs` (times, run ids, pids, hashes, its
own paths and ports): each invocation's exit status, the output programs read whole and other output only as its facts;
the commands herdr and gh got and the requests PyPI got, in order, with `state.json` wherever it changed between them;
the run directory's files; and both repositories' refs, commits and working trees. A scenario whose record differs from
`recorded/<scenario>.json` fails, naming where. `E2E_RECORD=1 cargo nextest run -p octoflow-e2e` writes recordings
instead, for a scenario added since or a change to what the engine does, whose recording is then a review of it. One
test beside the scenarios, `app_event_stream`, keeps a recording outside the package:
`ui/src/test/recorded-stream.json`, the events the desktop app's tests replay, which `tests/e2e/app_recording.rs`
folds from what a real `serve` sent after each step of two scripted runs, with fixed stand-ins for what the clock
decides. A kill ends the engine's group and each process below it, since the engine runs each command in a group of
its own.

One scenario is no recording: `real_gate` (`tests/e2e/real_gate.rs`) runs a quality round on a real octoflow-gate
release, the one the engine has built in, downloaded for real, on a project whose one test needs nothing but sh. It
kills the engine while the gate's test runs and resumes, then has the round fail on that test and pass once the
Builder answers it, and asserts what the engine made of the release's output (the end of the killed round's test, the
rounds' verdicts, the quality file the Builder gets), not the release's wording. It needs the network and Linux
x86_64, so it runs only under `OCTOFLOW_REAL_GATE=1`, which Jenkins's Test stage sets, with the release kept in
`OCTOFLOW_GATE_CACHE`, else the developer's own cache; elsewhere it passes at once. `OCTOFLOW_GATE_TARBALL=<absolute path
to octoflow-gate-<version>.tar.gz>` runs it on that tarball instead, a gate release candidate. With `cargo xtask
raise-gate-pin`, it makes a raise's pull request the test that octoflow can drive the release it raises to.

The package's other test, `tests/docs/`, holds the README and `docs/` to the code: each command the docs run takes the
flags they give it, usage.md's flag table gives each flag the commands that take it, every flag is documented, the
names they give in backticks exist, and every relative link and its anchor resolve. It reads the commands and flags
from the help of the same binary the scenarios run (`src/engine.rs`), and the names by parsing `engine/src` and
`ui/src-tauri/src` with syn. Each failure names `file:line`.

Golden files hold generated text to a reviewed copy of it under `tests/golden/`, so a change to that text is reviewed
as the diff of its golden files. They hold the engine's prompts: each step's prompts in each built-in workflow, as
`Workflow` renders them, to a file per workflow, round 1 and, for the steps the review loops over, round 2 as the
running session and a fresh one hear it; the engine's `workflow/tests/default_prompts.rs` holds the
engine to them. The e2e scenarios record round 1 of each workflow as sent, so a reworded prompt fails both. Of round 2
of the other workflows and of a fresh session's prompts, the recordings hold only the templates, in `state.json`; the text as
sent, placeholders filled in and a fresh session's prompt put together, only the golden files hold. The engine's other
texts, its follow-up prompts, notes, commit messages and pull request bodies, have no golden files: the scenarios record
them as sent, where one reaches them. GitHub #347 lists the texts neither reaches.

xtask's tests (`xtask/tests/`) cover the eval runner, `cargo xtask eval` ([Evals](design.md#evals)), with the
`fake-engine` binary as its engine, a program that plays a scripted run in the clone, and the eval tasks: each bundle
is of its source, and each hidden test rejects its task's starting point and accepts a solution of it. No agent runs in the suite, and no request leaves the machine.

## Tooling

- `pyproject.toml`, with `uv.lock` and `.python-version`: not a Python project, but the quality gate's toolchain, the
  Markdown linter the gate runs, pymarkdown, in the `dev` group, the Python it runs on, and its rules.
- `ui/package.json`: the desktop app's npm scripts, `dev`, `build`, `test`, `typecheck`, `lint` and `tauri`. Its
  `.npmrc` sets `legacy-peer-deps`, because npm 9.2 as Debian ships it cannot resolve Vitest's optional peers.
  Jenkins runs the frontend's `typecheck`, `lint` and `test`, and the shell's tests under cargo-llvm-cov.
- `Cargo.toml`: the Cargo workspace, whose members are the engine (`engine/`, `octoflow-engine`, whose version is
  `0.0.0` in the tree and the release's in a release build, which stamps it, `ci/stamp-version.sh`), its e2e scenarios (`engine/e2e/`), the desktop shell
  (`ui/src-tauri/`) and the repository's chores (`xtask/`, run as `cargo xtask <command>` through `.cargo/config.toml`'s
  alias: `eval`, the eval set's runner, and `bundles`, which builds its tasks' bundles), with one `Cargo.lock`, the lints every member takes
  (`[workspace.lints]`), and `rust-toolchain.toml`, the toolchain and components the Jenkins agent's image has.
- `packaging/build-desktop.sh`: builds the desktop app with `tauri build`, at the release's version,
  through a release config the script writes and merges over `tauri.conf.json`, which bundles nothing. The app is
  the one executable in it. On Linux `tauri bundle` then makes the AppImage from the built program, tried up to three
  times. It writes
  `dist/octoflow-desktop-<os>-<arch>` `.deb` and `.AppImage` on Linux, `.dmg` on macOS (signed ad hoc),
  each with its `.sha256`, and refuses a bundle without `build-binary.sh`'s third-party
  licenses, which it bundles as the resource `THIRD-PARTY-LICENSES.html`, and a `.deb` without the shell completion
  scripts of `packaging/completions/` at bash's, zsh's and fish's vendor paths (`generate.sh` there writes them from
  the program; `engine/tests/program.rs` fails while one differs). Beside the licenses, as
  `THIRD-PARTY-LICENSES-NPM.html`, go the licenses of the npm packages the app's window bundles, which
  `ui/scripts/npm-licenses.js` writes after `npm ci` to `dist/octoflow-desktop-npm-licenses.html`, the release's
  copy: every package of `ui/package-lock.json`'s production tree, and the build tools that add code of their own to
  the bundle (the script's list of them: Vite and Rolldown), with the license text `node_modules` holds for it and,
  for a build tool, its third-party notices,
  and a package under no license `packaging/about.toml` accepts fails the build. On Linux it then runs the AppImage as the
  CLI from a temporary directory: `--help` and `workflows` exit 0, a stand-in `herdr` that `doctor` starts gets no entry of the
  bundle in `LD_LIBRARY_PATH` and no `PYTHONHOME`, `APPDIR`, `APPIMAGE` or `GTK_PATH`, and `serve` runs in that
  directory, read from its `/proc` entry, and stops when the AppImage's runtime does.
- `packaging/build-binary.sh`: builds `dist/octoflow-<os>-<arch>` (`linux-x86_64`, `macos-arm64`), the engine's
  `octoflow` binary, `cargo build --release --locked`, and its `.sha256`, then smoke-tests it: `--help`, and
  `workflows` lists `default`. Before the build, cargo-about writes `dist/octoflow-third-party-licenses.html`, the
  license texts of the crates in the binary and the desktop app, by `packaging/about.toml` and `about.hbs`; a crate
  under a license `about.toml` does not accept fails the script.
- `Jenkinsfile`: `uv lock --check` and `uv sync --frozen` for the gate, the Cargo workspace's tests with line coverage
  (`cargo llvm-cov nextest`), a UI stage that runs `ui/`'s `npm ci`, `typecheck`, `lint` and `test`, failing the build
  before the gate, a Gate stage that runs the octoflow-gate release `ci/gate.pin` names and archives `quality.md` and
  `quality.json` (see [quality gate](quality-gate.md)), and a Package stage that runs `packaging/build-binary.sh` and
  `packaging/build-desktop.sh`. On `main` a Release stage publishes the version derived from the change files
  (`docs/releases/changes/`) merged since the last release (`ci/next-version.sh`), stamped into the build before
  Package (`ci/stamp-version.sh`), as a GitHub release, with the Linux binary and the Linux desktop app, each with its
  `.sha256`, and `octoflow-third-party-licenses.html`, in one `gh release create`, and the change files' notes
  (`ci/change-notes.sh`) before GitHub's generated notes. A pull request build into `main` fails its Version stage
  unless the pull request adds one change file with a valid level or changes only docs, tests, CI or repository
  tooling (`ci/change-file.sh` lists those paths), so that every merge into `main` that reaches users is released.
- `.github/workflows/automerge.yml`: keeps auto-merge on for a pull request into `main` from a branch of this
  repository, so it merges with a merge commit once Jenkins' required check passes; its header lists the pull
  requests it leaves to a human.
- `.github/workflows/macos-binary.yml`: Jenkins has no Mac, so it runs `packaging/build-binary.sh` and
  `packaging/build-desktop.sh` on `macos-latest`. When a release is published, or by hand for an existing tag, a
  second job uploads `octoflow-macos-arm64`, `octoflow-desktop-macos-arm64.dmg` and their `.sha256` to that release
  with `gh release upload --clobber`; with only `contents: write`, it never creates a release or a tag. Two more jobs,
  the only ones given the `release` environment and so the updater's signing key, publish the desktop app's update,
  signing with `tauri signer sign`. `updater-linux`, which waits for no other job, uploads the `.sig` of the release's
  AppImage and a `latest.json`, which `ci/updater-manifest.sh` writes, for Linux, keeping the macOS app if the
  `latest.json` it replaces names it. `updater`, after it and the second job, uploads the macOS app's tarball with its
  `.sig` and, last, the `latest.json` for both. For a pull request that touches the packaging, the UI or the engine, it
  only builds, with `contents: read`, as an advisory check. Everything else stays in Jenkins.

How to set Jenkins up for it is in [quality-gate.md](quality-gate.md).
