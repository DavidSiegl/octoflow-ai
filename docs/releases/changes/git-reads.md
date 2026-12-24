Level: patch

- A `--no-pr` run with the local quality gate now takes `ci/gate.pin`, `gate.toml`, `pyproject.toml`, `.gitleaks.toml`
  and `.gitleaksignore` from the commit that was checked out when you started it, also after a resume. Commits made
  since, during the interview or before a resume, are judged as part of the change by the gate, the Reviewer and the
  secret scan; a change to any of those files applies to runs you start later. Commits you made before starting the run
  count as before: their settings apply, and they are not part of the change. The same holds for a `--no-pr` run whose
  gate `resume --quality-gate local` turns on.
- When the checkout no longer holds that commit after the interview, as after a `git reset`, such a run stops before
  the Builder starts, names the commit and says how to go on.
