import { invoke } from "@tauri-apps/api/core";
import { homeDir } from "@tauri-apps/api/path";
import { useState, type FormEvent } from "react";
import type { Project } from "../api";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

interface Props {
  /** The folder Choose…'s folder dialog starts in, the active project's; "" for the home directory. */
  near: string;
  /** Gets the project the field names when the form is submitted, or the folder picked with Choose…; the dialog is
   * done then, and the caller unmounts it. */
  onOpen: (project: Project) => void;
  /** Called by Close and Escape, opening nothing. */
  onClose: () => void;
}

/** True when cwd starts with `~`, the home directory. */
function fromHome(cwd: string): boolean {
  return cwd === "~" || cwd.startsWith("~/");
}

/** cwd with a leading `~` replaced by the home directory, which neither the system's folder dialog nor a tab's key
 * knows; the home directory for "". Rejects when the home directory cannot be told. */
async function withHome(cwd: string): Promise<string> {
  if (cwd !== "" && !fromHome(cwd)) {
    return cwd;
  }
  const home = (await homeDir()).replace(/\/$/, "");
  return home + cwd.slice(1);
}

/** The form that opens a project, over the window: the project folder field, typed or pasted into, with Open, and
 * Choose…, which picks a folder in the system's folder dialog and opens it as Open does. As it closes, the focus goes
 * back to what had it as it opened (Dialog). While the folder dialog is open, none of Open, Choose…, Close and Escape
 * can be used, so that one folder dialog is open at a time and its pick is the last project opened.
 *
 * The form is one of the app's modal Dialogs rather than a native `popover`: jsdom, which the tests run in, has no
 * popover, and the macOS web view has it only from Safari 17. */
export function OpenProjectDialog({ near, onOpen, onClose }: Props) {
  const [cwd, setCwd] = useState("");
  // Why the folder dialog could not be shown; null while it has not failed since Choose… was last clicked.
  const [failure, setFailure] = useState<string | null>(null);
  // True while the folder dialog is open. On Linux it is not modal to the window (tauri-plugin-dialog parents it only
  // on Windows and macOS), so the form has to keep its own buttons from being used meanwhile.
  const [choosing, setChoosing] = useState(false);
  const close = choosing ? undefined : onClose;
  // The typed folder opens with its `~` expanded, as Choose… and the checkout's project give theirs, so that one folder
  // has one tab (tabKey); as typed when the home directory cannot be told.
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const typed = cwd.trim();
    if (choosing || typed === "") {
      return;
    }
    if (!fromHome(typed)) {
      onOpen({ cwd: typed });
    } else {
      withHome(typed).then(
        (expanded) => onOpen({ cwd: expanded }),
        () => onOpen({ cwd: typed }),
      );
    }
  };
  const choose = async () => {
    setFailure(null);
    setChoosing(true);
    try {
      // The dialog plugin's own command, as its npm package's open() sends it; that package is not a dependency, as it
      // ships no license text the app's bundle could carry (ui/scripts/npm-licenses.js). null when cancelled.
      const options = { directory: true, defaultPath: await withHome(near) };
      const picked = await invoke<string | null>("plugin:dialog|open", { options });
      if (picked !== null) {
        onOpen({ cwd: picked });
      }
    } catch (error) {
      setFailure(String(error));
    } finally {
      setChoosing(false);
    }
  };
  return (
    <Dialog label="project" title="Open a project" className="project-dialog" onEscape={close}>
      <form className="project-bar" onSubmit={submit}>
        <label>
          Project folder
          <input value={cwd} onChange={(e) => setCwd(e.target.value)} placeholder="~/GitHub/myproject" autoFocus />
        </label>
        <button type="submit" disabled={!cwd.trim() || choosing}>
          Open
        </button>
        <button type="button" disabled={choosing} onClick={() => void choose()}>
          Choose…
        </button>
        {failure && <Failure>Could not show the folder dialog: {failure}</Failure>}
      </form>
      <footer>
        <button type="button" disabled={choosing} onClick={close}>
          Close
        </button>
      </footer>
    </Dialog>
  );
}
