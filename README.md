<p align="center"><img src="docs/logo.svg" alt="An octopus holding a terminal, a robot and a chat bubble" width="200"></p>

<!-- The platforms badge repeats the platforms a release ships for, as "Install" and "Desktop app" list them:
     a change to one changes all three. -->
<p align="center">
  <a href="https://github.com/DavidSiegl/octoflow-ai/releases/latest"><img src="https://img.shields.io/github/v/release/DavidSiegl/octoflow-ai" alt="Latest release"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/releases"><img src="https://img.shields.io/github/downloads/DavidSiegl/octoflow-ai/total?label=asset%20downloads" alt="Downloads of all release assets"></a>
  <a href="#install"><img src="https://img.shields.io/badge/platforms-Linux%20x86__64%20%7C%20macOS%20arm64-informational" alt="Platforms: Linux x86_64, macOS arm64"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/built%20with-Rust-B7410E?logo=rust&logoColor=white" alt="Built with Rust"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/actions/workflows/macos-binary.yml"><img src="https://img.shields.io/github/actions/workflow/status/DavidSiegl/octoflow-ai/macos-binary.yml?label=macOS%20binary" alt="macOS binary build"></a>
  <a href="https://github.com/DavidSiegl/octoflow-ai/commits/main"><img src="https://img.shields.io/github/last-commit/DavidSiegl/octoflow-ai" alt="Last commit"></a>
  <a href="https://ko-fi.com/davidsiegl"><img src="https://img.shields.io/badge/Ko--fi-support%20me-FF5E5B?logo=kofi&logoColor=white" alt="Support me on Ko-fi"></a>
</p>

# Octoflow AI

A coding agent that reviews its own change uses the same reasoning that wrote it, so it misses its own mistakes.
Octoflow AI splits the work across separate agent sessions: one writes the spec, one builds, and a third reviews
the change from a fresh context and sends it back until it approves or the rounds run out. Either way you get a pull
request, as a draft if the Reviewer still wants changes. The default workflow:

```text
Spec Collector ──spec.md──▶ Builder ──build-N.md──▶ Reviewer ──review-N.md──▶ APPROVE ──▶ pull request
                               ▲                                   │
                               └──────── CHANGES_REQUESTED ────────┘
```

- **Any agent for any role:** Antigravity CLI (`agy`), Claude Code (`claude`, the default), Codex (`codex`), opencode
  or pi, in any mix, so a different model can review the change than the one that wrote it.
- **Every role in view:** each role runs as an interactive session in its own [herdr](https://herdr.dev) pane, on this
  machine or another one, so you can watch or step into any of them. The [desktop app](docs/desktop-app.md) does the
  same without herdr.
- **A quality gate before review:** with `--quality-gate local`, the project's linters, tests and coverage of new code
  check the change, and the Builder answers their findings before the Reviewer sees it
  ([quality gate](docs/quality-gate.md)).
- **Your own workflows:** built-in workflows also cover design work and refereed research, or you write your own.
  `drain` works through a directory of specs, one pull request each.

## Install

Each [release](https://github.com/DavidSiegl/octoflow-ai/releases) has a single-file executable for Linux x86_64 and
Apple Silicon macOS, each with its `.sha256`:

```bash
# Linux x86_64; on an Apple Silicon Mac, octoflow-macos-arm64 and `shasum -a 256 -c`
curl -fLO https://github.com/DavidSiegl/octoflow-ai/releases/latest/download/octoflow-linux-x86_64
curl -fLO https://github.com/DavidSiegl/octoflow-ai/releases/latest/download/octoflow-linux-x86_64.sha256
sha256sum -c octoflow-linux-x86_64.sha256 && chmod +x octoflow-linux-x86_64 &&
  mkdir -p ~/.local/bin && mv octoflow-linux-x86_64 ~/.local/bin/octoflow   # a directory on your PATH
```

The macOS binary is not notarized: if a browser downloaded it, run
`xattr -d com.apple.quarantine octoflow-macos-arm64` once. On other platforms, build it from a checkout with
`cargo build --release --locked -p octoflow-engine` (to `target/release/octoflow`).

### Desktop app

The desktop app shows your runs live, starts new ones, and lets you answer their agents. Each release has it as
`octoflow-desktop-linux-x86_64.deb` and `.AppImage`, and `octoflow-desktop-macos-arm64.dmg`. It contains the
orchestrator, so it also works as the CLI. [Desktop app](docs/desktop-app.md) describes it.

## Requirements

`octoflow doctor --cwd <project>` checks these and prints a fix for each one missing.

- The CLI of each harness a run uses, on `PATH`: `claude` by default. Each must be able to start in the project
  without asking first; Claude Code asks once per folder whether to trust it.
- For the CLI, [herdr](https://herdr.dev) 0.9+ with the integration of each harness
  (`herdr integration install claude`). The desktop app needs no herdr.
- To open a pull request: a checkout whose `origin` is a GitHub repository you can push to,
  [`gh`](https://cli.github.com) logged in, and [gitleaks](https://github.com/gitleaks/gitleaks#installing) 8.19+ with
  git 2.36+, which scan every push for secrets.
- For `--quality-gate local`: a Linux x86_64 machine and the tools the project's `gate.toml` runs.
  `octoflow doctor --cwd <project> --setup-gate` writes a starter `gate.toml`.

[Requirements in detail](docs/usage.md#requirements-in-detail) covers the rest, such as remote machines over SSH.

## Usage

```bash
octoflow run "add a token-bucket rate limiter to the API client"   # interview, build, review, pull request
octoflow run --spec docs/specs/rate-limiter.md                     # skip the interview
octoflow run --issue 123                                           # take the task from a GitHub issue
octoflow run --worktree --role-agent review=codex "fix the pager"  # own worktree; Codex reviews
octoflow run --quality-gate local "add a rate limiter"             # gate each Builder turn
octoflow drain --worktree                                          # every ready spec under .scratch/
octoflow list                                                      # the project's runs
octoflow resume e292fb                                             # continue a stopped run
octoflow close --all --dry-run                                     # preview cleaning up finished runs
```

A run asks you for the spec in the Spec Collector's pane, then needs you only when an agent is blocked or the run ends.
`octoflow <command> --help` lists every flag. [Using octoflow](docs/usage.md) is the full reference: every flag, exit
statuses, how a run works, draining specs, [your own workflows](docs/usage.md#your-own-workflows) and prompt files.

Further reading: [design decisions](docs/design.md), [architecture](docs/architecture.md),
[roadmap](docs/roadmap.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT), at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this
project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms
or conditions. Each release includes the licenses of the crates and npm packages it bundles.
