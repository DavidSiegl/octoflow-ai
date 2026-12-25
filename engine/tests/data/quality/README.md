# The gate's golden reports

The `golden/` files of the octoflow-gate 0.32.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.32.0.tar.gz`, sha256 `cf56670ed6236393ee8ba57aebedfc75f30577940f47ea177d2baed857229f67`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
