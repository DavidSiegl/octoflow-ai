import { useEffect, useState } from "react";
import type { Api, CloseChoice } from "../api";
import { chooseTheme, shownTheme, type Theme } from "../theme";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

const CHOICES: { choice: CloseChoice; label: string }[] = [
  { choice: "ask", label: "Ask each time" },
  { choice: "keep", label: "Keep them running" },
  { choice: "stop", label: "Stop them" },
];

const THEMES: { theme: Theme; label: string }[] = [
  { theme: "system", label: "Follow the system" },
  { theme: "light", label: "Always light" },
  { theme: "dark", label: "Always dark" },
];

/** The project whose setup Settings offers to check: name, the project's tab's label, says which; open is called on
 * a click of "Check setup…", and is to close Settings and open the setup dialog for it. */
export interface ProjectSetup {
  name: string;
  open: () => void;
}

/** The app's settings, this computer's for every project: what closing the window does with the open project's runs
 * still running (CloseGuard), which "Don't ask again" in its dialog sets, and the theme (theme.ts); and, under Project
 * setup, a way to check projectSetup's project's setup, or with it null a word that no project is open. A choice is
 * saved as soon as it is picked; onClose is called on Close or Escape, and projectSetup.open on Check setup…, none of
 * which does anything while a pick is being saved, so that its outcome is shown. */
export function SettingsDialog({
  api,
  projectSetup,
  onClose,
}: {
  api: Api;
  projectSetup: ProjectSetup | null;
  onClose: () => void;
}) {
  // The saved choice; null while it is read, or when it could not be.
  const [choice, setChoice] = useState<CloseChoice | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  // True while a pick is being saved. Another pick is not taken meanwhile, so that choice, once the save settles, is
  // what the server holds. The radios stay enabled, so that the one focused keeps the focus.
  const [saving, setSaving] = useState(false);
  useEffect(() => {
    let current = true;
    api.closeChoice().then(
      (saved) => current && setChoice(saved),
      (error: Error) => current && setProblem(`Could not read the setting: ${error.message}`),
    );
    return () => {
      current = false;
    };
  }, [api]);
  const pick = (next: CloseChoice) => {
    if (saving) {
      return;
    }
    const before = choice;
    setChoice(next);
    setProblem(null);
    setSaving(true);
    api
      .saveCloseChoice(next)
      .catch((error: Error) => {
        setChoice(before);
        setProblem(`Could not save the setting: ${error.message}`);
      })
      .finally(() => setSaving(false));
  };
  return (
    <Dialog title="Settings" className="settings" onEscape={saving ? undefined : onClose}>
      <fieldset disabled={choice === null && problem === null} aria-busy={saving}>
        <legend>When the app closes with the open project's runs running</legend>
        {CHOICES.map(({ choice: value, label }) => (
          <label key={value} className="check">
            <input type="radio" name="close-choice" checked={choice === value} onChange={() => pick(value)} />
            {label}
          </label>
        ))}
      </fieldset>
      {saving && <p className="loading">Saving…</p>}
      {problem && <Failure>{problem}</Failure>}
      <ThemeChoice />
      <fieldset>
        <legend>Project setup</legend>
        {projectSetup ? (
          <>
            <p>What the app's runs need for {projectSetup.name}, and how to fix each.</p>
            <button type="button" onClick={projectSetup.open} disabled={saving}>
              Check setup…
            </button>
          </>
        ) : (
          <p>No project is open: open one to check its setup.</p>
        )}
      </fieldset>
      <footer>
        <button type="button" onClick={onClose} disabled={saving} autoFocus>
          Close
        </button>
      </footer>
    </Dialog>
  );
}

/** The theme's radios: the theme shown checked, a pick shown at once and saved. */
function ThemeChoice() {
  const [theme, setTheme] = useState(shownTheme);
  // Why the theme last picked is not saved for the next start; null when it is.
  const [problem, setProblem] = useState<string | null>(null);
  const pick = (next: Theme) => {
    setTheme(next);
    try {
      chooseTheme(next);
      setProblem(null);
    } catch (error) {
      setProblem(`The theme is not saved for the next start: ${error instanceof Error ? error.message : String(error)}`);
    }
  };
  return (
    <>
      <fieldset>
        <legend>Theme</legend>
        {THEMES.map(({ theme: offered, label }) => (
          <label key={offered} className="check">
            <input type="radio" name="theme" checked={theme === offered} onChange={() => pick(offered)} />
            {label}
          </label>
        ))}
      </fieldset>
      {/* Keyed by the theme picked, so that a pick that fails as the one before did is a new alert, said again. */}
      {problem && <Failure key={theme}>{problem}</Failure>}
    </>
  );
}
