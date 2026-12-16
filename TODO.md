# TODO

What is known to be open in the engine (`engine/`), the desktop app (`ui/`) and CI, and why. A fixed entry
is deleted; git history and the release notes (`docs/releases/`) keep what was done. An entry that a fix only narrows
is rewritten to say what is left. The quality gate's entries moved with it to
[octoflow-gate's TODO.md](https://github.com/DavidSiegl/octoflow-gate/blob/main/TODO.md) and left this one on
2026-11-06 (gate-standalone/10).

## Planned

- **The e2e scenarios: what they do not record.** `engine/e2e/` runs 49 scenarios against the engine as a program and
  compares each with its recording (docs/architecture.md, Tests); a scenario's recording is a review of the engine's
  behaviour. Not covered, and accepted
  as known gaps (the user's ruling, 2026-11-11), since unit tests cover each harness's arguments and its token
  parsing: the harnesses other than claude and codex starting
  an agent (only their arguments differ); a session log's token counts (every turn records `unknown`); `--timeout` and
  the stall notice, which take real minutes; round 2 of the workflows other than `default` and
  a fresh session's prompts as sent, whose templates only the recorded `state.json` holds and whose text only golden
  files hold (docs/architecture.md, Tests). Where gitleaks or openssl is not on PATH, every scenario fails naming it: a
  skip would pass a machine that checked nothing, and the gate's test-integrity check fails an added skip (the user's
  ruling, 2026-10-27); Jenkins's Install stage downloads the pinned gitleaks (`ci/install-tools.sh`). What a record
  holds by design, each a choice a later ticket may revisit: output a human reads (logs, errors, `show`, `list`,
  `prune`) as its facts (`normalize::facts`), not its words; a run's files listed by modification time, as `/files` and
  the event stream list them, sorted by name, since seconds of the clock decide that order; ssh's commands not at all,
  only what they did; doctor's lines without git's, which is the host's. Two more are recorded as decided
  against below: the `state.json` saves between two commands, and serve's events between two checkpoints. One engine run
  takes 2 to 25 seconds a scenario (25 for serve's event stream). Decided against (2026-10-27): scenarios as data files the harness interprets, which needed a
  language of their
  own for kills, takeovers and serve's stream; a cassette of the expected requests that the fakes answer in order, which
  breaks on every count of polls; and a stub gitleaks where none is installed, which would record what no engine run
  with gitleaks does. Decided against too (2026-10-27, orchestrator-test-methods/06): golden files of the engine's
  follow-up prompts, notes, commit messages and pull request bodies, which the recordings hold as sent where a scenario
  reaches them.

- **The eval set: what it does not cover.** `cargo xtask eval` (live-checks/04, docs/design.md, Evals) runs
  the engine as a program, `run --no-pr --spec`; it runs `EVAL_ENGINE`, else the checkout's own build. Decided
  against (the user's ruling, 2026-11-11): an `eval` command of the engine's own, since evals are a
  developer's chore, not a user's feature. Not covered: the quality gate, which a trial
  runs only given `--quality-gate local` after `--`, and then by an empty `gate.toml`, since the toy repositories have
  none, so `quality rounds` stays 0; a `--worktree` or `--machine` run, which the runner refuses; and an interview, which `--spec` skips.
  Decided 2026-10-28.

- **No notice reaches anyone away from herdr or the desktop.** The engine tells of a role needing you, blocked or
  waiting, a run's end and a conflict only through herdr or the fixed desktop command (`DesktopNotify`,
  `engine/src/workflow/system.rs`; docs/design.md, When the orchestrator needs you), and a blocked report waits with
  no timeout, so an unattended `drain` or a `--machine` run sits until someone looks. herdr's own notices (0.9,
  `[ui.toast] delivery`) reach only an attached client and run no hook, so they don't close this. What would close it: a notify
  command of the user's (a flag or a config key) run with each notice's title and body beside the existing notifier,
  detached so a slow one stalls no turn, its failure reported once as `DesktopNotify` reports a missing command; then
  `curl` to ntfy or a Slack webhook reaches a phone. Change file `minor`. From the project review of 2026-12-13 (P2,
  chosen).
- **What a run cost shows nowhere without jq.** Turns' tokens are in metrics.json only (`engine/src/summary.rs`,
  `run_metrics`), totalled by the README's `jq` recipe, and summary.md's turn table has no tokens column. A herdr run
  of agy, codex or opencode records `"unknown"` (docs/design.md, Token usage), and ACP's `usage_update` cost is not
  read. What would close it, smallest first: `metrics --summary` (a table, `--json` for scripts) of totals per run,
  role and model, and a tokens column in summary.md; then the cost an ACP agent reports, where any does; then codex's
  rollout files (`~/.codex/sessions/YYYY/MM/DD/rollout-<time>-<session>.jsonl`, `token_count` events, as of 0.160.1)
  behind a drift test. Change file `minor`. Deferred 2026-12-13: a convenience over data already recorded for claude,
  pi and every ACP run, not worth tickets ahead of the review's other proposals (project review 2026-12-13, P5).

## Open issues

- **The desktop bundles carry version 0.1.0 whatever the release.** Found in desktop-auto-update/03:
  `ui/src-tauri/tauri.conf.json` takes its `version` from `ui/package.json`, `0.1.0`, which `ci/stamp-version.sh`
  does not stamp, so the `.deb`'s package version, the macOS bundle's `Info.plist` and Tauri's `package_info()` say
  0.1.0 in every release. The updater compares against the engine's version instead (`updater`,
  `ui/src-tauri/src/lib.rs`), so updates are unaffected. What would close it: stamping the release's version into the
  Tauri config at build time too (packaging/build-desktop.sh already merges a release config over it).

- **doctor cannot see a renamed flag of claude, agy, pi or opencode.** Review 523 (F1, ruled 2026-12-15): "Only
  codex (clap) validates the other arguments before acting on `--version`. … `claude --bogus-flag --version` prints
  `2.1.347 (Claude Code)` and exits 0. The same holds for `opencode` (v2.0.24), `pi` (1.5.0) and `agy` (1.5.11)." So
  doctor's flag check (`takes_its_flags`, `engine/src/cli/doctor.rs`) skips a harness that takes an unknown flag
  beside `--version`, and an upstream rename of `--permission-mode`, `--resume`, `--mode` or `--session` still shows
  only at a run's first turn. What would close it: matching each flag set's flags against `<kind> [resume] --help`
  for those harnesses, behind a drift test of each help's shape.
- **A named bot's reply may open its thread once the comment it answers is deleted.** Review 521 (R2-F1, S3; deferred
  by the user, 2026-12-14): "a reader who deletes their opening comment turns the bot's prompted reply into the
  thread's opener". `review_thread_nodes` (`engine/src/host.rs`) heeds a named bot's comment only when it opens its
  thread and GitHub gives it no `replyTo`; if GitHub drops a reply's `replyTo` once its parent is deleted, and keeps
  the reply, a reader without write access can prompt a named bot, delete their own comment, and have the bot's reply
  reach the Builder as a writer's and start a review round. GitHub's docs do not say which. What would close it: a
  one-off check on a scratch pull request (open a review thread, reply from another account, delete the first comment,
  read the reply's GraphQL `replyTo` and REST `in_reply_to_id`, or see the thread gone); then, if `replyTo` survives,
  delete this entry, and if it does not, heed bot comments by a signal the deletion keeps (REST `in_reply_to_id`, if
  that survives) or by none.
- **A watch that stopped still words its last stage.** Review 519 (F5): `RunState::watch_words`
  (`engine/src/state.rs`) reads only `watch` and `open_questions`, which a failed or interrupted watch keeps, and
  `resume --no-watch-pr` leaves as they were, so `show` says "waiting on your answer in 2 review threads" (or "checks
  pending") for a run nothing watches any more. Older than the question words, which make it more misleading. What
  would close it: `watch_words` returning None, or a stopped stage's words, once the run is not in phase watch or not
  running, `show` and the run record deciding which.
- **A review round's replies are posted without a secret scan.** Review 514 (S2): "A Builder that puts a secret in its
  reply — through S1's injection, or unprompted, quoting an env value, a token from a config file or a log it read while
  re-running the verification — has it posted as a public comment on the pull request with the human's own gh account;
  the run's every other route to GitHub (commits) passes gitleaks first." `post_replies`
  (`engine/src/workflow/watch.rs`) posts the Builder's text as written; strangers' comments no longer reach the Builder
  (S1), which narrows the injection, not the leak. What would close it: a `Host` scan of a text with the run's gitleaks
  rules (`gitleaks stdin`), a reply with a finding left unposted and the round stopped for the human, as a secret in a
  fix round's commit stops its push.
- **One Ctrl-C of a drain prints the interrupted note twice.** Review 515 (F9): "On one Ctrl-C the interrupted note
  prints twice: once from the child, through its own `exit_code`, and once from drain for
  `Stop::Interrupted(Some(..))`." The child run shares drain's terminal (`ProcessChildren`, `engine/src/cli/child_runs.rs`) and
  prints its own note; drain's `record_end` (`engine/src/cli/drain.rs`) then ends interrupted naming the same run, and
  `main` prints the note again. With `--jobs` above 1 and a single run interrupted it is the same, the child's copy
  prefixed. What would close it: a way for a command to end interrupted with its note already printed
  (a `Stop` case that `exit_code` ends with EXIT_INTERRUPTED and no note), taken by drain when its child saved its
  state, with a test that drain's own standard error carries no note then.
- **A stop while evals/weekly.sh publishes sends nothing.** Review 517 (F7): "Under the cgroup-wide SIGTERM a stop
  while publish runs also kills the eval-compare, commit or push in flight, and the trap only exits." The script's
  header says so (`stopped` in `evals/weekly.sh`); publishing takes seconds of the run's hours, and the next run's
  `already_sent` lets a week whose push never happened run again. What would close it: KillMode=mixed in the unit
  (docs/design.md, The weekly run), with the script running each eval in the background so that its trap fires while
  one runs, and passing the stop on to that eval as the SIGINT xtask waits for (`xtask/src/process.rs`); a test that
  stops the script during its push.
- **A run closed a moment ago still reads as running to list's waiting reason and serve's journal and file reads.**
  `run_record` (`engine/src/cli/listing.rs`) takes `running` from `SavedRun::health`, so a run closed while blocked or
  mid-interview shows a `waiting` of blocked or interview until its beat goes late, and serve's `asks`
  (`engine/src/serve/runs.rs`) reads the journals of a closed "acp" run for as long, its record's `health` being
  Running. `RunWatch::changes` (`engine/src/serve/runs.rs`) takes a run as finished only when its record's `health` is
  None, so a closed run's files are listed again on each poll, and, review 510 raised, for a run closed while stale with
  no error that never stops. Found beside todo/178, which moved the commands that act on a run to
  `Condition::running_why`. What would close it: the three asking the condition, with a test of a blocked run closed a
  moment ago and one of a run closed while stale.
- **No test fails if an xtask test starts git with a plain `Command::new`.** Review 487 (F2): "no test in the suite
  fails if a plain `Command::new("git")` comes back"; only running the suite with GIT_DIR set to a throwaway repository
  (todo/153's A1) shows it. Every git an xtask test starts, and every ci script that runs one, now goes through
  `xtask::command`, whose stripping of the hook's repository variables `process/tests.rs` pins; a new test that bypasses
  it is not caught. What would close it: a gate or Jenkins step that runs `cargo nextest run -p xtask` with a decoy
  GIT_DIR and checks it is untouched.
- **No test fails if `Host::restore` goes back to `git restore --pathspec-from-file`.** Review 483 (F2):
  restore-tree-argv-flake/01 replaced it with `checkout-index` from a temporary index (`engine/src/host.rs`), but
  the old command is only some 5 to 7 times slower at test sizes (20000 short paths: 69 s against 13 s, load ~32), so
  no size makes it pass Host's 60 s timeout on an idle agent while the new one stays well under it on a loaded one,
  and a timing bound would be a flaky test of its own. Only Jenkins timing out again would show the regression. What
  would close it: a check of the git command Host::restore runs (a recording Host), if one is ever worth its cost.
- **The usage test's HANG can still miss its SETTLE_MS on a loaded machine.** Review 505 (F2), after todo/155 timed
  SLOW from SETTLE_MS: in `the_usage_of_a_prompt_pending_at_an_end_a_restart_or_a_settle_is_recorded`
  (`engine/src/acp/tests.rs`), HANG "still has to read the cancel, `cat` `hung.$$` and reply within SETTLE_MS (2 s
  under test), as before", so "under heavy load the test can still fail with 'HANG at ending 1/2', and no open issue
  records that now". The engine kills the agent once that wait is up, so no wait in the test can help. No sighting
  yet. What would close it: a sighting that shows the fake agent's reply to a cancel is what is slow, and then a
  cheaper reply to it (no `cat`, no sed per message), or accepting it as todo/152 accepted the e2e waits.
- **On Linux the window's title bar can leave the theme Settings picked.** todo/129, todo/160: tao's portal listener
  puts the system's scheme on the title bar when it changes, over "Always light" or "Always dark", until the next
  pick; and with a dark-named GTK theme (`gtk-theme-name=Adwaita-dark`) "Always light" leaves the title bar dark, as
  `gtk-application-prefer-dark-theme` false, all `draw_theme` (`ui/src-tauri/src/lib.rs`) sets, does not switch the
  theme's name. Where the settings portal cannot be read (none installed, no `org.freedesktop.appearance` key, no
  session bus), "Follow the system" still leaves the window in the last fixed theme until the next start (review 491,
  F5). What would close it: `draw_theme` setting the theme's name with the scheme it reads, rather than only
  prefer-dark, and reading the scheme from gsettings (`org.gnome.desktop.interface color-scheme`) where no portal
  answers; tao's listener is upstream's to stop overriding a fixed theme.
- **Two orchestrators of one run directory can remove or block each other's socket.** Review 493 (F2, F8): with
  nothing locking `Listener::bind` and `Listener::drop` (`engine/src/acp/socket.rs`), a second orchestrator of the
  same run directory racing the first has four windows. (1) Bind, between `UnixListener::bind` and its
  `symlink_metadata`: a second bind's `remove_file` and `bind` there leave the first with the second's device and
  inode, so the first's drop, at any later time, removes the second's live socket and record. (2) Bind, between its
  `remove_file` of an old socket and its `bind`: a second bind there makes the first fail with EADDRINUSE, so that run
  has no socket. (3) Drop, between `symlink_metadata` matching its own inode and `remove_file(&self.path)`: "a second
  orchestrator of the same run directory can `remove_file` and re-`bind` the path, and the first's `remove_file` then
  unlinks the second's live socket, and its record too". (4) Drop, between `remove_file` and reading the record: a bind
  there writes a record naming the same path, which drop removes, leaving a live socket that serve's `conversation`
  (`engine/src/serve/runs.rs`) shows as not answerable. Only between the user's own orchestrators, and narrower than
  before todo/163. A flock on the socket's directory closed them but let another local user hang a drop on a recreated
  `/tmp/octoflow-<uid>/` and failed every bind on NFS or CIFS (round 2, F5-F7), so it was taken out. What would close
  (1) and (2): binding at a temporary name in the same directory, taking its device, inode and mode there, and
  `rename`-ing it over the path, which needs no `remove_file` before it. (3) and (4) need a removal that names the inode
  it removes (none in POSIX), or a lock that a foreign directory cannot hold up and that NFS supports, such as an fcntl
  lock on a regular file of the run directory, taken with a bounded wait.
- **The clean-up dialog's runs it could not look at are silent markup.** Review 495 (round 1, not recorded): its "N
  runs could not be looked at, so they stay open" (`ui/src/components/CleanUpDialog.tsx`, a `<p className="problem">`)
  is not said by a screen reader, while the sweep's error beside it is a `Failure` since todo/166. What would close
  it: make it a `Failure`, or `role="status"` if it is not a failure of what the user asked, with a test that finds it
  by role.
- **The app's start waits on the home directory with no bound.** Review 452 (F2): `App` (`ui/src/App.tsx`) shows the
  projects once both `connect()` and `homeDir()` settle; a rejection becomes null, but a homeDir IPC that never
  settles leaves the window on "Starting the orchestrator…" with the server up and no error. Before todo/131 only the
  project dialog's Open and Choose… waited on it. Tauri's path plugin answers or rejects, so this is not seen. What
  would close it: bound the wait (null after a second or so), if it is ever seen to hang.
- **A reply for a needs-you ask that has gone lands on a new ask with the same id.** Review 496 (raised, pre-existing):
  `settle` in `ui/src/components/NeedsYouDialog.tsx` is bound to the ask's id, so a reply that comes back after its ask
  left `asks` and a new ask with the same id arrived (a role's next wait for a message) lands on the new ask, against
  the component doc's "a later ask with the same id ... is a new one". What would close it: tie a reply to the ask it
  answered, not only its id, e.g. by a per-send token that `settle` checks before writing.
- **The window's CSP may still allow Windows's IPC origin.** `ui/src-tauri/tauri.conf.json`'s `connect-src` lists
  `http://ipc.localhost` beside `ipc:`; Tauri's docs give the former as the IPC origin on Windows and Android, which
  the app is not built for (`ui/src-tauri/src/lib.rs`'s crate doc). Raised by todo/169, which dropped the shell's other
  Windows code and left the CSP outside its scope. What would close it: confirm that the Linux and macOS builds reach
  the IPC only by `ipc:`, then drop `http://ipc.localhost`, checking the AppImage's window still talks to the shell.
- **A message typed to an agent is not guarded when the app closes.** Decided against (the user's ruling,
  2026-12-02, GitHub #807, `.scratch/gui-review-2/issues/19`): registering it with `useUnsaved` (`ui/src/unsaved.ts`)
  as RunForm's task and WorkflowEditor's changes are, so that CloseGuard asks before dropping it. Neither
  NeedsYouDialog's `drafts` (`ui/src/components/NeedsYouDialog.tsx`), kept across Later while the ask stands, nor a
  run's Conversation message box (`message` in `ui/src/components/Conversation.tsx`) is guarded: closing the window
  drops the text without asking, on purpose.
- **A growing log of long lines still crosses SSH and reaches the app nearly whole.** Review 506 (F2): "`tail -n`
  bounds lines, not bytes, so a log of long lines still crosses SSH and reaches the app nearly whole": in an
  `.acp.log` or `.events.jsonl` with lines of several KB of JSON, 1500 lines can come to 8 MB, and `RunFileView`'s
  read of its last `ORCHESTRATOR_FILE_LINES` (`/file?lines=`, todo/170) prints all of it every 5 s, as before. What
  would close it: a cap on bytes beside the one on lines, in `print_unless_gone` (`engine/src/host.rs`).
- **A herdr agent pane shown again offers its input until its first read lands.** Review 500 (raised, outside its
  diff): "`ui/src/components/AgentPanes.tsx:163` useAgentText keeps `exited` across hiding, so a herdr pane shown
  again offers its input and keys until the first read lands — the same window [todo/173] closes for ACP." What would
  close it: what `useConversation` does for `answerable` (`ui/src/components/Conversation.tsx`), offering the input
  only once a read since the pane was shown says the agent is still there.
- **A file whose read failed is not read again when its project tab is shown again.** Review 499 (F1): "`visible` is
  `view.tab === "files"` alone, and App keeps every project tab's ProjectRuns mounted while hidden … A spec.md read
  fails; the user switches to another project tab and back: RunFileView stays mounted with `visible` true throughout,
  the effect does not run again, and the error stays until the file changes". Leaving the Files tab for Agents and
  coming back reads it again (todo/172). What would close it: a signal that the project tab is shown, passed from
  App's `Tabs` through ProjectRuns to RunDetail and ANDed into the `visible` it gives RunFileView (and AgentPanes,
  whose reads after a failure have the same gap).
- **A reader scrolled up in a conversation is taken to its end after its project tab was hidden.** Found adjudicating
  review 530 (F1, todo/188). `useFollowEnd` (`ui/src/hooks.ts`) records the element's `scrollHeight` at each change;
  a change while the project tab is hidden (display: none) records 0, so at the next change after it is shown again
  `atEnd(el, 0)` reads as at the end and scrolls there, wherever the reader was. `useHeldWhileScrolledUp` goes on, while
  its element is not laid out (`laidOut`), as the reader was when it last was, and puts a reader at the end back there
  when it is laid out again (a ResizeObserver), so FileTail and AgentPanes are spared; Conversation is not. What would
  close it: the same in `useFollowEnd`, or the project tab's shown signal of the entry above.
- **Each read of a conversation walks and renders its whole session again.** gui-review-2/10 measured a generated
  session of 50,802 events (200 turns, a chunk per token) in jsdom: a read that adds one event costs about 37 ms, as
  `items`, `permissionEnds` and `pendingWait` (`ui/src/components/Conversation.tsx`) walk every event again and `items`
  makes every item anew, so each `ItemView` renders again; the conversation reads every 2 s while its agent works.
  Keystrokes no longer pay this (memoized on `events`). Folding a token's chunks into the one before as they arrive
  was looked at and left: `items` would still join chunks (a replayed prompt's onto its `prompt`), so it got no simpler.
  What would close it: derive items incrementally from the events a read adds, keeping unchanged items' identity, if
  a long session's reads show up as jank in the app.
- **The desktop app as the terminal client too: what was decided against.** The app, started with arguments, is the CLI
  (`cli` in `ui/src-tauri/src/lib.rs`), and the plain CLI binaries stay released: 13 MB against the AppImage's 120 MB of
  WebKit, and they start without FUSE on headless machines and in CI. Decided against
  (2026-11-11, when the app became its own `serve` sidecar): the window serving its runs in
  its own process, with or without the CLI there too. The AppImage's environment, which GTK needs and the engine's
  children must not get, would then go through the engine as a parameter (herdr, `ProcessHost`, `ConfigDir`, the HTTP
  clients, `current_dir`) where the sidecar takes the user's once at its start (`UserShell::enter`); an engine panic
  would end the window; and `serve`'s signal handling needs the main thread. Its one gain is the first-line handshake
  gone.
- **The local gate's report names an empty `judge/gate.toml` for a base without `gate.toml`.** Raised by
  cross-review 171 (F7): "the gate counts the file as there and reports `<…>/judge/gate.toml` as where the settings
  came from … It does not report 'the defaults (there is no …)', so quality.md hides that the defaults judged the
  change." octoflow-gate 0.10.0, as 0.7.0, refuses a `--config` that names no file or names a `pyproject.toml`
  (`JudgedBy::for_tree`, `parse_args`), and without `--config` it reads the change's own `gate.toml`, so the empty
  file is what keeps the change's settings out. Would close when octoflow-gate takes the judge's rules and settings
  without a settings file, as a `--rules` option, or reports an empty one as its defaults. Decided against (the user's
  ruling, 2026-11-11): either costs a gate release and a `BUILT_IN_PIN` bump for the name of one file in the report.
- **Only a round's first Builder report that changes nothing tracked skips the quality step.** Kept by choice (the
  user's ruling, 2026-11-24, todo-tickets): the narrowing of todo 90's wording in `take_turn`'s `unjudgeable`
  (`engine/src/workflow.rs`) costs one gate run in a rare case.
- **No test runs the pinned Node's real npm.** Decided against (the user's ruling, 2026-11-24, todo-tickets): the
  tests' fake npm (`acp_adapter/tests.rs`) knows only the npm rules added to it; an opt-in install against a local
  registry is not worth it, and a real install by hand at a pin raise catches a rule it does not know.
- **No coverage-guided fuzzing of the engine's parsers.** Decided against (the user's ruling, 2026-11-11): a
  cargo-fuzz pass over `handoff::first_line_word`, `parse_verdict`, `parse_gate`, `parse_blocked` and
  `parse_env_file`, looking for panics. The seeded generated-input tests (`test_support::Rng`) cover them instead.
- **A non-editing step between two verdict steps is refused, not tracked.** Decided against (the user's ruling,
  2026-11-11, GitHub #352, `.scratch/todo/issues/10`): tracking every step's rounds through its turn records, so that
  such a step's `again` prompt and `{prev_X_path}` name rounds it ran; `Pipeline::loop_problem` refuses the shape
  instead.
- **The desktop app's window has a minimum width.** Decided against (the user's ruling, 2026-11-11, GitHub #357,
  `.scratch/todo/issues/15`): letting the project bar's fields shrink so that its last button stays inside a narrow
  window; `tauri.conf.json` sets `minWidth` instead.
- **A quality round's Reviewer is told to weigh a loosened lint config.** Decided against (the user's ruling,
  2026-11-11, GitHub #377, `.scratch/todo/issues/35`): having the gate take clippy's rule files from the base commit,
  which is a change in octoflow-gate; the Reviewer's quality notes say to weigh an edited one instead.
- **No command removes the `orchestrator-ci/*` branches a release before 0.72.0 pushed.** With the Jenkins gate gone
  (drop-jenkins-gate/02, 2026-11-13), so are `delete_ci_refs` and `clean_up_quality`, which deleted a run's snapshot
  branches on origin; a run that had one in flight when it stopped leaves it there for good. Raised by cross-review
  191 (F6, nit). Decided against with the spec, which removed the snapshot refs whole: docs/releases/v0.72.0.md says to
  delete them with `git push origin --delete`. Reopens if a user reports many left.

- **No `doctor` check that a harness can start in the project without asking.** Claude Code's folder-trust dialog
  stops a run before its first turn; run-usability/02 made the run say so and the README list it, but `doctor` does
  not check it. Decided against reading Claude Code's trust record (`~/.claude.json`, `projects.<path>`) on
  2026-11-05: an undocumented file of another tool, which would break silently when it changes. Closes if Claude
  Code documents a way to ask whether a folder is trusted. The eval runner writes that record all the same, for its
  trials' clones, which no human is there to answer for (`xtask/src/claude_trust.rs`).
- **Writes to origin are not tried again through an outage.** `reaching_origin` (`engine/src/workflow/origin.rs`)
  wraps the run's fetches and its `ls-remote` reads only; the pushes (`engine/src/host.rs`'s `push_ref`,
  `push_branch`), the remote branch deletions (`delete_remote_branch`, `delete_remote_branch_at`) and the `gh` calls
  fail at the first refusal, as GitHub's incident of 2026-11-04 refused known keys. A write that reached origin but
  reported failure needs its own handling first: a delete tried again finds no ref, and a push under a lease sees
  the value it set. Left out of origin-retry ticket 01 (2026-11-04). Would close with each write's retry made safe to
  repeat, then routed through `reaching_origin`. Decided against (the user's ruling, 2026-11-11): a run a write fails
  is resumed once origin is back, and making each write safe to repeat costs more than that resume.
- **Host::fetch does not wait out an outage by itself.** Each caller wraps it in `reaching_origin`
  (`engine/src/workflow.rs`'s five, `cli/prune.rs`'s `prune_remote`), since a
  `Host` (`engine/src/host.rs`) has no clock to wait on and no human to tell; a new caller gets no retry unless it
  wraps too, and a wrapped `fast_forward` or `merge_upstream` would also retry a local merge whose error happened to
  say a phrase of `UNREACHABLE`. Deferred from cross-review 135 (F7, nit, 2026-11-04). Would close with the waiting
  and the telling reachable from `Host`, so that its origin reads retry themselves. Decided against (the user's
  ruling, 2026-11-11): the wrapped callers work, and a clock and a human in `Host`'s interface cost more than a new
  caller remembering to wrap.

- **The engine's Ctrl-C, what is left.** A SIGINT raises the `Interrupt` (2026-10-29), which stops the command the
  engine waits on (`crate::interrupt`), and every command of the binary takes it. Not closed: (1) A
  Ctrl-C during a PyPI or crates.io request (`crate::http`, ureq) waits for the request to end, up to its timeout:
  there is no process to stop, and ureq has no way to abandon a
  request from another thread. The user accepted that wait for a Ctrl-C (2026-10-29, review 100). A SIGTERM or a
  SIGHUP waits so too (cross-review 102, F4: "a `kill <pid>` or a service manager's stop
  during the dependency check's PyPI request waits up to the request
  timeout"); a service manager that sends SIGKILL after a shorter grace
  kills the engine with the run unreleased. Decided against (the user's ruling, 2026-11-11): a request the Interrupt
  can cut short, by slices of the timeout or a thread nobody waits for; the wait is accepted for SIGTERM and SIGHUP
  too, since the timeout bounds it. (2) Under macOS, `by_signals`
  reads no `/proc/self/status` and takes the kernel to discard a signal that was ignored when the engine started, even
  while blocked, as the BSD kernels do, so `serve`, which waits for SIGINT and SIGTERM also when it started with one
  ignored (`crate::serve::serve_command`), does
  not stop at one it started ignoring there, and `run_process` gives a command the whole 250 ms grace, nix having no
  `waitid` there; unchecked on a Mac. Decided against (the user's ruling, 2026-11-11): `engine/tests/signals.rs`, which
  is Linux's (it reads `/proc` and starts the engine with GNU `env`), ported to macOS and run on one, since no Mac runs
  the tests; reopen when a Mac user reports a hang. A process that left the command's group, as a daemon does, is not
  reached, as at a timeout; that is no gap, as the terminal's Ctrl-C does not reach one either. (3) On a Linux whose
  `/proc/self/status` cannot be read, as in a container or sandbox without `/proc`, `ignored_signals` finds nothing
  ignored, so `by_signals` waits for a signal the engine started with ignored and takes it, Linux queueing a blocked
  signal whatever its disposition (cross-review 102, F2: "an engine under `nohup` in a container or sandbox without
  /proc is hung up: the Interrupt is raised, the run released as interrupted", and `interrupt::exit`'s raise of the
  still-ignored signal returns, so the program exits 129 by `std::process::exit`). The gap is the same for SIGINT,
  SIGTERM and SIGHUP. nix reads a signal's disposition only through `sigaction`, which is `unsafe`. Decided against (the
  user's ruling, 2026-11-12): that query, a second `unsafe` block, or refusing to start on a Linux without `/proc`; such
  a container under `nohup` is rare.
- **The commands the engine runs outlive an engine that is SIGKILLed.** Each command runs in a process group of its
  own, so a SIGKILL of the engine, or of its group, ends the engine and leaves a running
  `herdr agent wait`, `gh pr create` or push to finish unwatched. SIGINT, SIGTERM and SIGHUP stop them
  (`interrupt::SIGNALS`, 2026-10-29); a SIGKILL cannot be caught. The e2e scenarios' kill
  kills each process below the engine too (`Invocation::kill`, `engine/e2e/tests/e2e/world.rs`), as "a crash or a lost
  machine" does; before, `kill_in_publish` got a pull request from the orphaned `gh`. Decided
  against (the user's ruling, 2026-11-11): the command's group killed when the engine dies, by a subreaper or a
  watchdog (Linux's `PR_SET_PDEATHSIG`, set in `run_process`'s `pre_exec`, reaches only the command itself, not what
  it starts); a SIGKILL allows no cleanup, and a resumed run takes over the agents it finds alive.
- **The engine's HTTP transport behaves otherwise than OpenSSL and curl in a few cases.** Its transport to PyPI and
  crates.io is ureq (`HttpClient`, `engine/src/http.rs`, 2026-10-28), which sends a request for a plain-http URL
  through a proxy with CONNECT (documented in README's Requirements: the user's ruling, 2026-11-12, GitHub #410). TLS
  trusts the certificates of the places the environment names, else of the system's as openssl-probe finds them, each
  read by rustls-native-certs (`root_certs`), which trusts otherwise than OpenSSL in five ways (the user's rulings,
  2026-10-28, cross-review 93, F22 and F23): with `SSL_CERT_FILE` set non-empty and `SSL_CERT_DIR` unset, or the
  reverse, it reads only what is set, where OpenSSL adds the system's default directory or file (with the other set
  empty, OpenSSL adds nothing either), so an `SSL_CERT_FILE` that cannot be read, such as a removed virtualenv's,
  trusts none where OpenSSL still trusts `/etc/ssl/certs`; a variable set empty counts as unset, which departs from
  OpenSSL only where the other is unset or empty too: with `SSL_CERT_FILE` empty and `SSL_CERT_DIR` unset the system's
  bundle is trusted too, where OpenSSL reads no file for it, with `SSL_CERT_DIR` empty and `SSL_CERT_FILE` unset the
  system's directories are, where OpenSSL reads no directory for it, and with both empty the whole system store is,
  or Mozilla's roots on a machine with no certificate, where OpenSSL loads no certificate at all; it reads every file
  of a certificate directory, where OpenSSL opens only the files named by a subject's hash, from `.0` up to the first
  missing or broken one, so a certificate under another name, or behind a broken link, is trusted here only; without
  either variable it takes the system's bundle and directories from openssl-probe's list of places, not from
  OpenSSL's compiled-in ones, also on macOS, where it does not read the keychain; and without either variable, on a
  machine with no certificate at all, it trusts Mozilla's roots (webpki-roots), where OpenSSL trusts none and fails
  every https request. The timeout bounds the connect and each read and write, but not name resolution. In what it
  reads (`engine/src/pypi.rs`, `engine/src/checks/dependencies.rs`): a manifest is read as TOML 1.1, which Python's
  tomllib before Python 3.15 refuses in part, and why one is not TOML is the toml crate's words with `(at line L,
  column C)`; and rustls refuses a server certificate that is a CA's own, as a self-signed one made by `openssl req
  -x509` with its default extensions is (`CaUsedAsEndEntity`), where OpenSSL accepts it when it is trusted, so the e2e
  scenarios' PyPI has a leaf under a CA of its own (2026-10-29). The rest is decided against unless a setup is found
  that needs it. Decided against (2026-10-28, design-it-twice): `PyPI` as a trait of its own with an in-memory fake.
  The engine's tests would then word every URL and error twice, in the code and in the fake; with the seam at `Http`,
  `FakePyPI` and `FakeCratesIo` play the servers and every line of `PyPI` and `CratesIo` runs in those tests. The user
  kept the `Http` seam (2026-10-28, cross-review 93, F1).
- **No build runs the Rust doctests.** cargo-nextest does not run doctests, and since the Test stage's `cargo llvm-cov
  nextest` replaced the UI stage's `cargo test`, nothing does: `octoflow_ui` is an `rlib` among its crate types
  (`ui/src-tauri/Cargo.toml`), so `cargo test` ran them. The crate has no doc example today. Raised by cross-review 72
  (F3, 2026-10-27): "a doc example added later that fails to compile or asserts wrongly passes CI unnoticed".
  Decided against for now: a `cargo test --doc` beside it, which builds the dependencies a third time, uninstrumented,
  under the agent's 3 GB, for no example. Closes with `cargo test --doc --locked` in the Test stage once a doc example
  lands, or with cargo-llvm-cov's `--doctests` once it runs on a stable toolchain.
- **The e2e scenarios record `state.json` at each command the fakes get, not after each save.** The ledger reads it
  only when herdr, gh or PyPI gets a call, and leaves out a change to `heartbeat_at` alone
  (`engine/e2e/src/ledger.rs`, `changed_states`). Raised by cross-review 65 (F2, 2026-10-27): an engine that skips or
  reorders saves between two of those calls, or writes a wrong intermediate state that a later save overwrites, still
  passes. Only the engine's own process sees every save. Decided against (the user's ruling, 2026-11-11):
  a way to see each write of `state.json` from outside the process (inotify has no stdlib binding, so a new
  dev-dependency); `state.json` at each command the fakes get is the contract.
- **serve answers some malformed requests abruptly or silently.** serve is on tiny_http (`engine/src/serve.rs`),
  which handles a few requests no client of serve's sends in ways serve does not choose: a request line or header with
  a byte beyond ASCII gets no answer, its connection closed, rather than a 400, or a 401 for such a token
  (`non_ascii_tokens`); a header's value loses its trailing blanks, so a `Host` or `Authorization` header with one is
  judged without them; a header continued on a folded line is refused with 400; a netloc with one square bracket in an
  absolute request target is read as it is (`crate::serve::url::urlsplit`); tiny_http answers a bad request line, an
  `Expect` other than `100-continue` and HTTP/2 itself (400, 417, 505), and neither those nor the 501 to another
  method are logged on stderr; and a reply names tiny_http in its `Server` header. Every security check still refuses
  what it is for; these change only how. Decided against unless a client is found that sends such a request.
- **serve has no limit on its threads, and no timeout for a client that sends nothing.** The engine's serve answers
  each request on a thread of its own, and tiny_http keeps a thread for each open connection, kept alive between
  requests (`engine/src/serve.rs`); cross-review 105, F3: "A client that sends a partial request or idles holds it for
  good." Decided against for now (2026-10-29, the user's ruling): serve binds 127.0.0.1 only and every request needs
  the token. Reopen if serve listens beyond loopback.
- **The e2e scenarios compare serve's event stream at checkpoints, not event by event.** `serve_endpoints_and_events`
  keeps, at each point where the run waits on an agent and once it is done, the last `record` and `files` event of each
  run (`engine/e2e/tests/e2e/scenarios.rs`, `last_by_run`). Raised by cross-review 65 (F10, 2026-10-27), against the
  spec's "serve's JSON and SSE events" byte for byte: "missing, repeated or reordered intermediate events pass." How
  many events a step sends depends on where serve's one-second poll falls among the run's saves, so the stream between
  two checkpoints differs from run to run. Decided against (the user's ruling, 2026-11-11): a serve whose poll the
  harness can step, a hook in the engine; the folded stream is the contract, as the desktop app reads it.

- **unexpected-paths reads only the contract step's file.** `unexpected_paths` judges each path the change touches
  against `RunChange.spec`, the contract step's file, so a workflow whose contract is in business terms, such as
  the built-in `product-team`, whose requirements name no file and whose `design.md` lists the
  components, gets a finding to weigh for every path on every quality round. Raised by review 20 of
  product-team-workflow (F4, 2026-10-25): "the gate reads file names from the spec and this spec is in business
  terms by design". The workflow file's header says so. Decided against (the user's ruling, 2026-11-11): the check reading
  every non-editing step's file that precedes the first editing step, or a workflow key naming the file that holds
  the paths; only the contract step names paths in the built-in workflows, and the finding is one to weigh.
- **Is 3 GB the right memory limit for the agentbox0 Jenkins agent?** All builds on the node share its container's
  `mem_limit: 3g` (Homelab `jenkins/agentbox0.yaml`), which this repo cannot change. Since `ci/cargo-lock.sh`, two of
  this repository's builds compile Rust at once only when the Gate stage's clippy, outside the lock, checks the desktop
  shell's own crate, the one crate the UI stage's `cargo check` leaves it; but everything else they run (the gate's
  cargo-mutants, npm) still shares the 3 GB beside a locked rustc, as do other jobs' builds on the node. Decided
  against (2026-11-03): raising it; the 3 GB stays until a build is OOM-killed, which reopens it.
- **A server of the session `octoflow` left running by an older herdr counts as ready.** `server_runs`
  (`engine/src/herdr.rs`) takes the line `status: running` alone; herdr 0.9.1's `herdr status server` prints beside
  it `endpoint_compatible: yes`, `private_protocol: 22`, `private_protocol_compatible: yes`. The session is left
  running by design, for weeks, with nobody attached; after a herdr update its server is the old binary. If herdr
  then refuses the CLI's commands as incompatible, every Start fails at `workspace create` with herdr's error, and
  nothing says that `herdr session stop octoflow` clears it. Raised by cross-review 169 (F5); not reproduced, since
  what herdr answers in that case is unknown. Decided against (the user's ruling, 2026-11-11): the engine restarting
  a server whose `private_protocol_compatible` is not `yes`, which guesses at what herdr answers; reopen when a
  herdr update shows the failure, then name the stop in the error.
- **`doctor` checks gitleaks's `git` subcommand, not its version.** README asks for gitleaks 8.19 or later; the
  check reuses `Host.gitleaks_problem`, the run's pre-push check, which asks `gitleaks git --help` because a
  distribution's build may print no version number. So `doctor` shows no gitleaks version. Kept by choice
  (2026-10-24).
- **Proofs run after the last round's review too.** No Builder turn follows to read them; only the draft pull
  request's review shows them, and each may take `PROOF_TIMEOUT`. Kept: a demonstrated defect is what the human
  most needs to see in a draft. Raised by the same review.
- **A run that is never closed keeps its local refs.** A locking step's commit stays under
  `refs/orchestrator/<key>/locked/` (`RunState::lock_ref`) until the run ends `done` (`Workflow::clean_up_locks`) or
  is closed (`close_run`, `engine/src/cli/close.rs`). Left: the refs of a failed or stale run nobody closes
  (`close --all` closes them all in one command), of one closed by a release whose `close` left them, and of one
  whose run directory was deleted by hand, which `close` cannot find; their locked snapshots are never collected by `git gc`. `git for-each-ref refs/orchestrator/` lists
  them, and `git update-ref -d` deletes one. Decided against on 2026-10-25: `prune` deleting them, and a sweep of
  `refs/orchestrator/<key>/` whose run directory is gone.
- **An agent's pull request can reach `main` on rules it wrote itself, with no human.** Jenkins's App reports
  `continuous-integration/jenkins/pr-head`, which the agents' token cannot post, but a pull request build runs
  the pull request's own `Jenkinsfile` and gate (`docs/quality-gate.md`, What the Gate stage judges), and since
  `automerge.yml` a pull request into `main` merges once that status is green. Raised by the cross-review of
  `pr-automerge` (F5, 2026-10-24): "A branch the agents push under any other name, once a pull request is open on
  it, merges into `main` (and so into a release) without a human". The orchestrator's own pull requests, under
  `orchestrator/`, were held for a human until the user decided on 2026-10-24 that every pull request of this
  repository merges on a green build; so a run's change now reaches `main` and a release unreviewed too. Decided
  against (the user's ruling, 2026-11-11, keeping that of 2026-10-24): an approving review required on `main` that
  the agents cannot give (Homelab `.scratch/agent-identity`, ticket 03), or a Jenkinsfile and gate a pull request
  build takes from `main` rather than from the pull request; the risk is accepted.
- **A pull request moved off `main` can merge unchecked before `automerge.yml` turns auto-merge off.** No ruleset
  requires a check outside `main`, so once a pull request with auto-merge on targets another branch and has no
  conflict, GitHub merges it at once, racing the run that would turn auto-merge off; and a conflict cleared from
  the base side starts no run. Raised by the cross-review of `pr-automerge` (R3-1(b), 2026-10-24): "After the push
  that resolves the conflict, the PR is CLEAN against a base with no required check, so GitHub merges it at once
  and unchecked", "In (b) that run still races GitHub's immediate merge. A conflict cleared by a change to the base
  rather than the head raises no pull-request event at all." Decided against (the user's ruling, 2026-11-11): a
  ruleset that requires the check on every branch, or one that restricts merges outside `main`.
- **The secret scan does not look inside a change git diffs as binary.** Neither gitleaks nor `allow_comments`
  (`engine/src/host/scan.rs`) reads a change `git log -p` shows as "Binary files ... differ"; which changes those are
  is in `Host::scan_secrets`'s doc. gitleaks skips one before any rule runs, path rules and its own `pkcs12-file`
  included (tested with gitleaks 8.30.1, cross-review 147), so a secret in it is pushed unreported. That includes a
  text file replacing a binary one. Decided against (2026-11-03, kept 2026-11-05 after the path-rule fallback was
  found not to work, secret-scan-gaps/02): scanning such changes as text with `--text`. Reopen it if such a secret is
  ever pushed; a check of file names (`.p12`, `.pfx`, `.jks`) would catch keystores but not the text-replaces-binary
  case.
- **Four copies of the test writer of an executable script.** A test's script is written by a child process, so that
  no test thread's fork holds it open for writing when it runs (ETXTBSY; ui-test-text-file-busy/01, 2026-11-03). The
  same `sh` line is in `tool` (`engine/src/host/tests.rs`, which says why), `Dir::tool` (`engine/tests/program.rs`),
  `World::make_bin` (`engine/e2e/tests/e2e/world.rs`) and `put_executable` (`ui/src-tauri/src/lib.rs`). Raised by
  cross-review 123 (F2, nit): "A correction to the writer has to land in all four, and a copy that is missed brings
  the flake back in that crate." Decided against (the user's ruling, 2026-11-11): one writer in a test-support crate
  of the workspace's own; the scratch directories removed on drop, which such a crate would also have held, are the
  `tempfile` crate's since todo/48, so it would hold this writer alone.
- **The starter `gate.toml`'s Rust and npm tests name no failing test.** `starter_settings`
  (`engine/src/local_gate.rs`) guesses `cargo test --workspace` and `npm test` without a `junit` report: neither
  writes JUnit without configuration that `doctor --setup-gate` does not write (nextest's through a
  `.config/nextest.toml` profile, jest's through a reporter), so a failing test fails the gate as tests that could not
  be judged, naming the command, not the test. Kept by choice (doctor-gate-setup ticket 01, 2026-11-11): setup writes
  only `ci/gate.pin` and `gate.toml`. Closes, if wanted, with setup also writing the reporter's configuration.
- **opencode's exported config stays set in its pane's shell.** Cross-review 174 F3: "Nothing unsets
  `OPENCODE_CONFIG_CONTENT` after the agent exits … A failed or `--no-pr` run keeps its workspace; an `opencode` the
  user starts in that pane inherits the run's model and its `<run dir>/*` allow rule." `Herdr::export` says so
  (`engine/src/herdr.rs`). Nothing can be typed into the pane while the agent runs, and herdr 0.9.1's `agent start`
  takes no environment. Decided against (the user's ruling, 2026-11-11): the engine typing an `unset` into the pane
  once the agent has exited; `Herdr::export` documents it, and it reaches only that pane. Revisit if herdr's
  `agent start` takes `--env`.
- **FakeHost plays git command lines, not repository operations.** The Workflow tests' `FakeHost`
  (`engine/src/host/fake.rs`) answers each git command `Host` sends, so a flag changed in `engine/src/host.rs` has to
  change in the fake too. Decided against (the user's ruling, 2026-11-11, from the architecture review): moving the
  fake's seam up to repository operations (fetch, fast-forward, merge, push). At command level `Host`'s own steps run
  in every Workflow test, and since a command the fake has no arm for fails the test, a flag changed in one file and
  not the other is caught.
- **`Host` is one trait over every concern.** `Host` (`engine/src/host.rs`) covers what its doc comment lists, from
  processes and files to gh and the run store, and `FakeHost` fakes them at mixed levels. Decided against (the user's ruling,
  2026-11-27, from the architecture review): splitting it into run store, pull requests and git repository traits.
  No caller would take a narrower one: `Workflow` (`engine/src/workflow.rs`) calls git, files, gitleaks, gh and the
  run store, and `cli/prune.rs`, `cli/close.rs`, `cli/forget.rs` and `local_gate.rs` each call two concerns or
  more. The fake's levels are decisions already taken: git at command level (the entry above), the run store one
  in-memory copy (`host/fake/memory_runs.rs`). Revisit if a module comes to need only one concern.
- **serve's `RunRequest` checks harness kinds and role flags that the command line checks again.** `RunRequest`
  (`engine/src/serve/start.rs`, `parse`, `by_role`, `argv`) checks what `engine/src/cli/args.rs` checks
  (`role_agent_arg`, `role_model_arg`). Decided against (the user's ruling, 2026-11-11): validating by running
  `parse_args` on the built argv and returning clap's error. The desktop app shows serve's `error` text verbatim
  (`ui/src/api.ts`), and clap's is several lines with `Usage:` and "try '--help'"; `serve/start/tests.rs`'s round
  trip through `parse_args` already catches the two checks drifting apart.
- **A stale run's wait repeats its condition.** `run_record` (`engine/src/cli/listing.rs`) gives a resumable stale
  run `waiting: {reason: "stale", detail: <resume command>}` (`WaitReason::Stale`), which says no more than its
  stale condition (`Condition::Stale`, `engine/src/runs.rs`) and `resume_command` together. Kept (run-condition spec,
  2026-12-03): removing it changes what a `list --json` key means. What would close it: dropping `WaitReason::Stale`
  with `RUN_RECORD_VERSION` raised, once the record carries the condition and the app reads it.
