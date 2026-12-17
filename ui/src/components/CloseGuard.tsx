import type { UserAttentionType } from "@tauri-apps/api/window";
import { useCallback, useEffect, useImperativeHandle, useRef, useState, type ReactNode, type Ref } from "react";
import { type Api, type Project, type StoppedRun, withDeadline } from "../api";
import type { Unsaved, UnsavedWork } from "../unsaved";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

/** What the app needs of its window: to hear that the user asked to close it, to close it, and, to tell of a run that
 * needs the user (useAskNotices), whether it has the focus and to ask the taskbar for the user's attention. Tauri's
 * Window is one (main.tsx). */
export interface AppWindow {
  /** Call handler each time the user asks to close the window, then close it unless handler called preventDefault
   * before its promise settled; resolves to a function that stops calling it. */
  onCloseRequested(handler: (event: { preventDefault(): void }) => Promise<void>): Promise<() => void>;
  /** Close the window, without asking handler again; the app exits with it. */
  destroy(): Promise<void>;
  /** Whether the window has the system's focus. */
  isFocused(): Promise<boolean>;
  /** Ask the system to draw the user to the window, as the taskbar entry's highlight, until called with null; on
   * Linux the window's focus does not stop it. */
  requestUserAttention(kind: UserAttentionType | null): Promise<void>;
}

/** A way out of the app other than closing its window, as CloseGuardHandle.leave takes it. */
export interface Leave {
  /** The title of the dialogs that ask before it goes and of the one shown while it goes. */
  title: string;
  /** What the dialog shown while go runs says, such as "Installing Octoflow v0.76.0…". */
  going: string;
  /** Takes the app out, such as by installing an update and restarting it; rejects, saying why, when it cannot. */
  go: () => Promise<void>;
}

/** What the app may ask of the close guard besides guarding the window's close (CloseGuard's ref). */
export interface CloseGuardHandle {
  /** Ask what a close of the window asks, then take the app out by way where a close would destroy the window: with
   * nothing to ask, once unsaved work is let go (dropped, or kept for the next start) and the runs running are kept (Keep running, or a saved "keep") or
   * stopped (Stop all, or a saved "stop"), or on Close anyway. While way.go runs, the window is held as during a close:
   * inert behind a dialog saying way.going, its close refused where the guard can hear it (with the close unguarded,
   * as the notice says, a close still ends the app, during way.go too). Resolves to false on Stay open or Escape, without
   * calling way.go; to true once way.go resolves, the window left held, as the app is going; rejects with way.go's
   * error when it rejects, the window let go again. Asked while a close or another leave is under way, resolves to
   * false at once. */
  leave(way: Leave): Promise<boolean>;
}

/** The title of the close dialogs when the window's own close asks. */
const CLOSE_TITLE = "Close the app?";

/** How long, in milliseconds, a close waits to learn whether the open projects' runs are running before it closes
 * anyway, as it does when the server cannot be asked, how long the close dialog waits for its choice to be saved
 * before acting on it, and how long a stop goes unanswered before the window offers to close without it: the window
 * cannot close while it waits. */
export const CLOSE_CHECK_WAIT = 5000;

/** Runs of one project, as the close dialog lists them: never an empty runs. */
interface Listed {
  project: Project;
  runs: StoppedRun[];
}

/** Where the close dialog is: asking whether to close on the unsaved work (UnsavedWork.list) there was when the window
 * was asked to close; checking which runs are running, once that work is let go or when there was none, the window inert
 * meanwhile; asking about the runs running then, by project; stopping the projects asked about; or failed, with the
 * runs that did not stop, by project, empty when the stop left none or there was no stop. problem, on the last two, is
 * a sentence saying why the window did not close when it was asked to. Or, for a leave (CloseGuardHandle.leave) only,
 * going: its way out runs, the window inert and its close refused where it is guarded, going saying what it does. At
 * any step, destroying true means the window's destroy was asked for and has not failed: the step stays on screen with
 * nothing in it to act on, and a stop that ends meanwhile leaves the window to that destroy, moving to failed only to
 * list the runs it left running. */
type Closing = (
  | { step: "unsaved"; unsaved: Unsaved[] }
  | { step: "checking" }
  | { step: "ask"; running: Listed[] }
  | { step: "stopping"; running: Listed[]; problem?: string }
  | { step: "failed"; failed: Listed[]; problem?: string }
  | { step: "going"; going: string }
) & { destroying?: boolean };

/** Guards the window's close while unsaved holds work or one of projects, those open, has "acp" runs running
 * (Api.previewStop); a project with no folder (cwd "") has none. With unsaved work it first asks whether to close on
 * it, saying what closing drops and what it keeps for the next start. With runs running it asks whether to keep them
 * running or stop them, listing them under their projects, unless a choice was saved with "Don't ask again"
 * (Api.closeChoice), and then closes the window. Stop all stops the projects
 * it listed, whatever is open by then. Either question can be left with Stay open or Escape, which keeps the window,
 * its work and its runs as they were. It asks nothing about runs when the choice is to keep them running, when no run
 * is running, and when the server cannot say within CLOSE_CHECK_WAIT (of the projects open when it says), since it
 * could not stop a run either; a project the server cannot answer for in that time is left out. A stop not answered
 * within CLOSE_CHECK_WAIT, which a run's release can take longer than, goes on with Close anyway offered, which closes
 * the window without waiting for it. Once it closes the window, by Close anyway or otherwise, the dialog takes nothing
 * more, and a stop ending meanwhile only lists the runs it left running, until the window is closed or says why it
 * could not be, beside those runs, which it does too when the window has not closed within CLOSE_CHECK_WAIT. Asked to
 * close again while it checks, asks or stops, it carries on with that. A
 * run keeps running whether or not the app does. When the window will not let it hear the close, the window closes
 * without asking, and it renders, in its place in the window, a notice saying so for as long as it is mounted.
 *
 * ref gets its CloseGuardHandle, whose leave asks the same for another way out of the app, such as restarting it on an
 * update (UpdateBanner), and takes that way where a close would destroy the window. */
export function CloseGuard({
  api,
  projects,
  appWindow,
  unsaved,
  ref,
}: {
  api: Api;
  projects: Project[];
  appWindow: AppWindow;
  unsaved: UnsavedWork;
  ref?: Ref<CloseGuardHandle>;
}) {
  const [closing, setClosing] = useState<Closing | null>(null);
  // The title of the dialogs of the close or leave under way: CLOSE_TITLE for the window's own close, leave's for one.
  const [title, setTitle] = useState(CLOSE_TITLE);
  // The leave under way: its way out, and what settles its promise, resolving or rejecting it; null while none is, as
  // when the close under way is the window's own. Cleared as it settles, except on resolving, as the app is going.
  const leaving = useRef<{ way: Leave; settle: (left: boolean) => void; fail: (error: unknown) => void } | null>(null);
  // Why the window's close could not be listened to, null while it can be or before that is known: with a why, the
  // window closes unguarded, and no close step is ever entered.
  const [unguarded, setUnguarded] = useState<string | null>(null);
  // The step the close is at as last decided, null with no close under way, which the close handler reads: closing as
  // it will be once the render it asked for is done, so that a second close asked before then waits for this one.
  // Every step is entered through moveTo, which sets both.
  const closingNow = useRef<Closing | null>(null);
  // The props of the latest render, for the close handler and the runs check, which outlive the render they were made
  // in: a close asked for while some projects were open is answered for those open when the answer comes.
  const props = useRef({ api, projects, unsaved });
  useEffect(() => {
    props.current = { api, projects, unsaved };
  });
  // True while the stopping step's stops are sent and not all answered: a close that fails meanwhile leaves them
  // under way, to be acted on as they end.
  const stopPending = useRef(false);
  // How many times the window has failed to close. It keys the failure shown, so that a close failing again with the
  // same words mounts a new Failure, which a screen reader says again.
  const failedCloses = useRef(0);
  const moveTo = useCallback((next: Closing | null) => {
    closingNow.current = next;
    setClosing(next);
  }, []);

  // The question about the runs the open projects have running now, or null to close without one; asked again when
  // the projects open changed while the server was asked.
  const runsQuestion = useCallback(async (): Promise<Closing | null> => {
    for (;;) {
      const { api, projects } = props.current;
      const asked = projects.filter((p) => p.cwd);
      let question: Closing | null = null;
      if (asked.length > 0) {
        // Each answer gets what is left of the one CLOSE_CHECK_WAIT, so a project whose check never settles is left
        // out on its own rather than taking the others' answers with it.
        const deadline = Date.now() + CLOSE_CHECK_WAIT;
        const query = async (): Promise<Closing | null> => {
          const choice = await withDeadline(api.closeChoice(), CLOSE_CHECK_WAIT);
          if (choice === "keep") {
            return null;
          }
          const answers = await Promise.all(
            asked.map((project) =>
              withDeadline(api.previewStop(project), deadline - Date.now()).then(
                (runs) => ({ project, runs }),
                () => ({ project, runs: [] }),
              ),
            ),
          );
          const running = answers.filter((listed) => listed.runs.length > 0);
          return running.length === 0 ? null : { step: choice === "stop" ? "stopping" : "ask", running };
        };
        question = await query().catch(() => null);
      }
      if (sameProjects(props.current.projects, projects)) {
        return question;
      }
    }
  }, []);

  // For a leave, takes its way out (once, however often it is called). Otherwise destroys the window, once while a
  // close step is on screen however often it is called before the destroy fails; every caller has one on screen. A
  // destroy not answered within CLOSE_CHECK_WAIT counts as failed, so a hung one cannot leave the dialog inert; should
  // it answer later, the window still closes, as a destroy cannot be called off. A stop under way when the window could
  // not close goes on, to be acted on as it ends, and the window says why beside it: the step keeps its running list,
  // the one the stop effect started on, so it is not stopped again. The why goes beside the runs a stop that ended left
  // running too. As this destroy starts, the stopping step drops the why of an earlier one, as its "Stopping" line
  // still says what goes on; the failed step keeps it, so the dialog never stands empty, until this destroy's own
  // failure replaces it.
  const close = useCallback(() => {
    const leave = leaving.current;
    if (leave) {
      if (closingNow.current?.step === "going") {
        return;
      }
      moveTo({ step: "going", going: leave.way.going });
      // A go that throws rather than rejecting fails the leave the same way.
      Promise.resolve()
        .then(() => leave.way.go())
        .then(
          () => leave.settle(true),
          (error: unknown) => {
            leaving.current = null;
            moveTo(null);
            leave.fail(error);
          },
        );
      return;
    }
    const shownStep = closingNow.current;
    if (shownStep?.destroying) {
      return;
    }
    if (shownStep) {
      moveTo(
        shownStep.step === "stopping"
          ? { ...shownStep, problem: undefined, destroying: true }
          : { ...shownStep, destroying: true },
      );
    }
    withDeadline(appWindow.destroy(), CLOSE_CHECK_WAIT).catch((error: Error) => {
      const problem = `Could not close the window: ${error.message}`;
      failedCloses.current += 1;
      const failedStep = closingNow.current;
      const stopGoesOn = stopPending.current && failedStep?.step === "stopping";
      moveTo(
        stopGoesOn || failedStep?.step === "failed"
          ? { ...failedStep, destroying: false, problem }
          : { step: "failed", failed: [], problem },
      );
    });
  }, [appWindow, moveTo]);

  // Checks which runs are running, the window inert meanwhile, and resolves to the question to ask about them, or null
  // to close without one.
  const check = useCallback(async () => {
    moveTo({ step: "checking" });
    return runsQuestion();
  }, [moveTo, runsQuestion]);

  // Unsaved work is asked about at once, as no server is needed for it; the runs only once it is let go, or when there
  // was none: asks about them, or closes with none to ask about.
  const checkRuns = useCallback(() => {
    void check().then((question) => (question ? moveTo(question) : close()));
  }, [check, moveTo, close]);

  useImperativeHandle(
    ref,
    () => ({
      leave: (way) => {
        if (closingNow.current) {
          return Promise.resolve(false);
        }
        return new Promise<boolean>((settle, fail) => {
          leaving.current = { way, settle, fail };
          setTitle(way.title);
          const held = props.current.unsaved.list();
          if (held.length > 0) {
            moveTo({ step: "unsaved", unsaved: held });
          } else {
            checkRuns();
          }
        });
      },
    }),
    [checkRuns, moveTo],
  );

  useEffect(() => {
    let mounted = true;
    const listening = appWindow.onCloseRequested(async (event) => {
      if (closingNow.current) {
        event.preventDefault();
        return;
      }
      setTitle(CLOSE_TITLE);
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
    }).catch((error: unknown) => {
      // The notice tells the user; the console keeps the whole error, its stack and fields, for a developer.
      console.warn("could not listen for the window's close, which now closes without asking about unsaved work or runs running:", error);
      if (mounted) {
        setUnguarded(error instanceof Error ? error.message : String(error));
      }
      // Stands in for the unlisten the cleanup below calls: with none, that call would throw inside its .then and
      // leave the rejection unhandled this catch is here to end.
      return () => {};
    });
    return () => {
      mounted = false;
      void listening.then((stop) => stop());
    };
  }, [appWindow, check, moveTo]);

  // A saved "stop" goes straight to stopping, as does Stop all: each project listed is stopped, in parallel. A project
  // whose stop the server refuses has each of its listed runs fail with why.
  const stopping = closing?.step === "stopping" ? closing.running : null;
  useEffect(() => {
    if (!stopping) {
      return;
    }
    let current = true;
    stopPending.current = true;
    const stops = stopping.map(({ project, runs }) =>
      api.stopRuns(project).then(
        (outcomes) => ({ project, runs: outcomes.filter((r) => r.error !== null) }),
        (error: Error) => ({ project, runs: runs.map((r) => ({ run: r.run, error: `could not be stopped: ${error.message}` })) }),
      ),
    );
    void Promise.all(stops).then((unstopped) => {
      if (!current) {
        return;
      }
      stopPending.current = false;
      // Close anyway may have been clicked meanwhile: its destroy goes on, to close the window or say why it could not
      // beside what the stop left running, as does why one that already failed did.
      const shownStep = closingNow.current;
      const destroying = shownStep?.destroying;
      const failed = unstopped.filter((listed) => listed.runs.length > 0);
      if (failed.length > 0) {
        moveTo({ step: "failed", failed, destroying, problem: shownStep?.step === "stopping" ? shownStep.problem : undefined });
      } else if (!destroying) {
        close();
      }
    });
    return () => {
      current = false;
      stopPending.current = false;
    };
  }, [stopping, api, close, moveTo]);

  const stay = useCallback(() => {
    const leave = leaving.current;
    leaving.current = null;
    moveTo(null);
    leave?.settle(false);
  }, [moveTo]);
  // A leave's dialogs show even with the close unguarded, as a leave needs no close to be heard.
  if (unguarded !== null && !closing) {
    return (
      <p className="problem" role="alert">
        Closing the window is not guarded: it closes without asking about unsaved work or runs still running, as the
        app could not listen for the close ({unguarded}).
      </p>
    );
  }
  if (!closing) {
    return null;
  }
  // The project a dialog names under its title: the one open, or the one it lists runs of; none for several.
  const listed =
    closing.step === "ask" || closing.step === "stopping"
      ? closing.running
      : closing.step === "failed" && closing.failed.length > 0
        ? closing.failed
        : null;
  const shown = listed ? only(listed)?.project : only(projects);
  if (closing.step === "unsaved") {
    return <UnsavedDialog title={title} unsaved={closing.unsaved} onStay={stay} onDiscard={checkRuns} />;
  }
  if (closing.step === "going") {
    return (
      <Dialog title={title} className="close-app">
        <p className="loading">{closing.going}</p>
      </Dialog>
    );
  }
  if (closing.step === "checking") {
    return (
      <Dialog title={title} project={shown} className="close-app">
        <p className="loading">Looking for runs still running…</p>
      </Dialog>
    );
  }
  if (closing.step === "ask") {
    return (
      <AskDialog
        title={title}
        api={api}
        project={shown}
        running={closing.running}
        onStay={stay}
        onKeep={close}
        onStop={() => moveTo({ step: "stopping", running: closing.running })}
      />
    );
  }
  return (
    <Dialog
      title="Stopping runs"
      project={shown}
      className="close-app"
      onEscape={closing.step === "failed" && !closing.destroying ? stay : undefined}
    >
      {closing.step === "stopping" ? (
        <>
          <p className="loading">Stopping {count(runCount(closing.running))}…</p>
          {closing.problem && <Failure key={failedCloses.current}>{closing.problem}</Failure>}
          <CloseWhenLate onClose={close} destroying={closing.destroying} />
        </>
      ) : (
        <>
          <ByProject listed={closing.failed}>
            {(runs) => (
              <ul className="checks">
                {runs.map((r) => (
                  <li key={r.run} data-state="missing">
                    <span className="check-name">{r.run}</span> {r.error}
                  </li>
                ))}
              </ul>
            )}
          </ByProject>
          {closing.problem && <Failure key={failedCloses.current}>{closing.problem}</Failure>}
        </>
      )}
      {closing.step === "failed" && (
        // Mounted anew as a destroy starts and as it fails, so that Stay open takes back the focus that disabling the
        // buttons dropped: the Dialog stays mounted, and autoFocus acts only on a mount.
        <footer key={String(closing.destroying ?? false)}>
          <button type="button" disabled={closing.destroying} onClick={stay} autoFocus>
            Stay open
          </button>
          <button type="button" disabled={closing.destroying} onClick={close}>
            Close anyway
          </button>
        </footer>
      )}
    </Dialog>
  );
}

/** Nothing until CLOSE_CHECK_WAIT has passed since it was first rendered, then "Close anyway", which calls onClose,
 * saying what closing leaves running; the button is disabled while destroying is true, as the window is closing. The
 * button does not take the focus: it comes unasked, so a key pressed as it came would close the window. */
function CloseWhenLate({ onClose, destroying }: { onClose: () => void; destroying?: boolean }) {
  const [late, setLate] = useState(false);
  useEffect(() => {
    const timer = setTimeout(() => setLate(true), CLOSE_CHECK_WAIT);
    return () => clearTimeout(timer);
  }, []);
  return (
    late && (
      <>
        <p>
          The server has not answered yet. Closing now leaves running each run it has not stopped, to stop or resume when
          the app opens again.
        </p>
        <footer>
          <button type="button" disabled={destroying} onClick={onClose}>
            Close anyway
          </button>
        </footer>
      </>
    )
  );
}

/** The unsaved work closing the window would drop, and that it would keep for the next start, under title, each list
 * shown only when it holds something, with "Stay open" (focused, and Escape) or, to close, "Discard and close" while
 * something would be dropped and "Close" when all would be kept. */
function UnsavedDialog({
  title,
  unsaved,
  onStay,
  onDiscard,
}: {
  title: string;
  unsaved: Unsaved[];
  onStay: () => void;
  onDiscard: () => void;
}) {
  const dropped = unsaved.filter((u) => u.closing === "drops");
  const kept = unsaved.filter((u) => u.closing === "keeps");
  return (
    <Dialog title={title} className="close-app" onEscape={onStay}>
      {dropped.length > 0 && <UnsavedList intro="Closing the app drops what is not saved:" unsaved={dropped} />}
      {kept.length > 0 && <UnsavedList intro="Kept on this computer for the next start:" unsaved={kept} />}
      <footer>
        <button type="button" className={dropped.length > 0 ? "danger" : undefined} onClick={onDiscard}>
          {dropped.length > 0 ? "Discard and close" : "Close"}
        </button>
        <button type="button" onClick={onStay} autoFocus>
          Stay open
        </button>
      </footer>
    </Dialog>
  );
}

/** A list of the close dialog's unsaved work, after the sentence intro. */
function UnsavedList({ intro, unsaved }: { intro: string; unsaved: Unsaved[] }) {
  return (
    <>
      <p>{intro}</p>
      <ul>
        {unsaved.map(({ what }, i) => (
          // Two holders may word what they hold alike.
          <li key={i}>{what}</li>
        ))}
      </ul>
    </>
  );
}

/** Under title, "Keep running" (focused), "Stop all" or "Stay open" (and Escape), with "Don't ask again", which saves the choice
 * made of the first two; Stay open saves nothing. A choice that cannot be saved, or whose save is not answered within
 * CLOSE_CHECK_WAIT, still goes ahead: the next close asks again. Once Keep running or Stop all is clicked, nothing in
 * the dialog can be until it acts, so that one choice is saved and acted on. */
function AskDialog({
  title,
  api,
  project,
  running,
  onStay,
  onKeep,
  onStop,
}: {
  title: string;
  api: Api;
  project: Project | undefined;
  running: Listed[];
  onStay: () => void;
  onKeep: () => void;
  onStop: () => void;
}) {
  const [remember, setRemember] = useState(false);
  const lone = only(running);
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
      title={title}
      project={project}
      className="close-app"
      onEscape={chosen ? undefined : onStay}
    >
      <p>
        {lone
          ? `${count(lone.runs.length)} ${lone.runs.length === 1 ? "is" : "are"} running: ${names(lone.runs)}.`
          : `${count(runCount(running))} are running.`}{" "}
        They go on without the app, and show here again when it opens; or stop them now, to resume later.
      </p>
      {!lone && <ByProject listed={running}>{(runs) => <p>{names(runs)}</p>}</ByProject>}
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

/** Each of listed's projects as content gives its runs: under a heading naming the project's folder, unless there is
 * one project, which the dialog names under its title. */
function ByProject({ listed, children }: { listed: Listed[]; children: (runs: StoppedRun[]) => ReactNode }) {
  const lone = only(listed);
  if (lone) {
    return children(lone.runs);
  }
  return listed.map(({ project, runs }) => (
    <section key={project.cwd} className="close-project">
      <h3>{project.cwd}</h3>
      {children(runs)}
    </section>
  ));
}

/** Whether a and b are the same projects, in the same order: the same folders. */
function sameProjects(a: Project[], b: Project[]): boolean {
  return a.length === b.length && a.every((p, i) => p.cwd === b[i]?.cwd);
}

/** The one item of items, or undefined when there are none or several. */
function only<T>(items: T[]): T | undefined {
  return items.length === 1 ? items[0] : undefined;
}

/** The ids of runs, comma-separated. */
function names(runs: StoppedRun[]): string {
  return runs.map((r) => r.run).join(", ");
}

/** How many runs listed holds. */
function runCount(listed: Listed[]): number {
  return listed.reduce((n, { runs }) => n + runs.length, 0);
}

function count(runs: number): string {
  return runs === 1 ? "1 run" : `${runs} runs`;
}
