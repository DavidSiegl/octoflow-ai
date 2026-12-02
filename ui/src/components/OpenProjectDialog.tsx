import { invoke } from "@tauri-apps/api/core";
import { homeDir } from "@tauri-apps/api/path";
import { useRef, useState, type FormEvent } from "react";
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
 * back to what had it as it opened (Dialog). It opens at most one project: while a folder is on its way to being
 * opened, neither Open nor Choose… can be used. While the folder dialog is open, Close and Escape cannot be used
 * either, so that one folder dialog is open at a time and its pick is the last project opened; a typed folder whose
 * `~` is being expanded is dropped when the form is closed meanwhile.
 *
 * A typed folder is opened only from `/` or `~`: the engine would resolve a relative one against its own working
 * directory, which depends on how the app was started, and its tab would be saved under the relative name.
 *
 * The form is one of the app's modal Dialogs rather than a native `popover`: jsdom, which the tests run in, has no
 * popover, and the macOS web view has it only from Safari 17. */
export function OpenProjectDialog({ near, onOpen, onClose }: Props) {
  const [cwd, setCwd] = useState("");
  // What the form says went wrong with the last Open or Choose…; null when nothing has, or the field has changed since.
  const [problem, setProblem] = useState<string | null>(null);
  // What the form waits for before it opens a project: "pick" while the folder dialog is open, "home" while a typed
  // folder's `~` waits for the home directory, null when it waits for nothing. On Linux the folder dialog is not modal
  // to the window (tauri-plugin-dialog parents it only on Windows and macOS), so the form has to keep its own buttons
  // from being used meanwhile.
  const [waiting, setWaiting] = useState<"pick" | "home" | null>(null);
  // True once Close or Escape was used: a home directory told after that opens nothing.
  const closed = useRef(false);
  const close = () => {
    closed.current = true;
    onClose();
  };
  // The typed folder opens with its `~` expanded, as Choose… and the checkout's project give theirs, so that one folder
  // has one tab (tabKey); as typed when the home directory cannot be told.
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const typed = cwd.trim();
    if (waiting !== null || typed === "") {
      return;
    }
    setProblem(null);
    if (typed.startsWith("/")) {
      onOpen({ cwd: typed });
    } else if (!fromHome(typed)) {
      setProblem(`Give the folder's path from / or ~/, not as "${typed}".`);
    } else {
      setWaiting("home");
      withHome(typed)
        .catch(() => typed)
        .then((expanded) => {
          if (!closed.current) {
            onOpen({ cwd: expanded });
          }
        })
        .finally(() => setWaiting(null));
    }
  };
  const choose = async () => {
    setProblem(null);
    setWaiting("pick");
    try {
      // The dialog plugin's own command, as its npm package's open() sends it; that package is not a dependency, as it
      // ships no license text the app's bundle could carry (ui/scripts/npm-licenses.js). null when cancelled.
      const options = { directory: true, defaultPath: await withHome(near) };
      const picked = await invoke<string | null>("plugin:dialog|open", { options });
      if (picked !== null) {
        onOpen({ cwd: picked });
      }
    } catch (error) {
      setProblem(`Could not show the folder dialog: ${String(error)}`);
    } finally {
      setWaiting(null);
    }
  };
  return (
    <Dialog
      label="project"
      title="Open a project"
      className="project-dialog"
      onEscape={waiting === "pick" ? undefined : close}
    >
      <form className="project-bar" onSubmit={submit}>
        <label>
          Project folder
          <input value={cwd} onChange={(e) => {
              setCwd(e.target.value);
              setProblem(null);
            }} placeholder="~/GitHub/myproject" autoFocus />
        </label>
        <button type="submit" disabled={!cwd.trim() || waiting !== null}>
          Open
        </button>
        <button type="button" disabled={waiting !== null} onClick={() => void choose()}>
          Choose…
        </button>
        {problem && <Failure>{problem}</Failure>}
      </form>
      <footer>
        <button type="button" disabled={waiting === "pick"} onClick={close}>
          Close
        </button>
      </footer>
    </Dialog>
  );
}
