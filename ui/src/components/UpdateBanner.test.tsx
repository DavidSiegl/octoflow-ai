import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { CONNECTION, FakeEventSource, FakeWindow, stubServer, type FakeStop } from "../test/fakes";
import type { Leave } from "./CloseGuard";
import { DEV_VERSION, RESTART_TITLE, UPDATE_CHECK_EVERY, UpdateBanner, type Offer } from "./UpdateBanner";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const RUN = "20261024-140000-c0ffee";

/** The newer release the faked check_update offers, above CONNECTION's version. */
const OFFER: Offer = { version: "0.76.0", notes: "Runs resume faster." };

/** OFFER's release page on GitHub. */
const RELEASE_PAGE = "https://github.com/DavidSiegl/octoflow-ai/releases/tag/v0.76.0";

/** Fakes the shell's commands: check_update answers with each of offers in turn, the last one again once they run out,
 * install_update with install, which a test replaces to fail, and updates_itself with updates, false for a `.deb`. */
function fakeShell(
  offers: (Offer | null)[],
  install: () => Promise<void> = () => new Promise(() => {}),
  updates: () => Promise<boolean> = () => Promise.resolve(true),
) {
  let checks = 0;
  invoke.mockReset().mockImplementation((command: string) => {
    if (command === "check_update") {
      return Promise.resolve(offers[Math.min(checks++, offers.length - 1)] ?? null);
    }
    if (command === "updates_itself") {
      return updates();
    }
    if (command === "install_update") {
      return install();
    }
    return Promise.resolve(undefined);
  });
}

/** How many times the page asked the shell for command. */
function calls(command: string): number {
  return invoke.mock.calls.filter(([called]) => called === command).length;
}

/** Advance the fake clock by ms, settling what the app does meanwhile. */
async function pass(ms: number) {
  await act(async () => {
    await vi.advanceTimersByTimeAsync(ms);
  });
}

/** The banner alone, for version, on a clock the test advances, its leave taking the way out when left, as the close
 * guard does once it lets the app go, and answering false without it otherwise. */
async function showBanner(version: string, left = true) {
  const leave = vi.fn((way: Leave) => (left ? way.go().then(() => true) : Promise.resolve(false)));
  const shown = render(<UpdateBanner version={version} leave={leave} />);
  await pass(0);
  return { ...shown, leave };
}

/** The app at CONNECTION's version in win, on a server whose /stop and /close-choice answer as stop says, with the
 * banner up for OFFER's version. */
async function openApp(stop: FakeStop, win = new FakeWindow()) {
  stubServer({}, {}, {}, {}, {}, {}, {}, {}, stop);
  render(<App connect={() => Promise.resolve(CONNECTION)} appWindow={win} />);
  await waitFor(() => expect(FakeEventSource.opened).toHaveLength(1));
  await screen.findByText(`Octoflow v${OFFER.version} is available.`);
  return win;
}

/** Click Update and restart, settling what follows. */
async function clickUpdate() {
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Update and restart" })));
}

afterEach(() => {
  vi.useRealTimers();
});

describe("checking for an update", () => {
  it("never checks in a dev build", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER]);
    const { container } = await showBanner(DEV_VERSION);
    await pass(2 * UPDATE_CHECK_EVERY);
    expect(calls("check_update")).toBe(0);
    expect(container).toBeEmptyDOMElement();
  });

  it("checks on start, not again within a day even across a restart, and again once a day has passed", async () => {
    vi.useFakeTimers();
    fakeShell([null]);
    const first = await showBanner(CONNECTION.version);
    expect(calls("check_update")).toBe(1);
    first.unmount();
    await pass(UPDATE_CHECK_EVERY / 2);
    await showBanner(CONNECTION.version);
    expect(calls("check_update")).toBe(1);
    await pass(UPDATE_CHECK_EVERY / 2);
    expect(calls("check_update")).toBe(2);
    await pass(UPDATE_CHECK_EVERY);
    expect(calls("check_update")).toBe(3);
  });

  it("retries at the next check when the shell's invoke throws rather than rejecting", async () => {
    vi.useFakeTimers();
    invoke.mockReset().mockImplementation(() => {
      throw new Error("not in the Tauri shell");
    });
    const { container } = await showBanner(CONNECTION.version);
    expect(calls("check_update")).toBe(1);
    await pass(UPDATE_CHECK_EVERY);
    expect(calls("check_update")).toBe(2);
    expect(container).toBeEmptyDOMElement();
  });

  it("keeps a dismissal for the run when localStorage cannot be written", async () => {
    vi.useFakeTimers();
    // Restored at the end: the suite's setup restores no spy.
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("quota exceeded");
    });
    fakeShell([OFFER]);
    await showBanner(CONNECTION.version);
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    await pass(UPDATE_CHECK_EVERY);
    expect(calls("check_update")).toBe(2);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    setItem.mockRestore();
  });

  it("shows nothing when a check fails", async () => {
    vi.useFakeTimers();
    invoke.mockReset().mockRejectedValue("cannot check for an update: offline");
    const { container } = await showBanner(CONNECTION.version);
    expect(calls("check_update")).toBe(1);
    expect(container).toBeEmptyDOMElement();
  });
});

describe("the update banner", () => {
  it("shows a newer version, still after a restart, and once dismissed only for a still newer one", async () => {
    vi.useFakeTimers();
    const newer = { version: "0.77.0", notes: null };
    fakeShell([OFFER, OFFER, newer]);
    const first = await showBanner(CONNECTION.version);
    const banner = screen.getByRole("status");
    expect(banner).toHaveTextContent(`Octoflow v${OFFER.version} is available.`);
    expect(within(banner).getByText("Runs resume faster.")).toBeInTheDocument();
    first.unmount();
    await showBanner(CONNECTION.version);
    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    // The next day's check offers the same version: still dismissed.
    await pass(UPDATE_CHECK_EVERY);
    expect(calls("check_update")).toBe(2);
    expect(screen.queryByRole("status")).not.toBeInTheDocument();
    await pass(UPDATE_CHECK_EVERY);
    expect(screen.getByRole("status")).toHaveTextContent("Octoflow v0.77.0 is available.");
  });

  it("offers nothing that is not above the app's own version", async () => {
    vi.useFakeTimers();
    fakeShell([{ version: CONNECTION.version, notes: null }]);
    const { container } = await showBanner(CONNECTION.version);
    expect(container).toBeEmptyDOMElement();
  });

  it("installs only once the close guard lets the app go, and not when it does not", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER]);
    const stays = await showBanner(CONNECTION.version, false);
    await clickUpdate();
    expect(stays.leave).toHaveBeenCalledTimes(1);
    expect(calls("install_update")).toBe(0);
    expect(screen.getByRole("button", { name: "Update and restart" })).toBeEnabled();
    stays.unmount();
    const goes = await showBanner(CONNECTION.version, true);
    await clickUpdate();
    expect(goes.leave).toHaveBeenCalledTimes(1);
    expect(calls("install_update")).toBe(1);
    expect(goes.leave.mock.calls[0]?.[0]).toMatchObject({ title: RESTART_TITLE, going: `Installing Octoflow v${OFFER.version}…` });
    expect(screen.getByRole("button", { name: "Update and restart" })).toBeDisabled();
  });

  it("says why the install failed, and offers the update again", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER], () => Promise.reject("cannot install v0.76.0: the signature does not match"));
    await showBanner(CONNECTION.version);
    await clickUpdate();
    expect(screen.getByRole("alert")).toHaveTextContent(
      "The update failed, and Octoflow stays on v0.75.0: cannot install v0.76.0: the signature does not match",
    );
    expect(screen.getByRole("button", { name: "Update and restart" })).toBeEnabled();
  });
});

describe("updating with runs running", () => {
  it("asks the close guard's question about the runs running when Update and restart is clicked", async () => {
    fakeShell([OFFER]);
    await openApp({ running: [{ run: RUN, error: null }] });
    await clickUpdate();
    const dialog = await screen.findByRole("dialog", { name: RESTART_TITLE });
    expect(dialog).toHaveTextContent(`1 run is running: ${RUN}.`);
    expect(calls("install_update")).toBe(0);
  });

  it("cancels the install on Stay open and on Escape, the runs left running", async () => {
    fakeShell([OFFER]);
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await clickUpdate();
    fireEvent.click(within(await screen.findByRole("dialog", { name: RESTART_TITLE })).getByRole("button", { name: "Stay open" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: RESTART_TITLE })).not.toBeInTheDocument());
    await clickUpdate();
    await screen.findByRole("dialog", { name: RESTART_TITLE });
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: RESTART_TITLE })).not.toBeInTheDocument());
    expect(calls("install_update")).toBe(0);
    expect(stop.stops).toBeUndefined();
    expect(win.destroyed).toBe(false);
    expect(screen.getByRole("button", { name: "Update and restart" })).toBeEnabled();
  });

  it("installs on Keep running, the runs left running and the window not closed by the page", async () => {
    fakeShell([OFFER]);
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await clickUpdate();
    const dialog = await screen.findByRole("dialog", { name: RESTART_TITLE });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep running" }));
    await waitFor(() => expect(calls("install_update")).toBe(1));
    expect(screen.getByRole("dialog", { name: RESTART_TITLE })).toHaveTextContent(`Installing Octoflow v${OFFER.version}…`);
    expect(stop.stops).toBeUndefined();
    expect(win.destroyed).toBe(false);
  });

  it("installs at once with a saved choice to keep the runs running, asking nothing", async () => {
    fakeShell([OFFER]);
    const stop: FakeStop = { running: [{ run: RUN, error: null }], choice: "keep" };
    await openApp(stop);
    await clickUpdate();
    await waitFor(() => expect(calls("install_update")).toBe(1));
    expect(screen.queryByRole("button", { name: "Keep running" })).not.toBeInTheDocument();
    expect(stop.stops).toBeUndefined();
  });

  it("installs once Stop all has stopped the runs", async () => {
    fakeShell([OFFER]);
    const stop: FakeStop = { running: [{ run: RUN, error: null }], stopped: [{ run: RUN, error: null }] };
    await openApp(stop);
    await clickUpdate();
    const dialog = await screen.findByRole("dialog", { name: RESTART_TITLE });
    fireEvent.click(within(dialog).getByRole("button", { name: "Stop all" }));
    await waitFor(() => expect(calls("install_update")).toBe(1));
    expect(stop.stops).toBe(1);
  });

  it("installs at once with no run running", async () => {
    fakeShell([OFFER]);
    await openApp({});
    await clickUpdate();
    await waitFor(() => expect(calls("install_update")).toBe(1));
    expect(screen.getByRole("dialog", { name: RESTART_TITLE })).toHaveTextContent(`Installing Octoflow v${OFFER.version}…`);
  });

  it("holds the window while the update installs, refusing its close", async () => {
    fakeShell([OFFER]);
    const win = await openApp({});
    await clickUpdate();
    await waitFor(() => expect(calls("install_update")).toBe(1));
    await act(() => win.requestClose());
    expect(win.destroyed).toBe(false);
    expect(screen.getByRole("dialog", { name: RESTART_TITLE })).toHaveTextContent(`Installing Octoflow v${OFFER.version}…`);
    expect(screen.queryByRole("dialog", { name: "Close the app?" })).not.toBeInTheDocument();
  });

  it("lets the window go again when the install fails, the banner saying why", async () => {
    fakeShell([OFFER], () => Promise.reject("cannot install v0.76.0: no space left"));
    const win = await openApp({});
    await clickUpdate();
    expect(await screen.findByRole("alert")).toHaveTextContent("cannot install v0.76.0: no space left");
    expect(screen.queryByRole("dialog", { name: RESTART_TITLE })).not.toBeInTheDocument();
    await act(() => win.requestClose());
    expect(win.destroyed).toBe(true);
  });

  it("still guards the window's own close after an update was cancelled", async () => {
    fakeShell([OFFER]);
    const win = await openApp({ running: [{ run: RUN, error: null }] });
    await clickUpdate();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog", { name: RESTART_TITLE })).not.toBeInTheDocument());
    await act(() => win.requestClose());
    const dialog = screen.getByRole("dialog", { name: "Close the app?" });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep running" }));
    await waitFor(() => expect(win.destroyed).toBe(true));
    expect(calls("install_update")).toBe(0);
  });

  it("asks about the runs even when the window's own close cannot be listened to", async () => {
    fakeShell([OFFER]);
    const win = new FakeWindow();
    win.listenError = "not allowed";
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    await openApp({ running: [{ run: RUN, error: null }] }, win);
    await clickUpdate();
    const dialog = await screen.findByRole("dialog", { name: RESTART_TITLE });
    fireEvent.click(within(dialog).getByRole("button", { name: "Keep running" }));
    await waitFor(() => expect(calls("install_update")).toBe(1));
    warn.mockRestore();
  });
});

/** The shell's updates_itself answer for a `.deb` or a build from source. */
const linksOnly = () => Promise.resolve(false);

describe("a .deb install, which the app cannot update", () => {
  it("offers Download, which opens the release's page through open_outside and installs nothing", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER], undefined, linksOnly);
    const { leave } = await showBanner(CONNECTION.version);
    expect(screen.getByRole("status")).toHaveTextContent(`Octoflow v${OFFER.version} is available.`);
    expect(screen.queryByRole("button", { name: "Update and restart" })).not.toBeInTheDocument();
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Download" })));
    expect(invoke).toHaveBeenLastCalledWith("open_outside", { target: { page: RELEASE_PAGE } });
    expect(calls("install_update")).toBe(0);
    expect(leave).not.toHaveBeenCalled();
  });

  it("asks nothing about the runs running and stops none on Download", async () => {
    fakeShell([OFFER], undefined, linksOnly);
    const stop: FakeStop = { running: [{ run: RUN, error: null }] };
    const win = await openApp(stop);
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Download" })));
    expect(invoke).toHaveBeenLastCalledWith("open_outside", { target: { page: RELEASE_PAGE } });
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(calls("install_update")).toBe(0);
    expect(stop.stops).toBeUndefined();
    expect(win.destroyed).toBe(false);
  });

  it("says why the release's page could not be opened", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER], undefined, linksOnly);
    const shell = invoke.getMockImplementation();
    invoke.mockImplementation((command: string, body: unknown) =>
      command === "open_outside" ? Promise.reject("cannot run xdg-open") : shell?.(command, body),
    );
    await showBanner(CONNECTION.version);
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Download" })));
    expect(screen.getByRole("alert")).toHaveTextContent("Could not open it: cannot run xdg-open");
  });

  it("asks each run whether it installs, so an offer saved by an AppImage's run shows Download in a .deb's", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER]);
    const appImage = await showBanner(CONNECTION.version);
    expect(screen.getByRole("button", { name: "Update and restart" })).toBeInTheDocument();
    appImage.unmount();
    fakeShell([OFFER], undefined, linksOnly);
    await showBanner(CONNECTION.version);
    // Within the day: the offer is the saved one, not checked again.
    expect(calls("check_update")).toBe(0);
    expect(screen.queryByRole("button", { name: "Update and restart" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Download" })).toBeInTheDocument();
  });

  it("links the release when the shell cannot say whether it installs", async () => {
    vi.useFakeTimers();
    fakeShell([OFFER], undefined, () => Promise.reject("unknown command updates_itself"));
    await showBanner(CONNECTION.version);
    expect(screen.queryByRole("button", { name: "Update and restart" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Download" })).toBeInTheDocument();
  });
});
