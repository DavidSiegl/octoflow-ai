# The gate's golden reports

The `golden/` files of the octoflow-gate 0.30.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.30.0.tar.gz`, sha256 `d40011b20f54e853981f32485e39f34a9882564ca82d8724f290662b70e54d10`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
