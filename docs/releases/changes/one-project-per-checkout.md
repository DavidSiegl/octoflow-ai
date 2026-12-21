Level: minor

- A project is now a whole git checkout: `--cwd`, or the current directory, below its top level names the same project
  as the top level, where its runs are kept and its agents start. Before, each directory was a project of its own, so
  two runs could edit one checkout at once without either being refused, and neither showed in the other's `list`. A
  directory below the top level that already holds runs stays a project of its own until they are forgotten: `list`,
  `resume`, `close`, `prune` and the others work on those runs there and say so, while `run` and `drain` refuse to
  start new ones there and name the top level to give as `--cwd`. A run is refused while one in any such directory of
  the checkout is live.
- `drain` holds a spec for you, by name and with exit status `1`, when its header has no `Status:` line or one it does
  not know, such as `Ready-For-Agent`, as it does a ticket. Before, it passed over the spec without a word.
- `drain --dry-run` also names each ready spec and ticket that waits, and what it waits on.
- A workflow file with a step whose `prompt` is blank is refused.
- Codex roles start with `--permission-mode plan`, and in a folder you have not told Codex to trust: Codex 0.179.0 exits
  there on the `--add-dir` that a `--worktree` run passed, so in those modes the run's directory is now granted
  by its config (`sandbox_workspace_write.writable_roots`, in place of any your own config lists).
- An agent that does not come up in time is reported with the pane that shows why.
