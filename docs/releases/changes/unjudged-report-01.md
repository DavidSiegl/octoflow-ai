Level: minor

- The local quality gate reads a `quality.json` of `schema_version` 2 as well as 1, so a base can pin an
  octoflow-gate release that writes 2. A judged report of 2 reads exactly as one of 1.
- When a gate of such a release cannot judge the change, it exits 2 with a `quality.json` whose `gate` is
  `UNJUDGED`. The round's `GATE: BUILD_FAILED` file then shows that report's `reason`, where it used to show the end of
  the gate's standard error, now under the heading "What the gate said". A release that writes nothing on exit 2, as
  every one so far, is read from standard error as before.
