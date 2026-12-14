# The gate's golden reports

The `golden/` files of the octoflow-gate 0.27.1 release, the one `ci/gate.pin` names
(`octoflow-gate-0.27.1.tar.gz`, sha256 `246208fe318304da3c6a451f15adbbdbeaf78bd527e4c2560a31ffd5b16db862`), copied
as they are: each case's quality file (`.txt`) and its quality.json (`.json`). engine/src/quality/tests.rs holds the
engine's readers of both to them. `cargo xtask raise-gate-pin` replaces them, and this file's version and sha256, with
the pin.
