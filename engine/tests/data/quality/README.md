# The gate's golden reports

The `golden/` files of the octoflow-gate 0.25.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.25.0.tar.gz`, sha256 `867e3348552db1c7ae8f376b74f697a09991cb98bdaffa00119a5ddff2cdb811`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
