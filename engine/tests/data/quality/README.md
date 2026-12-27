# The gate's golden reports

The `golden/` files of the octoflow-gate 0.34.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.34.0.tar.gz`, sha256 `3350777bf333cb7c7fdc7fd80c9fb7f829cdba1501668eed6f269cab1ba08255`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
