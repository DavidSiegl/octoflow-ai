# Desktop app

The desktop app shows your runs live: one tab per open project, with each run's handoff files and agents. The
[README](../README.md#desktop-app) says where to download it; this page says what it does.

## What it shows

It starts new runs and closes those no longer running; in a running run, it changes nothing but what you type to its
agents. It is a Tauri 2 app in [`ui/`](../ui). Each release has it for Linux x86_64 (`octoflow-desktop-linux-x86_64.deb`
and `.AppImage`) and Apple Silicon macOS (`octoflow-desktop-macos-arm64.dmg`), each with its `.sha256`. The app contains
the orchestrator, so it needs no checkout. The macOS app is only signed ad hoc, not notarized, so like the binary, macOS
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
    after a restart or a crash too, until a run starts with it or you discard it;
  - or, with "A GitHub issue" chosen, an issue's number in place of the task (`--issue`): the run takes its task from
    that issue of the project's repository, as [`octoflow run --issue`](usage.md#flags) does. A task typed before
    stays for when you choose "A task" again;
  - the workflow, `default` unless you pick another. "Edit…" opens it in the workflow editor (see Workflows below)
    and "New…" opens a copy of `default`; when you save, the form picks up the saved workflow;
  - an agent and model for the whole run, and per role (`--role-agent`, `--role-model`), each showing greyed what
    it falls back to when empty. Switching to a workflow with the same role keeps that role's values;
  - a permission mode for every role (`--permission-mode`): `default` unless you pick `acceptEdits`, `plan` or
    `bypassPermissions`. Under `default`, every harness asks before it runs a command;
  - "No pull request" (off) and "Separate worktree" (on, so runs started side by side do not share the checkout);
  - "Quality gate" (off; `--quality-gate local`): the [local gate](quality-gate.md#the-local-gate) judges each Builder
    turn. Where the project's machine cannot run it, the box is disabled and the form says why;
  - "Watch the pull request until merged and built" (`--watch-pr` or `--no-watch-pr`; follows the workflow's `watch_pr`
    until you change it, and is off with No pull request);
  - "Answer review comments" (`--answer-reviews` or `--no-answer-reviews`; follows the workflow's `answer_reviews`
    until you change it, and is off for a run that does not watch its pull request).

  Start runs `octoflow run` in the background on this computer, with its agents as child processes speaking the [Agent
  Client Protocol](https://agentclientprotocol.com), and opens the run. The run outlives the app and logs to `run.log`
  in its run directory. If `run` refuses it before it is listed, for example because its workflow no longer loads or
  the issue is closed, the form shows the log's last lines and keeps what you entered. A run that fails its first
  checks, for example because another run holds the checkout or the quality gate cannot judge the project, opens as a
  failed run that shows why. The app does not run pi yet, and refuses opencode under `default` and `acceptEdits`, where
  opencode would not ask before running a command.
- **Clean up runs.** "Clean up runs…" above the overview previews `octoflow close --all` for each run: what it
  would close, delete or keep, the uncommitted changes a failed run's worktree would lose, and why a running run is
  skipped. A run still running is left alone, the app's own included: stop it first. "Clean up N runs" closes those
  runs, skipping any that changed since, and reports each result.
- **Delete closed runs.** "Delete closed runs…", next to "Show closed runs" while some run is
  closed, lists by task, short id and start the closed runs `octoflow forget --all` would delete, and counts those
  still waiting for `prune`. Delete removes them but keeps their metrics, and reports each result.
- **Workflows.** "Workflows…" in the top bar lists every workflow `octoflow workflows` lists, with its file and
  description, or the error of one that does not load. New starts from a copy of `default`, Duplicate from a copy of the
  selected workflow, and Edit opens its file (View for a built-in, read-only). The editor covers every key in
  [Your own workflows](usage.md#your-own-workflows) except `proof_command` and the diff budget, which you set in the
  file and a save keeps. It shows the roles as a table, the steps as a list you can add to, remove from and reorder, and
  each step's prompts next to the placeholders they may use. After each change the orchestrator checks the workflow as
  `run` would, and Save stays disabled while there is a problem. Saving over a file that changed since you opened it is
  refused (Reload reads it again). Delete asks first. A run already started keeps its own copy of the workflow.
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
  (the default), keep them running, or stop them. When asked, "Keep running" leaves them running without the app; "Stop
  all" stops each as Ctrl-C would, for Resume to continue later, and offers "Close anyway" if the server stops
  answering for a few seconds; "Don't ask again" saves the choice. Closing with unsaved workflow changes, or a task or
  issue number typed into New run, asks first, saying that the changes and the number are dropped and the task is kept
  for the next start; "Stay open" or Escape cancels. Settings also picks the theme: the system's (the default), light,
  or dark.
- **Keys.** Ctrl (Cmd on macOS) with N opens New run in the project shown, with 1 to 9 shows that project tab, with J
  shows the next run that needs you on its agent's tab (across projects, in the order the needs-you dialog counts
  them, wrapping round), with K puts you in the runs filter, and with Enter starts the run from New run. They work
  while you type in a field, but not while another dialog is open or an input method is composing. Settings lists
  them.

## As the CLI

Each desktop download also works as the CLI, with the same commands and flags; without arguments, it opens the
window:

- **AppImage:** the file itself, e.g. `./octoflow-desktop-linux-x86_64.AppImage run "..."` after `chmod +x`.
  Without FUSE (`libfuse2`) it runs only with `APPIMAGE_EXTRACT_AND_RUN=1` set or `--appimage-extract-and-run` as
  its first argument, and then leaves an extracted copy of about 340 MB per version in `$TMPDIR` (`/tmp` by
  default). Install FUSE instead, or extract it once with `--appimage-extract` and run `squashfs-root/AppRun`.
- **`.deb`:** installs the app as `/usr/bin/octoflow`, with [Tab completion](usage.md#tab-completion) for bash, zsh and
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

- **Headless machines and CI:** the plain binaries in [Install](../README.md#install), which need neither WebKit nor
  FUSE.

## Building from a checkout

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

## `serve`

For its window, the app starts a second copy of itself as `octoflow serve` and stops it when the window closes.
`serve` also works on its own: it prints one JSON line, `{"url": "http://127.0.0.1:<port>", "token": "..."}`, and
serves the project's runs on that port until Ctrl-C or SIGTERM. Through it you can read runs, answer their agents,
and start, resume and stop runs in the background on this machine. Its endpoints and security checks are in
[serve](architecture.md#serve).
