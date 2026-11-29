import { invoke } from "@tauri-apps/api/core";
import { homeDir } from "@tauri-apps/api/path";
import { useState, type FormEvent } from "react";
import type { Project } from "../api";
import { Dialog } from "./Dialog";

interface Props {
  /** The project open now. */
  project: Project;
  /** Gets the project the fields name when the form is submitted, or the folder picked with Choose…. */
  onOpen: (project: Project) => void;
  /** Called by "Check setup…", which checks the project open now, not what the fields hold. */
  onCheckSetup: () => void;
}

/** The folder the system's folder dialog starts in: the open project's, its `~` replaced by the home directory, which
 * the dialog does not know; the home directory when no project is open. */
async function dialogStart(cwd: string): Promise<string> {
  if (cwd !== "" && cwd !== "~" && !cwd.startsWith("~/")) {
    return cwd;
  }
  const home = (await homeDir()).replace(/\/$/, "");
  return home + cwd.slice(1);
}

/** The open project's folder name and path, a button that opens the project form over the window: the project folder
 * field, typed or pasted into, with Open, and Choose…, which picks a folder in the system's folder dialog and opens it
 * as Open does; and Check setup…, which checks the open project's setup. Opening a project closes the form, as do
 * Close and Escape, which give the focus back to the button. While the folder dialog is open, none of Open, Choose…,
 * Close and Escape can be used, so that one folder dialog is open at a time and its pick is the last project opened.
 *
 * The form is one of the app's modal Dialogs rather than a native `popover`: jsdom, which the tests run in, has no
 * popover, and the macOS web view has it only from Safari 17. */
export function ProjectBar({ project, onOpen, onCheckSetup }: Props) {
  // Whether the form is shown over the window.
  const [formOpen, setFormOpen] = useState(false);
  const [cwd, setCwd] = useState(project.cwd);
  // Why the folder dialog could not be shown; null while it has not failed since the form was last opened or Choose…
  // was last clicked.
  const [failure, setFailure] = useState<string | null>(null);
  // True while the folder dialog is open. On Linux it is not modal to the window (tauri-plugin-dialog parents it only
  // on Windows and macOS), so the form has to keep its own buttons from being used meanwhile.
  const [choosing, setChoosing] = useState(false);
  const closeForm = choosing ? undefined : () => setFormOpen(false);
  const showForm = () => {
    setCwd(project.cwd);
    setFailure(null);
    setFormOpen(true);
  };
  const openProject = (next: Project) => {
    setFormOpen(false);
    onOpen(next);
  };
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!choosing) {
      openProject({ cwd: cwd.trim() });
    }
  };
  const choose = async () => {
    setFailure(null);
    setChoosing(true);
    try {
      // The dialog plugin's own command, as its npm package's open() sends it; that package is not a dependency, as it
      // ships no license text the app's bundle could carry (ui/scripts/npm-licenses.js). null when cancelled.
      const options = { directory: true, defaultPath: await dialogStart(project.cwd) };
      const picked = await invoke<string | null>("plugin:dialog|open", { options });
      if (picked !== null) {
        openProject({ cwd: picked });
      }
    } catch (error) {
      setFailure(String(error));
    } finally {
      setChoosing(false);
    }
  };
  return (
    <>
      <button
        type="button"
        className="project-switcher"
        aria-haspopup="dialog"
        aria-label={project.cwd ? `Project ${project.cwd}` : undefined}
        onClick={showForm}
      >
        {project.cwd ? (
          <>
            <span className="project-name">{folderName(project.cwd)}</span>
            <span className="project-path">{project.cwd}</span>
          </>
        ) : (
          <span className="project-name">Open a project…</span>
        )}
      </button>
      {formOpen && (
        <Dialog
          label="project"
          title="Project"
          project={project}
          className="project-dialog"
          onEscape={closeForm}
        >
          <form className="project-bar" onSubmit={submit}>
            <label>
              Project folder
              <input
                value={cwd}
                onChange={(e) => setCwd(e.target.value)}
                placeholder="~/GitHub/myproject"
                autoFocus
              />
            </label>
            <button type="submit" disabled={!cwd.trim() || choosing}>
              Open
            </button>
            <button type="button" disabled={choosing} onClick={() => void choose()}>
              Choose…
            </button>
            <button type="button" onClick={onCheckSetup} disabled={!project.cwd}>
              Check setup…
            </button>
            {failure && <span className="problem">Could not show the folder dialog: {failure}</span>}
          </form>
          <footer>
            <button type="button" disabled={choosing} onClick={closeForm}>
              Close
            </button>
          </footer>
        </Dialog>
      )}
    </>
  );
}

/** The last name in cwd, a folder path that may end in "/"; cwd itself when it has none, as "~" or "/". */
function folderName(cwd: string): string {
  return cwd.replace(/(.)\/+$/, "$1").split("/").at(-1) || cwd;
}
