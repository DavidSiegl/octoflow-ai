Level: minor

- A project can name a command that prepares each new worktree, such as `npm ci`, in a tracked `octoflow.toml`:
  `setup = "npm ci"` under `[worktree]`. The engine runs it in every worktree it makes for a run, before an agent
  starts there, on the machine the run works on. A command that fails, leaves a change git would commit or takes longer
  than 30 minutes fails the run, with the end of its output; `resume` runs it again. The command runs as you, without a
  sandbox, and is read from the base branch, so whoever can merge there decides it. See "Preparing a worktree" in
  `docs/usage.md`.
