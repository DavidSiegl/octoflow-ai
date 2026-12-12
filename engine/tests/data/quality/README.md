# The gate's golden reports

The `golden/` files of the octoflow-gate 0.26.1 release, the one `ci/gate.pin` names
(`octoflow-gate-0.26.1.tar.gz`, sha256 `cdc84a93b179316012af8cf66ee4efa51ebf91cebbd7eb832dbf4721f7fc0b85`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
