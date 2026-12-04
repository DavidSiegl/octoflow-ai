import { getCurrentWindow } from "@tauri-apps/api/window";

/** How the window picks its colours (styles.css's roles): from the system's light or dark preference, or always one. */
export type Theme = "system" | "light" | "dark";

// The theme picked in Settings, kept per viewer across starts, as JSON.
const THEME_KEY = "orchestrator.theme";

/** The theme the window's page shows now: the one last chosen or shown from storage, "system" before either. */
export function shownTheme(): Theme {
  const shown = document.documentElement.dataset.theme;
  return shown === "light" || shown === "dark" ? shown : "system";
}

/** Show the window in theme, then save it for later starts. Throws, the theme still shown, when it cannot be saved. */
export function chooseTheme(theme: Theme): void {
  show(theme);
  localStorage.setItem(THEME_KEY, JSON.stringify(theme));
}

/** Show the window in the theme saved on this computer: the system's when none is, the saved one is not one of
 * Theme's, or storage cannot be read. Called once before the app renders; the stylesheet may paint the system's
 * theme before it, as it loads ahead of this script. */
export function showSavedTheme(): void {
  show(savedTheme());
}

function savedTheme(): Theme {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(THEME_KEY) ?? "null");
    return saved === "light" || saved === "dark" ? saved : "system";
  } catch {
    return "system";
  }
}

// The title bar's theme requests, in the order made: each is sent once the one before it has settled, as Tauri runs
// each IPC call as a task of its own, and two in flight together could land in either order.
let titleBar: Promise<void> = Promise.resolve();

// The page, and the window's own decorations, its title bar, which the page's styles cannot reach. styles.css's
// :root[data-theme] rules fix the page's theme; with no attribute, the stylesheet follows the system.
//
// The title bar is given a fixed theme only, never null for the system's: on Linux tao takes null as light, not as
// the system's (tao 0.37.2, platform_impl/linux/event_loop.rs, set_gtk_application_prefer_dark_theme), and the window
// starts in the system's on every platform. So the title bar of a window turned back to "system" keeps the last
// fixed theme until the next start (TODO.md). A title bar that cannot take the theme (outside the Tauri shell,
// core:window:allow-set-theme not granted) leaves the page in it, and only warns.
function show(theme: Theme): void {
  if (theme === "system") {
    delete document.documentElement.dataset.theme;
    return;
  }
  document.documentElement.dataset.theme = theme;
  titleBar = titleBar
    .then(() => getCurrentWindow().setTheme(theme))
    .catch((error: unknown) => console.warn("could not draw the title bar in the theme:", error));
}
