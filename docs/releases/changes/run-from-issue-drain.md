Level: minor

## drain runs GitHub issues by label

`drain --issues LABEL` runs each open issue with the label, in the repository `gh` finds in the project, oldest first,
as `run --issue N` takes it but with the issue as the spec, so there is no interview. Each run's pull request says
`Closes #N`. An issue blocked by an open issue waits, and drain exits `5` once only such issues are left. An issue with
a run that is not closed, or with an open pull request that closes it, is skipped. A failed run of an issue stops
every later drain at it until you resume, close or forget that run. Drain writes nothing on the issues. `--issues`
takes no DIR: one drain runs issues or specs, not both.
