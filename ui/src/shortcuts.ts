import { inComposition } from "./composition";

/** A key the app acts on, as shortcutOf reads one: New run (`new-run`), project tab `tab` counted from 0, the next ask
 * of the needs-you dialog's (`next-ask`), the runs filter (`find-runs`), and the New run form's Start (`start`). The
 * list shortcutList gives Settings says what each does; App and RunForm (`start`) carry it out. */
export type Shortcut = "new-run" | "next-ask" | "find-runs" | "start" | { tab: number };

/** The shortcut that event, a keydown, is; null for any other key. A shortcut is its key with the platform's modifier
 * alone held, Cmd on macOS and Ctrl elsewhere: with Shift, Alt or the other modifier too it is no shortcut, nor is a key
 * an input method's composition takes (composition.ts). Letters are read by the Latin letter the layout gives, so that
 * Dvorak's N is N, or on a layout that types none there (Cyrillic, Greek, Hebrew) by the key's place on the keyboard;
 * digits by their place always, so that 1–9 are found on a layout that types digits with Shift (AZERTY). Reads the
 * platform from navigator each call. */
export function shortcutOf(event: KeyboardEvent): Shortcut | null {
  const mac = onMac();
  const modifier = mac ? event.metaKey : event.ctrlKey;
  const other = mac ? event.ctrlKey : event.metaKey;
  if (!modifier || other || event.shiftKey || event.altKey || inComposition(event)) {
    return null;
  }
  const digit = /^Digit([1-9])$/.exec(event.code);
  if (digit) {
    return { tab: Number(digit[1]) - 1 };
  }
  const key = /^[a-z]$/i.test(event.key) ? event.key : (/^Key([A-Z])$/.exec(event.code)?.[1] ?? event.key);
  return KEYS.find((k) => k.key.toLowerCase() === key.toLowerCase())?.shortcut ?? null;
}

/** The keys the app has, for Settings to list, in this order: the keys as the user presses them on this platform, then
 * what they do. */
export function shortcutList(): { keys: string; does: string }[] {
  const mod = onMac() ? "Cmd" : "Ctrl";
  const list = KEYS.map(({ key, does }) => ({ keys: `${mod}+${key}`, does }));
  list.splice(1, 0, { keys: `${mod}+1 … ${mod}+9`, does: "Show project tab 1 … 9" });
  return list;
}

// The keys by their event.key, case aside (shortcutOf's doc says how a letter is read), and what each does; all but 1–9, which shortcutOf reads by place and
// shortcutList lists as one, after the first.
const KEYS: { key: string; shortcut: Shortcut; does: string }[] = [
  { key: "N", shortcut: "new-run", does: "New run in the project shown" },
  { key: "J", shortcut: "next-ask", does: "Show the next run that needs you, on its agent's tab" },
  { key: "K", shortcut: "find-runs", does: "Find runs: the runs filter" },
  { key: "Enter", shortcut: "start", does: "Start the run, in New run" },
];

// navigator.platform is the one platform hint WebKit's web view, the app's on both Linux and macOS, gives:
// userAgentData is Chromium's.
function onMac(): boolean {
  return navigator.platform.startsWith("Mac");
}
