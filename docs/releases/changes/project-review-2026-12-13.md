Level: patch

- `--permission-mode acceptEdits` starts codex with `--sandbox workspace-write --ask-for-approval on-request`, what
  `--full-auto` stood for: codex-cli 0.160.1 refuses `--full-auto`, so such a run could not start codex.
- `doctor` starts each harness CLI it finds with every set of permission and resume flags a run may pass it, plus
  `--version`, and reports one the harness refuses, naming the command and its error, so a flag an upstream release
  renames shows before a run's first turn.
