Level: minor

A pull request's title and description are scanned for secrets before they are posted, as a push and a reply to a review
already were. The description quotes the agents' handoff files, so a token an agent copied from a log into its report
could be published there. With a finding, the run stops with the branch pushed and no pull request opened, naming the
files to take the secret out of; `resume` then opens it. `refresh` scans a description the same way before it edits it.

The scan of such a text, replies included, no longer misses a secret in a long text or passes over a text that starts
like a binary file, such as "SQLite …".

A run that pushes or is gated now needs gitleaks 8.24 or later, and says so at its start: an older one does not show when
it read only part of a text.

The desktop app lists the reports of a run's secret scans (`leaks-publish.json` and the like) with the orchestrator's
files, no longer among the handoff files.
