<p align="center"><img src="docs/logo.svg" alt="An octopus holding a terminal, a robot and a chat bubble" width="200"></p>

<!-- The platforms badge repeats the platforms a release ships for, as "Install" and "Desktop app" list them:
     a change to one changes all three. -->
<p align="center">
  <a href="https://github.com/DavidSiegl/octoflow-ai/releases/latest"><img src="https://img.shields.io/github/v/release/DavidSiegl/octoflow-ai" alt="Latest release"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/releases"><img src="https://img.shields.io/github/downloads/DavidSiegl/octoflow-ai/total?label=asset%20downloads" alt="Downloads of all release assets"></a>
  <a href="#install"><img src="https://img.shields.io/badge/platforms-Linux%20x86__64%20%7C%20macOS%20arm64-informational" alt="Platforms: Linux x86_64, macOS arm64"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust&logoColor=white" alt="Built with Rust"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/actions/workflows/macos-binary.yml"><img src="https://img.shields.io/github/actions/workflow/status/DavidSiegl/octoflow-ai/macos-binary.yml?label=macOS%20binary" alt="macOS binary build"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/commits/main"><img src="https://img.shields.io/github/last-commit/DavidSiegl/octoflow-ai" alt="Last commit"></a>
  <a href="https://ko-fi.com/davidsiegl"><img src="https://img.shields.io/badge/Ko--fi-support%20me-FF5E5B?logo=kofi&logoColor=white" alt="Support me on Ko-fi"></a>
</p>

# Octoflow AI

A coding agent that reviews its own change uses the same reasoning that wrote it, so it misses its own mistakes.
Octoflow AI splits the work across separate agent sessions: one writes the spec, one builds, and a third reviews
the change from a fresh context and sends it back until it approves or the rounds run out. Either way you get a pull
request, as a draft if the Reviewer still wants changes. The default workflow:

```text
Spec Collector ──spec.md──▶ Builder ──build-N.md──▶ Reviewer ──review-N.md──▶ APPROVE ──▶ pull request
                               ▲                                   │
                               └──────── CHANGES_REQUESTED ────────┘
```

- **Any agent for any role.** [Antigravity CLI, Claude Code, Codex, opencode or pi](#five-coding-agents-in-any-mix),
  in any mix, so a different model can review the change than the one that wrote it.
- **Every role in view.** Each role is an interactive session in its own [herdr](https://herdr.dev) pane, on this
  machine or another one saved in herdr, so you can watch or step into any of them. The
  [desktop app](#desktop-app) runs them on this machine without herdr and shows each conversation.
- **A pull request at the end.** Each feature gets its own branch and ends as a GitHub pull request for you to
  review.
- **A quality gate before review.** With `--quality-gate local`, the project's linters, tests and coverage of new
  code check the Builder's change on the project's own machine, and the Builder answers their findings for up to
  `--max-quality-rounds` rounds before the Reviewer gets the change ([quality gate](docs/quality-gate.md)).
- **Your own workflows, and a queue of specs.** Built-in [workflows](#your-own-workflows) also cover design work and
  refereed research, or you write your own. [`drain`](#draining-specs) works through a directory of specs, one pull
  request each.

## Five coding agents, in any mix

Each role runs in the agent harness you pick for it:

| Harness | `--agent` | Models | `--permission-mode` it understands |
|---|---|---|---|
| [Antigravity CLI](https://github.com/google-antigravity/antigravity-cli) | `agy` | Google's Gemini | `default`, `acceptEdits`, `bypassPermissions`, `plan` |
| [Claude Code](https://github.com/anthropics/claude-code) | `claude`, the default | Anthropic's Claude | every mode, as it is |
| [Codex CLI](https://github.com/openai/codex) | `codex` | OpenAI's GPT | `default`, `acceptEdits`, `bypassPermissions`, `plan` |
| [opencode](https://github.com/sst/opencode) | `opencode` | any provider it is set up for | none; it starts with its own default |
| [pi](https://github.com/badlogic/pi-mono) | `pi` | any provider it is set up for | none; it starts with its own default |

- **A second opinion from another model.** `--role-agent review=codex` has Claude Code write the change and
  Codex review it.
- **One flag for every role, or one role at a time.** `--agent agy` moves the whole run, `--role-agent ROLE=KIND`
  moves one role, and a [workflow file](#your-own-workflows) can pin `agent = "codex"` to a role. `--model` and
  `--role-model ROLE=MODEL` do the same for models.
- **One permission vocabulary.** `--permission-mode` takes Claude Code's mode names and translates them for each
  harness ([Harnesses](#harnesses)).
- **Sessions that survive.** An agent that exits is relaunched into its saved session.

```bash
octoflow run "add a token-bucket rate limiter" --role-agent review=codex --role-agent spec=agy
```

## Requirements

`octoflow doctor` checks these, both here and where the agents run, and prints a fix for each one missing. It also
checks, as optional (a warning, not exit 1), what [the local quality gate](docs/quality-gate.md#the-local-gate) needs
and which gate release judges the project. `doctor --setup-gate` runs `gate init` of the gate release that judges the
project, which writes a starter `gate.toml` into it, and `--pin-gate <version>` first adds a `ci/gate.pin` that holds
the project at that gate release, 0.28.0 or later. Without a pin, a run uses the gate release built into the octoflow
that started its first quality round, so updating octoflow updates the gate for later runs.

- The orchestrator itself is a single [binary](#install), with nothing else to install. Building it from a checkout
  needs Rust, at the version `rust-toolchain.toml` pins. [Running the gate by hand](docs/quality-gate.md#the-gate) needs
  [uv](https://github.com/astral-sh/uv).
- The CLI of each harness a run uses, on `PATH` where the agents run: `claude` by default. `doctor` reads each
  harness's `--help` (and codex's `resume --help`) and reports a flag of a permission mode octoflow maps for it
  ([Harnesses](#harnesses)), or of resuming a session, that the help does not list, as after an upstream rename of
  the flag.
- Each harness able to start in the project directory without asking first. Claude Code asks once per folder
  whether to trust it: open `claude` there once, or answer in the pane when the run says the role "needs your answer
  before it starts". A `--worktree` run starts its agents in `.octoflow-ai/worktrees/<key>`, which a harness may ask
  about again.
- For the CLI: herdr 0.9+ where the agents run, with the integration for each harness a run uses
  (`herdr integration install <kind>`, e.g. `claude`, but `antigravity-cli` for `agy`). herdr's panes must start a
  POSIX shell (sh, bash, zsh, dash, ksh) or fish; herdr takes it from `[terminal] default_shell` in its
  `config.toml`, else `$SHELL`. The desktop app needs no herdr: its setup dialog checks what its runs need
  ([Desktop app](#desktop-app)).
- For `--machine`, which only the CLI has: the machine saved in herdr, and non-interactive SSH to it. The
  orchestrator's commands share one SSH connection (OpenSSH's `ControlMaster`) unless the server refuses a second
  session ([Running the agents on another machine](docs/design.md#running-the-agents-on-another-machine)).
- Unless you use `--no-pr`: a git checkout with an `origin` you can push to that is a GitHub repository, and
  [`gh`](https://cli.github.com) logged in. A run checks before its first turn that `gh` finds the repository at
  `origin`, and refuses to start otherwise; `doctor` warns of it. `--worktree` needs a branch checked out and an
  `origin` even with `--no-pr`. `--issue` needs `gh` logged in even with `--no-pr`.
- For any run that pushes: [gitleaks](https://github.com/gitleaks/gitleaks#installing) 8.19+ and git 2.36+. Every
  push, and every reply `--answer-reviews` posts, is first scanned for secrets with the base's `.gitleaks.toml` and
  `.gitleaksignore`, and refused on a finding. A reply's finding has the fingerprint `:<rule>:<line>`, which names no
  reply: listed in `.gitleaksignore`, it lets that rule through on that line of every reply. A change git treats as
  binary ("Binary files ... differ") is not scanned, so a secret in it, such as a `.p12` keystore, is pushed
  unreported. git treats a file as binary when either side has a NUL in its first 8000
  bytes or is larger than `core.bigFileThreshold` (512 MiB unless set), or when your git configuration,
  `.git/info/attributes` or `core.attributesFile` marks it binary, e.g. with `-diff` (the repository's own
  `.gitattributes` does not count). A text file that replaces a binary one is not scanned either.
- For `--quality-gate local`: a project on a Linux x86_64 machine, with git 2.34+, curl, tar, setsid, ps, sha256sum
  (or shasum), gitleaks, and the test commands and linters the project's `gate.toml` runs, all on `PATH`
  ([the local gate](docs/quality-gate.md#the-local-gate)).

## Install

Each [release](https://github.com/DavidSiegl/octoflow-ai/releases) has a single-file executable for Linux
x86_64 and for Apple Silicon macOS, each with its `.sha256`:

```bash
# Linux x86_64; on an Apple Silicon Mac, octoflow-macos-arm64 and `shasum -a 256 -c`
curl -fLO https://github.com/DavidSiegl/octoflow-ai/releases/latest/download/octoflow-linux-x86_64
curl -fLO https://github.com/DavidSiegl/octoflow-ai/releases/latest/download/octoflow-linux-x86_64.sha256
sha256sum -c octoflow-linux-x86_64.sha256 && chmod +x octoflow-linux-x86_64
./octoflow-linux-x86_64 run "add a token-bucket rate limiter to the API client"
```

The macOS binary is not signed or notarized. If a browser downloaded it, macOS quarantines it: right-click it and
choose Open once, or run `xattr -d com.apple.quarantine octoflow-macos-arm64`. A file downloaded with `curl` opens
directly.

On other platforms, build it from a checkout:

```bash
cargo build --release --locked -p octoflow-engine   # target/release/octoflow
```

The examples below call it `octoflow`: put the binary on your `PATH` under that name. The desktop app's build
(below) writes to the same path, and that binary needs the desktop's libraries, so if you build both, build the
engine last. `octoflow --version` prints the release; a binary built from a checkout prints 0.0.0.

### Desktop app

The desktop app shows your runs live: one tab per open project, with each run's handoff files and agents. It starts new
runs and closes those no longer running; in a running run, it changes nothing but what you type to its agents. It is a
Tauri 2 app in [`ui/`](ui). Each release has it for Linux x86_64 (`octoflow-desktop-linux-x86_64.deb` and `.AppImage`)
and Apple Silicon macOS (`octoflow-desktop-macos-arm64.dmg`), each with its `.sha256`. The app contains the
orchestrator, so it needs no checkout. The macOS app is only signed ad hoc, not notarized, so like the binary, macOS
refuses to open it the first time if a browser downloaded it.

- **Overview.** Each run's task, workflow progress, round, current role, whether it is running or stale, the question
  it is blocked on, its verdict or the first line of its error (the full error is in the tooltip and the run detail),
  and its pull request, which a click opens in your browser, with a badge of its state: Open, Draft, Merged or
  Closed, as `gh pr view` gave it when the list last asked, which it does as it shows and every 5 minutes while it
  stays shown, and the badge's tooltip says when; when gh cannot tell (missing, logged out), the link's tooltip says
  why, without a badge. "Show closed runs" adds closed runs, dimmed. The filter field beside it narrows the list as
  you type to the runs whose task, key, branch or pull request number (`12` or `#12`; for a pull request not on
  GitHub, its URL) holds the text, case ignored; Escape clears it, and each project tab keeps its own until the app
  quits. In a window narrower than about 1000 px, round and role move under the progress.
- **New run.** "New run…" above the overview asks for:
  - the task, kept on this computer as you type it, so that it is back when you next open New run in that project,
    after a restart or a crash too, until the run starts or you discard it;
  - the workflow, `default` unless you pick another. "Edit…" opens it in the workflow editor (see Workflows below)
    and "New…" opens a copy of `default`; when you save, the form picks up the saved workflow;
  - an agent and model for the whole run, and per role (`--role-agent`, `--role-model`), each showing greyed what
    it falls back to when empty. Switching to a workflow with the same role keeps that role's values;
  - a permission mode for every role (`--permission-mode`): `default` unless you pick `acceptEdits`, `plan` or
    `bypassPermissions`. Under `default`, every harness asks before it runs a command;
  - "No pull request" (off), "Separate worktree" (on, so runs started side by side do not share the checkout), and
    "Watch the pull request until merged and built" (`--watch-pr` or `--no-watch-pr`; follows the workflow's `watch_pr`
    until you change it, and is off with No pull request).

  Start runs `octoflow run` in the background on this computer, with its agents as child processes speaking the
  [Agent Client Protocol](https://agentclientprotocol.com), and opens the run. The run outlives the app and logs to
  `run.log` in its run directory. If it fails before it starts, for example because another run holds the checkout,
  the form shows the log's last lines. The app does not run pi yet, and refuses opencode under `default` and
  `acceptEdits`, where opencode would not ask before running a command.
- **Clean up runs.** "Clean up runs…" above the overview previews `octoflow close --all` for each run: what it
  would close, delete or keep, the uncommitted changes a failed run's worktree would lose, and why a running run is
  skipped. A run still running is left alone, the app's own included: stop it first. "Clean up N runs" closes those
  runs, skipping any that changed since, and reports each result.
- **Delete closed runs.** "Delete closed runs…", next to "Show closed runs" while some run is
  closed, lists by task, short id and start the closed runs `octoflow forget --all` would delete, and counts those
  still waiting for `prune`. Delete removes them but keeps their metrics, and reports each result.
- **Workflows.** "Workflows…" in the top bar lists every workflow `octoflow workflows` lists, with its file and
  description, or the error of one that does not load. New starts from a copy of `default`, Duplicate from a copy of
  the selected workflow, and Edit opens its file (View for a built-in, read-only). The editor covers every key in
  [Your own workflows](#your-own-workflows) except `proof_command` and the diff budget, which you set in the file and
  a save keeps. It shows the roles as a table, the steps as a list you can add to, remove from and reorder, and each
  step's prompts next to the placeholders they may use. After each change the orchestrator checks the workflow as
  `run` would, and Save stays disabled while there is a problem. Saving over a file that changed since you opened it
  is refused (Reload reads it again). Delete asks first. A run already started keeps its own copy of the workflow.
- **Run detail.** The run as an octopus map: the head is the run, with its round, and each stage of its workflow (its
  steps, the quality gate after each gated step, and the pull request) is an arm. Each arm ends in a station showing who
  holds it, the harness and model of its last turn, its rounds and a verdict step's last verdict. The active arm is
  amber, and arrows show where a verdict step loops back to. A bubble on the head asks for your answer when the run
  waits on you. Beside the map (below it under about 1100 px) are what is running now and the run's turns, newest first;
  above it, the pull request's `#N` link, with its badge as in the overview. Under the map are the run's files written
  for you, with Markdown rendered and updated live; the orchestrator's own files (journals, `run.log`) are listed
  separately, folded. A run watching its pull request shows the watch in its status line, such as "fixing failing check
  build (round 1 of 3)", and counts as running until the watch ends. Stop stops a running run as Ctrl-C would, without
  asking. Resume continues a run that stopped, failed or lost its orchestrator, in each agent's saved session. Open
  folder shows the run's worktree, or for a run in the checkout the project's folder, in your file manager (on macOS
  selected in the Finder); it is hidden while that folder is not there, as before a worktree run makes its worktree and
  once a closed run's worktree is deleted.
- **Agents.** One tab per role the run has started, showing its agent's conversation: messages, thoughts (collapsed),
  tool calls, and permission requests with buttons to answer them. The agent's plan (claude's TodoWrite, codex's plan),
  each step with its status, is pinned above the conversation while its turn runs, and folds into a collapsed "Plan"
  item in it when the turn ends. While the run waits on you (the interview, a blocked agent's question) the tab has a
  message box. What you type there is kept on this computer until you send it, across a restart too, while the agent
  stays in the same session; files attached are not. In an empty box, ↑ brings back the messages you sent that agent in
  its session, newest first, and ↓ goes forward again; editing one makes it a new message. Files go with a message by
  Attach…, by a drop on the box or, for an image, by pasting it: each shows as a chip with its name and size (an image's
  with a thumbnail) until it is sent. A text paste of 8 KiB or more becomes the file `pasted-<n>.txt`, whose chip has
  Undo, until you next edit the text, to put the text back. A file may be 10 MiB, and a message's files 25 MiB together.
  They are saved in the run's directory, under `attachments/`, and the agent gets their paths after your text. A run the
  app started in herdr before 0.94.0 shows its herdr pane instead, if herdr is reachable, with a box to type to it;
  resume such a run from the CLI.
- **Changes.** A tab listing each file the run changed, added, modified, deleted or renamed, with its lines added
  and removed (a binary file is marked binary), and the chosen file's unified diff in colour. While the run's worktree
  (or, for a run without one, the checkout) exists, the tab shows it as committing it would, untracked files included
  and ignored ones not; for an in-place run this includes your own changes to the checkout, and the tab says so. Once
  the worktree is gone it shows the run's branch since its base, and once that is gone too it links the pull request.
  A newer base that publishing merged into the run is not counted as the run's change.
  Once a round's editing is done, a picker above the list offers that round's own change beside the whole run's: the
  engine keeps each round as a local ref, which a finished run keeps until it is closed.
  It reads again when a turn ends and on Refresh, never on a timer. A run in a project that is not a git repository has
  no Changes tab.
- **Needs you.** When a run in any open project needs you (a permission request, a message, a blocked agent's question),
  a dialog opens, unless another dialog is open, you are typing, or you are already on that agent's tab. It answers a
  permission or a message in place, shows "k of N" when more are waiting, and has Open run, which shows the agent's tab,
  and Later, which hides it until something new comes up. Its message box takes files as the agent's tab does, long
  pastes included, with the same limits; what you typed and attached for a request stays while the request stands, as
  you move between them, and what you typed is kept until sent as in the agent's tab. For a run in herdr it offers only
  Open run and Later. While the window is in the background, a new request also shows a system notification, "Run <key>
  needs you", and flags the taskbar entry.
- **Updates.** The AppImage and the macOS app update themselves: when a newer release is out, a banner under the top
  bar offers it (checked at start, then at most once a day; a check that fails, as offline, shows nothing). **Update
  and restart** asks about unsaved work and running runs as closing the window does, then downloads the release,
  checks its signature, installs it and restarts; Stay open cancels. Dismiss hides the banner until the next newer
  release. A `.deb` install is told of new versions the same way, and updated by hand: its banner's **Download** opens
  the release's page, whose `.deb` you install over it (`apt install ./<file>.deb`). So is a build from source, and an
  AppImage you extracted with `--appimage-extract`.
- **About.** Click the logo or name at the top for the version, copyright, license, and links to this repository,
  its releases, Ko-fi, and the bundled third-party licenses.
- **Projects.** One tab per open project folder on this computer (for another machine, use the CLI's
  `--machine`). "+" opens a folder, or switches to its tab if already open; × closes a tab and leaves its runs
  running. Background tabs stay live and show how many of their runs need you. The app reopens the tabs that were
  open when it last closed, skipping folders it can no longer read.
- **Setup.** "Check setup…", under Project setup in Settings…, shows what the app's runs need for the project and how to
  fix each problem: each harness's command on `PATH` and answering the protocol, a codex login (in its `auth.json` or
  the OS keyring, or an API key in `CODEX_API_KEY` or `OPENAI_API_KEY`), git, gh, gitleaks and the quality gate. claude
  and codex run through an ACP adapter, which the dialog offers to install (several hundred MB each, in octoflow's data
  directory); the install continues if you close the dialog. The dialog opens by itself at startup until you have closed
  it once with everything present for the shown tab. "Set up the quality gate" does what `doctor --setup-gate` does,
  without a pin.
- **Settings.** "Settings…" in the top bar picks what closing the window does with runs still running: ask each time
  (the default), keep them running, or stop them. When asked, "Keep running" leaves them running without the app;
  "Stop all" stops each as Ctrl-C would, for Resume to continue later, and offers "Close anyway" if the server stops
  answering for a few seconds; "Don't ask again" saves the choice. Closing with unsaved workflow changes or a task
  typed into New run asks first, saying that the changes are dropped and the task is kept for the next start; "Stay
  open" or Escape cancels. Settings also picks the theme: the system's (the default), light, or dark.
- **Keys.** Ctrl (Cmd on macOS) with N opens New run in the project shown, with 1 to 9 shows that project tab, with J
  shows the next run that needs you on its agent's tab (across projects, in the order the needs-you dialog counts
  them, wrapping round), with K puts you in the runs filter, and with Enter starts the run from New run. They work
  while you type in a field, but not while another dialog is open or an input method is composing. Settings lists
  them.

Each desktop download also works as the CLI, with the same commands and flags; without arguments, it opens the
window:

- **AppImage:** the file itself, e.g. `./octoflow-desktop-linux-x86_64.AppImage run "..."` after `chmod +x`.
  Without FUSE (`libfuse2`) it runs only with `APPIMAGE_EXTRACT_AND_RUN=1` set or `--appimage-extract-and-run` as
  its first argument, and then leaves an extracted copy of about 340 MB per version in `$TMPDIR` (`/tmp` by
  default). Install FUSE instead, or extract it once with `--appimage-extract` and run `squashfs-root/AppRun`.
- **`.deb`:** installs the app as `/usr/bin/octoflow`, with [Tab completion](#tab-completion) for bash, zsh and
  fish in each new shell. bash's completion needs the `bash-completion` package, which the `.deb` recommends:
  `apt install ./<file>.deb` installs it unless recommends are turned off, and `dpkg -i` never does. bash must also
  load it: a user's `~/.bashrc` from `/etc/skel` does, but root's in a Debian container does not; add
  `. /usr/share/bash-completion/bash_completion` there.
- **macOS:** link the app's executable onto your `PATH`:

  ```bash
  ln -s /Applications/Octoflow.app/Contents/MacOS/octoflow /usr/local/bin/octoflow
  ```

  If macOS refuses to run it because a browser downloaded it, right-click it and choose Open once, or run
  `xattr -dr com.apple.quarantine /Applications/Octoflow.app`. Not yet tested on a real Mac.

- **Headless machines and CI:** the plain binaries in [Install](#install), which need neither WebKit nor FUSE.

Running the app from a checkout needs Node 20.19+ with npm, and Rust with
[Tauri 2's system packages](https://v2.tauri.app/start/prerequisites/). On Debian or Ubuntu:

```bash
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev pkg-config
cd ui
npm ci
npm run tauri dev     # the window, rebuilt as you edit
npm run tauri build   # an optimized build, ../target/release/octoflow, in place of the engine's binary there
npm test              # the frontend's tests; npm run typecheck and npm run lint check it too
cargo test -p octoflow-ui     # the shell's, which start and stop a real serve
```

For its window, the app starts a second copy of itself as `octoflow serve` and stops it when the window closes.
`serve` also works on its own: it prints one JSON line, `{"url": "http://127.0.0.1:<port>", "token": "..."}`, and
serves the project's runs on that port until Ctrl-C or SIGTERM. Through it you can read runs, answer their agents,
and start, resume and stop runs in the background on this machine. Its endpoints and security checks are in
[serve](docs/architecture.md#serve).

### Tab completion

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

### Notify command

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

## Usage

```bash
# Check what a run needs and print a fix for each missing piece; exits 1 if any is missing
octoflow doctor --machine <machine> --cwd ~/GitHub/myproject

# The same, then add the files --quality-gate local reads where they are missing; commit them yourself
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

| Flag | Description |
|---|---|
| `--machine NAME` | Saved herdr machine to run the agents on. Requires `--cwd`. |
| `--cwd PATH` | Project directory, on the machine if `--machine` is given. Default: current directory. |
| `--max-rounds N` | Review rounds before giving up (default 3). |
| `--timeout SECONDS` | How long one Builder or Reviewer turn may take (default 1800), not counting time its agent reports waiting on something outside the run; 0 or less for no limit. The interview has no limit. |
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
| `--no-pr` | `run`: leave the change uncommitted and the workspace open instead of opening a pull request. Works outside git. `resume`: end the run with its branch pushed and no pull request, as when `gh` cannot open one; later resumes keep to it. Refused for a run started with `--no-pr` or whose pull request is open. |
| `--watch-pr` | `run`, `drain` and `resume`: after opening the pull request, check it every minute until it is merged and its merge commit's checks pass, then end the run done. The Builder fixes a failing check or a conflict with the base in its own worktree and pushes on top. The run fails past `--max-watch-fixes`, if the pull request is closed unmerged, or if the merge commit's checks fail. `resume` picks the watch up from the pull request's current state. A workflow with `watch_pr = true` ([Your own workflows](#your-own-workflows)) watches without the flag. Not with `--no-pr`; see [Watching the pull request](docs/design.md#watching-the-pull-request). |
| `--max-watch-fixes N` | For a run that watches its pull request: fix rounds, review rounds among them, before a failing check, a conflict or a review thread to answer fails the run (default 3); `0` fails it at the first. |
| `--answer-reviews` | `run`, `drain` and `resume`: for a run that watches its pull request, also answer its unresolved review threads where someone with write access to the repository commented since the run last replied. In a review round, the Builder fixes, declines or asks in each thread, and sees only the comments of people with write access; the run pushes what changed, then replies in each thread, naming the run and the round, and never resolves one. A reply gitleaks finds a secret in is not posted: the run stops for you to take it out of that thread's answer in the round's report (`watch-fix-<n>.md` in the run's directory) and resume. A writer's later comment in a thread makes it count again. A round that asks in a thread notifies you (`Builder asks in 2 review threads of <pull request URL>`), and `list`, `show` and the app say "waiting on your answer in 2 review threads" until you answer or resolve them. Review rounds come after a conflict and a failing check, and count toward `--max-watch-fixes`. A workflow with `answer_reviews = true` answers without the flag. See [Watching the pull request](docs/design.md#watching-the-pull-request). |
| `--no-answer-reviews` | `run` and `drain`: don't answer review threads even if the workflow's `answer_reviews` says to. `resume`: stop answering them; a review round not yet pushed is given up, one pushed still posts its replies. |
| `--review-bot LOGIN` | `run`, `drain` and `resume`: for a run that answers reviews, also answer threads the bot `LOGIN` opened that the run has not yet replied in, as if a writer had, though a bot has no write access. Bots count only when named. Only the bot's comment that opens the thread counts: its replies, to anyone, itself and the run included, do not, since whoever it answers may have asked for it. Even so, name only bots that comment of their own accord, such as a code reviewer, never one that people without write access can make comment, such as `github-actions` running a fork's `pull_request_target` workflow, or a reviewer bot that takes commands from anyone who mentions it (CodeRabbit's chat commands, unless its settings limit them to members): what such a bot opens a thread with reaches the Builder as a writer's comment would. One gap is known: if someone deletes the comment a named bot replied to, the bot's reply may pass for the thread's opener, depending on what GitHub keeps of the reply, which is unverified ([TODO.md](TODO.md)). `LOGIN` is the app's slug, as GitHub's GraphQL API gives a bot's login: `copilot-pull-request-reviewer` for Copilot's code review, `coderabbitai` for CodeRabbit. A trailing `[bot]`, as GitHub's pages and REST API show it (`coderabbitai[bot]`), may be given or left off. Only a bot account matches, never a user who took the same login. Repeatable; given, it replaces the workflow's `review_bots`, and for `resume` the list the run saved. |
| `--no-watch-pr` | `run` and `drain`: don't watch the pull request even if the workflow's `watch_pr` says to. `resume`: stop watching; a run in its watch ends done. |
| `--worktree` | `run` and `drain`: work in the run's own git worktree; see [Worktree runs](#worktree-runs). |
| `--quality-gate local` | `run`, `drain` and `resume`: after each Builder turn, run the quality gate on a checkout of the change: the octoflow-gate release the base pins in `ci/gate.pin`, cached in `~/.cache/octoflow/gate/`. It runs the project's tests as you, with no sandbox. `local` is the only value; Jenkins job names, accepted before 0.72.0, are refused. |
| `--no-quality-gate` | `resume` only: turn the run's quality gate off for good. |
| `--max-quality-rounds N` | With the gate: quality rounds per review round before the Reviewer gets the change anyway (default 3). |
| `--force` | `resume` only: take over a run that still looks alive. |
| `--dry-run` | `prune`, `drain`, `close` and `forget`: print what would happen and change nothing. |
| `--all` | `close`: every finished, failed and stale run; a running one, the desktop app's too, is skipped. `forget`: every closed run. |
| `--json`, `--pr-state` | `list` only: print the runs as one JSON document, and with `--pr-state` ask `gh` for each pull request's state. |
| `--setup-gate`, `--pin-gate VERSION` | `doctor` only: write the local gate's starter files into the project, and with `--pin-gate` a `ci/gate.pin`; see [Requirements](#requirements). |

A run saves its settings. `resume` takes the same flags as `run` except `--worktree`, `--workflow`, `--workflow-file`
and `--spec`, and a flag given to `resume` overrides the saved value; its `--no-pr` pushes the branch, unlike `run`'s.
Turning the quality gate on or off on `resume` has
[its own rules](docs/quality-gate.md#turning-the-gate-on-or-off-on-resume).

### Harnesses

A role's harness is herdr's `--kind` for its agent. `--role-agent` wins over `--agent`, which wins over the role's
`agent` in the workflow file; the default is `claude`. Model names are passed through unchanged, so give each role a
model its harness knows. opencode's interactive interface takes no `--model`, so its pane's shell exports the model
in `OPENCODE_CONFIG_CONTENT` before starting it with `--standalone`; that is why herdr's panes need a shell that
takes `export NAME='value'`, which `doctor` checks ([Requirements](#requirements)).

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

#### Unattended runs

Without `--permission-mode`, each agent starts in its harness's configured default. Claude Code's `default` and
`acceptEdits` both stop for any shell command that is neither read-only nor allowed in its settings, so a Builder
running the tests waits until someone answers in its pane; the run says the role "needs your answer" and continues
once answered. For a run nobody watches, give claude `--permission-mode auto`, which lets Claude Code's classifier
approve each action, or `bypassPermissions`, which approves everything and belongs on a sandbox or throwaway
machine. The table above shows what the other harnesses get; pi and opencode get nothing, so configure them
directly.

### Exit status

| Status | Meaning |
|---|---|
| `0` | Approved, or `FINISHED` for a workflow without a verdict step. |
| `3` | Changes still requested after the last round, or `QUALITY_GATE_FAILED` for a workflow without a verdict step. The pull request is a draft. |
| `4` | Approved or finished, but the pull request conflicts with its base branch, so it is a draft. |
| `5` | `drain`: the specs and tickets left wait on blockers that are not `done` or `resolved`, were deleted or emptied while it ran, or became ready while it ran with an earlier run on their `Run:` line, which the next drain reads. `refresh`: a pull request still conflicts, or GitHub has not yet computed whether it does. |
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
   branch checked out.
2. **Spec Collector.** A notification tells you it is waiting. Answer its questions in its pane; once you approve
   the spec, it writes `spec.md`. With `--spec`, there is no interview.
3. **Builder.** The run fast-forwards the base branch again and creates `orchestrator/<spec title>-<id>` from it.
   The Builder implements the spec, verifies it, and writes `build-N.md` without committing. If it needs a
   decision from you, it writes `BLOCKED: <question>` instead, and the run notifies you and waits for your answer
   in its pane ([When the orchestrator needs you](docs/design.md#when-the-orchestrator-needs-you)).
4. **Quality gate**, with `--quality-gate local`. The gate checks a snapshot of the working tree on the project's
   machine, with nothing pushed; it never checks a snapshot that holds a secret. If the gate fails, the Builder
   fixes its findings, up to `--max-quality-rounds` times; then the Reviewer gets the change either way and is told
   whether the gate passed. See [quality gate](docs/quality-gate.md).
5. **Reviewer.** A fresh session checks the change against the spec and writes `review-N.md`, which starts with
   `VERDICT: APPROVE` or `VERDICT: CHANGES_REQUESTED`; requested changes go back to the Builder.
6. **Pull request.** The run commits the change as one commit, merges in the base branch if it moved on, and opens
   a pull request with `gh`. The pull request is a draft if changes were still requested after the last round, or
   if the merge conflicts; then resolve the conflict and run `refresh`
   ([Refreshing a conflicted pull request](docs/design.md#refreshing-a-conflicted-pull-request)). The workspace
   closes, and the branch stays until a later run or `prune` deletes it
   ([Deleting run branches](docs/design.md#deleting-run-branches)). An approved run whose changes are all in files
   git ignores opens no pull request: it checks out the base branch again and deletes its branch. A `--worktree` run
   keeps its worktree, detached, if it holds any file besides the engine's own (ignored files included), and
   removes it otherwise. Its summary, `show`, `list --json`'s `nothing_to_publish` and the app's run view say there
   was nothing to publish.
7. **Summary.** When the run ends, it writes `summary.md`, which the pull request also gets: the outcome, the pull
   request, each role's harness and model, and a table of turns with their durations. A finished run also writes
   `metrics.json`, which `metrics` prints
   ([Turn timings and the summary](docs/design.md#turn-timings-and-the-summary)).

Everything a run writes stays in `<project>/.octoflow-ai/runs/<run-id>/`, which git ignores, until `forget` deletes
it. Runs in one checkout share its working tree, so a run refuses to start or resume while another run there is
`running`; to run in parallel, use `--worktree` or a clone per run. Engines before 0.89.0 used `.orchestrator/`
instead; the first command (or `serve`) that finds one moves it to `.octoflow-ai/`, worktrees included, once every
run there is closed. Until then it refuses and moves nothing: finish and `close` those runs with the older engine
first.

A failed run, and a `--no-pr` run, keeps its workspace open and stays on its branch; a run that fails before it launched
an agent closes its workspace, which has only empty panes. `resume` continues a stopped run from where `state.json` says
([Resuming a run](docs/design.md#resuming-a-run)). `close` cleans up a run you are done with, including the local refs
that keep its locked files, and `close --all` does so for every run that is not running
([Closing a run](docs/design.md#closing-a-run)). `forget` then deletes a closed run's directory, keeping its line in
`metrics`. `list` marks a run `stale` after ten minutes without a heartbeat, unless its orchestrator is still running on this
machine ([Stale runs](docs/design.md#stale-runs)).

See also [design decisions](docs/design.md), [architecture](docs/architecture.md), [roadmap](docs/roadmap.md)
and [quality gate](docs/quality-gate.md).

### Worktree runs

A `--worktree` run works in `.octoflow-ai/worktrees/<key>`, checked out from `origin`'s version of the project's
branch, so your checkout need not be clean and stays yours to use. The worktree holds only what git tracks:
untracked and ignored files, such as a `.venv`, are not in it, though Claude Code still reads the project's
`CLAUDE.md` from the parent directory. The handoff files stay in the project's run directory. agy, claude and codex
get access to it through a flag, opencode through a `permission.external_directory` rule in its
`OPENCODE_CONFIG_CONTENT`; pi never asks before a write, so it needs nothing.

The worktree is removed once the pull request is open, or the branch pushed by `resume --no-pr`. A failed or `--no-pr`
run keeps its worktree, whose path `show` prints. `close` removes a failed run's worktree, discarding its changes, but
keeps a finished `--no-pr` run's, which holds the change. A `--worktree` run whose worktree is gone can be resumed only
if its pull request is already open or its branch was pushed by `resume --no-pr`.

If the worktree could not be removed because it had changes, it stays, with the run's branch checked out. Once the pull
request is merged, or has been closed for 14 days, `prune` removes it, if it is under `.octoflow-ai/worktrees/` and it
has no uncommitted changes, still has the run's branch checked out, and is at or behind the pull request's head commit,
and then deletes the branch. Ignored files, such as a hand-made `.env`, go with it, as with `close`. Otherwise `prune`
keeps both and says why. It also cleans up a worktree whose directory you deleted by hand (`git worktree prune`), which
would otherwise keep its branch.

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
  status alone. It reads only the first word, so a note may follow: `ready-for-agent (reviewed)`.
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
dirty the tree. [Draining specs](docs/design.md#draining-specs) covers the order of a drain's steps and how it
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
keeps `proof_command` and the diff budget (`max_files`, `max_lines`; see [quality gate](docs/quality-gate.md)) as
the file set them without editing them, and drops `proof_command` while no step loops back. It asks before
rewriting a hand-written file. [Workflows](docs/architecture.md#workflows) has the full rules.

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
| `REVIEW_FIX_PROMPT.md`, `RETRY_REVIEW_PROMPT.md` | to the Builder in a review round of the watch (`--answer-reviews`), and after a report of one that left a thread without an answer |
| `QUALITY_FOLLOWS_NOTE.md`, `QUALITY_FOLLOWS_NO_LIMIT_NOTE.md` | at the end of every prompt of the quality-gated step in a run with the gate, saying the gate follows: the first, with the turn's `--timeout`, for a turn with a time limit, the second for one without (a human-paced step, or any under `--timeout 0`) |
| `QUALITY_PASSED_NOTE.md`, `QUALITY_UNRESOLVED_NOTE.md`, `QUALITY_STUCK_NOTE.md`, `QUALITY_OFF_NOTE.md` | at the end of the verdict step's prompt, on how the quality gate ended |
| `LOCKED_NOTE.md`, `PROOFS_NOTE.md`, `CARRIED_PROOFS_NOTE.md` | on restored locked files, and on the Reviewer's failing proofs |
| `BLOCKED_NOTE.md`, `BLOCKED_PROMPT.md` | at the end of every prompt of a step that can block, and once its report asked the human |
| `WAITING_NOTE.md` | after `BLOCKED_NOTE`, on how the agent reports a wait on something outside the run (`{waiting_path}`); a file replaces its text, but the paragraph is always sent |
| `CONTINUE_PROMPT.md`, `RETRY_VERDICT_PROMPT.md` | to a session restarted mid-turn, and after a review without a verdict line |

`workflows` lists the prompt files in effect. A bad file stops `run` or `drain` before any agent starts; see
[Prompt files](docs/design.md#prompt-files).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this
project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms
or conditions.

The binaries and the desktop app contain Rust crates under their own licenses. Each release includes their texts as
`octoflow-third-party-licenses.html`, and the desktop app has the same file among its resources as
`THIRD-PARTY-LICENSES.html`. `packaging/build-binary.sh` generates it with
[cargo-about](https://github.com/EmbarkStudios/cargo-about); `packaging/about.toml` lists the allowed licenses, and
a dependency under any other fails the build. The desktop app's window also contains npm packages, whose license
texts each release includes as `octoflow-desktop-npm-licenses.html` and the app as `THIRD-PARTY-LICENSES-NPM.html`;
`packaging/build-desktop.sh` generates it from `ui/package-lock.json` with the same allowed list.
