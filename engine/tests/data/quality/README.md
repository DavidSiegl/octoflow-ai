# The gate's golden reports

The `golden/` files of the octoflow-gate 0.28.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.28.0.tar.gz`, sha256 `b53dbe69bff4fd8475a3860b692039611b669b46562458c8d4c2434e583a1d52`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
