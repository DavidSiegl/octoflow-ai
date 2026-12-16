/** How large a run's output views (styles.css's `.output`: an agent's conversation or pane, a run's file or log) draw
 * their text, each step about 15% larger than the one before; "small" is the window's own size. The rest of the window
 * keeps its size whatever the step. */
export type OutputSize = "small" | "normal" | "large" | "largest";

// The steps, smallest first.
const OUTPUT_SIZES: readonly OutputSize[] = ["small", "normal", "large", "largest"];

// The step shown when none is saved, or the saved one cannot be read.
const DEFAULT_SIZE: OutputSize = "normal";

// The output size picked in Settings, kept per viewer across starts, as JSON.
const OUTPUT_SIZE_KEY = "orchestrator.outputSize";

/** The output size the window's page shows now: the one last chosen or shown from storage, "normal" before either. */
export function shownOutputSize(): OutputSize {
  return asOutputSize(document.documentElement.dataset.outputSize);
}

/** Show the output at size, then save it for later starts. Throws, the size still shown, when it cannot be saved. */
export function chooseOutputSize(size: OutputSize): void {
  show(size);
  localStorage.setItem(OUTPUT_SIZE_KEY, JSON.stringify(size));
}

/** Show the output at the size saved on this computer: "normal" when none is, the saved one is not one of
 * OutputSize's, or storage cannot be read. Called once before the app renders. */
export function showSavedOutputSize(): void {
  let saved: unknown;
  try {
    saved = JSON.parse(localStorage.getItem(OUTPUT_SIZE_KEY) ?? "null");
  } catch {
    saved = null;
  }
  show(asOutputSize(saved));
}

function asOutputSize(candidate: unknown): OutputSize {
  return OUTPUT_SIZES.find((size) => size === candidate) ?? DEFAULT_SIZE;
}

// What aroundOutputResize was given and not yet told to stop.
const keepers = new Set<() => () => void>();

/** Have keep called just before the output is shown at another size, while the page is still laid out at the old one,
 * and the function keep returns just after, at the new one: for what the change would lose without an event to say so,
 * such as a scroll position at a view's end. Nothing is called for a pick of the size already shown. Returns the
 * function that stops it. */
export function aroundOutputResize(keep: () => () => void): () => void {
  keepers.add(keep);
  return () => keepers.delete(keep);
}

// By styles.css's :root[data-output-size] rules, which give each step its factor.
function show(size: OutputSize): void {
  const root = document.documentElement;
  if (root.dataset.outputSize === size) {
    return;
  }
  const afters = [...keepers].map((keep) => keep());
  root.dataset.outputSize = size;
  afters.forEach((after) => after());
}
