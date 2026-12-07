# The gate's golden reports

The `golden/` files of the octoflow-gate 0.23.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.23.0.tar.gz`, sha256 `2d1c022d191a518c6c8649d72d72d1ad342398d77ee1aa508f832ec53b1f37b3`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
