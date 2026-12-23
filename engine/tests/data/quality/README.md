# The gate's golden reports

The `golden/` files of the octoflow-gate 0.31.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.31.0.tar.gz`, sha256 `9c41a7c8734c98e43575206e6536984f5e9f5c50e7e0e9559aaca2d90957b708`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
