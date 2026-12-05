# The gate's golden reports

The `golden/` files of the octoflow-gate 0.21.0 release, the one `ci/gate.pin` names
(`octoflow-gate-0.21.0.tar.gz`, sha256 `050218b53636d321dbabbfb741f84af195433fdaac31d8a8487662114aa9f1a6`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
