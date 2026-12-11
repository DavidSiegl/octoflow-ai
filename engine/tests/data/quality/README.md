# The gate's golden reports

The `golden/` files of the octoflow-gate 0.25.1 release, the one `ci/gate.pin` names
(`octoflow-gate-0.25.1.tar.gz`, sha256 `16114ccc18d01649d1f641f33b252ba5e2d5c1ffd50ed2dae4d9c6b459131baa`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
