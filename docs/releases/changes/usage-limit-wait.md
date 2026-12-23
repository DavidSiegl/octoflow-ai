Level: minor

## App runs wait out a usage limit

When a claude or codex agent of a run the desktop app started stops at its subscription's usage limit, the run no
longer fails. It waits until the limit resets, or tries again after 5, 10 and 20 minutes and then every 30 where no
reset is known, and then the same session continues. You are notified once, the app, `list` and `show` say "waiting
on claude's usage limit, resets 17:50", and the wait does not count towards the turn's timeout. A limit that lasts more
than 6 hours fails the run, which a resume continues, with another agent if you like.

`list` and `show` now also say what a running turn's agent reports it is waiting on outside the run. The tokens
of a turn that ran into a limit are `"unknown"` in `metrics.json`, and claude's session logs are found under
`CLAUDE_CONFIG_DIR` too, where that is set.
