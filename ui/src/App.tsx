import { homeDir } from "@tauri-apps/api/path";
import { type ReactNode, type Ref, useCallback, useEffect, useImperativeHandle, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Api, type Connection, type Project } from "./api";
import { About } from "./components/About";
import { CleanUpDialog } from "./components/CleanUpDialog";
import { CloseGuard, type AppWindow, type CloseGuardHandle } from "./components/CloseGuard";
import { useOpenDialogs } from "./components/Dialog";
import { ForgetDialog } from "./components/ForgetDialog";
import { NeedsYouDialog } from "./components/NeedsYouDialog";
import { RunDetail, type RunDetailView } from "./components/RunDetail";
import { RunForm } from "./components/RunForm";
import { OpenProjectDialog } from "./components/OpenProjectDialog";
import { RunsOverview } from "./components/RunsOverview";
import { SettingsDialog } from "./components/SettingsDialog";
import { SetupDialog } from "./components/SetupDialog";
import { Tabs } from "./components/Tabs";
import { UpdateBanner } from "./components/UpdateBanner";
import { WorkflowsDialog } from "./components/WorkflowsDialog";
import { focusChosenAgent, focusOnShow, focusRunButton, runButton, useAskNotices, useMediaQuery, usePrStates, useRunStream } from "./hooks";
import { useProjectTabs, tabLabel } from "./projectTabs";
import { type Ask, type PlacedAsk, runAsks, runGroups, runsNewestFirst, shownAgent } from "./runs";
import { type Shortcut, shortcutOf } from "./shortcuts";
import { UnsavedWork, UnsavedWorkContext } from "./unsaved";

/** The app: the top bar (the logo and name, which open About, then Workflows… and Settings…), a tab for each open
 * project, "+" opening another, and the active project's runs or one run in detail, every tab's kept live while hidden;
 * with no project open, a word on opening one. connect resolves to the sidecar's server, or rejects with why it could
 * not be started; appWindow is the window the app is in, whose close it guards while runs are running or typed work
 * is unsaved (CloseGuard). The projects open once both the server and the home directory are known, or the home
 * directory is known not to be told (useProjectTabs). The keys shortcuts.ts reads act while no dialog is open, from
 * text fields too: New run, a project tab by its place, the next ask of the needs-you dialog's on its agent's tab, and
 * the runs filter, each in or of the project shown. */
export function App({ connect, appWindow }: { connect: () => Promise<Connection>; appWindow: AppWindow }) {
  const [started, setStarted] = useState<{ connection: Connection; home: string | null } | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    Promise.all([connect(), homeDir().catch(() => null)]).then(
      ([connection, home]) => setStarted({ connection, home }),
      (error: unknown) => setFailure(String(error)),
    );
  }, [connect]);
  if (failure) {
    return <p className="problem">Could not start the orchestrator: {failure}</p>;
  }
  return started ? (
    <Connected connection={started.connection} home={started.home} appWindow={appWindow} />
  ) : (
    <p className="loading">Starting the orchestrator…</p>
  );
}

/** What a project's tab shows: the run chosen in detail, null for none, and what that run's detail shows. */
type RunView = { run: string | null } & RunDetailView;

/** What a project's tab shows as it opens, its runs, no run chosen; and a run's detail as it opens, its Handoff files,
 * no agent chosen. */
const NO_RUN_VIEW: RunView = { run: null, tab: "files", agent: null };

/** What App holds of one open project's tab: what it shows, and, as its ProjectRuns last said, how many open runs
 * need the user (runGroups' Needs you) and what they ask of the user (runAsks). */
interface TabState {
  view: RunView;
  needing: number;
  asks: Ask[];
}

/** A tab's state before its ProjectRuns has said anything: its runs shown, nothing asked. */
const NEW_TAB: TabState = { view: NO_RUN_VIEW, needing: 0, asks: [] };

function Connected({
  connection,
  home,
  appWindow,
}: {
  connection: Connection;
  home: string | null;
  appWindow: AppWindow;
}) {
  const api = useMemo(() => new Api(connection), [connection]);
  const [unsaved] = useState(() => new UnsavedWork());
  const closeGuard = useRef<CloseGuardHandle>(null);
  const projects = useProjectTabs(api, connection.project, home);
  const { tabs, active, note } = projects;
  // Each open tab's state, by tabKey; a tab without an entry is NEW_TAB. Removed as the tab closes, so that a project
  // opened again starts from nothing, not from what its closed tab last said.
  const [tabStates, setTabStates] = useState<Record<string, TabState>>({});
  const stateOf = (key: string) => tabStates[key] ?? NEW_TAB;
  // Applies change to the state of the tab keyed key; a change that returns the state it was given renders nothing.
  const changeTab = (key: string, change: (state: TabState) => TabState) =>
    setTabStates((now) => {
      const before = now[key] ?? NEW_TAB;
      const after = change(before);
      return after === before ? now : { ...now, [key]: after };
    });
  const setView = (key: string, view: RunView) => changeTab(key, (state) => ({ ...state, view }));
  // The asks of the open tabs, oldest run first.
  const asks: PlacedAsk[] = tabs
    .flatMap((tab) => {
      const { asks: asked, view } = stateOf(tab.key);
      return asked.map((ask) => {
        const detail = tab.key === active?.key && view.run === ask.record.id && view.tab === "agents";
        const inView = detail && shownAgent(ask.record, view.agent)?.role === ask.role;
        return { ask, project: tab.project, tab: tab.key, inView };
      });
    })
    .sort((a, b) => a.ask.record.id.localeCompare(b.ask.record.id));
  useAskNotices(asks, appWindow);
  // Shows placed's run in its project's tab, on its agent's tab, with the focus there. Rendered at once, so that the
  // agent's tab is there to take the focus, rather than what had it, which may be in the project tab just hidden.
  const openAsk = ({ ask, tab }: PlacedAsk) => {
    flushSync(() => {
      projects.choose(tab);
      setView(tab, { run: ask.record.id, tab: "agents", agent: ask.role });
    });
    focusChosenAgent();
  };
  // The shown project tab's runs, for the keys that act on them; null with no project open.
  const shownRuns = useRef<ProjectRunsHandle>(null);
  const dialogsOpen = useOpenDialogs();
  // What a shortcut of the window's does, as of the latest render, the listener below outliving the render it was added
  // in; true when the key is the window's, which then drops its default. None acts while a dialog is open, as none
  // belongs to one here; Start, the New run form's, is RunForm's.
  const onShortcut = useRef<(shortcut: Shortcut) => boolean>(() => false);
  useEffect(() => {
    onShortcut.current = (shortcut) => {
      if (dialogsOpen > 0 || shortcut === "start") {
        return false;
      }
      if (shortcut === "new-run") {
        shownRuns.current?.newRun();
      } else if (shortcut === "find-runs") {
        shownRuns.current?.findRuns();
      } else if (shortcut === "next-ask") {
        // The ask after the one in view, in the order the needs-you dialog counts them, or the first with none in view.
        const next = asks[(asks.findIndex((placed) => placed.inView) + 1) % asks.length];
        if (next) {
          openAsk(next);
        }
      } else {
        const tab = tabs[shortcut.tab];
        if (tab && tab.key !== active?.key) {
          flushSync(() => projects.choose(tab.key));
          focusChosenProject();
        }
      }
      return true;
    };
  });
  useEffect(() => {
    const listen = (event: KeyboardEvent) => {
      const shortcut = shortcutOf(event);
      if (shortcut !== null && onShortcut.current(shortcut)) {
        event.preventDefault();
      }
    };
    window.addEventListener("keydown", listen);
    return () => window.removeEventListener("keydown", listen);
  }, []);
  const [opening, setOpening] = useState(false);
  // The tab, by tabKey, whose project the setup dialog checks; null while the dialog is closed. It shows while that
  // tab is the active one, and closing the tab closes it.
  const [setupTab, setSetupTab] = useState<string | null>(null);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [workflowsOpen, setWorkflowsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // On start, with a project, the setup dialog opens by itself for the tab active then, unless the server says it
  // need not (setupChecked) or that tab is closed before it answers: a project opened later, even the same one again,
  // was not there at start. When the server cannot tell, the dialog stays closed: Settings' Check setup… still opens
  // it.
  // startTab is the tab the answer may open it for; null with no project at start, or once that tab closed.
  const startTab = useRef(active?.key ?? null);
  useEffect(() => {
    if (startTab.current === null) {
      return;
    }
    let current = true;
    api.setupChecked().then(
      (checked) => {
        const tab = startTab.current;
        if (current && !checked && tab !== null) {
          setSetupTab(tab);
        }
      },
      () => {},
    );
    return () => {
      current = false;
    };
  }, [api]);
  const open = (project: Project) => {
    setOpening(false);
    projects.open(project);
  };
  return (
    <UnsavedWorkContext value={unsaved}>
      <main>
        <header className="top-bar">
          <button
            type="button"
            className="app-badge"
            aria-label="About Octoflow AI"
            onClick={() => setAboutOpen(true)}
          >
            {/* public/logo.svg is docs/logo.svg, held equal by logo.test.tsx; alt is that file's <title>. */}
            <img src="/logo.svg" alt="An octopus holding a terminal, a robot and a chat bubble" />
            <span className="app-name">Octoflow AI</span>
          </button>
          {/* Not in a project's tab: workflows and settings are this computer's, not a project's; Settings only offers
              to check the active project's setup. */}
          <div className="app-actions">
            <button type="button" className="workflows-button" onClick={() => setWorkflowsOpen(true)}>
              Workflows…
            </button>
            <button type="button" className="settings-button" onClick={() => setSettingsOpen(true)}>
              Settings…
            </button>
          </div>
        </header>
        {note !== null && (
          <p className="notice">
            {note.kind === "machine" ? (
              <>
                This project was opened on the machine {note.machine}; the app now runs projects on this computer
                only, and opens {note.cwd} here. Remote machines are a feature of octoflow's command line:{" "}
                <code>octoflow run --machine {note.machine}</code>.
              </>
            ) : (
              <>
                An older app saved the project {note.cwds.length === 1 ? "folder" : "folders"}{" "}
                {note.cwds.map((cwd) => `"${cwd}"`).join(", ")} without / or ~/ in front, so{" "}
                {note.cwds.length === 1 ? "it is" : "they are"} not reopened; open{" "}
                {note.cwds.length === 1 ? "it" : "them"} again by the full path.
              </>
            )}{" "}
            <button type="button" onClick={projects.dismissNote}>
              Dismiss
            </button>
          </p>
        )}
        <UpdateBanner
          version={connection.version}
          leave={(way) => closeGuard.current?.leave(way) ?? Promise.resolve(false)}
        />
        {/* Here, under the top bar, for the notice it shows when the close cannot be guarded; its dialogs are drawn over
            the window wherever it sits. */}
        <CloseGuard
          ref={closeGuard}
          api={api}
          projects={tabs.map((t) => t.project)}
          appWindow={appWindow}
          unsaved={unsaved}
        />
        {active ? (
          <div className="projects">
            <Tabs
              tabs={tabs.map((tab) => ({
                key: tab.key,
                label: <ProjectTabLabel name={tabLabel(tab, tabs)} needing={stateOf(tab.key).needing} />,
                title: tab.project.cwd,
              }))}
              chosen={active.key}
              onChoose={projects.choose}
              onClose={(key) => {
                projects.close(key);
                if (startTab.current === key) {
                  startTab.current = null;
                }
                setSetupTab((tab) => (tab === key ? null : tab));
                setTabStates((now) => Object.fromEntries(Object.entries(now).filter(([tab]) => tab !== key)));
              }}
              end={
                <button type="button" className="open-project" aria-label="Open a project…" title="Open a project…" onClick={() => setOpening(true)}>
                  +
                </button>
              }
              panel={(key) => {
                const tab = tabs.find((t) => t.key === key);
                return (
                  tab && (
                    <ProjectRuns
                      ref={key === active.key ? shownRuns : undefined}
                      api={api}
                      project={tab.project}
                      onNeedsYou={(needing) => changeTab(key, (state) => (state.needing === needing ? state : { ...state, needing }))}
                      onAsks={(asks) => changeTab(key, (state) => (sameAsks(state.asks, asks) ? state : { ...state, asks }))}
                      view={stateOf(key).view}
                      onView={(view) => setView(key, view)}
                      visible={key === active.key}
                    />
                  )
                );
              }}
            />
          </div>
        ) : (
          <Backdrop>
            <p>Open a project folder to see its runs.</p>
            <button type="button" className="primary" onClick={() => setOpening(true)} ref={focusOnShow}>
              Open a project…
            </button>
          </Backdrop>
        )}
        {opening && <OpenProjectDialog near={active?.project.cwd ?? ""} home={home} onOpen={open} onClose={() => setOpening(false)} />}
        {active && setupTab === active.key && (
          <SetupDialog
            api={api}
            project={active.project}
            onClose={() => setSetupTab(null)}
          />
        )}
        {workflowsOpen && <WorkflowsDialog api={api} onClose={() => setWorkflowsOpen(false)} />}
        {aboutOpen && <About version={connection.version} onClose={() => setAboutOpen(false)} />}
        {settingsOpen && (
          <SettingsDialog
            api={api}
            projectSetup={
              active
                ? {
                    name: tabLabel(active, tabs),
                    open: () => {
                      setSettingsOpen(false);
                      setSetupTab(active.key);
                    },
                  }
                : null
            }
            onClose={() => setSettingsOpen(false)}
          />
        )}
        <NeedsYouDialog
          api={api}
          asks={asks}
          onOpenRun={openAsk}
        />
      </main>
    </UnsavedWorkContext>
  );
}

/** Whether before, a tab's asks as Connected holds them, tells all that the app uses of after:
 * the same asks, of runs whose current role and agents are the same. Comparing no more, a tab's runs' heartbeats do
 * not render every tab again. */
function sameAsks(before: Ask[], after: Ask[]): boolean {
  const told = (asks: Ask[]) =>
    asks.map(({ id, record }) => `${id} ${record.role ?? ""} ${record.agents.map((a) => a.role).join(",")}`).join("\n");
  return told(before) === told(after);
}

/** A project tab's name, then, when needing is above 0, a mark with that count of its open runs that need the user. */
function ProjectTabLabel({ name, needing }: { name: string; needing: number }) {
  return (
    <>
      <span className="tab-name">{name}</span>
      {needing > 0 && (
        <>
          {" "}
          <span className="needs-you-mark" aria-hidden="true">
            {needing}
          </span>
          <span className="visually-hidden">{needing === 1 ? "1 run needs you" : `${needing} runs need you`}</span>
        </>
      )}
    </>
  );
}

/** One project's runs, live: the list of them, with the form for a new run and the dialogs that clean up runs and
 * delete closed ones, and the run picked from it, or started, in detail. In a window 1000 px wide or more the two sit
 * side by side, the detail pane empty until a run is chosen; in a narrower one the detail takes the list's place until
 * ‹ Runs. A selected run the stream has not listed shows as no run until it does, with a word on it when it is the run
 * just started. While the server reports a problem with the project, New run… and Clean up runs… are disabled.
 * onNeedsYou is called with how many open runs need the user, the list's Needs you group (runGroups), and onAsks with
 * what they ask of the user (runAsks), whenever that changes, and once as the component mounts. view is the run shown
 * in detail and what its detail shows; onView is called with what the user chooses instead. visible is false while the
 * project's tab is hidden, when the run detail reads nothing (RunDetail). project may be given anew for the same
 * folder, but a mount shows one folder for its life (useRunStream): Tabs keys each panel by its tab's key. ref gets
 * its ProjectRunsHandle, for the keys that act on the project shown. */
function ProjectRuns({
  ref,
  api,
  project,
  onNeedsYou,
  onAsks,
  view,
  onView,
  visible,
}: {
  ref?: Ref<ProjectRunsHandle>;
  api: Api;
  project: Project;
  onNeedsYou: (count: number) => void;
  onAsks: (asks: Ask[]) => void;
  view: RunView;
  onView: (view: RunView) => void;
  visible: boolean;
}) {
  const selected = view.run;
  // The run shown again keeps what its detail shows.
  const setSelected = (run: string | null) => onView(run === view.run ? view : { ...NO_RUN_VIEW, run });
  const [formOpen, setFormOpen] = useState(false);
  const [cleaningUp, setCleaningUp] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  // Whether the overview lists closed runs, and the text of its filter. Kept here, not in the overview, so that they
  // last while a run is shown in detail, and while another tab is (Tabs keeps this mounted); they start false and ""
  // each time a project's tab opens.
  const [showClosed, setShowClosed] = useState(false);
  const [filter, setFilter] = useState("");
  // The id of the run last started from the form; null before one is.
  const [started, setStarted] = useState<string | null>(null);
  // About where the top bar drops its name too (styles.css, .app-name).
  const split = useMediaQuery("(min-width: 1000px)");
  const state = useRunStream(api, project);
  const entry = selected ? state.runs[selected] : undefined;
  // The list is shown while its tab is and no narrow window's run detail takes its place; the detail's badge shows
  // what it last asked.
  const prStates = usePrStates(api, project, visible && (split || !entry));
  const runs = runsNewestFirst(state);
  const needing = runGroups(runs, false).find((g) => g.name === "Needs you")?.runs.length ?? 0;
  useEffect(() => onNeedsYou(needing), [needing, onNeedsYou]);
  const asks = runAsks(runs);
  useEffect(() => onAsks(asks), [asks, onAsks]);
  const openStarted = (run: string) => {
    setFormOpen(false);
    setStarted(run);
    setSelected(run);
  };
  // Back to the overview, with the keyboard where it left: on the run's button while the list shows it, else on the
  // list's first enabled button, which takes the focus as the list shows. Only here, not as the list shows: it also
  // shows again as the Open / Closed toggle lists runs anew, and as a shown run is deleted, when the focus is elsewhere
  // or the run is gone.
  const closeDetail = (run: string) => {
    flushSync(() => setSelected(null));
    focusRunButton(run);
  };
  // The list's column, run-column; null while the detail takes its place.
  const column = useRef<HTMLDivElement | null>(null);
  const columnRef = useCallback((div: HTMLDivElement | null) => {
    column.current = div;
    focusOnShow(firstEnabledButton(div));
  }, []);
  // Beside the list, the pane's content changes under the focus as a run shows there or goes (deleted, or another
  // selected that is not listed yet); focus that went with it goes to the shown run's button in the list, or with none
  // shown to the list's first enabled button.
  const shownRun = entry?.record.id;
  useEffect(() => {
    if (split) {
      focusOnShow(shownRun ? runButton(shownRun) : firstEnabledButton(column.current));
    }
  }, [split, shownRun]);
  const disabled = state.problem !== null;
  const filterField = useRef<HTMLInputElement>(null);
  useImperativeHandle(ref, () => ({
    newRun: () => {
      if (!disabled) {
        setFormOpen(true);
      }
    },
    findRuns: () => {
      // The detail takes the list's place in a narrow window: back to the list first, as ‹ Runs goes.
      if (!split && entry) {
        flushSync(() => setSelected(null));
      }
      filterField.current?.focus();
    },
  }));
  const startedUnlisted = selected !== null && selected === started && !entry;
  // The list's own controls, in the column and in the pane's Backdrop, also change under the focus without the column
  // or the pane's run changing: a problem disables New run…, and Stop waiting goes once pressed. Focus lost with them
  // goes to the column's first enabled button. A control disabled under the focus keeps it in some engines (jsdom
  // among them) rather than leave it to body, so one of these that does counts as lost too; a control of the run detail
  // that is disabled while its request runs, such as Resume, keeps it. After the pane's effect, so that a run listed
  // as its wait ends takes the focus there first.
  useEffect(() => {
    const focused = document.activeElement;
    const lost =
      focused === null ||
      focused === document.body ||
      (focused.matches(":disabled") && focused.closest(".run-column, .run-pane > .no-run") !== null);
    if (lost) {
      firstEnabledButton(column.current)?.focus();
    }
  }, [disabled, startedUnlisted]);
  const waiting = startedUnlisted && (
    <>
      <p className="loading">
        Run {selected} has started but is not listed yet; it opens once it is. If it never is, its log,{" "}
        <code>.octoflow-ai/runs/{selected}/run.log</code> in the project, shows why.
      </p>
      <button type="button" onClick={() => setSelected(null)}>
        Stop waiting
      </button>
    </>
  );
  const list = (
    <>
      <div className="runs-actions">
        {/* The column's first enabled button, one of these or, with both disabled, the overview's Open, which never
         * is, takes the focus as the list shows (columnRef) and as one of the list's own controls loses it (the effect
         * on disabled and startedUnlisted); closeDetail may move it on. */}
        <button type="button" className="primary" disabled={disabled} onClick={() => setFormOpen(true)}>
          New run…
        </button>
        <button type="button" disabled={disabled} onClick={() => setCleaningUp(true)}>
          Clean up runs…
        </button>
        {!split && waiting}
      </div>
      <RunsOverview
        runs={runs}
        onSelect={setSelected}
        current={split ? (shownRun ?? null) : null}
        showClosed={showClosed}
        onShowClosed={setShowClosed}
        onForget={() => setForgetting(true)}
        filter={filter}
        onFilter={setFilter}
        filterRef={filterField}
        prStates={prStates}
      />
    </>
  );
  return (
    <>
      {state.problem && <p className="problem">{state.problem}</p>}
      {formOpen && <RunForm api={api} project={project} onStarted={openStarted} onClose={() => setFormOpen(false)} />}
      {cleaningUp && <CleanUpDialog api={api} project={project} runs={state.runs} onClose={() => setCleaningUp(false)} />}
      {forgetting && <ForgetDialog api={api} project={project} runs={state.runs} onClose={() => setForgetting(false)} />}
      {/* One tree for both layouts, the list and the pane each in a place of its own, so that crossing 1000 px keeps
       * the run detail mounted, its tab, file and draft with it. */}
      <div className={split ? "split" : undefined}>
        {(split || !entry) && <div className="run-column" ref={columnRef}>{list}</div>}
        {(split || entry) && (
          <div className="run-pane">
            {entry ? (
              <RunDetail
                key={entry.record.id}
                api={api}
                project={project}
                entry={entry}
                view={view}
                onView={(shown) => onView({ ...shown, run: entry.record.id })}
                visible={visible}
                onClose={split ? undefined : () => closeDetail(entry.record.id)}
                prState={prStates[entry.record.id]}
              />
            ) : (
              <Backdrop>
                <p>Pick a run on the left, or start one.</p>
                <button type="button" className="primary" disabled={disabled} onClick={() => setFormOpen(true)}>
                  New run…
                </button>
                {waiting}
              </Backdrop>
            )}
          </div>
        )}
      </div>
    </>
  );
}

/** What App may ask of a project tab's runs (ProjectRuns' ref): newRun opens the New run form, unless New run… is
 * disabled; findRuns puts the focus in the runs filter, showing the list in place of a run's detail where the detail
 * has taken its place. */
interface ProjectRunsHandle {
  newRun: () => void;
  findRuns: () => void;
}

/** Focus the tab of the project shown, in the strip of project tabs. */
function focusChosenProject() {
  document.querySelector<HTMLElement>('.projects > .tab-strip > [role="tablist"] > [role="tab"][aria-selected="true"]')?.focus();
}

/** The first button in container that is not disabled, in document order; null with none, or no container. */
function firstEnabledButton(container: HTMLElement | null): HTMLButtonElement | null {
  return container?.querySelector<HTMLButtonElement>("button:enabled") ?? null;
}

/** The logo, large and faded, over children, a word on what to do and the control that does it: the detail pane with
 * no run chosen, and the window with no project open. */
function Backdrop({ children }: { children: ReactNode }) {
  return (
    <div className="no-run">
      {/* Decoration: the top bar's logo names the app. */}
      <img src="/logo.svg" alt="" />
      {children}
    </div>
  );
}
