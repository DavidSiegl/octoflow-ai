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

/** What the app says of a project an older app saved that it did not reopen as saved. */
export type RestoreNote =
  /** The one project an app before 0.94.0 saved with a herdr machine, machine, now opened on this computer from cwd. */
  | { kind: "machine"; machine: string; cwd: string }
  /** The folders, as saved, not reopened because they are relative: the engine would resolve them against its own
   * working directory, which depends on how the app was started. Never empty. */
  | { kind: "relative"; cwds: string[] };

/** The app's project tabs, with the operations the user performs on them. */
export interface ProjectTabs {
  /** The open projects, in the strip's order. */
  tabs: ProjectTab[];
  /** The tab shown; null exactly when tabs is empty. */
  active: ProjectTab | null;
  /** Shown until dismissed or a project is opened; null when there is no note. */
  note: RestoreNote | null;
  /** Shows project: in its tab if one is open, its project replaced by this one so that a stream the server refused
   * opens again, else in a new tab at the end. The server is asked whether it can read the project, which decides
   * whether it reopens at the next start. */
  open(project: Project): void;
  /** Shows the tab keyed key; nothing when there is none. */
  choose(key: string): void;
  /** Closes the tab keyed key, asking nothing; when it was active, the tab after it becomes active, else the one
   * before. Nothing when there is none. */
  close(key: string): void;
  /** Hides note; changes nothing saved. */
  dismissNote(): void;
}

/** What tells projects apart: their folder as given, without a trailing "/". One folder given as `~/x` and as its
 * absolute path counts twice, so OpenProjectDialog and useProjectTabs expand the `~` of a folder they open or restore
 * (withHome); a `~` stays only in one opened or restored while the home directory could not be told. */
export function tabKey(project: Project): string {
  return project.cwd.replace(/(.)\/+$/, "$1");
}

/** True when cwd starts with `~`, the home directory. */
export function fromHome(cwd: string): boolean {
  return cwd === "~" || cwd.startsWith("~/");
}

/** cwd with its leading `~` replaced by home, the home directory's absolute path, with or without a trailing "/";
 * cwd itself when it does not start with `~` (fromHome). */
export function withHome(cwd: string, home: string): string {
  // The home directory / gives "" for `~` once its "/" is dropped.
  return fromHome(cwd) ? (home.replace(/\/$/, "") + cwd.slice(1)) || "/" : cwd;
}

/** The tabs open at the last start, kept from one start to the next as `ProjectTab.kept` says, and the operations on
 * them. They are restored with the active one; a project only an older app saved opens as the one tab; with neither,
 * fallback opens, unless it is null. A restored folder's `~` is replaced by home, the home directory, unless home is
 * null for one that could not be told, and folders that are then the same open as one tab. A restored folder that is
 * neither from `/` nor from `~`, which only older apps saved, is not opened, and `note` says so. Each restored project
 * is asked of the server again, so that one it now refuses, as a folder deleted or moved since, is not reopened at the
 * start after. An answer that never comes changes nothing. home is read at the first render only. */
export function useProjectTabs(api: Api, fallback: string | null, home: string | null): ProjectTabs {
  const [restored] = useState(() => restore(fallback, home));
  const [tabs, setTabs] = useState(restored.tabs);
  const [activeKey, setActiveKey] = useState(restored.active);
  const [note, setNote] = useState(restored.note);
  // Every change is written at once, also the first render's: the restored projects are saved again as they reopened,
  // `~` expanded, with no machine and no relative folder, so a note shows once.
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
    setNote(null);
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
    note,
    open,
    choose,
    close,
    dismissNote: () => setNote(null),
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

/** The tabs useProjectTabs starts with, the key of the active one, null with none, and its note, as that hook says. */
function restore(
  fallback: string | null,
  home: string | null,
): { tabs: ProjectTab[]; active: string | null; note: RestoreNote | null } {
  const expand = (cwd: string) => (home === null ? cwd : withHome(cwd, home));
  const relative: string[] = [];
  // A saved project's folder as it reopens, `~` expanded; null for no folder and for a relative one, which is added to
  // relative.
  const folder = (cwd: unknown): string | null => {
    if (typeof cwd !== "string" || cwd === "") {
      return null;
    }
    const expanded = expand(cwd);
    if (expanded.startsWith("/") || fromHome(expanded)) {
      return expanded;
    }
    if (!relative.includes(cwd)) {
      relative.push(cwd);
    }
    return null;
  };
  const relativeNote = (): RestoreNote | null => (relative.length > 0 ? { kind: "relative", cwds: relative } : null);
  const saved = readSaved(TABS_KEY) as { projects?: unknown; active?: unknown } | null;
  const projects = Array.isArray(saved?.projects) ? saved.projects : [];
  const tabs: ProjectTab[] = [];
  for (const p of projects as { cwd?: unknown }[]) {
    const cwd = folder(p?.cwd);
    if (cwd !== null && !tabs.some((t) => t.key === tabKey({ cwd }))) {
      tabs.push({ key: tabKey({ cwd }), project: { cwd }, kept: true });
    }
  }
  const first = tabs[0];
  if (first) {
    // The saved active key is spelt as its project was saved.
    const savedActive = typeof saved?.active === "string" ? tabKey({ cwd: expand(saved.active) }) : null;
    const active = tabs.find((t) => t.key === savedActive)?.key ?? first.key;
    return { tabs, active, note: relativeNote() };
  }
  const old = readSaved(PROJECT_KEY) as { cwd?: unknown; machine?: unknown } | null;
  const oldCwd = folder(old?.cwd);
  if (oldCwd !== null) {
    const project = { cwd: oldCwd };
    const machine = typeof old?.machine === "string" && old.machine !== "" ? old.machine : null;
    return {
      tabs: [{ key: tabKey(project), project, kept: true }],
      active: tabKey(project),
      note: relativeNote() ?? (machine === null ? null : { kind: "machine", machine, cwd: oldCwd }),
    };
  }
  if (fallback) {
    const project = { cwd: fallback };
    return { tabs: [{ key: tabKey(project), project, kept: false }], active: tabKey(project), note: relativeNote() };
  }
  return { tabs: [], active: null, note: relativeNote() };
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
