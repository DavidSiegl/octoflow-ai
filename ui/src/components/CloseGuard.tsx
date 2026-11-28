import { useCallback, useEffect, useRef, useState } from "react";
import type { Api, Project, StoppedRun } from "../api";
import type { UnsavedWork } from "../unsaved";
import { Dialog } from "./Dialog";

/** What the app needs of its window: to hear that the user asked to close it, and to close it. Tauri's Window is one
 * (main.tsx). */
export interface AppWindow {
  /** Call handler each time the user asks to close the window, then close it unless handler called preventDefault
   * before its promise settled; resolves to a function that stops calling it. */
  onCloseRequested(handler: (event: { preventDefault(): void }) => Promise<void>): Promise<() => void>;
  /** Close the window, without asking handler again; the app exits with it. */
  destroy(): Promise<void>;
}

/** How long, in milliseconds, a close waits to learn whether the open project's runs are running before it closes
 * anyway, as it does when the server cannot be asked, and how long the close dialog waits for its choice to be saved
 * before acting on it: the window cannot close while it waits. */
export const CLOSE_CHECK_WAIT = 5000;

/** Where the close dialog is: asking whether to drop the unsaved work (UnsavedWork.list) there was when the window
 * was asked to close; checking which runs are running, once that work is dropped or when there was none, the window
 * inert meanwhile; asking about the runs running then; stopping them; or failed, with the runs that did not stop, or
 * a sentence saying why nothing could be stopped or the window closed. */
type Closing =
  | { step: "unsaved"; unsaved: string[] }
  | { step: "checking" }
  | { step: "ask"; running: StoppedRun[] }
  | { step: "stopping"; running: StoppedRun[] }
  | { step: "failed"; failed: StoppedRun[] | string };

/** Guards the window's close while unsaved holds work or the open project has "acp" runs running (Api.previewStop).
 * With unsaved work it first asks whether to drop it. With runs running it asks whether to keep them running or stop
 * them, unless a choice was saved with "Don't ask again" (Api.closeChoice), and then closes the window. Either
 * question can be left with Stay open or Escape, which keeps the window, its work and its runs as they were. It asks
 * nothing about runs when the choice is to keep them running, when no run is running, and when the server cannot say
 * within CLOSE_CHECK_WAIT (of each project opened while it checks), since it could not stop a run either. Asked to
 * close again while it checks, asks or stops, it carries on with that. A run keeps running whether or not the app
 * does. */
export function CloseGuard({
  api,
  project,
  appWindow,
  unsaved,
}: {
  api: Api;
  project: Project;
  appWindow: AppWindow;
  unsaved: UnsavedWork;
}) {
  const [closing, setClosing] = useState<Closing | null>(null);
  // The step the close is at as last decided, null with no close under way, which the close handler reads: closing as
  // it will be once the render it asked for is done, so that a second close asked before then waits for this one.
  // Every step is entered through moveTo, which sets both.
  const closingNow = useRef<Closing | null>(null);
  // The props of the latest render, for the close handler and the runs check, which outlive the render they were made
  // in: a close asked for in one project's time is answered for the project open when the answer comes.
  const props = useRef({ api, project, unsaved });
  useEffect(() => {
    props.current = { api, project, unsaved };
  });
  const moveTo = useCallback((next: Closing | null) => {
    closingNow.current = next;
    setClosing(next);
  }, []);

  // The question about the runs the open project has running now, or null to close without one; asked again of a
  // project opened while the server was asked about the one before.
  const runsQuestion = useCallback(async (): Promise<Closing | null> => {
    for (;;) {
      const { api, project } = props.current;
      let question: Closing | null = null;
      if (project.cwd) {
        const query = async (): Promise<Closing | null> => {
          const choice = await api.closeChoice();
          if (choice === "keep") {
            return null;
          }
          const running = await api.previewStop(project);
          return running.length === 0 ? null : { step: choice === "stop" ? "stopping" : "ask", running };
        };
        question = await withDeadline(query(), CLOSE_CHECK_WAIT).catch(() => null);
      }
      if (props.current.project === project) {
        return question;
      }
    }
  }, []);

  const close = useCallback(() => {
    appWindow.destroy().catch((error: Error) => {
      moveTo({ step: "failed", failed: `Could not close the window: ${error.message}` });
    });
  }, [appWindow, moveTo]);

  // Checks which runs are running, the window inert meanwhile, and resolves to the question to ask about them, or null
  // to close without one.
  const check = useCallback(async () => {
    moveTo({ step: "checking" });
    return runsQuestion();
  }, [moveTo, runsQuestion]);

  // Unsaved work is asked about at once, as no server is needed for it; the runs only once it is dropped.
  const discard = useCallback(() => {
    void check().then((question) => (question ? moveTo(question) : close()));
  }, [check, moveTo, close]);

  useEffect(() => {
    let mounted = true;
    const listening = appWindow.onCloseRequested(async (event) => {
      if (closingNow.current) {
        event.preventDefault();
        return;
      }
      const held = props.current.unsaved.list();
      if (held.length > 0) {
        event.preventDefault();
        moveTo({ step: "unsaved", unsaved: held });
        return;
      }
      const question = await check();
      if (!mounted) {
        return;
      }
      if (question) {
        event.preventDefault();
      }
      // Without a question, the window closes as the handler returns.
      moveTo(question);
    });
    return () => {
      mounted = false;
      void listening.then((stop) => stop());
    };
  }, [appWindow, check, moveTo]);

  // A saved "stop" goes straight to stopping, as does Stop all.
  const stopping = closing?.step === "stopping";
  useEffect(() => {
    if (!stopping) {
      return;
    }
    let current = true;
    api.stopRuns(project).then(
      (stopped) => {
        if (!current) {
          return;
        }
        const failed = stopped.filter((r) => r.error !== null);
        if (failed.length === 0) {
          close();
        } else {
          moveTo({ step: "failed", failed });
        }
      },
      (error: Error) => current && moveTo({ step: "failed", failed: `Could not stop the runs: ${error.message}` }),
    );
    return () => {
      current = false;
    };
  }, [stopping, api, project, close, moveTo]);

  const stay = useCallback(() => moveTo(null), [moveTo]);
  if (!closing) {
    return null;
  }
  if (closing.step === "unsaved") {
    return <UnsavedDialog unsaved={closing.unsaved} onStay={stay} onDiscard={discard} />;
  }
  if (closing.step === "checking") {
    return (
      <Dialog label="closing" title="Close the app?" project={project} className="close-app">
        <p className="loading">Looking for runs still running…</p>
      </Dialog>
    );
  }
  if (closing.step === "ask") {
    return (
      <AskDialog
        api={api}
        project={project}
        running={closing.running}
        onStay={stay}
        onKeep={close}
        onStop={() => moveTo({ step: "stopping", running: closing.running })}
      />
    );
  }
  return (
    <Dialog
      label="stopping runs"
      title="Stopping runs"
      project={project}
      className="close-app"
      onEscape={closing.step === "failed" ? stay : undefined}
    >
      {closing.step === "stopping" ? (
        <p className="loading">Stopping {count(closing.running.length)}…</p>
      ) : typeof closing.failed === "string" ? (
        <p className="problem">{closing.failed}</p>
      ) : (
        <ul className="checks">
          {closing.failed.map((r) => (
            <li key={r.run} data-state="missing">
              <span className="check-name">{r.run}</span> {r.error}
            </li>
          ))}
        </ul>
      )}
      {closing.step === "failed" && (
        <footer>
          <button type="button" onClick={stay} autoFocus>
            Stay open
          </button>
          <button type="button" onClick={close}>
            Close anyway
          </button>
        </footer>
      )}
    </Dialog>
  );
}

/** What closing the window would drop, with "Stay open" (focused, and Escape) or "Discard and close". */
function UnsavedDialog({ unsaved, onStay, onDiscard }: { unsaved: string[]; onStay: () => void; onDiscard: () => void }) {
  return (
    <Dialog label="unsaved work" title="Close the app?" className="close-app" onEscape={onStay}>
      <p>Closing the app drops what is not saved:</p>
      <ul>
        {unsaved.map((what, i) => (
          // Two holders may word what they hold alike.
          <li key={i}>{what}</li>
        ))}
      </ul>
      <footer>
        <button type="button" className="danger" onClick={onDiscard}>
          Discard and close
        </button>
        <button type="button" onClick={onStay} autoFocus>
          Stay open
        </button>
      </footer>
    </Dialog>
  );
}

/** "Keep running" (focused), "Stop all" or "Stay open" (and Escape), with "Don't ask again", which saves the choice
 * made of the first two; Stay open saves nothing. A choice that cannot be saved, or whose save is not answered within
 * CLOSE_CHECK_WAIT, still goes ahead: the next close asks again. Once Keep running or Stop all is clicked, nothing in
 * the dialog can be until it acts, so that one choice is saved and acted on. */
function AskDialog({
  api,
  project,
  running,
  onStay,
  onKeep,
  onStop,
}: {
  api: Api;
  project: Project;
  running: StoppedRun[];
  onStay: () => void;
  onKeep: () => void;
  onStop: () => void;
}) {
  const [remember, setRemember] = useState(false);
  // True once Stop all or Keep running was clicked: the dialog is acting on that choice, and takes no other.
  const [chosen, setChosen] = useState(false);
  const choose = (choice: "keep" | "stop", then: () => void) => {
    setChosen(true);
    if (!remember) {
      return then();
    }
    withDeadline(api.saveCloseChoice(choice), CLOSE_CHECK_WAIT).then(then, then);
  };
  return (
    <Dialog
      label="close the app"
      title="Close the app?"
      project={project}
      className="close-app"
      onEscape={chosen ? undefined : onStay}
    >
      <p>
        {count(running.length)} {running.length === 1 ? "is" : "are"} running: {running.map((r) => r.run).join(", ")}.
        They go on without the app, and show here again when it opens; or stop them now, to resume later.
      </p>
      <label className="check">
        <input type="checkbox" checked={remember} disabled={chosen} onChange={(e) => setRemember(e.target.checked)} />
        Don't ask again
      </label>
      <footer>
        <button type="button" disabled={chosen} onClick={onStay}>
          Stay open
        </button>
        <button type="button" className="danger" disabled={chosen} onClick={() => choose("stop", onStop)}>
          Stop all
        </button>
        <button type="button" disabled={chosen} onClick={() => choose("keep", onKeep)} autoFocus>
          Keep running
        </button>
      </footer>
    </Dialog>
  );
}

/** promise's value, or a rejection once ms milliseconds pass before it settles. */
function withDeadline<T>(promise: Promise<T>, ms: number): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(`no answer within ${ms} ms`)), ms);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

function count(runs: number): string {
  return runs === 1 ? "1 run" : `${runs} runs`;
}
