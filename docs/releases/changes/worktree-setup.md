Level: minor

- A project can name a command that prepares each new worktree, such as `npm ci`, in a tracked `octoflow.toml`:
  `setup = "npm ci"` under `[worktree]`. The engine runs it in every worktree it makes for a run, before an agent
  starts there, on the machine the run works on, and again when the base branch moved on during the interview of a
  run that opens a pull request, when it also meets the ignored files the interview left there. A command that fails,
  leaves a change git would commit or takes longer than 30 minutes fails the run, with the end of its output; `resume`
  runs it again. The command runs as you, without a sandbox, and is read from the base branch, so whoever can merge
  there decides it. For a fix `--watch-pr` makes, it runs on the pull request's branch: what it executes from there,
  such as install scripts, is that branch's unreviewed code. See "Preparing a worktree" in `docs/usage.md`.
- A project can have ignored files, such as `.env`, copied into each new worktree: a tracked `.worktreeinclude` lists
  them by patterns in `.gitignore` syntax, and the engine copies those of your checkout before the setup command runs,
  with their modes. Only files git ignores are copied, and no symbolic link. The run's agents can read what is copied.
  See "Copying ignored files" in `docs/usage.md`.
- The engine names `origin`'s branches by their full ref names when it fetches them, and by commit from then on, so a
  tag or a local branch of the same name is never taken for one.
- A Ctrl-C that comes just as the local quality gate is being started no longer leaves it running.
