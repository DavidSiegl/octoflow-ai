import { useEffect, useId, useState } from "react";
import type { Api, CloseChoice } from "../api";
import { chooseOutputSize, shownOutputSize, type OutputSize } from "../outputSize";
import { shortcutList } from "../shortcuts";
import { chooseTheme, shownTheme, type Theme } from "../theme";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

const CHOICES: { choice: CloseChoice; label: string }[] = [
  { choice: "ask", label: "Ask each time" },
  { choice: "keep", label: "Keep them running" },
  { choice: "stop", label: "Stop them" },
];

const THEMES: { value: Theme; label: string }[] = [
  { value: "system", label: "Follow the system" },
  { value: "light", label: "Always light" },
  { value: "dark", label: "Always dark" },
];

const OUTPUT_SIZES: { value: OutputSize; label: string }[] = [
  { value: "small", label: "Small" },
  { value: "normal", label: "Normal" },
  { value: "large", label: "Large" },
  { value: "largest", label: "Largest" },
];

/** The project whose setup Settings offers to check: name, the project's tab's label, says which; open is called on
 * a click of "Check setup…", and is to close Settings and open the setup dialog for it. */
export interface ProjectSetup {
  name: string;
  open: () => void;
}

/** The app's settings, this computer's for every project: what closing the window does with the open project's runs
 * still running (CloseGuard), which "Don't ask again" in its dialog sets, the theme (theme.ts) and the size of a run's
 * output (outputSize.ts); under Project setup, a way to check projectSetup's project's setup, or with it null a word
 * that no project is open; and the app's keys (shortcuts.ts), with this platform's modifier. A choice is saved as soon as it is picked; onClose is called on Close or Escape, and
 * projectSetup.open on Check setup…, none of which does anything while a pick is being saved, so that its outcome is
 * shown. */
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
      <SavedChoice legend="Theme" options={THEMES} shown={shownTheme} choose={chooseTheme} />
      <SavedChoice legend="Output text size" options={OUTPUT_SIZES} shown={shownOutputSize} choose={chooseOutputSize} />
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
      <fieldset className="keys">
        <legend>Keys</legend>
        <table>
          <tbody>
            {shortcutList().map(({ keys, does }) => (
              <tr key={keys}>
                <th scope="row">
                  <kbd>{keys}</kbd>
                </th>
                <td>{does}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </fieldset>
      <footer>
        <button type="button" onClick={onClose} disabled={saving} autoFocus>
          Close
        </button>
      </footer>
    </Dialog>
  );
}

/** A choice of this computer's (theme.ts, outputSize.ts) as radios under legend, one per option, the one shown returns
 * checked: the one in effect when the dialog opened. A pick is checked at once and handed to choose, which puts it in
 * effect and saves it, throwing when it cannot save it; such a failure is said as an alert naming legend, the pick
 * still checked and in effect. */
function SavedChoice<T extends string>({
  legend,
  options,
  shown,
  choose,
}: {
  legend: string;
  options: { value: T; label: string }[];
  shown: () => T;
  choose: (value: T) => void;
}) {
  const name = useId();
  const [value, setValue] = useState(shown);
  // Why the value last picked is not saved for the next start; null when it is.
  const [problem, setProblem] = useState<string | null>(null);
  const pick = (next: T) => {
    setValue(next);
    try {
      choose(next);
      setProblem(null);
    } catch (error) {
      setProblem(`The ${legend.toLowerCase()} is not saved for the next start: ${error instanceof Error ? error.message : String(error)}`);
    }
  };
  return (
    <>
      <fieldset>
        <legend>{legend}</legend>
        {options.map(({ value: offered, label }) => (
          <label key={offered} className="check">
            <input type="radio" name={name} checked={value === offered} onChange={() => pick(offered)} />
            {label}
          </label>
        ))}
      </fieldset>
      {/* Keyed by the value picked, so that a pick that fails as the one before did is a new alert, said again. */}
      {problem && <Failure key={value}>{problem}</Failure>}
    </>
  );
}
