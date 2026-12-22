import { type RefObject, useCallback, useEffect, useLayoutEffect, useReducer, useRef, useState, useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { UserAttentionType } from "@tauri-apps/api/window";
import { EVENT_KINDS, type Api, type PrState, type Project, type RunEvent, type RunRecord } from "./api";
import type { AppWindow } from "./components/CloseGuard";
import { aroundOutputResize } from "./outputSize";
import { applyEvent, askLine, connectionLost, NO_RUNS, placedId, relisting, type PlacedAsk, type RunsState } from "./runs";

/** relist: a stream starts, or the EventSource (re)opens it; either way it tells of every run again (relisting). lost:
 * the connection to the server failed, problem saying how (connectionLost); the server's own problem is an event. */
type Action = { type: "relist" } | { type: "lost"; problem: string } | { type: "event"; event: RunEvent; at: number };

function reduce(state: RunsState, action: Action): RunsState {
  switch (action.type) {
    case "relist":
      return relisting(state);
    case "lost":
      return connectionLost(state, action.problem);
    case "event":
      return applyEvent(state, action.event, action.at);
  }
}

/** The project's runs, kept up to date by the server's event stream for as long as the component is mounted.
 *
 * The stream starts with every run's record and files, then `listed`, also after the EventSource reconnects. A project
 * starts from no runs. A new stream, whether the EventSource reconnects or api or project is given anew (the same
 * folder opened again), keeps the runs shown, so that an open run's detail stays mounted, until listed drops those the
 * new stream did not tell of (RunsState.relisted), or the server's problem does; a stream given anew clears the problem
 * of the one before it at once. A project of another folder needs a component of its own (a React key), or the runs of
 * the one before would show until its listed. A dropped stream, which the EventSource reconnects, shows as the state's
 * problem until it does, every run staying shown meanwhile (connectionLost). A stream the server refused, as for a
 * project folder it cannot open, is closed for good: its problem is then the server's reason (Api.runsProblem), which
 * drops the runs as the server's problem event does; when the server gives none, or cannot be asked, the runs stay as
 * at a dropped stream. Nothing reconnects it but opening the project again.
 */
export function useRunStream(api: Api, project: Project): RunsState {
  const [state, dispatch] = useReducer(reduce, NO_RUNS);
  useEffect(() => {
    let current = true;
    // dispatch, unless the effect has been cleaned up since: for what arrives after a request.
    const dispatchCurrent = (action: Action) => current && dispatch(action);
    dispatch({ type: "relist" });
    const source = new EventSource(api.eventsUrl(project));
    source.addEventListener("open", () => dispatch({ type: "relist" }));
    source.addEventListener("error", () => {
      if (source.readyState !== EventSource.CLOSED) {
        dispatch({ type: "lost", problem: "lost the connection to the orchestrator; retrying" });
        return;
      }
      const retry = "; open the project again to retry";
      api.runsProblem(project).then(
        (why) =>
          dispatchCurrent(
            why === null
              ? { type: "lost", problem: `the orchestrator closed the project's event stream${retry}` }
              : { type: "event", event: { kind: "problem", error: `${why}${retry}` }, at: Date.now() },
          ),
        (error: Error) =>
          dispatchCurrent({ type: "lost", problem: `lost the connection to the orchestrator: ${error.message}${retry}` }),
      );
    });
    for (const kind of EVENT_KINDS) {
      source.addEventListener(kind, (message: MessageEvent<string>) => {
        const event = { kind, ...JSON.parse(message.data) } as RunEvent;
        dispatch({ type: "event", event, at: Date.now() });
      });
    }
    return () => {
      current = false;
      source.close();
    };
  }, [api, project]);
  return state;
}

/** How often, in milliseconds, the runs list asks again for its pull requests' states while it stays shown: a little
 * longer than the 5 minutes the server gives an answer again for (PrState), so that each of these asks gets a fresh
 * one, though the time a request takes to reach the server varies. */
export const PR_STATES_EVERY_MS = (5 * 60 + 10) * 1000;

/** By run id, the states of the project's runs' pull requests as the server last gave them (PrState), {} before it
 * has. Asked as soon as shown is true while the window is not hidden (document.visibilityState), then every
 * PR_STATES_EVERY_MS while both stay so; never while either is not, so each time the list shows again it asks once
 * more; and never while an earlier ask is still unanswered, whose answer counts when it comes, shown or not. A
 * request that fails keeps the states before it. A mount asks for one folder for its life (useRunStream): project
 * may be given anew for the same folder. */
export function usePrStates(api: Api, project: Project, shown: boolean): Record<string, PrState> {
  const [states, setStates] = useState<Record<string, PrState>>({});
  // Whether an ask is unanswered: one the server is slow to answer (a gh that hangs) is not joined by more.
  const pending = useRef(false);
  const windowShown = useWindowShown();
  const asking = shown && windowShown;
  const { cwd } = project;
  useEffect(() => {
    if (!asking) {
      return;
    }
    const ask = () => {
      if (pending.current) {
        return;
      }
      pending.current = true;
      api
        .prStates({ cwd })
        .then(
          setStates,
          // The badges keep what they last showed; the next ask may do better.
          () => {},
        )
        .finally(() => (pending.current = false));
    };
    ask();
    const timer = setInterval(ask, PR_STATES_EVERY_MS);
    return () => clearInterval(timer);
  }, [api, cwd, asking]);
  return states;
}

/** Whether the window is not hidden (document.visibilityState), as when it is minimized, updated as that changes. */
function useWindowShown(): boolean {
  return useSyncExternalStore(onVisibilityChange, () => document.visibilityState !== "hidden");
}

/** Call changed at each change of document.visibilityState, until the function returned is called. */
function onVisibilityChange(changed: () => void): () => void {
  document.addEventListener("visibilitychange", changed);
  return () => document.removeEventListener("visibilitychange", changed);
}

/** The time, in milliseconds since the epoch, updated every intervalMs. */
export function useNow(intervalMs = 1000): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), intervalMs);
    return () => clearInterval(timer);
  }, [intervalMs]);
  return now;
}

/** The run record for an effect to depend on: record, unless it differs from the one this last returned only by what a
 * heartbeat alone changes, and then that earlier one, the same object. An effect on it runs again when the run
 * changes, not at each save of its state.json that changed nothing else. A heartbeat alone changes HEARTBEAT_FIELDS,
 * as the engine's RunRecord::settled (engine/src/cli/listing.rs) has it; so those fields of the record returned can be
 * older than record's, and what shows them takes record's.
 *
 * rearm is true while the effect has stopped and only a new record would start it again: then each new record object
 * is returned as itself, a heartbeat's too, since a heartbeat-only record is also what an agent the engine starts again
 * in its old pane, under its old name, sends. Its turning true or false returns nothing new on its own. */
export function useSettledRecord(record: RunRecord, rearm: boolean): RunRecord {
  // The record last passed in, and what was returned for it; compared only when a new record object arrives, not at
  // each render. Kept from this render on (React's "storing information from previous renders").
  const [seen, setSeen] = useState({ record, settled: record });
  if (record !== seen.record) {
    const settled = !rearm && sameButHeartbeat(record, seen.settled) ? seen.settled : record;
    setSeen({ record, settled });
    return settled;
  }
  return seen.settled;
}

/** The fields of a run record that a save of state.json changing nothing else changes. */
const HEARTBEAT_FIELDS = new Set<string>(["heartbeat_age", "health_reason"]);

/** Whether records a and b are equal in every field but HEARTBEAT_FIELDS. */
function sameButHeartbeat(a: RunRecord, b: RunRecord): boolean {
  const [x, y] = [a as unknown as Record<string, unknown>, b as unknown as Record<string, unknown>];
  const fields = new Set([...Object.keys(x), ...Object.keys(y)]);
  return [...fields].every((f) => HEARTBEAT_FIELDS.has(f) || JSON.stringify(x[f]) === JSON.stringify(y[f]));
}

/** How far from its end, in pixels, a scrolled element still counts as at its end: the slack for the fraction of a
 * pixel that a zoomed or high-density screen can leave between the two. Small enough that the least scroll up a
 * reader can make leaves the end. */
const AT_END_SLACK_PX = 2;

/** Whether el is scrolled to its end, within AT_END_SLACK_PX, for content height pixels high: by default what it
 * holds now; useFollowEnd passes the height before a change, to ask where the reader was. */
function atEnd(el: HTMLElement, height = el.scrollHeight): boolean {
  return height - el.scrollTop - el.clientHeight <= AT_END_SLACK_PX;
}

/** Whether el is laid out, so that its scroll position and sizes mean something: false while it or an ancestor is
 * display: none, as the panel of a project tab not chosen is (Tabs), where they all read 0 and so read as at the
 * end. */
function laidOut(el: HTMLElement): boolean {
  return el.checkVisibility?.() ?? !inDisplayNone(el);
}

/** Whether el or an ancestor is display: none: for a web view without checkVisibility, as an older WebKit's is, and
 * jsdom. */
function inDisplayNone(el: HTMLElement): boolean {
  for (let at: Element | null = el; at; at = at.parentElement) {
    if (getComputedStyle(at).display === "none") {
      return true;
    }
  }
  return false;
}

/** For a scrollable element that follows its end, as a terminal does, while the reader is there: each time content
 * changes, the element is scrolled to its end if it was at its end before the change, and left where the reader put it
 * otherwise; opening an item (<details>) in it, which leaves more below, counts as leaving the end. Only the element
 * scrolls, never the page around it. It starts at its end, and again whenever origin changes: content that starts over,
 * such as a new session's, owes nothing to where the reader was in the old. A reader at its end stays there as another
 * output size is picked (outputSize.ts) or the element's box is resized. While the element is not laid out (display:
 * none), the reader counts as where they were when it last was, whatever changes meanwhile, and one at its end is there
 * again once it is laid out again.
 *
 * ref goes on the element, which must be mounted from the hook's first render to its last: the listeners are attached
 * to it once. readerAtEnd says whether the reader is at the element's end now. toEnd scrolls it there, as the reader's
 * own scroll would. Both keep their identity from one render to the next. */
export function useFollowEnd<T extends HTMLElement>(
  content: unknown,
  origin?: unknown,
): { ref: RefObject<T | null>; readerAtEnd: () => boolean; toEnd: () => void } {
  const ref = useRef<T>(null);
  // Whether the reader was at the element's end when their place was last read.
  const following = useRef(true);
  // The element's scrollHeight when last measured: where its end was before the content next shown. null when that
  // says nothing of where the reader is, so that following stands for it: before the first change, and from when the
  // element is found not laid out until it is measured laid out again.
  const endHeight = useRef<number | null>(null);
  const lastOrigin = useRef(origin);

  // Read the reader's place among the content now shown, and measure its end, unless endHeight is null or the
  // element is not laid out: neither can be read then.
  const readPlace = useCallback(() => {
    const el = ref.current;
    if (el && laidOut(el) && endHeight.current !== null) {
      following.current = atEnd(el);
      endHeight.current = el.scrollHeight;
    }
  }, []);
  // After the content or the layout changed: put a reader who was at the end back there, and measure the new end.
  const settle = useCallback(() => {
    const el = ref.current;
    if (!el) {
      return;
    }
    if (!laidOut(el)) {
      endHeight.current = null;
      return;
    }
    if (following.current) {
      el.scrollTop = el.scrollHeight;
    }
    endHeight.current = el.scrollHeight;
  }, []);

  // Before paint, so the new content never shows at the old position first. The reader's position is read here, at
  // the change, rather than kept from scroll events alone, which arrive a frame late.
  useLayoutEffect(() => {
    const el = ref.current;
    if (lastOrigin.current !== origin) {
      lastOrigin.current = origin;
      following.current = true;
    } else if (el && laidOut(el) && endHeight.current !== null) {
      // Shorter content has pulled scrollTop back within itself: a reader now at its end was at, or past, that point.
      following.current = atEnd(el, Math.min(endHeight.current, el.scrollHeight));
    }
    settle();
  }, [content, origin, settle]);
  // A new output size moves the end with no scroll event or content change to say so: the text grows under a scrollTop
  // that stays, or shrinks and the browser pulls scrollTop back, leaving it short of the height last measured.
  useEffect(
    () =>
      aroundOutputResize(() => {
        readPlace();
        return settle;
      }),
    [readPlace, settle],
  );
  useEffect(() => {
    const el = ref.current;
    if (!el) {
      return;
    }
    // Its box goes to 0 as the element is hidden, and back as it is laid out again. The reader's place is not read
    // then: the web view may have dropped or clamped it, and what changed meanwhile has moved the end.
    const resized = new ResizeObserver(settle);
    // What moves the reader from the end, or back to it, while the content stays: read as it happens, since the place
    // cannot be read once the element is hidden. A <details> within el opened or closed moves the end with no scroll
    // event; its toggle does not bubble, so it is captured.
    el.addEventListener("scroll", readPlace);
    el.addEventListener("toggle", readPlace, true);
    resized.observe(el);
    return () => {
      el.removeEventListener("scroll", readPlace);
      el.removeEventListener("toggle", readPlace, true);
      resized.disconnect();
    };
  }, [readPlace, settle]);

  const readerAtEnd = useCallback(() => {
    readPlace();
    return following.current;
  }, [readPlace]);
  const toEnd = useCallback(() => {
    following.current = true;
    settle();
  }, [settle]);
  return { ref, readerAtEnd, toEnd };
}

/** For a scrollable element whose content each change replaces whole, such as the last lines of a terminal, so that new
 * content would slide what the reader is on out from under them: the content to show, which holds while the reader is
 * scrolled up from the element's end. shown is latest while the element is at its end, and the element follows its end
 * as useFollowEnd does; once the reader scrolls up, shown stays what it was, through every change of latest, until they
 * scroll back to the end, which shows latest. While the element is not laid out, it goes on holding, or following
 * latest, by where useFollowEnd counts the reader. held is true while shown is not latest. toEnd scrolls the element to
 * its end and shows latest, as the reader's own scroll there would. ref goes on the element, as useFollowEnd's does.
 * latest must keep its identity from one render to the next until the content changes, as a string or a state value
 * does: a value made anew each render counts as new content each time, and at the end shows it, rendering again without
 * end. */
export function useHeldWhileScrolledUp<T extends HTMLElement, C>(
  latest: C,
): { ref: RefObject<T | null>; shown: C; held: boolean; toEnd: () => void } {
  const [shown, setShown] = useState(latest);
  const { ref, readerAtEnd, toEnd: scrollToEnd } = useFollowEnd<T>(shown);
  // latest as of the last render, for the listener, which outlives renders.
  const latestNow = useRef(latest);
  // Before paint, as useFollowEnd's.
  useLayoutEffect(() => {
    latestNow.current = latest;
    if (ref.current && readerAtEnd()) {
      setShown(latest);
    }
  }, [latest, ref, readerAtEnd]);
  useEffect(() => {
    const el = ref.current;
    if (!el) {
      return;
    }
    const onScroll = () => {
      if (readerAtEnd()) {
        setShown(latestNow.current);
      }
    };
    el.addEventListener("scroll", onScroll);
    return () => el.removeEventListener("scroll", onScroll);
  }, [ref, readerAtEnd]);
  const toEnd = () => {
    scrollToEnd();
    setShown(latestNow.current);
  };
  return { ref, shown, held: shown !== latest, toEnd };
}

/** Whether the window matches the CSS media query, as it does now and as it changes. False where the web view cannot
 * tell (no window.matchMedia, as in jsdom). */
export function useMediaQuery(query: string): boolean {
  const subscribe = useCallback(
    (changed: () => void) => {
      const list = mediaQuery(query);
      list?.addEventListener("change", changed);
      return () => list?.removeEventListener("change", changed);
    },
    [query],
  );
  return useSyncExternalStore(subscribe, () => mediaQuery(query)?.matches ?? false);
}

function mediaQuery(query: string): MediaQueryList | null {
  return typeof window.matchMedia === "function" ? window.matchMedia(query) : null;
}

/** Whether the focus is in a field the user types text into (a textarea, a text-like input, or an editable element),
 * as it is now and as it moves. */
export function useTypingFocus(): boolean {
  return useSyncExternalStore(subscribeToFocus, () => takesText(document.activeElement));
}

function subscribeToFocus(moved: () => void): () => void {
  document.addEventListener("focusin", moved);
  document.addEventListener("focusout", moved);
  return () => {
    document.removeEventListener("focusin", moved);
    document.removeEventListener("focusout", moved);
  };
}

// The input types that take no typed text.
const UNTYPED_INPUTS = new Set(["button", "checkbox", "color", "file", "image", "radio", "range", "reset", "submit"]);

function takesText(element: Element | null): boolean {
  if (element instanceof HTMLInputElement) {
    return !UNTYPED_INPUTS.has(element.type);
  }
  return element instanceof HTMLTextAreaElement || (element instanceof HTMLElement && element.isContentEditable);
}

/** A ref callback for the control a view focuses as it shows, given to that control as `ref`. As the element mounts it
 * takes the focus if nothing in the window has it, as when the control acted on to show the view went with the view
 * before it; unlike `autoFocus`, if the user is in another control by then, as on another project's tab while a run
 * just started is not listed yet, the focus stays there. */
export function focusOnShow(element: HTMLElement | null): void {
  if (element && (document.activeElement === null || document.activeElement === document.body)) {
    element.focus();
  }
}

/** Focus the button that opens run in the overview's list, while the list is drawn and shows the run; else leave the
 * focus be. */
export function focusRunButton(run: string): void {
  runButton(run)?.focus();
}

/** Focus the tab of the agent chosen in the run detail shown (RunDetail's, marked data-run-detail, in no hidden
 * panel), or, while that run lists no agent, the detail's own chosen tab; with no run detail shown, leave the focus
 * be. */
export function focusChosenAgent(): void {
  const detail = [...document.querySelectorAll<HTMLElement>("[data-run-detail]")].find((d) => !d.closest("[hidden]"));
  const chosen = (within: string) => detail?.querySelector<HTMLElement>(`${within} [role="tab"][aria-selected="true"]`);
  (chosen("[data-agent-tabs]") ?? chosen(':scope > [role="tablist"] >'))?.focus();
}

/** The button that opens run in the overview's list (RunsOverview's, marked data-opens-run); null while the list is
 * not drawn or does not show the run. */
export function runButton(run: string): HTMLButtonElement | null {
  const buttons = document.querySelectorAll<HTMLButtonElement>("button[data-opens-run]");
  return [...buttons].find((b) => b.dataset.opensRun === run) ?? null;
}

/** What a sweep of the project's runs gave: each run it looked at, the error that kept the server from sweeping, or
 * null while it runs. */
export type Sweep<Run> = { runs: Run[] } | { error: string } | null;

/** How to ask the server for one kind of sweep, `close --all`'s or `forget --all`'s. */
export interface SweepCalls<Run> {
  /** The dry run: what the sweep would do with each run, changing nothing. */
  preview(api: Api, project: Project): Promise<Run[]>;
  /** The real sweep, of the runs previewed lists as the dry run gave them. */
  apply(api: Api, project: Project, previewed: Run[]): Promise<Run[]>;
}

/** A sweep that is previewed, then applied on the user's word, as the clean-up and delete dialogs do. */
export interface PreviewedSweep<Run> {
  /** The dry run's sweep. */
  preview: Sweep<Run>;
  /** The real sweep: undefined until apply is called, then as Sweep says. */
  applied: Sweep<Run> | undefined;
  /** The runs of preview once it gave them; null before, and when it failed. */
  previewed: Run[] | null;
  /** Start the real sweep of previewed. Does nothing while previewed is null. */
  apply(): void;
}

/** A sweep of project's runs by calls, previewed from the time the component mounts and applied on apply. When api,
 * project or calls change, the sweep starts over: no preview and nothing applied, and a new preview, the answer of
 * one superseded or unmounted dropped; the answer of a real sweep already sent still shows. calls should be a module
 * constant, so that it does not change on each render. A failed call shows as its Sweep's error. */
export function usePreviewedSweep<Run>(api: Api, project: Project, calls: SweepCalls<Run>): PreviewedSweep<Run> {
  const [preview, setPreview] = useState<Sweep<Run>>(null);
  const [applied, setApplied] = useState<Sweep<Run> | undefined>(undefined);
  // The api, project and calls that preview and applied are answers for; set again as the render that finds them
  // changed starts over.
  const [sweptFor, setSweptFor] = useState({ api, project, calls });
  if (sweptFor.api !== api || sweptFor.project !== project || sweptFor.calls !== calls) {
    setSweptFor({ api, project, calls });
    setPreview(null);
    setApplied(undefined);
  }
  useEffect(() => {
    let current = true;
    calls.preview(api, project).then(
      (swept) => current && setPreview({ runs: swept }),
      (error: Error) => current && setPreview({ error: error.message }),
    );
    return () => {
      current = false;
    };
  }, [api, project, calls]);
  const previewed = preview && "runs" in preview ? preview.runs : null;
  const apply = () => {
    if (previewed === null) {
      return;
    }
    setApplied(null);
    calls.apply(api, project, previewed).then(
      (swept) => setApplied({ runs: swept }),
      (error: Error) => setApplied({ error: error.message }),
    );
  };
  return { preview, applied, previewed, apply };
}

/** Tell the desktop of each new ask among asks while appWindow does not have the focus: ask the taskbar for the user's
 * attention until the window has the focus again, and show a system notification per ask, "Run <key> needs you" over
 * its askLine. An ask is new the first render asks holds it, and is told of then or never, so one that came while the
 * window had the focus, or that Later put off, never is. An ask that leaves asks is forgotten, so a later one with its
 * id is new. Notifications go through the Tauri shell's notification plugin's own command (OpenProjectDialog says why
 * not its npm package); a window that cannot say whether it has the focus, as in a browser, tells nothing. What fails
 * is logged as a warning: the needs-you dialog shows the ask all the same. */
export function useAskNotices(asks: PlacedAsk[], appWindow: AppWindow) {
  // The ids (placedId) of the asks asks held at the last render.
  const known = useRef<ReadonlySet<string>>(new Set());
  // Whether the taskbar was asked for the user's attention since the window last had the focus. Linux keeps the
  // urgency hint until the app clears it (tao's set_urgency_hint), so the window's focus clears it.
  const attention = useRef(false);
  useEffect(() => {
    const fresh = asks.filter((placed) => !known.current.has(placedId(placed)));
    known.current = new Set(asks.map(placedId));
    if (fresh.length > 0) {
      tellDesktop(fresh, appWindow, attention).catch((error: unknown) => console.warn("could not tell the desktop of an ask:", error));
    }
  });
  useEffect(() => {
    const focused = () => {
      if (attention.current) {
        attention.current = false;
        appWindow.requestUserAttention(null).catch((error: unknown) => console.warn("could not stop asking for attention:", error));
      }
    };
    window.addEventListener("focus", focused);
    return () => window.removeEventListener("focus", focused);
  }, [appWindow]);
}

async function tellDesktop(fresh: PlacedAsk[], appWindow: AppWindow, attention: RefObject<boolean>): Promise<void> {
  if (await appWindow.isFocused()) {
    return;
  }
  attention.current = true;
  const told = await Promise.allSettled([
    appWindow.requestUserAttention(UserAttentionType.Informational),
    ...fresh.map(({ ask }) =>
      // The plugin's command, as its npm package's sendNotification has the web view's Notification send it.
      invoke("plugin:notification|notify", { options: { title: `Run ${ask.record.key} needs you`, body: askLine(ask) } }),
    ),
  ]);
  for (const outcome of told) {
    if (outcome.status === "rejected") {
      console.warn("could not tell the desktop of an ask:", outcome.reason);
    }
  }
}
