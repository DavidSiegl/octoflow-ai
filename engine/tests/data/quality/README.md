# The gate's golden reports

The `golden/` files of the octoflow-gate 0.29.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.29.0.tar.gz`, sha256 `9d6feb3078f4c7feda93ba847fa7025bbf7478ea7495f6365d889de22e8537f3`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
