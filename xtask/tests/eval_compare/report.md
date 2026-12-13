# Eval comparison

Regression in: eval-broken, fewer-passes, more-rounds, task-lost.

## equal

`2026-12-06-equal.jsonl` → `2026-12-13-equal.jsonl`

Harnesses: claude 2.1.0 (Claude Code) → 2.1.0 (Claude Code).

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 3/3 → 3/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| docs | 3/3 → 3/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| all | 6/6 → 6/6 | 1.0 → 1.0 | 450.0k → 450.0k |

No rule tripped.

## eval-broken

`2026-12-06-eval-broken.jsonl` → `2026-12-13-eval-broken.jsonl`

Harnesses: claude 2.1.0 (Claude Code) → 2.1.0 (Claude Code).

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 3/3 → 3/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| docs | 2/3 → 2/3 | 1.0 (2/3) → 1.0 (2/3) | 450.0k (2/3) → 450.0k (2/3) |
| all | 5/6 → 5/6 | 1.0 (5/6) → 1.0 (5/6) | 450.0k (5/6) → 450.0k (5/6) |

Rules tripped:

- **eval broken**: 1 of 6 trials ended with the engine's own error (engine_exit 1): docs.

## fewer-passes

`2026-12-06-fewer-passes.jsonl` → `2026-12-13-fewer-passes.jsonl`

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 3/3 → 2/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| docs | 3/3 → 2/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| all | 6/6 → 4/6 | 1.0 → 1.0 | 450.0k → 450.0k |

Rules tripped:

- **fewer passes**: 4 of 6 trials passed, down from 6 of 6.

## more-rounds

`2026-12-06-more-rounds.jsonl` → `2026-12-13-more-rounds.jsonl`

Harnesses: claude 2.1.0 (Claude Code) → 2.2.0 (Claude Code).

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 3/3 → 3/3 | 1.0 → 1.7 | 450.0k → 450.0k |
| docs | 3/3 → 3/3 | 1.0 → 1.3 | 450.0k → 450.0k |
| all | 6/6 → 6/6 | 1.0 → 1.5 | 450.0k → 450.0k |

Rules tripped:

- **more rounds**: mean rounds 1.00 → 1.50, up 0.5 or more.

## old-version

`2026-11-29-old-version.jsonl` → `2026-12-13-old-version.jsonl`

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 3/3 → 3/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| docs | 3/3 → 3/3 | 1.0 → 1.0 | 450.0k → 450.0k |
| all | 6/6 → 6/6 | 1.0 → 1.0 | 450.0k → 450.0k |

Skipped, not all version 2: `2026-12-06-old-version.jsonl`.

No rule tripped.

## one-file

`2026-12-13-one-file.jsonl` only: no earlier version-2 file to compare with.

## task-lost

`2026-12-06-task-lost.jsonl` → `2026-12-13-task-lost.jsonl`

| task | passed | rounds | tokens |
|---|---|---|---|
| bugfix | 1/1 → 0/1 | 1.0 → 1.0 | 450.0k → 450.0k |
| docs | 0/1 → 1/1 | 1.0 → 1.0 | 450.0k → 450.0k |
| feature | 1/1 → — | 1.0 → — | 450.0k → — |
| all | 2/3 → 1/2 | 1.0 → 1.0 | 450.0k → 450.0k |

Rules tripped:

- **task lost**: passed every trial before, none now: bugfix.
