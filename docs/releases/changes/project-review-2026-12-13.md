Level: patch

- `--permission-mode acceptEdits` starts codex with `--sandbox workspace-write --ask-for-approval on-request`, what
  `--full-auto` stood for: codex-cli 0.160.1 refuses `--full-auto`, so such a run could not start codex.
- For a harness whose CLI refuses an unknown flag beside `--version` (codex today), `doctor` starts it with the flags
  of each permission mode octoflow maps for it, fresh and resumed, plus `--version`, and reports a set it refuses,
  naming the command and its error, so a flag an upstream release renames shows before a run's first turn.
