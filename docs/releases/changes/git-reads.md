Level: patch

- A `--no-pr` run with the local quality gate now takes `ci/gate.pin`, `gate.toml`, `pyproject.toml`, `.gitleaks.toml`
  and `.gitleaksignore` from the commit it was first started at, also after a resume: the one checked out in your
  checkout then, or with `--worktree` the one of `origin`'s base branch that its worktree was made at. Commits made
  since where the run works, during the interview or before a resume, are judged as part of the change by the gate, the
  Reviewer and the secret scan; a change to any of those files applies to runs you start later. For a run in your
  checkout, commits you made before starting it count as before: their settings apply, and they are not part of the
  change. The same holds for a `--no-pr` run whose gate `resume --quality-gate local` turns on.
- When HEAD no longer holds that commit after the interview, as after a `git reset`, such a run stops before the
  Builder starts, names the commit and says how to go on.
- A resume of such a run that refuses uncommitted changes now says that committing them makes them part of the change
  that is judged, and that stashing them keeps them out.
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
- A run now keeps to the URLs `origin` had when it started. When its fetch or push URLs change while it runs or before a
  resume, also by git's `insteadOf` or `pushInsteadOf`, it stops before the next fetch or push, names the saved URLs and
  the present ones, and goes on with `resume` once they are set back. The user names and passwords git reads in the URLs
  are neither saved nor shown, and changing only them stops nothing. A URL with another `@`, or a `%40`, as in its path,
  or with something other than a number for its port, is not shown, and only a digest of it is saved; where it is not
  clear which part of it is the login, any change to it stops the run. A login typed where git reads none, as in
  `user:password/path`, can read as a host and is then shown. `doctor`, and the refusal of a run whose `origin` is not
  on GitHub, show `origin`'s URL the same way, now without an ssh user name too. A run started by an earlier release
  takes the URLs of its next resume.
- A run in your checkout stops before the Builder starts when the base branch no longer holds the commit just fetched
  from `origin`, as when something else moved it meanwhile, and names both commits.
- After a Ctrl-C while git makes a run's worktree anew, the run's saved state names the commit that worktree is at.
- The engine's own commands, and the agents it starts itself, no longer get git's variables for a repository from the
  environment you start it in: `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_SHALLOW_FILE` and the others of `git
  rev-parse --local-env-vars`, but for `GIT_CONFIG_PARAMETERS` and `GIT_CONFIG_COUNT`; nor `GIT_TEST_COMMIT_GRAPH`. They
  work on the repository in the project's directory, so a project whose repository only `GIT_DIR` names is not found. A
  shallow clone is read as before.
- A run's push sends the run's branch alone, also where git's `push.followTags` is set, and `prune`'s deletion of a
  branch on origin sends no tag either.
