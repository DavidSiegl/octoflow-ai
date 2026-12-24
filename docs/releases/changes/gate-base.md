Level: patch

- A run with the local quality gate that is to push its branch now takes `ci/gate.pin`, `gate.toml`, `pyproject.toml`,
  `.gitleaks.toml` and `.gitleaksignore` from the newest commit of `origin`'s base branch that your checkout holds, also
  when the checkout is ahead of `origin`. Commits you have not pushed are published with the change, so the gate, the
  Reviewer and the secret scan now see them as part of it; a change to any of those files applies once `origin` has it.
  The same holds for a run whose gate `resume --quality-gate local` turns on, which now needs to reach `origin` for
  that.
- The Reviewer is told which commits you had not pushed when the run was first started, and the checks against the spec,
  such as new dependencies, leave them out; with a commit made later among them, during the interview or after a start
  that failed, they are held against the spec like the run's own. In the fix rounds of a watched pull request the checks
  count them all. As before, a run that changes nothing opens no pull request for them, and a workflow step that locks
  files, such as `product-team`'s QA Engineer, locks only those it changed itself.
- A run stops, naming the branch, when a branch of the name it is about to create exists already, and goes on only from
  the branch it made.
