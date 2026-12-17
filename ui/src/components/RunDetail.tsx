import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import type { Api, PrState, Project, RunFile, RunRecord } from "../api";
import { changesLabel, hasChangesTab, useRunChanges } from "../changes";
import { focusOnShow, useNow } from "../hooks";
import type { RunEntry } from "../runs";
import { blockedLine, formatFileTime, heartbeatAge, isOrchestratorFile, outcome, roundAndRole } from "../runs";
import { AgentPanes } from "./AgentPanes";
import { ChangesView } from "./ChangesView";
import { Failure } from "./Failure";
import type { Outside } from "./OutsideLink";
import { PullRequestLink } from "./PullRequestLink";
import { RunFileView } from "./RunFileView";
import { RunMap } from "./RunMap";
import { Tabs } from "./Tabs";

/** Which of a run detail's tabs is chosen, and the role of the agent chosen in its Agents tab, null for none
 * (AgentPanes then shows the current role's). */
export interface RunDetailView {
  tab: "files" | "agents" | "changes";
  agent: string | null;
}

interface Props {
  api: Api;
  project: Project;
  entry: RunEntry;
  /** What the detail shows; onView is called with what the user chooses instead. */
  view: RunDetailView;
  onView: (view: RunDetailView) => void;
  /** Whether the detail is on screen: false while the project tab it is in is hidden, when it reads nothing. A read that
   * failed is tried again as this turns true. */
  visible: boolean;
  /** Called on ‹ Runs, which takes the focus as the detail opens. Without it, as beside the runs list, the detail has
   * no ‹ Runs and leaves the focus be. */
  onClose?: () => void;
  /** The run's pull request's state, as the runs list last had the server look it up (usePrStates); undefined before
   * it has, or for a run without one. */
  prState?: PrState;
}

/** One run: its header and map, then three tabs, Handoff files, Agents and Changes, chosen as view says. The first
 * holds the run's files for the human, with the orchestrator's own (isOrchestratorFile) folded away below them, and the
 * selected one rendered, the newest file for the human until one is chosen; the second its agents (AgentPanes); the
 * third what the run changed (ChangesView), whose list is read whenever the detail is visible, for the tab's count,
 * and which is left out, the files shown in its place, for a run with no base. */
export function RunDetail({ api, project, entry, view, onView, visible, onClose, prState }: Props) {
  const { record, files } = entry;
  const changes = useRunChanges(api, project, record, "run", visible);
  const withChanges = hasChangesTab(changes);
  const tab = view.tab === "changes" && !withChanges ? "files" : view.tab;
  // The file times' day: a time on another day shows its date too. Read as the detail renders, not ticking.
  const now = new Date();
  const [chosen, setChosen] = useState<string | null>(null);
  const handoffs = files?.filter((f) => !isOrchestratorFile(f.name)) ?? [];
  const others = files?.filter((f) => isOrchestratorFile(f.name)) ?? [];
  const file = files?.find((f) => f.name === chosen) ?? handoffs.at(-1);
  const list = (label: string, shown: RunFile[]) => (
    <ul className="files" aria-label={label}>
      {shown.map((f) => (
        <li key={f.name}>
          <button
            type="button"
            aria-label={`${f.name}, changed ${new Date(f.mtime * 1000).toLocaleString()}`}
            aria-current={f.name === file?.name ? "true" : undefined}
            onClick={() => setChosen(f.name)}
          >
            {f.name}
            <time dateTime={new Date(f.mtime * 1000).toISOString()}>{formatFileTime(f.mtime, now)}</time>
          </button>
        </li>
      ))}
    </ul>
  );
  return (
    // data-run-detail and the tabs as the section's children are what focusChosenAgent (hooks.ts) finds.
    <section className="detail" aria-label={`run ${record.key}`} data-run-detail>
      <header>
        {onClose && (
          // Focused as the view opens, the first control in it.
          <button type="button" onClick={onClose} ref={focusOnShow}>
            ‹ Runs
          </button>
        )}
        <h2 title={record.id}>{record.key}</h2>
        <p className="task">{record.task}</p>
        <Status entry={entry} />
        {record.waiting?.reason === "blocked" && <p className="blocked">{blockedLine(record.waiting.detail)}</p>}
        {record.backend === "acp" && record.condition === "running" && <StopButton api={api} project={project} run={record.id} />}
        {record.resumable && record.backend === "acp" && <ResumeButton api={api} project={project} record={record} />}
        <OpenFolderButton project={project} record={record} />
        {record.pr && (
          <p>
            Pull request{" "}
            <PullRequestLink url={record.pr.url} state={prState} />
          </p>
        )}
        {/* Worded as the engine's summary.md and show word it (NOTHING_TO_PUBLISH in engine/src/state.rs). */}
        {!record.pr && record.nothing_to_publish && (
          <p className="no-pr">No pull request: nothing tracked changed since the base, so there was nothing to publish.</p>
        )}
      </header>
      <RunMap record={record} />
      {/* Every tab's panel stays mounted, so going to the files and back keeps the agent chosen and a reply typed; each
       * reads only while it is shown, its project tab with it, but for the Changes list, read while the detail is. */}
      <Tabs
        tabs={[
          { key: "files", label: `Handoff files · ${handoffs.length}` },
          { key: "agents", label: `Agents · ${record.agents.length}` },
          ...(withChanges ? [{ key: "changes" as const, label: changesLabel(changes) }] : []),
        ]}
        chosen={tab}
        onChoose={(tab) => onView({ ...view, tab })}
        panel={(key) =>
          key === "changes" ? (
            <ChangesView api={api} project={project} record={record} read={changes} visible={visible && tab === "changes"} />
          ) : key === "agents" ? (
            <AgentPanes
              api={api}
              project={project}
              record={record}
              chosen={view.agent}
              onChoose={(agent) => onView({ ...view, agent })}
              visible={visible && tab === "agents"}
            />
          ) : (
            <div className="files-and-file">
              <div className="file-lists">
                {handoffs.length > 0 && list("handoff files", handoffs)}
                {others.length > 0 && (
                  <details className="run-files">
                    <summary>The orchestrator's files ({others.length})</summary>
                    {list("the orchestrator's files", others)}
                  </details>
                )}
              </div>
              {file ? (
                <RunFileView api={api} project={project} run={record.id} file={file} visible={visible && tab === "files"} />
              ) : (
                <p className="empty">{files ? "No handoff file yet." : "Loading…"}</p>
              )}
            </div>
          )
        }
      />
    </section>
  );
}

/** The run's round, role and outcome, its heartbeat aged to the clock, an error with its line breaks and in the error
 * colour, its closing not. The rest of the run detail changes only with the run, so the clock's tick re-renders this
 * line alone, not the octopus, the handoff file or the agents. */
function Status({ entry }: { entry: RunEntry }) {
  const now = useNow();
  const { record } = entry;
  const { was, closing } = outcome(record, heartbeatAge(entry, now));
  return (
    <p className="status">
      {roundAndRole(record).map((part) => `${part} · `)}
      <span className={record.error ? "problem error" : undefined}>{was}</span>
      {closing}
    </p>
  );
}

/** Stop, for a desktop app's run that is running: one click stops run as Stop all does (Api.stopRun), with no
 * question, since Resume continues it. The run's next record, from the event stream, shows it interrupted, and Resume
 * takes Stop's place. While the request is under way, which can take a minute, Stop cannot be clicked again; a stop
 * that failed says why below it, and can be tried again. RunDetail is keyed by its run, so an answer never lands on
 * another run's Stop. */
function StopButton({ api, project, run }: { api: Api; project: Project; run: string }) {
  const [stopping, setStopping] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const stop = () => {
    setStopping(true);
    setProblem(null);
    api.stopRun(project, run).then(
      (stopped) => {
        setStopping(false);
        setProblem(stopped?.error ?? null);
      },
      (e: unknown) => {
        setStopping(false);
        setProblem(e instanceof Error ? e.message : String(e));
      },
    );
  };
  return (
    <>
      <p className="stop">
        <button type="button" onClick={stop} disabled={stopping}>
          {stopping ? "Stopping…" : "Stop"}
        </button>
      </p>
      {problem && <Failure>{problem}</Failure>}
    </>
  );
}

/** Open folder, which shows the run's folder, its worktree or else the project's checkout, in the system's file
 * manager (the shell's `open_outside`), shown only while the shell finds that folder (`run_folder_exists`): asked
 * again at each record of the run the detail is given, as a worktree run's worktree comes only after the run started
 * and may go while it is still listed, and at each failed open. Why the last click could not open it shows below it,
 * also once the button is hidden for it, until it is clicked again. */
function OpenFolderButton({ project, record }: { project: Project; record: RunRecord }) {
  const { cwd } = project;
  const run = record.id;
  // How many opens failed, so that each failure asks the shell again whether the folder is still there.
  const [failures, setFailures] = useState(0);
  // Whether the shell last said the folder is there; false until it answers, and when it cannot be asked.
  const [there, setThere] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    invoke<boolean>("run_folder_exists", { folder: { project: cwd, run } }).then(
      (found) => current && setThere(found),
      () => current && setThere(false),
    );
    return () => {
      current = false;
    };
    // record is a new object for each record the event stream sends, which it sends only when the run changed.
  }, [cwd, run, record, failures]);
  if (!there && !problem) return null;
  const open = () => {
    setProblem(null);
    const target: Outside = { "run-folder": { project: cwd, run } };
    invoke("open_outside", { target }).catch((e: unknown) => {
      setProblem(String(e));
      setFailures((n) => n + 1);
    });
  };
  return (
    <>
      {there && (
        <p className="open-folder">
          <button type="button" onClick={open} title="Open the run's folder in the file manager">
            Open folder
          </button>
        </p>
      )}
      {problem && <Failure>Could not open it: {problem}</Failure>}
    </>
  );
}

/** Resume, for a desktop app's run a resume would take up (RunRecord.resumable), and why the last resume failed. The
 * run's next record, from the event stream, shows it resumed. From the click until that record comes, the resume
 * fails, or the user stops waiting for a resume the server did not see take the run up, Resume cannot be clicked
 * again: the server would refuse a second resume while the first is still starting (POST /resume). */
function ResumeButton({ api, project, record }: { api: Api; project: Project; record: RunRecord }) {
  // The record shown when the resume now under way was asked for; null when none is. The stream sends a run's record
  // only when it changes, so while this is still the record shown, the resume has not shown in it yet.
  const [clickedOn, setClickedOn] = useState<RunRecord | null>(null);
  // True when the resume under way started but had not taken the run up by the end of the server's wait.
  const [unlisted, setUnlisted] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  // The number of the latest click: an earlier click's answer, come late, must not undo a later one's state.
  const clicks = useRef(0);
  const resuming = clickedOn === record;
  const resume = () => {
    const click = ++clicks.current;
    setClickedOn(record);
    setUnlisted(false);
    setProblem(null);
    api.resumeRun(project, record.id).then(
      (listed) => {
        if (click === clicks.current) setUnlisted(!listed);
      },
      (e: unknown) => {
        if (click !== clicks.current) return;
        setClickedOn(null);
        setProblem(e instanceof Error ? e.message : String(e));
      },
    );
  };
  return (
    <>
      <p className="resume">
        <button type="button" className="primary" onClick={resume} disabled={resuming}>
          {resuming ? "Resuming…" : "Resume"}
        </button>
        {resuming && unlisted && (
          <>
            <span className="note">
              {" "}
              The resume has started, but the run does not show it yet. If it never does, its log,{" "}
              <code>.octoflow-ai/runs/{record.id}/run.log</code> in the project, shows why; until it takes the run up
              or exits, another resume is refused.
            </span>{" "}
            <button type="button" onClick={() => setClickedOn(null)}>
              Stop waiting
            </button>
          </>
        )}
      </p>
      {problem && <Failure>{problem}</Failure>}
    </>
  );
}
