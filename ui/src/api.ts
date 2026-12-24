// The protocol of `octoflow serve`: its run records, file lists, events and agents, and the setup checks. The engine's RunServer
// (engine/src/serve.rs) and RunWatch document the endpoints and the events, and RunRecord (engine/src/cli/listing.rs) every
// key of a record.

/** What the Tauri shell's `server` command gives: where the sidecar's server listens and its token, from `serve`'s
 * first line, the project to show first, and the release version. */
export interface Connection {
  url: string;
  token: string;
  /** The project to show first: the checkout a development build of the app was built in; null for a release's
   * app, which belongs to none. */
  project: string | null;
  /** The release version, as `octoflow --version` prints it: the engine's, which the app links. */
  version: string;
}

/** A project as the server takes it: a directory on this computer, which may start with ~. */
export interface Project {
  cwd: string;
}

/** One of the workflow's steps as the run record gives it. */
export interface Step {
  id: string;
  role: string;
  /** The workflow's label for the role, as its pane shows it. */
  role_label: string;
  /** The step a CHANGES_REQUESTED sends the run back to; null for a step that gives no verdict. */
  loop_to: string | null;
  /** true when the quality loop follows, or followed, this step's turns in this run. */
  quality_gated: boolean;
}

/** A role's agent that the run has started, by its herdr name and harness. */
export interface AgentRef {
  role: string;
  name: string;
  kind: string;
}

/** What the window types into an agent: text submitted as a prompt, or keys pressed in order, as herdr names them
 * (`esc`, `enter`, `up`, `ctrl+c`). */
export type AgentInput = { text: string } | { keys: string[] };

/** One line of an ACP agent's journal (the engine's acp/journal.rs), by kind; every line has seq, from 1 up, and at,
 * RFC 3339. update and permission's toolCall and options are ACP's own objects, passed on as the agent sent them
 * (https://agentclientprotocol.com/protocol/schema). A kind the app does not know is skipped. */
export type AgentEvent = { seq: number; at: string } & (
  | { kind: "session"; session: string; harness: string; resumed: boolean }
  | { kind: "prompt"; text: string; from: "orchestrator" | "human" }
  | { kind: "update"; update: AcpUpdate }
  | { kind: "permission"; request: number; toolCall: AcpToolCall | null; options: AcpPermissionOption[] | null }
  | { kind: "answered"; request: number; option: string; by: "human" | "stop" }
  | { kind: "turn_end"; stopReason: string | null }
  | { kind: "waiting"; why: "interview" | "blocked" | "idle" }
  | { kind: "wait_ended" }
  | { kind: "exited"; error?: string }
);

/** ACP's session/update, of the kinds the conversation shows; the rest are skipped. */
export type AcpUpdate =
  | { sessionUpdate: "agent_message_chunk" | "agent_thought_chunk" | "user_message_chunk"; content: AcpContent }
  | ({ sessionUpdate: "tool_call" | "tool_call_update" } & AcpToolCall)
  | { sessionUpdate: "plan"; entries: AcpPlanEntry[] }
  | { sessionUpdate: string };

/** One entry of ACP's agent plan (https://agentclientprotocol.com/protocol/agent-plan): a `plan` update holds the
 * agent's whole plan, each entry a task it means to do, and replaces the plan before it. */
export interface AcpPlanEntry {
  content: string;
  priority?: "high" | "medium" | "low";
  status: "pending" | "in_progress" | "completed";
}

/** ACP's content block; only text is shown. */
export interface AcpContent {
  type: string;
  text?: string;
}

/** ACP's tool call, as a tool_call update, its later tool_call_updates (which carry only what changed), and a
 * permission request have it. */
export interface AcpToolCall {
  toolCallId: string;
  title?: string;
  kind?: string;
  status?: "pending" | "in_progress" | "completed" | "failed";
}

/** An option a permission request offers. */
export interface AcpPermissionOption {
  optionId: string;
  name: string;
  kind: string;
}

/** An ACP agent's current session, as GET /agent/events gives it after a seq: session_start the seq the session
 * started at (null before any), events those after the seq asked for, and answerable whether the run can be
 * answered now, its orchestrator listening. */
export interface Conversation {
  session_start: number | null;
  events: AgentEvent[];
  answerable: boolean;
}

/** One handoff file's turn as the run saved it (the engine's Workflow::turn_record); null means not known, or not
 * yet. `recording.test.ts` holds the keys to what the server sends, but not those of tokens' counts, of which the
 * recording has no example. */
export interface Turn {
  step: string;
  role: string;
  round: number;
  /** The quality round the turn belongs to; 0 for a step the quality gate does not judge. */
  quality_round: number;
  /** The handoff file the turn writes, by its name in the run directory. */
  file: string;
  /** The harness, model and session the turn's agent ran in; all null for a quality analysis, which runs no agent,
   * model also for the harness's own, and session for a turn that ended in another session than it started in.
   * model is the one the agent ran on, which is not the role's when its harness did not offer that (unoffered_model). */
  agent: string | null;
  model: string | null;
  /** The role's model when the turn's agent was not offered it, and so ran on model instead, or on the harness's own
   * where model is null; null when it ran on the role's. */
  unoffered_model: string | null;
  session: string | null;
  /** The tokens of the answers the turn's agent gave, by kind (the engine's Tokens::to_json names the kinds), counted
   * once the run is done; "unknown" when the turn's session has no usage to count; null until the run is done, and
   * always for a quality analysis. */
  tokens: Record<string, number> | "unknown" | null;
  /** true for a turn whose length a human decides: an interview, or a wait for the answer to a BLOCKED report. */
  human_paced: boolean;
  started_at: string | null;
  ended_at: string | null;
  /** From started_at to ended_at; null while either is. */
  seconds: number | null;
  /** Of seconds, how many the agent waited for the human's answer to a permission (an ACP run), and how many it
   * reported waiting on something outside the run or waited for its usage limit to reset; absent when not recorded
   * (the engine's TurnRecord says when). */
  waited_seconds?: number;
  outside_wait_seconds?: number;
  /** What the turn waits on outside the run, as its role reports it or as its agent's usage limit with its reset in
   * local time, and since when (an ISO time), while that wait stands; absent while none does. */
  waiting_on?: { on: string; since: string };
}

/** One verdict a verdict step gave: the round it judged, the step's id, and APPROVE or CHANGES_REQUESTED. */
export interface StepVerdict {
  round: number;
  step: string;
  verdict: string;
}

/** Where a run stands (RunRecord.condition), each case taking precedence over those after it: Condition in the
 * engine's runs.rs. */
export type RunCondition = "unreadable" | "closed" | "running" | "stale" | "failed" | "finished";

/** One run as `list --json` prints it (RunRecord in the engine's cli/listing.rs, whose fields say what each key holds);
 * null means the key does not apply. `recording.test.ts` holds the keys to what the server sends. */
export interface RunRecord {
  id: string;
  key: string;
  task: string;
  workflow: string;
  steps: Step[] | null;
  /** Whether the run ends by publishing its branch: in a pull request, or after `resume --no-pr` in the pushed branch
   * alone. False for a run started with `--no-pr`. */
  pull_request: boolean;
  phase: string;
  round: number;
  quality_round: number | null;
  role: string | null;
  pane: string | null;
  /** The agents the run has started, in the order it started them. */
  agents: AgentRef[];
  /** Where its agents run: "acp" for a run whose agents the app reads from their journals and answers
   * (Api.agentEvents), "herdr" for one in herdr panes. */
  backend: "herdr" | "acp";
  health: "running" | "stale" | null;
  health_reason: string | null;
  /** Where the run stands, as one case (GLOSSARY.md's Run condition): whether a running one waits on the human is
   * waiting's and asks', not this. */
  condition: RunCondition;
  /** Seconds since state.json was written, when the server read it. */
  heartbeat_age: number;
  /** detail: a blocked run's question, an interview's role, a stale run's resume command; null when the run saved
   * none, and for a stale "acp" run, which the app resumes (Api.resumeRun). When an interview is sent, the engine's
   * RunRecord::waiting says. */
  waiting: { reason: "blocked" | "interview" | "stale"; detail: string | null } | null;
  /** What the agents of a running "acp" run ask of the human now, one entry per role that asks something, in the
   * order of agents; [] for every other run. serve sends it; `octoflow list --json`, which the app does not read,
   * leaves it out. */
  asks: RoleAsks[];
  verdict: string | null;
  /** Each verdict a verdict step gave, in the order given. */
  verdicts: StepVerdict[];
  /** verdict as `octoflow list` words it, as in "CHANGES_REQUESTED by accept" (RunRecord::verdict_words in the engine's
   * cli/listing.rs). */
  verdict_words: string | null;
  /** Why the run failed; null or "" when it did not. Any other text, blanks alone included, is a failure, as `octoflow
   * list` counts it (set in the engine's cli/listing.rs), so a test of the error's truthiness is the one rule. */
  error: string | null;
  closed: string | null;
  branch: string | null;
  worktree: string | null;
  pr: { url: string; state: string | null; error: string | null } | null;
  /** Whether the run succeeded without changing anything git tracks, and so opened no pull request. */
  nothing_to_publish: boolean;
  /** How far a run is that `resume --no-pr` has end with its branch pushed and no pull request: "asked" until publish
   * pushes the branch, and for good when nothing_to_publish, then "pushed"; null for every other run. */
  push_only: "asked" | "pushed" | null;
  /** Where the watch of a --watch-pr run last found its pull request on its way to merged and built: null outside the
   * watch, and before its first look; a failed watch keeps the stage it last saw. "fixing" while a fix round answers
   * a failing check, a conflict or review threads. */
  watch: "checks_pending" | "awaiting_merge" | "merge_building" | "fixing" | null;
  /** Where the watch of a running run is, as `show` prints it, a fix round with its cause and number ("fixing failing
   * check build (round 1 of 3)"); null where watch is, and for a run nothing drives now, as a failed, interrupted or
   * closed watch keeps its last stage in watch. */
  watch_words: string | null;
  turns: Turn[];
  resume_command: string | null;
  /** Whether a resume would take the run up and find something left to do: a stale run, one stopped as interrupted or
   * with a failure, or a done one whose orchestrator stopped before releasing it. An "acp" run is resumed with
   * Api.resumeRun. */
  resumable: boolean;
}

/** What one role's agent of a running "acp" run asks of the human (RunRecord.asks): each permission it asked for
 * that is unanswered, oldest first, with the title of the tool it asks to run (null when the agent gave none) and the
 * options to answer it with (Api.answerPermission); and why it waits on the human's message (a WAITING_FOR key of
 * Conversation.tsx, Api.messageAgent), null when it does not; with that wait, message, the text the agent last sent
 * before it, and message_cut, whether message is only the end of it (the engine's Asks::message says what it holds). */
export interface RoleAsks {
  role: string;
  permissions: { request: number; title: string | null; options: AcpPermissionOption[] }[];
  waiting: string | null;
  message: string | null;
  message_cut: boolean;
}

/** A file in a run directory; mtime is in seconds since the epoch, size in bytes. */
export interface RunFile {
  name: string;
  mtime: number;
  size: number;
}

/** An event of the server's /events stream, its SSE event name as kind. `listed` follows the events of the first
 * poll that read the project, which told of every run it lists; it comes once per stream. */
export type RunEvent =
  | { kind: "record"; run: string; record: RunRecord | null }
  | { kind: "files"; run: string; files: RunFile[] }
  | { kind: "problem"; error: string | null }
  | { kind: "listed" };

export const EVENT_KINDS = ["record", "files", "problem", "listed"] as const;

/** One thing a run needs, as `octoflow doctor` checks it: `required` for any run, `needed-for-pr` for a run
 * that opens a pull request, `optional` for some runs only. When not ok, detail says why and fix what to run or do;
 * fix is empty when ok. */
export interface SetupCheck {
  name: string;
  level: "required" | "needed-for-pr" | "optional";
  ok: boolean;
  detail: string;
  fix: string;
}

/** An ACP adapter installAdapter() installs: the agent it is for, as a harness name (claude, codex), whether it is
 * installed for the pins this octoflow carries, the disk an install takes, in megabytes, and how the latest install
 * the server started goes: whether it runs, the error it failed with, and why it could not remove the old installs
 * though it installed the adapter; error and warning are null when there is none, and while an install runs. */
export interface AdapterInstall {
  agent: string;
  installed: boolean;
  megabytes: number;
  installing: boolean;
  error: string | null;
  warning: string | null;
}

/** A project's setup checks, in the order the server made them; passed is true when every `required` one is ok.
 * adapters are the ACP adapters the app installs, one per harness that runs through one. */
export interface SetupReport {
  checks: SetupCheck[];
  passed: boolean;
  adapters: AdapterInstall[];
}

/** A file the quality gate's setup looked after: its path from the project's top level, and whether the setup wrote
 * it; false means something was there already, which the setup kept as it was. */
export interface GateFile {
  path: string;
  written: boolean;
}

/** What setting up the quality gate gave: the files it looked after, and notes, what the gate's init said besides for
 * the user to act on, such as what a file it kept must hold, a line each; empty when it said nothing. */
export interface GateSetupReport {
  files: GateFile[];
  notes: string[];
}

/** The workflow a run takes unless another is chosen, as `run` takes it without --workflow, and the one a new
 * workflow starts as a copy of. */
export const DEFAULT_WORKFLOW = "default";

/** A role of a workflow as /workflows offers it: the harness it runs in unless the run names another, and its
 * workflow's model for it, null for the harness's own. */
export interface OfferedRole {
  role: string;
  label: string;
  agent: string;
  model: string | null;
}

/** A workflow a run can be started with, by the name `run --workflow` takes; one whose file does not load has the
 * error `run --workflow` would give in place of its description and roles. description is empty when the workflow
 * has none. watch_pr: whether its runs watch their pull request unless the run says otherwise; answer_reviews: whether
 * those that watch also answer its review threads unless the run says otherwise. */
export type OfferedWorkflow =
  | { name: string; description: string; watch_pr: boolean; answer_reviews: boolean; roles: OfferedRole[] }
  | { name: string; error: string };

/** What a run can be started with: the workflows, in the order `octoflow workflows` lists them, the
 * harnesses an agent can run in, and the permission modes, by Claude Code's names, a run can give every role. */
export interface RunOptions {
  workflows: OfferedWorkflow[];
  agents: string[];
  permission_modes: string[];
}

/** The permission mode the run form picks until the user picks another: every harness asks before it runs a command. */
export const DEFAULT_PERMISSION_MODE = "default";

/** Where a run to start takes its task from: the task itself, or a GitHub issue of the project's repository, by its
 * number, from 1, which `run` reads the task from. */
export type TaskSource = { task: string; issue?: undefined } | { issue: number; task?: undefined };

/** A run to start, as POST /run takes it, each field the `run` flag or argument of its name. A field left out is
 * left to `run`, as a flag not given is: workflow `default`, and the workflow's agents and models. role_agents and
 * role_models map a role of the workflow, by its key, to what its --role-agent and --role-model give it. */
export type RunRequest = TaskSource & {
  workflow?: string;
  agent?: string;
  model?: string;
  role_agents?: Record<string, string>;
  role_models?: Record<string, string>;
  /** One of RunOptions.permission_modes; left out, each harness starts in its own default. */
  permission_mode?: string;
  no_pr: boolean;
  worktree: boolean;
  /** --quality-gate local for true. */
  quality_gate: boolean;
  /** --watch-pr for true, --no-watch-pr for false; null or left out, the workflow's watch_pr decides. Never true with
   * no_pr. */
  watch_pr?: boolean | null;
  /** --answer-reviews for true, --no-answer-reviews for false; null or left out, the workflow's answer_reviews
   * decides. Never true for a run that does not watch its pull request. */
  answer_reviews?: boolean | null;
};

/** One run a sweep of POST /close looked at, as `close --all` would: its outcome "closed" (for a dry run: would be
 * closed), "already closed" (closed before; it stays so), "skipped" (it must not be closed now, such as one still
 * running) or "failed". detail is what was or would be done, what was recorded when it was closed before, or why it
 * was skipped or failed. discarded is the uncommitted changes, one line of `git status --short` each, that went or
 * would go with a failed run's worktree, a run whose close failed after removing it too; empty for any other run. */
export interface ClosedRun {
  run: string;
  outcome: "closed" | "already closed" | "skipped" | "failed";
  detail: string;
  discarded: string[];
}

/** One run a sweep of POST /forget looked at, as `forget --all` would: its outcome "forgotten" (for a dry run: would
 * be; its directory deleted, its metrics kept), "not closed" (an open run; it stays), "waiting for prune" (closed, but
 * prune has yet to delete its branch, which needs the run's state), "skipped" (its state cannot be read, or a listed run
 * is gone) or "failed". detail says why for "waiting for prune", "skipped" and "failed"; empty for the others. */
export interface ForgottenRun {
  run: string;
  outcome: "forgotten" | "not closed" | "waiting for prune" | "skipped" | "failed";
  detail: string;
}

/** A role of a workflow definition, keyed by its role key in WorkflowDefinition.roles: the label its pane shows, and
 * the harness and model it runs in unless a run names others; agent and model absent for the run's, else the
 * built-in harness's and that harness's own model. */
export interface RoleDefinition {
  label: string;
  agent?: string;
  model?: string;
}

/** A step of a workflow definition, each field the engine's Step field of its name (engine/src/pipeline.rs says what
 * each holds). A field absent is its default: again and fresh_note not set, loop_to none (a step that gives no
 * verdict), each flag false. */
export interface StepDefinition {
  id: string;
  role: string;
  file: string;
  prompt: string;
  again?: string;
  fresh_note?: string;
  fresh_repeats_again?: boolean;
  human_paced?: boolean;
  edits?: boolean;
  loop_to?: string;
  quality_gated?: boolean;
  locks?: boolean;
}

/** The step flags, which a definition leaves out where false, in the order the editor shows them. Each has its
 * explanation in STEP_FLAG_HELP. */
export const STEP_FLAGS = ["fresh_repeats_again", "human_paced", "edits", "quality_gated", "locks"] as const;

/** What each step flag does, in one sentence for the editor's user: its checkbox's tooltip and accessible
 * description. Written from the engine's Step fields (engine/src/pipeline.rs) and kept in step with docs/usage.md's
 * table of step keys. */
export const STEP_FLAG_HELP: Record<(typeof STEP_FLAGS)[number], string> = {
  fresh_repeats_again: 'In a later round, a fresh session also gets the "again" prompt, not just the first one.',
  human_paced: "The step waits on you: no turn timeout or stall notice, and its pane gets focus when ready.",
  edits: "The step changes the code; the run's base and branch are fixed just before the first such step.",
  quality_gated:
    "With --quality-gate, the gate runs after each turn of this editing step and sends a failing result back to it; one step at most.",
  locks: "Files this step changes are locked, and another step's later changes to them undone; only the first editing step may lock.",
};

/** A workflow's definition as a workflow file holds it, in JSON: the keys the engine's WORKFLOW_KEYS
 * (engine/src/workflow_file.rs) lists. A key absent is its default: no description, the engine's diff budget, no
 * proof command. */
export interface WorkflowDefinition {
  description?: string;
  /** Whether its runs watch their pull request until merged and built unless a run says otherwise; absent for false. */
  watch_pr?: boolean;
  /** Whether its runs that watch also answer the pull request's review threads unless a run says otherwise; absent
   * for false. */
  answer_reviews?: boolean;
  /** The bot logins whose review threads those runs answer too unless a run names others; absent for none. */
  review_bots?: string[];
  max_files?: number;
  max_lines?: number;
  proof_command?: string;
  roles: Record<string, RoleDefinition>;
  steps: StepDefinition[];
}

/** A workflow file as GET /workflow read it: its path, its text, which a save or delete of it takes as its base, and
 * whether that text was written by hand rather than by a save, so that saving rewrites it without its comments and
 * with its `use` lines resolved. */
export interface WorkflowFile {
  path: string;
  text: string;
  handWritten: boolean;
}

/** A workflow as an editor opens it: its definition, canonical, each `use` resolved with the built-in prompts, and
 * its file, null for a built-in workflow; or, for a file that does not load, why, with its path and text (null when
 * the file cannot be read), the base a delete of it takes. */
export type EditableWorkflow =
  | { name: string; definition: WorkflowDefinition; file: WorkflowFile | null }
  | { name: string; error: string; path: string; text: string | null };

/** What the server finds in a definition under a name: the first problem a save would refuse, null for none, and the
 * placeholders its prompts may use, `task` and the like first, then each step's paths. */
export interface WorkflowCheck {
  problem: string | null;
  placeholders: string[];
}

/** A running "acp" run that Stop all or the run's own Stop stopped, or with a preview would stop: error null once it is stopped (and in a
 * preview), else why it could not be, as when it was still running a minute after it was told. */
export interface StoppedRun {
  run: string;
  error: string | null;
}

/** What the app does with the project's running "acp" runs when its window closes: ask each time, or, once the user
 * chose not to be asked again, keep them running or stop them. Kept by the server in its configuration directory. */
export type CloseChoice = "ask" | "keep" | "stop";

/** One file a run's change touches, as GET /changes lists it: path where it is in the change (where it was, for a
 * deleted one), old_path where a renamed one was. added and removed are its lines; absent for a binary file, whose
 * lines git does not count. */
export interface ChangedFile {
  path: string;
  old_path?: string;
  status: "added" | "modified" | "deleted" | "renamed";
  added?: number;
  removed?: number;
  binary: boolean;
}

/** Which of a run's changes GET /changes is asked for: the whole run's, or round k's own, from round k−1's snapshot
 * (or the run's base) to round k's. */
export type ChangeSource = "run" | `round:${number}`;

/** What a run changed, as GET /changes gives it. Of the whole run: read from its work dir ("worktree"), or once that
 * is gone from its branch since its base ("branch"); gone once neither is on this computer; "none", with no files,
 * for a run with no base, in a project that is not a git repository. Of a round: "round". rounds, in every answer, are
 * the numbers of the rounds whose snapshot is saved, ascending, each one a source "round:<k>" can ask for. */
export type RunChanges = (
  | { source: "worktree" | "branch" | "round" | "none"; files: ChangedFile[] }
  | { gone: true }
) & { rounds: number[] };

/** One file's unified diff, as GET /changes/file gives it; cut when text is only its first lines (the engine's
 * DIFF_MAX_BYTES). */
export interface FileDiff {
  text: string;
  cut: boolean;
}

/** A run's pull request as the server's GET /pr-states looked it up with gh: its state, whether it is a draft, and when
 * gh answered, as RFC 3339 text; or, for a lookup that failed (gh missing or logged out among the causes), why. The
 * server gives an answer again for up to 5 minutes, check time and all (PR_STATE_KEPT, engine/src/serve/pr_states.rs).
 * Not RunRecord's pr.state, which /runs never fills. */
export type PrState = { state: "OPEN" | "CLOSED" | "MERGED"; draft: boolean; checked_at: string } | { error: string };

/** A request the server did not answer as asked, with the HTTP status it answered and its error message. */
export class HttpError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
    this.name = "HttpError";
  }
}

/** How long, in milliseconds, a request to the server may go unanswered before it fails, so that a dialog waiting on a
 * server that hangs offers Close again. Past what serve's own bounds let a request take: its setup checks (GET /setup)
 * up to about 8 minutes on a stalled network (`gh auth status`'s 300 s, then five agent probes of 30 s), a stop 60 s
 * with its runs' waits overlapping, a start or resume 30 s. A clean-up sweep is the exception: it stops each running
 * run in turn, up to 60 s each, so a sweep of more than about 14 runs slow to stop can outlast it, while the server
 * goes on. */
export const REQUEST_DEADLINE_MS = 15 * 60 * 1000;

/** promise's value, or a rejection with an Error saying message (by default that no answer came within ms) once ms
 * milliseconds pass before it settles. promise itself is not cancelled. */
export function withDeadline<T>(promise: Promise<T>, ms: number, message = `no answer within ${ms} ms`): Promise<T> {
  let timer: ReturnType<typeof setTimeout> | undefined;
  const late = new Promise<never>((_, reject) => {
    timer = setTimeout(() => reject(new Error(message)), ms);
  });
  return Promise.race([promise, late]).finally(() => clearTimeout(timer));
}

/** The server's endpoints for one connection. Their requests reject with an HttpError for an answer they cannot use,
 * and with an Error when no answer comes, as when none has within REQUEST_DEADLINE_MS. */
export class Api {
  constructor(private readonly connection: Connection) {}

  /** The URL of the project's event stream, the token in it, since an EventSource cannot set a header. */
  eventsUrl(project: Project): string {
    return this.url("/events", project, { token: this.connection.token });
  }

  /** Why the server cannot read the project's runs, as it answers a request for them; null when it can. Rejects only
   * when no answer comes. */
  async runsProblem(project: Project): Promise<string | null> {
    const { status, body } = await this.request(this.url("/runs", project, {}));
    if (status >= 200 && status <= 299) {
      return null;
    }
    return (body as { error?: string } | undefined)?.error ?? `HTTP ${status}`;
  }

  /** By run id, the state of the pull request of each of the project's runs that has one (PrState); rejects with the
   * server's error message, as when it cannot read the runs. */
  async prStates(project: Project): Promise<Record<string, PrState>> {
    const body = await this.json(this.url("/pr-states", project, {}));
    if (typeof body !== "object" || body === null || Array.isArray(body)) {
      throw new HttpError(200, "the answer is not an object");
    }
    return body as Record<string, PrState>;
  }

  /** The text of a run's file: all of it, or with lines (serve's `/file` doc gives its bounds) only its last lines lines; rejects with the server's
   * error message for a missing file or a failed read. */
  async fileText(project: Project, run: string, name: string, lines?: number): Promise<string> {
    const query: Record<string, string> = lines === undefined ? { run, name } : { run, name, lines: String(lines) };
    return this.text(this.url("/file", project, query));
  }

  /** What the run changed, the change source names (serve's /changes); rejects with the server's error message, with
   * status 404 for a round with no snapshot saved. */
  async runChanges(project: Project, run: string, source: ChangeSource): Promise<RunChanges> {
    return (await this.json(this.url("/changes", project, { run, source }))) as RunChanges;
  }

  /** The unified diff of path, a file runChanges last listed for the run and source; rejects with the server's error
   * message, with status 403 for a path that change does not list. */
  async fileDiff(project: Project, run: string, path: string, source: ChangeSource): Promise<FileDiff> {
    const url = this.url("/changes/file", project, { run, source, path });
    const body = (await this.json(url)) as Partial<FileDiff>;
    if (typeof body.text !== "string") {
      throw new HttpError(200, "the answer has no text");
    }
    return { text: body.text, cut: body.cut === true };
  }

  /** The last lines of what the run's agent of role shows; rejects with the server's error message, with status 404
   * for no such run or agent or one that has exited, which reading again will not change. */
  async agentText(project: Project, run: string, role: string, lines: number): Promise<string> {
    return this.text(this.url("/agent", project, { run, role, lines: String(lines) }));
  }

  /** Type input into the run's agent of role, without waiting for the agent to take it; rejects with the server's
   * error message. */
  async typeInto(project: Project, run: string, role: string, input: AgentInput): Promise<void> {
    await this.json(this.url("/agent/input", project, { run, role }), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    });
  }

  /** The current session of the run's ACP agent of role, its events after the seq after; rejects with the server's
   * error message, with status 404 for a run or role without a journal and 409 for a run of another version. */
  async agentEvents(project: Project, run: string, role: string, after: number): Promise<Conversation> {
    const body = (await this.json(this.url("/agent/events", project, { run, role, after: String(after) }))) as Partial<
      Conversation
    >;
    if (!Array.isArray(body.events)) {
      throw new HttpError(200, "the answer has no events");
    }
    return { session_start: body.session_start ?? null, events: body.events, answerable: body.answerable === true };
  }

  /** Answer the permission request numbered request of the run's ACP agent of role with the option of optionId;
   * rejects with the server's error message, status 409 when another answer came first or the run is not running. */
  async answerPermission(project: Project, run: string, role: string, request: number, option: string): Promise<void> {
    await this.json(this.url("/agent/answer", project, { run, role }), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ request, option }),
    });
  }

  /** Send the run's ACP agent of role text, the human's message, as its next prompt, with the files at attachments,
   * paths attach resolved to, listed after it; text may be blank only with attachments. Rejects with the server's
   * error message, status 409 when the agent is not waiting for one or the run is not running, 403 for a path that is
   * not one of the run's attachments and 413 for attachments over MAX_MESSAGE_BYTES together (attachments.ts). */
  async messageAgent(project: Project, run: string, role: string, text: string, attachments: string[] = []): Promise<void> {
    await this.json(this.url("/agent/message", project, { run, role }), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(attachments.length > 0 ? { text, attachments } : { text }),
    });
  }

  /** Save file in the run's directory as an attachment for a message to its ACP agent of role (messageAgent), and
   * resolve to the absolute path the agent will read it at. Rejects with the server's error message, status 413 for
   * a file over MAX_FILE_BYTES (attachments.ts), 400 for an empty one, 404 for no such agent and 409 for a run that
   * is not running. */
  async attach(project: Project, run: string, role: string, file: File): Promise<string> {
    const body = (await this.json(this.url("/agent/attachment", project, { run, role, name: file.name }), {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream" },
      body: file,
    })) as { path?: unknown };
    if (typeof body.path !== "string") {
      throw new HttpError(200, "the answer has no path");
    }
    return body.path;
  }

  /** What the project needs for a run. The checks take a few seconds, up to about 8 minutes on a stalled network
   * (REQUEST_DEADLINE_MS says why); a check that fails is part of the report, not a rejection. */
  async setupChecks(project: Project): Promise<SetupReport> {
    return this.json(this.url("/setup", project, {})) as Promise<SetupReport>;
  }

  /** Whether the setup dialog need not open by itself, on this computer, for any project: it has been closed with
   * every required check passed and, for app runs over ACP, claude's ACP adapter is installed for the pins this
   * octoflow carries (serve's Setup::checked); rejects when the server cannot tell. */
  async setupChecked(): Promise<boolean> {
    const body = (await this.json(`${this.connection.url}/setup/checked`)) as { checked: boolean };
    return body.checked;
  }

  /** Record that the setup dialog has been closed with every required check passed, which setupChecked() then counts
   * as its comment says; rejects with why it could not be recorded. */
  async markSetupChecked(): Promise<void> {
    await this.json(`${this.connection.url}/setup/checked`, { method: "POST" });
  }

  /** Write, at the top level of the project's checkout where its agents run, what `--quality-gate local` reads,
   * where it is missing: a starter gate.toml, which `gate init` of the gate release that judges the project writes,
   * guessing its test commands from the project's kind, and no ci/gate.pin, so the project follows the gate release built into octoflow. Nothing is committed, and a run's gate
   * reads it from its base commit, which for a run that is to push is one origin's base branch holds. Rejects with
   * the server's error message, status 502 for a project it cannot reach or a setup that fails, as for a directory in
   * no git checkout. */
  async setUpGate(project: Project): Promise<GateSetupReport> {
    const body = (await this.json(this.url("/setup/gate", project, {}), { method: "POST" })) as Partial<GateSetupReport>;
    if (!Array.isArray(body.files)) {
      throw new HttpError(200, "the answer has no files");
    }
    if (!Array.isArray(body.notes)) {
      throw new HttpError(200, "the answer has no notes");
    }
    return { files: body.files, notes: body.notes };
  }

  /** Why the machine the project is on cannot run the local quality gate, in the words a run with quality_gate fails
   * with there; null when it can. Rejects when that cannot be found out, as for a project the server cannot reach. */
  async gateProblem(project: Project): Promise<string | null> {
    const { problem } = (await this.json(this.url("/gate", project, {}))) as { problem?: unknown };
    if (typeof problem !== "string" && problem !== null) {
      throw new HttpError(200, "the answer does not say whether the gate can run");
    }
    return problem;
  }

  /** Start installing, on this computer, the Node and the ACP adapter that agent's runs over ACP start, agent being
   * an AdapterInstall's, at the versions this octoflow pins, unless they are installed or an install of them runs.
   * It resolves once the install has started; it downloads them, so it takes minutes, which setupAdapters() follows.
   * Rejects with the server's error message: status 400 for an agent without an adapter, 500 for an install that
   * cannot start. */
  async installAdapter(agent: string): Promise<void> {
    const query = new URLSearchParams({ agent });
    await this.json(`${this.connection.url}/setup/adapter?${query}`, { method: "POST" });
  }

  /** The ACP adapters as setupChecks() gives them, at once, with no check run: what follows an install. Rejects as
   * json does. */
  async setupAdapters(): Promise<AdapterInstall[]> {
    const body = (await this.json(`${this.connection.url}/setup/adapters`)) as { adapters?: unknown };
    if (!Array.isArray(body.adapters)) {
      throw new HttpError(200, "the answer has no adapters");
    }
    return body.adapters as AdapterInstall[];
  }

  /** What a run can be started with, from the configuration of this computer, where the server starts its runs, so
   * the same for every project; rejects with the server's error when its workflows cannot be listed. */
  async workflows(): Promise<RunOptions> {
    return this.json(`${this.connection.url}/workflows`) as Promise<RunOptions>;
  }

  /** The workflow of that name, to edit, from this computer's configuration as workflows() lists it. Rejects with the
   * server's error message, status 404 for no such workflow and 500 for a workflows directory that cannot be
   * listed. */
  async workflow(name: string): Promise<EditableWorkflow> {
    const url = `${this.connection.url}/workflow?${new URLSearchParams({ name })}`;
    const { status, body } = await this.request(url);
    // An answer that is not JSON reads as one with no keys.
    const answer = (body ?? {}) as {
      definition?: WorkflowDefinition;
      path?: string | null;
      text?: string | null;
      hand_written?: boolean;
      error?: string;
    };
    if (status === 422 && typeof answer.error === "string" && typeof answer.path === "string") {
      return { name, error: answer.error, path: answer.path, text: answer.text ?? null };
    }
    if (status < 200 || status > 299) {
      throw new HttpError(status, answer.error ?? `HTTP ${status}`);
    }
    if (typeof answer.definition !== "object" || answer.definition === null) {
      throw new HttpError(status, "the answer has no definition");
    }
    const file =
      typeof answer.path === "string" && typeof answer.text === "string"
        ? { path: answer.path, text: answer.text, handWritten: answer.hand_written === true }
        : null;
    return { name, definition: answer.definition, file };
  }

  /** What saving definition as workflow name would refuse, and the placeholders its prompts may use, as `run` would
   * read the file; nothing is written. Rejects with the server's error message. */
  async checkWorkflow(name: string, definition: WorkflowDefinition): Promise<WorkflowCheck> {
    return this.post("/workflow/check", { name, definition }) as Promise<WorkflowCheck>;
  }

  /** Write definition as workflow name's file, in the canonical form a save writes, and resolve to its path. base is
   * the file's text the editor opened (WorkflowFile.text), null for a workflow that has no file yet. Rejects with the
   * server's error message, nothing written: status 409 when the file is not base (one exists under a new name, or it
   * changed since it was opened), 410 when base's file was removed since, 422 for a problem checkWorkflow would name,
   * 500 for a failed write. */
  async saveWorkflow(name: string, definition: WorkflowDefinition, base: string | null): Promise<string> {
    return this.path(await this.post("/workflow/save", { name, definition, base }));
  }

  /** Remove workflow name's file, base being its text as it was read (WorkflowFile.text, or that of a file that does
   * not load), and resolve to its path. Runs already started with it keep their own copy. Rejects with the server's
   * error message, nothing removed: status 400 for a built-in workflow, 404 for none of that name, 409 when the file
   * is no longer base, 410 when it was removed after the server found it. */
  async deleteWorkflow(name: string, base: string): Promise<string> {
    return this.path(await this.post("/workflow/delete", { name, base }));
  }

  /** Start the run request asks for in project, its agents over ACP, and resolve to the id of the run started once it
   * has saved its state or the server's 30 seconds of waiting for that have passed, whichever is first: the run may
   * not be in the event stream yet, and one that exits after the wait never will be. Rejects with the server's error
   * message: status 400 for a request it refuses, 413 for one too long, 422 for a run that exited before saving its
   * state, the message ending with the last lines of its log, 500 when the server cannot tell its own program or make
   * a run id, and 502 for a project it cannot reach or a run it cannot start. */
  async startRun(project: Project, request: RunRequest): Promise<string> {
    const body = (await this.json(this.url("/run", project, {}), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(request),
    })) as { run?: unknown };
    if (typeof body.run !== "string") {
      throw new HttpError(200, "the answer has no run");
    }
    return body.run;
  }

  /** Resume run, a resumable "acp" run of project (RunRecord.resumable): its leftover agents are ended, and its
   * resume started detached, each agent continuing its saved session. Resolves to true once the resume has taken the
   * run up, false when the server's 30 seconds of waiting for that passed first: the run's record may not show it
   * resumed yet, and a resume that exits after the wait never will. Rejects with the server's error message: status 404
   * for no such run, 409 for a run that is not the app's, not resumable, or still being resumed by a resume this
   * resolved false for, 422 for a resume that exited before taking the run up, the message ending with its log's last
   * lines, and 502 for a project it cannot reach or a resume that cannot be started. */
  async resumeRun(project: Project, run: string): Promise<boolean> {
    const body = (await this.json(this.url("/resume", project, { run }), { method: "POST" })) as { listed?: unknown };
    return body.listed !== false;
  }

  /** What closing each run of the project that `close --all` closes would do, as its dry run says, changing
   * nothing. Resolves to each run, in run id order. Rejects with the server's error message, status 502 for a project
   * it cannot reach or whose runs cannot be read. */
  previewClose(project: Project): Promise<ClosedRun[]> {
    return this.sweep("/close", project, { dry_run: true });
  }

  /** Close the runs of preview, a previewClose of the project, whose outcome is "closed", as `close` does: each one's
   * workspace and refs, and a failed run's worktree with its branch when that has no commit of its own. A run is
   * closed only while closing it would still do what preview says, discarding the same changes; one that changed
   * since is skipped (close_all in engine/src/cli/close.rs says how closely it is compared). No other run is
   * touched.
   * Resolves to each of those runs, in preview's order; a run that fails does not stop the others. Rejects as
   * previewClose does. */
  closeRuns(project: Project, preview: ClosedRun[]): Promise<ClosedRun[]> {
    const close = preview.filter((r) => r.outcome === "closed").map(({ run, detail, discarded }) => ({ run, detail, discarded }));
    return this.sweep("/close", project, { close });
  }

  /** What forgetting each run of the project would do, as `forget --all --dry-run` says, changing nothing. Resolves to
   * each run, in run id order. Rejects with the server's error message, status 502 for a project it cannot reach or
   * whose runs cannot be read. */
  previewForget(project: Project): Promise<ForgottenRun[]> {
    return this.sweep("/forget", project, { dry_run: true });
  }

  /** Forget the runs of preview, a previewForget of the project, whose outcome is "forgotten": delete each one's
   * directory, keeping its metrics, as `forget` does. A run is forgotten only while it is still one forget may delete;
   * no other run is touched. Resolves to each of those runs, in preview's order; a run that fails does not stop the
   * others. Rejects as previewForget does. */
  forgetRuns(project: Project, preview: ForgottenRun[]): Promise<ForgottenRun[]> {
    const forget = preview.filter((r) => r.outcome === "forgotten").map((r) => r.run);
    return this.sweep("/forget", project, { forget });
  }

  /** The project's "acp" runs that are running, which stopRuns would stop, changing nothing; runs in herdr are never
   * among them. Resolves to each, in run id order. Rejects with the server's error message, status 502 for a project
   * it cannot reach or whose runs cannot be read. */
  previewStop(project: Project): Promise<StoppedRun[]> {
    return this.sweep("/stop", project, { dry_run: true });
  }

  /** Stop each of the project's running "acp" runs as Ctrl-C stops a CLI run, through its socket: each agent's pending
   * permission is answered cancelled and its prompt cancelled, and the run is released as interrupted, which Resume
   * continues. Resolves, once each is released or has failed, to each run, in run id order, a run that fails not
   * stopping the others. Rejects as previewStop does. */
  stopRuns(project: Project): Promise<StoppedRun[]> {
    return this.sweep("/stop", project, { dry_run: false });
  }

  /** Stop run, a running "acp" run of project, as stopRuns stops each run, and no other. Resolves, once it is released
   * or has failed, to the run with its error, or to null when it was no longer running, having ended before it was
   * told. Rejects with the server's error message: status 403 for a run id that is not a plain name, 404 for no such
   * run, 409 for a run in herdr, which is stopped in its pane, or one whose state cannot be read, and 502 for a
   * project it cannot reach or whose runs cannot be read. */
  async stopRun(project: Project, run: string): Promise<StoppedRun | null> {
    const stopped = await this.sweep<StoppedRun>("/stop", project, { dry_run: false }, { run });
    return stopped.find((stoppedRun) => stoppedRun.run === run) ?? null;
  }

  /** The choice saved for closing the window with runs running. Rejects with the server's error when it cannot be
   * read. */
  async closeChoice(): Promise<CloseChoice> {
    const body = (await this.json(`${this.connection.url}/close-choice`)) as { choice?: unknown };
    if (body.choice !== "ask" && body.choice !== "keep" && body.choice !== "stop") {
      throw new HttpError(200, "the answer has no choice");
    }
    return body.choice;
  }

  /** Save choice for closing the window with runs running; rejects with the server's error when it cannot be
   * saved. */
  async saveCloseChoice(choice: CloseChoice): Promise<void> {
    await this.post("/close-choice", { choice });
  }

  /** The runs of a POST of body to path, /close, /forget or /stop, for the project, with the query's params beside
   * cwd, as the methods that sweep through it resolve to them. */
  private async sweep<Run>(
    path: "/close" | "/forget" | "/stop",
    project: Project,
    body: unknown,
    params: Record<string, string> = {},
  ): Promise<Run[]> {
    const answer = (await this.json(this.url(path, project, params), {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    })) as { runs?: unknown };
    if (!Array.isArray(answer.runs)) {
      throw new HttpError(200, "the answer has no runs");
    }
    return answer.runs as Run[];
  }

  /** The text field of a GET of url's JSON; rejects with the server's error message, or the status. */
  private async text(url: string): Promise<string> {
    const body = (await this.json(url)) as { text?: string };
    if (body.text === undefined) {
      throw new HttpError(200, "the answer has no text");
    }
    return body.text;
  }

  /** The JSON answer to a POST of body, as JSON, to the server's path, which names no project; rejects as json does. */
  private async post(path: string, body: unknown): Promise<unknown> {
    return this.json(`${this.connection.url}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    });
  }

  /** The path field of a workflow file's save or delete answer. */
  private path(answer: unknown): string {
    const { path } = answer as { path?: unknown };
    if (typeof path !== "string") {
      throw new HttpError(200, "the answer has no path");
    }
    return path;
  }

  /** The JSON body of a request of url, with the token and init; rejects with an HttpError carrying the server's
   * error message, or the status, for any answer but a 2xx, and for a 2xx whose body is not JSON. */
  private async json(url: string, init: RequestInit = {}): Promise<unknown> {
    const { status, body } = await this.request(url, init);
    const answer = body as { error?: string } | undefined;
    if (status < 200 || status > 299) {
      throw new HttpError(status, answer?.error ?? `HTTP ${status}`);
    }
    if (body === undefined) {
      throw new HttpError(status, "the answer is not JSON");
    }
    return body;
  }

  /** The status and JSON body of a request of url, with the token and init, whatever the status; body undefined when
   * it is not JSON, which an error answer may be. Rejects only when no answer comes, as when it has not, body
   * included, within REQUEST_DEADLINE_MS: the request is then aborted. A signal in init is replaced by request's own,
   * not honoured. */
  private async request(url: string, init: RequestInit = {}): Promise<{ status: number; body: unknown }> {
    const headers = { ...init.headers, Authorization: `Bearer ${this.connection.token}` };
    const abort = new AbortController();
    const answered = async () => {
      const response = await fetch(url, { ...init, headers, signal: abort.signal });
      return { status: response.status, body: await response.json().catch(() => undefined) };
    };
    // A request that changes something may still be carried out after the deadline; a read has nothing to finish.
    const unanswered = `The server did not answer within ${REQUEST_DEADLINE_MS / 60_000} minutes${init.method === "POST" ? "; it may still finish what was asked" : ""}.`;
    try {
      return await withDeadline(answered(), REQUEST_DEADLINE_MS, unanswered);
    } finally {
      // Frees the connection of a request past the deadline; does nothing to one already answered and read.
      abort.abort();
    }
  }

  private url(path: string, project: Project, params: Record<string, string>): string {
    const query = new URLSearchParams({ cwd: project.cwd, ...params });
    return `${this.connection.url}${path}?${query}`;
  }
}
