import {
  type AcpPermissionOption,
  type AgentRef,
  HttpError,
  type Project,
  type RunCondition,
  type RunEvent,
  type RunFile,
  type RunRecord,
  type Turn,
} from "./api";

/** A run as the app last heard of it. */
export interface RunEntry {
  record: RunRecord;
  /** When the record arrived, in milliseconds since the epoch: its heartbeat_age was the age then. */
  receivedAt: number;
  /** null until the run's first files event. */
  files: RunFile[] | null;
}

/** What a project's event streams have told the app. */
export interface RunsState {
  runs: Record<string, RunEntry>;
  /** Why the runs shown may not be the project's now: the server's reason it could not read the project, as its last
   * problem event said, or the connection to the server lost (connectionLost); null once the server can read it, and
   * from the start of each stream until it says otherwise. */
  problem: string | null;
  /** The runs the stream now started or open has sent a record of, until it has told of all it will for now: its
   * listed event, or the server's problem event; null once one of those came, or before a stream started. The runs
   * from an earlier stream stay shown meanwhile, and those this one did not tell of go at that event. A lost connection
   * (connectionLost) is no such event: the stream that reopens relists from its start. */
  relisted: ReadonlySet<string> | null;
}

export const NO_RUNS: RunsState = { runs: {}, problem: null, relisted: null };

/** The state once a stream starts or (re)opens, which tells of every run again: the runs stay until it has told of them
 * all (see RunsState.relisted), and the problem of the stream before it is cleared. */
export function relisting(state: RunsState): RunsState {
  return { ...state, problem: null, relisted: new Set() };
}

/** The state once the connection to the server is lost, problem saying so: every run stays shown as last heard of,
 * those a relisting stream has not told of yet too, as the server has said nothing of them. Runs go only at a
 * stream's listed event or the server's problem (RunsState.relisted). */
export function connectionLost(state: RunsState, problem: string): RunsState {
  return { ...state, problem };
}

/** state with only the runs the stream being relisted (RunsState.relisted) told of, once it has told of all it will for
 * now: at its listed event, or at the server's problem, after which it tells of none until the project can be read
 * again. state itself while no stream is being relisted. */
function relisted(state: RunsState): RunsState {
  const told = state.relisted;
  if (told === null) {
    return state;
  }
  const runs = Object.fromEntries(Object.entries(state.runs).filter(([run]) => told.has(run)));
  return { ...state, runs, relisted: null };
}

/** The state after an event that arrived at the time `at`, in milliseconds since the epoch. */
export function applyEvent(state: RunsState, event: RunEvent, at: number): RunsState {
  switch (event.kind) {
    case "problem": {
      const shown = event.error === null ? state : relisted(state);
      return { ...shown, problem: event.error };
    }
    case "listed":
      return relisted(state);
    case "record": {
      const { [event.run]: old, ...others } = state.runs;
      const relisted = state.relisted && new Set(state.relisted).add(event.run);
      if (event.record === null) {
        return { ...state, runs: others, relisted };
      }
      const entry = { record: event.record, receivedAt: at, files: old?.files ?? null };
      return { ...state, runs: { ...others, [event.run]: entry }, relisted };
    }
    case "files": {
      const old = state.runs[event.run];
      // The server sends a run's record before its files, so a run unknown here has gone since.
      return old ? { ...state, runs: { ...state.runs, [event.run]: { ...old, files: event.files } } } : state;
    }
  }
}

/** Whether the run file of this name is one the orchestrator keeps for itself, rather than one written for the human
 * to read: a handoff file of any name a workflow gives it (spec.md, build-1.md, summary.md, …), a role's report of
 * what it waits on (`<role>.waiting`), the changes a lock restored (`locked-<file>.diff`). Its own are state.json,
 * run.log (START_LOG, engine/src/cli/start.rs), metrics.json (METRICS_FILE, engine/src/constants.rs), a secret scan's
 * report (`leaks-<scan>.json`, leaks_path in engine/src/state.rs), and an ACP run's journals, agent logs and process groups, usage and
 * socket record (the module doc of engine/src/acp.rs); a file the engine adds to them shows as the human's until it
 * is named here. */
export function isOrchestratorFile(name: string): boolean {
  return ORCHESTRATOR_NAMES.has(name) || ORCHESTRATOR_PATTERNS.some((pattern) => pattern.test(name));
}

const ORCHESTRATOR_NAMES = new Set(["state.json", "run.log", "metrics.json", "acp-usage.jsonl", "socket"]);
const ORCHESTRATOR_PATTERNS = [/^leaks-[\w-]+\.json$/, /\.events\.jsonl$/, /\.acp\.log$/, /\.acp\.group$/];

/** The runs, newest first: run ids start with their start time. */
export function runsNewestFirst(state: RunsState): RunEntry[] {
  return Object.values(state.runs).sort((a, b) => b.record.id.localeCompare(a.record.id));
}

/** A heading of the runs list, which groups runs by what they need of the user (runGroups). */
export type RunGroupName = "Needs you" | "Running" | "Finished" | "Closed";

/** The runs listed under one heading. */
export interface RunGroup {
  name: RunGroupName;
  /** Never empty. */
  runs: RunEntry[];
}

/** A run's dot in the overview: failed; waiting, on the user or gone stale; running; or finished, as a closed run's
 * dot always is. */
export type RunDot = "failed" | "waiting" | "running" | "finished";

/** How the overview shows a run (runLook): the heading it lists it under, and its dot. */
export interface RunLook {
  group: RunGroupName;
  dot: RunDot;
}

/** The look of a run of each condition, but a running one that waits on the user (runLook). */
const CONDITION_LOOKS: Record<RunCondition, RunLook> = {
  unreadable: { group: "Needs you", dot: "failed" },
  failed: { group: "Needs you", dot: "failed" },
  stale: { group: "Needs you", dot: "waiting" },
  running: { group: "Running", dot: "running" },
  finished: { group: "Finished", dot: "finished" },
  closed: { group: "Closed", dot: "finished" },
};

/** How the overview shows record's run, by its condition (CONDITION_LOOKS); a running run that waits on the user,
 * blocked or in an interview, or whose agents ask something of them (RunRecord.asks), is listed under Needs you with
 * a waiting dot. A run whose record has closed set looks closed whatever its condition, since the overview's Open /
 * Closed toggle lists it among the closed: so does an unreadable state.json that still reads as closed. */
export function runLook(record: RunRecord): RunLook {
  if (record.closed) {
    return CONDITION_LOOKS.closed;
  }
  const waits = record.waiting?.reason === "blocked" || record.waiting?.reason === "interview";
  if (record.condition === "running" && (waits || record.asks.length > 0)) {
    return { group: "Needs you", dot: "waiting" };
  }
  return CONDITION_LOOKS[record.condition];
}

/** One thing an open run asks of the user, for the needs-you dialog (runAsks). role is the agent's that asks; null
 * only for a run that waits without naming its current role. */
export type Ask = { record: RunRecord; role: string | null; id: string } & (
  /** An ACP agent's permission request, answered with one of options' optionId (Api.answerPermission). */
  | { kind: "permission"; request: number; title: string | null; options: AcpPermissionOption[] }
  /** An ACP agent's wait for the user's message (Api.messageAgent), why a key of the conversation's WAITING_FOR;
   * said, the text the agent last sent before it (RoleAsks.message), null when it sent none, and saidCut, whether
   * said is only the end of it. */
  | { kind: "message"; why: string; said: string | null; saidCut: boolean }
  /** A wait the app cannot answer in place, of a herdr run: a blocked run's question or an interview's role, detail
   * as RunRecord.waiting has it. */
  | { kind: "waiting"; reason: "blocked" | "interview"; detail: string | null }
);

/** An ask (runAsks) of a run in an open project's tab. */
export interface PlacedAsk {
  ask: Ask;
  project: Project;
  /** The key of the project's tab (tabKey). */
  tab: string;
  /** Whether the user is looking at the conversation that answers it: its run's detail, in the active tab, with its
   * agent's tab chosen. Such an ask counts as seen: it opens the needs-you dialog no more. */
  inView: boolean;
}

/** placed's id across the open projects: its tab's and its ask's (Ask.id). */
export function placedId(placed: PlacedAsk): string {
  return `${placed.tab}\n${placed.ask.id}`;
}

/** ask in one line, for a notification: the agent and what it asks. */
export function askLine(ask: Ask): string {
  const agent = ask.role ? `The ${ask.role} agent` : "The agent";
  switch (ask.kind) {
    case "permission":
      return `${agent} asks to run ${ask.title ?? "a tool"}.`;
    case "message":
      return `${agent} waits for your message.`;
    case "waiting":
      if (ask.reason === "interview") {
        return `${agent} is interviewing you and waits for your answer.`;
      }
      return ask.detail ? `${agent} is blocked and asks: ${ask.detail}` : `${agent} is blocked and waits for your answer.`;
  }
}

/** What the open runs among runs ask of the user now, oldest run first, each run's asks in the order its record gives
 * its roles, a role's permission requests oldest first and then its wait for a message. An "acp" run asks what its
 * record's asks (RunRecord.asks) say, and nothing while they are empty, as while its blocked agent has not yet gone
 * idle to take the answer; a herdr run that waits blocked or in an interview asks that, once. Each ask's id is the
 * run's, the role's and the request's or the wait's (with its question or role, detail), so it stays the same from one
 * record of the run to the next while the ask stands, and is unique within a project. */
export function runAsks(runs: RunEntry[]): Ask[] {
  const out: Ask[] = [];
  const oldestFirst = [...runs].sort((a, b) => a.record.id.localeCompare(b.record.id));
  for (const { record } of oldestFirst) {
    if (record.closed) {
      continue;
    }
    const at = (role: string | null, what: string) => `${record.id}/${role ?? ""}/${what}`;
    if (record.backend === "acp") {
      for (const { role, permissions, waiting, message, message_cut } of record.asks) {
        for (const p of permissions) {
          out.push({ record, role, id: at(role, `permission ${p.request}`), kind: "permission", ...p });
        }
        if (waiting) {
          out.push({ record, role, id: at(role, `message ${waiting}`), kind: "message", why: waiting, said: message, saidCut: message_cut });
        }
      }
      continue;
    }
    const reason = record.waiting?.reason;
    if (reason === "blocked" || reason === "interview") {
      const { role } = record;
      const detail = record.waiting?.detail ?? null;
      out.push({ record, role, id: at(role, `${reason} ${detail ?? ""}`), kind: "waiting", reason, detail });
    }
  }
  return out;
}

/** The agent of record's run whose tab its Agents tab shows, given chosen, the role chosen there (null for none): that
 * role's agent, else the current role's, else the first started; undefined while it has started none. */
export function shownAgent(record: RunRecord, chosen: string | null): AgentRef | undefined {
  const { agents } = record;
  return agents.find((a) => a.role === chosen) ?? agents.find((a) => a.role === record.role) ?? agents[0];
}

/** runs grouped as the overview lists them, under the headings runLook gives them, each group keeping runs' order,
 * and only the groups that hold a run: the open runs (closed false) under Needs you, Running and Finished, or the
 * closed ones (closed true) under Closed. */
export function runGroups(runs: RunEntry[], closed: boolean): RunGroup[] {
  const order: RunGroupName[] = closed ? ["Closed"] : ["Needs you", "Running", "Finished"];
  return order
    .map((name) => ({ name, runs: runs.filter((entry) => runLook(entry.record).group === name) }))
    .filter((group) => group.runs.length > 0);
}

/** Whether the run of record is one the overview's filter, as typed, lets through: filter, blanks around it dropped, is
 * empty, or it is found, case ignored, in the run's task, key or branch, or in its pull request as the overview labels
 * it (prLabel), so that `12` and `#12` both find pull request 12. */
export function runMatches(record: RunRecord, filter: string): boolean {
  const wanted = filter.trim().toLowerCase();
  const fields = [record.task, record.key, record.branch, record.pr && prLabel(record.pr.url)];
  return fields.some((field) => field?.toLowerCase().includes(wanted));
}

/** The seconds since the run's state.json was written, at the time now in milliseconds since the epoch. */
export function heartbeatAge(entry: RunEntry, now: number): number {
  return entry.record.heartbeat_age + Math.max(0, Math.floor((now - entry.receivedAt) / 1000));
}

/** seconds as `list` words an age (format_age in engine/src/summary.rs): 42s, 5m, 2h3m. */
export function formatAge(seconds: number): string {
  if (seconds < 60) {
    return `${seconds}s`;
  }
  if (seconds < 3600) {
    return `${Math.floor(seconds / 60)}m`;
  }
  return `${Math.floor(seconds / 3600)}h${Math.floor((seconds % 3600) / 60)}m`;
}

/** A pull request's URL as the overview shows it: #N for a GitHub pull request, else the whole URL. */
export function prLabel(url: string): string {
  const number = url.match(/\/pull\/(\d+)$/)?.[1];
  return number ? `#${number}` : url;
}

/** The round as `list` words it (run_round): "round 2", with " q1" in a quality round; "" at round 0, before the
 * workflow's first editing step, which `list` words "round 0". */
export function formatRound(record: RunRecord): string {
  if (record.round === 0) {
    return "";
  }
  return record.quality_round ? `round ${record.round} q${record.quality_round}` : `round ${record.round}`;
}

/** Where the run is, as the run detail's status line words it: its round (formatRound) and its role, each only when
 * it has one. */
export function roundAndRole(record: RunRecord): string[] {
  return [formatRound(record), record.role ?? ""].filter(Boolean);
}

/** The run of id by its short id and when it started, as its id says them, the time in the machine's zone (new_run_id
 * in the engine's cli/start.rs): "c0ffee, started 2026-10-24 14:00"; id itself for an id not of that form. Tells
 * apart runs of one task. */
export function runTag(id: string): string {
  const m = /^(\d{4})(\d{2})(\d{2})-(\d{2})(\d{2})\d{2}-([0-9a-f]+)$/.exec(id);
  return m ? `${m[6]}, started ${m[1]}-${m[2]}-${m[3]} ${m[4]}:${m[5]}` : id;
}

/** A file's time, mtime in seconds since the epoch, in the local zone: its time of day when it is on now's local
 * date, else its date and time. */
export function formatFileTime(mtime: number, now: Date): string {
  const at = new Date(mtime * 1000);
  return at.toDateString() === now.toDateString() ? at.toLocaleTimeString() : at.toLocaleString();
}

/** A stage's place in the run: done; current, or failed when the run failed there; to do; or "again", a stage after
 * the current one that already ran: a verdict sent the run back to an earlier step, or the quality gate sent it back
 * to its step for a fix in the same round. */
export type StageState = "done" | "current" | "todo" | "failed" | "again";

/** What a screen reader hears for each state, after the stage's name, in the run map and the overview alike. */
export const STAGE_STATE_WORDS: Record<StageState, string> = {
  done: "done",
  current: "working",
  failed: "failed",
  todo: "to do",
  again: "ran before, to do again",
};

/** One stage of a run's progress, in the order progress gives them. */
export interface Stage {
  /** "step", a step of the workflow; "quality", the quality loop after a quality-gated step; "publish", the pull
   * request; "phase", the phase alone, of a run whose workflow the server could not load. */
  kind: "step" | "quality" | "publish" | "phase";
  /** The step's id; for quality, the id of the gated step its loop judges; null for publish and phase. */
  step: string | null;
  /** The stage's name as the run words it: the step id, "quality", "publish", or the phase. */
  label: string;
  /** The workflow's label for the step's role; null but for a step. */
  roleLabel: string | null;
  /** The step a CHANGES_REQUESTED from this step sends the run back to; null for a step that gives no verdict. */
  loopTo: string | null;
  /** The stage's turns, oldest first: a step's own turns, and for quality, the gate's analyses of that step's
   * turns. Empty for publish and phase. */
  turns: Turn[];
  /** Where the run stands with the stage. */
  state: StageState;
}

/** The run's way through its workflow, every stage of it from the start: each step, quality after each step the
 * quality loop follows in this run, and publish last when the run opens a pull request.
 *
 * The current stage is the phase's step; in quality, the quality stage after the step whose turn it judges, the last
 * one taken; in publish, publish. A run in watch (--watch-pr) is past every stage, as a done one. A failed run's
 * current stage is "failed". A workflow the server could not load has no steps, and its progress is its phase alone.
 */
export function progress(record: RunRecord): Stage[] {
  const current: StageState = record.error ? "failed" : "current";
  if (!record.steps) {
    return [{ kind: "phase", step: null, label: record.phase, roleLabel: null, loopTo: null, turns: [], state: current }];
  }
  const ids = record.steps.map((step) => step.id);
  // A quality analysis is saved under the phase, quality; it judges the step whose turn came last before it.
  const judged = new Map<Turn, string>();
  let lastStep = ids.at(-1) ?? "";
  for (const turn of record.turns) {
    if (ids.includes(turn.step)) {
      lastStep = turn.step;
    } else if (turn.step === "quality") {
      judged.set(turn, lastStep);
    }
  }
  const inQualityAfter = record.phase === "quality" ? lastStep : null;
  const stages: Omit<Stage, "state">[] = [];
  for (const step of record.steps) {
    stages.push({
      kind: "step", step: step.id, label: step.id, roleLabel: step.role_label, loopTo: step.loop_to,
      turns: record.turns.filter((turn) => turn.step === step.id),
    });
    if (step.quality_gated) {
      const turns = record.turns.filter((turn) => judged.get(turn) === step.id);
      stages.push({ kind: "quality", step: step.id, label: "quality", roleLabel: null, loopTo: null, turns });
    }
  }
  if (record.pull_request) {
    stages.push({ kind: "publish", step: null, label: "publish", roleLabel: null, loopTo: null, turns: [] });
  }
  const at =
    record.phase === "done" || record.phase === "watch" ? stages.length
    : record.phase === "quality" ? stages.findIndex((st) => st.kind === "quality" && st.step === inQualityAfter)
    : record.phase === "publish" ? stages.length - 1
    : stages.findIndex((st) => st.kind === "step" && st.step === record.phase);
  return stages.map((stage, i): Stage => {
    const after: StageState = stage.turns.length > 0 ? "again" : "todo";
    return { ...stage, state: at === -1 ? "todo" : i < at ? "done" : i === at ? current : after };
  });
}

/** How the run is doing, as `list` words it (engine/src/cli/listing.rs, run_outcome), in two parts so the error can be
 * drawn apart from the closing: was followed by closing is list's wording. */
export interface Outcome {
  /** What the run was: "error: <its whole error>" when it failed, else its worded verdict (RunRecord.verdict_words),
   * else its health with a ticking beat, a running run watching its pull request as "watching:
   * <RunRecord.watch_words>" in the health's place; "" for a run closed while stale, whose health is not worth showing
   * as resume refuses it. */
  was: string;
  /** "; closed: <RunRecord.closed>" for a closed run, without the "; " when was is "", and "" for one not closed. */
  closing: string;
}

/** How the run is doing (Outcome). age is the heartbeat's, in seconds (heartbeatAge). */
export function outcome(record: RunRecord, age: number): Outcome {
  return outcomeWith(record, age, record.error ?? "");
}

/** outcome as one line of text, for the overview's row: an error of several lines cut to its first, with " …" after
 * it, and one of blanks alone worded "error". Blank lines around the error and a CRLF's carriage return don't count as
 * lines. */
export function outcomeLine(record: RunRecord, age: number): string {
  const lines = record.error?.trim().split(/\r?\n/) ?? [];
  const { was, closing } = outcomeWith(record, age, lines.length > 1 ? `${lines[0]} …` : lines.join(""));
  return was + closing;
}

/** outcome, with errorText worded in the place of the record's error when the run failed; "" words it "error" alone. */
function outcomeWith(record: RunRecord, age: number, errorText: string): Outcome {
  const driven = record.health === "running" && record.watch_words ? `watching: ${record.watch_words}` : record.health;
  const was =
    record.error ? (errorText ? `error: ${errorText}` : "error")
    : record.health === null ? (record.verdict_words ?? "")
    // Stale by its beat, but closed: resume refuses it, so its health is not worth showing.
    : record.closed ? ""
    : `${driven}, beat ${formatAge(age)} ago`;
  const closing = !record.closed ? "" : was ? `; closed: ${record.closed}` : `closed: ${record.closed}`;
  return { was, closing };
}

/** The line telling that a blocked run waits on its human, as list words it (driven_outcome in the engine's
 * cli/listing.rs): "blocked: <detail>", or "blocked" alone when the run gave no detail (null or ""). */
export function blockedLine(detail: string | null): string {
  return detail ? `blocked: ${detail}` : "blocked";
}

/** What follows a read of record's run by an agent's pane or conversation (components/AgentPanes.tsx,
 * Conversation.tsx) that answered, failure null, or failed with failure:
 * - "poll": read again AGENT_POLL_MS later. After an answer, or a failure that can pass, while something drives the
 *   run: its health is not null (a stale run's agents can still be at work) and it is not closed (a closed run's
 *   health is still judged from its last beat; RunRecord::driven_health in the engine's cli/listing.rs). A failure
 *   can pass when it is a 5xx, a 408, a 429, or a network failure (failure not an HttpError).
 * - "offer": offer the user to read again, reading nothing on its own. After a failure that can pass, of a run nothing
 *   drives: nothing changes what a finished, cut-short or closed run's agents show, so only the failure could change.
 * - "stop": nothing. After an answer of a run nothing drives, and after any other HttpError, which reading again will
 *   not change while the record stays as it is: a 404 for an agent that has exited, a 409 for a journal of another
 *   version, a 400 or 403, a 2xx whose answer api.ts could not take (no events, no text, not JSON).
 * Whatever it says, both read over at once whenever the run's record changes other than by a heartbeat alone, and
 * whenever they are shown again. A record that differs only by its heartbeat starts no read while they read on ("poll"),
 * and starts one once they have stopped ("offer", "stop"): an agent the engine starts again in its old pane, under its
 * old name, sends only such a record (useSettledRecord in hooks.ts). */
export function nextRead(record: RunRecord, failure: Error | null): "poll" | "offer" | "stop" {
  const passes = !(failure instanceof HttpError) || failure.status >= 500 || failure.status === 408 || failure.status === 429;
  const driven = record.health !== null && !record.closed;
  return !passes ? "stop" : driven ? "poll" : failure ? "offer" : "stop";
}
