// The clean-up dialog, opened from the overview of an app on the fake server.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { CONNECTION, FakeEventSource, FakeWindow, RECORDED, stubServer, type FakeClose } from "../test/fakes";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const RUN = "20261024-140000-c0ffee";
const DONE = "20261024-090000-beef00";
const connect = () => Promise.resolve(CONNECTION);

function row(run: string): HTMLElement {
  const element = document.querySelector<HTMLElement>(`li.run-row[data-run="${run}"]`);
  if (!element) {
    throw new Error(`no row for ${run}`);
  }
  return element;
}


describe("cleaning up runs", () => {
  const LOST = "20261024-100000-dead00";
  const OLD = "20261023-080000-0ld000";
  const PREVIEW = [
    { run: DONE, outcome: "closed", detail: "close workspace w1", discarded: [] },
    { run: LOST, outcome: "closed", detail: "delete worktree /wt/dead00; delete branch orchestrator/x-dead00", discarded: [" M app.py", "?? new.py"] },
    { run: RUN, outcome: "skipped", detail: `run ${RUN} is still running (beat 3s ago); stop it before closing it`, discarded: [] },
    { run: OLD, outcome: "already closed", detail: "workspace closed", discarded: [] },
  ] as const;

  /** The app, its stream having listed DONE, with the dialog just opened, its dry run not yet answered. */
  async function startCleanUp(close: FakeClose) {
    stubServer({}, {}, {}, {}, close);
    render(<App connect={connect} appWindow={new FakeWindow()} />);
    await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
    act(() => FakeEventSource.last.replay("the stream opened"));
    fireEvent.click(screen.getByRole("button", { name: "Clean up runs…" }));
    return screen.getByRole("dialog", { name: "Clean up runs" });
  }

  /** As startCleanUp, once the dialog's dry run is answered. */
  async function openCleanUp(close: FakeClose) {
    const dialog = await startCleanUp(close);
    await waitFor(() => expect(within(dialog).queryByText("Looking at the runs…")).not.toBeInTheDocument());
    return dialog;
  }

  /** The dialog's line for run. */
  function line(dialog: HTMLElement, run: string): HTMLElement {
    const element = dialog.querySelector<HTMLElement>(`li[data-run="${run}"]`);
    if (!element) {
      throw new Error(`no line for ${run}`);
    }
    return element;
  }

  it("opens focused on Cancel, and closes on Escape", async () => {
    const dialog = await openCleanUp({ preview: [...PREVIEW].map((r) => ({ ...r, discarded: [...r.discarded] })) });
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Clean up runs" })).not.toBeInTheDocument();
  });

  it("lists what closing each run would do, by its task, and the changes that go with a worktree", async () => {
    const close: FakeClose = { preview: [...PREVIEW].map((r) => ({ ...r, discarded: [...r.discarded] })) };
    const dialog = await openCleanUp(close);
    expect(line(dialog, DONE).textContent).toBe("close add a token-bucket rate limiter to the API client (beef00, started 2026-10-24 09:00): close workspace w1");
    expect(line(dialog, LOST)).toHaveAttribute("data-state", "ok");
    expect(within(line(dialog, LOST)).getByText(LOST)).toBeInTheDocument();
    expect(within(line(dialog, LOST)).getByText("Uncommitted changes that go with the worktree:")).toBeInTheDocument();
    expect(line(dialog, LOST).querySelector("pre")?.textContent).toBe(" M app.py\n?? new.py");
    expect(line(dialog, RUN).textContent).toContain("skip");
    expect(line(dialog, RUN).textContent).toContain("is still running");
    expect(dialog.querySelector(`li[data-run="${OLD}"]`)).toBeNull();
    expect(within(dialog).getByText("1 run was closed before.")).toBeInTheDocument();
    expect(close.requests).toEqual([{ cwd: "/home/me/proj", body: { dry_run: true } }]);
  });

  it("closes the runs on Close, and shows each one's result, a failure with its run", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const closed = [
      { run: DONE, outcome: "closed", detail: "workspace closed", discarded: [] },
      { run: LOST, outcome: "failed", detail: "git worktree remove failed: permission denied", discarded: [] },
      { run: RUN, outcome: "skipped", detail: "still running", discarded: [] },
    ] as FakeClose["closed"];
    const close: FakeClose = { preview: [...PREVIEW].map((r) => ({ ...r, discarded: [...r.discarded] })), closed, held };
    const dialog = await openCleanUp(close);
    fireEvent.click(within(dialog).getByRole("button", { name: "Clean up 2 runs" }));
    expect(within(dialog).getByText("Closing…")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Done" })).toBeDisabled();
    expect(within(dialog).queryByRole("button", { name: /^Clean up \d/ })).not.toBeInTheDocument();
    release();
    await waitFor(() => expect(within(dialog).queryByText("Closing…")).not.toBeInTheDocument());
    // Clean up sends the runs the preview would close, as it showed them, so that the server closes no other.
    expect(close.requests?.map((r) => r.body)).toEqual([
      { dry_run: true },
      { close: [PREVIEW[0], PREVIEW[1]].map(({ run, detail, discarded }) => ({ run, detail, discarded: [...discarded] })) },
    ]);
    expect(line(dialog, DONE).textContent).toContain("closed");
    expect(line(dialog, LOST)).toHaveAttribute("data-state", "missing");
    expect(line(dialog, LOST).textContent).toBe(`failed ${LOST}: git worktree remove failed: permission denied`);
    fireEvent.click(within(dialog).getByRole("button", { name: "Done" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();

    // The overview follows the close through its stream, which sends the run's state.json as closing recorded it:
    // the closed run leaves the overview, and shows again among the closed ones.
    const done = RECORDED[0]?.events.find((e) => e.kind === "record")?.record as Record<string, unknown>;
    act(() => FakeEventSource.last.emit("record", { run: DONE, record: { ...done, closed: "workspace closed" } }));
    expect(document.querySelector(`li.run-row[data-run="${DONE}"]`)).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: /^Closed · / }));
    expect(row(DONE).textContent).toContain("closed: workspace closed");
  });

  it("says there is nothing to close, and offers no Close", async () => {
    const close: FakeClose = { preview: [{ ...PREVIEW[2], discarded: [] }, { ...PREVIEW[3], discarded: [] }] };
    const dialog = await openCleanUp(close);
    expect(within(dialog).getByText("Nothing to close.")).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /^Clean up \d/ })).not.toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(close.requests).toHaveLength(1);
  });

  it("says which runs could not be looked at, as a status that leaves the focus on Cancel, and offers Close only for the others", async () => {
    const unread = { run: LOST, outcome: "failed", detail: "herdr server_error: herdr is down", discarded: [] } as const;
    // A polite live region says what changes in it, not what it was mounted holding: it is there, empty, while the
    // dry run is looked at, and the same element takes the line.
    const alone = await startCleanUp({ preview: [{ ...unread, discarded: [] }] });
    expect(within(alone).getByText("Looking at the runs…")).toBeInTheDocument();
    const status = within(alone).getByRole("status");
    expect(status).toBeEmptyDOMElement();
    await waitFor(() => expect(within(alone).queryByText("Looking at the runs…")).not.toBeInTheDocument());
    expect(within(alone).getByRole("status")).toBe(status);
    expect(status).toHaveTextContent(/^1 run could not be looked at, so it stays open\.$/);
    expect(within(status).getByText("1 run could not be looked at, so it stays open.")).toHaveClass("problem");
    expect(within(alone).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect(within(alone).queryByText("Nothing to close.")).not.toBeInTheDocument();
    expect(within(alone).queryByRole("button", { name: /^Clean up \d/ })).not.toBeInTheDocument();
    cleanup();

    const beside = await openCleanUp({ preview: [{ ...PREVIEW[0], discarded: [] }, { ...unread, discarded: [] }] });
    expect(within(beside).getByText("1 run could not be looked at, so it stays open.")).toBeInTheDocument();
    expect(within(beside).getByRole("button", { name: "Clean up 1 run" })).toBeInTheDocument();
  });

  it("shows why the runs could not be looked at", async () => {
    const dialog = await openCleanUp({ error: "ssh: connection refused" });
    expect(within(dialog).getByRole("alert")).toHaveTextContent(/^ssh: connection refused$/);
    expect(within(dialog).queryByText("Nothing to close.")).not.toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: /^Clean up \d/ })).not.toBeInTheDocument();
  });
});
