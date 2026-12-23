import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import type { Api, ChangeSource, FileDiff, RunChanges, RunRecord } from "../api";
import { diffLines } from "../changes";
import { RunDetail, type RunDetailView } from "./RunDetail";

const invoke = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const PROJECT = { cwd: "/home/me/proj" };
const RUN = "20261216-120000-c4a9e1";
const PR = "https://github.com/me/proj/pull/7";

/** A run in a worktree that has finished its build turns at ended, the times of their ends. */
function record(ended: (string | null)[], extra: Partial<RunRecord> = {}): RunRecord {
  return {
    id: RUN,
    key: "c4a9e1",
    task: "add a rate limiter",
    workflow: "default",
    steps: null,
    pull_request: true,
    phase: "build",
    round: 1,
    quality_round: null,
    role: null,
    agents: [],
    backend: "acp",
    health: "running",
    health_reason: null,
    condition: "running",
    heartbeat_age: 1,
    waiting: null,
    verdict: null,
    verdicts: [],
    error: null,
    closed: null,
    branch: "orchestrator/c4a9e1",
    worktree: "/home/me/proj/.octoflow-ai/worktrees/c4a9e1",
    pr: null,
    nothing_to_publish: false,
    push_only: null,
    watch: null,
    watch_words: null,
    turns: ended.map((ended_at, i) => ({
      step: "build",
      role: "build",
      round: i + 1,
      quality_round: 0,
      file: `build-${i + 1}.md`,
      agent: "claude",
      model: null,
      unoffered_model: null,
      session: null,
      tokens: null,
      human_paced: false,
      started_at: "2026-12-16T12:00:00Z",
      ended_at,
      seconds: null,
    })),
    resume_command: null,
    resumable: false,
    ...extra,
  } as unknown as RunRecord;
}

/** /changes' answer for a worktree run with app.py modified, lib.py renamed and a binary logo.png added. */
const CHANGED: RunChanges = {
  source: "worktree",
  files: [
    { path: "app.py", status: "modified", added: 1, removed: 1, binary: false },
    {
      path: "sub/lib.py",
      old_path: "lib.py",
      status: "renamed",
      added: 2,
      removed: 0,
      binary: false,
    },
    { path: "logo.png", status: "added", binary: true },
  ],
  rounds: [],
};

const APP_DIFF =
  "diff --git a/app.py b/app.py\nindex 1..2 100644\n--- a/app.py\n+++ b/app.py\n@@ -1 +1 @@\n-one\n+two\n";

/** An Api answering /changes with changes(source) and /changes/file with diffs' entry for the path, recording each
 * read: lists the sources of the lists read, paths the paths of the diffs read and diffSources their sources. */
function recordedApi(changes: (source: ChangeSource) => RunChanges, diffs: Record<string, FileDiff> = {}) {
  const lists: ChangeSource[] = [];
  const paths: string[] = [];
  const diffSources: ChangeSource[] = [];
  const api = {
    runChanges: vi.fn(async (_project: unknown, _run: string, source: ChangeSource) => {
      lists.push(source);
      return changes(source);
    }),
    fileDiff: vi.fn(async (_project: unknown, _run: string, path: string, source: ChangeSource) => {
      paths.push(path);
      diffSources.push(source);
      const diff = diffs[path];
      if (!diff) {
        throw new Error(`no diff of ${path}`);
      }
      return diff;
    }),
    fileText: async () => "",
  } as unknown as Api;
  return { api, lists, paths, diffSources };
}

/** RunDetail of r, the tab chosen kept as the app keeps it, starting on tab. */
function Detail({ api, r, visible, tab }: { api: Api; r: RunRecord; visible: boolean; tab: RunDetailView["tab"] }) {
  const [view, setView] = useState<RunDetailView>({ tab, agent: null });
  return (
    <RunDetail
      api={api}
      project={PROJECT}
      entry={{ record: r, receivedAt: 0, files: [] }}
      view={view}
      onView={setView}
      visible={visible}
    />
  );
}

/** Let every answer the fakes promised arrive. */
const settle = () => act(async () => {});

describe("the Changes tab", () => {
  it("lists the run's changed files with their status and counts and shows the first one's coloured diff", async () => {
    const { api, paths } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: false },
      "logo.png": {
        text: "Binary files /dev/null and b/logo.png differ\n",
        cut: false,
      },
    });
    render(<Detail api={api} r={record(["2026-12-16T12:05:00Z"])} visible tab="changes" />);
    await settle();

    expect(screen.getByRole("tab", { name: "Changes · 3" })).toHaveAttribute("aria-selected", "true");
    const list = screen.getByRole("list", { name: "changed files" });
    expect(
      within(list).getByRole("button", {
        name: "app.py, modified, 1 added, 1 removed",
      }),
    ).toHaveAttribute("aria-current", "true");
    expect(
      within(list).getByRole("button", {
        name: "sub/lib.py, renamed, 2 added, 0 removed",
      }),
    ).toHaveTextContent("lib.py → sub/lib.py");
    expect(within(list).getByRole("button", { name: "logo.png, added, binary" })).toHaveTextContent("binary");
    const diff = screen.getByLabelText("the diff of app.py");
    expect(diff).toHaveClass("output");
    expect(within(diff).getByText("-one")).toHaveClass("diff-removed");
    expect(within(diff).getByText("+two")).toHaveClass("diff-added");
    expect(within(diff).getByText("+++ b/app.py")).toHaveClass("diff-meta");

    fireEvent.click(within(list).getByRole("button", { name: "logo.png, added, binary" }));
    await settle();
    expect(screen.getByLabelText("the diff of logo.png")).toHaveTextContent(
      "Binary files /dev/null and b/logo.png differ",
    );
    expect(paths).toEqual(["app.py", "logo.png"]);
  });

  it("says when a diff was cut", async () => {
    const { api } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: true },
    });
    render(<Detail api={api} r={record([])} visible tab="changes" />);
    await settle();
    expect(screen.getByText(/Only the start of this diff is shown/)).toBeInTheDocument();
  });

  it("reads the list again on a turn that ended and on Refresh, and the shown diff with it", async () => {
    const { api, lists, paths } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: false },
    });
    const { rerender } = render(<Detail api={api} r={record([null])} visible tab="changes" />);
    await settle();
    expect(lists).toHaveLength(1);

    // A record that changed for some other reason, as its heartbeat, reads nothing.
    rerender(<Detail api={api} r={{ ...record([null]), heartbeat_age: 5 }} visible tab="changes" />);
    await settle();
    expect(lists).toHaveLength(1);

    rerender(<Detail api={api} r={record(["2026-12-16T12:05:00Z"])} visible tab="changes" />);
    await settle();
    expect(lists).toHaveLength(2);

    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await settle();
    expect(lists).toHaveLength(3);
    expect(paths).toEqual(["app.py", "app.py", "app.py"]);
  });

  it("reads nothing while the detail is hidden, and what came meanwhile once it shows", async () => {
    const { api, lists, paths } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: false },
    });
    const { rerender } = render(<Detail api={api} r={record([null])} visible={false} tab="changes" />);
    await settle();
    rerender(<Detail api={api} r={record(["2026-12-16T12:05:00Z"])} visible={false} tab="changes" />);
    await settle();
    expect(lists).toHaveLength(0);
    expect(paths).toHaveLength(0);

    rerender(<Detail api={api} r={record(["2026-12-16T12:05:00Z"])} visible tab="changes" />);
    await settle();
    expect(lists).toHaveLength(1);
    expect(paths).toEqual(["app.py"]);
  });

  it("reads the list for the tab's count while another tab is chosen, but no diff until it is", async () => {
    const { api, lists, paths } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: false },
    });
    render(<Detail api={api} r={record([])} visible tab="files" />);
    expect(screen.getByRole("tab", { name: "Changes" })).toBeInTheDocument();
    await settle();

    expect(lists).toHaveLength(1);
    expect(screen.getByRole("tab", { name: "Changes · 3" })).toHaveAttribute("aria-selected", "false");
    expect(paths).toHaveLength(0);
    fireEvent.click(screen.getByRole("tab", { name: "Changes · 3" }));
    await settle();
    expect(paths).toEqual(["app.py"]);
  });

  it("has no tab for a run with no base", async () => {
    const { api } = recordedApi(() => ({ source: "none", files: [], rounds: [] }));
    render(<Detail api={api} r={record([])} visible tab="changes" />);
    await settle();
    expect(screen.queryByRole("tab", { name: /Changes/ })).toBeNull();
    expect(screen.getByRole("tab", { name: /Handoff files/ })).toHaveAttribute("aria-selected", "true");
  });

  it("says a run's change is gone and links its pull request", async () => {
    const { api } = recordedApi(() => ({ gone: true, rounds: [] }));
    const r = record([], { pr: { url: PR, state: "MERGED", error: null } });
    render(<Detail api={api} r={r} visible tab="changes" />);
    await settle();
    expect(screen.getByRole("tab", { name: "Changes" })).toBeInTheDocument();
    const panel = screen.getByRole("tabpanel", { name: "Changes" });
    expect(within(panel).getByText(/no longer on this computer/)).toBeInTheDocument();
    expect(within(panel).getByTitle(PR)).toHaveTextContent("#7");
  });

  it("says an in-place run's change includes the checkout's own, and a worktree run's does not", async () => {
    const { api } = recordedApi(() => CHANGED, {
      "app.py": { text: APP_DIFF, cut: false },
    });
    const { rerender } = render(<Detail api={api} r={record([], { worktree: null })} visible tab="changes" />);
    await settle();
    expect(screen.getByText(/includes the checkout's own changes/)).toBeInTheDocument();
    rerender(<Detail api={api} r={record([])} visible tab="changes" />);
    expect(screen.queryByText(/includes the checkout's own changes/)).toBeNull();
  });

  it("picks the whole run or a saved round, reads the round chosen, and keeps the choice across tabs", async () => {
    const round2: RunChanges = {
      source: "round",
      files: [{ path: "lib.py", status: "modified", added: 3, removed: 1, binary: false }],
      rounds: [1, 2],
    };
    const { api, lists, diffSources } = recordedApi(
      (source) => (source === "round:2" ? round2 : { ...CHANGED, rounds: [1, 2] }),
      { "app.py": { text: APP_DIFF, cut: false }, "lib.py": { text: "@@ -1 +1 @@\n-a\n+b\n", cut: false } },
    );
    render(<Detail api={api} r={record(["2026-12-16T12:05:00Z", "2026-12-16T12:09:00Z"])} visible tab="changes" />);
    await settle();

    const picker = screen.getByRole("combobox", { name: "change shown" });
    expect(picker).toHaveValue("run");
    expect(within(picker).getAllByRole("option").map((o) => o.textContent)).toEqual(["Whole run", "Round 1", "Round 2"]);
    expect(lists).toEqual(["run"]);

    fireEvent.change(picker, { target: { value: "round:2" } });
    await settle();
    expect(lists).toEqual(["run", "round:2"]);
    const list = screen.getByRole("list", { name: "changed files" });
    expect(within(list).getAllByRole("button").map((b) => b.getAttribute("aria-label"))).toEqual([
      "lib.py, modified, 3 added, 1 removed",
    ]);
    expect(screen.getByLabelText("the diff of lib.py")).toHaveTextContent("+b");
    expect(diffSources).toEqual(["run", "round:2"]);
    // The tab's count stays the whole run's.
    expect(screen.getByRole("tab", { name: "Changes · 3" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: /Handoff files/ }));
    fireEvent.click(screen.getByRole("tab", { name: "Changes · 3" }));
    await settle();
    expect(screen.getByRole("combobox", { name: "change shown" })).toHaveValue("round:2");
    expect(screen.getByLabelText("the diff of lib.py")).toBeInTheDocument();
    expect(lists).toEqual(["run", "round:2"]);

    fireEvent.change(screen.getByRole("combobox", { name: "change shown" }), { target: { value: "run" } });
    await settle();
    expect(screen.getByLabelText("the diff of app.py")).toBeInTheDocument();
  });

  it("shows the whole run again once the round chosen is no longer offered, and that round when it is again", async () => {
    let rounds = [1, 2];
    const round2: RunChanges = { source: "round", files: [], rounds };
    let failWhole = false;
    const { api } = recordedApi(
      (source) => {
        if (source === "round:2") return round2;
        if (failWhole) throw new Error("git failed");
        return { ...CHANGED, rounds };
      },
      { "app.py": { text: APP_DIFF, cut: false } },
    );
    render(<Detail api={api} r={record([])} visible tab="changes" />);
    await settle();
    fireEvent.change(screen.getByRole("combobox", { name: "change shown" }), { target: { value: "round:2" } });
    await settle();
    expect(screen.getByText("Nothing changed in this round.")).toBeInTheDocument();

    // The run is closed, its refs deleted: the whole run lists no rounds.
    rounds = [];
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await settle();
    expect(screen.queryByRole("combobox", { name: "change shown" })).toBeNull();
    expect(screen.getByLabelText("the diff of app.py")).toBeInTheDocument();

    // A whole-run read that fails shows its error, not the round's change.
    rounds = [1, 2];
    failWhole = true;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await settle();
    expect(screen.getByText("git failed")).toBeInTheDocument();

    failWhole = false;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await settle();
    expect(screen.getByRole("combobox", { name: "change shown" })).toHaveValue("round:2");
    expect(screen.getByText("Nothing changed in this round.")).toBeInTheDocument();
  });

  it("offers no picker while no round is saved", async () => {
    const { api } = recordedApi(() => CHANGED, { "app.py": { text: APP_DIFF, cut: false } });
    render(<Detail api={api} r={record([])} visible tab="changes" />);
    await settle();
    expect(screen.queryByRole("combobox", { name: "change shown" })).toBeNull();
  });

  it("shows why the list could not be read, and reads it again on Refresh", async () => {
    let fail = true;
    const { api, lists } = recordedApi(
      () => {
        if (fail) throw new Error("git failed");
        return CHANGED;
      },
      { "app.py": { text: APP_DIFF, cut: false } },
    );
    render(<Detail api={api} r={record([])} visible tab="changes" />);
    await settle();
    expect(screen.getByText("git failed")).toBeInTheDocument();
    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "Refresh" }));
    await settle();
    expect(lists).toHaveLength(2);
    expect(screen.getByRole("tab", { name: "Changes · 3" })).toBeInTheDocument();
  });
});

describe("diffLines", () => {
  it("tells the header, hunks, added, removed and context lines apart", () => {
    const text =
      "diff --git a/x b/x\n--- a/x\n+++ b/x\n@@ -1,2 +1,2 @@\n same\n--gone\n++new\n\\ No newline at end of file\n";
    expect(diffLines(text).map((l) => l.kind)).toEqual([
      "meta",
      "meta",
      "meta",
      "hunk",
      null,
      "removed",
      "added",
      "meta",
    ]);
  });
});
