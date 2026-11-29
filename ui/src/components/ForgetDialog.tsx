import { useState } from "react";
import type { Api, ForgottenRun, Project } from "../api";
import { type Sweep, type SweepCalls, usePreviewedSweep } from "../hooks";
import type { RunEntry } from "../runs";
import { Dialog } from "./Dialog";
import { RunName } from "./RunName";

interface Props {
  api: Api;
  project: Project;
  /** The project's runs as the overview has them when the dialog opens, by id, for each run's task; read only then,
   * as the runs the dialog deletes leave the stream while it still shows them. */
  runs: Record<string, RunEntry>;
  onClose: () => void;
}

/** The dry run and the real sweep, through the server. */
const FORGET: SweepCalls<ForgottenRun> = {
  preview: (api, project) => api.previewForget(project),
  apply: (api, project, previewed) => api.forgetRuns(project, previewed),
};

/** The outcomes listed run by run; a run waiting for prune is only counted, and an open one left out. */
type Listed = Exclude<ForgottenRun["outcome"], "not closed" | "waiting for prune">;

/** A listed run's outcome as one stage of the dialog shows it: its word, and its state for `.checks`' colours. */
type Wording = { word: string; state: string };

/** How a listed run's outcome is worded before deleting (a dry run's) and after. Delete is the danger before, and done
 * after: a deleted run must not read like a failed one. */
const WORDS: Record<Listed, { before: Wording; after: Wording }> = {
  forgotten: { before: { word: "delete", state: "danger" }, after: { word: "deleted", state: "ok" } },
  skipped: { before: { word: "skip", state: "warn" }, after: { word: "skipped", state: "warn" } },
  failed: { before: { word: "failed", state: "missing" }, after: { word: "failed", state: "missing" } },
};

/** Delete the project's closed runs as `forget --all` does: first which runs that would delete, as a dry run says,
 * then, on Delete, how deleting each went (Api.forgetRuns). With nothing to delete it offers no Delete. The overview
 * follows the deleted runs through its own event stream. */
export function ForgetDialog({ api, project, runs, onClose }: Props) {
  const [tasks] = useState(() => new Map(Object.entries(runs).map(([id, entry]) => [id, entry.record.task])));
  const { preview, applied: forgotten, previewed, apply: forget } = usePreviewedSweep(api, project, FORGET);
  const toDelete = previewed?.filter((r) => r.outcome === "forgotten").length ?? 0;
  return (
    <Dialog
      label="delete closed runs"
      title="Delete closed runs"
      project={project}
      className="forget"
      onEscape={forgotten === null ? undefined : onClose}
    >
      {forgotten === undefined ? (
        <SweepList sweep={preview} tasks={tasks} previewing={true} waiting="Looking at the runs…" />
      ) : (
        <SweepList sweep={forgotten} tasks={tasks} previewing={false} waiting="Deleting…" />
      )}
      {forgotten === undefined && previewed !== null && toDelete === 0 && <p>Nothing to delete.</p>}
      <footer>
        {forgotten === undefined ? (
          <>
            <button type="button" onClick={onClose} autoFocus>
              Cancel
            </button>
            {toDelete > 0 && (
              <button type="button" className="danger" onClick={forget}>
                Delete {toDelete === 1 ? "1 run" : `${toDelete} runs`}
              </button>
            )}
          </>
        ) : (
          <button type="button" onClick={onClose} disabled={forgotten === null}>
            Done
          </button>
        )}
      </footer>
    </Dialog>
  );
}

/** The closed runs of a sweep, each with its task as tasks has it by run id, outcome as WORDS has it before deleting
 * (previewing, for a dry run) or after, and detail; the runs waiting for prune as a count; the sweep's error; or
 * waiting while it runs. */
function SweepList({ sweep, tasks, previewing, waiting }: { sweep: Sweep<ForgottenRun>; tasks: Map<string, string>; previewing: boolean; waiting: string }) {
  if (sweep === null) {
    return <p className="loading">{waiting}</p>;
  }
  if ("error" in sweep) {
    return <p className="problem">{sweep.error}</p>;
  }
  const listed = sweep.runs.filter((r): r is ForgottenRun & { outcome: Listed } => r.outcome !== "not closed" && r.outcome !== "waiting for prune");
  const pruned = sweep.runs.filter((r) => r.outcome === "waiting for prune").length;
  return (
    <>
      <ul className="checks">
        {listed.map((r) => {
          const { word, state } = WORDS[r.outcome][previewing ? "before" : "after"];
          return (
            <li key={r.run} data-run={r.run} data-state={state}>
              <span className="word">{word}</span>{" "}
              <span>
                <RunName id={r.run} task={tasks.get(r.run)} />
                {r.detail && `: ${r.detail}`}
              </span>
            </li>
          );
        })}
      </ul>
      {pruned > 0 && (
        <p className="loading">
          {pruned === 1 ? "1 run waits" : `${pruned} runs wait`} for prune to delete {pruned === 1 ? "its branch" : "their branches"} first.
        </p>
      )}
    </>
  );
}
