# The gate's golden reports

The `golden/` files of the octoflow-gate 0.27.2 release, the one `ci/gate.pin` names
(`octoflow-gate-0.27.2.tar.gz`, sha256 `6c24ca083ef7530a548f960a3ac14a5d25c81384aa3aec57775a378fca17ee9a`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
