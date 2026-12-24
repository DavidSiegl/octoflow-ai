import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { type ComponentProps, useState } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { Api, type RunRecord } from "../api";
import { CONNECTION } from "../test/fakes";
import { AGENT_POLL_MS } from "./AgentPanes";
import { RunDetail, type RunDetailView } from "./RunDetail";

// The shell's commands: by default it finds no run's folder, so the detail shows no Open folder.
const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

beforeEach(() => {
  invoke.mockReset().mockResolvedValue(false);
});

// How many times each costly part of the run detail rendered: the handoff file's Markdown, the agent's conversation
// and the octopus.
const renders = vi.hoisted(() => ({ markdown: 0, conversation: 0, map: 0 }));

vi.mock("react-markdown", async (importOriginal) => {
  const { default: Markdown } = await importOriginal<typeof import("react-markdown")>();
  return {
    default: (props: ComponentProps<typeof Markdown>) => {
      renders.markdown += 1;
      return <Markdown {...props} />;
    },
  };
});
vi.mock("./Conversation", async (importOriginal) => {
  const { Conversation } = await importOriginal<typeof import("./Conversation")>();
  return {
    Conversation: (props: ComponentProps<typeof Conversation>) => {
      renders.conversation += 1;
      return <Conversation {...props} />;
    },
  };
});
vi.mock("./RunMap", async (importOriginal) => {
  const { RunMap } = await importOriginal<typeof import("./RunMap")>();
  return {
    RunMap: (props: ComponentProps<typeof RunMap>) => {
      renders.map += 1;
      return <RunMap {...props} />;
    },
  };
});

const NOW = Date.parse("2026-11-23T10:00:00Z");

/** An ACP run in its build step, whose build turn started 30 s before NOW and whose heartbeat was 1 s old at NOW. */
function record(): RunRecord {
  return {
    id: "20261123-100000-c0ffee",
    key: "c0ffee",
    task: "add a rate limiter",
    workflow: "default",
    steps: [
      { id: "spec", role: "spec", role_label: "Spec", loop_to: null, quality_gated: false },
      { id: "build", role: "build", role_label: "Builder", loop_to: null, quality_gated: false },
    ],
    pull_request: false,
    phase: "build",
    round: 1,
    quality_round: null,
    role: "build",
    agents: [{ role: "build", name: "build-c0ffee", kind: "claude" }],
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
    turns: [
      {
        step: "build",
        role: "build",
        round: 1,
        quality_round: 0,
        file: "build-1.md",
        agent: "claude",
        model: null,
        unoffered_model: null,
        session: "s-1",
        tokens: null,
        human_paced: false,
        started_at: new Date(NOW - 30_000).toISOString(),
        ended_at: null,
        seconds: null,
      },
    ],
    resumable: false,
  } as unknown as RunRecord;
}


/** The Changes tab's read of a run with no base, which has no Changes tab: these tests are of the other tabs. */
const NO_CHANGES = { runChanges: async () => ({ source: "none", files: [] }) };

/** RunDetail on screen, what it shows kept as the user chooses, as the app keeps it. */
function Detail(props: Omit<ComponentProps<typeof RunDetail>, "view" | "onView" | "visible">) {
  const [view, setView] = useState<RunDetailView>({ tab: "files", agent: null });
  return <RunDetail {...props} view={view} onView={setView} visible />;
}

describe("the run detail", () => {
  it("ages its heartbeat and running turn every second without rendering the file, the agent or the octopus again, on either tab", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    const api = {
      ...NO_CHANGES,
      fileText: async () => "# The spec\n",
      agentEvents: async () => ({ session_start: null, events: [], answerable: false }),
    } as unknown as Api;
    const entry = { record: record(), receivedAt: NOW, files: [{ name: "spec.md", mtime: 1, size: 10 }] };
    const { container } = render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry} onClose={() => {}} />);
    const nowLine = () => container.querySelector(".now")?.textContent;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("heading", { name: "The spec" })).toBeInTheDocument();
    expect(screen.getByText(/beat 1s ago/)).toBeInTheDocument();
    expect(nowLine()).toBe("build · claude · running 30s");
    const before = { ...renders };

    // One tick, shorter than the conversation's AGENT_POLL_MS, so only the clock has run.
    const tick = async () => {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });
    };
    await tick();
    expect(screen.getByText(/beat 2s ago/)).toBeInTheDocument();
    expect(nowLine()).toBe("build · claude · running 31s");
    expect(renders).toEqual(before);

    // Both tabs' panels are mounted, the conversation too; with the Agents tab chosen it is the one shown.
    expect(renders.conversation).toBeGreaterThan(0);
    fireEvent.click(screen.getByRole("tab", { name: "Agents · 1" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const onAgents = { ...renders };
    await tick();
    expect(screen.getByText(/beat 3s ago/)).toBeInTheDocument();
    expect(nowLine()).toBe("build · claude · running 32s");
    expect(renders).toEqual(onAgents);
  });

  it.each(["herdr", "acp"] as const)("reads no agent of a run in %s while the Handoff files tab is shown, and reads once the Agents tab is chosen", async (backend) => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    const agentText = vi.fn(async () => "working");
    const agentEvents = vi.fn(async () => ({ session_start: null, events: [], answerable: false }));
    const api = { ...NO_CHANGES, fileText: async () => "# The spec\n", agentText, agentEvents } as unknown as Api;
    const entry = { record: { ...record(), backend }, receivedAt: NOW, files: [{ name: "spec.md", mtime: 1, size: 10 }] };
    render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry} />);
    const read = backend === "acp" ? agentEvents : agentText;
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
    });
    expect(read).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("tab", { name: "Agents · 1" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(read).toHaveBeenCalledTimes(1);

    // Back to the files: nothing more is read.
    fireEvent.click(screen.getByRole("tab", { name: "Handoff files · 1" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
    });
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("reads no newer version of the file on show while the Agents tab is shown, and reads it once the files are chosen again", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(NOW);
    const fileText = vi.fn(async () => "# The spec\n");
    const api = { ...NO_CHANGES, fileText, agentEvents: async () => ({ session_start: null, events: [], answerable: false }) } as unknown as Api;
    const entry = (size: number) => ({ record: record(), receivedAt: NOW, files: [{ name: "spec.md", mtime: 1, size }] });
    const { rerender } = render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry(10)} />);
    fireEvent.click(screen.getByRole("tab", { name: "Agents · 1" }));
    rerender(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry(20)} />);
    rerender(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry(30)} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(fileText).toHaveBeenCalledTimes(1);

    fireEvent.click(screen.getByRole("tab", { name: "Handoff files · 1" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(fileText).toHaveBeenCalledTimes(2);
  });

  it("shows the handoff files first, and switches between its tabs with the arrow keys", () => {
    const api = {
      ...NO_CHANGES,
      fileText: async () => "",
      agentEvents: async () => ({ session_start: null, events: [], answerable: false }),
    } as unknown as Api;
    const entry = { record: record(), receivedAt: NOW, files: [{ name: "spec.md", mtime: 1, size: 10 }] };
    render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={entry} />);
    const files = screen.getByRole("tab", { name: "Handoff files · 1" });
    const agents = screen.getByRole("tab", { name: "Agents · 1" });
    expect(files).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tabpanel", { name: "Handoff files · 1" })).toContainElement(screen.getByRole("list", { name: "handoff files" }));
    expect(screen.queryByRole("button", { name: "‹ Runs" })).not.toBeInTheDocument();

    fireEvent.keyDown(files, { key: "ArrowRight" });
    expect(agents).toHaveAttribute("aria-selected", "true");
    expect(agents).toHaveFocus();
    expect(screen.getByRole("tabpanel", { name: "Agents · 1" })).toContainElement(screen.getByRole("region", { name: "agents" }));

    fireEvent.keyDown(agents, { key: "ArrowLeft" });
    expect(files).toHaveAttribute("aria-selected", "true");
    expect(files).toHaveFocus();
  });

  it("shows a run's whole error in its status, in the error colour and its closing not, and no round at round 0", () => {
    const api = {
      ...NO_CHANGES,
      fileText: async () => "",
      agentEvents: async () => ({ session_start: null, events: [], answerable: false }),
    } as unknown as Api;
    const failed: RunRecord = { ...record(), health: null, condition: "failed", error: "uncommitted changes:\n M a.rs\n M b.rs" };
    const shown = (r: RunRecord) =>
      render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={{ record: r, receivedAt: NOW, files: [] }} onClose={() => {}} />);

    const { container, unmount } = shown(failed);
    expect(container.querySelector(".status")?.textContent).toBe("round 1 · build · error: uncommitted changes:\n M a.rs\n M b.rs");
    expect(container.querySelector(".status .error")).toHaveTextContent("error: uncommitted changes:");
    unmount();

    const { container: closed, unmount: unmountClosed } = shown({ ...failed, closed: "workspace closed" });
    expect(closed.querySelector(".status")?.textContent).toBe(
      "round 1 · build · error: uncommitted changes:\n M a.rs\n M b.rs; closed: workspace closed",
    );
    expect(closed.querySelector(".status .error")?.textContent).toBe("error: uncommitted changes:\n M a.rs\n M b.rs");
    unmountClosed();

    const { container: fresh } = shown({ ...record(), role: null, round: 0 });
    expect(fresh.querySelector(".status")?.textContent).toMatch(/^running/);
    expect(fresh.querySelector(".status .error")).toBeNull();
  });

  it("says a run with nothing to publish had nothing to publish, where its pull request would be", () => {
    const api = {
      ...NO_CHANGES,
      fileText: async () => "",
      agentEvents: async () => ({ session_start: null, events: [], answerable: false }),
    } as unknown as Api;
    const nothing = { ...record(), pull_request: true, phase: "done", verdict: "APPROVE", nothing_to_publish: true };
    const shown = (r: RunRecord) =>
      render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={{ record: r, receivedAt: NOW, files: [] }} onClose={() => {}} />);

    const { unmount } = shown(nothing);
    expect(screen.getByText(/^No pull request: the run changed nothing git tracks/)).toBeInTheDocument();
    unmount();

    shown({ ...nothing, nothing_to_publish: false });
    expect(screen.queryByText(/^No pull request:/)).not.toBeInTheDocument();
  });

  it("shows where the watch of a run watching its pull request is in its status line", () => {
    const api = {
      ...NO_CHANGES,
      fileText: async () => "",
      agentEvents: async () => ({ session_start: null, events: [], answerable: false }),
    } as unknown as Api;
    const watching = {
      ...record(),
      pull_request: true,
      phase: "watch",
      role: null,
      watch: "fixing",
      watch_words: "fixing failing check build (round 1 of 3)",
    } as const;
    render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={{ record: watching, receivedAt: NOW, files: [] }} onClose={() => {}} />);
    expect(screen.getByText(/^watching: fixing failing check build \(round 1 of 3\), beat/)).toBeInTheDocument();
  });

  describe("Open folder", () => {
    const project = { cwd: "/home/me/proj" };
    /** The detail of r, the shell telling run_folder_exists as there says and opening every folder asked. */
    function shownWithFolder(r: RunRecord, there: boolean) {
      invoke.mockImplementation((command: string) => Promise.resolve(command === "run_folder_exists" ? there : undefined));
      vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ events: [], text: "" }))));
      return render(<Detail api={new Api(CONNECTION)} project={project} entry={{ record: r, receivedAt: NOW, files: [] }} />);
    }
    const folder = { project: project.cwd, run: record().id };

    it("shows when the shell finds the run's folder, and opens it by the project and the run's id", async () => {
      shownWithFolder(record(), true);
      fireEvent.click(await screen.findByRole("button", { name: "Open folder" }));
      expect(invoke).toHaveBeenCalledWith("run_folder_exists", { folder });
      expect(invoke).toHaveBeenLastCalledWith("open_outside", { target: { "run-folder": folder } });
    });

    it("is hidden for any run whose folder is gone, closed or not", async () => {
      const closed = { ...record(), health: null, condition: "closed", closed: "worktree deleted" } as RunRecord;
      for (const r of [closed, { ...record(), health: null, condition: "finished" } as RunRecord, record()]) {
        const { unmount } = shownWithFolder(r, false);
        await waitFor(() => expect(invoke).toHaveBeenCalledWith("run_folder_exists", { folder }));
        expect(screen.queryByRole("button", { name: "Open folder" })).toBeNull();
        unmount();
        invoke.mockClear();
      }
    });

    it("shows once a running run's folder is made, at the run's next record", async () => {
      // A --worktree run is listed before its worktree is made, and its condition stays running after.
      const { rerender } = shownWithFolder(record(), false);
      await waitFor(() => expect(invoke).toHaveBeenCalledWith("run_folder_exists", { folder }));
      expect(screen.queryByRole("button", { name: "Open folder" })).toBeNull();
      invoke.mockResolvedValue(true);
      const next = { ...record(), heartbeat_age: 0, phase: "spec" } as RunRecord;
      rerender(<Detail api={new Api(CONNECTION)} project={project} entry={{ record: next, receivedAt: NOW, files: [] }} />);
      await screen.findByRole("button", { name: "Open folder" });
    });

    it("hides once the folder went, at the run's next record", async () => {
      const { rerender } = shownWithFolder(record(), true);
      await screen.findByRole("button", { name: "Open folder" });
      invoke.mockResolvedValue(false);
      const closed = { ...record(), health: null, condition: "closed", closed: "worktree deleted" } as RunRecord;
      rerender(<Detail api={new Api(CONNECTION)} project={project} entry={{ record: closed, receivedAt: NOW, files: [] }} />);
      await waitFor(() => expect(screen.queryByRole("button", { name: "Open folder" })).toBeNull());
    });

    it("says why the folder could not be opened, and hides when the shell then finds it gone", async () => {
      shownWithFolder(record(), true);
      const button = await screen.findByRole("button", { name: "Open folder" });
      invoke.mockImplementation((command: string) =>
        command === "open_outside" ? Promise.reject("run r's folder /x is gone") : Promise.resolve(false),
      );
      fireEvent.click(button);
      expect(await screen.findByRole("alert")).toHaveTextContent("Could not open it: run r's folder /x is gone");
      await waitFor(() => expect(screen.queryByRole("button", { name: "Open folder" })).toBeNull());
      expect(screen.getByRole("alert")).toHaveTextContent("Could not open it: run r's folder /x is gone");
    });
  });

  describe("Stop", () => {
    /** The detail of r, its Api's server answering POST /stop as answer does, and every other request with an empty
     * answer. Gives each /stop request's URL and body, and the detail's unmount. */
    function shownWithStop(r: RunRecord, answer: () => Promise<Response>) {
      const asked: { url: URL; body: unknown }[] = [];
      vi.stubGlobal(
        "fetch",
        vi.fn(async (url: string, init?: RequestInit) => {
          const at = new URL(url);
          if (at.pathname !== "/stop") return new Response(JSON.stringify({ events: [], text: "" }));
          asked.push({ url: at, body: JSON.parse(String(init?.body)) });
          return answer();
        }),
      );
      const api = new Api(CONNECTION);
      const { unmount } = render(<Detail api={api} project={{ cwd: "/home/me/proj" }} entry={{ record: r, receivedAt: NOW, files: [] }} />);
      return { asked, unmount };
    }
    const json = (status: number, body: unknown) => Promise.resolve(new Response(JSON.stringify(body), { status }));

    it("shows only for a running acp run", () => {
      const shown = (r: RunRecord) => {
        const { unmount } = shownWithStop(r, () => json(200, { runs: [] }));
        const stop = screen.queryByRole("button", { name: "Stop" });
        unmount();
        return stop !== null;
      };
      expect(shown(record())).toBe(true);
      expect(shown({ ...record(), backend: "herdr" })).toBe(false);
      expect(shown({ ...record(), health: "stale", condition: "stale", resumable: true })).toBe(false);
      expect(shown({ ...record(), health: null, condition: "finished", phase: "done", verdict: "APPROVE" })).toBe(false);
    });

    it("stops the run alone, saying Stopping… until the server answers", async () => {
      let answered: (r: Response) => void = () => {};
      const { asked } = shownWithStop(record(), () => new Promise((resolve) => (answered = resolve)));
      fireEvent.click(screen.getByRole("button", { name: "Stop" }));
      expect(screen.getByRole("button", { name: "Stopping…" })).toBeDisabled();
      await waitFor(() => expect(asked).toHaveLength(1));
      const sent = asked.map(({ url, body }) => [url.searchParams.get("cwd"), url.searchParams.get("run"), body]);
      expect(sent).toEqual([["/home/me/proj", record().id, { dry_run: false }]]);
      await act(async () => answered(new Response(JSON.stringify({ runs: [{ run: record().id, error: null }] }))));
      expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled();
      expect(screen.queryByRole("alert")).toBeNull();
    });

    it("says why a stop failed, and can be clicked again", async () => {
      const answers = [
        () => json(200, { runs: [{ run: record().id, error: "it still ran a minute after it was told" }] }),
        () => json(409, { error: "run x runs in herdr; stop it in its pane" }),
        () => json(200, { runs: [] }),
      ];
      const { asked } = shownWithStop(record(), () => (answers.shift() ?? (() => json(500, { error: "asked too often" })))());
      const click = async () => {
        fireEvent.click(screen.getByRole("button", { name: "Stop" }));
        await waitFor(() => expect(screen.getByRole("button", { name: "Stop" })).toBeEnabled());
      };
      await click();
      expect(screen.getByRole("alert")).toHaveTextContent("it still ran a minute after it was told");
      await click();
      expect(screen.getByRole("alert")).toHaveTextContent("run x runs in herdr; stop it in its pane");
      await click();
      expect(screen.queryByRole("alert")).toBeNull();
      expect(asked).toHaveLength(3);
    });
  });
});
