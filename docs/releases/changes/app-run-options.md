Level: minor

- The desktop app's New run has two more boxes. "Quality gate" has the local quality gate judge the run, as
  `--quality-gate local` does; where the project's machine cannot run the gate, the box is disabled and the form says
  why. "Answer review comments" sets whether a run that watches its pull request answers the review threads there, as
  `--answer-reviews` and `--no-answer-reviews` do; until you change it, the workflow decides.
- New run can start from a GitHub issue: choose "A GitHub issue" and give its number, and the run takes its task from
  that issue, as `octoflow run --issue N` does.
