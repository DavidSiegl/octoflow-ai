Level: minor

- A run's detail in the desktop app has Open folder, which shows the run's worktree, or for a run in the checkout the
  project's folder, in your file manager; it is hidden while that folder is not there.
- A filter field above the runs list narrows it as you type, by task, key, branch or pull request number, closed runs
  too when they are shown; Escape clears it, and each project tab keeps its own while the app runs.
- An agent's plan (claude's TodoWrite, codex's plan) shows in its conversation, each step with its status: pinned above
  the conversation while its turn runs, then folded into a collapsed "Plan" item when the turn ends.
- Keyboard shortcuts, Ctrl (Cmd on macOS) with: N for New run, 1 to 9 for a project tab, J for the next run that needs
  you, K for the runs filter, and Enter to start the run from New run. Settings lists them.
- What you type in an agent's message box, in the needs-you dialog and as New run's task is kept on this computer
  until sent, started or discarded, across a restart too; in an empty message box, ↑ and ↓ bring back the messages
  you sent that agent.
- Each pull request link in the runs list and a run's detail has a badge of its state, Open, Draft, Merged or Closed,
  looked up with gh at most every 5 minutes while the list is shown; the tooltip says when it was checked, or why gh
  could not tell.
