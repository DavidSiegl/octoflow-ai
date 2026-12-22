import { describe, expect, it } from "vitest";
import { HttpError, type RunRecord, type Step, type Turn } from "./api";
import {
  applyEvent, blockedLine, connectionLost, formatAge, formatFileTime, formatRound, heartbeatAge, isOrchestratorFile, nextRead, NO_RUNS, outcome, outcomeLine, prLabel, relisting, roundAndRole,
  progress, runAsks, runGroups, runLook, runMatches, runTag, shownAgent, type RunEntry,
} from "./runs";

/** The default workflow's steps as the server gives them for a run with the quality gate. */
const STEPS: Step[] = [
  { id: "spec", role: "spec", role_label: "Spec Collector", loop_to: null, quality_gated: false },
  { id: "build", role: "build", role_label: "Builder", loop_to: null, quality_gated: true },
  { id: "review", role: "review", role_label: "Reviewer", loop_to: "build", quality_gated: false },
];

function record(overrides: Partial<RunRecord> = {}): RunRecord {
  return {
    id: "20261024-140000-c0ffee", key: "c0ffee", task: "t", workflow: "default", steps: STEPS, pull_request: true,
    phase: "build", round: 1, quality_round: null, role: "build", pane: null, agents: [], backend: "herdr",
    health: "running", health_reason: "beat 4s ago", condition: "running", heartbeat_age: 4, waiting: null, asks: [],
    verdict: null, verdicts: [], verdict_words: null, error: null, closed: null, branch: null, worktree: null, pr: null, nothing_to_publish: false, push_only: null,
    watch: null, watch_words: null, turns: [], resume_command: null, resumable: false, ...overrides,
  };
}

const turn = (step: string, round = 1, quality_round = 0): Turn => ({
  step, role: step, round, quality_round, file: `${step}-${round}.md`, agent: step === "quality" ? null : "claude",
  model: null, unoffered_model: null, session: null, tokens: null, human_paced: false, started_at: null, ended_at: null, seconds: null,
});

/** Each stage of the record's progress as [label, state]. */
const states = (r: RunRecord) => progress(r).map((s) => [s.label, s.state]);

describe("progress", () => {
  it("gives every stage from the start, the steps before the phase done", () => {
    expect(states(record())).toEqual([
      ["spec", "done"], ["build", "current"], ["quality", "todo"], ["review", "todo"], ["publish", "todo"],
    ]);
  });

  it("carries each stage's kind, step, role label and loop", () => {
    const stages = progress(record());
    expect(stages.map((s) => [s.kind, s.step, s.roleLabel, s.loopTo])).toEqual([
      ["step", "spec", "Spec Collector", null], ["step", "build", "Builder", null], ["quality", "build", null, null],
      ["step", "review", "Reviewer", "build"], ["publish", null, null, null],
    ]);
  });

  it("gives the quality stage the analyses of its step's turns, and the step its own", () => {
    const turns = [turn("spec"), turn("build"), turn("quality", 1, 1), turn("build", 1, 1), turn("quality", 1, 2)];
    const stages = progress(record({ phase: "quality", quality_round: 2, turns }));
    expect(stages.map((s) => s.turns.length)).toEqual([1, 2, 2, 0, 0]);
    expect(stages[2]?.state).toBe("current");
  });

  it("has quality to do again while its step fixes what the gate found", () => {
    const turns = [turn("spec"), turn("build"), turn("quality", 1, 1)];
    expect(states(record({ phase: "build", quality_round: 1, turns })).slice(1, 3)).toEqual([
      ["build", "current"], ["quality", "again"],
    ]);
  });

  it("puts quality after the step whose turn it judges", () => {
    const steps = STEPS.map((s) => ({ ...s, quality_gated: s.id !== "spec" }));
    const turns = [turn("spec"), turn("build"), turn("quality", 1, 1), turn("review"), turn("quality", 1, 1)];
    expect(states(record({ steps, phase: "quality", turns }))).toEqual([
      ["spec", "done"], ["build", "done"], ["quality", "done"], ["review", "done"], ["quality", "current"],
      ["publish", "todo"],
    ]);
  });

  it("is in the quality stage of the step it just left, before the gate's first analysis is saved", () => {
    const steps = STEPS.map((s) => ({ ...s, quality_gated: s.id !== "spec" }));
    const turns = [turn("spec"), turn("build"), turn("quality", 1, 1), turn("review")];
    expect(states(record({ steps, phase: "quality", turns })).at(-2)).toEqual(["quality", "current"]);
  });

  it("marks a stage that ran before the run looped back", () => {
    const turns = [turn("spec"), turn("build"), turn("quality", 1, 1), turn("review"), turn("build", 2)];
    expect(states(record({ round: 2, turns }))).toEqual([
      ["spec", "done"], ["build", "current"], ["quality", "again"], ["review", "again"], ["publish", "todo"],
    ]);
  });

  it("ends in publish only for a run that opens a pull request", () => {
    expect(states(record({ phase: "publish" })).map(([, state]) => state)).toEqual(["done", "done", "done", "done", "current"]);
    expect(states(record({ pull_request: false })).map(([label]) => label)).toEqual(["spec", "build", "quality", "review"]);
  });

  it("marks every stage done once the run is, or watches its pull request", () => {
    expect(states(record({ phase: "done" })).every(([, state]) => state === "done")).toBe(true);
    expect(states(record({ phase: "watch" })).every(([, state]) => state === "done")).toBe(true);
  });

  it("marks a failed run's stage failed", () => {
    expect(states(record({ error: "boom" }))[1]).toEqual(["build", "failed"]);
  });

  it("shows only the phase of a workflow that could not be loaded", () => {
    expect(states(record({ steps: null, phase: "impl" }))).toEqual([["impl", "current"]]);
  });
});

describe("runLook", () => {
  it("lists and colours a run by its condition, and a running one that waits on the user under Needs you", () => {
    const looks: [string, Partial<RunRecord>, string, string][] = [
      ["unreadable", { condition: "unreadable", health: null, error: "state.json: not JSON" }, "Needs you", "failed"],
      ["failed", { condition: "failed", health: null, error: "boom" }, "Needs you", "failed"],
      ["stale", { condition: "stale", health: "stale", waiting: { reason: "stale", detail: null } }, "Needs you", "waiting"],
      ["running", { condition: "running" }, "Running", "running"],
      ["blocked", { condition: "running", waiting: { reason: "blocked", detail: "which client?" } }, "Needs you", "waiting"],
      ["interview", { condition: "running", waiting: { reason: "interview", detail: "spec" } }, "Needs you", "waiting"],
      // An "acp" interview whose agent still works: its human-paced turn is under way, but serve sends no waiting.
      ["interviewer working", { condition: "running", backend: "acp", phase: "spec", turns: [{ ...turn("spec"), human_paced: true }] }, "Running", "running"],
      ["asking", { condition: "running", backend: "acp", asks: [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }] }, "Needs you", "waiting"],
      ["finished", { condition: "finished", health: null, phase: "done", verdict: "APPROVE" }, "Finished", "finished"],
      ["closed", { condition: "closed", health: null, closed: "workspace closed" }, "Closed", "finished"],
    ];
    expect(looks.map(([name, overrides]) => [name, runLook(record(overrides))]))
      .toEqual(looks.map(([name, , group, dot]) => [name, { group, dot }]));
  });

  it("shows a run whose record has closed as closed, though its state reads no further than its closing", () => {
    const closing = { condition: "unreadable", error: "state.json: unknown version", closed: "workspace closed" } as const;
    expect(runLook(record(closing))).toEqual({ group: "Closed", dot: "finished" });
  });
});

describe("runGroups", () => {
  const entry = (key: string, overrides: Partial<RunRecord> = {}): RunEntry => ({
    record: record({ id: `20261024-1400${key}-c0ffee`, key, ...overrides }),
    receivedAt: 0,
    files: null,
  });
  const failed = entry("01", { error: "boom", health: null, condition: "failed" });
  const blocked = entry("02", { waiting: { reason: "blocked", detail: "which client?" } });
  const interview = entry("03", { waiting: { reason: "interview", detail: "spec" } });
  const stale = entry("04", { health: "stale", condition: "stale", waiting: { reason: "stale", detail: null } });
  const running = entry("05");
  const finished = entry("06", { health: null, condition: "finished", phase: "done", verdict: "APPROVE" });
  const closed = entry("07", { health: null, condition: "closed", phase: "done", closed: "workspace closed" });
  const closedFailed = entry("08", { error: "boom", health: null, condition: "closed", closed: "workspace closed" });
  const watching = entry("09", { phase: "watch", watch: "awaiting_merge", watch_words: "waiting for the merge" });
  const watchFailed = entry("10", { phase: "watch", health: null, condition: "failed", error: "pull request failed check build" });
  const asking = entry("11", { backend: "acp", asks: [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }] });
  const names = (groups: ReturnType<typeof runGroups>) => groups.map((g) => [g.name, g.runs.map((e) => e.record.key)]);

  it("puts the failed, waiting and stale runs under Needs you, then the running, then the rest, in the given order", () => {
    const runs = [asking, finished, running, stale, interview, blocked, failed, closed, closedFailed];
    expect(names(runGroups(runs, false))).toEqual([
      ["Needs you", ["11", "04", "03", "02", "01"]],
      ["Running", ["05"]],
      ["Finished", ["06"]],
    ]);
  });

  it("puts a run watching its pull request under Running, and one whose watch failed under Needs you", () => {
    expect(names(runGroups([watching, watchFailed], false))).toEqual([
      ["Needs you", ["10"]],
      ["Running", ["09"]],
    ]);
  });

  it("leaves out a group with no run", () => {
    expect(names(runGroups([running, closed], false))).toEqual([["Running", ["05"]]]);
    expect(runGroups([closed], false)).toEqual([]);
  });

  it("lists only the closed runs, failed ones too, in one group when asked for closed runs", () => {
    expect(names(runGroups([failed, closed, running, closedFailed], true))).toEqual([["Closed", ["07", "08"]]]);
    expect(runGroups([failed, running], true)).toEqual([]);
  });
});

describe("runMatches", () => {
  const run = record({
    task: "Add a token-bucket Rate limiter",
    key: "c0ffee",
    branch: "octoflow/rate-limit",
    pr: { url: "https://github.com/o/r/pull/12", state: null, error: null },
  });

  it("finds the filter in the task, the key, the branch and the pull request's number, case ignored", () => {
    for (const filter of ["token-BUCKET", "rate LIMITER", "C0FF", "Octoflow/Rate", "#12", "12", "#1"]) {
      expect(runMatches(run, filter), filter).toBe(true);
    }
    for (const filter of ["#13", "github", "build", "c0ffee#12"]) {
      expect(runMatches(run, filter), filter).toBe(false);
    }
  });

  it("lets every run through an empty or blank filter, and drops the blanks around one", () => {
    expect(runMatches(record(), "")).toBe(true);
    expect(runMatches(record(), "   ")).toBe(true);
    expect(runMatches(run, "  c0ffee ")).toBe(true);
  });

  it("finds a pull request not on GitHub by its URL, and nothing in a branch or pull request a run has not got", () => {
    expect(runMatches(record({ pr: { url: "https://git.example/mr/7", state: null, error: null } }), "git.example/MR")).toBe(true);
    expect(runMatches(record({ task: "t", key: "k" }), "#1")).toBe(false);
    expect(runMatches(record({ task: "t", key: "k" }), "null")).toBe(false);
  });
});

describe("runAsks", () => {
  const entry = (id: string, overrides: Partial<RunRecord> = {}): RunEntry => ({
    record: record({ id: `20261024-1400${id}-c0ffee`, key: id, ...overrides }),
    receivedAt: 0,
    files: null,
  });
  const options = [{ optionId: "allow", name: "Allow", kind: "allow_once" }];
  /** Each ask as [run key, role, what]. */
  const listed = (runs: RunEntry[]) =>
    runAsks(runs).map((a) => [a.record.key, a.role, a.kind === "permission" ? `permission ${a.request}` : a.kind === "message" ? `message ${a.why}` : `${a.reason}: ${a.detail}`]);

  it("lists an acp run's permissions, oldest first, then its role's wait, role by role, oldest run first", () => {
    const newer = entry("02", {
      backend: "acp",
      asks: [
        { role: "build", permissions: [{ request: 3, title: "cargo test", options }, { request: 5, title: null, options }], waiting: null, message: null, message_cut: false },
        { role: "review", permissions: [], waiting: "idle", message: null, message_cut: false },
      ],
    });
    const older = entry("01", { backend: "acp", asks: [{ role: "spec", permissions: [], waiting: "interview", message: null, message_cut: false }] });

    expect(listed([newer, older])).toEqual([
      ["01", "spec", "message interview"],
      ["02", "build", "permission 3"],
      ["02", "build", "permission 5"],
      ["02", "review", "message idle"],
    ]);
  });

  it("takes a wait from the record of a herdr run, and none from an acp run's empty asks", () => {
    const herdr = entry("01", { backend: "herdr", waiting: { reason: "blocked", detail: "which client?" } });
    const interview = entry("02", { backend: "herdr", role: "spec", waiting: { reason: "interview", detail: "spec" } });
    const acp = entry("03", { backend: "acp", waiting: { reason: "blocked", detail: "which client?" } });
    const stale = entry("04", { health: "stale", waiting: { reason: "stale", detail: null } });

    expect(listed([herdr, interview, acp, stale])).toEqual([
      ["01", "build", "blocked: which client?"],
      ["02", "spec", "interview: spec"],
    ]);
  });

  it("leaves out closed runs, and gives each ask an id that a later record of it keeps", () => {
    const asks = [{ role: "build", permissions: [{ request: 3, title: "ls", options }], waiting: "idle", message: null, message_cut: false }];
    const closed = entry("01", { closed: "workspace closed", waiting: { reason: "blocked", detail: null } });
    const before = runAsks([entry("02", { backend: "acp", asks })]).map((a) => a.id);
    const after = runAsks([closed, entry("02", { backend: "acp", asks, heartbeat_age: 9 })]).map((a) => a.id);

    expect(after).toEqual(before);
    expect(new Set(after).size).toBe(2);
  });
});

describe("shownAgent", () => {
  const agents = [{ role: "spec", name: "spec-1", kind: "agy" }, { role: "build", name: "build-1", kind: "agy" }];

  it("shows the chosen agent, else the current role's, else the first", () => {
    expect(shownAgent(record({ agents }), "spec")?.name).toBe("spec-1");
    expect(shownAgent(record({ agents }), null)?.name).toBe("build-1");
    expect(shownAgent(record({ agents, role: null }), "gone")?.name).toBe("spec-1");
    expect(shownAgent(record(), null)).toBeUndefined();
  });
});

describe("isOrchestratorFile", () => {
  it("tells the orchestrator's own files from those for the human", () => {
    const own = ["state.json", "run.log", "metrics.json", "acp-usage.jsonl", "socket", "leaks-publish.json", "leaks-pull-request.json", "leaks-watch-fix-1-reply.json", "build.events.jsonl", "build.acp.log", "build.acp.group"];
    const human = ["spec.md", "build-1.md", "summary.md", "design.txt", "build.waiting", "locked-build-1.md.diff", "leaks.md"];
    expect(own.filter((name) => !isOrchestratorFile(name))).toEqual([]);
    expect(human.filter(isOrchestratorFile)).toEqual([]);
  });
});

describe("nextRead", () => {
  const running = { health: "running" } as RunRecord;
  const stale = { health: "stale" } as RunRecord;
  const finished = { health: null } as RunRecord;

  it("reads again after an answer while something drives the run, and stops once nothing does", () => {
    expect([running, stale, finished].map((r) => nextRead(r, null))).toEqual(["poll", "poll", "stop"]);
  });

  it("stops after a 4xx or a 2xx it could not take, which waiting will not change, whatever the run's health", () => {
    for (const status of [200, 400, 403, 404, 409]) {
      expect([running, stale, finished].map((r) => nextRead(r, new HttpError(status, "no")))).toEqual(["stop", "stop", "stop"]);
    }
  });

  it("reads again after a timeout, a throttle, a 5xx or a network error while something drives the run, else offers to", () => {
    for (const failure of [new HttpError(408, "slow"), new HttpError(429, "too often"), new HttpError(502, "down"), new TypeError("Failed to fetch")]) {
      expect([running, stale, finished].map((r) => nextRead(r, failure))).toEqual(["poll", "poll", "offer"]);
    }
  });

  it("takes a closed run as one nothing drives, whatever its health", () => {
    const closed = [running, stale, finished].map((r) => ({ ...r, closed: "workspace closed" }));
    const reads = (failure: Error | null) => closed.map((r) => nextRead(r, failure));
    expect(reads(null)).toEqual(["stop", "stop", "stop"]);
    expect(reads(new HttpError(404, "no"))).toEqual(["stop", "stop", "stop"]);
    for (const failure of [new HttpError(503, "down"), new TypeError("Failed to fetch")]) {
      expect(reads(failure)).toEqual(["offer", "offer", "offer"]);
    }
  });
});

describe("wording", () => {
  it("formats ages as list does", () => {
    expect([0, 59, 60, 3599, 3600, 7380].map(formatAge)).toEqual(["0s", "59s", "1m", "59m", "1h0m", "2h3m"]);
  });

  it("formats the round with its quality round", () => {
    expect(formatRound(record())).toBe("round 1");
    expect(formatRound(record({ quality_round: 2 }))).toBe("round 1 q2");
  });

  it("gives no round at round 0, whether or not a turn is under way, and one to a run saved before turn records", () => {
    expect(formatRound(record({ round: 0, turns: [turn("spec")] }))).toBe("");
    expect(formatRound(record({ round: 0 }))).toBe("");
    expect(formatRound(record({ round: 3, turns: [] }))).toBe("round 3");
  });

  it("gives a run's round and role, each only when it has one", () => {
    expect(roundAndRole(record())).toEqual(["round 1", "build"]);
    expect(roundAndRole(record({ round: 0, role: null }))).toEqual([]);
  });

  it("tags a run with its short id and start, and an id of another form with itself", () => {
    expect(runTag("20261024-140512-c0ffee")).toBe("c0ffee, started 2026-10-24 14:05");
    expect(runTag("20261023-080000-0ld000")).toBe("20261023-080000-0ld000");
  });

  it("dates a file's time only when it is not on today's date", () => {
    const now = new Date(2026, 10, 28, 15, 0);
    const today = new Date(2026, 10, 28, 9, 30).getTime() / 1000;
    const before = new Date(2026, 10, 27, 23, 59).getTime() / 1000;
    expect(formatFileTime(today, now)).toBe(new Date(today * 1000).toLocaleTimeString());
    expect(formatFileTime(before, now)).toBe(new Date(before * 1000).toLocaleString());
  });

  it("cuts a run's outcome to its error's first line, and leaves one of one line whole", () => {
    const failed = record({ error: "uncommitted changes:\n M a.rs\n M b.rs", closed: "workspace closed" });
    expect(outcomeLine(failed, 0)).toBe("error: uncommitted changes: …; closed: workspace closed");
    expect(outcome(failed, 0)).toEqual({ was: "error: uncommitted changes:\n M a.rs\n M b.rs", closing: "; closed: workspace closed" });
    expect(outcomeLine(record({ error: "boom" }), 0)).toBe("error: boom");
    expect(outcomeLine(record({ error: "\ngit fetch failed\n" }), 0)).toBe("error: git fetch failed");
    expect(outcomeLine(record({ error: "fetch failed:\r\ntimed out" }), 0)).toBe("error: fetch failed: …");
    expect(outcomeLine(record(), 12)).toBe("running, beat 12s ago");
  });

  it("counts an error of blanks alone as an error in the row, the detail and the progress alike, as list does", () => {
    const blank = record({ error: "\n" });
    expect(outcomeLine(blank, 12)).toBe("error");
    expect(outcome(blank, 12)).toEqual({ was: "error: \n", closing: "" });
    expect(states(blank)[1]).toEqual(["build", "failed"]);
    const closed = record({ error: " \r\n", closed: "workspace closed" });
    expect(outcomeLine(closed, 12)).toBe("error; closed: workspace closed");
    expect(outcome(closed, 12)).toEqual({ was: "error:  \r\n", closing: "; closed: workspace closed" });
  });

  it("shortens a GitHub pull request to its number", () => {
    expect(prLabel("https://github.com/o/r/pull/53")).toBe("#53");
    expect(prLabel("https://gitlab.example/o/r/-/merge_requests/7")).toBe("https://gitlab.example/o/r/-/merge_requests/7");
  });

  it("words a blocked run's line with its detail, and alone without one", () => {
    expect(blockedLine("Which limit?")).toBe("blocked: Which limit?");
    expect(blockedLine(null)).toBe("blocked");
    expect(blockedLine("")).toBe("blocked");
  });

  it("words the outcome", () => {
    expect(outcome(record(), 12)).toEqual({ was: "running, beat 12s ago", closing: "" });
    expect(outcome(record({ health: "stale" }), 400)).toEqual({ was: "stale, beat 6m ago", closing: "" });
    expect(outcome(record({ health: null, condition: "finished", verdict: "APPROVE", verdict_words: "APPROVE" }), 0)).toEqual({
      was: "APPROVE", closing: "",
    });
    expect(outcome(record({ error: "boom" }), 0)).toEqual({ was: "error: boom", closing: "" });
  });

  it("words a running run watching its pull request by where the watch is", () => {
    const fixing = { phase: "watch", watch: "fixing", watch_words: "fixing failing check build (round 1 of 3)" } as const;
    expect(outcome(record(fixing), 12).was).toBe("watching: fixing failing check build (round 1 of 3), beat 12s ago");
    expect(outcome(record({ ...fixing, health: "stale" }), 400).was).toBe("stale, beat 6m ago");
  });

  it("words a closed run's outcome as list does: what it was, then its closing apart, and no health once stale", () => {
    expect(outcome(record({ error: "boom", closed: "workspace closed" }), 0)).toEqual({
      was: "error: boom", closing: "; closed: workspace closed",
    });
    expect(outcome(record({ health: null, condition: "closed", verdict: "APPROVE", verdict_words: "APPROVE", closed: "refs deleted" }), 0)).toEqual({
      was: "APPROVE", closing: "; closed: refs deleted",
    });
    expect(outcome(record({ health: "stale", closed: "workspace closed" }), 400)).toEqual({
      was: "", closing: "closed: workspace closed",
    });
  });

  it("words a finished run's verdict as the server words it, and nothing for one without a verdict", () => {
    const several = [{ round: 1, step: "review", verdict: "APPROVE" }, { round: 1, step: "accept", verdict: "CHANGES_REQUESTED" }];
    const sentBack = { verdict: "CHANGES_REQUESTED", verdicts: several, verdict_words: "CHANGES_REQUESTED by accept" };
    expect(outcome(record({ health: null, condition: "finished", ...sentBack }), 0).was).toBe("CHANGES_REQUESTED by accept");
    expect(outcome(record({ health: null, condition: "finished" }), 0).was).toBe("");
  });
});

describe("applyEvent", () => {
  it("keeps a run's files across a new record, and ages from the record's arrival", () => {
    let state = applyEvent(NO_RUNS, { kind: "record", run: "r", record: record() }, 1000);
    state = applyEvent(state, { kind: "files", run: "r", files: [{ name: "spec.md", mtime: 1, size: 10 }] }, 1000);
    state = applyEvent(state, { kind: "record", run: "r", record: record({ heartbeat_age: 0 }) }, 5000);
    const entry = state.runs.r;
    expect(entry?.files).toEqual([{ name: "spec.md", mtime: 1, size: 10 }]);
    expect(entry && heartbeatAge(entry, 7900)).toBe(2);
  });

  it("ignores files of a run it does not know", () => {
    expect(applyEvent(NO_RUNS, { kind: "files", run: "gone", files: [] }, 0)).toBe(NO_RUNS);
  });

  it("drops, at the server's problem during a relist, the runs the new stream has not told of", () => {
    let state = applyEvent(NO_RUNS, { kind: "record", run: "a", record: record() }, 0);
    state = applyEvent(state, { kind: "record", run: "b", record: record() }, 0);
    state = relisting(state);
    state = applyEvent(state, { kind: "record", run: "a", record: record() }, 0);
    state = applyEvent(state, { kind: "problem", error: "ssh: connection refused" }, 0);
    expect(Object.keys(state.runs)).toEqual(["a"]);
    expect(state.problem).toBe("ssh: connection refused");
  });
});

describe("connectionLost", () => {
  it("keeps every run, during a relist too, and says why", () => {
    let state = applyEvent(NO_RUNS, { kind: "record", run: "a", record: record() }, 0);
    state = applyEvent(state, { kind: "record", run: "b", record: record() }, 0);
    state = relisting(state);
    state = applyEvent(state, { kind: "record", run: "a", record: record() }, 0);
    state = connectionLost(state, "lost the connection");
    expect(Object.keys(state.runs).sort()).toEqual(["a", "b"]);
    expect(state.problem).toBe("lost the connection");
  });
});
