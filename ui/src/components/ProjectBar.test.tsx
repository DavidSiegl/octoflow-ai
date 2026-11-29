import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Project } from "../api";
import { ProjectBar } from "./ProjectBar";

const { invoke, homeDir } = vi.hoisted(() => ({
  invoke: vi.fn<(command: string, args: { options: { directory: boolean; defaultPath: string } }) => Promise<unknown>>(),
  homeDir: vi.fn(() => Promise.resolve("/home/me/")),
}));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/path", () => ({ homeDir }));

/** Renders the switcher for project and opens its form; the form's dialog. */
function openForm(project: Project, onOpen: (project: Project) => void = () => {}): HTMLElement {
  render(<ProjectBar project={project} onOpen={onOpen} onCheckSetup={() => {}} />);
  fireEvent.click(screen.getByRole("button", { name: project.cwd ? `Project ${project.cwd}` : "Open a project…" }));
  return screen.getByRole("dialog", { name: "project" });
}

/** Expect the form, once the folder dialog has gone, to take Choose… and Close again, and Escape, which closes it. */
function expectUsableAgain() {
  const form = screen.getByRole("dialog", { name: "project" });
  expect(within(form).getByRole("button", { name: "Choose…" })).toBeEnabled();
  expect(within(form).getByRole("button", { name: "Close" })).toBeEnabled();
  fireEvent.keyDown(window, { key: "Escape" });
  expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
}

/** Expect the folder dialog to have been asked for, starting at defaultPath. */
function expectDialogAt(defaultPath: string) {
  expect(invoke).toHaveBeenCalledWith("plugin:dialog|open", { options: { directory: true, defaultPath } });
}

describe("the project bar's Choose…", () => {
  beforeEach(() => {
    invoke.mockReset();
  });

  it("opens the folder picked in the folder dialog, which starts at the open project, and closes", async () => {
    invoke.mockResolvedValue("/home/me/picked");
    const onOpen = vi.fn();
    openForm({ cwd: "~/proj" }, onOpen);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    await waitFor(() => expect(onOpen).toHaveBeenCalledWith({ cwd: "/home/me/picked" }));
    expectDialogAt("/home/me/proj");
    expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
  });

  it("starts at the home directory with no project open, and opens nothing when cancelled", async () => {
    invoke.mockResolvedValue(null);
    const onOpen = vi.fn();
    openForm({ cwd: "" }, onOpen);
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
    openForm({ cwd: "/p" });
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));

    expect(await screen.findByText("Could not show the folder dialog: dialog.open not allowed")).toHaveClass("problem");
    expectDialogAt("/p");
    expect(screen.getByRole("button", { name: "Open" })).toBeEnabled();
    expectUsableAgain();
  });

  it("stops saying why the dialog failed once the form is opened again", async () => {
    invoke.mockImplementation(() => Promise.reject("dialog.open not allowed"));
    const onOpen = vi.fn();
    openForm({ cwd: "/p" }, onOpen);
    fireEvent.click(screen.getByRole("button", { name: "Choose…" }));
    await screen.findByText("Could not show the folder dialog: dialog.open not allowed");

    fireEvent.click(screen.getByRole("button", { name: "Open" }));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/p" });

    fireEvent.click(screen.getByRole("button", { name: "Project /p" }));
    expect(screen.getByRole("dialog", { name: "project" })).toBeInTheDocument();
    expect(screen.queryByText(/Could not show the folder dialog/)).not.toBeInTheDocument();
  });

  it("offers neither Open, Choose… nor Escape while the dialog is open", async () => {
    let pick: (folder: string | null) => void = () => {};
    invoke.mockImplementation(() => new Promise((resolve) => (pick = resolve)));
    const onOpen = vi.fn();
    openForm({ cwd: "/p" }, onOpen);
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
    expect(screen.getByRole("dialog", { name: "project" })).toBeInTheDocument();

    await act(async () => pick("/q"));
    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
    expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
  });
});

describe("the project switcher", () => {
  it("names the open project's folder over its path, and opens a form for it", () => {
    const form = openForm({ cwd: "/home/me/proj/" });
    expect(screen.getByRole("button", { name: "Project /home/me/proj/" })).toHaveTextContent("proj/home/me/proj/");
    expect(within(form).getByLabelText("Project folder")).toHaveValue("/home/me/proj/");
    expect(within(form).getByLabelText("Project folder")).toHaveFocus();
  });

  it("asks for a project when none is open", () => {
    const form = openForm({ cwd: "" });
    expect(within(form).getByRole("button", { name: "Check setup…" })).toBeDisabled();
  });

  it("closes the form on Escape, opening nothing, and gives the focus back to the switcher", () => {
    const onOpen = vi.fn();
    render(<ProjectBar project={{ cwd: "/p" }} onOpen={onOpen} onCheckSetup={() => {}} />);
    // Focused first, as a click does in the web view and does not in jsdom.
    const switcher = screen.getByRole("button", { name: "Project /p" });
    act(() => switcher.focus());
    fireEvent.click(switcher);
    const form = screen.getByRole("dialog", { name: "project" });
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: "/q" } });
    fireEvent.keyDown(window, { key: "Escape" });

    expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
    expect(onOpen).not.toHaveBeenCalled();
    expect(switcher).toHaveFocus();
  });

  it("closes the form on Close, opening nothing", () => {
    const onOpen = vi.fn();
    const form = openForm({ cwd: "" }, onOpen);
    fireEvent.click(within(form).getByRole("button", { name: "Close" }));

    expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("opens the project typed into the form, trimmed, and closes", () => {
    const onOpen = vi.fn();
    const form = openForm({ cwd: "/p" }, onOpen);
    fireEvent.change(within(form).getByLabelText("Project folder"), { target: { value: " /q " } });
    fireEvent.click(within(form).getByRole("button", { name: "Open" }));

    expect(onOpen).toHaveBeenCalledWith({ cwd: "/q" });
    expect(screen.queryByRole("dialog", { name: "project" })).not.toBeInTheDocument();
  });
});
