Level: patch

- A run whose agent exits in its startup dialog, as when you refuse Claude Code's question whether to trust the folder,
  stops with `the Builder exited before it took a prompt; see pane …, and resume to start it again`, instead of saying
  the agent is working and then failing with `herdr agent_not_ready: …`.
- `list` prints a task of several lines on one line under its run, instead of breaking the list up.
- `serve` refuses an empty `cwd` parameter on every endpoint that takes one, as `/setup` did, instead of reading the
  project in the directory it was started in.
