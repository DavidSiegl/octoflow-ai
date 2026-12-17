Level: minor

- A run that is to open a pull request checks before it starts that `gh` finds a GitHub repository at `origin`, and
  refuses to start otherwise, naming `origin` and `--no-pr`, instead of failing at the end, after the whole build and
  review; `doctor --cwd DIR` warns of the same. `resume` takes `--no-pr`, which ends the run with its branch pushed and
  no pull request, so a run that failed at opening one can still finish.
- `run` refuses a task that is empty or only whitespace, instead of starting agents with nothing to build.
- `drain` no longer passes over a ticket whose `Status:` line is missing or holds no status it knows: the ticket's spec
  is held for you, with each such ticket and the reason named, and `drain` and `drain --dry-run` exit `1`. A spec or
  ticket that turns `ready-for-agent` while `drain` runs but has an earlier run on its `Run:` line is left for the next
  `drain`, which exits `5`, rather than started over that run.
- `run --worktree` works with an `origin` whose URL is a relative path, such as `../origin.git`: its fetches and its
  push take the path from your checkout, as an in-place run's do.
- Errors name the command that failed and its directory (`gh pr create … (in DIR) failed: …`), not the `sh -c` script
  octoflow runs it through, and a `--cwd` that is missing or is a file is `--cwd DIR: no such directory` or
  `--cwd DIR: not a directory`.
- `run`, `drain` and `resume` refuse a blank `--review-bot`, instead of saving a bot with no name.
- `list` and the first line of `show` print an outcome of several lines, such as git's errors, on one line that ends in
  the run's `[… workflow]`; `show` prints such an error whole below.
- `show`, `close`, `forget`, `resume` and `refresh` refuse a blank RUN as a usage error, instead of looking it up.
- A flag value refused after parsing, such as `run --max-rounds 0`, shows the usage of its own command instead of
  `Usage: octoflow <COMMAND>`.
- `--quality-gate` with any value but `local` says that the gate is unknown and `local` the only one, so a typo no
  longer reads as the name of a Jenkins job.
- A run that fails before it launched an agent closes its herdr workspace, which has only empty panes. One stopped with
  Ctrl-C keeps it, and so does a `resume` typed in that workspace.
- `workflows default` starts at its first section, without a blank line before it.
- `drain` holds tickets that block each other in a cycle for you, naming the cycle, runs the rest and exits `1`, instead
  of running nothing. A cycle that has a spec in it still stops it before any run.
