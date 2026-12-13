Level: minor

## drain runs specs in parallel

`drain --worktree --jobs N` (`-j N`) keeps up to N runs going at once, each in its own worktree, and starts the next
ready spec whenever one ends; a spec still waits until everything it is blocked by is done. `--jobs` above 1 needs
`--worktree`. Those runs get no terminal input, and each line one prints starts with `[<slug>]` and a space. Once a run
fails or stops the drain, nothing new starts: drain waits for the runs still going and exits with the first one's
status. A Ctrl-C interrupts them all, and the next drain picks each up where it stopped. `--dry-run` with `--jobs` also
lists the specs that would start at once. Each run builds and tests on this machine, so pick N by how many test suites
the machine can run at once, not by its core count.

Each run of a drain, with or without `--jobs`, is now a run of its own, started as a separate octoflow process. When
one crashes or is killed before it saves its state, its spec becomes `ready-for-human` with its exit status.
