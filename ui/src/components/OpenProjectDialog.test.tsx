import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import type { Project } from "../api";
import { OpenProjectDialog } from "./OpenProjectDialog";

const { invoke, homeDir } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args: { options: { directory: boolean; defaultPath: string } }) => Promise<unknown>>(),
  homeDir: vi.fn(() => Promise.resolve("/home/me/")),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/path", () => ({ homeDir }));

/** The dialog as App has it: shown from a button, "Open a project…", until it opens a project or closes. */
function Opener({ near, onOpen }: { near: string; onOpen: (project: Project) => void }) {
  const [shown, setShown] = useState(false);
  const open = (project: Project) => {
    setShown(false);
    onOpen(project);
  };
  return (
    <>
      <button type="button" onClick={() => setShown(true)}>
        Open a project…
      </button>
      {shown && <OpenProjectDialog near={near} onOpen={open} onClose={() => setShown(false)} />}
    </>
  );
}

/** Renders the dialog's opener, with near the active project's folder, and opens the dialog; the dialog. */
function openForm(near: string, onOpen: (project: Project) => void = () => {}): HTMLElement {
  render(<Opener near={near} onOpen={onOpen} />);
  fireEvent.click(screen.getByRole("button", { name: "Open a project…" }));
  return screen.getByRole("dialog", { name: "Open a project" });
}

/** Expect the form, once the folder dialog has gone, to take Choose… and Close again, and Escape, which closes it. */
function expectUsableAgain() {
  const form = screen.getByRole("dialog", { name: "Open a project" });
  expect(within(form).getByRole("button", { name: "Choose…" })).toBeEnabled();
  expect(within(form).getByRole("button", { name: "Close" })).toBeEnabled();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
}

/** Expect the folder dialog to have been asked for, starting at defaultPath. */
function expectDialogAt(defaultPath: string) {
  expect(invoke).toHaveBeenCalledWith("plugin:dialog|open", { options: { directory: true, defaultPath } });
}

describe("the open project dialog's Choose…", () => {
  beforeEach(() => {
    invoke.mockReset();
  });

  it("opens the folder picked in the folder dialog, which starts at the open project, and closes", async () => {
    invoke.mockResolvedValue("/home/me/picked");
    const onOpen = vi.fn();
    openForm("~/proj", onOpen);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    await waitFor(() => expect(onOpen).toHaveBeenCalledWith({ cwd: "/home/me/picked" }));
    expectDialogAt("/home/me/proj");
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
  });

  it("starts at the home directory with no project open, and opens nothing when cancelled", async () => {
    invoke.mockResolvedValue(null);
    const onOpen = vi.fn();
    openForm("", onOpen);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    await waitFor(() => expectDialogAt("/home/me"));
    await Promise.resolve();
    expect(onOpen).not.toHaveBeenCalled();
    expect(screen.getByLabelText("Project folder")).toHaveValue("");
    await waitFor(expectUsableAgain);
  });

  it("says why the dialog could not be shown", async () => {
    // A Tauri command rejects with its error as a string.
    invoke.mockImplementation(() => Promise.reject("dialog.open not allowed"));
    openForm("/p");
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("Could not show the folder dialog: dialog.open not allowed");
    expectDialogAt("/p");
    fireEvent.change(screen.getByLabelText("Project folder"), { target: { value: "/q" } });
    expect(screen.getByRole("button", { name: "Open" })).toBeEnabled();
    expectUsableAgain();
  });

  it("stops saying why the dialog failed once it is opened again", async () => {
    invoke.mockImplementation(() => Promise.reject("dialog.open not allowed"));
    const onOpen = vi.fn();
    openForm("/p", onOpen);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));
    await screen.findByText("Could not show the folder dialog: dialog.open not allowed");

    fireEvent.change(screen.getByLabelText("Project folder"), { target: { value: "/q" } });
    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });

    fireEvent.click(screen.getByRole("button", { name: "Open a project…" }));
    expect(screen.getByRole("dialog", { name: "Open a project" })).toBeInTheDocument();
    expect(screen.queryByText(/Could not show the folder dialog/)).not.toBeInTheDocument();
  });

  it("offers neither Open, Choose… nor Escape while the dialog is open", async () => {
    let pick: (folder: string | null) => void = () => {};
    invoke.mockImplementation(() => new Promise((resolve) => (pick = resolve)));
    const onOpen = vi.fn();
    openForm("/p", onOpen);
    fireEvent.change(screen.getByLabelText("Project folder"), { target: { value: "/q" } });
    const choose = screen.getByRole("button", { name: "Choose…" });
    const open = screen.getByRole("button", { name: "Open" });
    const close = screen.getByRole("button", { name: "Close" });
    fireEvent.click(choose);
    await waitFor(() => expect(invoke).toHaveBeenCalledTimes(1));

    expect(choose).toBeDisabled();
    expect(open).toBeDisabled();
    expect(close).toBeDisabled();
    fireEvent.submit(open);
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onOpen).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: "Open a project" })).toBeInTheDocument();

    await act(async () => pick("/q"));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
  });
});

describe("the open project dialog", () => {
  it("opens on an empty folder field, which has the focus", () => {
    const form = openForm("/home/me/proj/");
    expect(within(form).getByLabelText("Project folder")).toHaveValue("");
    expect(within(form).getByLabelText("Project folder")).toHaveFocus();
    expect(within(form).getByRole("button", { name: "Open" })).toBeDisabled();
    expect(within(form).queryByRole("button", { name: "Check setup…" })).not.toBeInTheDocument();
  });

  it("closes on Escape, opening nothing, and gives the focus back to what opened it", () => {
    const onOpen = vi.fn();
    render(<Opener near="/p" onOpen={onOpen} />);
    // Focused first, as a click does in the web view and does not in jsdom.
    const opener = screen.getByRole("button", { name: "Open a project…" });
    act(() => opener.focus());
    fireEvent.click(opener);
    const form = screen.getByRole("dialog", { name: "Open a project" });
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "/q" } });
    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
    expect(onOpen).not.toHaveBeenCalled();
    expect(opener).toHaveFocus();
  });

  it("closes on Close, opening nothing", () => {
    const onOpen = vi.fn();
    const form = openForm("", onOpen);
    fireEvent.click(within(form).getByRole("button", { name: "Close" }));

    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("opens the project typed into the form, trimmed", () => {
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: " /q " } });
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));

    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
  });

  it("opens a typed folder in the home directory with ~ expanded, or as typed when the home directory cannot be told", async () => {
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "~/q" } });
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));
    await waitFor(() => expect(onOpen).toHaveBeenCalledWith({ cwd: "/home/me/q" }));

    homeDir.mockRejectedValueOnce(new Error("no home"));
    fireEvent.click(screen.getByRole("button", { name: "Open a project…" }));
    const again = screen.getByRole("dialog", { name: "Open a project" });
    fireEvent.change(within(again).getByLabelText("Project folder"), { target: { value: "~" } });
    fireEvent.click(within(again).getByRole("button", { name: "Open" }));
    await waitFor(() => expect(onOpen).toHaveBeenLastCalledWith({ cwd: "~" }));
  });

  it("refuses a relative folder, saying why until the field changes, and opens nothing", () => {
    homeDir.mockClear();
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    for (const typed of ["myproject", "../x", "~me/x"]) {
      fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: typed } });
      fireEvent.click(within(form).getByRole("button", { name: "Open" }));

      expect(within(form).getByRole("alert")).toHaveTextContent(/^Give the folder's path from \/ or ~\//);
      expect(onOpen).not.toHaveBeenCalled();
      expect(homeDir).not.toHaveBeenCalled();
    }
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "/q" } });
    expect(within(form).queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
  });
});

describe("the open project dialog while it expands a typed ~", () => {
  /** Has the next homeDir wait until the returned function is called with the home directory. */
  function holdHome(): (home: string) => Promise<void> {
    let tell: (home: string) => void = () => {};
    homeDir.mockImplementationOnce(() => new Promise((resolve) => (tell = resolve)));
    return async (home) => act(async () => tell(home));
  }

  beforeEach(() => {
    homeDir.mockClear();
  });

  it("opens the folder once, offering neither Open nor Choose… again until then", async () => {
    const tellHome = holdHome();
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "~/x" } });
    const open = within(form).getByRole("button", { name: "Open" });
    fireEvent.click(open);

    expect(open).toBeDisabled();
    expect(within(form).getByRole("button", { name: "Choose…" })).toBeDisabled();
    fireEvent.submit(open);
    await tellHome("/home/me");

    expect(onOpen).toHaveBeenCalledTimes(1);
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/home/me/x" });
    expect(homeDir).toHaveBeenCalledTimes(1);
  });

  it("opens nothing when Close is clicked before the home directory is told", async () => {
    const tellHome = holdHome();
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "~/x" } });
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));
    fireEvent.click(within(form).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
    await tellHome("/home/me");

    expect(onOpen).not.toHaveBeenCalled();
  });

  it("opens nothing, not even as typed, on Escape before the home directory turns out unknown", async () => {
    let fail: (error: Error) => void = () => {};
    homeDir.mockImplementationOnce(() => new Promise((_, reject) => (fail = reject)));
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "~" } });
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByRole("dialog", { name: "Open a project" })).not.toBeInTheDocument();
    await act(async () => fail(new Error("no home")));

    expect(onOpen).not.toHaveBeenCalled();
  });
});
