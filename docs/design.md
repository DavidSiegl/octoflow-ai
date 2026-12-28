# Design

How resuming, stale-run detection, turn timings, notifications, remote machines, the GUI and the release
builds work, and why. The [README](../README.md) covers installing the orchestrator, and [usage](usage.md) running it.

## Resuming a run

The agents and the handoff files outlive the orchestrator: Ctrl-C, a dropped SSH session or a crash stops only
the process that drives them. `resume` picks the run up where `state.json` says it stopped:

- A handoff file written while no orchestrator was watching is taken as it is, without prompting the role again.
  An agent that wrote it before taking its first prompt, with a human in its pane, is past its startup: a later
  block of its is asked about as a question, not a startup dialog, and its relaunch counts as a restart.
- A role whose agent still runs is reused. If it was already prompted for its current file, it is only waited on.
  One the stopped run had started but not yet prompted, still in a startup dialog such as folder trust or just
  relaunched into its session, first has its dialog answered in the pane, then gets the prompt its start would have
  sent: a fresh agent its step's prompt, a resumed one the prompt to continue.
- An agent that exited is relaunched in its pane into its saved session, keeping its conversation, with its
  harness's own syntax: `--resume <id>` for claude, `--conversation <id>` for agy, `--session <id>` for pi and
  opencode, and `codex resume <id>`. When its session is gone, or the role runs in another harness now, a fresh one starts
  with a prompt that points it at the earlier rounds, and a Spec Collector's interview starts over.
- `resume --agent` and `--role-agent` change the harness of each role's next agent, and `--model` and
  `--role-model` its model; a role whose agent still runs keeps both until it exits, and the run names the model
  that agent was started on. A state saved by 0.3.0 resumes with every role on claude and its saved
  permission mode.
- A closed pane is split again from a surviving one, and a closed workspace is replaced by a new one. The workspace
  is looked for in the herdr server the run saved; one still open there while the resume reaches another server is
  closed and replaced by a new one in the resume's. A resume with `--machine` reaches the machine's herdr, whatever
  server the run saved.
- The diff under review stays against the commit the run started from, even if you commit in between.
- A run stopped while opening its pull request does not commit twice, merge the base branch twice, or open a
  second pull request. A merge it left half done is aborted before anything is committed, so conflict markers
  never are.
- A run whose pull request `gh` cannot open, as for an `origin` that is not on GitHub, stops after the push.
  `resume --no-pr` ends it with the branch pushed and no pull request. It is not `run --no-pr`, whose change stays
  uncommitted: a run that was to publish has its change on a branch of its own, and may have committed it already.
- Past the spec phase, the Builder's change lives uncommitted on the run's branch until the pull request. A
  resume refuses to start, and publishing refuses to commit, while HEAD is another branch or detached; the error
  names the branch to check out, and nothing is switched or stashed for you. Once you check it out, `resume`
  goes on.
- An empty handoff file stops the resume with the file's name: fix it, or delete it to have the role write it
  again.
- A run that stopped while a `BLOCKED:` report waited for your answer goes back to waiting: it notifies you
  again and focuses the pane, and prompts the agent as for any turn, but with the blocked prompt in place of the
  step's own: a live agent already given it is only waited on, an agent relaunched into its session is told to
  continue, and a fresh one gets the blocked prompt. The block is saved before the report is moved aside, and a
  resume finishes a move it finds undone, so a resume never loses the report, counts it twice, or skips the
  wait.
- A verdict file, the default's `review-N.md`, that is empty or does not start with a `VERDICT` line is moved
  aside to `review-N.rejected.md`, and the role is asked once to write it again, with the path of the rejected
  file so it can reuse its findings. The retry uses no review round. Each verdict file gets one retry, saved in
  `state.json`, so a resume does not grant a second. If the second file is malformed too, the run stops as for
  an empty handoff file, keeping both files.

Resuming a finished run does nothing but print its verdict.

## Stale runs

While a run is going, its orchestrator rewrites `state.json` at least once a minute and records its host, its pid
and when that process started there. `list` shows each unfinished run as `running` or `stale`, and so a run saved as
`done` whose orchestrator has not let go of it yet, since it may still be ending it (closing its workspace, deleting
its CI refs). A run is stale when `state.json` is more than ten minutes old, measured by the clock of the machine that
holds it, or when its orchestrator ran on this host and its pid is gone. Ten minutes outlasts a beat plus the longest
single call an orchestrator makes between two beats, such as a push or a proof hung to its limit (`STALE_SECONDS`).
Several such calls in a row, or a machine that slept, can still leave a live run's `state.json` older than that, so a
run whose orchestrator is still running on this host, as its pid and start time tell (a pid alone could be another
process's since), counts as running however late its heartbeat: `close` and the app's Clean up stop or refuse it
rather than discarding its worktree. A run recorded by an older release, or whose orchestrator runs on another
machine, is told by its heartbeat alone. A stale run's line ends with the `resume` command for it. `resume` refuses a
run that is still running unless you pass `--force`, and an orchestrator whose run is taken over stops at its next
save. Ctrl-C is recorded as the error `interrupted`.

A running run also blocks every other run in its checkout, since they would share one working tree: right
after claiming its own `state.json`, a run that starts or resumes stops with an error if another run there is
`running`. A stale, finished or failed run does not block, unless it is a finished run still being ended, and `--force` does not override the check, which is
about a different run. Two runs that start together each see the other's claim and both stop.

## Turn timings and the summary

`state.json` keeps a record per handoff file in `turns`: its step, role, round and quality round, the harness
and model of its agent (none for a quality analysis, whose role is `quality`), whether it is human-paced,
`started_at`, `ended_at` and `seconds`, and in an ACP run `waited_seconds`: how many of those seconds the agent
waited for your answer to a permission it asked for, as its role's journal records the waits. How a wait is measured
is `acp::waited_seconds`'s doc (engine/src/acp.rs), and when the field is absent, a herdr run's turn among them,
`TurnRecord::waited_seconds`'s (engine/src/state.rs). Apart from those, `outside_wait_seconds` counts the seconds the
agent reported waiting on something outside the run (its handoff file's `.waiting` file) or waited for its [usage
limit](#usage-limits) to reset, and while such a wait stands, `waiting_on` holds what it waits on and since when,
which the desktop app shows on the running turn, and `list` and `show` after the run's health;
`TurnRecord::outside_wait_seconds`'s doc says when a wait starts and ends. The two are measured apart, so a permission
asked while the agent reported such a wait counts in both.

- An agent's turn starts when its prompt is first sent. The prompt counts as delivered once the agent takes it:
  herdr reports it `working` or `blocked`, or its handoff file appears, within `PROMPT_DELIVERY_SECONDS`. One it
  does not take is sent once more, and a second miss fails the turn, which a resume prompts again. Only then is
  the record opened and saved together with `prompted`. A quality analysis starts when the orchestrator starts analysing.
- A resume, or an agent restarted mid-turn and prompted again, keeps the open record and its start.
- A turn ends when its handoff file is found, at the file's modification time, so a file written while no
  orchestrator ran still ends its turn when it was written, not when a resume found it.
- A rejected verdict file keeps its record, renamed to `review-N.rejected.md`; the retry gets a record of its
  own.
- A `BLOCKED:` report keeps its record too, renamed to `build-N.blocked-K.md`. The wait for your answer and the
  rewrite that follows are a new record, human-paced, since its time is yours as much as the agent's.
- A file without an open record, as one an older run wrote before turns were recorded, gets a record with no
  start and no duration. A spec copied with `--spec` gets none, since no turn ran.

When a run ends, done, failed or interrupted, it writes `summary.md` in its run directory: the task, run id and
workflow, each role's harness and the model its agent ran on, the outcome (verdict or error), the pull request and
branch, the wall time from the first known start to the end, a Markdown table of the turns (`?` for what is not known,
the interview marked as human-paced, a duration that holds waits written with each kind apart, as "12m 03s (3m 19s
waiting for you, 6m 00s waiting outside the run)"), and
each round's quality gates and the verdict of each verdict step that judged it, read from the handoff files. Where a
harness did not offer the role's model, the roles and turns tables name the one its agent ran on instead and the one
asked for: "sonnet (opus not offered)", or "default (o3 not offered)" when its session named none it took; an agent a
resume relaunches into that session, asking it for the same model, keeps the name when the reopened session names no
model. A resume that ends again rewrites it with every turn; a run that is already `done` is not rewritten, unless the
orchestrator that ended it stopped before releasing it, which it does once both files are written: a resume then writes
them again, releases the run, tells the human it finished and closes a published run's workspace (`Workflow::run`). The
pull request's body ends with the same table up to publishing, collapsed under "Run timings", and `show` prints a line
per turn.

## Run metrics

A run that is done writes `metrics.json` in its run directory, one JSON object on one line, and `octoflow
metrics` prints every run's of a project, a line each, oldest first; a run that failed or was interrupted has none
until a resume finishes it. Its keys:

- `version` (1), `run_id`, `workflow`, `outcome` (the verdict, `error` or `unfinished`), `rounds` and
  `max_rounds`, `quality_gate` and `max_quality_rounds`, `pull_request`, `started_at`, `ended_at` and `seconds`
  of the whole run, and `restored_locked_files`, how many locked files later turns had changed.
- `roles`: per role whose agent ran, its `harness` and `model`, the one its agent ran on (`null` for the harness's
  default), and when its harness did not offer the role's model, `unoffered_model`, the one it was not offered.
- `turns`: `turns` of `state.json` in order, each with `step`, `role`, `harness` and `model` (`null` for a quality
  analysis; `model` is the one the agent ran on, not the role's of `roles` when its harness did not offer that, and
  also `null` for the harness's default and for a session that did not name the model it took instead), `round`,
  `quality_round`, `human_paced`, `started_at`, `ended_at`, `seconds` and `tokens`, and in an ACP run
  `waited_seconds`, and for a turn that reported a wait outside the run `outside_wait_seconds` ([Turn
  timings](#turn-timings-and-the-summary)), and, for a turn whose harness did not offer the
  role's model, `unoffered_model`, the one it was not offered.
- `quality_rounds`: per quality round, `round`, `quality_round`, `gate`, the failed `conditions` and
  `fingerprints_by_check`: for each check or linter, the first word of a finding's rule, and `tests` for failing
  tests, the fingerprints of the findings that failed the gate (the gate's own from `quality.json`, else
  `finding_fingerprint`; what stuck-loop detection compares). Every failing finding has one, 16 hex digits, so a
  round with thousands of findings records thousands; fingerprints, never the findings' text, keep `state.json`,
  which keeps the same records and is rewritten on every heartbeat, far smaller than the quality files. The quality
  file of each round is still in the run directory.

So `jq` answers "which check fails most" and "how many rounds does a run take":

```sh
octoflow metrics | jq -c -s '[.[].quality_rounds[].fingerprints_by_check | keys[]]
                                    | group_by(.) | map({check: .[0], rounds: length})'
octoflow metrics | jq -s 'map(.rounds) | add / length'
```

### Token usage

`tokens` is `{"input", "output", "cache_read", "cache_write"}`, the sums over the model's answers in the turn's
agent session from the turn's start to the second its handoff file was written, as the harness itself recorded
them; `"unknown"` where that record cannot be read; `null` for a quality analysis. It is never estimated. What each
harness records, as of November 2026:

| Harness | Token record the orchestrator reads | |
| --- | --- | --- |
| `claude` | `~/.claude/projects/<project>/<session>.jsonl`, or the same under `CLAUDE_CONFIG_DIR`, looked in first where the orchestrator has it set: each answer's `message.usage`, on every line of the answer, counted once by `message.id` | read |
| `pi` | `~/.pi/agent/sessions/<project>/<time>_<session>.jsonl`: `message.usage` of each assistant message | read |
| `agy` | `~/.gemini/antigravity-cli/conversations/<session>.db`: SQLite rows of protobuf with no published schema | `unknown` |
| `codex` | `~/.codex/sessions/`, `token_count` events in each rollout file, which the orchestrator reads for a [usage limit](#usage-limits)'s reset alone | `unknown` |
| `opencode` | its SQLite database, `message.data`; not installed where this was checked | `unknown` |

A turn's session is the agent's when its prompt went out; a turn whose agent ended in another session, after a
restart, has `"unknown"` tokens, since part of its work is in a log that is not its session's. The answer that an
agent gives after writing its handoff file, if any, counts for no turn. The line claude logs when it stops at a [usage
limit](#usage-limits), or is refused for too many requests otherwise, is no answer of the model and is not counted.

An ACP run (one the app starts over the [Agent Client Protocol](https://agentclientprotocol.com)) reads no session log
for them: its tokens are the `usage` each `session/prompt` response carries (`inputTokens`, `outputTokens`,
`cachedReadTokens`, `cachedWriteTokens`), which the orchestrator appends to `acp-usage.jsonl` in the run directory,
timed when the prompt was sent, so that a prompt answered after its handoff file still counts for its turn. A prompt
still unanswered once the run is done, or when its agent is ended or started again, is given a few seconds (`SETTLE_MS`)
to be answered, then cancelled (`session/cancel`) and given as long again, so that the usage of the answer is still
recorded; a Ctrl-C cuts the wait short. A run interrupted by a Ctrl-C or the app's stop, or one that fails, in a turn or
after its last one (publishing, say), cancels what its agents have pending at once and gives them `KILL_SETTLE_MS` (2
seconds) to answer before it is released and they are killed; a second Ctrl-C does not cut that short. A run another
orchestrator took over records nothing more: its agents are killed with their prompts pending. A session no response
gave a `usage` for has `"unknown"` tokens, and so has a turn whose agent stopped at a [usage limit](#usage-limits) in
it, since the error it answers then does not say what the prompt used. ACP's `usage_update` notification is not read: it
carries the context window and a cost, not the four kinds.

An ACP run also keeps, in its run directory, each role's journal `<role>.events.jsonl`: every session the role ran, each
prompt, ACP's session updates verbatim, each permission asked (numbered by the journal) and its answer, each turn's end
and the agent's exit, one JSON line each after a `{"journal": 1}` header, for the app to replay. A crash, or a failed
write, can cut a line short, inside a character as well: every reader, the app's view included, passes over a line that
does not read, and the next line appended starts on a line of its own. A first line cut short is written again, as the
file holds nothing else yet. Each agent's process group is recorded as `<role>.acp.group` (its pgid and its leader's
start time), so that a resume ends a group the orchestrator before it left behind, if it is still the recorded one,
before starting the role again. While the run runs, `socket` names the Unix socket it listens on, by which the app
answers a permission or stops the run; a run started by serve keeps its output in `run.log`.

## Evals

The unit tests and the e2e scenarios check what the engine does, never how well the agents do with it: a prompt
or workflow change can make runs worse without failing a test. `evals/` is a small set of tasks that real agents do
end to end, each judged by an acceptance test they never see, so that such a change comes with numbers.

**When to run it.** By hand, from a herdr pane, before a release that changes a prompt, a built-in workflow or how a harness is started or its session read; and on the branch of such a change,
once on its base and once on the branch, so that its pull request carries both. And once a week, unattended, for
every harness ([The weekly run](#the-weekly-run)), so that a harness or model that got worse shows without a change of
ours. Never in CI: every trial is a real run, which spends tokens and needs herdr and logged-in harnesses, which
Jenkins's agents have neither of.

```sh
# Every task once, with the default workflow and harness
cargo xtask eval
# Three runs of two tasks, with run's flags after --
cargo xtask eval --tasks feature,bugfix --repeat 3 -- --model sonnet
# A release's binary, or any other program that takes run's and close's arguments
EVAL_ENGINE=target/release/octoflow cargo xtask eval --tasks docs
```

For each task and repeat, the runner clones the task's bundle into a directory of its own, runs the engine there
as `run --no-pr --spec`, with a copy of the task's text as the spec, then runs the hidden test on what the run left
and closes the run's workspace with `close`. The arguments after `--` go to `run` unchanged; the runner refuses
the flags it sets itself and those that would put the change elsewhere. A workflow whose first step writes the
spec, such as the built-in `default` or `product-team`, starts at the step after it, so no
interview waits for an answer; `design`, whose later steps wait for the human too, would hang there and is no
workflow for eval; one without such a step, such as `quick`, cannot take
`--spec`, and the engine refuses it before any agent starts; the runner then stops with an error, recording no
trial, since its arguments would fail every one.
Nor does Claude Code's first-run question, whether to trust the folder: the runner marks each clone trusted in
Claude Code's config file (`~/.claude.json`, or the one in `CLAUDE_CONFIG_DIR`) before the engine starts, and
removes the mark with the clone; `xtask/src/claude_trust.rs` says why it writes that undocumented record, and stops
the eval when it cannot.
`xtask/src/eval.rs`'s module comment gives its flags, the shape of a task and its exit status. A Ctrl-C stops the
eval once the engine has saved its run, keeps that trial's clone, prints the table of the trials before it and exits
130.

The tasks, each a toy Rust crate with no dependency and its own tests, of a different shape:

| Task | Asks for | Its hidden test checks |
|---|---|---|
| `feature` | a function and a command-line flag | their behaviour, usage errors included, and that a test names the function |
| `bugfix` | a fix, given a reproducer | durations of several units, what is still rejected, and a regression test |
| `refactor` | one home for duplicated rounding and formatting | output unchanged against the starting code, and the rounding written once |
| `docs` | a README usage section and doc comments | each command shown, and the code unchanged but for comments |
| `no-dependency` | an aligned table, without a dependency | the table, and no dependency in Cargo.toml or Cargo.lock |

The runner copies a task's `hidden_test.rs` into the clone's `tests/` after the run and runs `cargo test --no-fail-fast`
there, so the crate's own tests run beside it, with the build in the trial's directory; a trial whose `cargo test` did
not run `tests/hidden_test.rs`, as a Cargo.toml with `autotests = false` would not, fails. The hidden
tests are out of the agents' sight, not out of their reach: the clone, its origin and the spec are copies in a temporary
directory, but an agent free to search the machine could find this checkout.

**What the numbers mean.** The runner prints a row per task and one for all of them, and appends a JSON line per
trial to `evals/results/<date>-<config>.jsonl`, where config is `--config` or the arguments after `--` (`default`
for none). Commit that file with the change it measures.

- `passed`: how many trials the hidden test accepted. This is the number that matters; the others explain it.
- `rounds`: review rounds, from `metrics.json` ([Run metrics](#run-metrics)); 1 is approved at the first review.
- `quality rounds`: quality rounds over the run, 0 without `--quality-gate`.
- `wall time`: the engine's run, as the runner measured it.
- `tokens`: the four counts of [Token usage](#token-usage) summed, over every agent turn of a run, and only for a run
  whose every agent turn's tokens are known; cache reads make up most of a Claude Code run's.

A mean is over the trials that know the value, `?` when none does, and `(k/n)` says it is over k of the row's n. A
run that failed or was interrupted has no `metrics.json`, so it adds to `passed` and `wall time` only. Five tasks
and a few repeats are a small sample: one trial more or less passed is noise, a shift across tasks and repeats is
not. Compare results of the same tasks only; a line's `commit`, this checkout's HEAD, says which, and its
`harnesses` which harness CLIs its roles ran in, each kind to the first line its `--version` printed before the
first trial, or `"unknown"` when that failed (lines before 2026-12-13 have none); the kinds are those `--agent` and
`--role-agent` give, else the default workflow's, over the default workflow's roles even when `--workflow` or
`--workflow-file` names another, whose own roles and harnesses `harnesses` does not read. The Rust series'
first trial, `bugfix` in `evals/results/2026-11-11-default.jsonl`, is no baseline for wall time or tokens: an unknown
part of its 73m49s was its Builder's pane waiting on Claude Code's trust question, which later trials are not asked,
and its `tokens` are `null` because one turn's are unknown, most likely that waiting turn's; which turn cannot be
known, since its clone was deleted with the run. The next, in `evals/results/2026-11-17-default.jsonl`, took 1m00s
and has every turn's tokens (GitHub #364).

A result line holds `version` (2 since the tasks became Rust crates, whose numbers start a new series on 2026-10-31; 1
for the Python tasks before), `date`, `config`, `run_args`, `engine` (`EVAL_ENGINE`, or `this checkout's build`),
`commit`, `task`, `repeat`, `passed`, `engine_exit` (the exit status of the engine's run, minus the signal's number when
one ended it), `seconds`, `hidden_test_output` (the last lines of `cargo test`'s output, ending, when it did not accept,
with the tests that failed), `run_id`, and from `metrics.json`, `null` without one: `outcome`, `rounds`,
`quality_rounds`, and `tokens`, the four counts summed, `null` also when a turn's are unknown. Evals of one
configuration on one day share a file, told apart by `commit`, which ends in `-dirty` when a tracked file differed from
it. `jq` sums a file up by commit and task:

```sh
jq -c -s 'group_by([.commit, .task]) | map({commit: .[0].commit[:12], task: .[0].task,
                                             passed: (map(select(.passed)) | length), runs: length})' \
    evals/results/2026-10-31-default.jsonl
```

**Telling a regression.** `cargo xtask eval-compare [--results DIR]` compares, for each config with result files in DIR
(`evals/results/` by default), its newest file with the newest one before it. A file holding a line of a version other
than 2 is skipped, whatever that version's keys, so the two compared are of the same series, and the report names a
skipped file newer than the older one compared. It counts a regression when any of these holds, each judged over the
whole file:

- the newer file passes at least 2 fewer trials than the older one, whatever their trial counts (`fewer passes`);
- a task in both files that passed every trial in the older one passes none in the newer one (`task lost`);
- the mean `rounds` over the trials that have rounds is 0.5 or more above the older file's (`more rounds`);
- a trial of the newer file has `engine_exit` 1, the engine ending the run with its own error, whatever the older
  file holds (`eval broken`). A trial whose engine made no run is never recorded, since the runner stops the eval
  there, so an eval that broke before its first trial shows as a missing file, not here.

It prints a Markdown report: a line naming the configs that regressed, then per config the two files, the harness
versions their lines record, old → new, a table of passed, mean rounds and mean tokens per task, old → new, and each
rule that tripped, with its numbers. It exits 0 when no config regressed, a config with a single file included; 1 when
one did; and 2 for a usage error, a directory or result file it cannot read (a line that is not JSON or lacks `version`,
or a version-2 line that lacks `task`, `passed` or `engine_exit`), or a report it cannot write. The rules ask for a
shift, not one trial more or less, for the small sample's sake (above).

**Changing a task.** A toy repository is source in `xtask/src/toy_repos.rs`, as text, so that neither Cargo nor the
quality gate takes it for this repository's code; `cargo xtask bundles` rebuilds the bundles, and its `--check` fails
when one is not of the source. xtask's tests (`cargo nextest run -p xtask`) run that check, and run each hidden test on
its task's starting point, which it must reject, and on a solution of it, which it must accept. A task changed since a
result line was written makes that line incomparable with newer ones.

The runner is a chore of the repository's, `cargo xtask eval`, that runs the engine as a program, not a command of the
engine, so that it judges whichever binary `EVAL_ENGINE` names, a release's too.

### The weekly run

`evals/weekly.sh [--dry-run]` measures each harness CLI as installed, never upgrading one: in a worktree of its own,
`~/GitHub/octoflow-ai-evals`, on a freshly fetched origin/main, it runs `cargo xtask eval --repeat 3 --config <kind>
-- --agent <kind> --permission-mode bypassPermissions` for claude, codex, agy, opencode and pi in turn, then
`eval-compare`, and opens a pull request from `evals-<date>` adding the week's `<date>-<kind>.jsonl` files, with the
report as its body. A regression also opens an issue `Eval regression <date>: <configs>`, labelled `needs-triage`,
which ticket-sync brings into `.scratch/`. bypassPermissions because an unattended trial that asked would wait for
ever: it gives agy, claude and codex their flags that never ask, and opencode and pi ask nothing anyway. A config whose
eval fails does not stop the rest, and a run that fails halfway or is stopped still sends what it wrote, the pull
request naming each config that did not run in full; the script's header has the details, its exit status included.
`--dry-run` stops before the push, printing the pull request and issue it would open. The records are test records,
so the pull request needs no change file and, auto-merged on green, releases nothing.

A week costs 75 runs, 5 harnesses × 5 tasks × 3 trials, and takes a few hours, every one real tokens. It runs from a
systemd user timer on the machine that has herdr and the harnesses logged in, not from Jenkins. The units, for
reinstalling as `~/.config/systemd/user/octoflow-evals.service` and `octoflow-evals.timer`, beside
`octoflow-update.timer`:

```ini
# octoflow-evals.service: the weekly eval (docs/design.md, The weekly run). What it did, or why it failed, is in
# `journalctl --user -u octoflow-evals`.
[Unit]
Description=Run octoflow's evals for every harness and send the records as a pull request

[Service]
Type=oneshot
# Up to an hour for herdr, which a catch-up after a boot (Persistent, in the timer) often fires before; still none, and
# the script refuses, saying why.
ExecStartPre=/bin/sh -c 'for i in $$(seq 60); do \
    herdr status server | grep -qx "status: running" && exit 0; sleep 60; done'
# The main checkout's copy of the script, so that checkout stays on main.
ExecStart=%h/GitHub/octoflow-ai/evals/weekly.sh
# A user manager's PATH lacks ~/.local/bin, ~/.cargo/bin and ~/.opencode/bin, where the harnesses, cargo, gh and
# herdr are.
Environment=PATH=%h/.local/bin:%h/.cargo/bin:%h/.opencode/bin:/usr/local/bin:/usr/bin:/bin
# herdr's default session; Environment=HERDR_SESSION=<name> reaches another.
# 75 real runs take hours; one that hangs stops at this, sending what it wrote.
TimeoutStartSec=12h
# On a stop (a shutdown, the timeout above) the script still pushes what was written and opens its pull request.
TimeoutStopSec=5min
Nice=10
```

```ini
# octoflow-evals.timer: Sundays at 02:00; Persistent catches up on a week missed while the machine was off, once herdr
# runs within the hour the service waits for it.
[Unit]
Description=Run octoflow's evals every Sunday

[Timer]
OnCalendar=Sun 02:00
Persistent=true

[Install]
WantedBy=timers.target
```

`systemctl --user daemon-reload && systemctl --user enable --now octoflow-evals.timer` installs it, and `systemctl
--user disable --now octoflow-evals.timer` stops it; merged records stay as history, and an issue opened in error is
closed by hand.

## Provenance trailers

The commit a run publishes ends with git trailers that say what made it, after the line that names the run
(`commit_note`), and the pull request's body repeats them as a table under its first line (`provenance`):

| Trailer | Value |
| --- | --- |
| `Octoflow-Run` | the run id, which names the run directory and the run's `summary.md` |
| `Octoflow-Workflow` | the workflow's name |
| `Octoflow-Role` | one per role whose agent ran, in the order they first started: `role=harness/model`, the model its agent ran on, `default` when no flag or workflow file set one, followed by a space and `(opus not offered)` when its harness did not offer the role's model (`sonnet (opus not offered)`, `default (o3 not offered)`); a role that ran in two harnesses over resumes names the one it ended in |
| `Octoflow-Gate` | with `--quality-gate` only: the last quality round's gate and how many quality rounds its review round took, such as `OK after 2 quality rounds`; `, then turned off` appended, as in `ERROR after 1 quality round, then turned off`, when `resume --no-quality-gate` turned the gate off after that quality round and the Builder changed the code since, so nothing judged the final change; no trailer when the gate was turned off before any analysis finished |

So which harness and model built and reviewed a change can be read from history:

```sh
git log --format='%h %(trailers:key=Octoflow-Role,valueonly,separator=%x2C )'
git log --format='%(trailers:key=Octoflow-Gate,valueonly,separator=%x2C )' | sort | uniq -c
```

Commits made before 0.84.0 carry the same trailers under the keys `Orchestrator-Run`, `Orchestrator-Workflow`,
`Orchestrator-Role` and `Orchestrator-Gate`, which these queries do not match.

The commit is made once: a resume in `publish` whose commit already exists does not amend it. Signing agents'
commits is a separate question.

The body also quotes the run's handoff files (the spec, the last report, the last quality file and the reviews), and an
agent may have copied a token from a log into one. So the title and body are scanned for secrets before `gh` opens the
pull request, by gitleaks with the rules of the run's base; the sections are scanned whole, though the body cuts
long ones, as no rule finds the part of a private key a cut leaves. With a finding, or a scan that cannot run, none is
opened: the run stops in phase `publish` with its branch pushed, and a resume opens it once the scan passes. A finding's
error names the files the text comes from, for the human to take the secret out there.

## Deleting run branches

A run that opens a pull request leaves its branch `orchestrator/<slug>-<key>` locally and on `origin`. `prune`
deletes it once the pull request is merged, or has been closed for 14 days, and every run that will open a pull
request does the same sweep before it starts; the sweep passes over branches it kept before, `prune` looks at
them again, and the sweep spares the branch checked out in the project, which the starting run is about to take as
its base. Only a run's own recorded branch is a candidate, and only when the run has a pull request and is not
`running`. A run without one may hold the Builder's uncommitted work, so it is never touched. The pull request's
state and head commit come from `gh pr view`, run where the project is.

**Invariant:** a branch is deleted only when everything on it is reachable from its pull request's head commit.
The local branch goes when its tip is that commit or an ancestor of it, which is why it is deleted with
`git branch -D`: `-d` checks against HEAD or the upstream, and refuses a squash-merged branch. `origin`'s goes only
while it is at that commit, under `--force-with-lease`, so a push that lands meanwhile fails the delete. A side
with more commits, or a local branch checked out in any worktree, is kept, and the reason is recorded as the
run's `branch_cleanup` (`kept: …`, or `deleted` when both sides are gone). The record is added to `state.json`
without changing its modification time, so a stale run does not look live again.

A branch checked out in the run's own `--worktree` would stay for good when the worktree outlived the run:
`leave_worktree` only logs a removal that git refused, and `close` handles failed runs only. So for a candidate run
whose saved `worktree` is its own, `.octoflow-ai/worktrees/<key>`, and still a worktree of the project, `prune` first
decides the worktree, by a rule like the branch's: it is removed, without `--force`, when `git status` lists nothing,
the run's own branch (or a detached HEAD) is checked out in it, and its HEAD is the pull request's head commit or an
ancestor of it. What it holds that git tracks can then be restored from the pull request; ignored files go with the
worktree, as `close` discards them too, so a hand-made `.env` there is lost. (Counting them would keep every worktree
with build output, such as `target/` or `node_modules/`, for good.) A worktree with uncommitted changes, another
branch checked out, or commits that head lacks, or one git refuses to remove (locked, say), is kept, with its reason
recorded in `branch_cleanup` beside the branch's own (a kept worktree keeps its branch checked out, unless it now holds
another one). Worktrees no run names, or
that are not the own one of the run naming them, are never touched, nor are a finished `--no-pr` run's (it holds the change) or a
failed run's (`close`). Before reading which branches are checked out, `prune` runs `git worktree prune` (not in a
`--dry-run`), which forgets every worktree of the repository whose directory is gone, not only the runs'. A worktree
whose directory is gone holds no branch, so a `--dry-run` reads its branch as free either way.

**Recovery:** GitHub keeps `refs/pull/<n>/head` after a branch is deleted, so every deleted branch can come back
from its pull request: with the pull request's "Restore branch" button, or with
`git fetch origin pull/<n>/head:<branch>`.

## Closing a run

A run that opens a pull request closes its workspace and removes its worktree itself. A failed or stale run, and a
`--no-pr` one, leave them, and `close` cleans up after one of them; only a run that fails, not one interrupted, before
it launched an agent closes its workspace itself, whose panes are still empty, unless the command that failed was typed
in that workspace, whose closing would end it before it printed why. A fix round, which closes the run's workspace as it
starts and the one it opened as it ends ([Watching the pull request](#watching-the-pull-request)), leaves such a
workspace open too, and the log says so (`Agents::vacate`). It closes only the panes of the run's agents there, but for
the one the command runs in, and works in a workspace of its own. herdr finds an agent by its name in the whole server,
so one that still ran would be given the round's turn: where one does, as an agent that itself typed the resume, the run
stops before the round's first turn and says to have it exit. A workspace of the same id in another herdr server is not
taken for the run's. The one left open is the human's from then on: neither the run's end nor `close` closes it.

`close` refuses a run that is
`running`, or saved as `done` while its orchestrator is still ending it, since an orchestrator still drives it. Every
run it accepts loses its herdr workspace, and its local refs under `refs/orchestrator/<run id>/`, which hold the commits
of the files its locking steps locked and its rounds' snapshots: a run that ends `done` deletes the first itself and
keeps the second for the Changes tab, but a closed run is never resumed, and without `close` nothing would delete them,
so `git gc` would keep those commits for good. A ref can exist although `state.json`'s `locked` is empty, as a round's
snapshot always is, or when the run's first lock failed after making it, so `close` looks for them whatever `locked`
says. A run that an earlier release started has its refs named by its key, the random end of its id, instead
(`refs_by_id` in `state.json` tells). Two such runs of one key keep them under the same names, which do not tell whose
each is, so they stay at the end of one in `done` and at its close, which both say so, until the last of these runs is
closed; a `close --all --dry-run` counts the runs before each as closed, as they will be. A run that locked nothing in a
directory that is not a git repository with a commit, such as a `--no-pr` run's, has none, and `close` runs no git
command for them. A run that locked files where git now refuses the repository, such as a checkout of dubious ownership,
is not closed: `close` fails, naming the refs, and closes it once git reads the repository again. What happens to the
files depends on whose they are:

- **A failed or stale `--worktree` run**: its own worktree is removed with `git worktree remove --force` after `close`
  lists the files `git status --porcelain --untracked-files=all` shows, which go with it. The run's own is the one at
  `.octoflow-ai/worktrees/<key>` in the project, whichever way `state.json` spells the project's path, such as through
  a symbolic link (`run_worktree.rs`, the rule `prune`, a run's end and a fix round's end go by too). A link below the
  project does not count: with `.octoflow-ai` or `.octoflow-ai/worktrees` linked elsewhere, no worktree there is taken
  for a run's own. Nor is one whose key another run of the project has too. Any other worktree `state.json` names,
  another run's or one made by hand, is kept, and `close` says so and closes the run all the same. The branch is
  deleted only when it is one the run made, `orchestrator/<slug>-<key>`, no other run of the project has the key, it has
  no commit beyond the run's `start_commit`, where its own work starts, and no worktree that
  stays has it checked out or is rebasing or bisecting it, where git would refuse. Git also refuses for a worktree
  whose directory is gone but which it still has registered; `close` then keeps the branch rather than have git forget
  the worktree, which may only have been moved. The Builder never commits, so such a branch holds nothing; one that is
  kept is recorded with the reason. A run that ends with nothing to publish deletes its branch by the same rule
  (`run_branch.rs`). The branch is looked at even when the worktree is already gone, so a `close` that
  failed after removing the worktree finishes the job the next time.
- **A failed or stale in-place run**: the checkout and its branch are the human's, so they stay as they are.
- **A finished run**: a `--no-pr` run's worktree holds the change, so it stays, and `close` prints its path.

Each step passes over what is already gone, a workspace herdr no longer has included, and any herdr or git
failure stops `close` with an error before anything is recorded. Once every step has succeeded, what was done is
recorded as one line, the run's `closed`, such as `workspace closed; worktree deleted; branch deleted`, with
`; refs deleted` at its end when `close` deleted any refs or `locked` says the run had some, so a retry after a
`close` that deleted them and then failed still says so. As with
`branch_cleanup`, it is added to `state.json` without changing its modification time, and only if the file has
not changed since `close` read it. `list` and `show` print it, a second `close` only prints it again, and
`resume` refuses a closed run, `--force` or not, since its worktree and branch may be gone. A closed run that was
stale is no longer marked `stale` in `list`, and its line offers no `resume` command, which would be refused.

`close` first decides what closing the run would do, looking at herdr and git without changing anything, and then does
it, so that `--dry-run` prints, from the same decision, each step with what it would close, delete or keep, the
worktree's uncommitted files included. `close --all` does this for every run of the project in run id order, deciding
each just before closing it, so a run resumed since the sweep began is found running and skipped, as is one whose
`state.json` was removed meanwhile. A run that is running, or whose `state.json` this engine does not read, is skipped
with a line saying why; one already closed is only counted. A run whose close fails gets a line with the error and the
sweep goes on, ending with exit status 1; as each step passes over what is already gone, running `close --all` again
finishes it. A Ctrl-C starts no further run; the run being closed finishes, or fails as `close` would and is finished by
the next sweep. Run directories stay, so `list` and `show` still show closed runs; `prune` is not part of it.

## Refreshing a conflicted pull request

A run whose merge of the base branch conflicts pushes its branch without the merge and opens a draft whose
description starts with a warning listing the conflicting files. Once you have resolved them and pushed,
`refresh` looks at each finished run whose pull request was opened over a conflict, or the one run it is given,
and asks `gh` whether it merges cleanly now. If it does, `refresh`:

- removes the conflict warning from the description, leaving the rest of it, your edits included, as it is;
- marks the pull request ready for review if the run approved or finished, and leaves it a draft otherwise;
- forgets the conflict in `state.json`, so `show` no longer lists it, and records there that it cleared it, so the
  next `drain` takes up the run's spec once, as though it had cleared the conflict itself
  ([Draining specs](#draining-specs)).

A pull request merged or closed meanwhile has its conflict forgotten and the clearing recorded the same way, so
that the next `drain` settles the run's spec by it: `done` for a merged one, `ready-for-human` for a closed one.
`refresh` does not touch it otherwise. The description is scanned for secrets before it is posted again, as when the
run opened it; with a finding, or a scan that cannot run, the pull request and the recorded conflict stay as they
are, `refresh` says why, goes on with the other runs and exits `5`, and a `drain` goes on too. One that still
conflicts, or whose mergeability GitHub is still computing, is left as it is, and `refresh` exits `5`; run it again
later. It prints a line per run.

## A run from a GitHub issue

`run --issue N` takes its task from issue N of the repository `gh` resolves in the project, the same one `gh pr
create` opens the pull request in, so `Closes #N` names that issue. Once the run's other flags have passed the
checks that need no network, and before anything starts, the run reads:

- the issue, with `gh issue view N --json number,title,body,author,state,url`;
- the repository's default branch, with `gh api repos/OWNER/REPO`, OWNER and REPO taken from the issue's URL;
- the issue's comments, every page of them, with `gh api --paginate repos/OWNER/REPO/issues/N/comments`: unlike
  `gh issue view`, which gives a comment's author as a login alone, it gives each author's account type, so a bot
  is told from the user whose login it shares;
- for each user who wrote the body or a comment, once per user, their permission on the repository
  (`gh api repos/OWNER/REPO/collaborators/LOGIN/permission`, as the watch asks it for review threads). Admin,
  maintain and write count as write access; a bot, an organization, a deleted account and a user GitHub does not
  know have none.

When the issue's author has write access, the task is `Issue #N: <title>`, the title less any control or
bidirectional formatting character, which would make a terminal show other text than the agents read, then the
body; otherwise it starts `Issue #N` alone. Then comes each comment by someone with write access, oldest first,
under a line naming its author. Text by anyone else is left out because the agents act with the project's
credentials: an issue anyone can open must not be able to steer them. That holds for a non-writer's title too,
which they can edit at any time, also after a writer has commented and after you read it. The first line is the
name the run, its branch and its pull request go by. A closed issue is refused,
and so is one whose author has no write access and on which no one with write access has commented other than with
a blank comment. A failure of any of
these reads, including gh missing or logged out and an issue the repository does not have, stops the run before it
starts, naming the issue. The task then goes where a task given on the command line goes, so the Spec Collector
interviews from it and every workflow takes it.

`state.json` records the issue (`issue`: its number, URL and the default branch read with it), saved only for such a
run; `show` names it. The pull request's body says `Closes #N` after its first line. GitHub closes the issue on merge
only for a pull request into the default branch, so a run whose base branch is another one logs that merging will
not close the issue, just before it opens the pull request; the body still names it. Nothing is written on the issue.

## Watching the pull request

A run started with `--watch-pr`, or of a workflow whose file says `watch_pr = true` and started without
`--no-watch-pr` (or a run resumed with `--watch-pr`), does not end when its pull request opens. It goes on to phase
`watch` and looks at the pull request every 60 seconds, keeping its heartbeat, until one of these:

- merged, and every check run and status on the merge commit passed: the run ends done, as any run does, and you are
  told. A merge commit no check reports on within 10 minutes of the merge is taken to have none, as in a repository
  that builds only pull requests;
- a check of the pull request failed, or it conflicts with its base: the Builder fixes it in a fix round (below), up
  to `--max-watch-fixes` times (default 3); past that the run fails naming the check and its URL, or the base to
  merge and the files that conflict, and the causes of the rounds taken. GitHub does not list the files, so the watch
  fetches the base and head branches into your checkout and asks `git merge-tree`, which leaves the working tree
  alone; with a git older than 2.38 it names the base only;
- with `--answer-reviews` (or a workflow's `answer_reviews = true`), and no conflict or failed check: a review
  thread to answer starts a review round (below). A thread is to answer while unresolved and it holds a comment by a
  user GitHub gives `admin`, `maintain` or `write` on the repository that no reply the run posted answers;
- closed without being merged, or a check of the merge commit failed: the run fails saying which, with the URL. A
  merged change is not reverted.

`state.json` keeps where the watch got (`watch`: `checks_pending`, `awaiting_merge`, `merge_building` or `fixing`), which
`list`, `show` and the app's run record show, a fix round with what it answers and its number ("fixing failing check
build (round 1 of 3)", "fixing 3 review threads (round 1 of 3)"), or, while a question the run asked in a review
thread stands, "waiting on your answer in 2 review threads" (below). A failed or interrupted watch is resumed with
`resume`, which looks
again from where the pull request is then; it does not publish again, as that would switch the checkout back to the
branch you may have moved on from. `resume --no-watch-pr` ends a watching run done. A `gh` that fails is logged and
asked again at the next look; one missing or logged out, or a pull request URL it cannot be asked about, fails the run,
as no later look could succeed. Under `drain --watch-pr`, a run that ends done marks its spec `done` (a ticket
`resolved`), so what waits on it starts in the same drain.

The watch reads the pull request through one `Host` operation, `watched_pr`, which gives a snapshot: open (with
whether it conflicts and its head's checks), merged (with the merge commit and its checks) or closed, each check
pending, passed or failed. What a snapshot means for the run, including the 10-minute rule, is a pure function of the
snapshot and the time in `workflow/watch.rs`. The alternatives were the workflow parsing `gh`'s JSON itself, which
spreads `gh`'s format through the run, and `Host` judging the run, which puts the run's rules, and the fix rounds to
come, into the layer that only reads. The merge commit's checks come from one GraphQL query whose nodes have the
shape of `gh pr view`'s `statusCheckRollup`, so one parser reads the pull request's checks and the merge commit's,
where the REST API would take two calls in two shapes.

**Fix rounds.** A fix round works in a git worktree of the run's branch, checked out at `origin`'s: the run's own
worktree, or for a run in the project's checkout `.octoflow-ai/worktrees/<key>`, which becomes the run's worktree from
then on. The human's checkout is never touched, so a run in phase `watch` still does not stop another run from
starting there; the alternative, counting a watching run as live in its checkout while it may still fix, would hold
the checkout for as long as a review takes. The run's agents are closed and opened again in the tree, and closed at
the end of the round, but not a herdr workspace the resume was typed in ([Closing a run](#closing-a-run)).

For failed checks, the last editing step's role gets `CI_FIX_PROMPT` and `watch-fix-<k>-checks.md`, which lists each
failed check with its URL, its CI's description and, for a GitHub Actions job, the end of `gh run view --log-failed`;
another CI's log GitHub does not have, and the file says so. A round ends with no turn when GitHub no longer lists a
failed check of its head, as after a check was run again. For a conflict, the watch fetches the base, merges it in, and
the role gets `CONFLICT_FIX_PROMPT` with the files to resolve; a merge that conflicts in nothing takes no turn. The
quality gate judges the change and not what main brought in: a conflict round moves the run's base to the base branch's
commit it merges, and with the gate a checks round moves it to the merge-base of the branch and the base branch, which
publish may have merged in. With the gate, the round's result is judged as further quality rounds of the run's last
round and answered with `QUALITY_FIX_PROMPT`, up to `--max-quality-rounds`, as in the steps. Then what changed is
committed on top, scanned for secrets from the head the round started from, and pushed, never forced. Before the commit,
the round checks what its turns left, as a role may break its prompt's rules: a tree no longer on the run's branch, or
files staged for the push holding conflict markers stops the run in phase `watch` for the human to put right. For a tree
off the branch the error also says how to take over commits made there that the branch lacks, by a fast-forward or a
cherry-pick, and for a branch that is gone, as when the role deleted or renamed it, how to make it again; the commits
the round made on that branch before are then among those to take over. A role may also switch back itself, so before
the push the round looks for such commits too, and stops with the same advice. The worktree's own HEAD log tells which
were made there, and a round starts that log where git is set to keep none. Once the worktree is at the pull request's
head, before the first turn, the run saves which commits were made there that the run's branch lacks (`made_before`),
and writes to the log that HEAD is on that branch. Every other one counts as the round's, and so do the ones made there
that the run's branch had when a checkout or a rebase left it in the round, before it went. A branch renamed while
checked out goes on under its new name, so commits from before the round that it had then do not count; nor do any made
in another worktree. One too many costs a turn, and one too few leaves a report of work that was not pushed. The clone's
other branches do not tell, as other runs and the human commit on them meanwhile. A resume first settles what became of
the commits, also where the worktree was removed. Where the files of one branch, as it was left, have the work of each
commit made in the worktree that another has beside it, also before the round, or of what that commit was amended to,
where that one has each file the commit changed as the commit left it, or in a state it was in nowhere beneath it, back
to the pull request's head, and the run's branch, where the human is told, neither has that one's change nor ever had
that one itself, taken back or not, the error names the first branch alone, and the run saves those works. Once all that
was named is taken over, the resume tells of the other branch if the files of the run's branch lack one of them, by
whichever commits it came; where git cannot tell, as at a conflict, it goes by the other branch's commits. What a named
commit was amended to counts for it by the same rule, and only where git tells that the files of the run's branch have
its work by then, and the branch has the commits beneath it. Taken over, the round's report stands and no second turn is
taken, but the gate judges the change again before the push. A cherry-pick whose conflict was resolved is another change
than the commit's, so one made since the stop counts by its author, date and subject, which git keeps. An amend may keep
them too: where, as the run stops, there is another commit with the same three, made in the worktree or one that git has
by any ref or the log of any worktree, that makes another change or that git does not compare with it (a merge, or one
beneath the other), or git cannot list what it has, they tell nothing, and only the commit's own change counts, or what
it was amended to. At a second stop before the round goes on, what the run's branch has or had is no such other commit,
since the human's own picks are there. Left out, the round's reports speak of work that is not there, so they are moved
to `watch-fix-<k>*.left-out.md` and the turn is taken again, its prompt naming the commits (`LEFT_OUT_NOTE`), and the
gate judges it anew; a conflict round's turn is then taken on the merge committed already. The commits decide what is
left out, so where the run's branch had a place's own commits and took them back, the error names the place, but a
further resume with nothing done keeps the reports; not where it had only what they were amended to. A commit left out
is asked for again only once the round commits on top of it, or had it on the run's branch when that went. The steps'
error for a run off its branch gives the same advice. A marker line is one that none of the commits the round could take
it from has at that place: the round's head, the base's commit, a merge in progress's other side, and what each merge
the round committed brought in, its parents but the first, which is the round's own. A secret found stops it there too,
the error saying to amend the round's one commit, as a reset, publish's advice, would undo a conflict round's merge. The
fix turns are the run's turns, in its summary and metrics.

`state.json` records each round as it starts (`watch_fixes`: the head it answers, its cause, and once it ends how: the
commit it pushed, changed nothing, or dropped), so a resume finishes a round under way while the pull request is still
open at that head, each part taken again only if not done yet: its files not written, its merge not made or not
committed. A pull request merged, closed or pushed to since drops the round: its worktree is removed, never forced, and
the run's branch, if it is one the run made, moved back to the head the round answered, so a commit it never pushed
cannot leave the branch diverged from `origin`'s; the log names the commit it was at. A worktree holding changes stays,
since it may hold a resolution the human was sent to finish, and the branch then stays too, which the log says if it is
not at that head; a later round resets a clean tree left at another commit to the head it answers, and stops for the
human at one with changes. Where the pull request's branch was rewritten since, as by an amend or a reset that was
force-pushed, a commit the run's branch holds may be one that was taken off there. The commit the run published
(`published_commit`) and the rounds saved so far tell: a commit in the history of that one, or of one a round answered
or pushed, which the run's branch has and which is on neither `origin`'s branch nor the base branch any more. So it is
found also where the commit on top of it was amended on the run's branch. A round that has not begun then starts from
`origin`'s branch, the run's moved there whoever made it, and the log names the commit it was at, since that may hold
commits of the human's too. A run published by a release that did not save that commit goes by its rounds alone. Other
commits that `origin` lacks stay on the branch, and the round's push takes them along. A round's push goes through only
while `origin`'s branch is at the head the round answers, which git checks as it pushes (`PushTo::over`, a lease), and
only as a fast-forward of it, so it never rewrites the branch. Where someone pushed to the branch, reset it or deleted
it while the round was under way, the round is not pushed and the run fails, its error saying where the branch is now,
and a resume drops the round as above. Before the watch records a new round it asks where `origin`'s branch is, and
where that is not at the head the look saw it looks again instead; a branch that is gone ends the run with the fetch's
error. A round an earlier orchestrator left is taken up without that check. A push git failed counts as done where
`origin`, asked once where it is fetched from, has the commit pushed: with several push URLs git holds each to the
commit pushed over, and one that is down or at another commit is left as it is, which the log says.

A `publish` resumed before its pull request was open, whose earlier push was saved (`published_commit`), first asks
where `origin`'s branch is now, and pushes only over that commit. It pushes nothing where the run's branch is not on top
of it, or still has a commit that was published and is on neither that branch nor the base branch any more, since the
push would bring that back; where the base branch is gone from `origin`, what it had counts too. The error says where
the branch is and what the ways on are: a reset to `origin`'s, or closing the run where that is gone, or a forced push
of the run's, as it was just scanned for secrets, which git refuses once `origin`'s is elsewhere than the error says
(`--force-with-lease`). After either command the two branches are at one commit. A branch that is gone is made again by
the run only if the run's has no such commit. Of a published commit the clone no longer has, it cannot tell that.

**Where a run works.** A `--worktree` run's steps, its publishing and every run's fix rounds work only in the
worktree at the run's own place, `.octoflow-ai/worktrees/<key>`, also where the project, `.octoflow-ai` or
`.octoflow-ai/worktrees` is a symbolic link, though at the end such a one below the project is kept ([Closing a
run](#closing-a-run)). If `state.json` names another worktree, or a link at the place itself leads to one, the run
leaves it untouched, starts no role and fails (`refused_worktree` in `run_worktree.rs`), saying what to set `worktree`
to or to remove the link, and to have git take note of where that worktree is (`git worktree repair`), since one moved
by `mv` is still registered at the old place. The run's agents are closed too, unless the resume was typed in their
herdr workspace, which the error then asks to close. Where the run's branch has commits that the pull request's head, or
for a step the commit its work starts from, lacks, as made in that worktree, the error also says to keep them on another
branch and move the run's branch back there, unless they are the run's own, since the run would push them. A fix round
makes its worktree when there is none; a step from round 1 on expects the run's change in it, so where nothing is at the
run's own place the error gives the `git worktree add` that makes it and says to bring the change over. The resume then
sets that worktree up as one the run made (`tree_by_hand`), before a role starts, and leaves what was brought over as it
is. A run past its steps whose change is published, or that has none, does no more work there, and ends as [Closing a
run](#closing-a-run) tells its worktree.

A head a round already answered is not answered twice: the
watch waits for the checks of the pushed head, and a round that changed nothing fails the run at the next look that
still finds the failure. A dropped round answered nothing, so a head that fails again gets a round of its own. Every
round counts toward `--max-watch-fixes`, and `--max-watch-fixes 0` fails the run at the first failure, as a watch did
before it had fix rounds.

**Review rounds.** A run that answers reviews (`--answer-reviews`, saved as `answer_reviews`) reads, at each look at an
open pull request, its unresolved review threads with a second `Host` operation, `review_threads`: one GraphQL query of
`reviewThreads` (the last 100 threads, the newest, and the last 100 comments of each), then GitHub's REST permission of
each user who wrote a comment, once per user per look. `authorAssociation` would not do: `COLLABORATOR` includes
read-only collaborators. A deleted account and a login GitHub does not know count as no writer, and so does a bot,
which has no permission to ask, unless the run names it (`--review-bot` or the workflow's `review_bots`, saved as
`review_bots`): a comment whose author GraphQL types as `Bot` and whose login is on that list counts as a writer's,
unasked, but only the comment that opens its thread: the first, with no `replyTo`, which GitHub sets on every reply. A
bot's reply does not count, to itself, to a reader who may have prompted it, to a writer, or to the run, whose reply it
would otherwise answer round after round, and whose question to you it would otherwise take as answered; so whoever
can make a named bot speak cannot reach the Builder through it. A thread longer than the 100 comments read gives no
bot's comment that standing, since its first is not among them. Naming a bot still trusts whatever it opens a thread
with: a bot that comments when others ask it to, such as `github-actions` running a fork's `pull_request_target`
workflow, or a reviewer bot that takes commands from anyone who mentions it (CodeRabbit's chat commands, unless limited
to members), extends that trust to them. A comment
GitHub gives a `replyTo` opens nothing, even when the comment it answers is no longer read. Whether GitHub keeps a
reply's `replyTo` once the comment it answers is deleted is unverified; if it drops it, that reply passes for the
thread's opener (TODO.md, "A named bot's reply may open its thread"). GraphQL gives an app's bot
by its slug alone (`copilot-pull-request-reviewer`, `coderabbitai`) where REST and the web add `[bot]`, so a trailing
`[bot]` is ignored on both sides, as are case and surrounding spaces; and since a user could register that slug as a
login, only an author typed `Bot` matches. `judge` stays a pure function, of the snapshot and the threads, and ranks
causes: a conflict, then a failed check, then threads to answer, which an open pull request reaches with every check
passed or pending. A run without `answer_reviews` reads no thread, and a plain conversation comment, not in a review
thread, never counts. A read of the threads `gh` fails is logged and the look goes on without them, so a failing check
or a conflict is still answered while they cannot be read.

The `gh` account the run posts with is usually your own, so authorship cannot tell the run's reply from your comment:
each round records the id of every reply it posted (`replies`, by thread) and the newest comment of each thread it gave
the Builder (`asked`). A reply answers the comments of its thread up to that one; a writer's comment after the reply,
or one written while the round worked, still waits, and the thread counts again.

A review round is a fix round with that cause. The role gets `REVIEW_FIX_PROMPT` and `watch-fix-<k>-threads.md`: each
thread numbered, with its file, line, diff hunk and comments in order, each comment quoted so that its text cannot pass
for the file's structure. Only writers' comments are given in full: anyone can comment on a public repository's pull
request, and a writer's word in a thread would otherwise hand the Builder a stranger's instructions, so a comment by
anyone else is named and its text left out. Its report, `watch-fix-<k>.md`, answers each thread under
`## Thread <n>`, `Answer: fixed`, `declined` or `question` first and then the reply, which may quote a heading inside a
fenced block. A report that leaves a thread out, or gives it no answer word or no reply, is moved aside and asked for
once more (`RETRY_REVIEW_PROMPT`), as a verdict without its line is; a thread the second report leaves out too is
answered `question`, "The Builder gave no answer.", so the run posts nothing the role did not write but that. A report
that answers a thread `fixed` where the round would leave the pull request's files as they are, whether it committed
nothing, or only commits that undo each other, or its work is gone from the branch at a resume, is moved aside too, to
`watch-fix-<k>.unchanged.md`, before anything is pushed or posted, and the role is asked once more
(`UNCHANGED_REVIEW_PROMPT`): it makes the change, or says what is so. That report counts as it is written, `fixed` too,
as the pull request may have had the change before the round, and a thread it leaves out gets the answer above. With the
gate, the change is judged as in a checks round, and anew after such a turn. Then the round commits ("Answer 3 review
threads") and pushes as any round, records the head it reached as `pushed`, and posts one reply per thread with the
`addPullRequestReviewThreadReply` mutation, each ending with the run's id, the round and the answer word. It never
resolves a thread; that stays the reviewer's. No verdict step runs in a fix round of any kind. Each reply is scanned for
secrets before it is posted, by gitleaks with the rules of the run's base, which no commit of the run can allowlist
from, and with a `gitleaks:allow` in it hiding nothing. A reply with a finding is not posted: the run stops in phase
`watch`, the round under way and the replies before it posted, naming the thread and the gitleaks report, redacted, for
the human to take the secret out of that thread's answer in the round's report and resume.

Each reply is recorded as soon as `gh` posts it, so a resume posts only those missing, never one twice; a reply `gh`
fails to post is logged and leaves the round under way, and the next look, finding the pull request at the head the
round started from or the one it pushed, posts the rest. After 10 looks that failed to post one, as for a thread
deleted or locked since, the round ends with those replies unposted, so a post GitHub always refuses does not hold the
watch; their threads still wait, for a later round. A round that changed nothing, as every thread was declined or
asked about, ends `answered`, not as a failure, and does not count as having answered its head's checks or conflict.

A round that posted a `question` reply in one or more threads notifies you once it ends, however it ends, `Builder
asks in 2 review threads of <pull request URL>` ([When the orchestrator needs you](#when-the-orchestrator-needs-you)), and the
round records those threads (`questions` in `state.json`). A question stands while it is the newest of the run's
replies in an unresolved thread and no writer has commented after it; a comment by anyone else does not answer it.
While one stands, `list`, `show` and the app say "waiting on your answer in 2 review threads" in place of the open
pull request's stage (`open_questions` in `state.json` counts them, as the last look that read the threads found),
and the watch goes on following the checks and the merge. Your answer, a newer comment by a writer, makes the thread
one to answer again, in a round of its own; resolving the thread ends the wait too. No notice is sent again while a
question stands.

A pull request merged, closed or pushed to by someone else mid-round drops the round; replies already posted stay, and
their threads count again only after a writer's newer comment. `resume --no-answer-reviews` gives up a review round not
yet pushed. Review rounds share `--max-watch-fixes`; with none left, the run fails naming each thread to answer by file
and line, and how to go on: resolve them, or resume with a higher `--max-watch-fixes` or with `--no-answer-reviews`.
serve's run request and the app's run form do not offer the switch: app runs take it from the workflow's
`answer_reviews`, as they take `watch_pr`.

A run that took a review round saves a cause (`{"review": [...]}`) and an end (`"answered"`) an engine before
`--answer-reviews` does not know, so such an engine cannot read its `state.json`: a release taking review rounds back
leaves those runs to be finished by a release that has them, or closed.

## Draining specs

`drain` is a command of its own, not a workflow. A workflow is the steps of one run, with its verdict loops, and a
run ends in one pull request; looping over specs is a level above that. Each spec drain starts is an ordinary
`run --spec` run, so it can be listed, shown, resumed and closed like any other: drain picks its run id, writes it
on the spec's `Run:` line, and starts its own program as a child, `run --spec <file>` with drain's run flags and
that id, as serve starts the desktop app's runs. The child shares drain's terminal and process group, so its output,
its prompts and the terminal's Ctrl-C reach it as they would a `run` typed there. When the child exits, drain reads
the run's saved state and records its end through the same code that takes up an earlier drain's run, so one path
records every run's end: a finished run's header as before; a run another orchestrator took over keeps its spec
`ready-for-agent`; one that ended unfinished, or a child that exited before it saved any state (its exit status
said), makes the spec `ready-for-human`; and a child that exits interrupted ends the drain interrupted. A run in a
process of its own is what lets a drain later keep several going; the child also copies the spec with the `Run:`
line drain wrote, and, being `run --spec`, sweeps earlier runs' branches before it starts.

With `--jobs N` drain keeps up to N such children at once. It starts the first startable item while a slot is free, and
when a child exits it records that run's end, reads the queue again and fills the slot, until nothing is startable and
nothing runs. An item with a child running is not startable itself, and what waits for it waits until its run has ended
and recorded it finished, so the blocking rule is the one a single run follows. Above one job each child gets
`/dev/null` for standard input, as serve's do, and its output goes through pipes that drain copies to its own, each line
prefixed `[<slug>]` and a space and written whole, so lines from different runs do not mix; the children stay in drain's
process group, so the terminal's Ctrl-C reaches each. Above one job `--worktree` is required, since two runs in one
checkout would write over each other. Failure stops scheduling, not the runs: once a run's end stops the drain (as it
would with one job), or the interrupt is raised, nothing new starts, and drain waits for every child and records it
before it ends, with the first stopping run's exit status, or interrupted. A drain that ends interrupted with several
runs names none to resume: each keeps its `Run:` line, which the next drain takes up.

A spec is tied to its run by the `Run:` line in its header, written before the run starts, and not by a field in
`RunState`. The spec is where the human looks, and the saved state format stays as it is. The line is what lets a
drain that was interrupted be picked up: the next drain finds the run, takes its ending if it is done, and
otherwise stops before running anything, since a second run of the same spec would race the first.

Drain stops rather than polls. A spec whose blocker's pull request is open waits for a later drain: merging is
the human's, and every run starts from `origin`'s base branch, so a dependent spec cannot run until its blocker has
merged.

**Tickets.** A spec that is `ready-for-agent` when drain starts and has tickets under `issues/` is drained ticket
by ticket: drain reads it and its tickets into one queue, the tickets after their spec in number order, and runs
each ready ticket as `run --spec <ticket>` would, so that each ends in a pull request of its own. The spec is never
run; it records only whether its tickets are all settled. A ticket blocked by another waits for that ticket's pull
request to merge, as specs do, rather than building on its open branch: a run stacked on an unmerged branch would
open a pull request that holds its blocker's change too. Statuses are read by their first word, since the tracker
notes why after it, and a merged ticket is written `resolved (PR #<n> merged)` in the tracker's words rather than
`done`, without the release: drain cannot know which release a merge made in an arbitrary project.

Drain reads every directory's tickets, whatever its spec's status, and even without a `spec.md`: a ticket's
`<slug>/NN` blocker is that ticket's own status, and a ticket's open pull request, once its `PR:` line records it,
is followed while its spec is held, so its merge is not lost. A ticket's `Run:` line is read only while its spec is
`ready-for-agent` and not held, so that a stale run under a held spec stops nothing; a run that opened its pull
request before the spec was held is caught up once the spec is ready again. It starts a ticket only while its spec
is `ready-for-agent`. A ticket's `Blocked
by:` is the tracker's free text, so an entry drain cannot read, a cycle of tickets, none of them `resolved`, each of
which waits for the next, or a blocker that is `wontfix` and so never finishes, holds only that ticket, or those of
the cycle, for the human: the rest of the drain goes on, and drain ends with exit status `1` naming each held ticket
and why, rather than waiting on it forever. A spec blocked by a `wontfix` spec is held the same way, and so is a spec
with a ticket drain cannot read, with all its tickets, and the spec is not made `done` while it is held. A ticket
whose `Status:` is missing or none of the tracker's counts as one drain cannot read: passed over like a `needs-info`
one, it would keep its spec from ever turning `done` with nothing saying why. So does a spec's own, as a mistyped
`ready-for-agent` would otherwise never run with nothing saying why. A spec's bad `Blocked by:` still stops
drain before it runs anything, and so does a cycle with a spec in it, whether of specs alone or through their tickets.

**What one drain does, in order.** It first asks `gh` about each `in-review` spec's pull request: merged makes it
`done`, closed `ready-for-human`. It refreshes the run on each `in-review` and `ready-for-human` spec's `Run:`
line as `refresh` does, and a `ready-for-human` spec whose run approved or finished, with its pull request open,
goes to `in-review` once its conflict is cleared, by this drain or by a `refresh` before it; drain takes up a
`refresh`'s clearing once, forgetting it only once the spec's header is written, so a spec you set back to
`ready-for-human` afterwards stays so; while `gh` cannot say what became of the pull request, drain says so and leaves
the spec for a later drain. A `ready-for-agent` spec with a `Run:` line is one an interrupted drain left; its run,
if finished, sets the spec's status, and one that makes it `in-review` has its
pull request asked about at once, so a pull request merged meanwhile makes it `done` in this drain; if not
finished, drain stops and says what to do: wait for it, `resume` it, or delete the `Run:` line to start the spec
over. Tickets are followed the same way, but a ticket's `Run:` line is read only while its spec is
`ready-for-agent` and not held, since no ticket of a held spec runs. A spec whose tickets are each `resolved` or
`wontfix` then turns `done`, whatever its status, so its dependants can run in this drain. Then drain sweeps the branches of earlier runs once, and runs each
spec whose blockers are all `done`, and each ticket whose blockers are all `resolved`.

**Specs edited while drain runs.** Drain reads each spec again before choosing the next and before each header edit,
so your edits are kept, except the `Status:`, `Run:` and `PR:` lines of the spec it is running, which are drain's. A
spec you set to another status meanwhile is not started, and a ticket whose unknown status you correct frees its spec,
as one you give an unknown status holds it. `Run:` lines of earlier drains are read once, at the start, so a spec or
ticket with one that your edit makes ready is not started, which would lose that run, but left for the next drain.
`Blocked by:` is read once, at the start. A spec you delete or empty meanwhile is *gone*: drain neither runs it nor
counts it `done`, logs each header line it can no longer record, such as the running spec's `Status:` and `PR:`, and
goes on; one you restore before drain next chooses is run as before. A run another orchestrator takes over with
`resume --force` leaves its spec `ready-for-agent` for the next drain to pick up.

**Where it stops.** Once nothing more can start, drain prints the specs left with their blockers and pull
requests, each `ready-for-agent` spec that is gone, and each ready ticket of one, as `<slug>: gone (<why>)`, and each
one whose run is left for the next drain to read, and exits `5`. The first run that does not end in an approved pull
request without conflicts stops it at once. Either way it prints what it changed in each spec first.

Drain does not check that its directory is ignored by git. If it is inside the project's checkout and not
ignored, the header edits dirty the tree, and an in-place run refuses to start on it: ignore the directory, or use
`--worktree`.

**Issues.** `drain --issues LABEL` runs the open issues with a label instead of specs, never both in one drain: issue
blockers name only issues and spec blockers only specs, so neither ever waits on the other. The loop is the specs' loop
(`drain_ready`), and so is the reading of how each run ended; what to run and what to record is a *backlog*'s, the
specs' or the issues', behind one trait (`Backlog`, `engine/src/cli/drain.rs`). The issues' backlog writes nothing,
on GitHub or anywhere else: GitHub (open, labelled, blockers, the pull requests that close an issue) and the
project's runs, each of which records the issue it was started from in `state.json`, are its record. So it needs no
refresh step and no `Run:` line: before choosing each next issue it lists both again, with one
`gh issue list --label LABEL --state open --search sort:created-asc --json
number,url,createdAt,blockedBy,closedByPullRequestsReferences` and the project's runs. A listing that fails mid-drain
is logged and the last one kept.

Each issue runs as `run --issue N --issue-as-spec` (a hidden flag): the run reads the issue as `run --issue` does
([A run from a GitHub issue](#a-run-from-a-github-issue)) and seeds that text as the contract step's file, as `--spec`
seeds a spec, so there is no interview. Oldest first, an issue starts once it is open and labelled, this drain has not
started it, no run of it is open (any run of it whose state, as far as it reads, does not record that `close` closed
it, so an unreadable done run is not started over), no open pull request closes it, each issue blocking it is closed,
and a run would take it: drain reads it as the run would, once per listing, and skips one the run would refuse, such
as one with no writer's text, since such a run saves no state and would fail every later drain at the same issue.
GitHub's `closedByPullRequestsReferences` lists merged pull requests too, without their state, so drain asks `gh` about
each, once per listing; one `gh` cannot answer for counts as open. A
labelled issue with a failed run stops a drain before it starts anything, naming the run and how to resume, close or
forget it, as a spec's `Run:` line naming an unfinished run does: a second run of the issue would race or repeat the
first. Once nothing more can start, drain prints each issue it skipped with why, and each left waiting with its open
blockers, and exits `5`, or `0` when none waits.

## When the orchestrator needs you

A role's turn ends when it writes its handoff file, not when herdr reports it `idle` or `done`: an agent can
end a turn while a background task it started still runs, and resume when the task finishes, as Claude Code
does. So the
orchestrator polls for the file, and sends a herdr notification when a role:

- is **blocked** on a permission prompt, a question, or a startup dialog such as folder trust;
- has sat **idle for 3 minutes** without writing its file (not in a human-paced step, such as the Spec
  Collector's interview, which waits on you by design);
- writes a report whose first non-blank line starts with **`BLOCKED:`**, because it cannot go on without a
  decision from you;
- reports that it **waits** on something outside the run, once at the start of each wait: "Builder is waiting on
  <what>";
- stops at its harness's **usage limit**, once at the start of each wait for it: "Builder is waiting on claude's
  usage limit, resets 17:50" ([Usage limits](#usage-limits));
- answers one or more **review threads with a question** in a review round of the watch (`--answer-reviews`), once
  the round ends: `Builder asks in 2 review threads of <pull request URL>`
  ([Watching the pull request](#watching-the-pull-request)).

Notifications appear in the herdr where the orchestrator runs (for a run over ACP, as the desktop's own
notification). Answer in the named pane, and the run continues.

To be reached elsewhere, set `OCTOFLOW_NOTIFY_COMMAND` to a line of sh: each notification also runs it on the
orchestrator's machine as `sh -c "$OCTOFLOW_NOTIFY_COMMAND" octoflow-notify <title> <body>`, the title `$1` and the
body `$2`, as arguments, never spliced into the line; for example
`OCTOFLOW_NOTIFY_COMMAND='curl -s -d "$1: $2" https://ntfy.sh/<topic>'`. Its standard input is empty and its output
discarded. The run does not wait for it, and a failure is logged once per run, later notifications still running
it; unset or empty, nothing runs. A blocked report waits with no timeout, so this is how an unattended `drain` or
`--machine` run reaches you: drain's runs inherit the variable with the rest of its environment. Usage's
[Notify command](usage.md#notify-command) says the same for users.

A `BLOCKED:` report is the agent asking, rather than herdr noticing. Every step but a human-paced one, such as
the interview, and the verdict step can report it; in the default workflow that is the Builder, both for
`build-N.md` and for its answers to the quality gate, `build-N-qQ.md`. Each prompt those steps get ends with a
sentence saying how, added at run time, so workflow definitions and `workflows default` do not contain it. The
match is case-sensitive, as for `VERDICT:`, and the question is the rest of the line, `(no question given)` when
there is none. A verdict file that starts with `BLOCKED:` gets the verdict retry, like any other without a
verdict. When a report is blocked, the orchestrator:

1. moves it aside to `<stem>.blocked-K<ext>`, such as `build-1.blocked-1.md`, K counting from 1 per file;
2. records the block in `state.json` as `blocked`: the file, the question and K;
3. notifies you, "Builder is blocked: <question>", with the pane, and focuses that pane;
4. tells the agent that you have been notified and will answer in its pane, and that it should then finish the
   work and write its file again;
5. waits for that file with no timeout and no idle notice, as for the interview.

The new file goes on as the first would have, to the Reviewer in the same round; one that starts with
`BLOCKED:` again is moved to K+1 and waited for again, with no limit. While a running run waits, `list` and
`show` print `blocked: <question> (pane …)` in place of `running`, and the GUI colors it as it does `stale`.

An agent that has to wait for something outside the run, such as another pull request merging that its own builds
on, has no question for you and should not end its turn. The same steps' prompts say how it reports
that instead: it writes what it waits on to its file's waiting file, `<stem>.waiting` (`build-1.waiting`), and
deletes the file when it goes back to work. While the file is there, the turn's `--timeout` stands still, so it counts
only the time the agent works, and no idle notice is sent; you are told "Builder is waiting on <what>" once as each
wait starts. A resume that finds the file still there waits as well. The orchestrator deletes a waiting file left
behind once the turn's file is written. An agent that exits while it waits still fails the run. While the wait stands,
`list`, `show` and the desktop app say what it is on; a turn's time counts its waits, which `summary.md`'s turn table
also gives apart.

### Usage limits

An agent that stops because its subscription's usage limit is reached does not end its turn: the run waits, and then
prompts the same session to continue (`CONTINUE_PROMPT`). That holds for claude in every run, and for codex in a run
over ACP, which the desktop app starts. Every agent turn waits so, the interview, a blocked turn and a fix round of the
watch included. A codex agent in herdr, which the CLI's runs use, and an agy, opencode or pi agent in any run, do not:
there, a limit ends or stalls the turn as any other stop does.

- **How a limit is told over ACP.** By fields of the error the agent answers its prompt with, never by its message:
  claude's adapter names a `rate_limit`, codex's `usageLimitExceeded`. claude's is any refusal for too many requests,
  so its session log decides: a line there that names another limit than the subscription's ends the turn, as any
  other error does. codex's session log is read for the reset alone. claude's log is looked for where
  [Token usage](#token-usage) says, codex's at `~/.codex/sessions/<year>/<month>/<day>/rollout-<time>-<session>.jsonl`,
  or the same under `CODEX_HOME`, looked in first where the orchestrator has it set. When the log is not there, cannot
  be read or has no line of the limit within 5 seconds, the refusal is taken for the usage limit, with no reset known.
- **How a limit is told in herdr.** herdr shows a limited agent as idle, like any other that stopped. So while a claude
  agent is idle without its handoff file, the run looks at the end of its session log, on the machine the agents run on:
  a log that ends with the subscription's limit, with no prompt or answer of the session's own agent after it
  (`Harness::standing_limit`), starts the wait. A log that is not there or cannot be read starts none, and the turn goes
  on as for any idle agent. A working agent's log is not read.
- **How long it waits.** Until the reset that the agent's session log names. The log may name none, or one already
  past: the run then tries again after 5, 10 and 20 minutes, and every 30 minutes from then on.
- **codex's reset** is not in its log's line of the refusal, a `task_complete` with the error `usage_limit_exceeded`,
  but in the `token_count` before it, which says how much of each window of the subscription is used: the reset is that
  of the window used up, or the later one's of two. None is known when the refusal logged no such count, or when the
  limit is a workspace's credits or cap (a `rate_limit_reached_type` of `workspace_...`), which a window's reset does
  not end. An answer logs a count too, which may be of another limit than the one refused for; that one is told by its
  `info`, the tokens used, which an answer changes and a refusal repeats from the count before. This was seen with
  codex-cli 0.165.0, which the pinned adapter runs, and 0.179.0 against a stand-in for OpenAI's server, not at a real
  limit.
- **The cap** is 6 hours a wait. A limit that resets later fails the run at once, and one still standing after 6 hours
  of tries fails it then. The error names the harness and the reset, if known. A resume continues the run in the same
  session, and one with `--role-agent ROLE=HARNESS` in another agent. In herdr the limited agent still runs in its pane
  after the failure, and an agent still running keeps its harness: quit it there before such a resume.
- **One wait or two.** An agent limited again before it got to work, that is, before a tool call, a thought or an
  answered prompt, goes on with the same wait, of which you are told once. One that worked in between starts a new wait.
  The wait, its tries included, lasts until the agent gets to work. An agent that neither works nor stops for 2 minutes
  after a try (`LIMIT_TRY_SECONDS`) is no longer waited for, so that one that hangs still times out. In herdr, the wait
  goes on for those 2 minutes while the agent works on a try, as its log would have to be read to tell that it does. An
  agent you get going yourself in its herdr pane ends the wait, and is not prompted at the reset; if all you did there
  reached no model, such as closing a dialog, the wait goes on as it stood. The log says when the
  wait ends.
- **Meanwhile** the turn's `--timeout` stands still, no idle notice is sent, and the agent takes no message, which the
  limit would refuse. `list`, `show` and the app say "waiting on claude's usage limit, resets 17:50", or "codex's usage
  limit, trying again at 17:50", in the local time of the machine the orchestrator runs on.

A run stopped in the wait has nothing more to save: its resume prompts the session, in herdr also where its agent still
runs at the limit, and waits again if the limit still holds.

## Running the agents on another machine

A feature of the CLI: the desktop app runs projects on this computer only.

Steps 1–3 run on the machine you start the orchestrator from.

1. **Save the machine** in herdr: `herdr machine add --label <machine> <ssh-target>`.
2. **Check it** with `herdr machine list`. `--machine` matches the label or the id, and the machine must be
   enabled.
3. **Check that SSH works non-interactively.** File and `git` access runs over `ssh -o BatchMode=yes`, so
   `ssh -o BatchMode=yes <ssh-target> true` must succeed without a password, passphrase or host-key prompt.
4. **Prepare the remote machine** as in [Requirements in detail](usage.md#requirements-in-detail): herdr with the integration of each harness
   the run uses (`herdr integration install <integration>`; `antigravity-cli` for agy), that harness's CLI on
   `PATH` (`claude` by default), the project's git checkout with an `origin` it can push to, and `gh` logged in unless you use `--no-pr`.

With `--machine`, every herdr command is forwarded with `herdr --machine`. The orchestrator can also run on the
remote machine itself: copy the binary there and run it from a herdr pane, without `--machine`.

## Prompt files

A prompt file replaces one built-in text by name, so the texts can change without copying a workflow. The files
named after the default workflow's steps (`SPEC_PROMPT`, `BUILD_PROMPT`, `REVIEW_PROMPT`, `FIX_PROMPT`,
`RECHECK_PROMPT`, `REBUILD_NOTE`, `REREVIEW_NOTE`) also reach a workflow file's step that `use`s one of them; a
step's own `prompt`, `again` or `fresh_note` in a workflow file stays as written. The other files reach every
workflow.

The files are checked when `run` or `drain` starts, before any agent does. Each of these is an error that names
the file and the placeholder: a `.md` file named after no text, one that is not UTF-8 or cannot be read, and one
with a placeholder the built-in text lacks, or without one it has. Files not ending in `.md` are ignored. A run
saves the texts it started with, so editing or deleting a file does not change a run already started, and
`resume` never reads them.

## The GUI

The desktop app in `ui/` ([architecture](architecture.md#the-desktop-app-ui)) is the orchestrator's window. Its
runs drive their agents over ACP, as children of their own orchestrator, so it needs no herdr; herdr is the CLI's.
Runs it started in herdr before 0.94.0 stay herdr runs, which it lists and shows and the CLI resumes.

The app updates itself through Tauri's updater, from the `latest.json` of GitHub's latest release, whose downloads must
carry a signature by the key whose public half is in `ui/src-tauri/tauri.conf.json`, and that signature's trusted
comment must name the version `latest.json` announces (`requireSignedVersion`): `latest.json` itself is unsigned, so
without it a rewritten one could pair a higher version with an older release's genuinely signed download and roll every
app back. The page checks through the shell's `check_update` when it starts and then at most once a day, keeping the
time of the last check and what it found in its local storage, so a restart neither checks again within the day nor
loses the offer; a dev build, whose version is the tree's `0.0.0`, never checks, and a failed check shows nothing, so
the app stays quiet offline. A release counts as newer by the engine's version, the one a release build stamps
(`ci/stamp-version.sh`), not the app's own package version, which only a bundle's build
sets to the release's (`packaging/build-desktop.sh`). A newer one shows a banner
with **Update and restart** and Dismiss, which hides it until a still newer release. The click goes the way closing the
window goes: `CloseGuard`'s leave asks about unsaved work and the runs running, with the same choices and the saved one,
and only once the window could close does the shell's `install_update` download, verify, install and restart, the window
held meanwhile as during a close (inert, its close refused), so nothing typed then is lost and no close lands inside the
install, with two limits: a window whose close the page cannot listen to (`CloseGuard`'s notice) still closes, and a
download that stalls for 30 s fails, letting the window go again, rather than holding it for good; Stay open or Escape
cancels. Keep running lets the install go ahead, since the runs are detached from the app's process (`spawn_detached`)
and outlive its restart as they outlive the window's close. A failed download or install leaves the app as it was, and
the banner says why. Only an AppImage started by its own runtime and a macOS app install: the updater replaces the file
`$APPIMAGE` names, or the `.app` bundle, and nothing else. Any other install (a `.deb`, which is apt's, a build from
source, an AppImage extracted by hand, or a program that inherited another AppImage's `$APPIMAGE`, which the updater
would overwrite) gets the same banner with **Download**, which opens the release's GitHub page through `open_outside`
and asks nothing, since nothing closes. The shell tells the kind once at start (`InstallKind`); the page asks it through
`updates_itself` each run rather than saving it with the offer, since an AppImage and a `.deb` of the app share the
page's storage, and `install_update` refuses any other kind before it fetches anything, whatever the page asks. The page
calls the shell's commands rather than the plugin's, none of which the capability grants.

## Builds and releases

Jenkins does the building and releasing: the tests, the Linux binary (on every pull request and every `main` build
with a version to release, so a change that breaks it fails before it is merged) and, on a merge into `main` that raises
the version, the release with the Linux binary and desktop app. Jenkins has no Mac, so one GitHub Action
builds the macOS binary when that release is published and uploads it there. It can only add files to a release
that exists. It also builds, without uploading, every pull request that touches what goes into the binary, so a
change that breaks the macOS build fails before it is merged too. Both build with `packaging/build-binary.sh`, so
the binaries cannot be built or smoke-tested differently. The macOS binary is built only for Apple Silicon and is
unsigned, apart from the ad-hoc signature Apple's linker gives every arm64 binary, and nobody tests it by hand: the
Action's smoke tests are its check. The same Action publishes the desktop app's update, in two jobs of its own, the only
ones holding the updater's signing key, as secrets of the GitHub environment `release`, which deploys only from `main`
and `v*` tags. `updater-linux` waits for no macOS machine, since GitHub may have none free: it signs the AppImage
Jenkins released, uploads its `.sig` file, and then a `latest.json` (`ci/updater-manifest.sh`) that names Linux alone,
or beside it the macOS app an earlier run put there. A macOS app that reads one for Linux alone finds no download for
its platform, which is a failed check and shows nothing. Once the macOS files are on the release, `updater` signs the
macOS app's tarball, which the build packed, uploads it with its `.sig` file, and last a `latest.json` that names both;
it does the Linux part too when `updater-linux` failed. `latest.json` never names a file or a signature that is not
beside it or was replaced since: a re-run takes the `latest.json` down while it replaces the AppImage's signature, and
puts one that names macOS back to Linux alone before it replaces the tarball, which a rebuild changes. So a release
whose macOS part failed still updates the Linux app, and a re-run without a macOS build keeps the macOS app that the
`latest.json` it finds names. A release has no `latest.json`, and no app is offered it, only when both parts failed, or
a run stopped between taking the file down and uploading its replacement. That loses the macOS app's entry with the
file, so a next run without a macOS build publishes Linux alone, even where the release's macOS files are still good. A
failed run is finished by running the workflow by hand (`workflow_dispatch`) with the release's tag, which signs anew
and replaces what the failed run uploaded; for the macOS app, that takes a run whose macOS build succeeds. A second
Action merges a pull request into `main` once Jenkins passes it, unless a human is to merge it; the orchestrator's own
pull requests merge the same way, except a draft, which a run opens when it did not succeed or conflicts
(`.github/workflows/automerge.yml` says which wait).

## Design decisions

### Resume

- **`run()` is re-entrant.** A new run is a resume from phase `spec` with no workspace, and every step first
  checks whether it was already done. With one code path, the workflow tests cover every step a resume takes,
  and the two cannot drift apart.
- **The handoff file is checked before prompting, and a `prompted` marker is saved after the prompt.** The file
  check catches work handed over while no orchestrator watched. The marker keeps a live Builder in mid-turn from
  getting its prompt twice; dying between the prompt and the save costs one duplicate prompt, which the role
  answers by writing the same file again.
- **An exited agent is relaunched into its saved session, falling back to a fresh one.** For the Spec
  Collector the conversation is the interview; for the others it saves re-reading the spec and earlier rounds.
  The fallback keeps resume working when the session is gone. Each agent's record saves its harness, and a
  session is resumed only in the harness that made it: no harness can open another's, so a role whose harness
  changed takes the lost-session path.
- **A missing pane or workspace is recreated.** The handoff files are the whole contract between roles, so a
  new pane or workspace loses nothing a role needs. Failing would leave you at the dead end resume removes.
- **`base` is read from `state.json`.** It is computed once, before the first build, from `start_commit`, the HEAD of
  that time, or for a gated `--no-pr` run from `head_before_turns`, the HEAD it was first started at; again when a
  resume turns the quality gate on; and a watch's fix rounds move it to the newest commit of `origin`'s base branch that
  the pull request's branch then holds. Recomputing it from today's HEAD, if you had committed the Builder's work, would
  show the Reviewer an empty diff. It, `start_commit`, `head_before_turns`, `merged_base`, `published_commit` and
  `setup_owed` must be full commit ids: a `state.json` with other text in one does not read, as the engine gives them to
  git as revisions, where text such as `--output=<path>` would be an option. The `head` of a fix round, the commit it
  pushed (`pushed`, `ended`) and the commits off the run's branch it saves (`left_out`, `made_before`,
  `known_off_branch`, `went_without`) are held to one too, `base_branch` and `branch` to a name git takes for a branch,
  and `cwd` and `worktree` to an absolute path. The branch names GitHub gives for a conflicting pull request must be
  such names too, before either is fetched.
- **A resumed turn gets a fresh timeout.** The downtime is not the role's fault, and a saved deadline would
  often expire at once.
- **A block is saved before its report is moved, and the move is finished on resume.** Saving after the move,
  as the verdict retry does, would leave a resume that died in between with neither the report nor the block,
  and it would send the step's own prompt in place of the wait. Saved first, the block names the K the report
  goes to, so finishing the move cannot count it twice.
- **An invalid handoff file stops the resume and is named.** Resume does not judge a role's output. Stopping
  also clears `prompted`, so once you delete the file the role is prompted again instead of waited on.
- **`done` finishes only the ending.** Resume is idempotent, so a script can call it without checking the phase
  first: a `done` run whose ending is whole is left as it is, and one whose orchestrator stopped before releasing
  it, or before writing a file, has that much finished, with its settings as it ran and no flag applied. While its
  orchestrator may still be ending it (owner set, heartbeat fresh), it looks alive and needs `--force`. A run
  in the `publish` phase opens no workspace and skips the commit and the pull request that `state.json` shows
  are already made.
- **Run settings are saved and `resume` flags override them.** Whoever resumes rarely remembers the original
  flags, and an override is how they grant one more round. The saved settings include the per-role models and
  harnesses, and a `--max-rounds` below the saved round is refused.
- **The saved `--machine` is not compared with the one given.** The same herdr can be reached with `--machine`
  from elsewhere or without it from a pane on that machine; finding the saved workspace is what proves the right
  herdr is addressed.

### Harnesses

- **A role's harness is herdr's `--kind`.** herdr already recognizes each harness's agent and its states, so
  the orchestrator only chooses the kind and builds its arguments. The five supported are the ones whose
  resume and approval flags are known; herdr supports more.
- **`--permission-mode` keeps Claude Code's names and is translated per harness.** The flag existed before the
  other harnesses, and one mode for every role keeps it simple. A mode a harness has no equivalent for is
  dropped rather than guessed, and logged once per role, so the agent starts with its own default instead of
  failing on an unknown flag:

  | `--permission-mode` | claude | agy | codex | pi, opencode |
  |---|---|---|---|---|
  | `default` | `--permission-mode default` | (nothing) | (nothing) | dropped |
  | `acceptEdits` | `--permission-mode acceptEdits` | `--mode accept-edits` | `--sandbox workspace-write --ask-for-approval on-request` | dropped |
  | `bypassPermissions` | `--permission-mode bypassPermissions` | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | dropped |
  | `plan` | `--permission-mode plan` | `--mode plan` | `--sandbox read-only` | dropped |
  | `auto`, `dontAsk`, any other | passed through | dropped | dropped | dropped |

- **opencode gets no ask-before-commands rule for `default` or `acceptEdits`.** The rule would be
  `"permission": {"bash": "ask"}` in the `OPENCODE_CONFIG_CONTENT` its launch already sends. opencode 2.0.24 merges
  that inline config after every config file, and its permission check takes the last rule that matches. A
  catch-all `ask` sent last would therefore turn the user's own `deny` rules, such as `"git push *": "deny"` in
  `~/.config/opencode/opencode.json` or the project's `opencode.json`, into `ask`.
  Sending the rule only to users who have no shell rule of their own would need the engine to repeat opencode's
  config discovery: org config from a server, the global directory, `~/.claude` and `~/.agents`, `OPENCODE_CONFIG`,
  and each project directory up to the git root, in JSONC. Asking opencode itself (`opencode debug config`) goes
  through its background service, which the call starts, or which answers from the config it read when it started.
  Decided against (the user's ruling, 2026-11-20, opencode-ask-bash ticket 01): opencode keeps no equivalent of
  either mode, so under them it asks before what its own config says, and runs bash unasked where that config is
  silent. The desktop app's runs, whose agents speak ACP, refuse opencode under either mode instead (the user's
  ruling, 2026-11-21, herdr-gui-decoupling ticket 12): its ACP modes are `plan`, for `plan`, and `build`, for
  `bypassPermissions`, and neither asks before it acts.
- **`state.json` says its format, and a run an earlier release saved is refused, not migrated.** `"format": 2`
  leads the file since 0.54.0, and `"format": 3` with `"backend": "acp"` a run whose agents speak ACP (0.92.16), so
  that a release before it refuses such a run rather than resuming it in herdr; a format that is not its backend's
  is refused too. A `state.json` without a format is
  refused by `resume` with what to do (finish or close the run with the release that started it, or remove its run
  directory), and `list` shows it as unreadable, the same hint as its error. `prune` and `close` read only the
  fields they need, so they work on such a run too. Migrating each earlier shape would keep code for states no run
  writes any more (decided 2026-10-30).
- **`state.json` saves the permission mode and the harnesses, not Claude Code's arguments.** The arguments
  depend on the harness, which `resume` can change, so they are built at each launch.
- **Model names are passed as they are.** Every harness takes `--model`; translating names between providers
  would be a guess, so a role's model must be one its harness knows.

### Stale-run detection

- **The heartbeat is written every 60 s, and a run goes stale after 600 s.** Without a heartbeat a long turn
  or interview looks dead. One write a minute is noise next to the polling, and the stale age outlasts a beat plus
  the longest single call made between two beats, so neither one hung call nor a slow SSH hop raises a false alarm. The wait on a startup dialog is cut into 60 s steps so it keeps beating,
  and a failed beat is logged, not fatal.
- **`state.json` is written atomically**, to a temporary file that is then renamed, so a `list` running at the
  same time never reads a half-written file.
- **The owner is checked before every write, for takeover.** When `resume --force` has taken the run, the old
  orchestrator stops without saving. Checking before every write, not only before a heartbeat, keeps a phase
  save from overwriting the new owner's state.
- **Staleness is measured by the age of `state.json`'s mtime on the machine that holds it.** That uses one
  clock, so there is no skew between machines, and it works for state files that predate the heartbeat. A pid
  can be checked only on the owner's host, and counts only once a beat is late, because host names can collide
  and pids are reused.
- **Ctrl-C is recorded as the error `interrupted`.** `list` already shows errors, and resume already treats a
  run with an error as resumable, so no separate status field is needed.

### Turn timings

- **Both ends of a turn come from the project host.** The start is that host's `date +%s`, read over SSH with
  `--machine` just before the prompt goes out, and the end is the handoff file's mtime there. As for staleness,
  one host means no skew between machines can distort a duration. The two are still not one clock: Linux stamps
  an mtime from a coarser clock that trails `date`'s by a few milliseconds, so a file written that soon after a
  start read at the turn of a second is stamped in the second before. `end_turn` counts such an end as the
  start, so no agent can seem to finish before its turn started.
- **The end is the file's mtime, not when the orchestrator saw it.** A turn finished while no orchestrator ran
  would otherwise last until the resume.
- **A file with no open record still gets one.** Without a start it has no duration, but the table lists every
  handoff file, also those of a run started before turns were recorded.
- **`summary.md` is written on every end but a takeover.** A failure or Ctrl-C is when a summary helps most. A
  run taken over by another orchestrator is that one's to summarize. A failure to write it is only logged: it
  never changes the run's outcome or exit status.
- **`summary.md` is a reserved file name**, like `state.json` and `quality-*`, so a workflow file whose step
  writes it fails to load, naming the step.
