# The gate's golden reports

The `golden/` files of the octoflow-gate 0.23.1 release, the one `ci/gate.pin` names
(`octoflow-gate-0.23.1.tar.gz`, sha256 `998d7e50a3de93bb969c165c6790a853b446e58bba62de0d49cc5980f45dff8e`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
