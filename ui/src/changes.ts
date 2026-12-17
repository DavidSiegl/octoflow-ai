import { useCallback, useEffect, useRef, useState } from "react";
import type { Api, ChangeSource, Project, RunChanges, RunRecord } from "./api";

/** A run's change as useRunChanges last read it. */
export interface RunChangesRead {
  /** The last answer; null before the first, and while the last read failed. */
  changes: RunChanges | null;
  /** Why the last read failed; null when it did not. */
  error: string | null;
  /** How many answers have been shown, counting from 1, so 0 before the first: a file's diff is read again each time
   * it moves (ChangesView). */
  n: number;
  /** Read the change again now, or once visible is next true. */
  refresh: () => void;
}

/** The change of record's run that source names (Api.runChanges), read once visible is first true, and again
 * whenever source is new to it, record shows a turn that ended since the last read, and on refresh, never on a timer.
 * Nothing is read while visible is false: a read due meanwhile, or one that failed, happens once it is true again. An
 * answer is shown only while it is of the newest read asked for, so an older read answering late cannot replace a
 * newer one, and only for the run and source it was read for. */
export function useRunChanges(
  api: Api,
  project: Project,
  record: RunRecord,
  source: ChangeSource,
  visible: boolean,
): RunChangesRead {
  const [refreshes, setRefreshes] = useState(0);
  const run = JSON.stringify([project, record.id, source]);
  // Each turn's end, as a turn that ends adds one: a change from the last read.
  const ended = record.turns.map((t) => t.ended_at ?? "").join(",");
  const wanted = JSON.stringify([run, ended, refreshes]);
  // The read last started, by wanted; "" once it failed, so that it is tried again as visible turns true.
  const fetched = useRef("");
  const [read, setRead] = useState<{
    run: string;
    changes: RunChanges | null;
    error: string | null;
    n: number;
  }>({
    run: "",
    changes: null,
    error: null,
    n: 0,
  });
  useEffect(() => {
    if (!visible || fetched.current === wanted) {
      return;
    }
    fetched.current = wanted;
    const show = (changes: RunChanges | null, error: string | null) =>
      setRead((before) => ({ run, changes, error, n: before.n + 1 }));
    api.runChanges(project, record.id, source).then(
      (changes) => {
        if (fetched.current === wanted) {
          show(changes, null);
        }
      },
      (error: Error) => {
        if (fetched.current === wanted) {
          fetched.current = "";
          show(null, error.message);
        }
      },
    );
  }, [api, project, record.id, source, run, wanted, visible]);
  const refresh = useCallback(() => setRefreshes((n) => n + 1), []);
  const ours = read.run === run;
  return {
    changes: ours ? read.changes : null,
    error: ours ? read.error : null,
    n: ours ? read.n : 0,
    refresh,
  };
}

/** The label of a run detail's Changes tab: "Changes · N" for N files once the change is read, "Changes" until then
 * and once it is gone. */
export function changesLabel(read: RunChangesRead): string {
  const changes = read.changes;
  return changes && "files" in changes ? `Changes · ${changes.files.length}` : "Changes";
}

/** Whether a run detail shows a Changes tab for the change read: not for a run with no base (source "none"). */
export function hasChangesTab(read: RunChangesRead): boolean {
  const changes = read.changes;
  return !(changes && "source" in changes && changes.source === "none");
}

/** Each line of a unified diff with what it is, for its colour: the header before the first hunk and git's "\ No
 * newline" notes are "meta", a hunk's @@ line "hunk", its + and - lines "added" and "removed", and its context lines
 * null. Within the header a "--- a/x" or "+++ b/x" line is meta, not a removed or added line. */
export function diffLines(text: string): { line: string; kind: "meta" | "hunk" | "added" | "removed" | null }[] {
  const lines = text.endsWith("\n") ? text.slice(0, -1).split("\n") : text.split("\n");
  let inHunk = false;
  return lines.map((line) => {
    if (line.startsWith("@@")) {
      inHunk = true;
      return { line, kind: "hunk" };
    }
    if (line.startsWith("diff --git ")) {
      inHunk = false;
    }
    if (!inHunk || line.startsWith("\\")) {
      return { line, kind: "meta" };
    }
    return {
      line,
      kind:
        line.startsWith("+") ? "added"
        : line.startsWith("-") ? "removed"
        : null,
    };
  });
}
