Level: minor

## Releases take their version from change files

Each pull request that changes octoflow now adds a change file under `docs/releases/changes/`, naming its level
(`patch`, `minor` or `major`) and its release note. A build of `main` releases the highest release it contains raised
by the highest level among the change files merged since, and takes their notes. Pull requests no longer wait for one
another to raise the version. The source tree's version is now 0.0.0: only release builds carry a release's version,
so a build from source reports 0.0.0.
