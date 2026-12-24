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
