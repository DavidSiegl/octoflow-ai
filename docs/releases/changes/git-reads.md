Level: patch

- The engine and its agents now read every commit as it was made: replacements of `git replace` no longer count in
  the git that the engine, its agents, gitleaks, the local quality gate and a worktree's setup command run, on this
  machine or the project's. So an agent reviews the same change as the engine judges and pushes. A project that uses
  replacements on purpose is read as it was committed. The engine's own git commands, the push and the secret scan
  among them, go by neither `.git/info/grafts` nor the clone's commit-graph and bitmaps, and only its fetches start
  a gc. A git hook of yours that itself runs `git gc` during the engine's commit, merge or push can delete history
  that only `.git/info/grafts` keeps.
- For this, a run in herdr has the shell of each agent's pane export `GIT_NO_REPLACE_OBJECTS` before the agent starts,
  whatever its harness. As `doctor` already asks, that shell must be a POSIX shell or fish.
- The secret scan of a push, or of a quality round's snapshot, now checks that gitleaks read everything the commits
  add, and stops the run with an error when it did not, as when its git fails or prints a warning. The scan reads
  the commits by git's defaults, whatever your git settings, attribute files and environment say. So
  `core.bigFileThreshold` and `-diff` no longer keep a file out of it. What git treats as binary by its content, or
  for being larger than 512 MiB, is still not scanned.
- A run's push sends the run's branch alone, also where git's `push.followTags` is set, and `prune`'s deletion of a
  branch on origin sends no tag either.
