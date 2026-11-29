/** How the window picks its colours (styles.css's roles): from the system's light or dark preference, or always one. */
export type Theme = "system" | "light" | "dark";

// The theme picked in Settings, kept per viewer across starts, as JSON.
const THEME_KEY = "orchestrator.theme";

/** The theme the window shows now: the one last chosen or shown from storage, "system" before either. */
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

// styles.css's :root[data-theme] rules fix the theme; with no attribute, the stylesheet follows the system.
function show(theme: Theme): void {
  if (theme === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = theme;
}
