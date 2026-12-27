import { act, cleanup, fireEvent, getConfig, render, screen, waitFor, within } from "@testing-library/react";
import type { ComponentProps } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { UserAttentionType } from "@tauri-apps/api/window";
import { App } from "./App";
import { AGENT_POLL_MS } from "./components/AgentPanes";
import { INSTALL_POLL_MS } from "./components/SetupDialog";
import type { AdapterInstall, RoleAsks } from "./api";
import { CONNECTION, fakeMediaQuery, FakeWindow, quietMediaQuery, FakeEventSource, OPTIONS, RECORDED, stubServer, type FakeAnswers, type FakeClose, type FakeForget, type FakeResume, type FakeSetup, type FakeStart } from "./test/fakes";

const { invoke, homeDir } = vi.hoisted(() => ({
  invoke: vi.fn().mockResolvedValue(undefined),
  homeDir: vi.fn(() => Promise.resolve("/home/me/")),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/path", () => ({ homeDir }));

// How many times the octopus rendered: it animates, and a render would restart it.
const mapRenders = vi.hoisted(() => ({ count: 0 }));
vi.mock("./components/RunMap", async (importOriginal) => {
  const { RunMap } = await importOriginal<typeof import("./components/RunMap")>();
  return {
    RunMap: (props: ComponentProps<typeof RunMap>) => {
      mapRenders.count += 1;
      return <RunMap {...props} />;
    },
  };
});

const RUN = "20261024-140000-c0ffee";
const DONE = "20261024-090000-beef00";
const connect = () => Promise.resolve(CONNECTION);

const SPEC = "# Add a token-bucket rate limiter\n\n- **10** requests a second\n\n| Limit | Value |\n|---|---|\n| burst | 20 |\n\n<script>alert('x')</script>\n<b>raw</b>\n";

async function openApp(files: Record<string, string> = {}, agents: Record<string, string> = {}) {
  const fetch = stubServer(files, agents);
  render(<App connect={connect} appWindow={new FakeWindow()} />);
  // The stream opens in an effect, which may run after the first render shows.
  await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
  return { fetch, source: FakeEventSource.last };
}

/** The tab of the project whose folder's last name is name, its count of runs that need the user after it, if any. */
const projectTab = (name: string) => screen.getByRole("tab", { name: new RegExp(`^${name}( \\d+ runs? needs? you)?$`) });

/** Opens a project from the form "+" opens, or, with none open, the window's Open a project…, as typed into its folder
 * field; resolves once the form has opened it, `~` being /home/me. */
async function openProject(cwd: string) {
  fireEvent.click(screen.getByRole("button", { name: "Open a project…" }));
  const form = screen.getByRole("dialog", { name: "Open a project" });
  fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: cwd } });
  fireEvent.click(within(form).getByRole("button", { name: "Open" }));
  await waitFor(() => expect(form).not.toBeInTheDocument());
}

/** run's row in the runs list. */
function row(run: string): HTMLElement {
  const element = listed(run);
  if (!element) {
    throw new Error(`no row for ${run}`);
  }
  return element;
}

/** run's row in the runs list; null while the list does not show it. */
function listed(run: string): HTMLElement | null {
  return document.querySelector<HTMLElement>(`li.run-row[data-run="${run}"]`);
}

/** The button that opens run from its row. */
function runButton(run: string): HTMLElement {
  const button = row(run).querySelector<HTMLElement>("button[data-opens-run]");
  if (!button) {
    throw new Error(`no button for ${run}`);
  }
  return button;
}

/** Choose the open run's Agents tab, whose panel, the only one shown, holds its agents. */
function showAgents() {
  fireEvent.click(screen.getByRole("tab", { name: /^Agents · / }));
}

/** The Open / Closed toggle's button for the closed runs, its count in its name. */
const closedToggle = (count: number) => screen.getByRole("button", { name: `Closed · ${count}` });

/** run's record as the recorded stream has it once the batch after `through` is sent. */
function recordThrough(run: string, through: string): Record<string, unknown> {
  const last = RECORDED.findIndex((b) => b.after === through);
  const batches = RECORDED.slice(0, last + 1);
  const records = batches.flatMap((b) => b.events).filter((e) => e.kind === "record" && e.run === run);
  const found = records.at(-1)?.record;
  if (!found) {
    throw new Error(`no record of ${run}`);
  }
  return found as Record<string, unknown>;
}

/** Send RUN's record as it starts its interview, but not yet waiting on the user: a test of how the run opens and
 * where the focus goes would otherwise have the needs-you dialog open over it and take the focus. */
function emitInterviewNotWaiting(source: FakeEventSource) {
  source.emit("record", { run: RUN, record: { ...recordThrough(RUN, "a run started its interview"), waiting: null, message: null, message_cut: false } });
}

function stages(container: HTMLElement): [string | null, string | null][] {
  return [...container.querySelectorAll("li.stage")].map((li) => [li.firstChild?.textContent ?? null, li.getAttribute("data-state")]);
}

/** The run map's stations in the run detail, each as [stage name, state]. */
function stations(detail: HTMLElement): [string | null, string | null][] {
  const map = within(detail).getByRole("list", { name: "stages" });
  return within(map).getAllByRole("listitem").map((g) => [g.querySelector(".label")?.textContent ?? null, g.getAttribute("data-state")]);
}

describe("the runs overview", () => {
  it("opens the checkout's project on the server's stream, with the token", async () => {
    const { source } = await openApp();
    const url = new URL(source.url);
    expect(`${url.origin}${url.pathname}`).toBe("http://127.0.0.1:4242/events");
    expect(url.searchParams.get("cwd")).toBe("/home/me/proj");
    expect(url.searchParams.get("token")).toBe("s3cret");
    expect(url.searchParams.has("machine")).toBe(false);
    expect(screen.getByText("No runs.")).toBeInTheDocument();
  });

  it("follows a run through its phases as the events arrive", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    const done = row(DONE);
    expect(within(done).getByText("APPROVE")).toBeInTheDocument();
    expect(within(done).getByRole("button", { name: "#1" })).toHaveAttribute("title", "https://github.com/parity/project/pull/1");
    expect(stages(done)).toEqual([["spec", "done"], ["build", "done"], ["review", "done"], ["publish", "done"]]);

    act(() => source.replayOne("a run started its interview"));
    expect(stages(row(RUN))).toEqual([["spec", "current"], ["build", "todo"], ["review", "todo"], ["publish", "todo"]]);
    expect(within(within(row(RUN)).getByRole("list", { name: "progress" })).getAllByRole("listitem").map((li) => li.textContent))
      .toEqual(["spec, working", "build, to do", "review, to do", "publish, to do"]);
    expect(within(row(RUN)).queryByText(/round/)).not.toBeInTheDocument();
    expect(within(row(RUN)).getByText(/^running, beat \d+s ago$/)).toBeInTheDocument();
    // Running above Finished.
    expect([...document.querySelectorAll("li.run-row")].map((li) => li.getAttribute("data-run"))).toEqual([RUN, DONE]);

    act(() => source.replayOne("the spec was written and the build started"));
    expect(stages(row(RUN))).toEqual([["spec", "done"], ["build", "current"], ["review", "todo"], ["publish", "todo"]]);
    expect(within(row(RUN)).getByText(/^running, beat \d+s ago$/)).toBeInTheDocument();

    act(() => source.replayOne("the Builder blocked"));
    const question = "blocked: should the limit be per client or global?";
    expect(within(row(RUN)).getByText(question)).toHaveAttribute("title", question);

    act(() => source.replayOne("the build was reported and the review started"));
    expect(stages(row(RUN))).toEqual([["spec", "done"], ["build", "done"], ["review", "current"], ["publish", "todo"]]);
    expect(within(row(RUN)).queryByText(/blocked/)).not.toBeInTheDocument();

    act(() => source.replay("the finished run was deleted"));
    expect(listed(DONE)).toBeNull();
    expect(row(RUN)).toBeInTheDocument();
  });

  it("shows a run's error by its first line, the whole of it in the line's tooltip", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    const batch = RECORDED.find((b) => b.after === "the stream opened");
    const done = batch?.events.find((e) => e.kind === "record" && e.run === DONE)?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, condition: "failed", error: "uncommitted changes:\n M a.rs\n M b.rs" } }));
    const cell = row(DONE).querySelector(".line");
    expect(cell).toHaveTextContent(/^error: uncommitted changes: …$/);
    expect(cell).toHaveAttribute("title", "error: uncommitted changes:\n M a.rs\n M b.rs");
  });

  it("ages the heartbeat between events, and names the run's button by its key and task alone", async () => {
    // Frozen time, which moves only when advanced: findBy's polling would need it to move by itself.
    vi.useFakeTimers();
    stubServer({});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await act(async () => {});
    const source = FakeEventSource.last;
    act(() => source.replay("a run started its interview"));
    const age = () => Number(within(row(RUN)).getByText(/^running, beat/).textContent?.match(/(\d+)s/)?.[1]);
    const before = age();
    const task = row(RUN).querySelector(".task")?.textContent;
    expect(runButton(RUN)).toHaveAccessibleName(`c0ffee ${task}`);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(age()).toBe(before + 3);
    expect(runButton(RUN)).toHaveAccessibleName(`c0ffee ${task}`);
  });

  it("shows the server's problem until it clears", async () => {
    const { source } = await openApp();
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(screen.getByText("ssh: connection refused")).toBeInTheDocument();
    act(() => source.emit("problem", { error: null }));
    expect(screen.queryByText("ssh: connection refused")).not.toBeInTheDocument();
  });

  it("gives the focus New run… had to the list's first enabled control when a problem disables it", async () => {
    const { source } = await openApp();
    act(() => screen.getByRole("button", { name: "New run…" }).focus());
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(screen.getByRole("button", { name: "New run…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Open" })).toHaveFocus();
  });

  it("keeps an open run's detail mounted through a reconnect and the snapshot that follows it", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    fireEvent.click(row(RUN));
    const back = screen.getByRole("button", { name: "‹ Runs" });
    showAgents();
    const box = (await screen.findAllByRole("textbox"))[0] as HTMLElement;
    fireEvent.change(box, { target: { value: "per cli" } });

    act(() => source.emit("open"));
    expect(screen.getByRole("button", { name: "‹ Runs" })).toBe(back);
    act(() => source.replayOne("a run started its interview"));
    act(() => source.replayOne("the stream opened"));
    expect(screen.getByRole("button", { name: "‹ Runs" })).toBe(back);
    expect(box).toHaveValue("per cli");
  });

  it("drops, at a problem of a reconnected stream, the runs it has not told of", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    act(() => source.emit("open"));
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(screen.getByText("ssh: connection refused")).toBeInTheDocument();
    expect(screen.getByText("No runs.")).toBeInTheDocument();
  });

  it("drops, once a reconnected stream has told of every run, the runs it did not tell of", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    fireEvent.click(row(RUN));

    act(() => source.emit("open"));
    act(() => source.replayOne("the stream opened"));
    expect(screen.queryByRole("button", { name: "‹ Runs" })).not.toBeInTheDocument();
    expect(listed(RUN)).toBeNull();
    expect(row(DONE)).toBeInTheDocument();
  });

  it("drops every run when a reconnected stream lists none", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    act(() => source.emit("open"));
    expect(row(DONE)).toBeInTheDocument();
    act(() => source.emit("listed", {}));
    expect(screen.getByText("No runs.")).toBeInTheDocument();
  });

  it("leaves closed runs out until they are asked for", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    expect(screen.getByRole("button", { name: "Open" })).toHaveAttribute("aria-pressed", "true");
    expect(closedToggle(0)).toHaveAttribute("aria-pressed", "false");
    act(() => source.replayOne("a run started its interview"));
    const batch = RECORDED.find((b) => b.after === "the stream opened");
    const done = batch?.events.find((e) => e.kind === "record" && e.run === DONE)?.record as Record<string, unknown>;

    // Closed as a clean-up's records arrive: the row goes, and the toggle counts it.
    act(() => source.emit("record", { run: DONE, record: { ...done, closed: "workspace closed" } }));
    expect(listed(DONE)).toBeNull();
    expect(row(RUN)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Delete closed runs…" })).not.toBeInTheDocument();

    fireEvent.click(closedToggle(1));
    expect(closedToggle(1)).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("heading", { name: "Closed · 1" })).toBeInTheDocument();
    expect(within(row(DONE)).getByText("APPROVE; closed: workspace closed")).toBeInTheDocument();
    expect(listed(RUN)).toBeNull();
    expect(screen.getByRole("button", { name: "Delete closed runs…" })).toBeInTheDocument();
    // A closed run's detail, and back: the closed runs are still shown.
    fireEvent.click(row(DONE));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(closedToggle(1)).toHaveAttribute("aria-pressed", "true");
    expect(row(DONE)).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(listed(DONE)).toBeNull();

    // Every run closed: the overview says so rather than that there are none.
    act(() => source.replay("the finished run was deleted"));
    act(() => source.emit("record", { run: DONE, record: { ...done, closed: "workspace closed" } }));
    const running = RECORDED.find((b) => b.after === "a run started its interview")?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: RUN, record: { ...running, closed: "workspace closed" } }));
    expect(screen.getByText("No open runs.")).toBeInTheDocument();
    expect(screen.queryByText("No runs.")).not.toBeInTheDocument();
    expect(closedToggle(2)).toBeInTheDocument();
  });

  it("groups the runs under Needs you, Running and Finished, leaving out a group with none", async () => {
    const { source } = await openApp();
    act(() => source.emit("open"));
    const running = recordThrough(RUN, "the spec was written and the build started");
    const runs: Record<string, Record<string, unknown>> = {
      "20261024-150000-000001": { error: "cargo test failed", health: null, condition: "failed" },
      "20261024-150000-000002": { waiting: { reason: "blocked", detail: "per client?" } },
      "20261024-150000-000003": { health: "stale", condition: "stale", waiting: { reason: "stale", detail: null } },
      "20261024-150000-000004": {},
      "20261024-150000-000005": { health: null, condition: "finished", phase: "done", verdict: "APPROVE" },
    };
    act(() => {
      for (const [id, overrides] of Object.entries(runs)) {
        source.emit("record", { run: id, record: { ...running, id, key: id.slice(-6), ...overrides } });
      }
      source.emit("listed", {});
    });
    const groups = [...document.querySelectorAll<HTMLElement>(".run-group")].map((g) => [
      within(g).getByRole("heading").textContent,
      [...g.querySelectorAll<HTMLElement>("li.run-row")].map((li) => li.dataset.run?.slice(-1)),
    ]);
    expect(groups).toEqual([
      ["Needs you · 3", ["3", "2", "1"]],
      ["Running · 1", ["4"]],
      ["Finished · 1", ["5"]],
    ]);
    expect(within(row("20261024-150000-000002")).getByText("blocked: per client?")).toBeInTheDocument();

    act(() => source.emit("record", { run: "20261024-150000-000004", record: null }));
    expect(screen.queryByRole("heading", { name: /^Running/ })).not.toBeInTheDocument();
  });

  describe("the filter", () => {
    /** The shown tab's filter field. */
    const filterField = () => screen.getByRole("searchbox", { name: "Filter runs" });
    const type = (text: string) => fireEvent.change(filterField(), { target: { value: text } });
    /** The groups listed, each as [heading, the last character of each of its runs' ids]. */
    const groups = () =>
      [...document.querySelectorAll<HTMLElement>(".run-group")].map((g) => [
        within(g).getByRole("heading").textContent,
        [...g.querySelectorAll<HTMLElement>("li.run-row")].map((li) => li.dataset.run?.slice(-1)),
      ]);

    /** Opens the app on five runs: 1 failed, 2 blocked, 3 running on a branch, 4 finished with pull request 12, and 5
     * closed with pull request 7. */
    async function openOnRuns() {
      const opened = await openApp();
      const { source } = opened;
      act(() => source.emit("open"));
      const running = recordThrough(RUN, "the spec was written and the build started");
      const pr = (n: number) => ({ url: `https://github.com/parity/project/pull/${n}`, state: null, error: null });
      const runs: Record<string, Record<string, unknown>> = {
        "20261024-150000-000001": { task: "Fix the flaky Login test", error: "cargo test failed", health: null, condition: "failed" },
        "20261024-150000-000002": { task: "Add a rate limiter", waiting: { reason: "blocked", detail: "per client?" } },
        "20261024-150000-000003": { task: "Speed up the build", branch: "octoflow/Faster-CI" },
        "20261024-150000-000004": { task: "Tidy the README", health: null, condition: "finished", phase: "done", verdict: "APPROVE", pr: pr(12) },
        "20261024-150000-000005": { task: "Old login work", health: null, condition: "closed", closed: "workspace closed", pr: pr(7) },
      };
      act(() => {
        for (const [id, overrides] of Object.entries(runs)) {
          source.emit("record", { run: id, record: { ...running, id, key: `key00${id.slice(-1)}`, ...overrides } });
        }
        source.emit("listed", {});
      });
      return opened;
    }

    it("narrows the list as the user types, by task, key, branch or pull request, case ignored, groups in order and an emptied one left out", async () => {
      await openOnRuns();
      expect(filterField()).toHaveValue("");
      type("LOGIN");
      expect(groups()).toEqual([["Needs you · 1", ["1"]]]);
      type("key002");
      expect(groups()).toEqual([["Needs you · 1", ["2"]]]);
      type("faster-ci");
      expect(groups()).toEqual([["Running · 1", ["3"]]]);
      type("#12");
      expect(groups()).toEqual([["Finished · 1", ["4"]]]);
      type("12");
      expect(groups()).toEqual([["Finished · 1", ["4"]]]);
      type("e");
      expect(groups()).toEqual([
        ["Needs you · 2", ["2", "1"]],
        ["Running · 1", ["3"]],
        ["Finished · 1", ["4"]],
      ]);
      type("");
      expect(groups()).toHaveLength(3);
    });

    it("finds closed runs only while they are listed, and keeps the closed count whole", async () => {
      await openOnRuns();
      type("login");
      expect(groups()).toEqual([["Needs you · 1", ["1"]]]);
      type("#7");
      expect(screen.getByText("No run matches.")).toBeInTheDocument();
      fireEvent.click(closedToggle(1));
      expect(filterField()).toHaveValue("#7");
      expect(groups()).toEqual([["Closed · 1", ["5"]]]);
      type("login");
      expect(groups()).toEqual([["Closed · 1", ["5"]]]);
      type("#12");
      expect(screen.getByText("No run matches.")).toBeInTheDocument();
      expect(closedToggle(1)).toBeInTheDocument();
    });

    it("says when no run matches, and Escape clears the filter, but not during an input method's composition", async () => {
      await openOnRuns();
      type("no such run");
      expect(groups()).toEqual([]);
      expect(screen.getByText("No run matches.")).toBeInTheDocument();
      expect(screen.queryByText("No runs.")).not.toBeInTheDocument();
      fireEvent.keyDown(filterField(), { key: "Escape", isComposing: true });
      expect(filterField()).toHaveValue("no such run");
      fireEvent.keyDown(filterField(), { key: "Escape" });
      expect(filterField()).toHaveValue("");
      expect(screen.queryByText("No run matches.")).not.toBeInTheDocument();
      expect(groups()).toHaveLength(3);
    });

    it("says there are no runs, not that none matches, when there are none to filter", async () => {
      await openApp();
      type("anything");
      expect(screen.getByText("No runs.")).toBeInTheDocument();
      expect(screen.queryByText("No run matches.")).not.toBeInTheDocument();
    });

    // The window is narrow (quietMediaQuery), so a run's detail takes the list's place.
    it("keeps each project tab's text while another tab is shown, and while a run is shown in its place", async () => {
      await openOnRuns();
      type("key002");
      await openProject("~/other");
      expect(filterField()).toHaveValue("");
      type("elsewhere");
      fireEvent.click(projectTab("proj"));
      expect(filterField()).toHaveValue("key002");
      expect(groups()).toEqual([["Needs you · 1", ["2"]]]);
      fireEvent.click(projectTab("other"));
      expect(filterField()).toHaveValue("elsewhere");
      fireEvent.click(projectTab("proj"));
      fireEvent.click(runButton("20261024-150000-000002"));
      expect(screen.queryByRole("searchbox", { name: "Filter runs" })).not.toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
      expect(filterField()).toHaveValue("key002");
    });
  });

  it("opens another project in a tab of its own and remembers it", async () => {
    const { fetch, source } = await openApp();
    const served = fetch.getMockImplementation();
    if (!served) {
      throw new Error("stubServer's fetch has no implementation");
    }
    // The server's answer on the new project, held until the test lets it through.
    let answer = () => {};
    const answered = new Promise<void>((resolve) => (answer = resolve));
    fetch.mockImplementation(async (url: string, init?: RequestInit) => {
      if (new URL(url).searchParams.get("cwd") === "/home/me/other") {
        await answered;
      }
      return served(url, init);
    });
    await openProject(" ~/other ");
    expect(source.closed).toBe(false);
    expect(projectTab("other")).toHaveAttribute("aria-selected", "true");
    expect(projectTab("proj")).toHaveAttribute("aria-selected", "false");
    const url = new URL(FakeEventSource.last.url);
    expect(url.searchParams.get("cwd")).toBe("/home/me/other");
    // Saved only once the server has read it.
    expect(localStorage.getItem("orchestrator.project")).toBeNull();
    answer();
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem("orchestrator.project") ?? "null")).toEqual({ cwd: "/home/me/other" }),
    );
  });

  it("closes the project form as a project opens from it, and loads that project's runs", async () => {
    await openApp();
    expect(projectTab("proj")).toHaveAttribute("title", "/home/me/proj");
    await openProject("~/other");
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/other");
    expect(projectTab("other")).toHaveAttribute("title", "/home/me/other");
  });

  it("shows why the server refused a project folder, without retrying, and does not remember it", async () => {
    const { fetch } = await openApp();
    const served = fetch.getMockImplementation();
    if (!served) {
      throw new Error("stubServer's fetch has no implementation");
    }
    const refused = "sh: 1: cd: can't cd to /no/such/folder";
    fetch.mockImplementation(async (url: string, init?: RequestInit) =>
      new URL(url).pathname === "/runs"
        ? new Response(JSON.stringify({ error: refused }), { status: 502 })
        : served(url, init),
    );
    await openProject("/no/such/folder");
    const source = FakeEventSource.last;
    source.readyState = FakeEventSource.CLOSED;
    act(() => source.emit("error"));

    expect(await screen.findByText(`${refused}; open the project again to retry`)).toHaveClass("problem");
    expect(screen.queryByText(/retrying/)).toBeNull();
    expect(screen.getByRole("button", { name: "New run…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Clean up runs…" })).toBeDisabled();
    expect(localStorage.getItem("orchestrator.project")).toBeNull();
  });

  it("forgets a saved project the server now refuses, so the next start does not reopen it", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "/gone" }));
    const fetch = stubServer({});
    const served = fetch.getMockImplementation();
    if (!served) {
      throw new Error("stubServer's fetch has no implementation");
    }
    fetch.mockImplementation(async (url: string, init?: RequestInit) =>
      new URL(url).pathname === "/runs"
        ? new Response(JSON.stringify({ error: "can't cd to /gone" }), { status: 502 })
        : served(url, init),
    );
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(localStorage.getItem("orchestrator.project")).toBeNull());
  });

  it("keeps a saved project the server can read", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "/home/me/proj" }));
    const { fetch } = await openApp();
    await waitFor(() => expect(fetch.mock.calls.some(([url]) => new URL(url).pathname === "/runs")).toBe(true));
    expect(JSON.parse(localStorage.getItem("orchestrator.project") ?? "null")).toEqual({ cwd: "/home/me/proj" });
  });

  it("says it is retrying while a dropped stream reconnects, and enables its actions again once it has", async () => {
    const { source } = await openApp();
    act(() => source.emit("open"));
    act(() => source.emit("error"));
    expect(screen.getByText("lost the connection to the orchestrator; retrying")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New run…" })).toBeDisabled();

    act(() => source.emit("open"));
    expect(screen.queryByText(/retrying/)).toBeNull();
    expect(screen.getByRole("button", { name: "New run…" })).toBeEnabled();
  });

  it("clears a refused stream's problem as soon as the project is opened again, before the new stream opens", async () => {
    const { source } = await openApp();
    source.readyState = FakeEventSource.CLOSED;
    act(() => source.emit("error"));
    expect(await screen.findByText(/open the project again to retry$/)).toBeInTheDocument();

    await openProject("~/proj");
    expect(FakeEventSource.last).not.toBe(source);
    expect(screen.queryByText(/open the project again to retry$/)).toBeNull();
    expect(screen.getByRole("button", { name: "New run…" })).toBeEnabled();
  });

  it("drops, at a problem of a project opened again, the runs its new stream has not told of, not the closed one's", async () => {
    const { source } = await openApp();
    const running = recordThrough(RUN, "the spec was written and the build started");
    act(() => source.emit("open"));
    act(() => source.emit("record", { run: RUN, record: running }));

    await openProject("~/proj");
    act(() => FakeEventSource.last.emit("problem", { error: "ssh: connection refused" }));
    expect(listed(RUN)).toBeNull();
  });

  it("opens a project saved with a machine here, saying once that machines are the command line's", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "~/remote", machine: "devbox" }));
    await openApp();
    const url = new URL(FakeEventSource.last.url);
    expect(url.searchParams.get("cwd")).toBe("/home/me/remote");
    expect(url.searchParams.has("machine")).toBe(false);
    const note = screen.getByText(/^This project was opened on the machine devbox/);
    expect(note).toHaveTextContent("opens /home/me/remote here");
    expect(note).toHaveTextContent("octoflow run --machine devbox");
    expect(JSON.parse(localStorage.getItem("orchestrator.project") ?? "")).toEqual({ cwd: "/home/me/remote" });
    fireEvent.click(within(note).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText(/^This project was opened on the machine/)).not.toBeInTheDocument();
  });

  it("drops the note of a project saved with a machine once another project opens", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "~/remote", machine: "devbox" }));
    await openApp();
    expect(screen.getByText(/^This project was opened on the machine devbox/)).toBeInTheDocument();
    await openProject("~/other");
    expect(screen.queryByText(/^This project was opened on the machine/)).not.toBeInTheDocument();
  });

  it("asks for a project when the orchestrator belongs to no checkout, with the focus on Open a project…", async () => {
    stubServer({});
    render(<App connect={() => Promise.resolve({ ...CONNECTION, project: null })} appWindow={new FakeWindow()} />);
    expect(await screen.findByText("Open a project folder to see its runs.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open a project…" })).toHaveFocus();
    expect(FakeEventSource.opened).toHaveLength(0);
    await openProject("~/proj");
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/proj");
  });

  it("says why the orchestrator could not start", async () => {
    render(<App connect={() => Promise.reject(new Error("sidecar: not found"))} appWindow={new FakeWindow()} />);
    expect(await screen.findByText(/Could not start the orchestrator: Error: sidecar: not found/)).toBeInTheDocument();
  });
});

describe("the project tabs", () => {
  /** The tabs' names, in the strip's order. */
  const tabNames = () => screen.getAllByRole("tab").map((tab) => tab.querySelector(".tab-name")?.textContent);

  /** stubServer, with /runs refusing the folders in refused as a folder it cannot open. */
  function stubRefusing(...refused: string[]) {
    const fetch = stubServer({});
    const served = fetch.getMockImplementation();
    if (!served) {
      throw new Error("stubServer's fetch has no implementation");
    }
    fetch.mockImplementation(async (url: string, init?: RequestInit) => {
      const { pathname, searchParams } = new URL(url);
      return pathname === "/runs" && refused.includes(searchParams.get("cwd") ?? "")
        ? new Response(JSON.stringify({ error: "can't cd" }), { status: 502 })
        : served(url, init);
    });
    return fetch;
  }

  it("keeps every open project's stream, and marks a tab with how many of its open runs need the user", async () => {
    const { source } = await openApp();
    await openProject("~/other");
    expect(FakeEventSource.opened).toHaveLength(2);
    expect(source.closed).toBe(false);
    const running = recordThrough(RUN, "the spec was written and the build started");

    act(() => source.emit("record", { run: RUN, record: { ...running, health: null, condition: "failed", error: "cargo test failed" } }));
    expect(projectTab("proj")).toHaveAccessibleName("proj 1 run needs you");
    expect(projectTab("other")).toHaveAccessibleName("other");

    act(() => source.emit("record", { run: DONE, record: { ...running, id: DONE, waiting: { reason: "blocked", detail: null } } }));
    expect(projectTab("proj")).toHaveAccessibleName("proj 2 runs need you");
    act(() => source.emit("record", { run: DONE, record: { ...running, id: DONE, closed: true, waiting: { reason: "blocked", detail: null } } }));
    act(() => source.emit("record", { run: RUN, record: running }));
    expect(projectTab("proj")).toHaveAccessibleName("proj");
  });

  it("keeps a tab's chosen run while another tab is shown", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(runButton(RUN));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBeInTheDocument();
    await openProject("~/other");
    expect(screen.queryByRole("region", { name: "run c0ffee" })).not.toBeInTheDocument();
    fireEvent.click(projectTab("proj"));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBeInTheDocument();
  });

  it("reads a file whose read failed again as its project's tab is shown again", async () => {
    const files: Record<string, string> = {};
    const { source } = await openApp(files);
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(runButton(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(await within(detail).findByText(/no file spec\.md/)).toBeInTheDocument();
    await openProject("~/other");
    files["spec.md"] = SPEC;
    fireEvent.click(projectTab("proj"));
    expect(await within(detail).findByRole("heading", { name: "Add a token-bucket rate limiter" })).toBeInTheDocument();
  });

  it("reads no open log while its project's tab is hidden, and reads the version that came meanwhile once it is shown", async () => {
    const files = { "spec.md": SPEC, "run.log": "started\n" };
    const { fetch, source } = await openApp(files);
    await openProject("~/other");
    fireEvent.click(projectTab("proj"));
    act(() => source.replay("the spec was written and the build started"));
    const log = (size: number) => ({ run: RUN, files: [{ name: "spec.md", mtime: 1, size: 7 }, { name: "run.log", mtime: 2, size }] });
    act(() => source.emit("files", log(8)));
    fireEvent.click(runButton(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    fireEvent.click(within(detail).getByText("The orchestrator's files (1)"));
    fireEvent.click(within(detail).getByRole("button", { name: /run\.log/ }));
    expect(await within(detail).findByText("started")).toBeInTheDocument();
    vi.useFakeTimers();
    const reads = () => fetch.mock.calls.filter(([url]) => new URL(url as string).searchParams.get("name") === "run.log").length;
    const before = reads();

    fireEvent.click(projectTab("other"));
    files["run.log"] = "started\nresumed\n";
    act(() => source.emit("files", log(16)));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(reads()).toBe(before);

    fireEvent.click(projectTab("proj"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(reads()).toBe(before + 1);
    expect(within(detail).getByText(/resumed/)).toBeInTheDocument();
  });

  it("goes to the tab of a project already open, typed with ~ or a trailing /, opening its stream again, rather than opening another", async () => {
    const { source } = await openApp();
    await openProject("~/other");
    await openProject("~/proj");
    expect(tabNames()).toEqual(["proj", "other"]);
    expect(projectTab("proj")).toHaveAttribute("aria-selected", "true");
    expect(source.closed).toBe(true);
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/proj");
    await openProject("/home/me/other/");
    expect(tabNames()).toEqual(["proj", "other"]);
    expect(projectTab("other")).toHaveAttribute("aria-selected", "true");
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/other/");
  });

  it("names two tabs whose folders share a name by their parent folders too", async () => {
    stubServer({});
    render(<App connect={() => Promise.resolve({ ...CONNECTION, project: "~/a/app" })} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    await openProject("~/b/app");
    await openProject("~/other");
    expect(tabNames()).toEqual(["a/app", "b/app", "other"]);
  });

  it("closes a tab on its × without asking, its runs left running, the tab after it shown; the last one closed leaves a word on opening one", async () => {
    const { fetch, source } = await openApp();
    await openProject("~/other");
    await openProject("~/third");
    fireEvent.click(projectTab("other"));
    const other = FakeEventSource.opened[1];

    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/other" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(tabNames()).toEqual(["proj", "third"]);
    expect(projectTab("third")).toHaveAttribute("aria-selected", "true");
    expect(other?.closed).toBe(true);

    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/third" }));
    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/proj" }));
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
    expect(source.closed).toBe(true);
    expect(screen.getByText("Open a project folder to see its runs.")).toBeInTheDocument();
    expect(fetch.mock.calls.some(([, init]) => (init as RequestInit | undefined)?.method === "POST")).toBe(false);
    await openProject("~/again");
    expect(tabNames()).toEqual(["again"]);
  });

  it("has only its tabs in the tablist, each × laid over its tab's right edge from outside it, where the tabs are now", async () => {
    await openApp();
    await openProject("~/other");
    // jsdom lays nothing out: the strip starts 10 px in, each tab is placed by its name, 100.5 px wide, at a left that
    // a change of the tabs' size moves, as the observer each closable Tabs keeps reports.
    let shift = 0;
    const box = (el: Element) => {
      const at = el.getAttribute("role") === "tab" ? ["proj", "other"].indexOf(el.querySelector(".tab-name")?.textContent ?? "") : -1;
      if (el.classList.contains("tab-strip")) return new DOMRect(10, 0, 600, 40);
      return at < 0 ? new DOMRect() : new DOMRect(10 + shift + at * 150, 4, 100.5, 30);
    };
    // What the live observer watches, and what it calls as one of them resizes.
    let observed: Element[] = [];
    let resized = () => {};
    vi.stubGlobal(
      "ResizeObserver",
      class {
        constructor(callback: () => void) {
          resized = callback;
          observed = [];
        }
        observe(el: Element) {
          observed.push(el);
        }
        disconnect() {}
      },
    );
    const rects = vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      return box(this);
    });
    try {
      // Opening a third project subscribes a fresh observer, with the stub in place.
      await openProject("~/third");
      const tablist = screen.getByRole("tablist");
      expect([...tablist.children].map((child) => child.getAttribute("role"))).toEqual(["tab", "tab", "tab"]);
      const closeOther = screen.getByRole("button", { name: "Close /home/me/other" });
      expect(tablist).not.toContainElement(closeOther);
      expect(closeOther.style).toMatchObject({ left: "250.5px", top: "4px", height: "30px" });
      expect(observed).toEqual(screen.getAllByRole("tab"));

      shift = 20;
      act(() => resized());
      expect(closeOther.style.left).toBe("270.5px");
      expect(screen.getByRole("button", { name: "Close /home/me/proj" }).style.left).toBe("120.5px");
    } finally {
      rects.mockRestore();
    }
  });

  it("has its tabs as the tabs pattern has them, Delete or Backspace closing the focused one and giving the focus to the tab shown next, or with none left to Open a project…", async () => {
    await openApp();
    await openProject("~/other");
    act(() => projectTab("other").focus());
    fireEvent.keyDown(projectTab("other"), { key: "ArrowRight" });
    expect(projectTab("proj")).toHaveFocus();
    expect(projectTab("proj")).toHaveAttribute("aria-selected", "true");
    expect(projectTab("other")).toHaveAttribute("tabindex", "-1");

    const otherClose = screen.getByRole("button", { name: "Close /home/me/other" });
    fireEvent.keyDown(projectTab("proj"), { key: "Delete" });
    expect(tabNames()).toEqual(["other"]);
    expect(projectTab("other")).toHaveFocus();
    expect(screen.getByRole("tabpanel", { name: "other" })).toBeVisible();
    // The tab after the closed one keeps its buttons rather than being drawn anew.
    expect(screen.getByRole("button", { name: "Close /home/me/other" })).toBe(otherClose);

    fireEvent.keyDown(projectTab("other"), { key: "Backspace" });
    expect(screen.queryByRole("tab")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Open a project…" })).toHaveFocus();
  });

  it("reopens the tabs open at the last start, the one shown then shown, and drops one the server now refuses", async () => {
    localStorage.setItem(
      "orchestrator.projects",
      JSON.stringify({ projects: [{ cwd: "/home/me/a" }, { cwd: "/gone" }, { cwd: "/home/me/b" }], active: "/home/me/b" }),
    );
    stubRefusing("/gone");
    const { unmount } = render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(3));
    expect(tabNames()).toEqual(["a", "gone", "b"]);
    expect(projectTab("b")).toHaveAttribute("aria-selected", "true");
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem("orchestrator.projects") ?? "null")).toEqual({
        projects: [{ cwd: "/home/me/a" }, { cwd: "/home/me/b" }],
        active: "/home/me/b",
      }),
    );
    // For an app before project tabs.
    expect(JSON.parse(localStorage.getItem("orchestrator.project") ?? "null")).toEqual({ cwd: "/home/me/b" });

    unmount();
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(5));
    expect(tabNames()).toEqual(["a", "b"]);
    expect(projectTab("b")).toHaveAttribute("aria-selected", "true");
  });

  it("opens the one project an app before project tabs saved as the one tab, and saves it as a tab", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "/home/me/old" }));
    await openApp();
    expect(tabNames()).toEqual(["old"]);
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem("orchestrator.projects") ?? "null")).toEqual({
        projects: [{ cwd: "/home/me/old" }],
        active: "/home/me/old",
      }),
    );
  });

  it("reopens a saved folder from ~ by the home directory, as one tab with the same folder saved by its full path", async () => {
    localStorage.setItem(
      "orchestrator.projects",
      JSON.stringify({ projects: [{ cwd: "~/a" }, { cwd: "/home/me/a/" }, { cwd: "~/b" }], active: "~/b" }),
    );
    stubServer({});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(2));
    expect(FakeEventSource.opened.map((source) => new URL(source.url).searchParams.get("cwd"))).toEqual([
      "/home/me/a",
      "/home/me/b",
    ]);
    expect(tabNames()).toEqual(["a", "b"]);
    expect(projectTab("b")).toHaveAttribute("aria-selected", "true");
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem("orchestrator.projects") ?? "null")).toEqual({
        projects: [{ cwd: "/home/me/a" }, { cwd: "/home/me/b" }],
        active: "/home/me/b",
      }),
    );

    await openProject("~/a");
    expect(tabNames()).toEqual(["a", "b"]);
    expect(projectTab("a")).toHaveAttribute("aria-selected", "true");
  });

  it("reopens the one project an app before project tabs saved from ~ by the home directory", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "~/old" }));
    await openApp();
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/old");
    expect(projectTab("old")).toHaveAttribute("title", "/home/me/old");
  });

  it("reopens a saved folder from ~ as saved when the home directory cannot be told", async () => {
    homeDir.mockRejectedValueOnce(new Error("no home"));
    localStorage.setItem("orchestrator.projects", JSON.stringify({ projects: [{ cwd: "~/a" }], active: "~/a" }));
    await openApp();
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("~/a");
    expect(tabNames()).toEqual(["a"]);
  });

  it("does not reopen a relative folder an older app saved, saying which, and forgets it", async () => {
    localStorage.setItem(
      "orchestrator.projects",
      JSON.stringify({ projects: [{ cwd: "proj" }, { cwd: "/home/me/a" }, { cwd: "sub/x" }], active: "proj" }),
    );
    await openApp();
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/a");
    expect(tabNames()).toEqual(["a"]);
    const note = screen.getByText(/^An older app saved the project folders "proj", "sub\/x" without \/ or ~\/ in front/);
    await waitFor(() =>
      expect(JSON.parse(localStorage.getItem("orchestrator.projects") ?? "null")).toEqual({
        projects: [{ cwd: "/home/me/a" }],
        active: "/home/me/a",
      }),
    );
    fireEvent.click(within(note).getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByText(/^An older app saved/)).not.toBeInTheDocument();
  });

  it("opens the checkout's project in place of the one relative folder an app before project tabs saved, saying so", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "remote", machine: "devbox" }));
    await openApp();
    expect(new URL(FakeEventSource.last.url).searchParams.get("cwd")).toBe("/home/me/proj");
    expect(screen.getByText(/^An older app saved the project folder "remote" without/)).toBeInTheDocument();
    expect(screen.queryByText(/^This project was opened on the machine/)).not.toBeInTheDocument();
    await openProject("~/other");
    expect(screen.queryByText(/^An older app saved/)).not.toBeInTheDocument();
  });

  it("forgets every project once none is open", async () => {
    localStorage.setItem("orchestrator.project", JSON.stringify({ cwd: "/home/me/old" }));
    await openApp();
    await waitFor(() => expect(localStorage.getItem("orchestrator.projects")).not.toBeNull());
    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/old" }));
    expect(localStorage.getItem("orchestrator.projects")).toBeNull();
    expect(localStorage.getItem("orchestrator.project")).toBeNull();
  });
});

describe("the run detail", () => {
  // The recorded batch after which both runs are listed, RUN building.
  const BUILDING = "the spec was written and the build started";

  it("opens from its run's button, takes the focus to its first control, and gives it back to that button", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    expect(screen.getByRole("button", { name: "New run…" })).toHaveFocus();
    // A native button with no tabindex of its own is in the Tab order, and Enter on it clicks it; jsdom simulates
    // neither, so the test checks what they rest on.
    const open = runButton(RUN);
    expect([open.tagName, open.tabIndex, open.getAttribute("title")]).toEqual(["BUTTON", 0, RUN]);
    fireEvent.click(open);
    const back = screen.getByRole("button", { name: "‹ Runs" });
    expect(back).toHaveFocus();
    fireEvent.click(back);
    expect(runButton(RUN)).toHaveFocus();
  });

  it("gives the focus back to its run's button only as it closes, not when the list shows again later", async () => {
    const { source } = await openApp();
    act(() => source.replay(BUILDING));
    // Every run closed, so that choosing Open takes the list away.
    const ids = [...document.querySelectorAll<HTMLElement>("li.run-row")].map((li) => li.dataset.run ?? "");
    act(() => ids.forEach((id) => source.emit("record", { run: id, record: { ...recordThrough(id, BUILDING), closed: "workspace closed" } })));
    fireEvent.click(closedToggle(ids.length));
    fireEvent.click(runButton(RUN));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(runButton(RUN)).toHaveFocus();
    const closed = closedToggle(ids.length);
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(document.querySelector(".run-list")).toBeNull();
    act(() => closed.focus());
    fireEvent.click(closed);
    expect(closed).toHaveFocus();
  });

  it("leaves the focus on New run… as it closes when the overview does not list its run", async () => {
    const { source } = await openApp();
    act(() => source.replay(BUILDING));
    fireEvent.click(runButton(RUN));
    act(() => source.emit("record", { run: RUN, record: { ...recordThrough(RUN, BUILDING), closed: "workspace closed" } }));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(listed(RUN)).toBeNull();
    expect(screen.getByRole("button", { name: "New run…" })).toHaveFocus();
  });

  it("gives the focus to the overview's first enabled control as it closes when the overview does not list its run and New run… is disabled", async () => {
    const { source } = await openApp();
    act(() => source.replay(BUILDING));
    fireEvent.click(runButton(RUN));
    act(() => source.emit("record", { run: RUN, record: { ...recordThrough(RUN, BUILDING), closed: "workspace closed" } }));
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(listed(RUN)).toBeNull();
    expect(screen.getByRole("button", { name: "New run…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Clean up runs…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Open" })).toHaveFocus();
  });

  it("renders the newest handoff file as Markdown, without its raw HTML", async () => {
    const { fetch, source } = await openApp({ "spec.md": SPEC });
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(row(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(stations(detail)).toEqual([["spec", "done"], ["build", "current"], ["review", "todo"], ["publish", "todo"]]);
    expect(await within(detail).findByRole("heading", { name: "Add a token-bucket rate limiter" })).toBeInTheDocument();
    expect(within(detail).getByText("10").tagName).toBe("STRONG");
    expect(within(detail).getByRole("cell", { name: "20" })).toBeInTheDocument();
    expect(detail.querySelector("article script, article b")).toBeNull();
    expect(within(detail).queryByText(/alert/)).not.toBeInTheDocument();
    const calls = fetch.mock.calls as unknown as [string, RequestInit][];
    const [url, init] = calls.find(([u]) => new URL(u).pathname === "/file") ?? ["", {}];
    expect(new URL(url).searchParams.get("name")).toBe("spec.md");
    expect(new URL(url).searchParams.get("run")).toBe(RUN);
    expect(init.headers).toEqual({ Authorization: "Bearer s3cret" });
  });

  it("lists new files as they appear and renders the chosen one again when it changes", async () => {
    const files = { "spec.md": SPEC, "build-1.blocked-1.md": "BLOCKED: per client?\n", "build-1.md": "# Build 1\n" };
    const { fetch, source } = await openApp(files);
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(row(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    const names = () => within(within(detail).getByRole("list", { name: "handoff files" })).getAllByRole("button").map((b) => b.firstChild?.textContent);
    expect(names()).toEqual(["spec.md"]);
    await within(detail).findByRole("heading", { name: "Add a token-bucket rate limiter" });
    const spec = within(detail).getByRole("button", { name: /^spec\.md, changed / });
    expect(spec).toHaveAttribute("aria-current", "true");
    fireEvent.click(spec);

    act(() => source.replay("the build was reported and the review started"));
    expect(names()).toEqual(["spec.md", "build-1.blocked-1.md", "build-1.md"]);
    expect(stations(detail)).toEqual([["spec", "done"], ["build", "done"], ["review", "current"], ["publish", "todo"]]);
    // The chosen file stays, and is not fetched again while it is unchanged.
    expect(within(detail).getByRole("heading", { name: "Add a token-bucket rate limiter" })).toBeInTheDocument();
    const fetches = fetch.mock.calls.length;

    files["spec.md"] = "# Add a token-bucket rate limiter\n\n- **20** requests a second\n";
    act(() => source.replayOne("the spec was edited"));
    // The old text stays on show until the new arrives, and has a "20" of its own in its table.
    expect(await within(detail).findByText("20", { selector: "strong" })).toBeInTheDocument();
    expect(fetch.mock.calls.length).toBe(fetches + 1);

    fireEvent.click(within(detail).getByRole("button", { name: /build-1\.md/ }));
    expect(await within(detail).findByRole("heading", { name: "Build 1" })).toBeInTheDocument();
  });

  it("opens on the newest file for the human, the orchestrator's files listed apart and shown as plain text", async () => {
    const files = {
      "spec.md": SPEC,
      "build-1.md": "# Build 1\n",
      "build.events.jsonl": '{"seq":1}\n{"seq":2}\n',
      "run.log": "started\nresumed\n",
    };
    const { source } = await openApp(files);
    act(() => source.replay("the spec was written and the build started"));
    const at = (minute: number) => 1_792_850_400 + 60 * minute;
    act(() =>
      source.emit("files", {
        run: RUN,
        files: [
          { name: "design.txt", mtime: at(0), size: 5 },
          { name: "spec.md", mtime: at(1), size: 7 },
          { name: "build-1.md", mtime: at(2), size: 10 },
          { name: "run.log", mtime: at(3), size: 15 },
          { name: "leaks-publish.json", mtime: at(3), size: 2 },
          { name: "build.events.jsonl", mtime: at(4), size: 20 },
          { name: "build.acp.group", mtime: at(4), size: 4 },
        ],
      }),
    );
    fireEvent.click(row(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(await within(detail).findByRole("heading", { name: "Build 1" })).toBeInTheDocument();
    const names = (label: string) => within(within(detail).getByRole("list", { name: label })).getAllByRole("button").map((b) => b.firstChild?.textContent);
    // A handoff file a workflow names other than *.md is the human's too.
    expect(names("handoff files")).toEqual(["design.txt", "spec.md", "build-1.md"]);
    expect(names("the orchestrator's files")).toEqual(["run.log", "leaks-publish.json", "build.events.jsonl", "build.acp.group"]);

    fireEvent.click(within(detail).getByText("The orchestrator's files (4)"));
    fireEvent.click(within(detail).getByRole("button", { name: /run\.log/ }));
    const log = await within(detail).findByText(/started/);
    expect(log.tagName).toBe("PRE");
    expect(log.textContent).toBe("started\nresumed\n");
  });

  it("opens on no file while the run has no handoff file", async () => {
    const { source } = await openApp({});
    act(() => source.replay("the spec was written and the build started"));
    act(() => source.emit("files", { run: RUN, files: [{ name: "spec.events.jsonl", mtime: 1_792_850_400, size: 9 }] }));
    fireEvent.click(row(RUN));
    expect(screen.getByText("No handoff file yet.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "handoff files" })).not.toBeInTheDocument();
  });

  it("opens on a role's report of what it waits on, written after its handoff files", async () => {
    const { source } = await openApp({ "spec.md": SPEC, "spec.waiting": "Which limit, per client or per key?\n" });
    act(() => source.replay("the spec was written and the build started"));
    const files = [
      { name: "spec.md", mtime: 1_792_850_400, size: 7 },
      { name: "spec.waiting", mtime: 1_792_850_460, size: 36 },
      { name: "spec.events.jsonl", mtime: 1_792_850_470, size: 9 },
    ];
    act(() => source.emit("files", { run: RUN, files }));
    fireEvent.click(row(RUN));
    const report = await screen.findByText(/Which limit/);
    expect(report.tagName).toBe("PRE");
  });

  it("says when a file cannot be read", async () => {
    const { source } = await openApp({});
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(row(RUN));
    expect(await screen.findByText("no file spec.md")).toBeInTheDocument();
  });

  it("goes back to the overview", async () => {
    const { source } = await openApp({ "spec.md": SPEC });
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(row(RUN));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(row(RUN)).toBeInTheDocument();
  });

  it("goes back to the overview when its run is deleted", async () => {
    const { source } = await openApp({ "review-1.md": "VERDICT: APPROVE\n" });
    act(() => source.replay("the stream opened"));
    fireEvent.click(row(DONE));
    expect(screen.getByRole("region", { name: "run beef00" })).toBeInTheDocument();
    act(() => source.replay("the finished run was deleted"));
    expect(screen.queryByRole("region", { name: "run beef00" })).not.toBeInTheDocument();
  });

  it("opens a run's pull request outside the app, from the overview without selecting the run, also by a click on why it could not, and from its detail", async () => {
    invoke.mockReset().mockResolvedValue(undefined);
    const { source } = await openApp({ "review-1.md": "VERDICT: APPROVE\n" });
    act(() => source.replay("the stream opened"));
    const target = { page: "https://github.com/parity/project/pull/1" };
    fireEvent.click(within(row(DONE)).getByRole("button", { name: "#1" }));
    expect(invoke).toHaveBeenLastCalledWith("open_outside", { target });
    expect(screen.queryByRole("region", { name: "run beef00" })).not.toBeInTheDocument();
    invoke.mockRejectedValueOnce("no browser");
    const overviewLink = within(row(DONE)).getByRole("button", { name: "#1" });
    await act(async () => fireEvent.click(overviewLink));
    const failure = within(row(DONE)).getByRole("alert");
    expect(failure).toHaveTextContent(/^Could not open it: no browser$/);
    expect(failure.closest(".outside-link")).toBe(overviewLink.closest(".outside-link"));
    fireEvent.click(failure);
    expect(screen.queryByRole("region", { name: "run beef00" })).not.toBeInTheDocument();
    fireEvent.click(row(DONE));
    const detail = screen.getByRole("region", { name: "run beef00" });
    const link = within(detail).getByRole("button", { name: "#1" });
    expect(link).toHaveAttribute("title", target.page);
    expect(link.closest("p")).toHaveTextContent(/^Pull request #1$/);
    fireEvent.click(link);
    // The app's own start asks the shell for an update too (UpdateBanner).
    expect(invoke.mock.calls.filter(([command]) => command === "open_outside")).toHaveLength(3);
    expect(invoke).toHaveBeenLastCalledWith("open_outside", { target });
  });
});

describe("the pull requests' states", () => {
  const CHECKED = "2026-12-16T10:04:00+00:00";

  /** openApp, its server's /pr-states answering states. */
  async function openWithStates(states: Record<string, unknown>) {
    const fetch = stubServer({});
    const served = fetch.getMockImplementation();
    if (!served) {
      throw new Error("stubServer's fetch has no implementation");
    }
    fetch.mockImplementation(async (url: string, init?: RequestInit) =>
      new URL(url).pathname === "/pr-states" ? new Response(JSON.stringify(states)) : served(url, init),
    );
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    return { fetch, source: FakeEventSource.last };
  }

  /** The cwd of each /pr-states fetch asked, in order. */
  function prStatesAsked(fetch: ReturnType<typeof stubServer>): (string | null)[] {
    const urls = fetch.mock.calls.map(([url]) => new URL(url));
    return urls.filter((url) => url.pathname === "/pr-states").map((url) => url.searchParams.get("cwd"));
  }

  it("badges a run's pull request in the list and in its detail", async () => {
    const { source } = await openWithStates({ [DONE]: { state: "MERGED", draft: false, checked_at: CHECKED } });
    act(() => source.replay("the stream opened"));
    const badge = await within(row(DONE)).findByText("Merged");
    expect(badge).toHaveAttribute("title", `Checked ${new Date(CHECKED).toLocaleString()}`);
    fireEvent.click(row(DONE));
    const detail = screen.getByRole("region", { name: "run beef00" });
    expect(within(detail).getByText("Merged")).toHaveClass("pr-badge");
  });

  it("asks while the list shows, not while a narrow window's run detail or another tab hides it, and as it shows again", async () => {
    const { fetch, source } = await openWithStates({});
    await waitFor(() => expect(prStatesAsked(fetch)).toHaveLength(1));
    const [proj] = prStatesAsked(fetch);
    const asksOf = (cwd: string | null | undefined) => prStatesAsked(fetch).filter((asked) => asked === cwd).length;
    act(() => source.replay("the stream opened"));

    fireEvent.click(row(DONE));
    expect(screen.getByRole("region", { name: "run beef00" })).toBeInTheDocument();
    await act(async () => {});
    expect(asksOf(proj)).toBe(1);
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    await waitFor(() => expect(asksOf(proj)).toBe(2));

    await openProject("~/other");
    await waitFor(() => expect(asksOf("/home/me/other")).toBe(1));
    expect(asksOf(proj)).toBe(2);
    fireEvent.click(projectTab("proj"));
    await waitFor(() => expect(asksOf(proj)).toBe(3));
    expect(asksOf("/home/me/other")).toBe(1);
  });
});

// The tests' matchMedia (setup.ts) matches no width, so every other test sees the narrow layout, the list and the
// detail in turn.
describe("the runs and the chosen run side by side", () => {
  // The window's width, as the layout's query sees it: 1000 px or more until a test narrows it.
  let wide = fakeMediaQuery(true);
  beforeEach(() => {
    wide = fakeMediaQuery(true);
    vi.stubGlobal("matchMedia", (query: string) => (query === "(min-width: 1000px)" ? wide : quietMediaQuery(query)));
  });

  /** The detail pane's run, by the key its heading shows; null while the pane is empty. */
  const shownKey = () => document.querySelector(".run-pane .detail h2")?.textContent ?? null;

  it("shows, with no run chosen, the logo and New run… beside the list", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    const pane = document.querySelector<HTMLElement>(".run-pane");
    expect(pane).not.toBeNull();
    const empty = within(pane as HTMLElement);
    expect(empty.getByText("Pick a run on the left, or start one.")).toBeInTheDocument();
    expect(pane?.querySelector('img[src="/logo.svg"]')).toHaveAttribute("alt", "");
    fireEvent.click(empty.getByRole("button", { name: "New run…" }));
    expect(screen.getByRole("dialog", { name: "New run" })).toBeInTheDocument();
  });

  it("swaps the detail as another run is chosen, keeping the list, marking the chosen run and offering no ‹ Runs", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(runButton(RUN));
    expect(shownKey()).toBe("c0ffee");
    expect(runButton(RUN)).toHaveAttribute("aria-current", "true");

    fireEvent.click(runButton(DONE));
    expect(shownKey()).toBe("beef00");
    expect(runButton(DONE)).toHaveAttribute("aria-current", "true");
    expect(runButton(RUN)).not.toHaveAttribute("aria-current");
    expect(row(RUN)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "‹ Runs" })).not.toBeInTheDocument();
  });

  it("empties the pane when the stream drops the chosen run, and gives the focus it had to the list's New run…", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    fireEvent.click(runButton(RUN));
    screen.getByRole("tab", { name: /^Handoff files/ }).focus();

    act(() => source.emit("open"));
    act(() => source.replayOne("the stream opened"));
    expect(shownKey()).toBeNull();
    expect(screen.getByText("Pick a run on the left, or start one.")).toBeInTheDocument();
    const runsActions = document.querySelector<HTMLElement>(".run-column .runs-actions");
    expect(within(runsActions as HTMLElement).getByRole("button", { name: "New run…" })).toHaveFocus();
  });

  it("gives the focus the pane's New run… had to the list's first enabled control when a problem disables it", async () => {
    const { source } = await openApp();
    const pane = document.querySelector(".run-pane") as HTMLElement;
    act(() => within(pane).getByRole("button", { name: "New run…" }).focus());
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(within(pane).getByRole("button", { name: "New run…" })).toBeDisabled();
    const runsActions = document.querySelector(".run-column .runs-actions") as HTMLElement;
    expect(within(runsActions.parentElement as HTMLElement).getByRole("button", { name: "Open" })).toHaveFocus();
  });

  it("gives the focus the pane's Stop waiting had to the list's first enabled control as it goes", async () => {
    stubServer({}, {}, {}, { runStatus: 202, runBody: { run: RUN, listed: false } });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    fireEvent.click(screen.getAllByRole("button", { name: "New run…" })[0] as HTMLElement);
    const form = await screen.findByRole("dialog", { name: "New run" });
    await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const pane = document.querySelector(".run-pane") as HTMLElement;
    const stop = await within(pane).findByRole("button", { name: "Stop waiting" });
    act(() => stop.focus());
    fireEvent.click(stop);
    expect(stop).not.toBeInTheDocument();
    const runsActions = document.querySelector(".run-column .runs-actions") as HTMLElement;
    expect(within(runsActions).getByRole("button", { name: "New run…" })).toHaveFocus();
  });

  it("leaves the focus on the pane's Resume, busy and so disabled, when a problem arrives", async () => {
    const resume: FakeResume = { held: new Promise(() => {}) };
    stubServer({}, {}, {}, {}, {}, {}, {}, resume);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, backend: "acp", resumable: true, condition: "failed", error: "interrupted" } }));
    fireEvent.click(runButton(DONE));
    const resumeButton = screen.getByRole("button", { name: "Resume" });
    act(() => resumeButton.focus());
    fireEvent.click(resumeButton);
    expect(await screen.findByRole("button", { name: "Resuming…" })).toBeDisabled();

    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(screen.getByRole("button", { name: "Resuming…" })).toHaveFocus();
  });

  it("gives the focus the pane had to the list's first enabled control when a problem drops the chosen run and disables New run…", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    fireEvent.click(runButton(RUN));
    screen.getByRole("tab", { name: /^Handoff files/ }).focus();

    act(() => source.emit("open"));
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(shownKey()).toBeNull();
    const runsActions = document.querySelector<HTMLElement>(".run-column .runs-actions") as HTMLElement;
    expect(within(runsActions).getByRole("button", { name: "New run…" })).toBeDisabled();
    expect(within(runsActions.parentElement as HTMLElement).getByRole("button", { name: "Open" })).toHaveFocus();
  });

  it("waits in the pane for a run started while another is shown, opens it once listed, and gives it the focus the pane had", async () => {
    stubServer({}, {}, {}, { runStatus: 202, runBody: { run: RUN, listed: false } });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    act(() => source.replay("the stream opened"));
    fireEvent.click(runButton(DONE));
    expect(shownKey()).toBe("beef00");

    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const pane = document.querySelector(".run-pane") as HTMLElement;
    expect(await within(pane).findByText(new RegExp(`^Run ${RUN} has started but is not listed yet`))).toBeInTheDocument();

    // The focus on the pane's Stop waiting, which goes as the run opens.
    act(() => within(pane).getByRole("button", { name: "Stop waiting" }).focus());
    act(() => emitInterviewNotWaiting(source));
    expect(shownKey()).toBe("c0ffee");
    expect(runButton(RUN)).toHaveFocus();
  });

  // The shown run's button is not drawn while the filter hides the run, so the pane's effect has none to focus; the
  // next two tests hold where the focus goes instead (review 554 finding 1).
  it("gives the focus to the list's first enabled button when the run started beside it is one the filter hides", async () => {
    stubServer({}, {}, {}, { runStatus: 202, runBody: { run: RUN, listed: false } });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    act(() => source.replay("the stream opened"));
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter runs" }), { target: { value: "beef00" } });

    const column = document.querySelector(".run-column") as HTMLElement;
    fireEvent.click(within(column).getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const pane = document.querySelector(".run-pane") as HTMLElement;
    expect(await within(pane).findByText(new RegExp(`^Run ${RUN} has started but is not listed yet`))).toBeInTheDocument();

    act(() => within(pane).getByRole("button", { name: "Stop waiting" }).focus());
    act(() => emitInterviewNotWaiting(source));
    expect(shownKey()).toBe("c0ffee");
    expect(listed(RUN)).toBeNull();
    expect(within(column).getByRole("button", { name: "New run…" })).toHaveFocus();
  });

  it("opens a run the filter hides from the needs-you dialog with the focus on its asking agent's tab", async () => {
    stubServer({}, {}, {}, {}, {}, {}, {}, {}, {}, {});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    act(() => source.replay("the stream opened"));
    fireEvent.change(screen.getByRole("searchbox", { name: "Filter runs" }), { target: { value: "beef00" } });
    const asks = [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }];
    const record = { ...recordThrough(RUN, "the spec was written and the build started"), backend: "acp", asks };
    act(() => source.emit("record", { run: RUN, record }));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Run c0ffee needs you" })).getByRole("button", { name: "Open run" }));
    expect(shownKey()).toBe("c0ffee");
    expect(listed(RUN)).toBeNull();
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(within(detail).getByRole("tab", { name: "build", selected: true })).toHaveFocus();
  });

  it("keeps the chosen run through a problem on a reopened stream, showing it again once the stream lists it", async () => {
    const { source } = await openApp();
    act(() => source.replay("a run started its interview"));
    fireEvent.click(runButton(RUN));
    act(() => source.emit("open"));
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(shownKey()).toBeNull();
    act(() => source.emit("problem", { error: null }));
    act(() => source.replayOne("a run started its interview"));
    expect(shownKey()).toBe("c0ffee");
  });

  it("keeps the run detail's tab and agent when the run's row is clicked again", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(runButton(RUN));
    showAgents();
    fireEvent.click(screen.getByRole("tab", { name: "spec" }));
    fireEvent.click(runButton(RUN));
    expect(screen.getByRole("tab", { name: /^Agents/ })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: "spec" })).toHaveAttribute("aria-selected", "true");
  });

  it("keeps the run detail, its tab with it, as the window narrows past 1000 px and widens again", async () => {
    const { source } = await openApp();
    act(() => source.replay("the spec was written and the build started"));
    fireEvent.click(runButton(RUN));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    showAgents();

    act(() => wide.set(false));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBe(detail);
    expect(screen.getByRole("button", { name: "‹ Runs" })).toBeInTheDocument();
    expect(listed(RUN)).toBeNull();
    expect(screen.getByRole("tab", { name: /^Agents/ })).toHaveAttribute("aria-selected", "true");

    act(() => wide.set(true));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBe(detail);
    expect(listed(RUN)).not.toBeNull();
  });

  it("does not render the octopus again as the list ticks", async () => {
    vi.useFakeTimers();
    stubServer({});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await act(async () => {});
    act(() => FakeEventSource.last.replay("a run started its interview"));
    const unopened = mapRenders.count;
    fireEvent.click(runButton(RUN));
    expect(mapRenders.count).toBeGreaterThan(unopened);
    // The detail's one read on opening (its Changes list) answers before the ticks are counted.
    await act(async () => {});
    const age = () => within(row(RUN)).getByText(/^running, beat/).textContent;
    const before = { age: age(), renders: mapRenders.count };
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(age()).not.toBe(before.age);
    expect(mapRenders.count).toBe(before.renders);
  });
});

describe("resuming a run", () => {
  /** The app on a server that answers POST /resume as resume says, its stream showing the finished run DONE as a
   * desktop app's run with resumable and the detail of DONE open. */
  async function openResumable(resume: FakeResume, resumable = true) {
    stubServer({}, {}, {}, {}, {}, {}, {}, resume);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, backend: "acp", resumable, condition: "failed", error: "interrupted" } }));
    fireEvent.click(row(DONE));
    return source;
  }

  it("resumes a resumable run of the app's once, until the run's next record comes", async () => {
    let release = () => {};
    const resume: FakeResume = { held: new Promise((resolve) => (release = resolve)) };
    const source = await openResumable(resume);
    expect(screen.getByRole("button", { name: "Resume" })).toHaveClass("primary");
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    const busy = screen.getByRole("button", { name: "Resuming…" });
    expect(busy).toBeDisabled();
    fireEvent.click(busy);
    await act(async () => release());
    expect(screen.getByRole("button", { name: "Resuming…" })).toBeDisabled();
    expect(screen.queryByText(/does not show it yet/)).not.toBeInTheDocument();

    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, backend: "acp", resumable: true, condition: "failed", error: "interrupted again" } }));
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
    expect(resume.requests).toEqual([{ cwd: CONNECTION.project, run: DONE }]);
  });

  it("says a resume the server stopped waiting for has started, and keeps Resume disabled until the run's next record", async () => {
    const source = await openResumable({ status: 202, body: { run: DONE, listed: false } });
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(await screen.findByText(/The resume has started, but the run does not show it yet\./)).toBeInTheDocument();
    expect(screen.getByText(`.octoflow-ai/runs/${DONE}/run.log`)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Resuming…" })).toBeDisabled();

    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, backend: "acp", resumable: true, condition: "failed", error: "interrupted again" } }));
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.queryByText(/does not show it yet/)).not.toBeInTheDocument();
  });

  it("offers Resume again when the user stops waiting for a resume the server did not see take the run up", async () => {
    await openResumable({ status: 202, body: { run: DONE, listed: false } });
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    fireEvent.click(await screen.findByRole("button", { name: "Stop waiting" }));
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
    expect(screen.queryByText(/does not show it yet/)).not.toBeInTheDocument();
  });

  it("says why a resume failed", async () => {
    await openResumable({ status: 422, body: { error: "the resume of run x exited before it took the run up", run: DONE } });
    fireEvent.click(screen.getByRole("button", { name: "Resume" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("the resume of run x exited before it took the run up");
    expect(screen.getByRole("button", { name: "Resume" })).toBeEnabled();
  });

  it("offers no resume for a run that is not resumable, or not the app's", async () => {
    const source = await openResumable({}, false);
    expect(screen.queryByRole("button", { name: "Resume" })).not.toBeInTheDocument();
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, backend: "herdr", resumable: true } }));
    expect(screen.queryByRole("button", { name: "Resume" })).not.toBeInTheDocument();
  });
});

describe("the agents", () => {
  const AGENTS = [
    { role: "spec", name: "spec-c0ffee", kind: "claude" },
    { role: "build", name: "build-c0ffee", kind: "codex" },
  ];

  /** Open the app on the run in its build, with the agents above, and its detail. */
  async function openAgents(screens: Record<string, string>) {
    const opened = await openApp({ "spec.md": SPEC }, screens);
    act(() => opened.source.replay("the spec was written and the build started"));
    const batch = RECORDED.find((b) => b.after === "the spec was written and the build started");
    const record = batch?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => opened.source.emit("record", { run: RUN, record: { ...record, agents: AGENTS } }));
    fireEvent.click(row(RUN));
    showAgents();
    return { ...opened, agents: screen.getByRole("region", { name: "agents" }) };
  }

  function agentCalls(fetch: ReturnType<typeof stubServer>) {
    return fetch.mock.calls
      .map(([url, init]) => [new URL(url as string), init as RequestInit | undefined] as const)
      .filter(([url]) => url.pathname.startsWith("/agent"));
  }

  it("shows the current role's agent first, and another when its tab is chosen", async () => {
    const { fetch, agents } = await openAgents({ build: "> building the limiter\n", spec: "> spec written\n" });
    expect(within(agents).getAllByRole("tab").map((t) => t.textContent)).toEqual(["spec", "build"]);
    expect(within(agents).getByRole("tab", { name: "build" })).toHaveAttribute("aria-selected", "true");
    expect(await within(agents).findByText("> building the limiter")).toBeInTheDocument();
    const [url, init] = agentCalls(fetch)[0] ?? [];
    const asked = [url?.pathname, url?.searchParams.get("run"), url?.searchParams.get("role"), url?.searchParams.get("lines")];
    expect(asked).toEqual(["/agent", RUN, "build", "200"]);
    expect(init?.headers).toEqual({ Authorization: "Bearer s3cret" });

    fireEvent.click(within(agents).getByRole("tab", { name: "spec" }));
    expect(await within(agents).findByText("> spec written")).toBeInTheDocument();
  });

  it("has its tabs as the tabs pattern has them: one in the Tab order, the arrow keys, Home and End choosing, the panel named by its tab", async () => {
    const { agents } = await openAgents({ build: "> building the limiter\n", spec: "> spec written\n" });
    const [spec, build] = within(agents).getAllByRole("tab");
    expect([spec?.tabIndex, build?.tabIndex]).toEqual([-1, 0]);
    const panel = within(agents).getByRole("tabpanel", { name: "build" });
    expect(build).toHaveAttribute("aria-controls", panel.id);
    expect(within(agents).getByRole("tablist")).not.toHaveAccessibleName();

    fireEvent.keyDown(build as HTMLElement, { key: "ArrowRight" });
    expect(spec).toHaveFocus();
    expect(spec).toHaveAttribute("aria-selected", "true");
    expect([spec?.tabIndex, build?.tabIndex]).toEqual([0, -1]);
    expect(await within(within(agents).getByRole("tabpanel", { name: "spec" })).findByText("> spec written")).toBeInTheDocument();
    fireEvent.keyDown(spec as HTMLElement, { key: "End" });
    expect(build).toHaveFocus();
    fireEvent.keyDown(build as HTMLElement, { key: "Home" });
    expect(spec).toHaveFocus();
    fireEvent.keyDown(spec as HTMLElement, { key: "ArrowLeft" });
    expect(build).toHaveFocus();
    expect(build).toHaveAttribute("aria-selected", "true");
  });

  it("reads the shown agent again while it is shown", async () => {
    vi.useFakeTimers();
    const fetch = stubServer({ "spec.md": SPEC }, { build: "> one\n" });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await act(async () => {});
    const source = FakeEventSource.last;
    act(() => source.replay("the spec was written and the build started"));
    const batch = RECORDED.find((b) => b.after === "the spec was written and the build started");
    const record = batch?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: RUN, record: { ...record, agents: AGENTS } }));
    fireEvent.click(row(RUN));
    showAgents();
    await act(async () => {});
    const reads = () => agentCalls(fetch).length;
    expect(reads()).toBe(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });
    expect(reads()).toBe(2);
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10000);
    });
    expect(reads()).toBe(2);
  });

  it("reads the shown agent only while its project's tab is shown", async () => {
    const fetch = stubServer({ "spec.md": SPEC }, { build: "> one\n" });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    await openProject("~/other");
    fireEvent.click(projectTab("proj"));
    act(() => source.emit("record", { run: RUN, record: { ...recordThrough(RUN, "the spec was written and the build started"), agents: AGENTS } }));
    vi.useFakeTimers();
    fireEvent.click(runButton(RUN));
    showAgents();
    await act(async () => {});
    const reads = () => agentCalls(fetch).length;
    expect(reads()).toBe(1);

    fireEvent.click(projectTab("other"));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
    });
    expect(reads()).toBe(1);

    fireEvent.click(projectTab("proj"));
    await act(async () => {});
    expect(reads()).toBe(2);
  });

  it("keeps the agent chosen and the message typed through a look at the handoff files", async () => {
    const { agents } = await openAgents({ build: "> which limit?\n" });
    fireEvent.click(within(agents).getByRole("tab", { name: "spec" }));
    fireEvent.click(within(agents).getByRole("tab", { name: "build" }));
    fireEvent.change(within(agents).getByLabelText("Message to the build agent"), { target: { value: "per client" } });
    fireEvent.click(screen.getByRole("tab", { name: /^Handoff files/ }));
    expect(screen.queryByRole("region", { name: "agents" })).not.toBeInTheDocument();
    showAgents();
    const back = screen.getByRole("region", { name: "agents" });
    expect(back).toBe(agents);
    expect(within(back).getByRole("tab", { name: "build" })).toHaveAttribute("aria-selected", "true");
    expect(within(back).getByLabelText("Message to the build agent")).toHaveValue("per client");
  });

  it("types a message and keys into the agent", async () => {
    const { fetch, agents } = await openAgents({ build: "> which limit?\n" });
    await within(agents).findByText("> which limit?");
    const box = within(agents).getByLabelText("Message to the build agent");
    fireEvent.change(box, { target: { value: "per client" } });
    fireEvent.click(within(agents).getByRole("button", { name: "Send" }));
    await waitFor(() => expect(box).toHaveValue(""));
    fireEvent.click(within(agents).getByRole("button", { name: "press esc" }));
    await waitFor(() => expect(agentCalls(fetch).filter(([, init]) => init?.method === "POST")).toHaveLength(2));
    const posts = agentCalls(fetch).filter(([, init]) => init?.method === "POST");
    expect(posts.map(([url, init]) => [url.pathname, url.searchParams.get("role"), init?.body])).toEqual([
      ["/agent/input", "build", JSON.stringify({ text: "per client" })],
      ["/agent/input", "build", JSON.stringify({ keys: ["esc"] })],
    ]);
  });

  it("sends a message once while it is being sent, and keeps it when the send fails", async () => {
    const { fetch, agents } = await openAgents({ build: "> which limit?\n" });
    await within(agents).findByText("> which limit?");
    // Hold each send until the test answers it.
    const serve = fetch.getMockImplementation();
    const answers: ((response: Response) => void)[] = [];
    fetch.mockImplementation((url: string, init?: RequestInit) =>
      new URL(url).pathname === "/agent/input"
        ? new Promise<Response>((resolve) => answers.push(resolve))
        : (serve?.(url, init) ?? Promise.reject(new Error("no server"))),
    );
    const posts = () => agentCalls(fetch).filter(([, init]) => init?.method === "POST");
    const box = within(agents).getByLabelText("Message to the build agent");
    const send = within(agents).getByRole("button", { name: "Send" });
    fireEvent.change(box, { target: { value: "per client" } });
    fireEvent.submit(box);
    fireEvent.submit(box);
    fireEvent.click(send);
    expect(posts()).toHaveLength(1);
    expect(send).toBeDisabled();

    await act(async () => answers[0]?.(new Response(JSON.stringify({ error: "herdr: no such pane" }), { status: 502 })));
    expect(await within(agents).findByRole("alert")).toHaveTextContent("herdr: no such pane");
    expect(box).toHaveValue("per client");
    expect(send).toBeEnabled();

    fireEvent.submit(box);
    expect(posts()).toHaveLength(2);
    // Gone while the send is tried again, so that a second failure is said and takes the focus anew.
    expect(within(agents).queryByRole("alert")).toBeNull();
    await act(async () => answers[1]?.(new Response(JSON.stringify({ run: "r", role: "build" }), { status: 200 })));
    await waitFor(() => expect(box).toHaveValue(""));
  });

  it("stops reading an agent that has exited, and offers no key to press", async () => {
    vi.useFakeTimers();
    const fetch = stubServer({ "spec.md": SPEC }, {});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await act(async () => {});
    const source = FakeEventSource.last;
    act(() => source.replay("the spec was written and the build started"));
    const batch = RECORDED.find((b) => b.after === "the spec was written and the build started");
    const record = batch?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: RUN, record: { ...record, agents: AGENTS } }));
    fireEvent.click(row(RUN));
    showAgents();
    await act(async () => {});
    const reads = () => agentCalls(fetch).filter(([url]) => url.pathname === "/agent").length;
    expect(screen.getByText("the build agent has exited")).toBeInTheDocument();
    expect(reads()).toBe(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
    });
    expect(reads()).toBe(1);

    expect(screen.getByRole("button", { name: "press esc" })).toBeDisabled();
  });

  it("says when an agent has exited, and when none has started", async () => {
    const { agents, source } = await openAgents({});
    expect(await within(agents).findByText("the build agent has exited")).toBeInTheDocument();

    // A run before its first agent: the recording has none, every run in it having started an agent.
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => source.emit("record", { run: DONE, record: { ...done, agents: [] } }));
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    fireEvent.click(row(DONE));
    showAgents();
    expect(within(screen.getByRole("region", { name: "agents" })).getByText("No agent has started yet.")).toBeInTheDocument();
  });
});

describe("the setup dialog", () => {
  const REPORT = {
    checks: [
      { name: "herdr", level: "required", ok: true, detail: "herdr 0.9.1", fix: "" },
      { name: "reaching herdr", level: "optional", ok: false, detail: "not inside a herdr pane", fix: "run from a herdr pane, or choose a herdr machine (--machine)" },
      { name: "gh", level: "needed-for-pr", ok: false, detail: "gh auth status fails", fix: "gh auth login" },
    ],
    passed: true,
    adapters: [],
  } as const;
  const FAILED = { checks: [{ name: "git", level: "required", ok: false, detail: "git is not on PATH", fix: "install git 2.36 or later" }], passed: false, adapters: [] } as const;
  const CLAUDE_MISSING = {
    checks: [{ name: "claude", level: "required", ok: false, detail: "claude's ACP adapter is not installed", fix: "install it from the setup dialog" }],
    passed: false,
    adapters: [
      { agent: "claude", installed: false, megabytes: 913, installing: false, error: null, warning: null },
      { agent: "codex", installed: true, megabytes: 649, installing: false, error: null, warning: null },
    ],
  } as const;
  const CLAUDE_INSTALLED = {
    checks: [{ name: "claude", level: "required", ok: true, detail: "claude-agent-acp 0.101.0", fix: "" }],
    passed: true,
    adapters: [
      { agent: "claude", installed: true, megabytes: 913, installing: false, error: null, warning: null },
      { agent: "codex", installed: true, megabytes: 649, installing: false, error: null, warning: null },
    ],
  } as const;
  const CODEX_MISSING = {
    checks: [
      { name: "claude", level: "required", ok: true, detail: "claude-agent-acp 0.101.0", fix: "" },
      { name: "codex", level: "optional", ok: false, detail: "codex's ACP adapter is not installed", fix: "install it" },
    ],
    passed: true,
    adapters: [
      { agent: "claude", installed: true, megabytes: 913, installing: false, error: null, warning: null },
      { agent: "codex", installed: false, megabytes: 649, installing: false, error: null, warning: null },
    ],
  } as const;
  const INSTALL = "Install claude's ACP adapter (about 913 MB)";

  async function openWith(setup: FakeSetup) {
    const fetch = stubServer({}, {}, setup);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    return fetch;
  }

  function setupCalls(fetch: ReturnType<typeof stubServer>) {
    return fetch.mock.calls.map(([url]) => new URL(url as string)).filter((url) => url.pathname === "/setup");
  }

  it("opens by itself without the marker, and checks the open project", async () => {
    const fetch = await openWith({ checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(await within(dialog).findByText("herdr 0.9.1", { exact: false })).toBeInTheDocument();
    const required = within(dialog).getByRole("region", { name: "Needed for any run" });
    expect(within(required).getByText("ok")).toBeInTheDocument();
    const pr = within(dialog).getByRole("region", { name: "Needed to open a pull request" });
    expect(within(pr).getByText("missing")).toBeInTheDocument();
    expect(within(pr).getByText("fix: gh auth login")).toBeInTheDocument();
    const some = within(dialog).getByRole("region", { name: "Needed by some runs" });
    expect(within(some).getByText("warn")).toBeInTheDocument();
    const [url] = setupCalls(fetch);
    expect(url?.searchParams.get("cwd")).toBe("/home/me/proj");
  });

  it("opens focused on Close, and closes on Escape", async () => {
    await openWith({ checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(within(dialog).getByRole("button", { name: "Close" })).toHaveFocus();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument());
  });

  it("does not open by itself with the marker", async () => {
    const fetch = await openWith({ checked: true });
    await waitFor(() => expect(fetch.mock.calls.some(([url]) => new URL(url as string).pathname === "/setup/checked")).toBe(true));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(setupCalls(fetch)).toHaveLength(0);
  });

  // The server's answer to GET /setup/checked, held until settled, and given time to reach App.
  async function heldCheck() {
    let answer = () => {};
    const setup: FakeSetup = { checked: false, checkedHeld: new Promise((resolve) => (answer = resolve)), report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } };
    const fetch = await openWith(setup);
    await waitFor(() => expect(fetch.mock.calls.some(([url]) => new URL(url as string).pathname === "/setup/checked")).toBe(true));
    const settle = () => act(async () => {
      answer();
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    return { fetch, settle };
  }

  it("does not open by itself once the start's tab was closed before the server answered, nor when a project opens later", async () => {
    const { fetch, settle } = await heldCheck();
    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/proj" }));
    await settle();
    await openProject("~/proj");
    expect(projectTab("proj")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument();
    expect(setupCalls(fetch)).toHaveLength(0);
  });

  it("does not open by itself over a project opened again after the start's tab closed, before the server answered", async () => {
    const { fetch, settle } = await heldCheck();
    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/proj" }));
    await openProject("~/proj");
    await settle();
    expect(projectTab("proj")).toBeInTheDocument();
    expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument();
    expect(setupCalls(fetch)).toHaveLength(0);
  });

  // Opens Settings and clicks its Check setup…; Settings' Project setup group.
  function checkSetup(): HTMLElement {
    const settings = screen.getByRole("button", { name: "Settings…" });
    // A click focuses its button in a browser, not in jsdom.
    act(() => settings.focus());
    fireEvent.click(settings);
    const group = within(screen.getByRole("dialog", { name: "Settings" })).getByRole("group", { name: "Project setup" });
    fireEvent.click(within(group).getByRole("button", { name: "Check setup…" }));
    return group;
  }

  it("closes with the tab it checks, and does not open again when a project opens", async () => {
    await openWith({ checked: true, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    checkSetup();
    await screen.findByRole("dialog", { name: "Setup" });
    fireEvent.click(screen.getByRole("button", { name: "Close /home/me/proj" }));
    expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument();
    await openProject("~/proj");
    expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument();
  });

  it("is not among the run list's actions", async () => {
    await openWith({ checked: true });
    const runsActions = document.querySelector(".run-column .runs-actions") as HTMLElement;
    expect(within(runsActions).getAllByRole("button").map((b) => b.textContent)).toEqual(["New run…", "Clean up runs…"]);
    expect(screen.queryByRole("button", { name: "Check setup…" })).not.toBeInTheDocument();
  });

  it("opens from Settings' Check setup…, which names the active project, closing Settings, for that project", async () => {
    const fetch = await openWith({ checked: true, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    await openProject("~/other");
    fireEvent.click(projectTab("proj"));
    const group = checkSetup();
    expect(group).toHaveTextContent("What the app's runs need for proj, and how to fix each.");
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(within(dialog).getByText("/home/me/proj on this computer")).toBeInTheDocument();
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    expect(setupCalls(fetch)[0]?.searchParams.get("cwd")).toBe("/home/me/proj");
  });

  it("gives the focus back to Settings…, which opened Settings, as it closes after opening from there", async () => {
    await openWith({ checked: true, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    checkSetup();
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(within(dialog).getByRole("button", { name: "Close" })).toHaveFocus();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Setup" })).not.toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Settings…" })).toHaveFocus();
  });

  it("is not offered in Settings with no project open", async () => {
    stubServer({});
    render(<App connect={() => Promise.resolve({ ...CONNECTION, project: null })} appWindow={new FakeWindow()} />);
    fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
    const group = within(screen.getByRole("dialog", { name: "Settings" })).getByRole("group", { name: "Project setup" });
    expect(group).toHaveTextContent("No project is open: open one to check its setup.");
    expect(within(group).queryByRole("button")).not.toBeInTheDocument();
  });

  it("writes the marker on Close when every required check passed", async () => {
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(setup.marked).toBe(1);
  });

  it("writes the marker on Close during Check again when the round before passed, and has Set up wait for the checks", async () => {
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    setup.reportHeld = new Promise(() => {});
    fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
    expect(within(dialog).getByText("Checking…")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Set up the quality gate" })).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(setup.marked).toBe(1);
  });

  it("writes the marker once for a double click on Close", async () => {
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    const close = within(dialog).getByRole("button", { name: "Close" });
    fireEvent.click(close);
    fireEvent.click(close);
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(setup.marked).toBe(1);
  });

  it("shows an answer to /setup that is not JSON as an error", async () => {
    await openWith({ checked: false, reportText: "" });
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("the answer is not JSON");
  });

  it("does not write the marker when a required check failed", async () => {
    const setup: FakeSetup = { checked: false, report: { ...FAILED, checks: [...FAILED.checks], adapters: [...FAILED.adapters] } };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(await within(dialog).findByText("fix: install git 2.36 or later")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(setup.marked).toBeUndefined();
  });

  it("shows a marker that cannot be written, and closes without it the next time", async () => {
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] }, markError: "cannot write /cfg/setup-checked: Permission denied" };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(await within(dialog).findByRole("alert")).toHaveTextContent(/Could not record that setup was checked: cannot write \/cfg\/setup-checked/);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  // serve's set_up pins no release, so its answer names gate.toml alone, written or kept.
  it.each([
    [true, "wrote"],
    [false, "kept"],
  ])("sets the quality gate up for the open project, and shows gate.toml as written: %s", async (written, word) => {
    const files = [{ path: "gate.toml", written }];
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] }, gateFiles: files };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    expect(within(dialog).queryByRole("region", { name: "Quality gate" })).not.toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Set up the quality gate" }));
    const gate = await within(dialog).findByRole("region", { name: "Quality gate" });
    expect(await within(gate).findByText(word)).toBeInTheDocument();
    expect(within(gate).getByText("gate.toml")).toBeInTheDocument();
    expect(within(gate).queryByText("ci/gate.pin")).not.toBeInTheDocument();
    expect(within(gate).getByText(/reads these from a run's base commit/)).toBeInTheDocument();
    expect(setup.gateCwds).toEqual(["/home/me/proj"]);
    // Without notes: the files, and that they count once committed and pushed, alone.
    expect(gate.querySelectorAll("p")).toHaveLength(1);
  });

  it("shows what the gate's init noted under the files", async () => {
    const firstNote = "gate: .config/nextest.toml needs a `gate` profile";
    const notes = [firstNote, "gate: and more"];
    const files = [{ path: "gate.toml", written: true }, { path: ".config/nextest.toml", written: false }];
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] }, gateFiles: files, gateNotes: notes };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    fireEvent.click(within(dialog).getByRole("button", { name: "Set up the quality gate" }));
    const gate = await within(dialog).findByRole("region", { name: "Quality gate" });
    const first = await within(gate).findByText(firstNote);
    expect(within(gate).getByRole("list").compareDocumentPosition(first)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(Array.from(gate.querySelectorAll("p"), (p) => p.textContent)).toEqual([
      ...notes,
      expect.stringContaining("reads these from a run's base commit"),
    ]);
  });

  it("shows why the quality gate could not be set up", async () => {
    const setup: FakeSetup = { checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] }, gateError: "/home/me/proj is in no git checkout" };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    fireEvent.click(within(dialog).getByRole("button", { name: "Set up the quality gate" }));
    const gate = await within(dialog).findByRole("region", { name: "Quality gate" });
    expect(await within(gate).findByRole("alert")).toHaveTextContent("/home/me/proj is in no git checkout");
  });

  it("offers no install of an ACP adapter for app runs in herdr", async () => {
    await openWith({ checked: false, report: { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] } });
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("herdr 0.9.1", { exact: false });
    expect(within(dialog).queryByRole("button", { name: /Install/ })).not.toBeInTheDocument();
  });

  /** A copy of report, which the dialog's fake server may then change, with claude's adapter as fields say. */
  function withClaude(report: typeof CLAUDE_MISSING | typeof CLAUDE_INSTALLED, fields: Partial<AdapterInstall> = {}) {
    const adapters = report.adapters.map((a) => (a.agent === "claude" ? { ...a, ...fields } : { ...a }));
    return { ...report, checks: [...report.checks], adapters };
  }
  // The wait for what the dialog shows after polling the install: five polls, on top of the suite's usual wait.
  const POLLED = { timeout: 5 * INSTALL_POLL_MS + getConfig().asyncUtilTimeout };

  it("installs codex's ACP adapter by its own button, offering none for claude's, which is installed", async () => {
    const setup: FakeSetup = { checked: false, report: { ...CODEX_MISSING, checks: [...CODEX_MISSING.checks], adapters: [...CODEX_MISSING.adapters] } };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    const button = await within(dialog).findByRole("button", { name: "Install codex's ACP adapter (about 649 MB)" });
    expect(within(dialog).queryByRole("button", { name: /Install claude/ })).not.toBeInTheDocument();
    setup.report = withClaude(CLAUDE_INSTALLED);
    fireEvent.click(button);
    await waitFor(() => expect(within(dialog).queryByRole("button", { name: /Install codex/ })).not.toBeInTheDocument(), POLLED);
    expect(setup.installed).toEqual(["codex"]);
  });

  it("installs claude's ACP adapter, and checks again once its install ends", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING) };
    const fetch = await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("fix: install it from the setup dialog");
    setup.report = withClaude(CLAUDE_INSTALLED);
    fireEvent.click(within(dialog).getByRole("button", { name: INSTALL }));
    expect(await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false }, POLLED)).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /Install claude/ })).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("region", { name: "claude's ACP adapter" })).not.toBeInTheDocument();
    expect(setup.installed).toEqual(["claude"]);
    expect(setupCalls(fetch)).toHaveLength(2);
  });

  it("shows that claude's ACP adapter is installing, with its button disabled, until the install ends", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING), adapters: withClaude(CLAUDE_MISSING, { installing: true }).adapters };
    const fetch = await openWith(setup);
    const looks = () => fetch.mock.calls.filter(([url]) => new URL(url as string).pathname === "/setup/adapters").length;
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    const button = await within(dialog).findByRole("button", { name: INSTALL });
    fireEvent.click(button);
    const section = within(dialog).getByRole("region", { name: "claude's ACP adapter" });
    expect(within(section).getByText("Installing…")).toBeInTheDocument();
    expect(button).toBeDisabled();
    // Still running at the server's next answer.
    await waitFor(() => expect(looks()).toBeGreaterThan(0), POLLED);
    expect(within(section).getByText("Installing…")).toBeInTheDocument();
    setup.report = withClaude(CLAUDE_INSTALLED);
    setup.adapters = undefined;
    await waitFor(() => expect(within(dialog).queryByText("Installing…")).not.toBeInTheDocument(), POLLED);
    expect(setup.installed).toEqual(["claude"]);
  });

  it("shows an install that runs when the dialog opens, and checks again once it ends", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING, { installing: true }) };
    const fetch = await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    const section = await within(dialog).findByRole("region", { name: "claude's ACP adapter" });
    expect(within(section).getByText("Installing…")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: INSTALL })).toBeDisabled();
    setup.report = withClaude(CLAUDE_INSTALLED);
    expect(await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false }, POLLED)).toBeInTheDocument();
    expect(within(dialog).queryByText("Installing…")).not.toBeInTheDocument();
    expect(setup.installed).toBeUndefined();
    expect(setupCalls(fetch)).toHaveLength(2);
  });

  it("shows why claude's ACP adapter could not be installed, and offers it again", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING) };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    setup.adapters = withClaude(CLAUDE_MISSING, { error: "node-v22.23.4-linux-x64.tar.gz: sha256 does not match SHASUMS256.txt" }).adapters;
    fireEvent.click(await within(dialog).findByRole("button", { name: INSTALL }));
    const section = await within(dialog).findByRole("region", { name: "claude's ACP adapter" });
    expect(await within(section).findByRole("alert", {}, POLLED)).toHaveTextContent(/sha256 does not match/);
    fireEvent.click(within(dialog).getByRole("button", { name: INSTALL }));
    await waitFor(() => expect(setup.installed).toEqual(["claude", "claude"]));
  });

  it("shows why an install could not start", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING), startError: "cannot start the install of claude's ACP adapter: no threads" };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    fireEvent.click(await within(dialog).findByRole("button", { name: INSTALL }));
    expect(await within(dialog).findByText(/no threads/)).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: INSTALL })).toBeEnabled();
  });

  it("shows the old install an install left beside claude's installed adapter", async () => {
    const left = "cannot remove /data/claude-acp/node-22.1.0-adapter-0.9.0: Permission denied";
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING) };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    setup.report = withClaude(CLAUDE_INSTALLED, { warning: left });
    fireEvent.click(await within(dialog).findByRole("button", { name: INSTALL }));
    expect(await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false }, POLLED)).toBeInTheDocument();
    const section = within(dialog).getByRole("region", { name: "claude's ACP adapter" });
    expect(within(section).getByText(left, { exact: false })).toBeInTheDocument();
  });

  it("stops showing a failed install once a round of checks finds claude's ACP adapter installed", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING, { error: "cannot download node: HTTP 503" }) };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(await within(dialog).findByText("cannot download node: HTTP 503")).toBeInTheDocument();
    // Installed by other means, as by another octoflow, the error it reports still.
    setup.report = withClaude(CLAUDE_INSTALLED, { error: "cannot download node: HTTP 503" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
    expect(await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false })).toBeInTheDocument();
    expect(within(dialog).queryByText("cannot download node: HTTP 503")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /Install claude/ })).not.toBeInTheDocument();
    // Nor while the next round runs, nor after it.
    fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
    expect(within(dialog).queryByText("cannot download node: HTTP 503")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /Install claude/ })).not.toBeInTheDocument();
    await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false });
    expect(within(dialog).queryByText("cannot download node: HTTP 503")).not.toBeInTheDocument();
  });

  it("keeps following an install that a round's older answer does not know of", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING) };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    const button = await within(dialog).findByRole("button", { name: INSTALL });
    let release = () => {};
    setup.reportHeld = new Promise((resolve) => (release = resolve));
    fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
    // The round's report is taken before the install starts, and answers after the install's 202.
    await waitFor(() => expect(within(dialog).getByText("Checking…")).toBeInTheDocument());
    setup.adapters = withClaude(CLAUDE_MISSING, { installing: true }).adapters;
    fireEvent.click(button);
    await waitFor(() => expect(setup.installed).toEqual(["claude"]));
    await within(within(dialog).getByRole("region", { name: "claude's ACP adapter" })).findByText("Installing…");
    setup.reportHeld = undefined;
    release();
    await within(dialog).findByText("fix: install it from the setup dialog");
    expect(within(dialog).getByText("Installing…")).toBeInTheDocument();
    // Still followed: its end runs the checks again.
    setup.report = withClaude(CLAUDE_INSTALLED);
    setup.adapters = undefined;
    expect(await within(dialog).findByText("claude-agent-acp 0.101.0", { exact: false }, POLLED)).toBeInTheDocument();
    expect(within(dialog).queryByText("Installing…")).not.toBeInTheDocument();
  });

  it("stops following an install the server cannot tell of, saying why", async () => {
    const setup: FakeSetup = { checked: false, report: withClaude(CLAUDE_MISSING, { installing: true }), adaptersError: "HTTP 500" };
    await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    expect(await within(dialog).findByText("cannot tell how the install goes: HTTP 500", {}, { timeout: 10 * INSTALL_POLL_MS + getConfig().asyncUtilTimeout })).toBeInTheDocument();
    expect(within(dialog).queryByText("Installing…")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: INSTALL })).toBeEnabled();
  });

  it("checks again", async () => {
    const setup: FakeSetup = { checked: false, report: { ...FAILED, checks: [...FAILED.checks], adapters: [...FAILED.adapters] } };
    const fetch = await openWith(setup);
    const dialog = await screen.findByRole("dialog", { name: "Setup" });
    await within(dialog).findByText("fix: install git 2.36 or later");
    setup.report = { ...REPORT, checks: [...REPORT.checks], adapters: [...REPORT.adapters] };
    fireEvent.click(within(dialog).getByRole("button", { name: "Check again" }));
    expect(await within(dialog).findByText("herdr 0.9.1", { exact: false })).toBeInTheDocument();
    expect(within(dialog).queryByText("fix: install git 2.36 or later")).not.toBeInTheDocument();
    expect(setupCalls(fetch)).toHaveLength(2);
  });
});

describe("the run form", () => {
  /** The app with the run form open, once the form has read the workflows and, unless `workflow` says another,
   * chosen `default`. */
  async function openForm(start: FakeStart = {}, workflow = "default") {
    stubServer({}, {}, {}, start);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
    expect(within(form).getByLabelText("Workflow")).toHaveValue(workflow);
    return { form, source: FakeEventSource.last };
  }

  const typeTask = (form: HTMLElement, task: string) =>
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: task } });

  it("sends the defaults, and selects the started run", async () => {
    const start: FakeStart = {};
    const { form, source } = await openForm(start);
    expect(within(form).getByText("Spec, build and review.")).toBeInTheDocument();
    expect(within(form).getByLabelText("No pull request")).not.toBeChecked();
    expect(within(form).getByLabelText("Separate worktree")).toBeChecked();
    expect(within(form).getByLabelText("Permission mode")).toHaveValue("default");
    typeTask(form, " Add a rate limiter ");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(start.requests).toEqual([
      { cwd: "/home/me/proj", body: { task: "Add a rate limiter", workflow: "default", permission_mode: "default", no_pr: false, worktree: true, quality_gate: false } },
    ]);
    act(() => source.replay("a run started its interview"));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBeInTheDocument();
  });

  it("sends the workflow, agent and model chosen and the boxes as ticked", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    expect(within(form).getByRole("option", { name: "broken (does not load)" })).toBeDisabled();
    typeTask(form, "Add a rate limiter");
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(within(form).getByText("Tests first, then the code.")).toBeInTheDocument();
    fireEvent.change(within(form).getByLabelText("Agent"), { target: { value: "codex" } });
    fireEvent.change(within(form).getByLabelText("Model"), { target: { value: "o3" } });
    fireEvent.click(within(form).getByLabelText("No pull request"));
    fireEvent.click(within(form).getByLabelText("Separate worktree"));
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toEqual({
      task: "Add a rate limiter",
      workflow: "tdd",
      agent: "codex",
      model: "o3",
      permission_mode: "default",
      no_pr: true,
      worktree: false,
      quality_gate: false,
    });
  });

  it("ticks Watch as the workflow says, sends what the user ticks, and disables it with No pull request", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    const watch = within(form).getByLabelText("Watch the pull request until merged and built");
    expect(watch).not.toBeChecked();
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(watch).toBeChecked();
    fireEvent.click(watch);
    expect(watch).not.toBeChecked();
    // Picking a workflow again gives the box back to it.
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "default" } });
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(watch).toBeChecked();
    fireEvent.click(within(form).getByLabelText("No pull request"));
    expect(watch).toBeDisabled();
    expect(watch).not.toBeChecked();
    fireEvent.click(within(form).getByLabelText("No pull request"));
    expect(watch).toBeEnabled();
    fireEvent.click(watch);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toMatchObject({ workflow: "tdd", no_pr: false, watch_pr: false });
  });

  it("ticks Answer as the workflow says, only while the run watches, and sends what the user ticks", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    const watch = within(form).getByLabelText("Watch the pull request until merged and built");
    const answer = within(form).getByLabelText("Answer review comments");
    const pick = (value: string) => fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value } });
    expect(answer).toBeDisabled();
    expect(answer).not.toBeChecked();
    fireEvent.click(watch);
    expect(answer).toBeEnabled();
    expect(answer).not.toBeChecked();
    pick("tdd");
    expect(answer).toBeEnabled();
    expect(answer).toBeChecked();
    fireEvent.click(answer);
    expect(answer).not.toBeChecked();
    // Picking a workflow again gives the box back to it.
    pick("default");
    pick("tdd");
    expect(answer).toBeChecked();
    fireEvent.click(within(form).getByLabelText("No pull request"));
    expect(answer).toBeDisabled();
    expect(answer).not.toBeChecked();
    fireEvent.click(within(form).getByLabelText("No pull request"));
    fireEvent.click(answer);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toMatchObject({ workflow: "tdd", no_pr: false, answer_reviews: false });
    expect(start.requests?.[0]?.body).not.toHaveProperty("watch_pr");
  });

  it("sends no answer to reviews left to the workflow, or set and then not watched", async () => {
    const start: FakeStart = { runStatus: 422, runBody: { error: "no", run: RUN } };
    const { form } = await openForm(start);
    const startRun = () => fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    typeTask(form, "Add a rate limiter");
    startRun();
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).not.toHaveProperty("answer_reviews");
    await within(form).findByText("no");
    // Off and on again, so that true is the user's own; then the run is not watched.
    fireEvent.click(within(form).getByLabelText("Answer review comments"));
    fireEvent.click(within(form).getByLabelText("Answer review comments"));
    fireEvent.click(within(form).getByLabelText("Watch the pull request until merged and built"));
    startRun();
    await waitFor(() => expect(start.requests).toHaveLength(2));
    expect(start.requests?.[1]?.body).toMatchObject({ watch_pr: false });
    expect(start.requests?.[1]?.body).not.toHaveProperty("answer_reviews");
  });

  it("offers the quality gate unticked, and sends it once ticked", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    const gate = within(form).getByLabelText("Quality gate");
    expect(gate).not.toBeChecked();
    expect(gate).toBeEnabled();
    fireEvent.click(gate);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toMatchObject({ quality_gate: true });
  });

  it("disables the quality gate, and says why, where the project's machine cannot run it, though ticked before", async () => {
    let answerGate = () => {};
    const gateHeld = new Promise<void>((resolve) => (answerGate = resolve));
    const gateProblem = "the local quality gate runs on the project's machine: curl is not on PATH";
    const start: FakeStart = { gateProblem, gateHeld };
    const { form } = await openForm(start);
    const gate = within(form).getByLabelText("Quality gate");
    fireEvent.click(gate);
    expect(gate).toBeChecked();
    answerGate();
    expect(await within(form).findByText(gateProblem)).toBeInTheDocument();
    expect(gate).toBeDisabled();
    expect(gate).not.toBeChecked();
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toMatchObject({ quality_gate: false });
  });

  it("leaves the quality gate to the run's own check when the server cannot tell whether it runs", async () => {
    const start: FakeStart = { gateUnknown: "ssh: connection refused" };
    const { form } = await openForm(start);
    const asked = vi.mocked(fetch).mock.calls.map(([url]) => String(url));
    expect(asked.some((url) => url.includes("/gate?cwd="))).toBe(true);
    await act(async () => {});
    expect(within(form).getByLabelText("Quality gate")).toBeEnabled();
    expect(within(form).queryByText(/connection refused/)).not.toBeInTheDocument();
  });

  it("disables Start without a task", async () => {
    const { form } = await openForm();
    const startButton = within(form).getByRole("button", { name: "Start" });
    expect(startButton).toBeDisabled();
    typeTask(form, "   ");
    expect(startButton).toBeDisabled();
    typeTask(form, "Add a rate limiter");
    expect(startButton).toBeEnabled();
  });

  const pickSource = (form: HTMLElement, name: "A task" | "A GitHub issue") => fireEvent.click(within(form).getByRole("radio", { name }));
  const typeIssue = (form: HTMLElement, number: string) =>
    fireEvent.change(within(form).getByLabelText("Issue number"), { target: { value: number } });

  it("starts a run from an issue's number in place of a task, whose text stays for when it is chosen again", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    typeTask(form, "Add a rate limiter");
    pickSource(form, "A GitHub issue");
    expect(within(form).getByLabelText("Task")).not.toBeVisible();
    pickSource(form, "A task");
    expect(within(form).getByLabelText("Task")).toBeVisible();
    expect(within(form).getByLabelText("Task")).toHaveValue("Add a rate limiter");
    pickSource(form, "A GitHub issue");
    typeIssue(form, " 7 ");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(start.requests?.map((r) => r.body)).toEqual([
      { issue: 7, workflow: "default", permission_mode: "default", no_pr: false, worktree: true, quality_gate: false },
    ]);
    // The run did not use the task typed, so it is still there.
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    expect(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task")).toHaveValue("Add a rate limiter");
  });

  it("disables Start until the issue number is a whole number from 1", async () => {
    const { form } = await openForm();
    typeTask(form, "Add a rate limiter");
    pickSource(form, "A GitHub issue");
    const startButton = within(form).getByRole("button", { name: "Start" });
    const why = "An issue number is a whole number from 1.";
    expect(startButton).toBeDisabled();
    expect(within(form).queryByText(why)).not.toBeInTheDocument();
    for (const wrong of ["0", "-7", "7.5", "seven", "1e3", "9007199254740993"]) {
      typeIssue(form, wrong);
      expect(startButton, wrong).toBeDisabled();
      expect(within(form).getByText(why)).toBeInTheDocument();
    }
    typeIssue(form, "7");
    expect(startButton).toBeEnabled();
    expect(within(form).queryByText(why)).not.toBeInTheDocument();
  });

  it("shows why run refused an issue, and keeps its number", async () => {
    const error = `run ${RUN} exited before it saved its state; its log ends:\nerror: issue #7 (https://github.com/o/r/issues/7) is closed; reopen it to run it`;
    const { form } = await openForm({ runStatus: 422, runBody: { error, run: RUN } });
    pickSource(form, "A GitHub issue");
    typeIssue(form, "7");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    expect(await within(form).findByText(/issue #7 .* is closed; reopen it to run it/)).toBeInTheDocument();
    expect(within(form).getByLabelText("Issue number")).toHaveValue("7");
    expect(within(form).getByRole("button", { name: "Start" })).toBeEnabled();
  });

  it("asks before discarding an issue number, naming a typed task too", async () => {
    const { form } = await openForm();
    pickSource(form, "A GitHub issue");
    typeIssue(form, "7");
    fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Discard the issue number?" })).getByRole("button", { name: "Keep editing" }));
    expect(within(form).getByLabelText("Issue number")).toHaveValue("7");
    typeTask(form, "Add a rate limiter");
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.click(within(screen.getByRole("dialog", { name: "Discard the task and the issue number?" })).getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(localStorage.getItem('orchestrator.draft.task "/home/me/proj"')).toBeNull();
  });

  it("shows that the run is starting until the server answers", async () => {
    let release = () => {};
    const start: FakeStart = { held: new Promise<void>((resolve) => (release = resolve)) };
    const { form } = await openForm(start);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    expect(await within(form).findByText("Starting the run…")).toBeInTheDocument();
    expect(within(form).getByRole("button", { name: "Start" })).toBeDisabled();
    expect(within(form).getByRole("button", { name: "Cancel" })).toBeDisabled();
    expect(within(form).getByLabelText("Task")).toBeDisabled();
    await act(async () => release());
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  });

  // jsdom keeps an inert element focusable and clickable, so these check for the attribute the webview enforces.
  const reachable = (element: HTMLElement) => element.closest("[inert]") === null;

  it("leaves only the form reachable while a start is pending, and then selects the started run", async () => {
    let release = () => {};
    const { form, source } = await openForm({ held: new Promise<void>((resolve) => (release = resolve)) });
    expect(reachable(form)).toBe(true);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await within(form).findByText("Starting the run…");
    expect(reachable(projectTab("proj"))).toBe(false);
    await act(async () => release());
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(reachable(projectTab("proj"))).toBe(true);
    act(() => source.replay("a run started its interview"));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBeInTheDocument();
  });

  it("leaves only the form reachable while a start is pending, and then shows why it failed", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const { form } = await openForm({ held, runStatus: 422, runBody: { error: "no workflow nope", run: RUN } });
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await within(form).findByText("Starting the run…");
    expect(reachable(screen.getByRole("button", { name: "Workflows…" }))).toBe(false);
    await act(async () => release());
    expect(await within(form).findByText("no workflow nope")).toBeInTheDocument();
    expect(reachable(projectTab("proj"))).toBe(false);
  });

  it("announces why a start failed, and leaves the focus at the message once the disabled Start lost it", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const { form } = await openForm({ held, runStatus: 422, runBody: { error: "no workflow nope", run: RUN } });
    typeTask(form, "Add a rate limiter");
    const start = within(form).getByRole("button", { name: "Start" });
    act(() => start.focus());
    fireEvent.click(start);
    await within(form).findByText("Starting the run…");
    // A webview drops the focus of a button that becomes disabled; jsdom keeps it, and does nothing on blur() of a
    // disabled element, so the test drops it by focusing a button it then takes out of the page.
    expect(start).toBeDisabled();
    const elsewhere = document.body.appendChild(document.createElement("button"));
    act(() => elsewhere.focus());
    elsewhere.remove();
    expect(document.activeElement).toBe(document.body);
    await act(async () => release());
    const alert = await within(form).findByRole("alert");
    expect(alert).toHaveTextContent("no workflow nope");
    expect(alert).toHaveFocus();
  });

  it("says a run is not listed yet, and opens it once it is", async () => {
    const { form, source } = await openForm({ runStatus: 202, runBody: { run: RUN, listed: false } });
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const hint = await screen.findByText(new RegExp(`^Run ${RUN} has started but is not listed yet`));
    expect(hint).toHaveTextContent(`If it never is, its log, .octoflow-ai/runs/${RUN}/run.log in the project, shows why.`);
    // The user is on the project's tab meanwhile: the detail opening does not take the focus from there.
    const focused = projectTab("proj");
    act(() => focused.focus());
    act(() => emitInterviewNotWaiting(source));
    expect(screen.getByRole("region", { name: "run c0ffee" })).toBeInTheDocument();
    expect(focused).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(screen.queryByText(/is not listed yet/)).not.toBeInTheDocument();
  });

  it("stops waiting for a run that is not listed", async () => {
    const { form } = await openForm({ runStatus: 202, runBody: { run: RUN, listed: false } });
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    fireEvent.click(await screen.findByRole("button", { name: "Stop waiting" }));
    expect(screen.queryByText(/is not listed yet/)).not.toBeInTheDocument();
  });

  it("gives the focus Stop waiting had to the list's first enabled control as it goes", async () => {
    const { form } = await openForm({ runStatus: 202, runBody: { run: RUN, listed: false } });
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const stop = await screen.findByRole("button", { name: "Stop waiting" });
    act(() => stop.focus());
    fireEvent.click(stop);
    expect(stop).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New run…" })).toHaveFocus();
  });

  it("starts the default workflow when the workflows cannot be read", async () => {
    const start: FakeStart = { optionsError: "cannot list /cfg/workflows: Permission denied" };
    const { form } = await openForm(start);
    expect(within(form).getByText("cannot list /cfg/workflows: Permission denied; the run takes the default workflow")).toBeInTheDocument();
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body.workflow).toBe("default");
    expect(start.requests?.[0]?.body.permission_mode).toBe("default");
  });

  it("asks for a workflow when the default one does not load", async () => {
    const options = { ...OPTIONS, workflows: [{ name: "default", error: "workflow default: no steps" }, ...OPTIONS.workflows.slice(1)] };
    const { form } = await openForm({ options }, "");
    typeTask(form, "Add a rate limiter");
    expect(within(form).getByRole("button", { name: "Start" })).toBeDisabled();
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(within(form).getByRole("button", { name: "Start" })).toBeEnabled();
  });

  it("keeps an error in the form, with the pane's lines and the values entered", async () => {
    const error = `run ${RUN} exited before it saved its state; its pane showed:\nerror: no workflow nope\n$`;
    const { form } = await openForm({ runStatus: 422, runBody: { error, run: RUN } });
    typeTask(form, "Add a rate limiter");
    fireEvent.change(within(form).getByLabelText("Model"), { target: { value: "o3" } });
    fireEvent.click(within(form).getByLabelText("No pull request"));
    fireEvent.click(within(form).getByLabelText("Quality gate"));
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    const shown = await within(form).findByText(/exited before it saved its state/);
    expect(shown.textContent).toBe(error);
    expect(within(form).getByLabelText("Task")).toHaveValue("Add a rate limiter");
    expect(within(form).getByLabelText("Model")).toHaveValue("o3");
    expect(within(form).getByLabelText("No pull request")).toBeChecked();
    expect(within(form).getByLabelText("Quality gate")).toBeChecked();
    expect(within(form).getByRole("button", { name: "Start" })).toBeEnabled();
  });

  it("opens focused on the task, and closes on Escape while it is empty", async () => {
    const { form } = await openForm();
    expect(within(form).getByLabelText("Task")).toHaveFocus();
    // An Escape that ends an input method's composition is the composition's.
    fireEvent.keyDown(window, { key: "Escape", isComposing: true });
    expect(form).toBeInTheDocument();
    // WebKit's (Dialog.tsx).
    fireEvent.keyDown(window, { key: "Escape", keyCode: 229 });
    expect(form).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  it("asks on Cancel or Escape before discarding a typed task, and closes without starting a run", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
    const ask = screen.getByRole("dialog", { name: "Discard the task?" });
    expect(within(ask).getByRole("button", { name: "Keep editing" })).toHaveFocus();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Discard the task?" })).not.toBeInTheDocument();
    expect(within(form).getByLabelText("Task")).toHaveValue("Add a rate limiter");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(within(screen.getByRole("dialog", { name: "Discard the task?" })).getByRole("button", { name: "Discard" })).toHaveClass("danger");
    fireEvent.click(within(screen.getByRole("dialog", { name: "Discard the task?" })).getByRole("button", { name: "Discard" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(start.requests).toBeUndefined();
  });

  it("opens with the task typed before the app restarted, until it is discarded", async () => {
    const first = await openForm();
    typeTask(first.form, "Add a rate limiter");
    cleanup();

    const { form } = await openForm();
    expect(within(form).getByLabelText("Task")).toHaveValue("Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Cancel" }));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Discard the task?" })).getByRole("button", { name: "Discard" }));
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    expect(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task")).toHaveValue("");
    expect(localStorage.getItem('orchestrator.draft.task "/home/me/proj"')).toBeNull();
  });

  it("takes and starts a task as ever where storage cannot be read or written", async () => {
    const start: FakeStart = {};
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const getItem = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("SecurityError");
    });
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    try {
      const { form } = await openForm(start);
      expect(within(form).getByLabelText("Task")).toHaveValue("");
      typeTask(form, "Add a rate limiter");
      expect(within(form).getByLabelText("Task")).toHaveValue("Add a rate limiter");
      fireEvent.click(within(form).getByRole("button", { name: "Start" }));
      await waitFor(() => expect(start.requests).toHaveLength(1));
      expect(start.requests?.[0]?.body.task).toBe("Add a rate limiter");
      expect(warn).toHaveBeenCalled();
    } finally {
      getItem.mockRestore();
      setItem.mockRestore();
      warn.mockRestore();
    }
  });

  it("still has the task typed after a run from an issue where storage cannot be written", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    try {
      const { form } = await openForm();
      typeTask(form, "Add a rate limiter");
      pickSource(form, "A GitHub issue");
      typeIssue(form, "7");
      fireEvent.click(within(form).getByRole("button", { name: "Start" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

      fireEvent.click(screen.getByRole("button", { name: "New run…" }));
      const again = await screen.findByRole("dialog", { name: "New run" });
      expect(within(again).getByLabelText("Task")).toHaveValue("Add a rate limiter");
      typeTask(again, "");
    } finally {
      setItem.mockRestore();
      warn.mockRestore();
    }
  });

  it("forgets the task kept for the project once its run starts", async () => {
    const { form } = await openForm();
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    expect(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task")).toHaveValue("");
    expect(localStorage.getItem('orchestrator.draft.task "/home/me/proj"')).toBeNull();
  });

  /** The labels of the rows of roles, in order. */
  const roleRows = (form: HTMLElement) =>
    within(form)
      .queryAllByRole("group", { name: /^role / })
      .map((row) => row.getAttribute("aria-label"));

  it("has a row for each role of the workflow, in its order, that follows the workflow", async () => {
    const { form } = await openForm();
    expect(roleRows(form)).toEqual(["role Builder", "role Reviewer"]);
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(roleRows(form)).toEqual(["role Test Writer", "role Builder"]);
  });

  it("offers each permission mode, says what plan does, and sends the one chosen", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    const mode = within(form).getByLabelText("Permission mode");
    expect(within(mode).getAllByRole("option").map((o) => o.textContent)).toEqual([
      "default",
      "acceptEdits",
      "plan: agents write nothing, so the run stops at its first handoff",
      "bypassPermissions",
    ]);
    typeTask(form, "Add a rate limiter");
    fireEvent.change(mode, { target: { value: "acceptEdits" } });
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body.permission_mode).toBe("acceptEdits");
  });

  it("shows a role's default agent and model, unless the run's replace them", async () => {
    const { form } = await openForm();
    const reviewerAgent = within(form).getByLabelText("Reviewer agent");
    expect(reviewerAgent).toHaveValue("");
    expect(within(reviewerAgent).getByRole("option", { selected: true })).toHaveTextContent("codex (default)");
    expect(within(form).getByLabelText("Reviewer model")).toHaveAttribute("placeholder", "o3 (default)");
    expect(within(form).getByLabelText("Builder model")).toHaveAttribute("placeholder", "the harness's own");
    fireEvent.change(within(form).getByLabelText("Agent"), { target: { value: "pi" } });
    fireEvent.change(within(form).getByLabelText("Model"), { target: { value: "m1" } });
    expect(within(reviewerAgent).getByRole("option", { selected: true })).toHaveTextContent("pi (the run's)");
    expect(within(form).getByLabelText("Reviewer model")).toHaveAttribute("placeholder", "m1 (the run's)");
  });

  it("keeps a role's values across a change of workflow that shares the role, and only that role's", async () => {
    const { form } = await openForm();
    fireEvent.change(within(form).getByLabelText("Builder agent"), { target: { value: "agy" } });
    fireEvent.change(within(form).getByLabelText("Builder model"), { target: { value: "g2" } });
    fireEvent.change(within(form).getByLabelText("Reviewer agent"), { target: { value: "pi" } });
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "tdd" } });
    expect(within(form).getByLabelText("Builder agent")).toHaveValue("agy");
    expect(within(form).getByLabelText("Builder model")).toHaveValue("g2");
    expect(within(form).getByLabelText("Test Writer agent")).toHaveValue("");
    fireEvent.change(within(form).getByLabelText("Workflow"), { target: { value: "default" } });
    expect(within(form).getByLabelText("Reviewer agent")).toHaveValue("");
  });

  it("starts a workflow with a role keyed like a member every object has", async () => {
    const roles = [{ role: "constructor", label: "Builder", agent: "claude", model: null }];
    const start: FakeStart = { options: { ...OPTIONS, workflows: [{ name: "default", description: "", watch_pr: false, answer_reviews: false, roles }] } };
    const { form } = await openForm(start);
    typeTask(form, "Add a rate limiter");
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toEqual({ task: "Add a rate limiter", workflow: "default", permission_mode: "default", no_pr: false, worktree: true, quality_gate: false });
  });

  it("sends the roles' agents and models that are set, and no others", async () => {
    const start: FakeStart = {};
    const { form } = await openForm(start);
    typeTask(form, "Add a rate limiter");
    fireEvent.change(within(form).getByLabelText("Reviewer agent"), { target: { value: "codex" } });
    fireEvent.change(within(form).getByLabelText("Builder model"), { target: { value: " g2 " } });
    fireEvent.change(within(form).getByLabelText("Reviewer model"), { target: { value: "  " } });
    fireEvent.click(within(form).getByRole("button", { name: "Start" }));
    await waitFor(() => expect(start.requests).toHaveLength(1));
    expect(start.requests?.[0]?.body).toEqual({
      task: "Add a rate limiter",
      workflow: "default",
      role_agents: { review: "codex" },
      role_models: { build: "g2" },
      permission_mode: "default",
      no_pr: false,
      worktree: true,
      quality_gate: false,
    });
  });
});

describe("cleaning up runs", () => {
  it("opens the dialog from the overview, on its dry run", async () => {
    const close: FakeClose = { preview: [] };
    stubServer({}, {}, {}, {}, close);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    act(() => FakeEventSource.last.replay("the stream opened"));
    fireEvent.click(screen.getByRole("button", { name: "Clean up runs…" }));
    const dialog = screen.getByRole("dialog", { name: "Clean up runs" });
    await waitFor(() => expect(within(dialog).getByText("Nothing to close.")).toBeInTheDocument());
    expect(close.requests).toEqual([{ cwd: "/home/me/proj", body: { dry_run: true } }]);
  });
});

describe("deleting closed runs", () => {
  it("opens the dialog from the overview once a run is closed, on its dry run", async () => {
    const forget: FakeForget = { preview: [] };
    stubServer({}, {}, {}, {}, {}, {}, forget);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    act(() => FakeEventSource.last.replay("the stream opened"));
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => FakeEventSource.last.emit("record", { run: DONE, record: { ...done, closed: "workspace closed" } }));
    fireEvent.click(closedToggle(1));
    fireEvent.click(screen.getByRole("button", { name: "Delete closed runs…" }));
    const dialog = screen.getByRole("dialog", { name: "Delete closed runs" });
    await waitFor(() => expect(within(dialog).getByText("Nothing to delete.")).toBeInTheDocument());
    expect(forget.requests).toEqual([{ cwd: "/home/me/proj", body: { dry_run: true } }]);
  });
});

describe("the needs-you dialog", () => {
  const NEEDS_YOU = "Run c0ffee needs you";
  const ALLOW = { optionId: "allow", name: "Allow", kind: "allow_once" };
  const REJECT = { optionId: "reject", name: "Reject", kind: "reject_once" };
  /** The build agent's permission request numbered request, to run title. */
  const permission = (request: number, title = "cargo test") => ({ request, title, options: [ALLOW, REJECT] });

  /** The app on a server that answers the dialog's posts as answers says, its stream showing the finished run DONE. */
  async function openNeedsYou(answers: FakeAnswers = {}, appWindow = new FakeWindow()) {
    stubServer({}, {}, {}, {}, {}, {}, {}, {}, {}, answers);
    render(<App connect={connect} appWindow={appWindow} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    act(() => source.replay("the stream opened"));
    return source;
  }

  /** Send RUN's record as an "acp" run building, its agents asking what asks says. */
  function emitAsks(source: FakeEventSource, asks: RoleAsks[]) {
    const record = { ...recordThrough(RUN, "the spec was written and the build started"), backend: "acp", asks };
    act(() => source.emit("record", { run: RUN, record }));
  }

  const needsYou = () => screen.queryByRole("dialog", { name: NEEDS_YOU });

  it("opens over the overview for a permission the build agent asks for", async () => {
    const source = await openNeedsYou();
    expect(needsYou()).toBeNull();
    emitAsks(source, [{ role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false }]);
    const dialog = needsYou() as HTMLElement;
    expect(dialog).toHaveTextContent("The build agent asks to run cargo test");
    expect(within(dialog).getByRole("button", { name: "Allow" })).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("opens over another run's detail", async () => {
    const source = await openNeedsYou();
    fireEvent.click(runButton(DONE));
    emitAsks(source, [{ role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false }]);
    expect(needsYou()).not.toBeNull();
    expect(screen.getByRole("region", { name: "run beef00" })).toBeInTheDocument();
  });

  it("posts the option clicked, says it was answered, and shows the next ask once the run drops the first", async () => {
    const answers: FakeAnswers = {};
    const source = await openNeedsYou(answers);
    const second = permission(2, "git push");
    emitAsks(source, [{ role: "build", permissions: [permission(1), second], waiting: null, message: null, message_cut: false }]);
    const dialog = needsYou() as HTMLElement;
    expect(dialog).toHaveTextContent("1 of 2");
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow" }));
    expect(await within(dialog).findByText("The build agent has your answer: Allow.")).toBeInTheDocument();
    expect(answers.posts).toEqual([{ path: "/agent/answer", run: RUN, role: "build", body: { request: 1, option: "allow" } }]);

    emitAsks(source, [{ role: "build", permissions: [second], waiting: null, message: null, message_cut: false }]);
    expect(needsYou()).toHaveTextContent("The build agent asks to run git push");
    expect(needsYou()).not.toHaveTextContent("of 2");
  });

  it("says the agent no longer waits for the answer when another answer came first", async () => {
    const source = await openNeedsYou({ status: 409, error: "the request was answered" });
    emitAsks(source, [{ role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false }]);
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Reject" }));
    expect(await within(needsYou() as HTMLElement).findByText("The build agent no longer waits for this answer.")).toBeInTheDocument();
  });

  it("closes on Later and on Escape, and opens again only for an ask it has not shown", async () => {
    const source = await openNeedsYou();
    const first = { role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false };
    emitAsks(source, [first]);
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Later" }));
    expect(needsYou()).toBeNull();
    emitAsks(source, [first]);
    expect(needsYou()).toBeNull();

    emitAsks(source, [{ ...first, permissions: [permission(1), permission(2, "git push")] }]);
    expect(needsYou()).toHaveTextContent("The build agent asks to run git push");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(needsYou()).toBeNull();
  });

  it("stays closed for an ask put off with Later once its project is opened again, the run shown keeping its typed message", async () => {
    stubServer({}, { spec: "> done\n" });
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const source = FakeEventSource.last;
    const agents = [
      { role: "spec", name: "spec-c0ffee", kind: "claude" },
      { role: "build", name: "build-c0ffee", kind: "codex" },
    ];
    const blocked = { ...recordThrough(RUN, "the Builder blocked"), agents };
    act(() => source.emit("record", { run: RUN, record: blocked }));
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Later" }));
    fireEvent.click(runButton(RUN));
    showAgents();
    fireEvent.click(screen.getByRole("tab", { name: "spec" }));
    fireEvent.change(await screen.findByLabelText("Message to the spec agent"), { target: { value: "per client" } });

    await openProject("~/proj");
    const again = FakeEventSource.last;
    expect(again).not.toBe(source);
    act(() => again.emit("open"));
    act(() => again.emit("record", { run: RUN, record: blocked }));
    act(() => again.emit("listed", {}));
    expect(needsYou()).toBeNull();
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("per client");
  });

  it("sends a message to an agent that waits for one", async () => {
    const answers: FakeAnswers = {};
    const source = await openNeedsYou(answers);
    emitAsks(source, [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }]);
    const dialog = needsYou() as HTMLElement;
    const box = within(dialog).getByLabelText("Message to the build agent");
    expect(box).toHaveFocus();
    fireEvent.change(box, { target: { value: "Go on with the tests" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText("The build agent has your message.")).toBeInTheDocument();
    expect(answers.posts).toEqual([{ path: "/agent/message", run: RUN, role: "build", body: { text: "Go on with the tests" } }]);
  });

  it("opens the run on the asking agent's tab", async () => {
    const source = await openNeedsYou();
    emitAsks(source, [{ role: "spec", permissions: [permission(1)], waiting: null, message: null, message_cut: false }]);
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Open run" }));
    expect(needsYou()).toBeNull();
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(within(detail).getByRole("tab", { name: "spec", selected: true })).toHaveFocus();
  });

  it("opens the run of an ask in another project's tab with the focus on its agent's tab", async () => {
    const source = await openNeedsYou();
    await openProject("~/other");
    emitAsks(source, [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }]);
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Open run" }));
    expect(needsYou()).toBeNull();
    expect(projectTab("proj")).toHaveAttribute("aria-selected", "true");
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(within(detail).getByRole("tab", { name: "build", selected: true })).toHaveFocus();
  });

  it("opens the run of a question in another project's tab with the focus on its Agents tab while it lists no agent", async () => {
    const source = await openNeedsYou();
    await openProject("~/other");
    const blocked = recordThrough(RUN, "the Builder blocked");
    const waiting = { reason: "blocked", detail: "may the bucket hold 50?" };
    act(() => source.emit("record", { run: RUN, record: { ...blocked, agents: [], waiting } }));
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Open run" }));
    const detail = screen.getByRole("region", { name: "run c0ffee" });
    expect(within(detail).getByRole("tab", { name: "Agents · 0", selected: true })).toHaveFocus();
  });

  it("does not open for an ask the user sees on its agent's tab, nor once they leave it, but does for a new one", async () => {
    const source = await openNeedsYou();
    const first = { role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false };
    emitAsks(source, []);
    fireEvent.click(runButton(RUN));
    showAgents();
    emitAsks(source, [first]);
    expect(needsYou()).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "‹ Runs" }));
    expect(needsYou()).toBeNull();
    emitAsks(source, [{ ...first, permissions: [permission(1), permission(2, "git push")] }]);
    expect(needsYou()).toHaveTextContent("The build agent asks to run git push");
    // The ask seen on the agent's tab is among the N, as any shown ask is.
    expect(needsYou()).toHaveTextContent("2 of 2");
  });

  it("opens again for a role's next wait for a message, once the one answered is gone", async () => {
    const source = await openNeedsYou();
    const waiting = [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }];
    emitAsks(source, waiting);
    const dialog = needsYou() as HTMLElement;
    fireEvent.change(within(dialog).getByLabelText("Message to the build agent"), { target: { value: "Go on" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText("The build agent has your message.")).toBeInTheDocument();
    emitAsks(source, []);
    expect(needsYou()).toBeNull();

    emitAsks(source, waiting);
    expect(within(needsYou() as HTMLElement).getByLabelText("Message to the build agent")).toHaveValue("");
  });

  it("opens again for a herdr role's next question, though no record without the first came between", async () => {
    const source = await openNeedsYou();
    act(() => source.replayOne("the Builder blocked"));
    fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Later" }));
    const blocked = recordThrough(RUN, "the Builder blocked");
    const waiting = { reason: "blocked", detail: "may the bucket hold 50?" };
    act(() => source.emit("record", { run: RUN, record: { ...blocked, waiting } }));
    expect(needsYou()).toHaveTextContent("The build agent is blocked and asks: may the bucket hold 50?");
  });

  it("waits for the run form to close", async () => {
    const source = await openNeedsYou();
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
    emitAsks(source, [{ role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false }]);
    expect(needsYou()).toBeNull();

    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "New run" })).toBeNull();
    expect(needsYou()).not.toBeNull();
  });

  it("shows a herdr run's question with no way to answer it but the run", async () => {
    const source = await openNeedsYou();
    act(() => source.replayOne("the Builder blocked"));
    const dialog = needsYou() as HTMLElement;
    expect(dialog).toHaveTextContent("The build agent is blocked and asks: should the limit be per client or global?");
    expect(within(dialog).getAllByRole("button").map((b) => b.textContent)).toEqual(["Open run", "Later"]);
    expect(within(dialog).queryByRole("textbox")).toBeNull();
  });

  describe("on the desktop", () => {
    const ask = [{ role: "build", permissions: [permission(1)], waiting: null, message: null, message_cut: false }];
    const notified = () => invoke.mock.calls.filter(([command]) => command === "plugin:notification|notify").map(([, args]) => args);

    beforeEach(() => {
      invoke.mockReset().mockResolvedValue(undefined);
    });

    /** The app in a window without the focus, its stream showing DONE. */
    async function openUnfocused() {
      const appWindow = new FakeWindow();
      appWindow.focused = false;
      return { appWindow, source: await openNeedsYou({}, appWindow) };
    }

    it("notifies once and asks for attention for an ask that comes while the window is not focused", async () => {
      const { appWindow, source } = await openUnfocused();
      emitAsks(source, ask);
      await waitFor(() => expect(appWindow.attention).toEqual([UserAttentionType.Informational]));
      expect(notified()).toEqual([{ options: { title: NEEDS_YOU, body: "The build agent asks to run cargo test." } }]);

      emitAsks(source, ask);
      fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Later" }));
      emitAsks(source, ask);
      await act(async () => {});
      expect(appWindow.attention).toHaveLength(1);
      expect(notified()).toHaveLength(1);
    });

    it("tells nothing again of a closed tab's ask once its project opens again asking nothing", async () => {
      const { source } = await openUnfocused();
      emitAsks(source, ask);
      await waitFor(() => expect(notified()).toHaveLength(1));
      fireEvent.click(within(needsYou() as HTMLElement).getByRole("button", { name: "Later" }));

      fireEvent.click(screen.getByRole("button", { name: "Close /home/me/proj" }));
      await openProject("~/proj");
      await act(async () => {});
      expect(notified()).toHaveLength(1);
      expect(needsYou()).toBeNull();
    });

    it("stops asking for attention once the window has the focus", async () => {
      const { appWindow, source } = await openUnfocused();
      emitAsks(source, ask);
      await waitFor(() => expect(appWindow.attention).toHaveLength(1));
      fireEvent.focus(window);
      fireEvent.focus(window);
      expect(appWindow.attention).toEqual([UserAttentionType.Informational, null]);
    });

    it("tells nothing of an ask that came while the window was focused, even once it is not", async () => {
      const appWindow = new FakeWindow();
      const source = await openNeedsYou({}, appWindow);
      emitAsks(source, ask);
      await act(async () => {});
      appWindow.focused = false;
      emitAsks(source, ask);
      await act(async () => {});
      expect(appWindow.attention).toEqual([]);
      expect(notified()).toEqual([]);
    });

    it("notifies of an ask on the agent's tab shown when the window is not focused", async () => {
      const { appWindow, source } = await openUnfocused();
      emitAsks(source, []);
      fireEvent.click(runButton(RUN));
      showAgents();
      emitAsks(source, ask);
      await waitFor(() => expect(notified()).toHaveLength(1));
      expect(appWindow.attention).toHaveLength(1);
    });

    it("asks for attention though the notification fails, and warns of it", async () => {
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      invoke.mockRejectedValue("no notification daemon");
      const { appWindow, source } = await openUnfocused();
      emitAsks(source, ask);
      await waitFor(() => expect(warn).toHaveBeenCalledWith("could not tell the desktop of an ask:", "no notification daemon"));
      expect(appWindow.attention).toHaveLength(1);
      warn.mockRestore();
    });
  });
});

describe("a window whose close cannot be guarded", () => {
  it("says so under the top bar, above the project tabs", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    stubServer({});
    const win = new FakeWindow();
    win.listenError = "event.listen not allowed";
    const { container } = render(<App connect={connect} appWindow={win} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent("Closing the window is not guarded");
    const topBar = container.querySelector(".top-bar");
    expect(topBar?.compareDocumentPosition(notice)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    expect(notice.compareDocumentPosition(screen.getByRole("tablist"))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    warn.mockRestore();
  });
});

describe("the keys", () => {
  /** Presses key with the platform's modifier (Ctrl, or with mac Cmd) in the element that has the focus, init adding to
   * the event, as the keydown reaches the window through it. code is the letter's or digit's key, or key itself. */
  function press(key: string, init: KeyboardEventInit = {}, mac = false) {
    const code = /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : /^\d$/.test(key) ? `Digit${key}` : key;
    fireEvent.keyDown(document.activeElement ?? document.body, { key, code, ...(mac ? { metaKey: true } : { ctrlKey: true }), ...init });
  }

  const filterField = () => screen.getByRole("searchbox", { name: "Filter runs" });
  const newRun = () => screen.queryByRole("dialog", { name: "New run" });
  const later = () => fireEvent.click(within(screen.getByRole("dialog", { name: /needs you$/ })).getByRole("button", { name: "Later" }));

  it("opens New run with Ctrl+N from the runs filter, a text field", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    filterField().focus();
    press("n");
    expect(newRun()).not.toBeNull();
    expect(await screen.findByRole("dialog", { name: "New run" })).toBeInTheDocument();
  });

  it("takes Cmd on macOS, not Ctrl, and Ctrl elsewhere, not Cmd", async () => {
    await openApp();
    press("n", {}, true);
    expect(newRun()).toBeNull();

    vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    try {
      press("n");
      expect(newRun()).toBeNull();
      press("n", {}, true);
      expect(newRun()).not.toBeNull();
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("does nothing while another dialog is open, nor during an input method's composition", async () => {
    await openApp();
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    const settings = screen.getByRole("dialog", { name: "Settings" });
    press("n");
    press("k");
    expect(newRun()).toBeNull();
    expect(filterField()).not.toHaveFocus();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(settings).not.toBeInTheDocument();

    filterField().focus();
    press("n", { isComposing: true });
    expect(newRun()).toBeNull();
  });

  it("does nothing with New run… disabled by a problem with the project", async () => {
    const { source } = await openApp();
    act(() => source.emit("problem", { error: "ssh: connection refused" }));
    expect(screen.getByRole("button", { name: "New run…" })).toBeDisabled();
    press("n");
    expect(newRun()).toBeNull();
  });

  it("shows project tab n with Ctrl+n, the focus on its tab, and does nothing for a tab not there", async () => {
    await openApp();
    await openProject("~/other");
    filterField().focus();
    press("1");
    expect(projectTab("proj")).toHaveAttribute("aria-selected", "true");
    expect(projectTab("proj")).toHaveFocus();
    press("2");
    expect(projectTab("other")).toHaveAttribute("aria-selected", "true");
    expect(projectTab("other")).toHaveFocus();
    press("3");
    expect(projectTab("other")).toHaveAttribute("aria-selected", "true");
  });

  it("goes with Ctrl+J to the next ask on its agent's tab, across projects, in the needs-you dialog's order, wrapping round", async () => {
    stubServer({}, {}, {}, {}, {}, {}, {}, {}, {}, {});
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    const proj = FakeEventSource.last;
    act(() => proj.replay("the stream opened"));
    await openProject("~/other");
    const other = FakeEventSource.last;
    const building = recordThrough(RUN, "the spec was written and the build started");
    const waits = (role: string) => ({ role, permissions: [], waiting: "idle", message: null, message_cut: false });
    act(() => proj.emit("record", { run: RUN, record: { ...building, backend: "acp", asks: [waits("build"), waits("spec")] } }));
    // An older run, so asked of first, in the other project.
    const older = "20261024-080000-f00d00";
    act(() => other.emit("record", { run: older, record: { ...building, id: older, key: "f00d00", backend: "acp", asks: [waits("build")] } }));
    later();

    /** The project tab shown, the run in detail and its agent tab chosen, by name; and that agent tab. */
    const inView = () => {
      const detail = screen.getByRole("region", { name: /^run / });
      const agent = within(detail).getByRole("tab", { selected: true, name: /^(build|spec)$/ });
      const project = screen.getByRole("tab", { selected: true, name: /^(proj|other)/ }).querySelector(".tab-name")?.textContent;
      return { shown: [project, detail.getAttribute("aria-label"), agent.textContent], agent };
    };
    press("j");
    expect(inView().shown).toEqual(["other", "run f00d00", "build"]);
    expect(inView().agent).toHaveFocus();
    press("j");
    expect(inView().shown).toEqual(["proj", "run c0ffee", "build"]);
    expect(inView().agent).toHaveFocus();
    press("j");
    expect(inView().shown).toEqual(["proj", "run c0ffee", "spec"]);
    press("j");
    expect(inView().shown).toEqual(["other", "run f00d00", "build"]);
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("does nothing with Ctrl+J or Ctrl+K while the needs-you dialog is open", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    const building = recordThrough(RUN, "the spec was written and the build started");
    const asks = [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }];
    act(() => source.emit("record", { run: RUN, record: { ...building, backend: "acp", asks } }));
    const dialog = screen.getByRole("dialog", { name: "Run c0ffee needs you" });
    press("j");
    press("k");
    expect(dialog).toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "run c0ffee" })).toBeNull();
    expect(filterField()).not.toHaveFocus();
  });

  it("takes Cmd for J, K, N and Enter on macOS too", async () => {
    vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");
    try {
      const start: FakeStart = {};
      stubServer({}, {}, {}, start);
      render(<App connect={connect} appWindow={new FakeWindow()} />);
      await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
      const source = FakeEventSource.last;
      act(() => source.replay("the stream opened"));
      const building = recordThrough(RUN, "the spec was written and the build started");
      const asks = [{ role: "build", permissions: [], waiting: "idle", message: null, message_cut: false }];
      act(() => source.emit("record", { run: RUN, record: { ...building, backend: "acp", asks } }));
      later();

      press("j", {}, true);
      const detail = screen.getByRole("region", { name: "run c0ffee" });
      expect(within(detail).getByRole("tab", { name: "build", selected: true })).toHaveFocus();
      press("k", {}, true);
      expect(filterField()).toHaveFocus();
      press("n", {}, true);
      const form = await screen.findByRole("dialog", { name: "New run" });
      await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
      fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
      press("Enter", {}, true);
      await waitFor(() => expect(newRun()).toBeNull());
      expect(start.requests).toHaveLength(1);
    } finally {
      vi.restoreAllMocks();
    }
  });

  it("does nothing with Ctrl+J while nothing asks", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    filterField().focus();
    press("j");
    expect(filterField()).toHaveFocus();
  });

  it("focuses the runs filter with Ctrl+K, going back to the list from a run's detail in a narrow window", async () => {
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    fireEvent.click(runButton(DONE));
    expect(screen.getByRole("region", { name: "run beef00" })).toBeInTheDocument();
    press("k");
    expect(screen.queryByRole("region", { name: "run beef00" })).toBeNull();
    expect(filterField()).toHaveFocus();
  });

  it("focuses the runs filter with Ctrl+K beside a run's detail in a wide window, keeping the detail", async () => {
    vi.stubGlobal("matchMedia", (query: string) => (query === "(min-width: 1000px)" ? fakeMediaQuery(true) : quietMediaQuery(query)));
    const { source } = await openApp();
    act(() => source.replay("the stream opened"));
    fireEvent.click(runButton(DONE));
    press("k");
    expect(screen.getByRole("region", { name: "run beef00" })).toBeInTheDocument();
    expect(filterField()).toHaveFocus();
  });

  describe("Ctrl+Enter", () => {
    async function openForm(start: FakeStart) {
      stubServer({}, {}, {}, start);
      render(<App connect={connect} appWindow={new FakeWindow()} />);
      await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
      press("n");
      const form = await screen.findByRole("dialog", { name: "New run" });
      await waitFor(() => expect(within(form).queryByText("Reading the workflows…")).not.toBeInTheDocument());
      return form;
    }

    it("starts the run from the New run form's task", async () => {
      const start: FakeStart = {};
      const form = await openForm(start);
      const task = within(form).getByLabelText("Task");
      fireEvent.change(task, { target: { value: "Add a rate limiter" } });
      expect(task).toHaveFocus();
      press("Enter");
      await waitFor(() => expect(newRun()).toBeNull());
      expect(start.requests).toEqual([
        { cwd: "/home/me/proj", body: { task: "Add a rate limiter", workflow: "default", permission_mode: "default", no_pr: false, worktree: true, quality_gate: false } },
      ]);
    });

    it("starts nothing without a task, nor during an input method's composition", async () => {
      const start: FakeStart = {};
      const form = await openForm(start);
      press("Enter");
      fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
      press("Enter", { isComposing: true });
      expect(newRun()).not.toBeNull();
      expect(start.requests).toBeUndefined();
    });

    it("starts nothing from a dialog in front of the form", async () => {
      const start: FakeStart = {};
      const form = await openForm(start);
      fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "Add a rate limiter" } });
      fireEvent.keyDown(window, { key: "Escape" });
      const discard = screen.getByRole("dialog", { name: "Discard the task?" });
      expect(within(discard).getByRole("button", { name: "Keep editing" })).toHaveFocus();
      press("Enter");
      expect(start.requests).toBeUndefined();
      expect(discard).toBeInTheDocument();
    });

    it("does nothing outside the form", async () => {
      const start: FakeStart = {};
      stubServer({}, {}, {}, start);
      render(<App connect={connect} appWindow={new FakeWindow()} />);
      await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
      filterField().focus();
      press("Enter");
      expect(screen.queryByRole("dialog")).toBeNull();
      expect(start.requests).toBeUndefined();
    });
  });

  it("are listed in Settings, with Ctrl off macOS", async () => {
    await openApp();
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    const keys = within(screen.getByRole("dialog", { name: "Settings" })).getByRole("group", { name: "Keys" });
    expect(within(keys).getAllByRole("rowheader").map((h) => h.textContent)).toEqual(["Ctrl+N", "Ctrl+1 … Ctrl+9", "Ctrl+J", "Ctrl+K", "Ctrl+Enter"]);
    expect(within(keys).getByRole("row", { name: /Ctrl\+K/ })).toHaveTextContent("Find runs: the runs filter");
  });
});
