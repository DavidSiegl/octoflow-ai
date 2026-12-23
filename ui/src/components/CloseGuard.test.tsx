import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { App } from "../App";
import type { Api, Project, StoppedRun } from "../api";
import { UnsavedWork } from "../unsaved";
import { CLOSE_CHECK_WAIT, CloseGuard } from "./CloseGuard";
import { CONNECTION, FakeEventSource, FakeWindow, stubServer, type FakeStop } from "../test/fakes";

const invoke = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const RUN = "20261024-140000-c0ffee";
const OTHER = "20261024-150000-0ff1ce";

/** The app on a server whose /stop and /close-choice answer as stop says, in win, a window the test closes. */
async function openApp<W extends FakeWindow = FakeWindow>(stop: FakeStop, win: W = new FakeWindow() as W) {
  stubServer({}, {}, {}, {}, {}, {}, {}, {}, stop);
  render(<App connect={() => Promise.resolve(CONNECTION)} appWindow={win} />);
  await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
  return win;
}

/** A FakeWindow whose destroy does not close it until release is called; `destroys` counts the calls to destroy. */
class HeldWindow extends FakeWindow {
  destroys = 0;
  release = () => {};
  private held = new Promise<void>((resolve) => (this.release = resolve));

  override destroy(): Promise<void> {
    this.destroys++;
    return this.held.then(() => super.destroy());
  }
}

/** Advance the fake timers by CLOSE_CHECK_WAIT, so that a stop under way offers Close anyway. */
async function waitOutStop() {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
  });
}

/** Ask win to close, and settle what the app does about it. */
async function close(win: FakeWindow) {
  await act(() => win.requestClose());
}

describe("closing the app", () => {
  it("closes at once with no run running", async () => {
    const stop: FakeStop = {};
    const win = await openApp(stop);
    await close(win);
    expect(win.destroyed).toBe(true);
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(stop.stops).toBeUndefined();
  });

  it("asks with runs running, focused on Keep running, which closes without stopping them", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }, { run: OTHER, error: null }] };
    const win = await openApp(stop);
    await close(win);
    expect(win.destroyed).toBe(false);
    const dialog = screen.getByRole("dialog", { name: "Close the app?" });
    expect(dialog).toHaveTextContent(`2 runs are running: ${RUN}, ${OTHER}.`);
    const keep = within(dialog).getByRole("button", { name: "Keep running" });
    expect(keep).toHaveFocus();
    fireEvent.click(keep);
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBeUndefined();
    expect(stop.choice).toBeUndefined();
  });

  it("stays open on Stay open, and on Escape, keeping the runs running and asking again at the next close", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("checkbox", { name: "Don't ask again" }));
    fireEvent.click(screen.getByRole("button", { name: "Stay open" }));
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    await close(win);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(win.destroyed).toBe(false);
    expect(stop.stops).toBeUndefined();
    expect(stop.choice).toBeUndefined();
  });

  it("closes only the close dialog on Escape, not a dialog behind it", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    await close(win);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument());
  });

  it("closes the front dialog only, on an Escape held down", async () => {
    const win = await openApp({ running: [{ run: RUN, error: null }] });
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    await screen.findByRole("dialog", { name: "Settings" });
    await close(win);
    fireEvent.keyDown(window, { key: "Escape" });
    fireEvent.keyDown(window, { key: "Escape", repeat: true });
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();
  });

  it("shows that it is looking for runs running while the server is asked, and waits there on a second close", async () => {
    let answer = () => {};
    const stop: FakeStop = { running: [{ run: RUN, error: null }], previewHeld: new Promise<void>((resolve) => (answer = resolve)) };
    const win = await openApp(stop);
    // Two closes in one tick, before React renders the first one's check.
    let first: Promise<void> = Promise.resolve();
    let second: Promise<void> = Promise.resolve();
    act(() => {
      first = win.requestClose();
      second = win.requestClose();
    });
    expect(screen.getByRole("dialog", { name: "Close the app?" })).toHaveTextContent("Looking for runs still running…");
    await act(() => second);
    expect(win.destroyed).toBe(false);
    answer();
    await act(() => first);
    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).not.toHaveTextContent("Looking for runs still running…");
    expect(ask).toHaveTextContent(`1 run is running: ${RUN}.`);
    expect(win.destroyed).toBe(false);
  });

  it("asks before dropping a workflow's unsaved changes, and keeps them on Stay open", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "Workflows…" }));
    const list = screen.getByRole("dialog", { name: "Workflows" });
    fireEvent.click(within(await within(list).findByRole("listitem", { name: "workflow tdd" })).getByRole("button", { name: "Edit…" }));
    const editor = await screen.findByRole("dialog", { name: "tdd" });
    fireEvent.change(await within(editor).findByLabelText("Description"), { target: { value: "Changed." } });
    await close(win);
    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).toHaveTextContent("the changes to tdd");
    const stay = within(ask).getByRole("button", { name: "Stay open" });
    expect(stay).toHaveFocus();
    fireEvent.click(stay);
    expect(win.destroyed).toBe(false);
    expect(within(editor).getByLabelText("Description")).toHaveValue("Changed.");
    await close(win);
    fireEvent.click(within(screen.getByRole("dialog", { name: "Close the app?" })).getByRole("button", { name: "Discard and close" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
  });

  it("asks about a task typed into New run, then about the runs running", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "a task" } });
    await close(win);
    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).toHaveTextContent("the task typed into New run");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(within(form).getByLabelText("Task")).toHaveValue("a task");
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(win.destroyed).toBe(false);
    // The question about the runs replaces the one about unsaved work, and the one saying it is looking for them.
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Close the app?" })).toHaveTextContent(`1 run is running: ${RUN}.`));
    fireEvent.click(within(screen.getByRole("dialog", { name: "Close the app?" })).getByRole("button", { name: "Keep running" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
  });

  it("asks about a task New run kept from before the app restarted", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    fireEvent.change(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task"), { target: { value: "a task" } });
    cleanup();
    await openApp({}, win);
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    expect(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task")).toHaveValue("a task");

    await close(win);

    expect(screen.getByRole("dialog", { name: "Close the app?" })).toHaveTextContent("the task typed into New run");
  });

  it("says a task typed into New run is kept for the next start, not dropped, and opens New run with it after the close", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    fireEvent.change(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task"), { target: { value: "a task" } });

    await close(win);

    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).toHaveTextContent("Kept on this computer for the next start:the task typed into New run");
    expect(ask).not.toHaveTextContent(/drop|lost|discard/i);
    expect(within(ask).queryByRole("button", { name: /discard/i })).toBeNull();
    fireEvent.click(within(ask).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    cleanup();
    await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    expect(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task")).toHaveValue("a task");
  });

  it("says an issue number typed into New run is dropped", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    fireEvent.click(within(form).getByRole("radio", { name: "A GitHub issue" }));
    fireEvent.change(within(form).getByLabelText("Issue number"), { target: { value: "7" } });

    await close(win);

    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).toHaveTextContent("Closing the app drops what is not saved:the issue number typed into New run");
    expect(within(ask).getByRole("button", { name: "Discard and close" })).toHaveClass("danger");
  });

  it("lists a workflow's changes as dropped and a task as kept when it holds both, with Discard and close", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    const form = await screen.findByRole("dialog", { name: "New run" });
    fireEvent.change(within(form).getByLabelText("Task"), { target: { value: "a task" } });
    fireEvent.change(await within(form).findByLabelText("Workflow"), { target: { value: "tdd" } });
    fireEvent.click(within(form).getByRole("button", { name: "Edit…" }));
    const editor = await screen.findByRole("dialog", { name: "tdd" });
    fireEvent.change(await within(editor).findByLabelText("Description"), { target: { value: "Changed." } });

    await close(win);

    const ask = screen.getByRole("dialog", { name: "Close the app?" });
    expect(ask).toHaveTextContent(
      "Closing the app drops what is not saved:the changes to tddKept on this computer for the next start:the task typed into New run",
    );
    expect(within(ask).getByRole("button", { name: "Discard and close" })).toHaveClass("danger");
  });

  it("asks about unsaved work before the server answers, and about the runs as they are once it is discarded", async () => {
    let answer = () => {};
    const stop: FakeStop = { running: [{ run: RUN, error: null }], previewHeld: new Promise<void>((resolve) => (answer = resolve)) };
    const win = await openApp(stop);
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    fireEvent.change(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task"), { target: { value: "a task" } });
    // The server holds its answer about the runs: a close that waited on it would not settle.
    await close(win);
    expect(screen.getByRole("dialog", { name: "Close the app?" })).toHaveTextContent("Kept on this computer for the next start:");
    stop.running = [];
    answer();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(screen.queryByRole("button", { name: "Keep running" })).not.toBeInTheDocument();
  });

  it("does not ask about a task left empty", async () => {
    const win = await openApp({});
    fireEvent.click(screen.getByRole("button", { name: "New run…" }));
    fireEvent.change(within(await screen.findByRole("dialog", { name: "New run" })).getByLabelText("Task"), { target: { value: "  " } });
    await close(win);
    expect(win.destroyed).toBe(true);
  });

  it("stops the runs on Stop all, then closes", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const stop: FakeStop = { running: [{ run: RUN, error: null }], held };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    expect(await screen.findByText("Stopping 1 run…")).toBeInTheDocument();
    expect(win.destroyed).toBe(false);
    release();
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
  });

  it("saves the choice made with Don't ask again", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("checkbox", { name: "Don't ask again" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.choice).toBe("keep");
  });

  it("acts on the first choice clicked only, while it is being saved", async () => {
    let release = () => {};
    const stop: FakeStop = { running: [{ run: RUN, error: null }], saveHeld: new Promise((resolve) => (release = resolve)) };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("checkbox", { name: "Don't ask again" }));
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    fireEvent.click(screen.getByRole("button", { name: "Keep running" }));

    expect(screen.getByRole("button", { name: "Stop all" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Keep running" })).toBeDisabled();
    expect(screen.getByRole("checkbox", { name: "Don't ask again" })).toBeDisabled();
    await act(async () => release());
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.saves).toEqual(["stop"]);
    expect(stop.stops).toBe(1);
  });

  it("acts on the first choice clicked only, with Don't ask again unticked", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await close(win);
    const stopAll = screen.getByRole("button", { name: "Stop all" });
    const keep = screen.getByRole("button", { name: "Keep running" });
    expect(stopAll).toHaveClass("danger");
    fireEvent.click(stopAll);
    fireEvent.click(keep);
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
    expect(stop.saves ?? []).toEqual([]);
  });

  it("acts on a choice whose save is not answered within CLOSE_CHECK_WAIT", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], saveHeld: new Promise<void>(() => {}) };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("checkbox", { name: "Don't ask again" }));
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
      });
    } finally {
      vi.useRealTimers();
    }
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops ?? 0).toBe(0);
  });

  it("closes without asking or stopping once Keep running was remembered", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], choice: "keep" };
    const win = await openApp(stop);
    await close(win);
    expect(win.destroyed).toBe(true);
    expect(stop.stops).toBeUndefined();
  });

  it("stops without asking once Stop all was remembered", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], choice: "stop" };
    const win = await openApp(stop);
    await close(win);
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
  });

  it("closes at once when the server cannot say whether runs are running", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], choiceError: "permission denied" };
    const win = await openApp(stop);
    await close(win);
    expect(win.destroyed).toBe(true);
  });

  it("closes once the server has not said within CLOSE_CHECK_WAIT whether runs are running", async () => {
    const previewHeld = new Promise<void>(() => {});
    const win = await openApp({ running: [{ run: RUN, error: null }], previewHeld });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await act(async () => {
        const closing = win.requestClose();
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
        await closing;
      });
    } finally {
      vi.useRealTimers();
    }
    expect(win.destroyed).toBe(true);
  });

  it("offers Close anyway once a stop has not been answered within CLOSE_CHECK_WAIT", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], held: new Promise<void>(() => {}) };
    const win = await openApp(stop);
    await close(win);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
      const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
      expect(within(dialog).queryByRole("button", { name: "Close anyway" })).not.toBeInTheDocument();
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
      });
      expect(dialog).toHaveTextContent("Stopping 1 run…");
      expect(dialog).toHaveTextContent("Closing now leaves running each run it has not stopped");
      // It came without being asked for, so it does not take the focus: a key meant for something else would close.
      const closeAnyway = within(dialog).getByRole("button", { name: "Close anyway" });
      expect(closeAnyway).not.toHaveFocus();
      fireEvent.click(closeAnyway);
    } finally {
      vi.useRealTimers();
    }
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
  });

  it("goes on with a stop when Close anyway could not close the window, acting on its outcome", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const stop: FakeStop = { running: [{ run: RUN, error: null }], held };
    const win = await openApp(stop);
    await close(win);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
      await screen.findByRole("dialog", { name: "Stopping runs" });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
      });
    } finally {
      vi.useRealTimers();
    }
    win.destroyError = "the window is gone";
    fireEvent.click(screen.getByRole("button", { name: "Close anyway" }));
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    expect(dialog).toHaveTextContent("Stopping 1 run…");
    expect(within(dialog).queryByRole("button", { name: "Stay open" })).not.toBeInTheDocument();
    win.destroyError = null;
    release();
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
  });

  it("carries on with a stop when asked to close again meanwhile", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const stop: FakeStop = { running: [{ run: RUN, error: null }], held };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    expect(await screen.findByText("Stopping 1 run…")).toBeInTheDocument();
    await close(win);
    expect(win.destroyed).toBe(false);
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
    expect(screen.getByText("Stopping 1 run…")).toBeInTheDocument();
    release();
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(1);
  });

  it("shows why the window could not be closed, anew each time it fails", async () => {
    const win = await openApp({ running: [{ run: RUN, error: null }] });
    win.destroyError = "the window is gone";
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    const first = within(dialog).getByRole("alert");
    expect(first).toHaveTextContent("Could not close the window: the window is gone");
    expect(within(dialog).getByRole("button", { name: "Stay open" })).toHaveFocus();
    // The same words again: only a new alert element is said again by a screen reader.
    fireEvent.click(within(dialog).getByRole("button", { name: "Close anyway" }));
    await waitFor(() => expect(within(dialog).getByRole("alert")).not.toBe(first));
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
  });

  it("shows why the window could not be closed once every run stopped, and stays open as asked", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    win.destroyError = "the window is gone";
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    expect(dialog).not.toHaveTextContent("Stopping 1 run");
    fireEvent.click(within(dialog).getByRole("button", { name: "Stay open" }));
    expect(screen.queryByRole("dialog", { name: "Stopping runs" })).not.toBeInTheDocument();
    expect(stop.stops).toBe(1);
  });

  it("shows a run that did not stop, and stays open or closes anyway as asked", async () => {
    const stop: FakeStop = {
      running: [{ run: RUN, error: null }, { run: OTHER, error: null }],
      stopped: [
        { run: RUN, error: null },
        { run: OTHER, error: "still running a minute after it was told to stop" },
      ],
    };
    const win = await openApp(stop);
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    await within(dialog).findByText(OTHER);
    expect(dialog).toHaveTextContent("still running a minute after it was told to stop");
    expect(within(dialog).queryByText(RUN)).not.toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Stay open" }));
    expect(screen.queryByRole("dialog", { name: "Stopping runs" })).not.toBeInTheDocument();
    expect(win.destroyed).toBe(false);

    // Asked again, the dialog is back; Close anyway closes.
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    fireEvent.click(await screen.findByRole("button", { name: "Close anyway" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stop.stops).toBe(2);
  });

  it("closes once on Close anyway clicked twice under a run that did not stop, and takes nothing more meanwhile", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], stopped: [{ run: RUN, error: "still running" }] };
    const win = await openApp(stop, new HeldWindow());
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    fireEvent.click(await screen.findByRole("button", { name: "Close anyway" }));
    // Queried again for each click: the buttons are mounted anew as the destroy starts.
    fireEvent.click(screen.getByRole("button", { name: "Close anyway" }));
    expect(screen.getByRole("button", { name: "Close anyway" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Stay open" })).toBeDisabled();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.getByRole("dialog", { name: "Stopping runs" })).toBeInTheDocument();
    expect(win.destroys).toBe(1);
    await act(async () => win.release());
    expect(win.destroyed).toBe(true);
    expect(win.destroys).toBe(1);
  });

  it("closes once on Close anyway clicked twice while a stop goes unanswered", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], held: new Promise<void>(() => {}) };
    const win = await openApp(stop, new HeldWindow());
    await close(win);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
      await screen.findByRole("dialog", { name: "Stopping runs" });
      await waitOutStop();
    } finally {
      vi.useRealTimers();
    }
    const closeAnyway = screen.getByRole("button", { name: "Close anyway" });
    fireEvent.click(closeAnyway);
    fireEvent.click(closeAnyway);
    expect(closeAnyway).toBeDisabled();
    expect(win.destroys).toBe(1);
    await act(async () => win.release());
    expect(win.destroyed).toBe(true);
    expect(win.destroys).toBe(1);
  });

  it("leaves the window to Close anyway's destroy when the stop then succeeds", async () => {
    const { win, answer } = await closeAnywayUnderStop(null);
    await act(answer);
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    expect(dialog).toHaveTextContent("Stopping 1 run…");
    expect(within(dialog).queryByRole("listitem")).not.toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Close anyway" })).toBeDisabled();
    expect(win.destroys).toBe(1);
    await act(async () => win.release());
    expect(win.destroyed).toBe(true);
    expect(win.destroys).toBe(1);
  });

  it("lists a run the stop left running while Close anyway's destroy goes on, taking nothing meanwhile", async () => {
    const { win, answer } = await closeAnywayUnderStop("still running");
    await act(answer);
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    expect(within(dialog).getByRole("listitem")).toHaveTextContent(`${RUN} still running`);
    expect(within(dialog).getByRole("button", { name: "Close anyway" })).toBeDisabled();
    expect(within(dialog).getByRole("button", { name: "Stay open" })).toBeDisabled();
    expect(win.destroys).toBe(1);
    await act(async () => win.release());
    expect(win.destroyed).toBe(true);
    expect(win.destroys).toBe(1);
  });

  it("lists a run the stop left running beside why Close anyway's destroy then failed", async () => {
    const { win, answer } = await closeAnywayUnderStop("still running");
    await act(answer);
    win.destroyError = "the window is gone";
    await act(async () => win.release());
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    expect(within(dialog).getByRole("listitem")).toHaveTextContent(`${RUN} still running`);
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    expect(within(dialog).getByRole("button", { name: "Stay open" })).toBeEnabled();
    expect(within(dialog).getByRole("button", { name: "Close anyway" })).toBeEnabled();
    expect(win.destroys).toBe(1);
  });

  it("keeps why Close anyway's destroy failed beside a run the stop then left running", async () => {
    const { win, answer } = await closeAnywayUnderStop("still running");
    win.destroyError = "the window is gone";
    await act(async () => win.release());
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    await act(answer);
    expect(within(dialog).getByRole("listitem")).toHaveTextContent(`${RUN} still running`);
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    expect(within(dialog).getByRole("button", { name: "Stay open" })).toBeEnabled();
  });

  it("keeps why the window did not close on screen while Close anyway tries again", async () => {
    const win = await openApp({ running: [{ run: RUN, error: null }] }, new HeldWindow());
    win.destroyError = "the window is gone";
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Keep running" }));
    await act(async () => win.release());
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    // The retry's destroy rejects in a later microtask, so the dialog is checked as it stands while that destroy runs.
    fireEvent.click(within(dialog).getByRole("button", { name: "Close anyway" }));
    expect(within(dialog).getByRole("button", { name: "Close anyway" })).toBeDisabled();
    expect(within(dialog).getByRole("alert")).toHaveTextContent("Could not close the window: the window is gone");
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Close anyway" })).toBeEnabled());
    expect(win.destroys).toBe(2);
  });

  it("gives Stay open the focus back when Close anyway's destroy fails", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], stopped: [{ run: RUN, error: "still running" }] };
    const win = await openApp(stop, new HeldWindow());
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    const closeAnyway = await screen.findByRole("button", { name: "Close anyway" });
    // A browser moves the focus off Stay open as Close anyway disables it; jsdom leaves it there, and does not blur a
    // disabled button, so the test moves it off first.
    (document.activeElement as HTMLElement).blur();
    fireEvent.click(closeAnyway);
    win.destroyError = "the window is gone";
    await act(async () => win.release());
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    await within(dialog).findByText("Could not close the window: the window is gone");
    const stay = within(dialog).getByRole("button", { name: "Stay open" });
    expect(stay).toBeEnabled();
    expect(stay).toHaveFocus();
  });

  it("gives Stay open back with why when Close anyway's destroy does not answer within CLOSE_CHECK_WAIT", async () => {
    const stop: FakeStop = { running: [{ run: RUN, error: null }], stopped: [{ run: RUN, error: "still running" }] };
    const win = await openApp(stop, new HeldWindow());
    await close(win);
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    const closeAnyway = await screen.findByRole("button", { name: "Close anyway" });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      fireEvent.click(closeAnyway);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
      });
    } finally {
      vi.useRealTimers();
    }
    const dialog = screen.getByRole("dialog", { name: "Stopping runs" });
    expect(dialog).toHaveTextContent(`Could not close the window: no answer within ${CLOSE_CHECK_WAIT} ms`);
    expect(within(dialog).getByRole("button", { name: "Stay open" })).toBeEnabled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Stay open" }));
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(win.destroys).toBe(1);
  });

  it("shows why the server could not stop the runs", async () => {
    let release = () => {};
    const held = new Promise<void>((resolve) => (release = resolve));
    const stop: FakeStop = { running: [{ run: RUN, error: null }], choice: "stop", held };
    const win = await openApp(stop);
    await close(win);
    // The stop, held until now, fails where the dry run before it did not.
    stop.error = "cannot read the runs";
    release();
    const dialog = await screen.findByRole("dialog", { name: "Stopping runs" });
    // Each run it listed, as the server stopped none of them.
    expect(await within(dialog).findByRole("listitem")).toHaveTextContent(`${RUN} could not be stopped: cannot read the runs`);
    expect(win.destroyed).toBe(false);
  });
});

describe("the settings", () => {
  it("show the saved close choice, and save the one picked", async () => {
    const stop: FakeStop = { choice: "stop" };
    await openApp(stop);
    fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
    const dialog = screen.getByRole("dialog", { name: "Settings" });
    await waitFor(() => expect(within(dialog).getByRole("radio", { name: "Stop them" })).toBeChecked());
    fireEvent.click(within(dialog).getByRole("radio", { name: "Ask each time" }));
    await waitFor(() => expect(stop.choice).toBe("ask"));
    expect(within(dialog).getByRole("radio", { name: "Ask each time" })).toBeChecked();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
  });

  it("keep the saved choice checked when a pick cannot be saved, and take no pick while one is saved", async () => {
    let release = () => {};
    const stop: FakeStop = { choice: "stop", saveError: "disk full", saveHeld: new Promise((resolve) => (release = resolve)) };
    await openApp(stop);
    fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
    const dialog = screen.getByRole("dialog", { name: "Settings" });
    await waitFor(() => expect(within(dialog).getByRole("radio", { name: "Stop them" })).toBeChecked());

    fireEvent.click(within(dialog).getByRole("radio", { name: "Ask each time" }));
    fireEvent.click(within(dialog).getByRole("radio", { name: "Keep them running" }));
    expect(within(dialog).getByRole("radio", { name: "Ask each time" })).toBeChecked();
    await act(async () => release());

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Could not save the setting: disk full");
    expect(within(dialog).getByRole("radio", { name: "Stop them" })).toBeChecked();
    expect(stop.saves).toEqual(["ask"]);
  });

  it("stay open through Escape and Close while a pick is saved, and say so", async () => {
    let release = () => {};
    const stop: FakeStop = { choice: "stop", saveError: "disk full", saveHeld: new Promise((resolve) => (release = resolve)) };
    await openApp(stop);
    fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
    const dialog = screen.getByRole("dialog", { name: "Settings" });
    await waitFor(() => expect(within(dialog).getByRole("radio", { name: "Stop them" })).toBeChecked());

    fireEvent.click(within(dialog).getByRole("radio", { name: "Keep them running" }));
    expect(within(dialog).getByText("Saving…")).toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(within(dialog).getByRole("button", { name: "Close" })).toBeDisabled();
    expect(screen.getByRole("dialog", { name: "Settings" })).toBeInTheDocument();
    await act(async () => release());

    expect(await within(dialog).findByRole("alert")).toHaveTextContent("Could not save the setting: disk full");
    expect(within(dialog).queryByText("Saving…")).not.toBeInTheDocument();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Settings" })).not.toBeInTheDocument();
  });

  it("show a choice that could not be read", async () => {
    await openApp({ choiceError: "permission denied" });
    fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
    const dialog = screen.getByRole("dialog", { name: "Settings" });
    expect(await within(dialog).findByText("Could not read the setting: permission denied")).toBeInTheDocument();
  });
});

const HERE: Project = { cwd: "/work/here" };
const THERE: Project = { cwd: "/work/there" };
const LATER: Project = { cwd: "/work/later" };

/** CloseGuard over HERE, with RUN running, in a HeldWindow, taken through Stop all to Close anyway clicked while the
 * stop goes unanswered. answer then has the stop answer, RUN failing with error or stopped with null, and resolves once
 * what the answer sets off has run. */
async function closeAnywayUnderStop(error: string | null) {
  let settle = () => {};
  const answered = new Promise<void>((resolve) => (settle = resolve));
  const api = {
    ...fakeApi({ [HERE.cwd]: [RUN] }).api,
    stopRuns: () => answered.then(() => [{ run: RUN, error }]),
  } as unknown as Api;
  const win = new HeldWindow();
  render(<CloseGuard api={api} projects={[HERE]} appWindow={win} unsaved={new UnsavedWork()} />);
  await close(win);
  vi.useFakeTimers({ shouldAdvanceTime: true });
  try {
    fireEvent.click(screen.getByRole("button", { name: "Stop all" }));
    await screen.findByRole("dialog", { name: "Stopping runs" });
    await waitOutStop();
  } finally {
    vi.useRealTimers();
  }
  fireEvent.click(screen.getByRole("button", { name: "Close anyway" }));
  // What the answer sets off is promises alone, with no timer or I/O in this Api, so it has all run by the time a timer
  // of 0 ms fires.
  const answer = async () => {
    settle();
    await new Promise((resolve) => setTimeout(resolve, 0));
  };
  return { win, answer };
}

/** An Api for CloseGuard alone, whose projects have running the runs `running` lists by folder, none for one not
 * listed; a dry run of a folder `unanswered` lists rejects or never settles, as it says. Each stop resolves to that
 * project's runs, stopped, and adds its folder to `stopped`. Close choices are "ask", saved nowhere. */
function fakeApi(running: Record<string, string[]>, unanswered: Record<string, "rejects" | "hangs"> = {}) {
  const stopped: string[] = [];
  const runsOf = (project: Project): StoppedRun[] => (running[project.cwd] ?? []).map((run) => ({ run, error: null }));
  const api = {
    closeChoice: () => Promise.resolve("ask"),
    saveCloseChoice: () => Promise.resolve(),
    previewStop: (project: Project) => {
      switch (unanswered[project.cwd]) {
        case "rejects":
          return Promise.reject(new Error("no server"));
        case "hangs":
          return new Promise<StoppedRun[]>(() => {});
        default:
          return Promise.resolve(runsOf(project));
      }
    },
    stopRuns: (project: Project) => {
      stopped.push(project.cwd);
      return Promise.resolve(runsOf(project));
    },
  } as unknown as Api;
  return { api, stopped };
}

describe("closing the app with several projects open", () => {
  it("lists each project's runs under its folder, and Stop all stops each", async () => {
    const { api, stopped } = fakeApi({ [HERE.cwd]: [RUN], [THERE.cwd]: [OTHER] });
    const win = new FakeWindow();
    render(<CloseGuard api={api} projects={[HERE, THERE]} appWindow={win} unsaved={new UnsavedWork()} />);
    await close(win);
    const dialog = screen.getByRole("dialog", { name: "Close the app?" });
    expect(dialog).toHaveTextContent("2 runs are running.");
    expect(within(dialog).getByRole("heading", { name: HERE.cwd }).parentElement).toHaveTextContent(RUN);
    expect(within(dialog).getByRole("heading", { name: THERE.cwd }).parentElement).toHaveTextContent(OTHER);

    fireEvent.click(within(dialog).getByRole("button", { name: "Stop all" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stopped.sort()).toEqual([HERE.cwd, THERE.cwd]);
  });

  it("stops on Stop all the projects it listed, not one opened while it asked", async () => {
    const { api, stopped } = fakeApi({ [HERE.cwd]: [RUN], [LATER.cwd]: [OTHER] });
    const win = new FakeWindow();
    const unsaved = new UnsavedWork();
    const { rerender } = render(<CloseGuard api={api} projects={[HERE]} appWindow={win} unsaved={unsaved} />);
    await close(win);
    const dialog = screen.getByRole("dialog", { name: "Close the app?" });
    expect(dialog).toHaveTextContent(`1 run is running: ${RUN}.`);

    rerender(<CloseGuard api={api} projects={[LATER]} appWindow={win} unsaved={unsaved} />);
    fireEvent.click(within(dialog).getByRole("button", { name: "Stop all" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(stopped).toEqual([HERE.cwd]);
  });

  it("asks about one project's runs when the other's cannot be checked", async () => {
    const { api } = fakeApi({ [HERE.cwd]: [RUN], [THERE.cwd]: [OTHER] }, { [THERE.cwd]: "rejects" });
    const win = new FakeWindow();
    render(<CloseGuard api={api} projects={[HERE, THERE]} appWindow={win} unsaved={new UnsavedWork()} />);
    await close(win);
    const dialog = screen.getByRole("dialog", { name: "Close the app?" });
    // One project listed: its runs as with one open, without a heading.
    expect(dialog).toHaveTextContent(`1 run is running: ${RUN}.`);
    expect(within(dialog).queryByRole("heading", { level: 3 })).not.toBeInTheDocument();
    expect(dialog).not.toHaveTextContent(OTHER);
    expect(win.destroyed).toBe(false);
  });

  it("asks about one project's runs when the other's check is not answered within CLOSE_CHECK_WAIT", async () => {
    const { api } = fakeApi({ [HERE.cwd]: [RUN], [THERE.cwd]: [OTHER] }, { [THERE.cwd]: "hangs" });
    const win = new FakeWindow();
    render(<CloseGuard api={api} projects={[HERE, THERE]} appWindow={win} unsaved={new UnsavedWork()} />);
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      await act(async () => {
        const closing = win.requestClose();
        await vi.advanceTimersByTimeAsync(CLOSE_CHECK_WAIT);
        await closing;
      });
    } finally {
      vi.useRealTimers();
    }
    expect(screen.getByRole("dialog", { name: "Close the app?" })).toHaveTextContent(`1 run is running: ${RUN}.`);
    expect(win.destroyed).toBe(false);
  });
});

describe("closing a window whose close cannot be listened to", () => {
  it("says in the window that closing is not guarded, and in the console why, leaving no rejection unhandled", async () => {
    // Vitest fails the run on an unhandled rejection, such as the listener's left to a .then without a catch.
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const win = new FakeWindow();
    win.listenError = "event.listen not allowed";
    const { unmount } = render(<CloseGuard api={fakeApi({}).api} projects={[HERE]} appWindow={win} unsaved={new UnsavedWork()} />);
    const notice = await screen.findByRole("alert");
    expect(notice).toHaveTextContent("Closing the window is not guarded");
    expect(notice).toHaveTextContent("event.listen not allowed");
    expect(warn).toHaveBeenCalledTimes(1);
    expect(String(warn.mock.calls[0])).toContain("event.listen not allowed");
    unmount();
    await act(async () => {});
    warn.mockRestore();
  });

  it("says nothing of it in a window whose close it listens to", async () => {
    render(<CloseGuard api={fakeApi({}).api} projects={[HERE]} appWindow={new FakeWindow()} unsaved={new UnsavedWork()} />);
    await act(async () => {});
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  });
});
