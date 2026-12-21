Level: patch

- A run whose agent exits as it starts, as when you refuse Claude Code's question whether to trust the folder or Codex
  cannot start, says that it exited (`the Builder exited before it took a prompt; see pane …, and resume to start it
  again`, or `… exited without writing …`) instead of failing with herdr's own error, such as
  `herdr agent_not_ready: …`.
- `list` prints a task of several lines on one line under its run, instead of breaking the list up.
- `serve` refuses an empty `cwd` parameter on every endpoint that takes one, as `/setup` did, instead of reading the
  project in the directory it was started in.
