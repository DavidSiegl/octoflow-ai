/** How the window picks its colours (styles.css's roles): from the system's light or dark preference, or always one. */
export type Theme = "system" | "light" | "dark";

// The theme picked in Settings, kept per viewer across starts, as JSON.
const THEME_KEY = "orchestrator.theme";

/** The theme saved on this computer: "system" when none is, it is not one of Theme's, or storage cannot be read. */
export function savedTheme(): Theme {
  try {
    const saved: unknown = JSON.parse(localStorage.getItem(THEME_KEY) ?? "null");
    return saved === "light" || saved === "dark" ? saved : "system";
  } catch {
    return "system";
  }
}

/** Show the window in theme, then save it for later starts. Throws, the theme still shown, when it cannot be saved. */
export function chooseTheme(theme: Theme): void {
  show(theme);
  localStorage.setItem(THEME_KEY, JSON.stringify(theme));
}

/** Show the window in the saved theme. Called once before the app renders, so that it never shows in the other. */
export function showSavedTheme(): void {
  show(savedTheme());
}

// The root's color-scheme picks each light-dark() in styles.css; with none set here, the stylesheet's "light dark"
// follows the system.
function show(theme: Theme): void {
  document.documentElement.style.colorScheme = theme === "system" ? "" : theme;
}
