import { invoke } from "@tauri-apps/api/core";
import { useState, type FormEvent } from "react";
import type { Project } from "../api";
import { fromHome, withHome } from "../projectTabs";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

interface Props {
  /** The folder Choose…'s folder dialog starts in, the active project's; "" for the home directory. */
  near: string;
  /** The home directory a folder's leading `~` stands for, as App read it at start; null when it could not be told. */
  home: string | null;
  /** Gets the project the field names when the form is submitted, or the folder picked with Choose…; the dialog is
   * done then, and the caller unmounts it. */
  onOpen: (project: Project) => void;
  /** Called by Close and Escape, opening nothing. */
  onClose: () => void;
}

/** The form that opens a project, over the window: the project folder field, typed or pasted into, with Choose… at
 * its end, and Close and Open, the form's submit, in the footer. Choose… picks a folder in the system's folder dialog
 * and opens it as Open does. As it closes, the focus goes back to what had it as it opened (Dialog). While the folder
 * dialog is open, none of Open, Choose…, Close and Escape can be used, so that one folder dialog is open at a time and
 * its pick is the last project opened.
 *
 * A typed folder is opened only from `/` or `~`, its `~` replaced by home, as Choose… and the checkout's project give
 * absolute folders, so that one folder has one tab (tabKey); as typed when home is null. A relative one is refused for
 * the reason useProjectTabs skips a restored one (RestoreNote), and its tab would be saved under the relative name.
 *
 * The form is one of the app's modal Dialogs rather than a native `popover`: jsdom, which the tests run in, has no
 * popover, and the macOS web view has it only from Safari 17. */
export function OpenProjectDialog({ near, home, onOpen, onClose }: Props) {
  const [cwd, setCwd] = useState("");
  // What the form says went wrong with the last Open or Choose…; null when nothing has, or the field has changed since.
  const [problem, setProblem] = useState<string | null>(null);
  // True while the folder dialog is open. On Linux it is not modal to the window (tauri-plugin-dialog parents it only
  // on Windows and macOS), so the form has to keep its own buttons from being used meanwhile.
  const [picking, setPicking] = useState(false);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const typed = cwd.trim();
    if (picking || typed === "") {
      return;
    }
    setProblem(null);
    if (typed.startsWith("/") || fromHome(typed)) {
      onOpen({ cwd: home === null ? typed : withHome(typed, home) });
    } else {
      setProblem(`Give the folder's path from / or ~/, not as "${typed}".`);
    }
  };
  const choose = async () => {
    setProblem(null);
    setPicking(true);
    try {
      // The folder dialog knows no `~`; with no home directory to replace it, the system chooses where it starts.
      const start = near === "" ? "~" : near;
      const defaultPath = !fromHome(start) ? start : home === null ? undefined : withHome(start, home);
      // The dialog plugin's own command, as its npm package's open() sends it; that package is not a dependency, as it
      // ships no license text the app's bundle could carry (ui/scripts/npm-licenses.js). null when cancelled.
      const picked = await invoke<string | null>("plugin:dialog|open", { options: { directory: true, defaultPath } });
      if (picked !== null) {
        onOpen({ cwd: picked });
      }
    } catch (error) {
      setProblem(`Could not show the folder dialog: ${String(error)}`);
    } finally {
      setPicking(false);
    }
  };
  return (
    <Dialog title="Open a project" className="project-dialog" onEscape={picking ? undefined : onClose}>
      <form onSubmit={submit}>
        <div className="project-bar">
          <label>
            Project folder
            <input value={cwd} onChange={(e) => {
                setCwd(e.target.value);
                setProblem(null);
              }} placeholder="~/GitHub/myproject" autoFocus />
          </label>
          <button type="button" disabled={picking} onClick={() => void choose()}>
            Choose…
          </button>
        </div>
        {problem && <Failure>{problem}</Failure>}
        <footer>
          <button type="button" disabled={picking} onClick={onClose}>
            Close
          </button>
          <button type="submit" className="primary" disabled={!cwd.trim() || picking}>
            Open
          </button>
        </footer>
      </form>
    </Dialog>
  );
}
