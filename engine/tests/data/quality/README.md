# The gate's golden reports

The `golden/` files of the octoflow-gate 0.33.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.33.0.tar.gz`, sha256 `39f7be6e7096c20d1ed0b761f489bbb57f0d3f95dcb369cc4dce3b71d65185ae`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
