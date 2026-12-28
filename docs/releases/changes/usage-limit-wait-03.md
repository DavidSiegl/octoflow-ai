Level: patch

When a codex agent of a run the desktop app started stops at its subscription's usage limit, the run now waits until
the reset codex's session log names, and the app, `list` and `show` say "codex's usage limit, resets 17:50". Before, it
tried again after 5, 10 and 20 minutes and then every 30, which it still does where the log names no reset. A codex
limit that resets in more than 6 hours, such as a weekly one, now fails the run at once, as claude's does; resume the
run after the reset, or with another agent for the role.
