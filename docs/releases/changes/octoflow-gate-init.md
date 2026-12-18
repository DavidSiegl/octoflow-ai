Level: minor

## Setting up the gate runs `gate init`

`octoflow doctor --setup-gate` and the desktop app's "Set up the quality gate" now run `gate init` of the
octoflow-gate release that judges the project, the one its `ci/gate.pin` names or else the built-in one, in place of
octoflow's own starter. The release is fetched and checked against its sha256 as a gated run does. Its starter
`gate.toml` has only keys that release reads: each `[[test]]` writes the JUnit and coverage reports the gate judges,
pytest's has `pytest = true`, and a uv project gets `python = ".venv/bin/python"`. For Rust it also writes
`.config/nextest.toml`, which doctor lists with the rest. With `--pin-gate`, the pin is written first, as before. A pin,
given or already there, must now name 0.28.0 or later, the first release with `gate init`; setup refuses an older one
before writing anything. If the release cannot be downloaded or does not match its sha256, nothing is written. If init
fails, the error names the release and quotes what init said.

## The quality gate is octoflow-gate 0.28.0

The octoflow-gate release this octoflow is built with is 0.28.0, in place of 0.27.2. It judges a project whose
`ci/gate.pin` is missing; a project that pins a release of its own, as `doctor --setup-gate --pin-gate` does, keeps it.
What the gate changed: the release notes from [0.27.3](https://github.com/DavidSiegl/octoflow-gate/releases/tag/v0.27.3)
to [0.28.0](https://github.com/DavidSiegl/octoflow-gate/releases/tag/v0.28.0).
