import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentEvent, Api, RunRecord } from "./api";
import { App } from "./App";
import { AgentPanes } from "./components/AgentPanes";
import { Conversation } from "./components/Conversation";
import { RunFileView } from "./components/RunFileView";
import { showSavedOutputSize } from "./outputSize";
import { CONNECTION, FakeWindow, stubServer } from "./test/fakes";

vi.mock("@tauri-apps/api/core", () => ({ invoke: () => Promise.resolve() }));

const root = document.documentElement;
const PROJECT = { cwd: "/home/me/proj", machine: "" };
const RUN = "20261215-120000-c0ffee";

/** The app with Settings open; the dialog. */
async function openSettings(): Promise<HTMLElement> {
  stubServer({}, {});
  render(<App connect={() => Promise.resolve(CONNECTION)} appWindow={new FakeWindow()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
  return screen.getByRole("dialog", { name: "Settings" });
}

// The output size the window shows: what styles.css's :root[data-output-size] rules read.
const shown = () => root.dataset.outputSize;

afterEach(() => {
  delete root.dataset.outputSize;
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("the output text size", () => {
  it("is one step larger than the window's own until one is picked", async () => {
    showSavedOutputSize();
    expect(shown()).toBe("normal");
    const dialog = await openSettings();
    const sizes = within(dialog).getByRole("group", { name: "Output text size" });
    expect(within(sizes).getAllByRole("radio").map((r) => r.parentElement?.textContent)).toEqual(["Small", "Normal", "Large", "Largest"]);
    expect(within(sizes).getByRole("radio", { name: "Normal" })).toBeChecked();
  });

  it("takes a saved value that is not a step, or storage it cannot read, as the default", () => {
    for (const saved of [JSON.stringify("huge"), JSON.stringify(1.3), "not json"]) {
      localStorage.setItem("orchestrator.outputSize", saved);
      root.dataset.outputSize = "largest";
      showSavedOutputSize();
      expect(shown()).toBe("normal");
    }
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage is off");
    });
    root.dataset.outputSize = "largest";
    showSavedOutputSize();
    expect(shown()).toBe("normal");
  });

  it("shows the output at the size picked in Settings at once, and again on the next start", async () => {
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Largest" }));
    expect(shown()).toBe("largest");
    expect(within(dialog).getByRole("radio", { name: "Largest" })).toBeChecked();
    delete root.dataset.outputSize;
    showSavedOutputSize();
    expect(shown()).toBe("largest");
    fireEvent.click(within(dialog).getByRole("radio", { name: "Small" }));
    expect(shown()).toBe("small");
    root.dataset.outputSize = "large";
    showSavedOutputSize();
    expect(shown()).toBe("small");
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    expect(within(screen.getByRole("dialog", { name: "Settings" })).getByRole("radio", { name: "Small" })).toBeChecked();
  });

  it("shows a size it cannot save, and says it was not saved", async () => {
    const dialog = await openSettings();
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("the quota is exceeded");
    });
    fireEvent.click(within(dialog).getByRole("radio", { name: "Large" }));
    expect(shown()).toBe("large");
    expect(within(dialog).getByRole("radio", { name: "Large" })).toBeChecked();
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("The output text size is not saved for the next start: the quota is exceeded");
  });

  // styles.css sizes `.output` by the step (theme.build.test.ts checks the built rules); jsdom applies no stylesheet,
  // so this checks which elements are drawn by it: a run's output views, and not the window's tabs or dialogs.
  it("is the size of an agent's conversation or pane and a run's files and log, not of the tabs or dialogs", async () => {
    const said = { seq: 1, at: "2026-12-15T12:00:00Z", kind: "prompt", text: "Write the spec", from: "orchestrator" } as AgentEvent;
    const api = {
      agentEvents: () => Promise.resolve({ session_start: 1, events: [said], answerable: false }),
      agentText: () => Promise.resolve("the pane's text"),
      fileText: (_p: unknown, _r: string, name: string) => Promise.resolve(name.endsWith(".md") ? "# The spec" : "the end\n"),
    } as unknown as Api;
    const { unmount } = render(
      <>
        <Conversation api={api} project={PROJECT} record={{ id: RUN, health: "running" } as RunRecord} role="spec" visible />
        <RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "run.log", mtime: 1, size: 8 }} visible />
        <RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />
        <RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "notes.txt", mtime: 1, size: 8 }} visible />
        <AgentPanes
          api={api}
          project={PROJECT}
          record={{ id: RUN, role: "spec", backend: "herdr", agents: [{ role: "spec", name: "spec-1", kind: "claude" }] } as unknown as RunRecord}
          visible
          chosen={null}
          onChoose={() => {}}
        />
      </>,
    );
    await act(async () => {});
    expect(screen.getByRole("list", { name: "what the spec agent did" }).closest(".output")).not.toBeNull();
    expect(screen.getByLabelText("the last lines of run.log")).toHaveClass("output");
    expect(screen.getByRole("heading", { name: "The spec" }).closest(".output")).not.toBeNull();
    expect(screen.getByText("the end", { selector: "pre:not([aria-label])" })).toHaveClass("output");
    expect(screen.getByLabelText("what the spec agent shows").closest(".output")).not.toBeNull();
    unmount();

    const dialog = await openSettings();
    expect(dialog.closest(".output")).toBeNull();
    expect(document.querySelector(".output")).toBeNull();
  });
});
