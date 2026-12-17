Level: minor

## See what a run changed

- The desktop app's run detail has a **Changes · N** tab listing each file the run changed, with its status (added,
  modified, deleted or renamed), the lines added and removed, and binary files marked as such; picking a file shows
  its diff in colour. It reads the run's worktree (or checkout) while that exists, untracked files included and
  ignored ones not, and the run's branch since its base once the worktree is gone.
- The engine saves each round's work as a local ref once the round's editing is done, and the Changes tab's picker
  shows the whole run or one round's own change. `done` keeps a run's round refs; `close` deletes them, and its
  preview says so.
