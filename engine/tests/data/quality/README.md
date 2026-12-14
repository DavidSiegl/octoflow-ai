# The gate's golden reports

The `golden/` files of the octoflow-gate 0.27.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.27.0.tar.gz`, sha256 `e3e1579c50f800ff6565e5a72847c8b106683fe57341c835a62081e5413321df`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
