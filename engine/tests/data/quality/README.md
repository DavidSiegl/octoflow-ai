# The gate's golden reports

The `golden/` files of the octoflow-gate 0.18.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.18.0.tar.gz`, sha256 `309d706b69a54c3e11d5724bcc2f65fc843a26a762002a87f2bf35d24744301e`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
