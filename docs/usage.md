# Using octoflow

The reference for the CLI: what a run needs, its commands and flags, how a run goes, and how to change its workflow
and prompts. The [README](../README.md) covers installing; the [desktop app](desktop-app.md) has its own page.

## Requirements in detail

`octoflow doctor` checks these, both here and where the agents run, and prints a fix for each one missing. It also
checks, as optional (a warning, not exit 1), what [the local quality gate](quality-gate.md#the-local-gate) needs
and which gate release judges the project. `doctor --setup-gate` runs `gate init` of the gate release that judges the
project, which writes a starter `gate.toml` into it, and `--pin-gate <version>` first adds a `ci/gate.pin` that holds
the project at that gate release, 0.28.0 or later. Without a pin, a run uses the gate release built into the octoflow
that started its first quality round, so updating octoflow updates the gate for later runs.

- The orchestrator itself is a single [binary](../README.md#install), with nothing else to install. Building it from a
  checkout needs Rust, at the version `rust-toolchain.toml` pins. [Running the gate by hand](quality-gate.md#the-gate)
  needs [uv](https://github.com/astral-sh/uv).
- The CLI of each harness a run uses, on `PATH` where the agents run: `claude` by default. `doctor` reads each
  harness's `--help` (and codex's `resume --help`) and reports a flag of a permission mode octoflow maps for it
  ([Harnesses](#harnesses)), or of resuming a session, that the help does not list, as after an upstream rename of
  the flag.
- Each harness able to start in the project directory without asking first. Claude Code asks once per folder
  whether to trust it: open `claude` there once, or answer in the pane when the run says the role "needs your answer
  before it starts". Codex asks that too, and whether to run the hook herdr's integration adds, once and again when the
  hook changes: open `codex` there first and answer both, since a prompt sent while the hook question is open is lost.
  `doctor` asks Codex whether it trusts that hook, and warns when it does not or cannot say. A `--worktree` run starts
  its agents in `.octoflow-ai/worktrees/<key>`, which a harness may ask about again.
- For the CLI: herdr 0.9+ where the agents run, with the integration for each harness a run uses
  (`herdr integration install <kind>`, e.g. `claude`, but `antigravity-cli` for `agy`). herdr's panes must start a
  POSIX shell (sh, bash, zsh, dash, ksh) or fish; herdr takes it from `[terminal] default_shell` in its
  `config.toml`, else `$SHELL`. The desktop app needs no herdr: its setup dialog checks what its runs need
  ([Desktop app](desktop-app.md)).
- For `--machine`, which only the CLI has: the machine saved in herdr, and non-interactive SSH to it. The
  orchestrator's commands share one SSH connection (OpenSSH's `ControlMaster`) unless the server refuses a second
  session ([Running the agents on another machine](design.md#running-the-agents-on-another-machine)).
- Unless you use `--no-pr`: a git checkout with an `origin` you can push to that is a GitHub repository, and
  [`gh`](https://cli.github.com) logged in. A run checks before its first turn that `gh` finds the repository at
  `origin`, and refuses to start otherwise; `doctor` warns of it. `--worktree` needs a branch checked out and an
  `origin` even with `--no-pr`. `--issue` needs `gh` logged in even with `--no-pr`.
- For any run that pushes: [gitleaks](https://github.com/gitleaks/gitleaks#installing) 8.24+ and git 2.36+. Every
  push, every pull request's title and description, and every reply `--answer-reviews` posts, is first scanned for
  secrets with the base's `.gitleaks.toml` and `.gitleaksignore`, and refused on a finding, or when gitleaks did not
  read all of it. A push is scanned for the commits that are on no branch or tag of `origin`'s, which the run asks
  `origin` for right before the scan; where it needs to know what is below a branch your clone does not have yet, it
  fetches that branch's commits, and changes none of your refs. So a commit that only a since deleted or rewritten
  branch of `origin`'s had is scanned again, and nothing is pushed while `origin` cannot be asked. The commits are
  scanned as they were made: `git replace` and `.git/info/grafts` do not count. A git
  hook of yours that runs `git gc` during a run can delete history that only `.git/info/grafts` keeps. With gitleaks
  8.24, a scan of commits among which `.gitleaks.toml` allowlists one by its id stops the run with "it did not read
  all of it", since 8.24 leaves that commit out of what it says it read; gitleaks 8.25 or newer counts it. A
  description or reply is scanned as a file named `posted-text`, so an allowlist by `paths` for other files does not
  cover it: a fixture's key that the push may hold is a finding where an agent quotes it. A finding in such a text has
  the fingerprint `:<rule>:<line>`, which names no text: listed in `.gitleaksignore`, it lets that rule through on
  that line of every description and reply. A change git treats as binary ("Binary files ... differ") is not scanned,
  so a secret in it, such as a `.p12` keystore, is pushed unreported. git treats a file as binary when either side has
  a NUL in its first 8000 bytes or is larger than 512 MiB; your git configuration and attribute files do not count,
  nor does the repository's `.gitattributes`. A text file that replaces a binary one is not scanned either.

  The scan guards against a secret committed by mistake. It does not stop an agent, or something an agent runs, that
  sets out to get a secret past it. Agents work as you: they can write to the clone the push is made from, its hooks and
  git settings included, and one with an open shell can push by itself. A
  [permission mode that asks](#unattended-runs) before the agent runs a command makes that less likely, but does not
  rule it out. Only a machine or login of the agents' own limits what can be sent: keep off it whatever they must not
  send, and give it credentials for this repository alone.
- For `--quality-gate local`: a project on a Linux x86_64 machine, with git 2.34+, curl, tar, setsid, ps, sha256sum
  (or shasum), gitleaks, and the test commands and linters the project's `gate.toml` runs, all on `PATH`
  ([the local gate](quality-gate.md#the-local-gate)).

## Commands

```bash
# Check what a run needs and print a fix for each missing piece; exits 1 if any is missing
octoflow doctor --machine <machine> --cwd ~/GitHub/myproject

# The same, then add the files --quality-gate local reads where they are missing; commit and push them yourself
octoflow doctor --cwd ~/GitHub/myproject --setup-gate

# The same, and pin the project to one octoflow-gate release regardless of octoflow updates
octoflow doctor --cwd ~/GitHub/myproject --setup-gate --pin-gate 0.28.0

# From a herdr pane, on the project in the current directory
octoflow run "add a token-bucket rate limiter to the API client"

# Agents on a machine saved in herdr; --cwd is a path on that machine
octoflow run "add a token-bucket rate limiter" --machine <machine> --cwd ~/GitHub/myproject

# In the run's own git worktree, so your checkout stays free and several runs can work at once
octoflow run --worktree "add a token-bucket rate limiter"

# Skip the interview and use a spec you already have
octoflow run --spec docs/specs/rate-limiter.md

# Take the task from GitHub issue 123; the pull request closes it when merged into the default branch
octoflow run --issue 123

# Another workflow, by name or by file; `octoflow workflows` lists them
octoflow run --workflow product-team "add a token-bucket rate limiter"
octoflow run --workflow quick "fix the off-by-one in the pager"
octoflow run --workflow-file ~/flows/pairing.toml "fix the off-by-one in the pager"

# With the quality gate after each Builder turn
octoflow run --quality-gate local "add a token-bucket rate limiter"

# Run every ready spec under .scratch/<slug>/spec.md, or its ready tickets, one pull request each
octoflow drain --worktree

# A project's runs and whether each is still running; --json for scripts, plus --pr-state for each PR's state
octoflow list --machine <machine> --cwd ~/GitHub/myproject

# One run in full, by run id or the six-character key at its end
octoflow show e292fb

# Continue a stopped run
octoflow resume e292fb

# Clean up a failed or finished run: close its workspace and delete its local refs (and a failed --worktree run's
# worktree and branch)
octoflow close e292fb

# Preview closing every finished, failed and stale run, uncommitted files included; drop --dry-run to do it
octoflow close --all --dry-run

# Delete every closed run's directory, so list no longer shows it; metrics keeps its line. A run whose branch
# prune has not deleted yet stays until it has. Refused while another forget of the project runs
octoflow forget --all

# After you resolve a pull request's conflict and push: drop its warning, and its draft status if it was approved
octoflow refresh e292fb

# Delete the branches (and leftover clean worktrees) of runs whose pull request is merged or was closed 14+ days
# ago; a branch stays while another open run builds on it
octoflow prune --dry-run

# Every finished run's metrics.json, forgotten runs included, one JSON line each: outcome, roles, turns with times
# and tokens
octoflow metrics | jq -s 'map(.rounds) | add / length'
```

`--machine` and `--cwd` work the same for every command except `workflows` and `serve`. `doctor` checks a project
only when given `--cwd`.

## Flags

| Flag | Description |
|---|---|
| `--machine NAME` | Saved herdr machine to run the agents on. Requires `--cwd`. |
| `--cwd PATH` | Project directory, on the machine if `--machine` is given. Default: current directory. In a git checkout, the project is the whole checkout: its top level, where its runs are kept and its agents start. |
| `--max-rounds N` | Review rounds before giving up (default 3). |
| `--timeout SECONDS` | How long one Builder or Reviewer turn may take (default 1800), not counting time its agent reports waiting on something outside the run or [waits for its usage limit to reset](#usage-limits); 0 or less for no limit. The interview has no limit. |
| `--agent KIND` | The [harness](#harnesses) every role runs in. Overrides a role's `agent` in the workflow file. |
| `--role-agent ROLE=KIND` | The harness of one role, by its key, e.g. `review=codex`. Overrides `--agent`; repeatable. |
| `--permission-mode MODE` | Permission mode for every role, by Claude Code's names; other harnesses get their [equivalent](#harnesses). For a run nobody watches, see [unattended runs](#unattended-runs). |
| `--model MODEL` | Model for every role, passed to its harness unchanged. Default: the workflow file's model for the role, else the harness's own. |
| `--spec-model`, `--build-model`, `--review-model MODEL` | Model for the Spec Collector, Builder or Reviewer. Overrides `--model`. |
| `--role-model ROLE=MODEL` | Model for one role, by its key, e.g. `tests=sonnet`. Overrides `--model`; repeatable. |
| `--workflow NAME` | `run` and `drain`: `default`, `design`, `peer-review`, `quick`, `product-team`, or one of [your own](#your-own-workflows). A resumed run keeps its workflow. |
| `--workflow-file FILE` | `run` and `drain`: like `--workflow`, for the workflow file at `FILE`. |
| `--spec FILE` | `run` only: skip the interview. `FILE` is read on this machine, relative to the current directory, not `--cwd`. It becomes the first step's handoff file, and the run starts at the next step. Without a task, the task is the spec's level-one heading on its first line, else `FILE`'s name. Needs a workflow whose first step writes the spec, such as `default` or `product-team`. Later steps that wait for you, such as `design`'s direction and acceptance, still wait. |
| `--issue N` | `run` only: the task is issue `N` of the repository `gh` finds in the project, the one the pull request opens in. The task's first line is `Issue #N: <title>`, then comes the issue's body, if the issue's author has write access (admin, maintain or write) to the repository; otherwise the first line is `Issue #N` alone, since the author can edit the title at any time. Then come the comments by people with write access, oldest first; bots' text is left out. The issue is refused if it is closed, or if its author has no write access and no one with write access has commented. The Spec Collector interviews you from it. `show` names the issue, and the pull request's body says `Closes #N`, which GitHub honours only for a pull request into the default branch; for any other base the run logs that merging will not close the issue. Not with a task or `--spec`. |
| `--no-pr` | `run`: leave the change uncommitted and the workspace open instead of opening a pull request. Works outside git. `resume`: end the run with its branch pushed and no pull request, as when `gh` cannot open one; later resumes keep to it, and `list --json`'s `push_only` and the app's run map say whether the branch is pushed yet. Refused for a run started with `--no-pr` or whose pull request is open. |
| `--watch-pr` | `run`, `drain` and `resume`: after opening the pull request, check it every minute until it is merged and its merge commit's checks pass, then end the run done. The Builder fixes a failing check or a conflict with the base in its own worktree and pushes on top. The run fails past `--max-watch-fixes`, if the pull request is closed unmerged, or if the merge commit's checks fail. `resume` picks the watch up from the pull request's current state. A workflow with `watch_pr = true` ([Your own workflows](#your-own-workflows)) watches without the flag. Not with `--no-pr`; see [Watching the pull request](design.md#watching-the-pull-request). |
| `--max-watch-fixes N` | For a run that watches its pull request: fix rounds, review rounds among them, before a failing check, a conflict or a review thread to answer fails the run (default 3); `0` fails it at the first. |
| `--answer-reviews` | `run`, `drain` and `resume`: for a run that watches its pull request, also answer its unresolved review threads where someone with write access to the repository commented since the run last replied. In a review round, the Builder fixes, declines or asks in each thread, and sees only the comments of people with write access; the run pushes what changed, then replies in each thread, naming the run and the round, and never resolves one. A reply gitleaks finds a secret in is not posted: the run stops for you to take it out of that thread's answer in the round's report (`watch-fix-<n>.md` in the run's directory) and resume. A writer's later comment in a thread makes it count again. A round that asks in a thread notifies you (`Builder asks in 2 review threads of <pull request URL>`), and `list`, `show` and the app say "waiting on your answer in 2 review threads" until you answer or resolve them. Review rounds come after a conflict and a failing check, and count toward `--max-watch-fixes`. A workflow with `answer_reviews = true` answers without the flag. See [Watching the pull request](design.md#watching-the-pull-request). |
| `--no-answer-reviews` | `run` and `drain`: don't answer review threads even if the workflow's `answer_reviews` says to. `resume`: stop answering them; a review round not yet pushed is given up, one pushed still posts its replies. |
| `--review-bot LOGIN` | `run`, `drain` and `resume`: for a run that answers reviews, also answer threads the bot `LOGIN` opened that the run has not yet replied in, as if a writer had, though a bot has no write access. Bots count only when named. Only the bot's comment that opens the thread counts: its replies, to anyone, itself and the run included, do not, since whoever it answers may have asked for it. Even so, name only bots that comment of their own accord, such as a code reviewer, never one that people without write access can make comment, such as `github-actions` running a fork's `pull_request_target` workflow, or a reviewer bot that takes commands from anyone who mentions it (CodeRabbit's chat commands, unless its settings limit them to members): what such a bot opens a thread with reaches the Builder as a writer's comment would. One gap is known: if someone deletes the comment a named bot replied to, the bot's reply may pass for the thread's opener, depending on what GitHub keeps of the reply, which is unverified ([TODO.md](../TODO.md)). `LOGIN` is the app's slug, as GitHub's GraphQL API gives a bot's login: `copilot-pull-request-reviewer` for Copilot's code review, `coderabbitai` for CodeRabbit. A trailing `[bot]`, as GitHub's pages and REST API show it (`coderabbitai[bot]`), may be given or left off. Only a bot account matches, never a user who took the same login. Repeatable; given, it replaces the workflow's `review_bots`, and for `resume` the list the run saved. |
| `--no-watch-pr` | `run` and `drain`: don't watch the pull request even if the workflow's `watch_pr` says to. `resume`: stop watching; a run in its watch ends done. |
| `--worktree` | `run` and `drain`: work in the run's own git worktree; see [Worktree runs](#worktree-runs). |
| `--quality-gate local` | `run`, `drain` and `resume`: after each Builder turn, run the quality gate on a checkout of the change: the octoflow-gate release the base pins in `ci/gate.pin`, cached in `~/.cache/octoflow/gate/`. It runs the project's tests as you, with no sandbox. `local` is the only value; Jenkins job names, accepted before 0.72.0, are refused. |
| `--no-quality-gate` | `resume` only: turn the run's quality gate off for good. |
| `--max-quality-rounds N` | With the gate: quality rounds per review round before the Reviewer gets the change anyway (default 3). |
| `--force` | `resume` only: take over a run that still looks alive. |
| `--dry-run` | `prune`, `drain`, `close` and `forget`: print what would happen and change nothing. |
| `--all` | `close`: every finished, failed and stale run; a running one, the desktop app's too, is skipped. `forget`: every closed run. |
| `--json`, `--pr-state` | `list` only: print the runs as one JSON document, and with `--pr-state` ask `gh` for each pull request's state. |
| `--setup-gate`, `--pin-gate VERSION` | `doctor` only: write the local gate's starter files into the project, and with `--pin-gate` a `ci/gate.pin`; see [Requirements](#requirements-in-detail). |

A run saves its settings. `resume` takes the same flags as `run` except `--worktree`, `--workflow`, `--workflow-file`
and `--spec`, and a flag given to `resume` overrides the saved value; its `--no-pr` pushes the branch, unlike `run`'s.
Turning the quality gate on or off on `resume` has
[its own rules](quality-gate.md#turning-the-gate-on-or-off-on-resume).

## Harnesses

Each role runs in the agent harness you pick for it:

| Harness | `--agent` | Models | `--permission-mode` it understands |
|---|---|---|---|
| [Antigravity CLI](https://github.com/google-antigravity/antigravity-cli) | `agy` | Google's Gemini | `default`, `acceptEdits`, `bypassPermissions`, `plan` |
| [Claude Code](https://github.com/anthropics/claude-code) | `claude`, the default | Anthropic's Claude | every mode, as it is |
| [Codex CLI](https://github.com/openai/codex) | `codex` | OpenAI's GPT | `default`, `acceptEdits`, `bypassPermissions`, `plan` |
| [opencode](https://github.com/sst/opencode) | `opencode` | any provider it is set up for | none; it starts with its own default |
| [pi](https://github.com/badlogic/pi-mono) | `pi` | any provider it is set up for | none; it starts with its own default |

A role's harness is herdr's `--kind` for its agent. `--role-agent` wins over `--agent`, which wins over the role's
`agent` in the [workflow file](#your-own-workflows); the default is `claude`. `--model` and `--role-model` work the same
way for models, so `--role-agent review=codex` has Claude Code write the change and Codex review it. Model names are
passed through unchanged, so give each role a model its harness knows. opencode's interactive interface takes no
`--model`, so its pane's shell exports the model in `OPENCODE_CONFIG_CONTENT` before starting it with `--standalone`.
That shell exports `GIT_NO_REPLACE_OBJECTS=1` for every agent, so that its git reads commits as the engine's does. So
herdr's panes need a shell that takes `export NAME='value'`, which `doctor` checks
([Requirements](#requirements-in-detail)).

| `--permission-mode` | claude | agy | codex | pi, opencode |
|---|---|---|---|---|
| `default` | `--permission-mode default` | (nothing) | (nothing) | dropped |
| `acceptEdits` | `--permission-mode acceptEdits` | `--mode accept-edits` | `--sandbox workspace-write --ask-for-approval on-request` | dropped |
| `bypassPermissions` | `--permission-mode bypassPermissions` | `--dangerously-skip-permissions` | `--dangerously-bypass-approvals-and-sandbox` | dropped |
| `plan` | `--permission-mode plan` | `--mode plan` | `--sandbox read-only` | dropped |
| `auto`, `dontAsk`, any other | passed through | dropped | dropped | dropped |

A dropped mode is not passed, so the agent starts with its own default, and the log says so once per role. An
agent that exits is relaunched into its saved session: `--resume <id>` for claude, `--conversation <id>` for agy,
`--session <id>` for pi and opencode, and `codex resume <id>`. A role whose harness has changed starts a fresh
session.

### Unattended runs

Without `--permission-mode`, each agent starts in its harness's configured default. Claude Code's `default` and
`acceptEdits` both stop for any shell command that is neither read-only nor allowed in its settings, so a Builder
running the tests waits until someone answers in its pane; the run says the role "needs your answer" and continues
once answered. For a run nobody watches, give claude `--permission-mode auto`, which lets Claude Code's classifier
approve each action, or `bypassPermissions`, which approves everything and belongs on a sandbox or throwaway
machine. The table above shows what the other harnesses get; pi and opencode get nothing, so configure them
directly.

### Usage limits

When a claude agent reaches its subscription's usage limit, the run waits and then has the same session continue; so it
does for a codex agent of a run the desktop app started. The run waits until the limit resets, where the agent's
session log says when, and otherwise tries again after 5, 10 and 20 minutes and then every 30. You are notified once,
and `list`, `show` and the app say what the run waits on, such as "claude's usage limit, resets 17:50". A limit that
lasts more than 6 hours fails the run; resume it once the limit has reset, or with another agent for the role
(`--role-agent`), after quitting the limited one if it still runs in its herdr pane. In a run the CLI started, only
claude agents are waited for; if you get one going again yourself in its herdr pane, the wait ends. Agents of other
harnesses are waited for in no run.
[Design](design.md#usage-limits) has the details.

## Exit status

| Status | Meaning |
|---|---|
| `0` | Approved, or `FINISHED` for a workflow without a verdict step. |
| `3` | Changes still requested after the last round, or `QUALITY_GATE_FAILED` for a workflow without a verdict step. The pull request is a draft. |
| `4` | Approved or finished, but the pull request conflicts with its base branch, so it is a draft. |
| `5` | `drain`: the specs and tickets left wait on blockers that are not `done` or `resolved`, were deleted or emptied while it ran, or became ready while it ran with an earlier run on their `Run:` line, which the next drain reads. `refresh`: a pull request still conflicts, GitHub has not yet computed whether it does, or its description was not edited because it holds a secret or could not be scanned for one. |
| `1` | Error. |
| `130` | Interrupted. |

`drain` exits with the status of the run that stopped it, `0` once no spec or ticket is `ready-for-agent`, `1` when a
spec or ticket needs you (it or its blockers cannot be read, its blockers form a cycle, or one is `wontfix`), or `5`.

## How a run works

1. **Workspace.** The run gets its own herdr workspace, with a pane per role. The project must be on a branch with a
   clean working tree; the pull request targets that branch. The run refuses to start on another run's branch
   while that run is not closed (a failed run leaves its branch checked out for `resume`), or on a closed run's
   branch that `origin` does not have: check out that run's base branch instead. A branch `origin` deleted after it
   was pushed, as when its pull request merged, is replaced by `origin`'s default branch, which the run logs: an
   in-place run checks that branch out, keeping the old one, and a `--worktree` run starts from it. A branch never
   pushed is refused: push it, or check out the branch the pull request should target. The branch is fetched from
   `origin` and fast-forwarded; if that fails, for example because it has diverged, the run stops before the
   interview. A fetch that cannot reach `origin`, or that `origin` refuses, is retried three times, 5, 20 and 60 s
   apart. A `--worktree` run checks out `origin`'s branch in its own worktree instead. A run that will open a pull
   request first deletes the branches of earlier runs whose pull request is done, as `prune` does, except the
   branch checked out. The run keeps to the URLs `origin` has when it starts: see
   [When `origin`'s URLs change](#when-origins-urls-change).
2. **Spec Collector.** A notification tells you it is waiting. Answer its questions in its pane; once you approve
   the spec, it writes `spec.md`. With `--spec`, there is no interview.
3. **Builder.** The run fast-forwards the base branch again and creates `orchestrator/<spec title>-<id>` from it.
   The Builder implements the spec, verifies it, and writes `build-N.md` without committing. If it needs a
   decision from you, it writes `BLOCKED: <question>` instead, and the run notifies you and waits for your answer
   in its pane ([When the orchestrator needs you](design.md#when-the-orchestrator-needs-you)).
4. **Quality gate**, with `--quality-gate local`. The gate checks a snapshot of the working tree on the project's
   machine, with nothing pushed; it does not check a snapshot in which gitleaks finds a secret. If the gate fails, the
   Builder fixes its findings, up to `--max-quality-rounds` times; then the Reviewer gets the change either way and is
   told whether the gate passed. See [quality gate](quality-gate.md).
5. **Reviewer.** A fresh session checks the change against the spec and writes `review-N.md`, which starts with
   `VERDICT: APPROVE` or `VERDICT: CHANGES_REQUESTED`; requested changes go back to the Builder.
6. **Pull request.** The run commits the change as one commit, merges in the base branch if it moved on, and opens
   a pull request with `gh`. The pull request is a draft if changes were still requested after the last round, or
   if the merge conflicts; then resolve the conflict and run `refresh`
   ([Refreshing a conflicted pull request](design.md#refreshing-a-conflicted-pull-request)). The workspace
   closes, and the branch stays until a later run or `prune` deletes it
   ([Deleting run branches](design.md#deleting-run-branches)). An approved run whose changes are all in files
   git ignores opens no pull request: it checks out the base branch again and deletes its branch. A `--worktree` run
   keeps its worktree, detached, if it holds any file besides the engine's own (ignored files included), and
   removes it otherwise; a worktree that is not the run's own ([Worktree runs](#worktree-runs)) stays as it is. The
   branch stays too, and the log says why, if the run did not make it, a commit was made on it since, another worktree
   has it checked out or a second run of the project has the same key. Its summary, `show`, `list --json`'s
   `nothing_to_publish` and the app's run view say there was nothing to publish.
7. **Summary.** When the run ends, it writes `summary.md`, which the pull request also gets: the outcome, the pull
   request, each role's harness and model, and a table of turns with their durations. A finished run also writes
   `metrics.json`, which `metrics` prints
   ([Turn timings and the summary](design.md#turn-timings-and-the-summary)).

Everything a run writes stays in `<project>/.octoflow-ai/runs/<run-id>/`, which git ignores, until `forget` deletes
it. Runs in one checkout share its working tree, so a run refuses to start or resume while another run there is
`running`; to run in parallel, use `--worktree` or a clone per run. Engines before 0.89.0 used `.orchestrator/`
instead; the first command (or `serve`) that finds one moves it to `.octoflow-ai/`, worktrees included, once every
run there is closed. Until then it refuses and moves nothing: finish and `close` those runs with the older engine
first.

A failed run, and a `--no-pr` run, keeps its workspace open and stays on its branch; a run that fails before it launched
an agent closes its workspace, which has only empty panes. `resume` continues a stopped run from where `state.json` says
([Resuming a run](design.md#resuming-a-run)). `close` cleans up a run you are done with, including the local refs that
keep its locked files, and `close --all` does so for every run that is not running
([Closing a run](design.md#closing-a-run)). `forget` then deletes a closed run's directory, keeping its line in
`metrics`. `list` marks a run `stale` after ten minutes without a heartbeat, unless its orchestrator is still running on
this machine ([Stale runs](design.md#stale-runs)).

### When `origin`'s URLs change

A run that pushes, or works in a worktree, saves the URLs git fetches from and pushes to `origin` by, as `git remote -v`
shows them in the project, before its first turn. It compares them before each later fetch and push, also after a
`resume` and in the fix rounds of `--watch-pr`, and stops when they are others: a changed fetch or push URL, a second
one, or an `insteadOf` or `pushInsteadOf` setting that applies to them. The error names the saved URLs and the present
ones. To go on, set them back and `resume` the run; to use the new ones, start a new run. The user name and password git
reads in a URL are neither saved nor shown, and changing only them stops nothing, but for the URLs whose digest is of
all of them, below. A URL is not shown when what is left may hold a password: one with another `@`, or a `%40`, which
counts as one, as `https://host/@owner/repo.git` has in its path, and one with something other than a number for its
port. The run saves a SHA-256 digest of what is left, and stops when that changes. The digest is of all of the URL, so a
changed password stops the run too, where it is not clear which part is the login, as in
`https://user:pass/word@host/path` or in `https://user:password/path`, whose host is missing, and where a password
changes what the rest means, as in `ssh://user:password@host:22/path`, whose port git takes for a part of the host's
name. A login typed where git reads none cannot always be told from a host, and is then saved and shown:
`user:password/path` reads as ssh's `host:path`, and a password of digits alone in `https://user:12345/path` as a port.
Paths and `file://` URLs, in which git reads no login, are always shown. A run that an earlier release started takes the
URLs `origin` has when you first resume it.

When git fails where one of these URLs has a password or an HTTP user name, or may have one, the error shows and saves
only the words the run knows, such as `could not read Password` or `unable to access`, says that it leaves out the rest,
and names the command to run by hand to see it. So does an error of the lookup of `origin`'s repository on GitHub by
`gh`; `gh`'s other errors are shown as they are. The rest is left out too:

- where a `url.<base>.insteadOf` or `pushInsteadOf` setting has a login, whichever URL it is for, or, in a partial
  clone, the URL of another remote it fetches from;
- in a project that has a submodule, whose own URLs the run does not look at then, or has had one in any commit that a
  ref of the clone, or what the command names, reaches: for a fetch, for whatever merges (`git merge`, `git merge-tree`,
  and the `git log --diff-merges=remerge` before a scan for secrets), for a push when `push.recurseSubmodules` or
  `submodule.recurse` is set, to `false` too, and for every other git command but an `ls-remote` when
  `submodule.recurse` is. A merge that ends in conflicts is no error here: the run names the files. The same holds in a
  project that never had one where the run cannot tell: in a clone that lacks trees, as one made with `--filter=tree:0`
  does, or whose history is too long to search in a minute. For a fetch, and with `submodule.recurse` set for some of
  the run's other git commands, commits that `.git/info/grafts` cuts off do not count, and those it joins on do;
- when `submodule.recurse` is not set, for any git command but a fetch, an `ls-remote`, a push or one that merges, as
  git may run a `git status` in each submodule that is checked out: where a submodule that is a partial clone has a
  login in one of its own URLs or settings, or where the run cannot look at a submodule;
- for any git command where git's settings cannot be read, as when the machine a run works on cannot be reached.

An ssh user name without a password, as in `git@github.com`, leaves nothing out. Where the rest is left out,
`git@github.com` itself is shown only where `origin`'s own URLs have no login and the error can be of no submodule's URL,
but for a submodule the run looked at and found no reason in. Where git's settings can be read, a command that may at
most run a `git status` in the submodules leaves nothing out either, unless the clone or a submodule of it is a partial
one, the run cannot look at a submodule, `transfer.credentialsInUrl` is set, or an `insteadOf` or `pushInsteadOf` setting
has no value.

### Worktree runs

A `--worktree` run works in `.octoflow-ai/worktrees/<key>`, checked out from `origin`'s version of the project's
branch, so your checkout need not be clean and stays yours to use. The worktree holds only what git tracks:
untracked and ignored files, such as a `.venv`, are not in it unless the project has them copied or its setup command
makes them ([Preparing a worktree](#preparing-a-worktree)), though Claude Code still reads the project's `CLAUDE.md` from the
parent directory. The handoff files stay in the project's run directory. agy and claude
get access to it through a flag, codex through one or its config of writable folders (`plan`, and a folder you have not told
Codex to trust, are read-only, so there it asks before it writes one), opencode through a `permission.external_directory` rule in its
`OPENCODE_CONFIG_CONTENT`; pi never asks before a write, so it needs nothing.

The worktree is removed once the pull request is open, or the branch pushed by `resume --no-pr`; a fix round of
`--watch-pr` removes the one it worked in when it ends. A failed or `--no-pr` run keeps its worktree, whose path `show`
prints. `close` removes a failed run's worktree, discarding its changes, but keeps a finished `--no-pr` run's, which
holds the change. The run and `close` remove only the run's own, `.octoflow-ai/worktrees/<key>` in the project, and say
so when they keep one: another worktree that the run's saved state names, one reached because `.octoflow-ai` or
`.octoflow-ai/worktrees` is a symbolic link, or one whose key a second run of the project has too. The run works, in its
steps and in a fix round, only at its own place, which may be reached through such a link; if the saved state names
another worktree, or the place is a link to one, the run fails before it starts a role or changes anything there, and
says how to go on. `close` deletes a failed run's branch only if the run made it (its name ends with the run's key) and
it has no commits of its own, and keeps the refs of a run whose key another run has until that one is closed too. A
`--worktree` run whose worktree is gone can be resumed only if its pull request is already open or its branch was pushed
by `resume --no-pr`.

If the worktree could not be removed because it had changes, it stays, with the run's branch checked out. Once the pull
request is merged, or has been closed for 14 days, `prune` removes it, if it is the run's own, as `close` tells it, and
it has no uncommitted changes, still has the run's branch checked out, and is at or behind the pull request's head
commit, and then deletes the branch. Ignored files, such as a hand-made `.env`, go with it, as with `close`. Otherwise
`prune` keeps both and says why, but it says nothing of a worktree that is not the run's own, only that the branch is
checked out there, if it is. It also cleans up a worktree whose directory you deleted by hand (`git worktree prune`),
which would otherwise keep its branch.

### Preparing a worktree

A project whose fresh checkout cannot build or run its tests, as before `npm ci`, names the command that makes it
ready in `octoflow.toml`, tracked at the repository's top level:

```toml
[worktree]
setup = "npm ci"
```

The engine runs it with `sh -c`, at the worktree's top level and on the machine the run works on, in each worktree it
makes for a run, before any agent starts there: a `--worktree` run's before the interview, and the one `--watch-pr`
makes for a fix when the run has none left, for a run in your checkout too. When the base branch moved on during the
interview of a run that opens a pull request, the engine moves the worktree to its latest commit and runs that commit's
command there, before the Builder starts; a `--worktree --no-pr` run stays at the commit it started from. A run in your
checkout is otherwise not set up, nor is the quality gate's checkout, whose commands `gate.toml` names. The run's log
says which command runs and how long it took. What it prints goes to `setup/job-<k>/job.log` in the run's directory,
`<k>` counting the run's setups, a copy of files (below) as one of its own.

- **Who decides what runs.** The command runs as you, with no sandbox and without asking you, as the test commands in
  `gate.toml` do. It is read from a commit of the base branch on `origin`, so whoever can merge to that branch decides
  it: the commit the worktree starts from, or for a fix, the newest one the pull request's branch holds. For a
  worktree you made yourself, as an error of the run told you to, it is the newest one that worktree's HEAD holds. An
  `octoflow.toml` uncommitted in your checkout, committed there but not merged, or edited by the run's own change does
  not count.
- **What the command runs in turn.** For a fix, the worktree holds the pull request's branch, not the base. Whatever the
  command takes from the worktree, such as the install scripts `npm ci` runs or a Makefile's targets, is that branch's
  code, which nobody has reviewed yet: written by the run's agents, or by anyone who can push to the branch. With
  `--watch-pr`, one failing check is enough for it to run as you, unasked. A worktree you made yourself, as an error of
  the run told you to, holds the run's branch and what you brought over, so there the `resume` runs the command on the
  run's own change, which its agents wrote and nobody may have reviewed yet.
- **It may run more than once in a worktree**: after a failure or a Ctrl-C, and when the base branch moved on. What the
  try before left is still there, so the command must cope with it, as `npm ci` and `mkdir -p deps` do and `mkdir deps`
  does not. After the interview it also meets the ignored files that the interview's agent, or you, left in the
  worktree, and may execute them.
- **When it fails.** The run fails before the next agent starts when the command exits with a status other than 0, when
  it leaves a change git would commit, which would end up in the pull request (have git ignore what it makes), or when
  it takes longer than 30 minutes. What it left running is stopped, or named by its process group in the error if that
  fails; the error has the end of its output too. `resume` runs the command again: in a run's own worktree the same
  commit's, so a corrected `octoflow.toml` takes a new run; for a fix the corrected one, once it is merged to the base
  branch and the pull request's branch is updated from it. Remove changes git would commit from a fix's worktree first.
- **When a later base ignores less.** If the base branch moved on to a commit without a setup command, and git no longer
  ignores what the earlier one made, the run fails and names those files. Remove them, then `resume`.
- **Stopping it.** Ctrl-C stops the command and its children, and `resume` runs it again. `close` and `prune` stop one
  that a killed engine left running. A worktree whose setup has finished is not set up again by `resume`.
- **Mistakes in `octoflow.toml`.** One that is not valid TOML, has a key other than these or a value of the
  wrong type fails a run before it makes or moves a worktree by it. The error names the file and the key.

#### Copying ignored files

A project whose agents or setup command need files git ignores, such as `.env`, lists them in `.worktreeinclude`,
tracked at the repository's top level, by patterns in [`.gitignore` syntax](https://git-scm.com/docs/gitignore):

```gitignore
.env*
!.env.example
config/secrets/
```

Wherever the engine would run the setup command, with one or without, it first copies each file of your checkout that
these patterns match and git ignores there to the same path in the worktree, with its mode. For a project on another
machine that is the checkout there. The run's log names the first ten and says how many there are, never what is in
them; `setup/job-<k>/files` in the run's directory lists them all. Where the base has a `.worktreeinclude`, the
worktree is open to you alone from before the copy on, whether or not a file is left to copy, so that a file which only
its directory keeps from others in your checkout stays closed to them.

- **The agents can read what is copied**, and so can everything they run and the setup command. List only what you would
  give them. For a fix `--watch-pr` makes, that includes the pull request branch's unreviewed code, and in a worktree you
  made yourself the run's, as above.
- **Who decides.** The patterns are read from the same commit of the base branch as the setup command, so an edit in your
  checkout, or by the run's own change, does not count. The files are your checkout's, as they are when they are copied.
- **What is never copied**: a file git tracks or does not ignore, a symbolic link, a file of another repository inside
  the checkout, and anything under `.git` or `.octoflow-ai`. Left out too is a file that git would commit in the
  worktree, whose commit may track it or not ignore it, one that a symbolic link there would lead elsewhere, and one
  where that commit has a submodule. The log names the first ten of these, and `setup/job-<k>/left-out` lists them all.
- **They stay out of the pull request as long as git ignores them.** A change that stops ignoring one would commit it;
  the [secret scan](#requirements-in-detail) before a push is then all that can stop it.
- **When a file cannot be copied**, as one you may not read or whose name is not UTF-8, the run fails as when the setup
  command does, and `resume` copies again. Each copy replaces what is at the file's path in the worktree,
  but for a file you put in a worktree you made yourself, as an error of the run told you to. A pattern that
  matches nothing is no error.
- **They go with the worktree**, when the run or `close` or `prune` removes it. A run with nothing to publish keeps a
  worktree that holds ignored files, these included.

## Draining specs

`drain [DIR]` works through a directory of specs, `.scratch/` by default. It runs each ready `DIR/<slug>/spec.md`
in slug order, one after another, as `run --spec` would, each ending in its own pull request. Merge the pull
requests and run `drain` again until every spec is done.

`drain --worktree --jobs N` (`-j N`) keeps up to N runs going at once, each in its own worktree, and starts the next
ready spec whenever one ends; a spec still waits until everything it is blocked by is done. `--jobs` above 1 needs
`--worktree`, since two runs in one checkout would collide. Those runs get no terminal input, and each line a run prints
starts with `[<slug>]` and a space; you watch its agents in their herdr workspace as usual. Once a run fails or stops
the drain, nothing new starts: drain waits for the runs still going, records them, and exits with the first one's
status. A Ctrl-C interrupts them all, and the next drain picks each up by its `Run:` line. `--dry-run` with `--jobs`
also lists the specs that would start at once.

Each run builds and tests on this machine, so N runs mean N test suites at a time. This project's own suites
began to fail by timing at load averages of 8 and above; pick N to match how many test suites the machine can run
at once, not its core count.

Drain reads and writes only the spec's header, the lines before its first `##` heading:

```markdown
# Add a token-bucket rate limiter

Status: ready-for-agent
Blocked by: retry-policy, http-client/spec.md
Run: 20261024-231412-d64cd0
PR: https://github.com/o/r/pull/7
```

- `Status:` moves from `ready-for-agent` to `in-review` while the run's pull request is open, and to `done` once it
  has merged. A run that does not approve, conflicts or fails sets it to `ready-for-human`. Drain leaves any other
  status of the tracker's alone (listed below, for tickets), and a spec with no `Status:` line, or one that starts with
  no such status, needs you. It reads only the first word, so a note may follow: `ready-for-agent (reviewed)`.
- `Blocked by:` lists the specs that must be `done` first, by slug or by a path ending in `<slug>/spec.md`;
  `none` or `-` means none, as in `none (independent)`. Notes in parentheses are dropped before the line is split
  on commas. A missing blocker or a cycle with a spec in it stops drain before it runs anything; a `wontfix` blocker
  holds the spec for you, as for a ticket (below).
- Drain writes `Run:` and `PR:`.

A ready spec with tickets, `DIR/<slug>/issues/<NN>-<name>.md` or `<NN>.md`, is drained ticket by ticket instead:
each `ready-for-agent` ticket gets its own run and pull request, in number order, and the spec itself never runs.
A ticket's header works like a spec's, except:

- A merged pull request makes the ticket `resolved (PR #<n> merged)`, and the spec turns `done` once each of its
  tickets is `resolved` or `wontfix`, whatever the spec's status, unless it is `wontfix` itself or held for you.
- `Blocked by:` lists tickets that must be `resolved` first: `02` for the one numbered 02 of the same spec, `02-name`
  for only the one of that name, `<slug>/02` for one of another spec's, whatever that spec's status. An entry's first
  word counts, so `02 (same file)` works. The spec's own `Blocked by:` holds back all of its tickets.
- A ticket needs you if a `Blocked by:` entry matches no ticket or more than one, if it is in a cycle of tickets that
  block each other, none of them `resolved`, or if its blocker is `wontfix`. So does a spec with a ticket drain cannot
  read, whatever the spec's status, together with all its tickets. Such a ticket's file cannot be read, or its header
  has no `Status:` line or one that starts with no status of the tracker's (`needs-triage`, `needs-info`,
  `ready-for-agent`, `ready-for-human`, `wontfix`, `claimed`, `in-review`, `resolved` or `done`). Drain runs the rest,
  prints `<slug> needs the human: <why>` for each, and exits `1`; so does `--dry-run`.
- Drain starts a ticket only while its spec is `ready-for-agent`, but follows every ticket's `PR:` line, so it
  still records a pull request merged or closed while the spec is held. A ticket whose run had not written its
  `PR:` line yet catches up once its spec is `ready-for-agent` again.

Drain does not poll: a spec whose blocker's pull request is still open waits for the next drain. If the specs
directory is inside the checkout, ignore it in git or use `--worktree`, since the header edits would otherwise
dirty the tree. [Draining specs](design.md#draining-specs) covers the order of a drain's steps and how it
treats specs you edit while it runs.

`drain --issues LABEL` drains GitHub issues instead of specs: each open issue with the label, in the repository `gh`
finds in the project, oldest first. Each runs as `run --issue N` takes it (only text by people with write access), but
as its spec, with no interview, and its pull request says `Closes #N`. Drain writes nothing on the issues, so it keeps
no header: what it knows comes from GitHub and from the project's runs, each of which records its issue.

- An issue GitHub marks as blocked by an open issue waits. Once nothing else can start, drain prints `#N waits on:`
  with each open blocker and exits `5`.
- An issue with a run that is not closed, or with an open pull request that closes it, is skipped. Close or forget
  the run to have drain take the issue again. So is an issue `run --issue` would refuse, such as one no one with write
  access has written in yet. Drain names each issue it skipped, and why, when it ends.
- A run that fails or does not approve stops the drain, as for a spec. While an issue has a failed run, each later
  drain stops at it before starting anything, until you resume, close or forget that run.
- `--issues` drains issues only. Given with a DIR, it is a usage error. `--dry-run` and `--jobs` work as for specs.

## Your own workflows

A workflow is a set of roles, their prompts and their order. Five are built in:

- `default`: Spec Collector → Builder ⇄ Reviewer.
- `quick`: Builder ⇄ Reviewer, with the task as the spec.
- `design`, for visual work such as a page, a logo or a mockup: Creative Director → Designer's concepts → your
  pick of a direction → Designer ⇄ Design Critic, who renders the work → your verdict. You are asked at the brief,
  the direction and the acceptance.
- `peer-review`, for written-up research: Editor → Author → Methods Referee, who reproduces every number → Domain
  Referee, who checks the claims and sources → the Editor's decision to accept or send it back for revision.
- `product-team`: Product Manager (requirements in business terms) → Architect (a design against the code) → QA
  Engineer (acceptance tests, locked before the code is written) → Engineer ⇄ Tech Lead → the Product Manager's
  acceptance against the requirements, or back to the Engineer.

Add your own as a TOML file named after the workflow in `~/.config/octoflow-ai/workflows/`, or anywhere with
`--workflow-file`. `octoflow workflows` lists them and says why one does not load; `workflows NAME` prints a
workflow's full definition, so you can start a variant from a built-in. A file cannot take a built-in's name: a
`quick.toml` copied from a release before `quick` was built in no longer loads. Delete it to use the built-in, or
rename it to keep yours.

```toml
# An abridged product-team.toml: the Architect's design before the default Builder and Reviewer.
description = "Product Manager -> Architect -> Engineer <-> Tech Lead"

[roles]                    # optional: labels, default models and harnesses
spec = "Product Manager"
design = { label = "Architect", model = "sonnet" }
review = { label = "Tech Lead", agent = "codex" }

[[steps]]
use = "spec"               # a step of the default workflow, as it is

[[steps]]
id = "design"              # also the role, unless role = "..." says otherwise
file = "design.md"         # the handoff file that ends the turn; {n} in it makes one per round
prompt = """
You are the Architect. Design how to meet the requirements in {spec_path} in the code in {cwd}; change no file.
As your last step, write the design to {design_path} in a single write."""

[[steps]]
use = "build"              # the default Builder step, with only its first prompt replaced
edits = true               # as it already is: the run's base and branch are fixed before the first editing step
prompt = "... the design in {design_path} ... write a report to {build_path} in a single write."

[[steps]]
use = "review"
```

| Step key | Meaning |
|---|---|
| `id`, `role` | The step's id, and the role that takes it, the id by default. `quality`, `publish`, `watch` and `done` are the run's own phases, not ids a step can take. |
| `file` | The handoff file in the run directory that ends the turn; `{n}` in it makes one per round. |
| `prompt`, `again`, `fresh_note` | The first prompt, the prompt in a later round, and the note for a fresh session in a later round. |
| `use` | `"spec"`, `"build"` or `"review"`: start from that default step and override only the keys given. |
| `loop_to` | Makes this a verdict step, which sends `CHANGES_REQUESTED` back to the earlier step it names. A workflow may have several: each round runs them in order and ends at the first that requests changes, but for the last round, which goes on to a later one that waits on you. Each must loop back to a step at or before the first verdict step, through at least one step that edits, and only verdict steps may come between the first and the last, so that every verdict step judges the change the round ends with. |
| `edits`, `human_paced`, `quality_gated` | The step edits the code, waits on you, or is the one the quality gate follows. |
| `locks` | The first editing step locks the files it changes, as `product-team`'s QA Engineer does; another step's later changes to them are undone. |
| `fresh_repeats_again` | A fresh session in a later round gets `again` too. |

A workflow without a verdict step ends `FINISHED`, and its pull request says no agent reviewed the change. With
several verdict steps, the run approves when the last one approves its round, and `--max-rounds` bounds all of them
together. A step that waits on you is always asked, though: in the last round it gets the change even if an earlier
verdict step requested changes; your approval approves the run, and your request for changes adds one more round.
A workflow's `proof_command`, such as `"python -m pytest -q {proofs}"`, runs the tests the first verdict step wrote
to back its findings. Prompts fill in `{task}`, `{cwd}`, `{n}`, `{change}`, `{path}`, `{proofs_dir}`,
`{approve}` and `{changes}` (the verdict words, `APPROVE` and `CHANGES_REQUESTED`), `{findings}`
(from round 2 on, the verdict files whose requests for changes started the round, which the default Builder's `again`
names: more than one when a step that waits on you was asked after another's request in the last round), and for every
step `X`, `{X_path}`, `{prev_X_path}` and `{earlier_X_paths}`; write a literal brace as `{{` or `}}`. A placeholder
is its name alone, with no conversion, format spec, attribute or index. The file is checked when it loads, and a run
saves its own copy, so editing the file does not change a run already started.

A top-level `watch_pr = true` makes the workflow's runs watch their pull request as `--watch-pr` does, unless
started with `--no-watch-pr` or `--no-pr`, and `answer_reviews = true` makes those that watch answer its review
threads as `--answer-reviews` does, unless started with `--no-answer-reviews`. `review_bots =
["copilot-pull-request-reviewer"]` names the bots whose threads they answer too, as `--review-bot` does.

The desktop app's workflow editor writes these same files in canonical form: every step written out, with no
comments and no `use` lines, and a `use` step's text taken from the built-in prompts, not your prompt files. It
keeps `proof_command` and the diff budget (`max_files`, `max_lines`; see [quality gate](quality-gate.md)) as
the file set them without editing them, and drops `proof_command` while no step loops back. It asks before
rewriting a hand-written file. [Workflows](architecture.md#workflows) has the full rules.

## Prompt files

To replace one of the texts the agents get, put `NAME.md` in `~/.config/octoflow-ai/prompts/`, where `NAME` is the
text's name in `engine/src/prompts.rs`. Its content, minus the trailing newline, is sent instead, and must use
exactly the placeholders of the text it replaces.

| File | Sent |
|---|---|
| `SPEC_PROMPT.md`, `BUILD_PROMPT.md`, `REVIEW_PROMPT.md` | the default workflow's first prompt to each role |
| `FIX_PROMPT.md`, `RECHECK_PROMPT.md` | the Builder's and the Reviewer's prompt in a later round |
| `REBUILD_NOTE.md`, `REREVIEW_NOTE.md` | to a fresh Builder or Reviewer session in a later round |
| `QUALITY_FIX_PROMPT.md` | to the quality-gated step when the gate did not pass |
| `CI_FIX_PROMPT.md`, `CONFLICT_FIX_PROMPT.md` | to the Builder in a fix round of the watch, for failed checks of the pull request or its conflict with the base |
| `REVIEW_FIX_PROMPT.md`, `RETRY_REVIEW_PROMPT.md`, `UNCHANGED_REVIEW_PROMPT.md` | to the Builder in a review round of the watch (`--answer-reviews`), after a report of one that left a thread without an answer, and after one that answered `fixed` with the pull request's files unchanged |
| `QUALITY_FOLLOWS_NOTE.md`, `QUALITY_FOLLOWS_NO_LIMIT_NOTE.md` | at the end of every prompt of the quality-gated step in a run with the gate, saying the gate follows: the first, with the turn's `--timeout`, for a turn with a time limit, the second for one without (a human-paced step, or any under `--timeout 0`) |
| `QUALITY_PASSED_NOTE.md`, `QUALITY_UNRESOLVED_NOTE.md`, `QUALITY_STUCK_NOTE.md`, `QUALITY_OFF_NOTE.md` | at the end of the verdict step's prompt, on how the quality gate ended |
| `LOCKED_NOTE.md`, `PROOFS_NOTE.md`, `CARRIED_PROOFS_NOTE.md` | on restored locked files, and on the Reviewer's failing proofs |
| `LEFT_OUT_NOTE.md` | at the end of the Builder's prompt in a fix round of the watch, on commits made in its worktree, off the run's branch or on it before it was gone: from before the round, or told of and then left out or taken over |
| `BLOCKED_NOTE.md`, `BLOCKED_PROMPT.md` | at the end of every prompt of a step that can block, and once its report asked the human |
| `WAITING_NOTE.md` | after `BLOCKED_NOTE`, on how the agent reports a wait on something outside the run (`{waiting_path}`); a file replaces its text, but the paragraph is always sent |
| `CONTINUE_PROMPT.md`, `RETRY_VERDICT_PROMPT.md` | to a session restarted mid-turn, and after a review without a verdict line |

`workflows` lists the prompt files in effect. A bad file stops `run` or `drain` before any agent starts; see
[Prompt files](design.md#prompt-files).

## Notify command

A run tells you that a role needs you, that it ended, or that it hit a conflict through herdr, or for a run over
ACP the desktop's own notification. To be reached away from both, on a phone say, set `OCTOFLOW_NOTIFY_COMMAND` in
the orchestrator's environment to a line of sh. Each notification also runs it, on the machine the orchestrator runs
on, as `sh -c "$OCTOFLOW_NOTIFY_COMMAND" octoflow-notify <title> <body>`: the title is `$1` and the body `$2`, passed
as arguments and never spliced into the line, so quote them as you would any shell argument. For ntfy:

```bash
export OCTOFLOW_NOTIFY_COMMAND='curl -s -d "$1: $2" https://ntfy.sh/<topic>'
```

The command's standard input is empty and its output is discarded. The run does not wait for it, so a slow one
stalls nothing. A command that fails, or exits non-zero, is logged once per run, and later notifications still run
it. `drain`'s runs inherit the variable with the rest of its environment, so their notifications run it too. Unset
or empty, nothing runs.

## Tab completion

`octoflow` completes subcommands, flags, `--workflow` names (yours included) and, after `resume`, `show`, `close`,
`forget` and `refresh`, the project's runs by key, newest first (zsh and fish also show each run's phase and task). The
shell runs `octoflow` on each Tab, so new runs and workflow files show up at once. Runs come from the `--cwd` project,
else the current directory, and only on this computer: with `--machine`, no runs are offered. bash and zsh read `--cwd`
as typed, so a quoted or escaped path, or one with a variable, offers no runs; fish reads `--cwd` only when it comes
before the cursor. The `.deb` sets this up for you; otherwise add the line for your shell to its startup file, with
`octoflow` on your `PATH`:

```bash
source <(OCTOFLOW_COMPLETE=bash octoflow)                          # ~/.bashrc
source <(OCTOFLOW_COMPLETE=zsh octoflow)                           # ~/.zshrc
OCTOFLOW_COMPLETE=fish octoflow | source                           # ~/.config/fish/config.fish
```

The script is generated at each shell start, so it always matches the binary. The AppImage is not supported: each
Tab would mount it, or without FUSE extract its 340 MB again.
