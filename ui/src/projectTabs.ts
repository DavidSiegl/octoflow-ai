import { useCallback, useEffect, useState } from "react";
import type { Api, Project } from "./api";

// The open projects and the active one, kept per viewer across starts: { projects: Project[], active: string }, active
// a tabKey of one of them.
const TABS_KEY = "orchestrator.projects";
// The one project an app before project tabs reopens: written for such an app with the project saved as active under
// TABS_KEY (save), and read once, when no tabs are saved, from such an app's last start, with the herdr machine an app
// before 0.94.0 saved.
const PROJECT_KEY = "orchestrator.project";

/** An open project's tab. */
export interface ProjectTab {
  /** What tells the tab from the others: tabKey of its project. */
  key: string;
  project: Project;
  /** True when the project reopens at the next start: it was restored and the server has not refused it since, or
   * the server said it can read it. False for a project opened whose answer has not come, one the server refused,
   * and the checkout's project the app fell back to, until the user opens it. */
  kept: boolean;
}

/** The machine a project restored from an older app was saved with, while the note that the app runs no project on
 * one is shown. */
export interface MachineNote {
  machine: string;
  cwd: string;
}

/** The app's project tabs, with the operations the user performs on them. */
export interface ProjectTabs {
  /** The open projects, in the strip's order. */
  tabs: ProjectTab[];
  /** The tab shown; null exactly when tabs is empty. */
  active: ProjectTab | null;
  /** Shown until dismissed or a project is opened; null when there is no note. */
  machineNote: MachineNote | null;
  /** Shows project: in its tab if one is open, its project replaced by this one so that a stream the server refused
   * opens again, else in a new tab at the end. The server is asked whether it can read the project, which decides
   * whether it reopens at the next start. */
  open(project: Project): void;
  /** Shows the tab keyed key; nothing when there is none. */
  choose(key: string): void;
  /** Closes the tab keyed key, asking nothing; when it was active, the tab after it becomes active, else the one
   * before. Nothing when there is none. */
  close(key: string): void;
  /** Hides machineNote; changes nothing saved. */
  dismissMachineNote(): void;
}

/** What tells projects apart: their folder as given, without a trailing "/". One folder given as `~/x` and as its
 * absolute path counts twice, so OpenProjectDialog expands the `~` of a folder it opens; a `~` stays only in one it
 * opened while the home directory could not be told, and in one an older app saved. */
export function tabKey(project: Project): string {
  return project.cwd.replace(/(.)\/+$/, "$1");
}

/** The tabs open at the last start, kept from one start to the next as `ProjectTab.kept` says, and the operations on
 * them. They are restored with the active one; a project only an older app saved opens as the one tab; with neither,
 * fallback opens, unless it is null. Each restored project is asked of the server again, so that one it now refuses,
 * as a folder deleted or moved since, is not reopened at the start after. An answer that never comes changes
 * nothing. */
export function useProjectTabs(api: Api, fallback: string | null): ProjectTabs {
  const [restored] = useState(() => restore(fallback));
  const [tabs, setTabs] = useState(restored.tabs);
  const [activeKey, setActiveKey] = useState(restored.active);
  const [machineNote, setMachineNote] = useState(restored.machineNote);
  // Every change is written at once, also the first render's: a project saved with a machine is saved again without
  // it, so the note shows once.
  useEffect(() => save(tabs, activeKey), [tabs, activeKey]);
  const check = useCallback(
    (project: Project) => {
      const key = tabKey(project);
      api.runsProblem(project).then(
        (why) => setTabs((now) => now.map((t) => (t.key === key ? { ...t, kept: why === null } : t))),
        () => {},
      );
    },
    [api],
  );
  useEffect(() => {
    for (const tab of restored.tabs) {
      if (tab.kept) {
        check(tab.project);
      }
    }
  }, [restored, check]);
  const open = (project: Project) => {
    const key = tabKey(project);
    setMachineNote(null);
    setActiveKey(key);
    setTabs((now) =>
      now.some((t) => t.key === key)
        ? now.map((t) => (t.key === key ? { ...t, project } : t))
        : [...now, { key, project, kept: false }],
    );
    check(project);
  };
  const choose = (key: string) => {
    if (tabs.some((t) => t.key === key)) {
      setActiveKey(key);
    }
  };
  const close = (key: string) => {
    const at = tabs.findIndex((t) => t.key === key);
    if (at < 0) {
      return;
    }
    const rest = tabs.filter((t) => t.key !== key);
    setTabs(rest);
    if (activeKey === key) {
      setActiveKey((rest[at] ?? rest[at - 1])?.key ?? null);
    }
  };
  return {
    tabs,
    active: tabs.find((t) => t.key === activeKey) ?? null,
    machineNote,
    open,
    choose,
    close,
    dismissMachineNote: () => setMachineNote(null),
  };
}

/** What tab shows as its name among tabs: its folder's last name, with the parent's before it when another tab's
 * folder has the same last name. */
export function tabLabel(tab: ProjectTab, tabs: ProjectTab[]): string {
  const [name, parent] = lastNames(tab.key);
  const shared = tabs.some((t) => t.key !== tab.key && lastNames(t.key)[0] === name);
  return shared && parent ? `${parent}/${name}` : name;
}

/** The last name in the folder path key and the one before it, "" for none; key itself as the last name when it has
 * none, as "~" or "/". */
function lastNames(key: string): [string, string] {
  const names = key.split("/");
  return [names.at(-1) || key, names.at(-2) ?? ""];
}

function restore(fallback: string | null): { tabs: ProjectTab[]; active: string | null; machineNote: MachineNote | null } {
  const saved = readSaved(TABS_KEY) as { projects?: unknown; active?: unknown } | null;
  const projects = Array.isArray(saved?.projects) ? saved.projects : [];
  const tabs: ProjectTab[] = [];
  for (const p of projects as { cwd?: unknown }[]) {
    if (typeof p?.cwd === "string" && p.cwd !== "" && !tabs.some((t) => t.key === tabKey({ cwd: p.cwd as string }))) {
      tabs.push({ key: tabKey({ cwd: p.cwd }), project: { cwd: p.cwd }, kept: true });
    }
  }
  const first = tabs[0];
  if (first) {
    const active = tabs.find((t) => t.key === saved?.active)?.key ?? first.key;
    return { tabs, active, machineNote: null };
  }
  const old = readSaved(PROJECT_KEY) as { cwd?: unknown; machine?: unknown } | null;
  if (typeof old?.cwd === "string" && old.cwd !== "") {
    const project = { cwd: old.cwd };
    const machine = typeof old.machine === "string" && old.machine !== "" ? old.machine : null;
    return {
      tabs: [{ key: tabKey(project), project, kept: true }],
      active: tabKey(project),
      machineNote: machine === null ? null : { machine, cwd: old.cwd },
    };
  }
  if (fallback) {
    const project = { cwd: fallback };
    return { tabs: [{ key: tabKey(project), project, kept: false }], active: tabKey(project), machineNote: null };
  }
  return { tabs: [], active: null, machineNote: null };
}

/** What localStorage holds under key, parsed; null when it holds nothing, or something that is not JSON, or cannot be
 * read. */
function readSaved(key: string): unknown {
  try {
    return JSON.parse(localStorage.getItem(key) ?? "null");
  } catch {
    return null;
  }
}

/** Saves the kept tabs, and the active one of them, or the first when the active one is not kept; removes both keys
 * when none is kept. */
function save(tabs: ProjectTab[], active: string | null): void {
  const kept = tabs.filter((t) => t.kept);
  const shown = kept.find((t) => t.key === active) ?? kept[0];
  try {
    if (!shown) {
      localStorage.removeItem(TABS_KEY);
      localStorage.removeItem(PROJECT_KEY);
      return;
    }
    localStorage.setItem(TABS_KEY, JSON.stringify({ projects: kept.map((t) => t.project), active: shown.key }));
    localStorage.setItem(PROJECT_KEY, JSON.stringify(shown.project));
  } catch {
    // Remembering the projects is a convenience.
  }
}
