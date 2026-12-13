# Octoflow AI

The orchestrator drives a coding task through a workflow of agent turns, from spec to pull request, and keeps each
run's record in the project so it can be shown, resumed or closed.

## Language

**Harness**:
The coding agent's CLI a role's agent runs in, one of `HARNESS_NAMES` (claude, codex, opencode, pi, agy); herdr starts
it by that name, its `--kind`. A role's next agent may run in another harness than its current one, after a resume's
`--role-agent`. The saved keys `agent_kinds` and an agent's `kind`, and the flag's `ROLE=KIND`, keep the older word.
_Avoid_: agent kind, kind (outside herdr's flag and those saved keys)

**Saved run**:
A run's `state.json` as read back: its age, and either its `RunState` or why it cannot be read (not JSON naming a run,
naming another run than its directory's, as a copied run directory's does, or of a format this engine does not read).
A saved run is always the run its directory is named for.
_Avoid_: run state (for the file read back), raw state

**Sweep**:
A command acting on many of a project's runs in turn, each read again just before it is acted on (a dry run, which acts
on none, takes them as listed); an Interrupt starts no further run. `close` and `forget` without a run named are sweeps; `prune` is not.
_Avoid_: batch, bulk close

**Health**:
Whether an orchestrator still drives a run, as its heartbeat and owner record tell, judged from this machine: running,
stale (its orchestrator died or its machine was lost before it released the run), or none for a run nothing drives —
one finished, failed or released. Separate from whether the run is closed or its state reads: `list` shows a stale run
it cannot read as stale.
_Avoid_: status, liveness

**Run condition**:
Where a Saved run stands, as one case, taken in this order: unreadable, closed, running, stale, failed or finished;
the case every command and the app act and word on. Running and stale are its Health.
Whether it waits on the human (blocked, an interview, an agent's ask) refines a running run and is not a condition.
_Avoid_: status, state (that is the file)

**Run owner**:
The orchestrator, a pid on a host, that claimed a run and drives it until it releases it; `state.json`'s `owner`
names it, and a save by any other orchestrator finds the run taken over. `workflow::owner`'s `RunOwner` claims,
saves and releases a run as its owner.
_Avoid_: lock holder, me

**Fix round**:
One turn of the watch (`--watch-pr`) at the pull request: the last editing step's role answers one cause on its head,
in a worktree of the run's branch, and the run commits and pushes what changed on top. Its cause is a conflict with the
base, failing checks, or, in a review round, review threads to answer; each round counts toward `--max-watch-fixes`.
`state.json`'s `watch_fixes` records each.
_Avoid_: retry, repair

**Review round**:
A fix round whose cause is the pull request's unresolved review threads whose newest comment is a writer's and not the
run's own reply (`--answer-reviews`): the role answers each `fixed`, `declined` or `question` with the reply to post,
and the run pushes, then replies in each thread, recording each reply's id. It never resolves a thread, and one that
only declined or asked is answered, not failed.
_Avoid_: review (that is a verdict step's), re-review
