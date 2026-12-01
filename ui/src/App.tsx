import { type ReactNode, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Api, type Connection, type Project } from "./api";
import { About } from "./components/About";
import { CleanUpDialog } from "./components/CleanUpDialog";
import { CloseGuard, type AppWindow } from "./components/CloseGuard";
import { ForgetDialog } from "./components/ForgetDialog";
import { RunDetail } from "./components/RunDetail";
import { RunForm } from "./components/RunForm";
import { OpenProjectDialog } from "./components/OpenProjectDialog";
import { RunsOverview } from "./components/RunsOverview";
import { SettingsDialog } from "./components/SettingsDialog";
import { SetupDialog } from "./components/SetupDialog";
import { Tabs } from "./components/Tabs";
import { WorkflowsDialog } from "./components/WorkflowsDialog";
import { focusOnShow, focusRunButton, runButton, useMediaQuery, useRunStream } from "./hooks";
import { useProjectTabs, tabLabel } from "./projectTabs";
import { runGroups, runsNewestFirst } from "./runs";
import { UnsavedWork, UnsavedWorkContext } from "./unsaved";

/** The app: the top bar (the logo and name, which open About, then Workflows… and Settings…), a tab for each open
 * project, "+" opening another, and the active project's runs or one run in detail, every tab's kept live while hidden;
 * with no project open, a word on opening one. connect resolves to the sidecar's server, or rejects with why it could
 * not be started; appWindow is the window the app is in, whose close it guards while runs are running or typed work
 * is unsaved (CloseGuard). */
export function App({ connect, appWindow }: { connect: () => Promise<Connection>; appWindow: AppWindow }) {
  const [connection, setConnection] = useState<Connection | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  useEffect(() => {
    connect().then(setConnection, (error: unknown) => setFailure(String(error)));
  }, [connect]);
  if (failure) {
    return <p className="problem">Could not start the orchestrator: {failure}</p>;
  }
  return connection ? (
    <Connected connection={connection} appWindow={appWindow} />
  ) : (
    <p className="loading">Starting the orchestrator…</p>
  );
}

function Connected({ connection, appWindow }: { connection: Connection; appWindow: AppWindow }) {
  const api = useMemo(() => new Api(connection), [connection]);
  const [unsaved] = useState(() => new UnsavedWork());
  const projects = useProjectTabs(api, connection.project);
  const { tabs, active, machineNote } = projects;
  // How many open runs need the user in each tab's project, by tabKey, as its ProjectRuns last said; a closed tab's
  // count stays until the project opens again and says anew.
  const [needingByTab, setNeedingByTab] = useState<Record<string, number>>({});
  const [opening, setOpening] = useState(false);
  const [settingUp, setSettingUp] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [workflowsOpen, setWorkflowsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // On start, with a project, the setup dialog opens by itself, for the active one only, unless the server says it
  // need not (setupChecked). When the server cannot tell, the dialog stays closed: "Check setup…" still opens it.
  const [startedWithProject] = useState(active !== null);
  useEffect(() => {
    if (!startedWithProject) {
      return;
    }
    let current = true;
    api.setupChecked().then(
      (checked) => current && !checked && setSettingUp(true),
      () => {},
    );
    return () => {
      current = false;
    };
  }, [api, startedWithProject]);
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
          {/* Not in a project's tab: workflows and settings are this computer's, not a project's. */}
          <div className="app-actions">
            <button type="button" className="workflows-button" onClick={() => setWorkflowsOpen(true)}>
              Workflows…
            </button>
            <button type="button" className="settings-button" onClick={() => setSettingsOpen(true)}>
              Settings…
            </button>
          </div>
        </header>
        {machineNote !== null && (
          <p className="notice">
            This project was opened on the machine {machineNote.machine}; the app now runs projects on this computer
            only, and opens {machineNote.cwd} here. Remote machines are a feature of octoflow's command line:{" "}
            <code>octoflow run --machine {machineNote.machine}</code>.{" "}
            <button type="button" onClick={projects.dismissMachineNote}>
              Dismiss
            </button>
          </p>
        )}
        {active ? (
          <div className="projects">
            <Tabs
              tabs={tabs.map((tab) => ({
                key: tab.key,
                label: <ProjectTabLabel name={tabLabel(tab, tabs)} needing={needingByTab[tab.key] ?? 0} />,
                title: tab.project.cwd,
              }))}
              chosen={active.key}
              onChoose={projects.choose}
              onClose={projects.close}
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
                      api={api}
                      project={tab.project}
                      onNeedsYou={(count) => setNeedingByTab((now) => (now[key] === count ? now : { ...now, [key]: count }))}
                      onCheckSetup={() => setSettingUp(true)}
                    />
                  )
                );
              }}
            />
          </div>
        ) : (
          <Backdrop>
            <p>Open a project folder to see its runs.</p>
            <button type="button" className="primary" onClick={() => setOpening(true)}>
              Open a project…
            </button>
          </Backdrop>
        )}
        {opening && <OpenProjectDialog near={active?.project.cwd ?? ""} onOpen={open} onClose={() => setOpening(false)} />}
        {settingUp && active && (
          // Keyed by the project, so that a dialog left open across a change of project checks the new one.
          <SetupDialog
            key={`setup:${active.key}`}
            api={api}
            project={active.project}
            onClose={() => setSettingUp(false)}
          />
        )}
        {workflowsOpen && <WorkflowsDialog api={api} onClose={() => setWorkflowsOpen(false)} />}
        {aboutOpen && <About version={connection.version} onClose={() => setAboutOpen(false)} />}
        {settingsOpen && <SettingsDialog api={api} onClose={() => setSettingsOpen(false)} />}
        <CloseGuard api={api} projects={tabs.map((t) => t.project)} appWindow={appWindow} unsaved={unsaved} />
      </main>
    </UnsavedWorkContext>
  );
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
 * just started. While the server reports a problem with the project, New run… and Clean up runs… are disabled; Check
 * setup… calls onCheckSetup. onNeedsYou is called with how many open runs need the user, the list's Needs you group
 * (runGroups), whenever that changes, and once as the component mounts. */
function ProjectRuns({
  api,
  project,
  onNeedsYou,
  onCheckSetup,
}: {
  api: Api;
  project: Project;
  onNeedsYou: (count: number) => void;
  onCheckSetup: () => void;
}) {
  const [selected, setSelected] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [cleaningUp, setCleaningUp] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  // Whether the overview lists closed runs. Kept here, not in the overview, so that it lasts while a run is shown in
  // detail; it starts false each time a project's tab opens.
  const [showClosed, setShowClosed] = useState(false);
  // The id of the run last started from the form; null before one is.
  const [started, setStarted] = useState<string | null>(null);
  // About where the top bar drops its name too (styles.css, .app-name).
  const split = useMediaQuery("(min-width: 1000px)");
  const state = useRunStream(api, project);
  const entry = selected ? state.runs[selected] : undefined;
  const runs = runsNewestFirst(state);
  const needing = runGroups(runs, false).find((g) => g.name === "Needs you")?.runs.length ?? 0;
  useEffect(() => onNeedsYou(needing), [needing, onNeedsYou]);
  const openStarted = (run: string) => {
    setFormOpen(false);
    setStarted(run);
    setSelected(run);
  };
  // Back to the overview, with the keyboard where it left: on the run's button while the list shows it, else on New
  // run…, which takes the focus as the overview shows. Only here, not as the list shows: it also shows again as the
  // Open / Closed toggle lists runs anew, and as a shown run is deleted, when the focus is elsewhere or the run is gone.
  const closeDetail = (run: string) => {
    flushSync(() => setSelected(null));
    focusRunButton(run);
  };
  const newRun = useRef<HTMLButtonElement | null>(null);
  const newRunRef = useCallback((button: HTMLButtonElement | null) => {
    newRun.current = button;
    focusOnShow(button);
  }, []);
  // Beside the list, the pane's content changes under the focus as a run shows there or goes (deleted, or another
  // selected that is not listed yet); focus that went with it goes to the shown run's button in the list, or with none
  // shown to the list's New run….
  const shownRun = entry?.record.id;
  useEffect(() => {
    if (split) {
      focusOnShow(shownRun ? runButton(shownRun) : newRun.current);
    }
  }, [split, shownRun]);
  const disabled = state.problem !== null;
  const waiting = selected !== null && selected === started && !entry && (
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
        {/* Focused as the list shows, the first control in it; closeDetail may move it on. */}
        <button type="button" className="primary" disabled={disabled} onClick={() => setFormOpen(true)} ref={newRunRef}>
          New run…
        </button>
        <button type="button" disabled={disabled} onClick={() => setCleaningUp(true)}>
          Clean up runs…
        </button>
        <button type="button" onClick={onCheckSetup}>
          Check setup…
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
        {(split || !entry) && <div className="run-column">{list}</div>}
        {(split || entry) && (
          <div className="run-pane">
            {entry ? (
              <RunDetail
                key={entry.record.id}
                api={api}
                project={project}
                entry={entry}
                onClose={split ? undefined : () => closeDetail(entry.record.id)}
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
