import { type FormEvent, useEffect, useRef, useState } from "react";
import { type Api, DEFAULT_PERMISSION_MODE, DEFAULT_WORKFLOW, type OfferedRole, type OfferedWorkflow, type Project, type RunOptions, type TaskSource } from "../api";
import { keepDraft, keptDraft } from "../drafts";
import { shortcutOf } from "../shortcuts";
import { useUnsaved } from "../unsaved";
import { Dialog } from "./Dialog";
import { Failure } from "./Failure";
import { type Opening, WorkflowEditor } from "./WorkflowEditor";

interface Props {
  api: Api;
  project: Project;
  /** Gets the run once the server has started it. */
  onStarted: (run: string) => void;
  /** Called by Cancel or Escape, which are disabled while the run is being started and while the workflow editor is
   * open, once a typed task or issue number, if any, is confirmed discarded, and so forgotten. */
  onClose: () => void;
}

/** DEFAULT_WORKFLOW where it is among workflows and loads; null, for one to be picked, where not. */
function defaultIfLoads(workflows: OfferedWorkflow[]): string | null {
  return workflows.some((w) => w.name === DEFAULT_WORKFLOW && "roles" in w) ? DEFAULT_WORKFLOW : null;
}

/** What a role's row sets for it: an agent, one of the harnesses offered, and a model; each empty for not set, which
 * leaves the role to the run's agent and model, else to its default. */
interface RoleChoice {
  agent: string;
  model: string;
}

/** The roles of the workflow named name among workflows, in their order; none for one that is not there or does not
 * load. */
function rolesOf(workflows: OfferedWorkflow[] | undefined, name: string | null): OfferedRole[] {
  const found = workflows?.find((w) => w.name === name);
  return found && "roles" in found ? found.roles : [];
}

/** The value of field that choices set, by role, for each of roles, a model trimmed; undefined where none is set, for
 * the request to leave it out. A choice for a role not in roles is left out too, as `run` would refuse it: choices
 * can hold one after the workflows read again drop the workflow picked. */
function setByRole(choices: Map<string, RoleChoice>, roles: OfferedRole[], field: keyof RoleChoice): Record<string, string> | undefined {
  const set = roles.flatMap(({ role }) => {
    const value = choices.get(role)?.[field].trim();
    return value ? [[role, value]] : [];
  });
  return set.length > 0 ? Object.fromEntries(set) : undefined;
}

/** Whether the run watches its pull request and answers its reviews, each as the user ticked it; one left out is the
 * workflow's to say, in the box and in the run, as `run` takes it without the flag. */
interface PullRequestChoices {
  watch?: boolean;
  answer?: boolean;
}

/** The issue number text gives, blanks around it aside; null for a text that is no whole number from 1, or one too
 * large for a number to hold exactly, which would name another issue. */
function issueNumber(text: string): number | null {
  const n = /^\d+$/.test(text.trim()) ? Number(text) : 0;
  return n > 0 && Number.isSafeInteger(n) ? n : null;
}

/** What the run form says of a permission mode beside its name, where its name does not say enough. */
const MODE_NOTES = new Map([["plan", "agents write nothing, so the run stops at its first handoff"]]);

/** A form for a new run in project: its task or the GitHub issue to take it from, workflow, agent and model, an agent
 * and a model for each role of the workflow, the permission mode of every role, whether it opens a pull request, runs
 * in a worktree of its own and is judged by the local quality gate, which cannot be ticked where the project's machine
 * is known not to run it, and whether it watches its pull request until merged and built and, while it does, answers
 * the reviews there, each as its workflow says unless the user says otherwise.
 * Under the workflow, Edit… and New… open the workflow editor on the one picked or on a copy of the default one; the
 * form waits while it is open, and after a save reads the workflows again and picks the one saved, where it loads.
 * Start starts it, as does Ctrl/Cmd+Enter in the form (shortcuts.ts); an error the server answers stays in the form,
 * with what was entered, until the next Start. The task is kept for project on this computer (keepDraft) as it is
 * typed, and the form opens with the one kept, until a run is started with it or it is discarded; it counts as unsaved
 * work all the same, kept or not. An issue number counts too, but is not kept. Each stays in the form while the other is
 * chosen. */
export function RunForm({ api, project, onStarted, onClose }: Props) {
  // What /workflows gave, the error that kept it from giving it, or null until it answers.
  const [offered, setOffered] = useState<{ options: RunOptions } | { error: string } | null>(null);
  const [task, setTask] = useState(() => keptDraft({ kind: "task", project }));
  const [issue, setIssue] = useState("");
  // Whether the run takes its task from the issue, not from the task typed.
  const [fromIssue, setFromIssue] = useState(false);
  const taskTyped = task.trim() !== "";
  const issueTyped = issue.trim() !== "";
  useUnsaved(taskTyped ? "the task typed into New run" : null, "keeps");
  useUnsaved(issueTyped ? "the issue number typed into New run" : null, "drops");
  // The workflow picked; null until one is.
  const [picked, setPicked] = useState<string | null>(null);
  // An agent and a model for the run's roles that their rows leave empty; empty for each role's default.
  const [agent, setAgent] = useState("");
  const [model, setModel] = useState("");
  // What each role's row sets, by role key. A pick of a workflow keeps the entries of the roles it shares with the
  // one before and drops the others; a workflow read again that falls back to the default keeps them all, so an entry
  // may be for a role no row shows, which setByRole leaves out. A Map, since a role key such as `constructor` names a
  // member every object has.
  const [choices, setChoices] = useState<Map<string, RoleChoice>>(new Map());
  const [permissionMode, setPermissionMode] = useState(DEFAULT_PERMISSION_MODE);
  const [noPr, setNoPr] = useState(false);
  const [worktree, setWorktree] = useState(true);
  const [gateTicked, setGateTicked] = useState(false);
  // Why the project's machine cannot run the gate; null when it can, until the server answers, and when it cannot tell:
  // the run's own check decides then.
  const [gateProblem, setGateProblem] = useState<string | null>(null);
  // Empty again whenever the workflow may change: after each pick of one, and when the workflows cannot be read.
  const [prChoices, setPrChoices] = useState<PullRequestChoices>({});
  // True from Start until the server answers: the form can then be neither changed, sent again nor closed.
  const [starting, setStarting] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  // True while the question whether to discard the task and issue number typed, which Cancel and Escape ask, is open.
  const [discarding, setDiscarding] = useState(false);
  // Pick workflow name among workflows, keeping the rows of the roles it shares with the one picked before.
  function pickAmong(workflows: OfferedWorkflow[] | undefined, name: string) {
    setPicked(name);
    setPrChoices({});
    const shared = new Set(rolesOf(workflows, name).map((r) => r.role));
    setChoices((old) => new Map([...old].filter(([role]) => shared.has(role))));
  }
  // What the workflow editor is open on; null while it is closed.
  const [editing, setEditing] = useState<Opening | null>(null);
  // How many times the workflows were read again after a save in the editor; each change reads them again.
  const [generation, setGeneration] = useState(0);
  // The workflow saved in the editor that the read under way is to pick; null when it is to pick none.
  const toPick = useRef<string | null>(null);
  useEffect(() => {
    let current = true;
    api.workflows().then(
      (options) => {
        if (!current) {
          return;
        }
        setOffered({ options });
        const name = toPick.current;
        toPick.current = null;
        if (name !== null) {
          // One that does not load now falls back as on the first read.
          if (options.workflows.some((w) => w.name === name && "roles" in w)) {
            pickAmong(options.workflows, name);
          } else {
            setPicked(null);
            setPrChoices({});
          }
        }
      },
      (error: Error) => {
        if (current) {
          setOffered({ error: error.message });
          // The run takes DEFAULT_WORKFLOW now, and the form shows no box to change what was ticked for another.
          setPrChoices({});
        }
      },
    );
    return () => {
      current = false;
    };
  }, [api, generation]);
  useEffect(() => {
    let current = true;
    api.gateProblem(project).then(
      (why) => current && setGateProblem(why),
      () => current && setGateProblem(null),
    );
    return () => {
      current = false;
    };
  }, [api, project]);
  const options = offered && "options" in offered ? offered.options : null;
  // The workflow Start sends: the one picked, else DEFAULT_WORKFLOW where it loads. When /workflows failed, which a
  // workflows directory that cannot be listed makes it do, DEFAULT_WORKFLOW, as `run`, which still offers the built-in
  // ones then, takes it. null while the workflows are read, and while one is to be picked.
  let workflow: string | null = null;
  if (options) {
    workflow = picked ?? defaultIfLoads(options.workflows);
  } else if (offered) {
    workflow = DEFAULT_WORKFLOW;
  }
  const chosen = options?.workflows.find((w) => w.name === workflow);
  const roles = rolesOf(options?.workflows, workflow);
  // What the workflow says of the pull request; undefined for a workflow that does not load, or a /workflows that
  // failed: the Watch and Answer boxes are not offered then.
  const workflowSays = chosen && "watch_pr" in chosen ? chosen : undefined;
  const watches = !noPr && (prChoices.watch ?? workflowSays?.watch_pr ?? false);
  const answers = watches && (prChoices.answer ?? workflowSays?.answer_reviews ?? false);
  // Ticked before the server said the machine cannot run it, the box is unticked again.
  const gated = gateTicked && gateProblem === null;
  const pick = (name: string) => pickAmong(options?.workflows, name);
  const onSaved = (name: string) => {
    setEditing(null);
    toPick.current = name;
    // Until the workflows are read again, the form shows them being read, and cannot start a run on the old ones.
    setOffered(null);
    setGeneration((g) => g + 1);
  };
  const choose = (role: string, change: Partial<RoleChoice>) =>
    setChoices((old) => new Map(old).set(role, { agent: "", model: "", ...old.get(role), ...change }));
  // What a role's row left empty falls back to, as `run` takes it: the run's agent and model, else the role's default,
  // which is the workflow's, or for an agent the workflow does not name, the built-in one (/workflows does not say
  // which).
  const agentFallback = (r: OfferedRole) => (agent ? `${agent} (the run's)` : `${r.agent} (default)`);
  const modelFallback = (r: OfferedRole) => {
    if (model.trim()) {
      return `${model.trim()} (the run's)`;
    }
    return r.model ? `${r.model} (default)` : "the harness's own";
  };
  const kinds = options?.agents.map((kind) => (
    <option key={kind} value={kind}>
      {kind}
    </option>
  ));
  const number = issueNumber(issue);
  // What Start sends to say what to build; null until that is entered.
  let source: TaskSource | null = null;
  if (fromIssue) {
    source = number === null ? null : { issue: number };
  } else if (taskTyped) {
    source = { task: task.trim() };
  }
  const ready = source !== null && workflow !== null && !starting && editing === null;
  const submit = (event: FormEvent) => {
    event.preventDefault();
    // The tests of source and workflow narrow them for the request; ready holds them too.
    if (!ready || source === null || workflow === null) {
      return;
    }
    setStarting(true);
    setProblem(null);
    const request = {
      ...source,
      workflow,
      agent: agent || undefined,
      model: model.trim() || undefined,
      role_agents: setByRole(choices, roles, "agent"),
      role_models: setByRole(choices, roles, "model"),
      permission_mode: permissionMode,
      no_pr: noPr,
      worktree,
      quality_gate: gated,
      watch_pr: noPr ? undefined : prChoices.watch,
      answer_reviews: watches ? prChoices.answer : undefined,
    };
    api.startRun(project, request).then(
      (run) => {
        // A run from an issue used no task: one typed stays kept for the next.
        if (!fromIssue) {
          keepDraft({ kind: "task", project }, "");
        }
        onStarted(run);
      },
      (error: Error) => {
        setStarting(false);
        setProblem(error.message);
      },
    );
  };
  const typeTask = (text: string) => {
    setTask(text);
    keepDraft({ kind: "task", project }, text);
  };
  // What closing the form would discard; empty for nothing.
  const typed = [taskTyped && "task", issueTyped && "issue number"].filter(Boolean).join(" and the ");
  const cancel = () => (typed === "" ? onClose() : setDiscarding(true));
  return (
    <>
      <Dialog title="New run" project={project} className="run-form" onEscape={starting ? undefined : cancel}>
        {/* Only keys in the form come here, and it holds the focus only while New run is the front dialog: Start's key
            belongs to it alone. */}
        <form
          onSubmit={submit}
          onKeyDown={(event) => {
            if (shortcutOf(event.nativeEvent) === "start") {
              event.preventDefault();
              event.currentTarget.requestSubmit();
            }
          }}
        >
          <fieldset disabled={starting || editing !== null}>
            <fieldset className="task-source">
              <legend>Start from</legend>
              <label className="check">
                <input type="radio" name="task-source" checked={!fromIssue} onChange={() => setFromIssue(false)} />
                A task
              </label>
              <label className="check">
                <input type="radio" name="task-source" checked={fromIssue} onChange={() => setFromIssue(true)} />
                A GitHub issue
              </label>
            </fieldset>
            {/* Hidden rather than taken out: put back, its autoFocus would take the focus from the radio picked. */}
            <label hidden={fromIssue}>
              Task
              <textarea value={task} onChange={(e) => typeTask(e.target.value)} rows={4} autoFocus />
            </label>
            {fromIssue && (
              <label>
                Issue number
                <input value={issue} onChange={(e) => setIssue(e.target.value)} inputMode="numeric" />
              </label>
            )}
            {fromIssue && issueTyped && number === null && <p className="problem">An issue number is a whole number from 1.</p>}
            <label>
              Workflow
              <select value={workflow ?? ""} onChange={(e) => pick(e.target.value)} disabled={!options}>
                {workflow === null && (
                  <option value="" disabled>
                    {options ? "pick one" : ""}
                  </option>
                )}
                {!options && workflow !== null && <option value={workflow}>{workflow}</option>}
                {options?.workflows.map((w) => (
                  <option key={w.name} value={w.name} disabled={!("roles" in w)} title={"error" in w ? w.error : undefined}>
                    {"error" in w ? `${w.name} (does not load)` : w.name}
                  </option>
                ))}
              </select>
            </label>
            <div className="workflow-actions">
              <button type="button" onClick={() => workflow && setEditing({ edit: workflow })} disabled={!chosen || !("roles" in chosen)}>
                Edit…
              </button>
              <button type="button" onClick={() => setEditing({ copy: DEFAULT_WORKFLOW })} disabled={!options}>
                New…
              </button>
            </div>
            {offered === null && <p className="loading">Reading the workflows…</p>}
            {offered && "error" in offered && (
              <p className="problem">
                {offered.error}; the run takes the {DEFAULT_WORKFLOW} workflow
              </p>
            )}
            {chosen && "description" in chosen && chosen.description && <p className="description">{chosen.description}</p>}
            <div className="role-agents">
              <div className="row">
                <label>
                  Agent
                  <select value={agent} onChange={(e) => setAgent(e.target.value)}>
                    <option value="">the workflow&apos;s</option>
                    {kinds}
                  </select>
                </label>
                <label>
                  Model
                  <input value={model} onChange={(e) => setModel(e.target.value)} placeholder="the workflow's" />
                </label>
              </div>
              {roles.map((r) => {
                const choice = choices.get(r.role);
                return (
                  <div key={r.role} role="group" aria-label={`role ${r.label}`} className="row">
                    <span className="role-label">{r.label}</span>
                    <select
                      aria-label={`${r.label} agent`}
                      className={choice?.agent ? undefined : "unset"}
                      value={choice?.agent ?? ""}
                      onChange={(e) => choose(r.role, { agent: e.target.value })}
                    >
                      <option value="">{agentFallback(r)}</option>
                      {kinds}
                    </select>
                    <input
                      aria-label={`${r.label} model`}
                      value={choice?.model ?? ""}
                      onChange={(e) => choose(r.role, { model: e.target.value })}
                      placeholder={modelFallback(r)}
                    />
                  </div>
                );
              })}
            </div>
            <label>
              Permission mode
              <select value={permissionMode} onChange={(e) => setPermissionMode(e.target.value)}>
                {/* Until /workflows answers, and when it failed, the one mode every server takes. */}
                {(options?.permission_modes ?? [DEFAULT_PERMISSION_MODE]).map((mode) => {
                  const note = MODE_NOTES.get(mode);
                  return (
                    <option key={mode} value={mode}>
                      {note ? `${mode}: ${note}` : mode}
                    </option>
                  );
                })}
              </select>
            </label>
            <label className="check">
              <input type="checkbox" checked={noPr} onChange={(e) => setNoPr(e.target.checked)} />
              No pull request
            </label>
            <label className="check">
              <input type="checkbox" checked={worktree} onChange={(e) => setWorktree(e.target.checked)} />
              Separate worktree
            </label>
            <label className="check">
              <input type="checkbox" checked={gated} disabled={gateProblem !== null} onChange={(e) => setGateTicked(e.target.checked)} />
              Quality gate
            </label>
            {gateProblem !== null && <p className="problem">{gateProblem}</p>}
            {workflowSays && (
              <>
                <label className="check">
                  <input
                    type="checkbox"
                    checked={watches}
                    disabled={noPr}
                    onChange={(e) => setPrChoices({ ...prChoices, watch: e.target.checked })}
                  />
                  Watch the pull request until merged and built
                </label>
                <label className="check">
                  <input
                    type="checkbox"
                    checked={answers}
                    disabled={!watches}
                    onChange={(e) => setPrChoices({ ...prChoices, answer: e.target.checked })}
                  />
                  Answer review comments
                </label>
              </>
            )}
          </fieldset>
          {starting && <p className="loading">Starting the run…</p>}
          {problem !== null && (
            <Failure>
              <pre>{problem}</pre>
            </Failure>
          )}
          <footer>
            <button type="button" onClick={cancel} disabled={starting || editing !== null}>
              Cancel
            </button>
            <button type="submit" className="primary" disabled={!ready}>
              Start
            </button>
          </footer>
        </form>
      </Dialog>
      {discarding && (
        <Dialog title={`Discard the ${typed}?`} className="confirm" onEscape={() => setDiscarding(false)}>
          <p>What you typed is not kept once the form closes.</p>
          <footer>
            <button type="button" onClick={() => setDiscarding(false)} autoFocus>
              Keep editing
            </button>
            <button
              type="button"
              className="danger"
              onClick={() => {
                keepDraft({ kind: "task", project }, "");
                onClose();
              }}
            >
              Discard
            </button>
          </footer>
        </Dialog>
      )}
      {editing && options && (
        // After the form, so that it is in front.
        <WorkflowEditor api={api} agents={options.agents} opening={editing} onSaved={onSaved} onClose={() => setEditing(null)} />
      )}
    </>
  );
}
