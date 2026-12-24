Level: patch

- The engine now reads every commit as it was made: replacements of `git replace` and a clone's `.git/info/grafts` no
  longer count in the git that the engine, gitleaks, the local quality gate and a worktree's setup command run, on this
  machine or the project's. A project that uses either on purpose, such as grafted history, is read as it was committed.
- The secret scan of a push, or of a quality round's snapshot, now checks that gitleaks read everything the commits
  add, and stops the run with an error when it did not, as when its git fails or prints a warning. The scan runs git
  without colours, traces (`GIT_TRACE` and the like) and warnings about ambiguous names, whatever your settings.
- A run's push sends the run's branch alone, also where git's `push.followTags` is set.
