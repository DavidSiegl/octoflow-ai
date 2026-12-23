import { vi } from "vitest";
import type { UserAttentionType } from "@tauri-apps/api/window";
import type { AppWindow } from "../components/CloseGuard";
import type {
  AdapterInstall,
  CloseChoice,
  ClosedRun,
  ForgottenRun,
  GateFile,
  RunOptions,
  RunRequest,
  SetupReport,
  StoppedRun,
  WorkflowDefinition,
} from "../api";
import recorded from "./recorded-stream.json";

/** The events the engine's `serve` sent over a scripted run, recorded off the real server: each batch is what it
 * sent after the step its `after` names. The runs are 20261024-090000-beef00, finished and approved with a pull
 * request when the stream opens, and 20261024-140000-c0ffee, which goes from its interview to the review, blocking
 * once, and whose spec.md is edited after. The e2e test `app_event_stream` holds the file to what serve sends now,
 * and `E2E_RECORD=1 cargo test -p octoflow-e2e --test e2e app_event_stream` records it again;
 * `engine/e2e/tests/e2e/app_recording.rs` says what of it is a stand-in for the clock's values. */
export const RECORDED: { after: string; events: ({ kind: string } & Record<string, unknown>)[] }[] = recorded;

export const CONNECTION = {
  url: "http://127.0.0.1:4242",
  token: "s3cret",
  project: "/home/me/proj",
  version: "0.75.0",
};

/** An EventSource the test drives; every one the app opens is in `opened`. */
export class FakeEventSource {
  static readonly CONNECTING = 0;
  static readonly OPEN = 1;
  static readonly CLOSED = 2;
  static opened: FakeEventSource[] = [];
  closed = false;
  /** What the app reads as the EventSource's readyState: CONNECTING unless a test sets it, as to CLOSED before it
   * emits the error of a stream the server refused. */
  readyState = FakeEventSource.CONNECTING;
  private listeners = new Map<string, ((event: MessageEvent<string>) => void)[]>();

  constructor(readonly url: string) {
    FakeEventSource.opened.push(this);
  }

  static get last(): FakeEventSource {
    const source = FakeEventSource.opened.at(-1);
    if (!source) {
      throw new Error("no EventSource was opened");
    }
    return source;
  }

  addEventListener(kind: string, listener: (event: MessageEvent<string>) => void): void {
    this.listeners.set(kind, [...(this.listeners.get(kind) ?? []), listener]);
  }

  close(): void {
    this.closed = true;
    this.readyState = FakeEventSource.CLOSED;
  }

  /** Dispatch an event of the kind, with data as its JSON; a bare open or error without it. */
  emit(kind: string, data?: unknown): void {
    const event = new MessageEvent(kind, { data: data === undefined ? undefined : JSON.stringify(data) });
    for (const listener of this.listeners.get(kind) ?? []) {
      listener(event);
    }
  }

  /** Dispatch the recorded batches up to and including the one after the step `through` names. */
  replay(through: string): void {
    const last = RECORDED.findIndex((batch) => batch.after === through);
    if (last < 0) {
      throw new Error(`no recorded batch after ${through}`);
    }
    for (const batch of RECORDED.slice(0, last + 1)) {
      this.replayBatch(batch);
    }
  }

  /** Dispatch the one recorded batch after the step `after` names. */
  replayOne(after: string): void {
    const batch = RECORDED.find((b) => b.after === after);
    if (!batch) {
      throw new Error(`no recorded batch after ${after}`);
    }
    this.replayBatch(batch);
  }

  private replayBatch(batch: (typeof RECORDED)[number]): void {
    for (const { kind, ...data } of batch.events) {
      this.emit(kind, data);
    }
  }
}

/** The setup a stubbed server answers: whether the marker is there (`checked`, true unless given, so that the
 * dialog does not open by itself in a test that does not ask for it), the report /setup gives, and the error that
 * POST /setup/checked fails with, if it fails; `marked` counts the POSTs that wrote the marker. */
export interface FakeSetup {
  checked?: boolean;
  report?: SetupReport;
  /** A body /setup answers with 200 in place of report's JSON, such as one that is not JSON. */
  reportText?: string;
  markError?: string;
  marked?: number;
  /** What POST /setup/gate answers: these files and notes (none unless given), or a 502 with gateError when given. */
  gateFiles?: GateFile[];
  gateNotes?: string[];
  gateError?: string;
  /** The query's cwd of each POST /setup/gate, in order. */
  gateCwds?: (string | null)[];
  /** What POST /setup/adapter answers: 202 {"installing": true}, or a 500 with startError when given. */
  startError?: string;
  /** The query's agent of each POST /setup/adapter, in order. */
  installed?: (string | null)[];
  /** What /setup/adapters answers, the adapters of report unless given, or a 500 with adaptersError when given. */
  adapters?: AdapterInstall[];
  adaptersError?: string;
  /** When given, /setup takes the report as it is when asked but answers only once this settles. */
  reportHeld?: Promise<void>;
  /** When given, GET /setup/checked answers only once this settles, with checked as it is then. */
  checkedHeld?: Promise<void>;
}

/** The workflows a stubbed server offers unless told otherwise: `default`, `tdd`, and `broken`, which does not load.
 * `default` and `tdd` share the role `build`, each with its own model for it. */
export const OPTIONS: RunOptions = {
  workflows: [
    {
      name: "default",
      description: "Spec, build and review.",
      watch_pr: false,
      answer_reviews: false,
      roles: [
        { role: "build", label: "Builder", agent: "claude", model: null },
        { role: "review", label: "Reviewer", agent: "codex", model: "o3" },
      ],
    },
    {
      name: "tdd",
      description: "Tests first, then the code.",
      watch_pr: true,
      answer_reviews: true,
      roles: [
        { role: "test", label: "Test Writer", agent: "claude", model: null },
        { role: "build", label: "Builder", agent: "claude", model: "sonnet" },
      ],
    },
    { name: "broken", error: "workflow broken: no steps" },
  ],
  agents: ["agy", "claude", "codex", "opencode", "pi"],
  permission_modes: ["default", "acceptEdits", "plan", "bypassPermissions"],
};

/** What a stubbed server's /workflows, /gate and POST /run answer: `options` (OPTIONS unless given), or a 500 with
 * `optionsError`; `gateProblem` (null, a machine that can run the gate, unless given) once `gateHeld`, if given,
 * resolves, or a 502 with `gateUnknown`; and the status and body of POST /run (201 {"run": "20261024-140000-c0ffee"} unless given), sent
 * once `held`, if given, resolves. `requests` gets the query's cwd and the body of each POST /run, in order. */
export interface FakeStart {
  options?: RunOptions;
  optionsError?: string;
  gateProblem?: string;
  gateHeld?: Promise<void>;
  gateUnknown?: string;
  runStatus?: number;
  runBody?: unknown;
  held?: Promise<void>;
  requests?: { cwd: string | null; body: RunRequest }[];
}

/** The body of a POST /close: a dry run, or the runs of one to close (RunServer's doc comment in engine/src/serve.rs). */
export type CloseBody = { dry_run: true } | { close: Pick<ClosedRun, "run" | "detail" | "discarded">[] };

/** What a stubbed server's POST /close answers: 200 with `preview`'s runs to a dry run and `closed`'s to a close (none
 * unless given), or a 502 with `error`; a close is answered once `held`, if given, resolves. `requests` gets the
 * query's cwd and the body of each POST /close, in order. */
export interface FakeClose {
  preview?: ClosedRun[];
  closed?: ClosedRun[];
  error?: string;
  held?: Promise<void>;
  requests?: { cwd: string | null; body: CloseBody }[];
}

/** The body of a POST /forget: a dry run, or the ids of the runs to forget (RunServer's doc comment in
 * engine/src/serve.rs). */
export type ForgetBody = { dry_run: true } | { forget: string[] };

/** What a stubbed server's POST /forget answers: 200 with `preview`'s runs to a dry run and `forgotten`'s to a forget
 * (none unless given), or a 502 with `error`; a forget is answered once `held`, if given, resolves. `requests` gets the
 * query's cwd and the body of each POST /forget, in order. */
export interface FakeForget {
  preview?: ForgottenRun[];
  forgotten?: ForgottenRun[];
  error?: string;
  held?: Promise<void>;
  requests?: { cwd: string | null; body: ForgetBody }[];
}

/** What a stubbed server's POST /resume answers: `status` and `body` (200 {"run": the run} unless given), sent once
 * `held`, if given, resolves. `requests` gets the query's cwd and run of each, in order. */
export interface FakeResume {
  status?: number;
  body?: unknown;
  held?: Promise<void>;
  requests?: { cwd: string | null; run: string | null }[];
}

/** What a stubbed server's POST /stop and /close-choice answer: `running` to a dry run of /stop (none unless given),
 * and `stopped` to a stop (each of `running` stopped unless given), or a 502 with `error`; a stop is answered once
 * `held`, if given, resolves, and counted in `stops`. GET /close-choice answers `choice` ("ask" unless given), or a 500
 * with `choiceError`; POST /close-choice sets `choice`, or answers a 500 with `saveError`, once `saveHeld`, if given,
 * resolves, and adds the choice sent to `saves`. A dry run of /stop is answered once `previewHeld`, if given,
 * resolves. */
export interface FakeStop {
  running?: StoppedRun[];
  stopped?: StoppedRun[];
  error?: string;
  held?: Promise<void>;
  stops?: number;
  choice?: CloseChoice;
  choiceError?: string;
  saveError?: string;
  saveHeld?: Promise<void>;
  saves?: CloseChoice[];
  previewHeld?: Promise<void>;
}

/** What a stubbed server's POST /agent/answer and /agent/message answer: status, 200 unless given, with error as the
 * error of any other; and each one posted, in order, its path, run, role and body. */
export interface FakeAnswers {
  status?: number;
  error?: string;
  posts?: { path: string; run: string | null; role: string | null; body: unknown }[];
}

/** A window the test asks to close as its user would (requestClose); `destroyed` is true once it closed. destroy
 * rejects with `destroyError` when it is set, and onCloseRequested with `listenError`, listening to nothing. It has the focus while `focused` is true, and `attention` holds what each
 * call asking for the user's attention asked, null for one that stopped asking. */
export class FakeWindow implements AppWindow {
  destroyed = false;
  destroyError: string | null = null;
  listenError: string | null = null;
  focused = true;
  attention: (UserAttentionType | null)[] = [];
  private handlers: ((event: { preventDefault(): void }) => Promise<void>)[] = [];

  onCloseRequested(handler: (event: { preventDefault(): void }) => Promise<void>): Promise<() => void> {
    if (this.listenError !== null) {
      return Promise.reject(new Error(this.listenError));
    }
    this.handlers.push(handler);
    return Promise.resolve(() => {
      this.handlers = this.handlers.filter((h) => h !== handler);
    });
  }

  isFocused(): Promise<boolean> {
    return Promise.resolve(this.focused);
  }

  requestUserAttention(kind: UserAttentionType | null): Promise<void> {
    this.attention.push(kind);
    return Promise.resolve();
  }

  destroy(): Promise<void> {
    if (this.destroyError !== null) {
      return Promise.reject(new Error(this.destroyError));
    }
    this.destroyed = true;
    return Promise.resolve();
  }

  /** Ask to close the window, as Tauri does: call each handler, then close it unless one prevented it; resolves once
   * the handlers have. */
  async requestClose(): Promise<void> {
    let prevented = false;
    for (const handler of this.handlers) {
      await handler({ preventDefault: () => (prevented = true) });
    }
    if (!prevented) {
      this.destroyed = true;
    }
  }
}

/** The definition of the built-in workflow `default` a stubbed server reads: two roles, each with a step, the review
 * looping back to the build. */
export const DEFAULT_DEFINITION: WorkflowDefinition = {
  description: "Spec, build and review.",
  roles: { build: { label: "Builder", agent: "claude" }, review: { label: "Reviewer", agent: "codex", model: "o3" } },
  steps: [
    { id: "build", role: "build", file: "build.md", prompt: "Build {task}.", edits: true },
    { id: "review", role: "review", file: "review.md", prompt: "Review {build_path}.", again: "Look again.", loop_to: "build" },
  ],
};

/** A GET /workflow answer: its status and body. */
export interface Answer {
  status: number;
  body: unknown;
}

/** What a stubbed server's GET /workflow answers for OPTIONS' workflows: `default` built in, `tdd` from a file a save
 * wrote, and `broken`, a file that does not load. */
export function workflowAnswers(): Record<string, Answer> {
  const tdd: WorkflowDefinition = {
    description: "Tests first, then the code.",
    roles: { test: { label: "Test Writer", agent: "claude" }, build: { label: "Builder", agent: "claude", model: "sonnet" } },
    steps: [
      { id: "test", role: "test", file: "test.md", prompt: "Test {task}." },
      { id: "build", role: "build", file: "build.md", prompt: "Pass {test_path}." },
    ],
  };
  return {
    default: { status: 200, body: { name: "default", built_in: true, path: null, text: null, hand_written: false, definition: DEFAULT_DEFINITION } },
    tdd: { status: 200, body: { name: "tdd", built_in: false, path: "/cfg/workflows/tdd.toml", text: "tdd's text", hand_written: false, definition: tdd } },
    broken: { status: 422, body: { error: "/cfg/workflows/broken.toml: workflow broken: no steps", path: "/cfg/workflows/broken.toml", text: "broken's text" } },
  };
}

/** What a stubbed server's workflow endpoints answer: GET /workflow by `workflows` (workflowAnswers() unless given,
 * 404 for a name it lacks); POST /workflow/check with a 502 and `checkError` while it is set, else with `problem`'s
 * answer to its body (none unless given) and the placeholders `task`, `cwd` and `{id}_path` of each step; POST
 * /workflow/save with `save` (201 and /cfg/workflows/NAME.toml unless given) and POST /workflow/delete with `remove`,
 * or its answer to the workflow's name (200 and the file's path unless given), answered once `removeHeld`, if given,
 * resolves. `posts` gets each POST's path and body, in order. */
export interface FakeEdit {
  workflows?: Record<string, Answer>;
  problem?: (body: { name: string; definition: WorkflowDefinition }) => string | null;
  checkError?: string;
  save?: Answer;
  remove?: Answer | ((name: string) => Answer);
  removeHeld?: Promise<void>;
  posts?: { path: string; body: Record<string, unknown> }[];
}

/** Stub EventSource, and fetch with a server whose /runs answers that the project has none, /changes that a run has
 * no base (so no Changes tab), and /pr-states that it has no pull request's state; whose /file answers the
 * text of `files` by name, else 404; whose /agent answers the screen of `agents` by role, else 404 as for an agent
 * that has exited; whose POST /agent/input takes any input; whose /setup endpoints answer as `setup` says, a POST of
 * /setup/checked setting its `checked`, and a POST of /setup/gate recording its cwd and one of /setup/adapter its
 * agent; and whose /workflows, /gate and POST /run answer as `start` says, POST /close as `close` says, the workflow
 * endpoints as `edit` says, POST /forget as `forget` says, POST /resume as `resume` says, and POST /stop and
 * /close-choice as `stop` says. */
export function stubServer(
  files: Record<string, string>,
  agents: Record<string, string> = {},
  setup: FakeSetup = {},
  start: FakeStart = {},
  close: FakeClose = {},
  edit: FakeEdit = {},
  forget: FakeForget = {},
  resume: FakeResume = {},
  stop: FakeStop = {},
  answers: FakeAnswers = {},
) {
  FakeEventSource.opened = [];
  vi.stubGlobal("EventSource", FakeEventSource);
  const answer = (status: number, body: unknown) => new Response(JSON.stringify(body), { status });
  // The answer of POST /close or /forget, as FakeClose and FakeForget say: runs, once held unless a dry run, or error.
  const swept = async (fake: { error?: string; held?: Promise<void> }, dryRun: boolean, runs: unknown[] | undefined) => {
    if (!dryRun) {
      await fake.held;
    }
    return fake.error === undefined ? answer(200, { runs: runs ?? [] }) : answer(502, { error: fake.error });
  };
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    const { pathname, searchParams } = new URL(url);
    const role = searchParams.get("role") ?? "";
    if (pathname === "/setup") {
      if (setup.reportText !== undefined) {
        return new Response(setup.reportText, { status: 200 });
      }
      const report = setup.report ?? { checks: [], passed: true, adapters: [] };
      await setup.reportHeld;
      return answer(200, report);
    }
    if (pathname === "/setup/gate" && init?.method === "POST") {
      setup.gateCwds = [...(setup.gateCwds ?? []), searchParams.get("cwd")];
      const report = { files: setup.gateFiles ?? [], notes: setup.gateNotes ?? [] };
      return setup.gateError === undefined ? answer(200, report) : answer(502, { error: setup.gateError });
    }
    if (pathname === "/setup/adapter" && init?.method === "POST") {
      setup.installed = [...(setup.installed ?? []), searchParams.get("agent")];
      return setup.startError === undefined ? answer(202, { installing: true }) : answer(500, { error: setup.startError });
    }
    if (pathname === "/setup/adapters") {
      if (setup.adaptersError !== undefined) {
        return answer(500, { error: setup.adaptersError });
      }
      return answer(200, { adapters: setup.adapters ?? setup.report?.adapters ?? [] });
    }
    if (pathname === "/setup/checked" && init?.method === "POST") {
      if (setup.markError !== undefined) {
        return answer(500, { error: setup.markError });
      }
      setup.checked = true;
      setup.marked = (setup.marked ?? 0) + 1;
      return answer(200, { checked: true });
    }
    if (pathname === "/setup/checked") {
      await setup.checkedHeld;
      return answer(200, { checked: setup.checked ?? true });
    }
    if (pathname === "/workflows") {
      return start.optionsError === undefined ? answer(200, start.options ?? OPTIONS) : answer(500, { error: start.optionsError });
    }
    if (pathname === "/gate") {
      await start.gateHeld;
      return start.gateUnknown === undefined
        ? answer(200, { problem: start.gateProblem ?? null })
        : answer(502, { error: start.gateUnknown });
    }
    if (pathname === "/workflow") {
      const name = searchParams.get("name") ?? "";
      const found = (edit.workflows ?? workflowAnswers())[name];
      return found ? answer(found.status, found.body) : answer(404, { error: `no workflow ${name}` });
    }
    if (pathname.startsWith("/workflow/") && init?.method === "POST") {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      edit.posts = [...(edit.posts ?? []), { path: pathname, body }];
      const name = String(body.name);
      if (pathname === "/workflow/check") {
        if (edit.checkError !== undefined) {
          return answer(502, { error: edit.checkError });
        }
        const definition = body.definition as WorkflowDefinition;
        const steps = definition.steps.map((step) => `${step.id}_path`);
        return answer(200, { problem: edit.problem?.({ name, definition }) ?? null, placeholders: ["task", "cwd", ...steps] });
      }
      const path = `/cfg/workflows/${name}.toml`;
      if (pathname === "/workflow/save") {
        const saved = edit.save ?? { status: 201, body: { path } };
        return answer(saved.status, saved.body);
      }
      await edit.removeHeld;
      const removed = (typeof edit.remove === "function" ? edit.remove(name) : edit.remove) ?? { status: 200, body: { path } };
      return answer(removed.status, removed.body);
    }
    if (pathname === "/run" && init?.method === "POST") {
      start.requests = [...(start.requests ?? []), { cwd: searchParams.get("cwd"), body: JSON.parse(String(init.body)) as RunRequest }];
      await start.held;
      return answer(start.runStatus ?? 201, start.runBody ?? { run: "20261024-140000-c0ffee" });
    }
    if (pathname === "/close" && init?.method === "POST") {
      const body = JSON.parse(String(init.body)) as CloseBody;
      close.requests = [...(close.requests ?? []), { cwd: searchParams.get("cwd"), body }];
      const dryRun = "dry_run" in body;
      return swept(close, dryRun, dryRun ? close.preview : close.closed);
    }
    if (pathname === "/forget" && init?.method === "POST") {
      const body = JSON.parse(String(init.body)) as ForgetBody;
      forget.requests = [...(forget.requests ?? []), { cwd: searchParams.get("cwd"), body }];
      const dryRun = "dry_run" in body;
      return swept(forget, dryRun, dryRun ? forget.preview : forget.forgotten);
    }
    if (pathname === "/resume" && init?.method === "POST") {
      const run = searchParams.get("run");
      resume.requests = [...(resume.requests ?? []), { cwd: searchParams.get("cwd"), run }];
      await resume.held;
      return answer(resume.status ?? 200, resume.body ?? { run });
    }
    if (pathname === "/stop" && init?.method === "POST") {
      const { dry_run } = JSON.parse(String(init.body)) as { dry_run: boolean };
      if (!dry_run) {
        stop.stops = (stop.stops ?? 0) + 1;
      } else {
        await stop.previewHeld;
      }
      return swept(stop, dry_run, dry_run ? stop.running : (stop.stopped ?? stop.running));
    }
    if (pathname === "/close-choice") {
      if (init?.method === "POST") {
        const { choice } = JSON.parse(String(init.body)) as { choice: CloseChoice };
        stop.saves = [...(stop.saves ?? []), choice];
        await stop.saveHeld;
        if (stop.saveError !== undefined) {
          return answer(500, { error: stop.saveError });
        }
        stop.choice = choice;
      } else if (stop.choiceError !== undefined) {
        return answer(500, { error: stop.choiceError });
      }
      return answer(200, { choice: stop.choice ?? "ask" });
    }
    if (pathname === "/runs") {
      return answer(200, { version: 1, runs: [] });
    }
    if (pathname === "/changes") {
      // A run with no base, which has no Changes tab: ChangesView.test.tsx covers the tab.
      return answer(200, { source: "none", files: [], rounds: [] });
    }
    if (pathname === "/pr-states") {
      return answer(200, {});
    }
    if ((pathname === "/agent/answer" || pathname === "/agent/message") && init?.method === "POST") {
      const post = { path: pathname, run: searchParams.get("run"), role: searchParams.get("role"), body: JSON.parse(String(init.body)) };
      answers.posts = [...(answers.posts ?? []), post];
      const status = answers.status ?? 200;
      return status === 200 ? answer(200, {}) : answer(status, { error: answers.error ?? "refused" });
    }
    if (pathname === "/agent/input") {
      return init?.method === "POST" ? answer(200, { run: "r", role }) : answer(501, {});
    }
    if (pathname === "/agent") {
      const text = agents[role];
      return text === undefined
        ? answer(404, { error: `the ${role} agent has exited` })
        : answer(200, { run: "r", role, text });
    }
    const name = searchParams.get("name") ?? "";
    const text = files[name];
    return text === undefined ? answer(404, { error: `no file ${name}` }) : answer(200, { run: "r", name, text });
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
}

/** The tests' default window.matchMedia (setup.ts): it matches "(prefers-reduced-motion: reduce)", so a running
 * run's map never animates, and no other query, so every width query reads as the narrow layout. A test that stubs
 * matchMedia for one query answers the others with this, to keep the map still. */
export function quietMediaQuery(query: string) {
  return fakeMediaQuery(query === "(prefers-reduced-motion: reduce)");
}

/** A stand-in for a MediaQueryList, for a stubbed window.matchMedia: it matches as matches says until set changes that
 * and tells its "change" listeners. */
export function fakeMediaQuery(matches: boolean) {
  const listeners = new Set<() => void>();
  return {
    get matches() {
      return matches;
    },
    addEventListener: (_: string, listener: () => void) => listeners.add(listener),
    removeEventListener: (_: string, listener: () => void) => listeners.delete(listener),
    set(now: boolean) {
      matches = now;
      listeners.forEach((listener) => listener());
    },
  };
}

/** Stub ResizeObserver, which jsdom lacks, until the test ends (setup.ts): the function returned calls what each
 * observer now observing el was given, as el's size changing does. */
export function stubResizeObserver(): (el: Element) => void {
  const observers = new Set<{ resized: () => void; observed: Set<Element> }>();
  vi.stubGlobal(
    "ResizeObserver",
    class {
      private watch: { resized: () => void; observed: Set<Element> };
      constructor(resized: () => void) {
        this.watch = { resized, observed: new Set() };
        observers.add(this.watch);
      }
      observe(el: Element) {
        this.watch.observed.add(el);
      }
      unobserve(el: Element) {
        this.watch.observed.delete(el);
      }
      disconnect() {
        this.watch.observed.clear();
      }
    },
  );
  return (el) => [...observers].filter((o) => o.observed.has(el)).forEach((o) => o.resized());
}
