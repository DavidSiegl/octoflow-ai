import { useCallback, useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
  type Api,
  type EditableWorkflow,
  HttpError,
  STEP_FLAG_HELP,
  STEP_FLAGS,
  type WorkflowCheck,
  type WorkflowDefinition,
  type WorkflowFile,
} from "../api";
import { useUnsaved } from "../unsaved";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";

/** How long after the last change the editor asks the server to check the definition, in milliseconds. */
export const CHECK_DELAY_MS = 300;

/** What the editor opens: workflow `edit` as it is (read-only when it is built in), or a copy of workflow `copy`
 * under a name still to choose, which is saved as a new file. */
export type Opening = { edit: string } | { copy: string };

/** The number of the last row made: each role and step row gets the next, which names it for as long as the editor
 * holds it, whatever its key or id is edited to. */
let lastRow = 0;
const nextRow = () => ++lastRow;

/** A role as its row edits it: the row's number, its key and every field, an empty agent or model for none. */
interface DraftRole {
  row: number;
  key: string;
  label: string;
  agent: string;
  model: string;
}

type Flags = Record<(typeof STEP_FLAGS)[number], boolean>;

/** A step as the editor edits it: its row's number, and every field, an empty again or fresh_note for not set. Its
 * role and the step it loops back to are named by their rows, not by key and id, so that renaming one does not lose
 * the steps that name it; a row no longer in the draft is one that was removed. loopTo null is no loop. */
type DraftStep = {
  row: number;
  id: string;
  role: number;
  file: string;
  prompt: string;
  again: string;
  fresh_note: string;
  loopTo: number | null;
} & Flags;

/** The definition's fields the editor has no widget for: the diff budget (docs/quality-gate.md) and proof_command
 * (docs/usage.md, "Your own workflows"), set by hand in the file. A save writes them back as they were read, but for
 * proof_command while no step is a verdict step: the engine refuses a proof command with no proofs to run, and the
 * editor has no field to clear it, so it is left out until a step loops back again. */
type Kept = Omit<WorkflowDefinition, "description" | "watch_pr" | "roles" | "steps">;

/** A workflow as the form holds it: every field as its widget holds it, and kept, the fields it has none for. */
interface Draft {
  name: string;
  description: string;
  /** Whether the workflow's runs watch their pull request (WorkflowDefinition.watch_pr). */
  watchPr: boolean;
  kept: Kept;
  roles: DraftRole[];
  steps: DraftStep[];
}

/** The workflow the editor holds, once read: its file (null for a built-in workflow or a copy, which have none),
 * whether it is a built-in one, which is read-only, and the draft it opened with, which tells an edit apart. */
interface Opened {
  file: WorkflowFile | null;
  builtIn: boolean;
  /** The draft as it was opened, which Close does not ask about; null when nothing holds the draft but the editor (its
   * file was removed and it is to be saved as a new one), so that Close asks about it whatever it holds. */
  initial: Draft | null;
}

/** A step of no flags and no texts, its own row, its role's row role and id id. */
function newStep(id: string, role: number): DraftStep {
  const flags = Object.fromEntries(STEP_FLAGS.map((flag) => [flag, false])) as Flags;
  return { row: nextRow(), id, role, file: "", prompt: "", again: "", fresh_note: "", loopTo: null, ...flags };
}

/** definition under name, as the form holds it. A step's role that the definition's roles lack, which a definition
 * read from the server never has, gets a row of its own. */
function draftOf(name: string, definition: WorkflowDefinition): Draft {
  const { description, watch_pr: watchPr, roles: definedRoles, steps: definedSteps, ...kept } = definition;
  const roles = Object.entries(definedRoles).map(([key, r]) => ({
    row: nextRow(),
    key,
    label: r.label,
    agent: r.agent ?? "",
    model: r.model ?? "",
  }));
  const roleRow = (key: string) => {
    const found = roles.find((r) => r.key === key) ?? { row: nextRow(), key, label: key, agent: "", model: "" };
    if (!roles.includes(found)) {
      roles.push(found);
    }
    return found.row;
  };
  const steps = definedSteps.map((s) => {
    const flags = Object.fromEntries(STEP_FLAGS.map((flag) => [flag, s[flag] === true])) as Flags;
    return { ...newStep(s.id, roleRow(s.role)), file: s.file, prompt: s.prompt, again: s.again ?? "", fresh_note: s.fresh_note ?? "", ...flags };
  });
  definedSteps.forEach((s, i) => {
    const step = steps[i];
    if (step) {
      step.loopTo = steps.find((t) => s.loop_to !== undefined && t.id === s.loop_to)?.row ?? null;
    }
  });
  return {
    name,
    description: description ?? "",
    watchPr: watchPr === true,
    kept,
    roles,
    steps,
  };
}

/** The definition draft holds, in the canonical form a save writes: a field at its default left out, and the kept
 * proof_command too while no step loops back (Kept). A role key given twice keeps its last row, and a removed role or
 * loop target is written as none; draftProblem names both first. */
function definitionOf(draft: Draft): WorkflowDefinition {
  const optional = <T,>(key: string, value: T | undefined | "") => (value === undefined || value === "" ? {} : { [key]: value });
  const steps = draft.steps.map((s) => {
    const flags = Object.fromEntries(STEP_FLAGS.filter((flag) => s[flag]).map((flag) => [flag, true]));
    return {
      id: s.id,
      role: draft.roles.find((r) => r.row === s.role)?.key ?? "",
      file: s.file,
      prompt: s.prompt,
      ...optional("again", s.again),
      ...optional("fresh_note", s.fresh_note),
      ...flags,
      ...optional("loop_to", draft.steps.find((t) => t.row === s.loopTo)?.id),
    };
  });
  const { proof_command, ...budget } = draft.kept;
  const verdictStep = steps.some((s) => "loop_to" in s);
  return {
    ...optional("description", draft.description),
    ...budget,
    ...(verdictStep ? optional("proof_command", proof_command) : {}),
    ...(draft.watchPr ? { watch_pr: true } : {}),
    roles: Object.fromEntries(
      draft.roles.map((r) => [r.key, { label: r.label, ...optional("agent", r.agent), ...optional("model", r.model) }]),
    ),
    steps,
  } as WorkflowDefinition;
}

/** What the server cannot be asked about, since a definition cannot hold it: two roles under one key, which its
 * roles' JSON object would merge, and a step whose role or loop target was removed, which it would name by a key or
 * id that may since have been given to another. null when there is none. */
function draftProblem(draft: Draft): string | null {
  const seen = new Set<string>();
  for (const { key } of draft.roles) {
    if (seen.has(key)) {
      return `two roles have the key ${key || "(empty)"}`;
    }
    seen.add(key);
  }
  for (const s of draft.steps) {
    if (!draft.roles.some((r) => r.row === s.role)) {
      return `step ${s.id || "(no id)"} has no role: pick one`;
    }
    if (s.loopTo !== null && !draft.steps.some((t) => t.row === s.loopTo)) {
      return `step ${s.id || "(no id)"} loops back to a step that was removed: pick another, or none`;
    }
  }
  return null;
}

/** A confirmation the editor waits for: saving over a hand-written file, closing with unsaved changes, or reloading
 * the file, which discards the edits. */
type Asking = "hand-written" | "close" | "reload" | null;

interface Props {
  api: Api;
  /** The harnesses a role's agent can be, as /workflows offers them. */
  agents: string[];
  opening: Opening;
  /** Gets the workflow's name once it is saved; the editor is done then. */
  onSaved: (name: string) => void;
  /** Called when the editor closes without saving: on Close or Escape with no unsaved changes, or on Discard. */
  onClose: () => void;
}

/** An editor of a workflow file, over the window: its name (for a copy), its description and whether its runs watch
 * their pull request; its roles, each with its label, agent and model; and its steps, each with every field. The diff
 * budget and proof command it does not show, and a save keeps them as the file set them. The server checks the
 * definition a moment after each change, and Save is enabled only while its last check of what the form holds found no
 * problem. A save names the file's text the editor opened, so that the server refuses it when the file changed since,
 * which Reload answers, or was removed, which Save as a new file answers; a hand-written file is rewritten only after
 * a confirmation. A built-in workflow opens read-only, with Duplicate… in place of Save. Every confirmation is a dialog
 * of its own, in front. */
export function WorkflowEditor({ api, agents, opening, onSaved, onClose }: Props) {
  // The workflow as read; null while it is, or a load that failed: the server's error, or a file that does not load.
  const [opened, setOpened] = useState<Opened | null>(null);
  const [unloaded, setUnloaded] = useState<string | null>(null);
  const [draft, setDraft] = useState<Draft | null>(null);
  // The step whose fields show, by index into draft.steps.
  const [current, setCurrent] = useState(0);
  // The server's last check, with the key (checkKey) of the draft it checked and the count of Check again presses
  // (rechecks) when it was asked; failed when the check was rejected, by an error status of any kind or no answer at
  // all, its problem then saying why, which Check again may get past.
  const [check, setCheck] = useState<(WorkflowCheck & { key: string; failed: boolean; rechecks: number }) | null>(null);
  // How many times Check again was pressed: the check runs anew on each, for a draft that did not change.
  const [rechecks, setRechecks] = useState(0);
  const [asking, setAsking] = useState<Asking>(null);
  const [saving, setSaving] = useState(false);
  // Why the last save failed, and whether because the file changed since it was opened (409), which Reload answers,
  // or was removed since (410), which Save as a new file answers; null when it did not fail.
  const [failure, setFailure] = useState<{ message: string; file: "changed" | "removed" | null } | null>(null);
  // The Check again buttons in the document: the form's, and the unsaved-changes question's while it asks.
  const checkAgainButtons = useRef(new Set<Element>());
  // True from the arrival of a check's answer while a Check again had the focus until the render showing that answer
  // has been laid out: the answer may take the button away, and with it the focus.
  const answeredCheckAgainWithFocus = useRef(false);
  // The controls the focus goes to when an answer takes away the Check again that had it (see the layout effect).
  const formFields = useRef<HTMLFieldSetElement>(null);
  const formSave = useRef<HTMLButtonElement>(null);
  const askSave = useRef<HTMLButtonElement>(null);
  const askCancel = useRef<HTMLButtonElement>(null);
  const builtInNoteId = useId();

  const load = useCallback(
    (from: Opening) => {
      const name = "edit" in from ? from.edit : from.copy;
      const take = (workflow: EditableWorkflow) => {
        if ("error" in workflow) {
          setUnloaded(`${workflow.path}: ${workflow.error}`);
          return;
        }
        const copy = "copy" in from;
        const initial = draftOf(copy ? "" : name, workflow.definition);
        setOpened({ file: copy ? null : workflow.file, builtIn: !copy && workflow.file === null, initial });
        setDraft(initial);
        setCurrent(0);
        setFailure(null);
      };
      return api.workflow(name).then(take, (error: Error) => setUnloaded(error.message));
    },
    [api],
  );
  useEffect(() => {
    load(opening);
  }, [load, opening]);

  const definition = useMemo(() => (draft ? definitionOf(draft) : null), [draft]);
  // The name and definition the server is asked about, as one string, to tell which draft a check answers.
  const checkKey = draft ? JSON.stringify([draft.name, definition]) : "";
  const localProblem = draft ? draftProblem(draft) : null;
  useEffect(() => {
    if (!draft || !definition || localProblem) {
      return;
    }
    let live = true;
    const answer = (answered: WorkflowCheck & { failed: boolean }) => {
      if (live) {
        const focused = document.activeElement;
        answeredCheckAgainWithFocus.current = focused !== null && checkAgainButtons.current.has(focused);
        setCheck({ ...answered, key: checkKey, rechecks });
      }
    };
    const timer = setTimeout(() => {
      api.checkWorkflow(draft.name, definition).then(
        (found) => answer({ ...found, failed: false }),
        (error: Error) => answer({ problem: `could not check the workflow: ${error.message}`, placeholders: [], failed: true }),
      );
    }, CHECK_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // checkKey stands for draft.name and definition.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api, checkKey, localProblem, rechecks]);
  // An answer other than a failure takes Check again away, and the focus would fall to body: it goes instead to the
  // dialog's Save when that can be pressed, else to where the problem is answered, the form's first field or the
  // question's Cancel. Once laid out, so that Save is enabled or disabled as the answer says.
  useLayoutEffect(() => {
    if (!answeredCheckAgainWithFocus.current) {
      return;
    }
    answeredCheckAgainWithFocus.current = false;
    if (document.activeElement !== null && document.activeElement !== document.body) {
      return;
    }
    const firstField = formFields.current?.querySelector<HTMLElement>("input:enabled, select:enabled, textarea:enabled");
    const targets = asking === "close" ? [askSave.current, askCancel.current] : [formSave.current, firstField];
    for (const target of targets) {
      target?.focus();
      if (target && document.activeElement === target) {
        return;
      }
    }
  }, [check, asking]);
  // The draft while it holds changes that Close would ask about: of a workflow that is not built in, other than it
  // was opened, or any draft once no file holds it (Opened.initial).
  const unsavedDraft =
    opened && draft && !opened.builtIn && (opened.initial === null || JSON.stringify(draft) !== JSON.stringify(opened.initial))
      ? draft
      : null;
  useUnsaved(unsavedDraft && `the changes to ${unsavedDraft.name || "the new workflow"}`, "drops");

  if (unloaded !== null || !opened || !draft || !definition) {
    // Titled as it will be once read, since the title is the dialog's accessible name and the focus lands in it now:
    // an edit by the workflow's name, a copy, which loads unnamed, as "New workflow". That a workflow is built in, known
    // only once read, is said in the loaded dialog's body for that reason, not in its title.
    return (
      <Dialog
        title={"edit" in opening ? opening.edit : "New workflow"}
        className="workflow-editor"
        onEscape={onClose}
      >
        {unloaded === null ? <p className="loading">Reading the workflow…</p> : <p className="problem">{unloaded}</p>}
        <footer>
          <button type="button" onClick={onClose} autoFocus>
            Close
          </button>
        </footer>
      </Dialog>
    );
  }

  const readOnly = opened.builtIn;
  // The last check of the draft shown if it failed, else null: Check again shows while it is set.
  const failedCheck = check?.key === checkKey && check.failed ? check : null;
  // Whether Check again was pressed since failedCheck was asked: its own check has not answered yet.
  const rechecking = failedCheck !== null && failedCheck.rechecks !== rechecks;
  const checked = check?.key === checkKey && !rechecking ? check : null;
  const problem = localProblem ?? checked?.problem ?? null;
  const canSave = !readOnly && !saving && localProblem === null && checked !== null && checked.problem === null;

  const edit = (change: Partial<Draft>) => setDraft({ ...draft, ...change });
  const editRole = (i: number, change: Partial<DraftRole>) =>
    edit({ roles: draft.roles.map((r, j) => (j === i ? { ...r, ...change } : r)) });
  const editStep = (change: Partial<DraftStep>) => edit({ steps: draft.steps.map((s, j) => (j === current ? { ...s, ...change } : s)) });
  const addStep = () => {
    let n = draft.steps.length + 1;
    while (draft.steps.some((s) => s.id === `step${n}`)) {
      n++;
    }
    // Row 0 is no role's, when there is none to give it.
    edit({ steps: [...draft.steps, newStep(`step${n}`, draft.roles[0]?.row ?? 0)] });
    setCurrent(draft.steps.length);
  };
  const removeStep = () => {
    edit({ steps: draft.steps.filter((_, j) => j !== current) });
    setCurrent(Math.max(0, Math.min(current, draft.steps.length - 2)));
  };
  const moveStep = (by: -1 | 1) => {
    const to = current + by;
    const [moved, other] = [draft.steps[current], draft.steps[to]];
    if (!moved || !other) {
      return;
    }
    edit({ steps: draft.steps.map((s, j) => (j === current ? other : j === to ? moved : s)) });
    setCurrent(to);
  };

  const save = (confirmed: boolean) => {
    if (!canSave) {
      return;
    }
    if (opened.file?.handWritten && !confirmed) {
      setAsking("hand-written");
      return;
    }
    setAsking(null);
    setSaving(true);
    setFailure(null);
    api.saveWorkflow(draft.name, definition, opened.file?.text ?? null).then(
      () => onSaved(draft.name),
      (error: Error) => {
        setSaving(false);
        const status = error instanceof HttpError ? error.status : null;
        setFailure({ message: error.message, file: status === 409 ? "changed" : status === 410 ? "removed" : null });
      },
    );
  };
  const close = () => (unsavedDraft ? setAsking("close") : onClose());
  const duplicate = () => {
    setOpened({ file: null, builtIn: false, initial: { ...draft, name: "" } });
    setDraft({ ...draft, name: "" });
  };
  const reload = () => {
    setAsking(null);
    load(opening);
  };
  // The draft becomes a new workflow's, its name shown to edit. Only the editor holds it now, edited or not.
  const saveAsNew = () => {
    setOpened({ ...opened, file: null, initial: null });
    setFailure(null);
  };
  const trackCheckAgain = (button: HTMLButtonElement) => {
    checkAgainButtons.current.add(button);
    return () => {
      checkAgainButtons.current.delete(button);
    };
  };
  // Mounted from a failed check until the next answer, so that the focus stays on it while the check it started runs;
  // aria-disabled rather than disabled then, as a web view may move the focus off a button that becomes disabled. An
  // answer that takes it away hands the focus on (the layout effect after the check's).
  const checkAgainButton = !readOnly && failedCheck !== null && (
    <button type="button" ref={trackCheckAgain} aria-disabled={rechecking || undefined} onClick={() => rechecking || setRechecks((n) => n + 1)}>
      Check again
    </button>
  );

  const step = draft.steps[current];
  const placeholders = (checked ?? check)?.placeholders ?? [];
  const nameFixed = opened.file !== null || readOnly;
  return (
    <>
      <Dialog
        title={draft.name || "New workflow"}
        className="workflow-editor"
        onEscape={saving ? undefined : close}
      >
        {opened.file && <p className="where">{opened.file.path}</p>}
        {readOnly && <p id={builtInNoteId}>Built in, read-only</p>}
        <fieldset ref={formFields} disabled={readOnly || saving}>
          {!nameFixed && (
            <label>
              Name
              <input
                value={draft.name}
                onChange={(e) => edit({ name: e.target.value })}
                placeholder="letters, digits, - and _"
                autoFocus
              />
            </label>
          )}
          <label>
            Description
            <input value={draft.description} onChange={(e) => edit({ description: e.target.value })} autoFocus={nameFixed && !readOnly} />
          </label>
          <label className="check">
            <input type="checkbox" checked={draft.watchPr} onChange={(e) => edit({ watchPr: e.target.checked })} />
            Runs watch their pull request until merged and built
          </label>

          <h3>Roles</h3>
          <table className="roles">
            <thead>
              <tr>
                <th>Key</th>
                <th>Label</th>
                <th>Agent</th>
                <th>Model</th>
                <th />
              </tr>
            </thead>
            <tbody>
              {draft.roles.map((r, i) => (
                <tr key={r.row}>
                  <td>
                    <input aria-label={`role ${i + 1} key`} value={r.key} onChange={(e) => editRole(i, { key: e.target.value })} />
                  </td>
                  <td>
                    <input aria-label={`role ${i + 1} label`} value={r.label} onChange={(e) => editRole(i, { label: e.target.value })} />
                  </td>
                  <td>
                    <select aria-label={`role ${i + 1} agent`} value={r.agent} onChange={(e) => editRole(i, { agent: e.target.value })}>
                      <option value="">the run&apos;s, else the default</option>
                      {[...new Set([...agents, r.agent].filter(Boolean))].map((kind) => (
                        <option key={kind} value={kind}>
                          {kind}
                        </option>
                      ))}
                    </select>
                  </td>
                  <td>
                    <input
                      aria-label={`role ${i + 1} model`}
                      value={r.model}
                      onChange={(e) => editRole(i, { model: e.target.value })}
                      placeholder="the harness's own"
                    />
                  </td>
                  <td>
                    <button
                      type="button"
                      aria-label={`Remove role ${r.key || i + 1}`}
                      onClick={() => edit({ roles: draft.roles.filter((_, j) => j !== i) })}
                    >
                      Remove
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          <div className="actions">
            <button type="button" onClick={() => edit({ roles: [...draft.roles, { row: nextRow(), key: "", label: "", agent: "", model: "" }] })}>
              Add role
            </button>
          </div>

          <h3>Steps</h3>
          <div className="steps">
            <ul aria-label="steps">
              {draft.steps.map((s, i) => (
                <li key={s.row}>
                  <button type="button" aria-pressed={i === current} onClick={() => setCurrent(i)}>
                    {s.id || "(no id)"}
                  </button>
                </li>
              ))}
            </ul>
            <div className="actions">
              <button type="button" onClick={addStep}>
                Add step
              </button>
              <button type="button" onClick={removeStep} disabled={!step}>
                Remove step
              </button>
              <button type="button" onClick={() => moveStep(-1)} disabled={current === 0}>
                Up
              </button>
              <button type="button" onClick={() => moveStep(1)} disabled={current >= draft.steps.length - 1}>
                Down
              </button>
            </div>
          </div>
          {step && (
            <div role="group" aria-label={`step ${step.id}`} className="step">
              <div className="row">
                <label>
                  id
                  <input value={step.id} onChange={(e) => editStep({ id: e.target.value })} />
                </label>
                <label>
                  role
                  <select value={step.role} onChange={(e) => editStep({ role: Number(e.target.value) })}>
                    {!draft.roles.some((r) => r.row === step.role) && <option value={step.role}>(removed)</option>}
                    {draft.roles.map((r) => (
                      <option key={r.row} value={r.row}>
                        {r.key || "(no key)"}
                      </option>
                    ))}
                  </select>
                </label>
                <label>
                  file
                  <input value={step.file} onChange={(e) => editStep({ file: e.target.value })} />
                </label>
                <label>
                  loop_to
                  <select
                    value={step.loopTo ?? ""}
                    onChange={(e) => editStep({ loopTo: e.target.value === "" ? null : Number(e.target.value) })}
                  >
                    <option value="">none</option>
                    {step.loopTo !== null && !draft.steps.some((s) => s.row === step.loopTo) && <option value={step.loopTo}>(removed)</option>}
                    {/* Another step: a step cannot loop back to itself. */}
                    {draft.steps
                      .filter((s) => s.row !== step.row)
                      .map((s) => (
                        <option key={s.row} value={s.row}>
                          {s.id || "(no id)"}
                        </option>
                      ))}
                  </select>
                </label>
              </div>
              <div className="prompts">
                <div className="texts">
                  <label>
                    prompt
                    <textarea value={step.prompt} rows={8} onChange={(e) => editStep({ prompt: e.target.value })} />
                  </label>
                  <label>
                    again
                    <textarea value={step.again} rows={3} onChange={(e) => editStep({ again: e.target.value })} placeholder="not set" />
                  </label>
                  <label>
                    fresh_note
                    <textarea value={step.fresh_note} rows={3} onChange={(e) => editStep({ fresh_note: e.target.value })} placeholder="not set" />
                  </label>
                </div>
                <aside aria-label="placeholders" className="placeholders">
                  <p>Placeholders the prompts may use:</p>
                  <ul>
                    {placeholders.map((p) => (
                      <li key={p}>
                        <code>{`{${p}}`}</code>
                      </li>
                    ))}
                  </ul>
                </aside>
              </div>
              <div className="flags">
                {STEP_FLAGS.map((flag) => (
                  // The label's title is the tooltip over the key; the checkbox's, which the label's does not give it,
                  // is its accessible description.
                  <label key={flag} className="check" title={STEP_FLAG_HELP[flag]}>
                    <input
                      type="checkbox"
                      checked={step[flag]}
                      title={STEP_FLAG_HELP[flag]}
                      onChange={(e) => editStep({ [flag]: e.target.checked })}
                    />
                    {flag}
                  </label>
                ))}
              </div>
            </div>
          )}
        </fieldset>
        {/* Mounted, empty, while the definition checks clean, so that a screen reader says the first problem too: a
         * status region is read as its content changes, not as it is inserted holding it. */}
        {!readOnly && (
          <div className={problem !== null ? "problem" : undefined} role="status">
            {problem !== null ? (
              <>
                <pre>{problem}</pre>
                {checkAgainButton}
              </>
            ) : (
              rechecking && (
                <>
                  <p className="loading">Checking again…</p>
                  {checkAgainButton}
                </>
              )
            )}
          </div>
        )}
        {saving && <p className="loading">Saving…</p>}
        {failure && (
          <Failure>
            <pre>{failure.message}</pre>
            {failure.file === "changed" && opened.file && (
              <button type="button" onClick={() => setAsking("reload")}>
                Reload
              </button>
            )}
            {failure.file === "removed" && opened.file && (
              <button type="button" onClick={saveAsNew}>
                Save as a new file
              </button>
            )}
          </Failure>
        )}
        <footer>
          {/* Focused when no field can be: the workflow is built in. It is described by that note, since this is where
              the focus lands once read, inside the dialog the loading state opened: a screen reader says a dialog's
              own description only as the focus enters it, before the note exists. */}
          <button
            type="button"
            onClick={close}
            disabled={saving}
            autoFocus={readOnly}
            aria-describedby={readOnly ? builtInNoteId : undefined}
          >
            Close
          </button>
          {readOnly ? (
            <button type="button" className="primary" onClick={duplicate}>
              Duplicate…
            </button>
          ) : (
            <button type="button" ref={formSave} className="primary" onClick={() => save(false)} disabled={!canSave}>
              Save
            </button>
          )}
        </footer>
      </Dialog>
      {asking === "hand-written" && opened.file && (
        <Dialog title="Rewrite a hand-written file?" className="confirm" onEscape={() => setAsking(null)}>
          <p>
            {opened.file.path} was written by hand; saving rewrites it without its comments, and its <code>use</code> lines
            become the steps they name, with the built-in prompts&apos; text.
          </p>
          <footer>
            <button type="button" onClick={() => setAsking(null)} autoFocus>
              Cancel
            </button>
            <button type="button" className="primary" onClick={() => save(true)}>
              Save
            </button>
          </footer>
        </Dialog>
      )}
      {asking === "close" && (
        <Dialog title="Unsaved changes" className="confirm" onEscape={() => setAsking(null)}>
          <p>{draft.name || "The new workflow"} has changes that are not saved.</p>
          {!canSave && (
            <div className="problem">
              {problem === null ? (
                <p>It cannot be saved until the server has checked it.</p>
              ) : (
                <>
                  <p>It cannot be saved:</p>
                  <pre>{problem}</pre>
                </>
              )}
              {checkAgainButton}
            </div>
          )}
          <footer>
            <button type="button" ref={askCancel} onClick={() => setAsking(null)} autoFocus>
              Cancel
            </button>
            <button type="button" className="danger" onClick={onClose}>
              Discard
            </button>
            <button type="button" ref={askSave} className="primary" onClick={() => save(false)} disabled={!canSave}>
              Save
            </button>
          </footer>
        </Dialog>
      )}
      {asking === "reload" && opened.file && (
        <Dialog title="Reload the workflow?" className="confirm" onEscape={() => setAsking(null)}>
          <p>Reading {opened.file.path} again discards the changes made here.</p>
          <footer>
            <button type="button" onClick={() => setAsking(null)} autoFocus>
              Cancel
            </button>
            <button type="button" className="danger" onClick={reload}>
              Reload
            </button>
          </footer>
        </Dialog>
      )}
    </>
  );
}
