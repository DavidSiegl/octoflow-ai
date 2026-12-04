import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { CONNECTION, FakeWindow, stubServer } from "./test/fakes";
import { showSavedTheme } from "./theme";

// The themes the page set on the window, its title bar's, in the order the calls were made. setThemeError, when set,
// is what each call fails with; with hold true, each call stays unsettled until its function in held is called.
const titleBar = vi.hoisted(() => ({ themes: [] as string[], setThemeError: null as string | null, hold: false, held: [] as (() => void)[] }));
vi.mock("@tauri-apps/api/window", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/window")>()),
  getCurrentWindow: () => ({
    setTheme: (theme: string) => {
      if (titleBar.setThemeError !== null) return Promise.reject(new Error(titleBar.setThemeError));
      titleBar.themes.push(theme);
      return titleBar.hold ? new Promise<void>((resolve) => titleBar.held.push(resolve)) : Promise.resolve();
    },
  }),
}));

const root = document.documentElement;

/** The app with Settings open; the dialog. */
async function openSettings(): Promise<HTMLElement> {
  stubServer({}, {});
  render(<App connect={() => Promise.resolve(CONNECTION)} appWindow={new FakeWindow()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
  return screen.getByRole("dialog", { name: "settings" });
}

// The theme the window shows: what styles.css's :root[data-theme] rules read, "system" for none.
const shown = () => root.dataset.theme ?? "system";

afterEach(() => {
  titleBar.themes = [];
  titleBar.setThemeError = null;
  titleBar.hold = false;
  titleBar.held.forEach((release) => release());
  titleBar.held = [];
  delete root.dataset.theme;
  localStorage.clear();
  vi.restoreAllMocks();
});

describe("the theme", () => {
  it("follows the system until one is picked", async () => {
    showSavedTheme();
    expect(shown()).toBe("system");
    const dialog = await openSettings();
    expect(within(dialog).getByRole("radio", { name: "Follow the system" })).toBeChecked();
  });

  it("shows the window in the theme picked in Settings, and again on the next start", async () => {
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always light" }));
    expect(shown()).toBe("light");
    expect(within(dialog).getByRole("radio", { name: "Always light" })).toBeChecked();
    delete root.dataset.theme;
    showSavedTheme();
    expect(shown()).toBe("light");
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    expect(shown()).toBe("dark");
    fireEvent.click(within(dialog).getByRole("radio", { name: "Follow the system" }));
    expect(shown()).toBe("system");
    root.dataset.theme = "dark";
    showSavedTheme();
    expect(shown()).toBe("system");
  });

  it("takes a saved value it does not know as following the system", () => {
    localStorage.setItem("orchestrator.theme", JSON.stringify("sepia"));
    root.dataset.theme = "dark";
    showSavedTheme();
    expect(shown()).toBe("system");
  });

  it("shows a theme it cannot save, and says it was not saved", async () => {
    const dialog = await openSettings();
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("the quota is exceeded");
    });
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    expect(shown()).toBe("dark");
    expect(within(dialog).getByRole("radio", { name: "Always dark" })).toBeChecked();
    const failure = await within(dialog).findByRole("alert");
    expect(failure).toHaveTextContent("The theme is not saved for the next start: the quota is exceeded");
    // A second pick that fails alike is said again: a new alert, not the old one left as it was.
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always light" }));
    expect(within(dialog).getByRole("alert")).not.toBe(failure);
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    fireEvent.click(screen.getByRole("button", { name: "Settings…" }));
    const again = screen.getByRole("dialog", { name: "settings" });
    expect(within(again).getByRole("radio", { name: "Always dark" })).toBeChecked();
  });

  it("draws the window's title bar in a fixed theme shown, in the order picked, and leaves it be for the system's", async () => {
    showSavedTheme();
    localStorage.setItem("orchestrator.theme", JSON.stringify("dark"));
    showSavedTheme();
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always light" }));
    fireEvent.click(within(dialog).getByRole("radio", { name: "Follow the system" }));
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    await vi.waitFor(() => expect(titleBar.themes).toEqual(["dark", "light", "dark"]));
  });

  it("asks the title bar for a theme only once the last ask has settled", async () => {
    titleBar.hold = true;
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always light" }));
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    await vi.waitFor(() => expect(titleBar.themes).toEqual(["light"]));
    await new Promise((resolve) => setTimeout(resolve, 20));
    expect(titleBar.themes).toEqual(["light"]);
    titleBar.held[0]?.();
    await vi.waitFor(() => expect(titleBar.themes).toEqual(["light", "dark"]));
  });

  it("shows a theme in the page though the title bar cannot take it, and warns of that on the console", async () => {
    titleBar.setThemeError = "not allowed";
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    expect(shown()).toBe("dark");
    await vi.waitFor(() => expect(warn).toHaveBeenCalledWith("could not draw the title bar in the theme:", expect.objectContaining({ message: "not allowed" })));
    expect(within(dialog).queryByRole("alert")).toBeNull();
  });
});
