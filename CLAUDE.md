## Releases

A build of `main` releases a version it derives from the change files merged since the last release
(`ci/next-version.sh`; Jenkinsfile, Release stage): the highest release `main` contains, raised by the highest level
among them, as GitHub release `v<version>`. A change reaches users only if its pull request adds a change file.

- A pull request that changes what reaches users (the engine, the desktop app, packaging: any path `ci/change-file.sh`
  does not exempt) adds one change file, `docs/releases/changes/<branch>.md`, each character of the branch's name
  other than an ASCII letter, a digit, `.`, `_` and `-` made `-`. Its first line is `Level: patch`, `Level: minor` or
  `Level: major`; then come a blank line and the release note in Markdown, which may be empty. Jenkins's Version
  stage fails it without one, with two, or with an invalid level.
- A released file's name is never used again, and a change file already on `main` is never edited or removed: the
  files stay after their release, so a change to one is never released, and the Version stage refuses it. A branch
  whose name was used before names its file differently, e.g. with a `-2`. A gate-pin raise
  (`.github/workflows/raise-gate-pin.yml`, always from branch `gate-pin-raise`) names its file after the release it pins
  instead, `gate-pin-raise-<version>.md`, since its branch name is the same every time (`docs/quality-gate.md`).
- Every spec for a change that reaches users lists, as an acceptance criterion, its change file and level: `patch`
  for a fix, `minor` for a new feature or flag, `major` for a change that breaks existing flags, exit codes or saved
  run state.
- While the version is 0.x, a breaking change is `minor`, not `major`: `major` would make it 1.0.0, which is a
  deliberate release decision, not a side effect of a change.
- Changes only to docs, tests, CI or repository tooling need no change file (`ci/change-file.sh` lists which paths
  count as such).
- `engine/Cargo.toml`'s `[package] version` stays `0.0.0`, so a dev build is never taken for a release; a release
  build stamps the release's into its own workspace (`ci/stamp-version.sh`) and commits nothing. The Version stage
  fails a pull request that changes it. `pyproject.toml` has no version: it holds only the quality gate's toolchain.
- Don't create tags or releases by hand; Jenkins does that after the merge. Open pull requests don't wait for each
  other: each names its own change file, and the Version stage refuses a name another pull request merged first.

## Formatting

Format Rust with `cargo fmt --all` (its settings: `rustfmt.toml`) after each change, rather than wrapping it by hand:
`ci/rustfmt.sh`, a `[[test]]` of `gate.toml` and a step of Jenkins's Test stage, fails a change it would reformat.
Run `git config blame.ignoreRevsFile .git-blame-ignore-revs` once per clone so `git blame` skips the reformat.

@docs/agents/README.md
