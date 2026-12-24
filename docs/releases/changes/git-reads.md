Level: patch

- The engine and its agents now read every commit as it was made: replacements of `git replace` no longer count in the
  git that the engine, its agents, gitleaks, the local quality gate and a worktree's setup command run, on this machine
  or the project's. So an agent reviews the same change as the engine judges and pushes. A project that uses
  replacements on purpose is read as it was committed. The secret scan does not go by `.git/info/grafts` either.
- For this, a run in herdr has the shell of each agent's pane export `GIT_NO_REPLACE_OBJECTS` before the agent starts,
  whatever its harness. As `doctor` already asks, that shell must be a POSIX shell or fish.
- The secret scan of a push, or of a quality round's snapshot, now checks that gitleaks read everything the commits
  add, and stops the run with an error when it did not, as when its git fails or prints a warning. The scan runs git
  without colours, traces (`GIT_TRACE` and the like) and warnings about ambiguous names, and each change is shown in one
  form, whatever your settings; what git treats as binary is still not scanned.
- A run's push sends the run's branch alone, also where git's `push.followTags` is set, and `prune`'s deletion of a
  branch on origin sends no tag either.
