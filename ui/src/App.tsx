import { type ReactNode, type RefObject, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Api, type Connection, type Project } from "./api";
import { About } from "./components/About";
import { CleanUpDialog } from "./components/CleanUpDialog";
import { CloseGuard, type AppWindow } from "./components/CloseGuard";
import { ForgetDialog } from "./components/ForgetDialog";
import { ProjectBar } from "./components/ProjectBar";
import { RunDetail } from "./components/RunDetail";
import { RunForm } from "./components/RunForm";
import { RunsOverview } from "./components/RunsOverview";
import { SettingsDialog } from "./components/SettingsDialog";
import { SetupDialog } from "./components/SetupDialog";
import { WorkflowsDialog } from "./components/WorkflowsDialog";
import { focusOnShow, focusRunButton, runButton, useMediaQuery, useRunStream } from "./hooks";
import { runsNewestFirst } from "./runs";
import { UnsavedWork, UnsavedWorkContext } from "./unsaved";

// The project last opened, kept per viewer across starts.
const PROJECT_KEY = "orchestrator.project";

/** The project last opened, else fallback's (a project with an empty cwd when there is neither), and the herdr
 * machine it was saved with, which an app before 0.94.0 ran a project on and this one does not; null for none. */
function savedProject(fallback: string | null): { project: Project; machine: string | null } {
  try {
    const saved = JSON.parse(localStorage.getItem(PROJECT_KEY) ?? "null") as { cwd?: unknown; machine?: unknown } | null;
    if (saved && typeof saved.cwd === "string") {
      const machine = typeof saved.machine === "string" && saved.machine !== "" ? saved.machine : null;
      return { project: { cwd: saved.cwd }, machine };
    }
  } catch {
    // Storage may be unavailable or hold something else; the fallback will do.
  }
  return { project: { cwd: fallback ?? "" }, machine: null };
}

/** Save project as the one to reopen once the server says it can read it (Api.runsProblem), unless latest, when the
 * answer comes, no longer names project, as after another project opened since. A project the server refuses is no
 * longer saved, if it was, so that a folder deleted or moved since it was saved is not reopened at every start. An
 * answer that never comes changes nothing. */
function rememberIfRead(api: Api, project: Project, latest: RefObject<Project>): void {
  api.runsProblem(project).then(
    (why) => {
      if (latest.current !== project) {
        return;
      }
      if (why === null) {
        saveProject(project);
      } else if (savedCwd() === project.cwd) {
        forgetProject();
      }
    },
    () => {},
  );
}

/** The folder of the project saved as the one to reopen; "" when none is. */
function savedCwd(): string {
  return savedProject(null).project.cwd;
}

function forgetProject(): void {
  try {
    localStorage.removeItem(PROJECT_KEY);
  } catch {
    // Remembering the project is a convenience.
  }
}

function saveProject(project: Project): void {
  try {
    localStorage.setItem(PROJECT_KEY, JSON.stringify(project));
  } catch {
    // Remembering the project is a convenience.
  }
}

/** The app: the top bar (the project switcher, the logo and name, which open About, then Workflows… and Settings…),
 * and the project's runs or one run in detail. connect resolves to the sidecar's server, or rejects with why it could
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
  const [saved] = useState(() => savedProject(connection.project));
  const [project, setProject] = useState(saved.project);
  // The machine the project was saved with, while the note that the app runs no project on one is shown: until it is
  // dismissed or another project opens. Saved again without it, so the note shows once.
  const [droppedMachine, setDroppedMachine] = useState(saved.machine);
  useEffect(() => {
    if (saved.machine !== null) {
      saveProject(saved.project);
    }
  }, [saved]);
  const [settingUp, setSettingUp] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
  const [workflowsOpen, setWorkflowsOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // On start, with a project, the setup dialog opens by itself unless the server says it need not (setupChecked).
  // When the server cannot tell, the dialog stays closed: "Check setup…" still opens it.
  const [startedWithProject] = useState(project.cwd !== "");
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
  // The project opened last, the one shown at start until the user opens another: rememberIfRead saves only it.
  const latest = useRef(saved.project);
  // A saved project is checked again at start, so that one the server now refuses is forgotten; a project the app
  // fell back to, not saved, stays unsaved until the user opens it.
  useEffect(() => {
    if (saved.project.cwd !== "" && savedCwd() === saved.project.cwd) {
      rememberIfRead(api, saved.project, latest);
    }
  }, [api, saved]);
  const open = (next: Project) => {
    latest.current = next;
    rememberIfRead(api, next, latest);
    setProject(next);
    setDroppedMachine(null);
  };
  return (
    <UnsavedWorkContext value={unsaved}>
      <main>
        <header className="top-bar">
          <ProjectBar project={project} onOpen={open} onCheckSetup={() => setSettingUp(true)} />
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
          {/* Beside the project, not in its form: workflows and settings are this computer's, not a project's. */}
          <div className="app-actions">
            <button type="button" className="workflows-button" onClick={() => setWorkflowsOpen(true)}>
              Workflows…
            </button>
            <button type="button" className="settings-button" onClick={() => setSettingsOpen(true)}>
              Settings…
            </button>
          </div>
        </header>
        {droppedMachine !== null && (
          <p className="notice">
            This project was opened on the machine {droppedMachine}; the app now runs projects on this computer only, and
            opens {saved.project.cwd} here. Remote machines are a feature of octoflow's command line:{" "}
            <code>octoflow run --machine {droppedMachine}</code>.{" "}
            <button type="button" onClick={() => setDroppedMachine(null)}>
              Dismiss
            </button>
          </p>
        )}
        {project.cwd ? (
          // Keyed by the project, so opening another one starts from its overview.
          <ProjectRuns key={project.cwd} api={api} project={project} />
        ) : (
          <p className="empty">Open a project folder to see its runs.</p>
        )}
        {settingUp && project.cwd && (
          // Keyed by the project, so that a dialog left open across a change of project checks the new one.
          <SetupDialog key={`setup:${project.cwd}`} api={api} project={project} onClose={() => setSettingUp(false)} />
        )}
        {workflowsOpen && <WorkflowsDialog api={api} onClose={() => setWorkflowsOpen(false)} />}
        {aboutOpen && <About version={connection.version} onClose={() => setAboutOpen(false)} />}
        {settingsOpen && <SettingsDialog api={api} onClose={() => setSettingsOpen(false)} />}
        <CloseGuard api={api} projects={[project]} appWindow={appWindow} unsaved={unsaved} />
      </main>
    </UnsavedWorkContext>
  );
}

/** One project's runs, live: the list of them, with the form for a new run and the dialogs that clean up runs and
 * delete closed ones, and the run picked from it, or started, in detail. In a window 1000 px wide or more the two sit
 * side by side, the detail pane empty until a run is chosen; in a narrower one the detail takes the list's place until
 * ‹ Runs. A selected run the stream has not listed shows as no run until it does, with a word on it when it is the run
 * just started. While the server reports a problem with the project, New run… and Clean up runs… are disabled. */
function ProjectRuns({ api, project }: { api: Api; project: Project }) {
  const [selected, setSelected] = useState<string | null>(null);
  const [formOpen, setFormOpen] = useState(false);
  const [cleaningUp, setCleaningUp] = useState(false);
  const [forgetting, setForgetting] = useState(false);
  // Whether the overview lists closed runs. Kept here, not in the overview, so that it lasts while a run is shown in
  // detail; it starts false each time a project opens, as ProjectRuns is keyed by the project.
  const [showClosed, setShowClosed] = useState(false);
  // The id of the run last started from the form; null before one is.
  const [started, setStarted] = useState<string | null>(null);
  // About where the top bar drops its name too (styles.css, .app-name).
  const split = useMediaQuery("(min-width: 1000px)");
  const state = useRunStream(api, project);
  const entry = selected ? state.runs[selected] : undefined;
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
        {!split && waiting}
      </div>
      <RunsOverview
        runs={runsNewestFirst(state)}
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
              <NoRunChosen disabled={disabled} onNewRun={() => setFormOpen(true)} waiting={waiting} />
            )}
          </div>
        )}
      </div>
    </>
  );
}

/** The detail pane beside the runs list while no run is chosen: the logo, large and faded, a word on what to do, and
 * New run…, disabled when disabled says; then waiting, the word on a run started but not listed yet, if any. */
function NoRunChosen({ disabled, onNewRun, waiting }: { disabled: boolean; onNewRun: () => void; waiting: ReactNode }) {
  return (
    <div className="no-run">
      {/* Decoration: the top bar's logo names the app. */}
      <img src="/logo.svg" alt="" />
      <p>Pick a run on the left, or start one.</p>
      <button type="button" className="primary" disabled={disabled} onClick={onNewRun}>
        New run…
      </button>
      {waiting}
    </div>
  );
}
