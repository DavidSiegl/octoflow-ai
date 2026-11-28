import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { App } from "./App";
import { CONNECTION, FakeWindow, stubServer } from "./test/fakes";
import { savedTheme, showSavedTheme } from "./theme";

const root = document.documentElement;

/** The app with Settings open; the dialog. */
async function openSettings(): Promise<HTMLElement> {
  stubServer({}, {});
  render(<App connect={() => Promise.resolve(CONNECTION)} appWindow={new FakeWindow()} />);
  fireEvent.click(await screen.findByRole("button", { name: "Settings…" }));
  return screen.getByRole("dialog", { name: "settings" });
}

afterEach(() => {
  root.style.colorScheme = "";
  vi.restoreAllMocks();
});

describe("the theme", () => {
  it("follows the system until one is picked, and leaves the stylesheet's color-scheme be", async () => {
    showSavedTheme();
    expect(root.style.colorScheme).toBe("");
    const dialog = await openSettings();
    expect(within(dialog).getByRole("radio", { name: "Follow the system" })).toBeChecked();
  });

  it("shows the window in the theme picked in Settings, and again on the next start", async () => {
    const dialog = await openSettings();
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always light" }));
    expect(root.style.colorScheme).toBe("light");
    expect(within(dialog).getByRole("radio", { name: "Always light" })).toBeChecked();
    root.style.colorScheme = "";
    showSavedTheme();
    expect([savedTheme(), root.style.colorScheme]).toEqual(["light", "light"]);
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    expect(root.style.colorScheme).toBe("dark");
    fireEvent.click(within(dialog).getByRole("radio", { name: "Follow the system" }));
    expect([savedTheme(), root.style.colorScheme]).toEqual(["system", ""]);
  });

  it("takes a saved value it does not know as following the system", () => {
    localStorage.setItem("orchestrator.theme", JSON.stringify("sepia"));
    showSavedTheme();
    expect([savedTheme(), root.style.colorScheme]).toEqual(["system", ""]);
  });

  it("shows a theme it cannot save, and says it was not saved", async () => {
    const dialog = await openSettings();
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("the quota is exceeded");
    });
    fireEvent.click(within(dialog).getByRole("radio", { name: "Always dark" }));
    expect(root.style.colorScheme).toBe("dark");
    expect(within(dialog).getByRole("radio", { name: "Always dark" })).toBeChecked();
    await waitFor(() => expect(dialog).toHaveTextContent("The theme is not saved for the next start: the quota is exceeded"));
  });
});
