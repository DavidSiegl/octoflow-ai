import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { useState } from "react";
import type { Project } from "../api";
import { OpenProjectDialog } from "./OpenProjectDialog";

const invoke = vi.hoisted(() =>
  vi.fn<(command: string, args: { options: { directory: boolean; defaultPath?: string } }) => Promise<unknown>>(),
);
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

/** The dialog as App has it: shown from a button, "Open a project…", until it opens a project or closes; the home
 * directory /home/me/, as Tauri gives it, unless home says otherwise. */
function Opener({ near, home = "/home/me/", onOpen }: { near: string; home?: string | null; onOpen: (project: Project) => void }) {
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
      {shown && <OpenProjectDialog near={near} home={home} onOpen={open} onClose={() => setShown(false)} />}
    </>
  );
}

/** Renders the dialog's opener, with near the active project's folder and home the home directory, and opens the
 * dialog; the dialog. */
function openForm(near: string, onOpen: (project: Project) => void = () => {}, home?: string | null): HTMLElement {
  render(<Opener near={near} home={home} onOpen={onOpen} />);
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

/** Expect the folder dialog to have been asked for, starting at defaultPath; undefined for where the system chooses. */
function expectDialogAt(defaultPath: string | undefined) {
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

  it("starts where the system chooses when the folder to start at is from ~ and the home directory is not known", async () => {
    invoke.mockResolvedValue(null);
    openForm("~/proj", () => {}, null);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    await waitFor(() => expectDialogAt(undefined));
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

  it("has Close, then Open as its main action, in its footer, and Choose… in the folder field's row", () => {
    const form = openForm("/p");
    const footer = within(form).getByRole("button", { name: "Close" }).closest("footer");
    if (footer === null) {
      throw new Error("Close is not in a footer");
    }
    const open = within(form).getByRole("button", { name: "Open" });
    expect(within(footer).getAllByRole("button").map((b) => b.textContent)).toEqual(["Close", "Open"]);
    expect(open).toHaveClass("primary");
    expect(open).toHaveAttribute("type", "submit");
    const choose = within(form).getByRole("button", { name: "Choose…" });
    expect(choose.parentElement).toContainElement(within(form).getByLabelText("Project folder"));
    expect(choose.closest("footer")).toBeNull();
  });

  it("opens the project typed into the field on Enter", () => {
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    const field = within(form).getByLabelText("Project folder");
    fireEvent.change(field, { target: { value: "/q" } });
    fireEvent.submit(field);

    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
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
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/home/me/q" });
    cleanup();

    const unknown = openForm("/p", onOpen, null);
    fireEvent.change(within(unknown).getByLabelText("Project folder"), { target: { value: "~" } });
    fireEvent.click(within(unknown).getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenLastCalledWith({ cwd: "~" });
  });

  it("refuses a relative folder, saying why until the field changes, and opens nothing", () => {
    const onOpen = vi.fn();
    const form = openForm("/p", onOpen);
    for (const typed of ["myproject", "../x", "~me/x"]) {
      fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: typed } });
      fireEvent.click(within(form).getByRole("button", { name: "Open" }));

      expect(within(form).getByRole("alert")).toHaveTextContent(/^Give the folder's path from \/ or ~\//);
      expect(onOpen).not.toHaveBeenCalled();
    }
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "/q" } });
    expect(within(form).queryByRole("alert")).not.toBeInTheDocument();
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
  });
});
