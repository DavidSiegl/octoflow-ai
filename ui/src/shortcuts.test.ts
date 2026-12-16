import { afterEach, describe, expect, it, vi } from "vitest";
import { shortcutList, shortcutOf } from "./shortcuts";

/** A keydown of key, with code (by default the letter's or digit's key, or key itself) and the modifiers init holds. */
function keydown(key: string, init: KeyboardEventInit = {}): KeyboardEvent {
  const code = /^[a-z]$/i.test(key) ? `Key${key.toUpperCase()}` : /^\d$/.test(key) ? `Digit${key}` : key;
  return new KeyboardEvent("keydown", { key, code, ...init });
}

/** Has navigator say the app runs on macOS, until the test ends. */
const onMac = () => vi.spyOn(navigator, "platform", "get").mockReturnValue("MacIntel");

afterEach(() => {
  vi.restoreAllMocks();
});

describe("shortcutOf", () => {
  it("reads each key with Ctrl alone off macOS", () => {
    expect(shortcutOf(keydown("n", { ctrlKey: true }))).toBe("new-run");
    expect(shortcutOf(keydown("j", { ctrlKey: true }))).toBe("next-ask");
    expect(shortcutOf(keydown("k", { ctrlKey: true }))).toBe("find-runs");
    expect(shortcutOf(keydown("Enter", { ctrlKey: true }))).toBe("start");
    expect(shortcutOf(keydown("1", { ctrlKey: true }))).toEqual({ tab: 0 });
    expect(shortcutOf(keydown("9", { ctrlKey: true }))).toEqual({ tab: 8 });
    expect(shortcutOf(keydown("n", { metaKey: true }))).toBeNull();
  });

  it("reads each key with Cmd alone on macOS", () => {
    onMac();
    expect(shortcutOf(keydown("n", { metaKey: true }))).toBe("new-run");
    expect(shortcutOf(keydown("Enter", { metaKey: true }))).toBe("start");
    expect(shortcutOf(keydown("3", { metaKey: true }))).toEqual({ tab: 2 });
    expect(shortcutOf(keydown("n", { ctrlKey: true }))).toBeNull();
    expect(shortcutOf(keydown("n", { ctrlKey: true, metaKey: true }))).toBeNull();
  });

  it("takes no plain key, and none with Shift, Alt or the other modifier held too", () => {
    expect(shortcutOf(keydown("n"))).toBeNull();
    expect(shortcutOf(keydown("Enter"))).toBeNull();
    expect(shortcutOf(keydown("1"))).toBeNull();
    expect(shortcutOf(keydown("n", { ctrlKey: true, shiftKey: true }))).toBeNull();
    expect(shortcutOf(keydown("k", { ctrlKey: true, altKey: true }))).toBeNull();
    expect(shortcutOf(keydown("j", { ctrlKey: true, metaKey: true }))).toBeNull();
  });

  it("takes no other key, nor 0", () => {
    expect(shortcutOf(keydown("a", { ctrlKey: true }))).toBeNull();
    expect(shortcutOf(keydown("0", { ctrlKey: true }))).toBeNull();
    expect(shortcutOf(keydown("Escape", { ctrlKey: true }))).toBeNull();
  });

  it("takes no key of an input method's composition", () => {
    expect(shortcutOf(keydown("n", { ctrlKey: true, isComposing: true }))).toBeNull();
    // WebKit's key that ends a composition (composition.ts).
    const ending = keydown("Enter", { ctrlKey: true });
    Object.defineProperty(ending, "keyCode", { value: 229 });
    expect(shortcutOf(ending)).toBeNull();
  });

  it("reads letters by the character typed, with Caps Lock too, and digits by their place on the keyboard", () => {
    expect(shortcutOf(keydown("K", { ctrlKey: true }))).toBe("find-runs");
    // Dvorak's K is on QWERTY's V.
    expect(shortcutOf(keydown("k", { code: "KeyV", ctrlKey: true }))).toBe("find-runs");
    // AZERTY's 1 key types & without Shift.
    expect(shortcutOf(keydown("&", { code: "Digit1", ctrlKey: true }))).toEqual({ tab: 0 });
  });

  it("reads a letter by its place on a layout with no Latin letters", () => {
    // Russian: the N key types т, J о, K л.
    expect(shortcutOf(keydown("т", { code: "KeyN", ctrlKey: true }))).toBe("new-run");
    expect(shortcutOf(keydown("о", { code: "KeyJ", ctrlKey: true }))).toBe("next-ask");
    expect(shortcutOf(keydown("л", { code: "KeyK", ctrlKey: true }))).toBe("find-runs");
    // A Latin letter is read by the character still: on Dvorak, N is on QWERTY's L, and QWERTY's N types b.
    expect(shortcutOf(keydown("n", { code: "KeyL", ctrlKey: true }))).toBe("new-run");
    expect(shortcutOf(keydown("b", { code: "KeyN", ctrlKey: true }))).toBeNull();
  });
});

describe("shortcutList", () => {
  it("lists the keys with Ctrl off macOS", () => {
    expect(shortcutList().map((s) => s.keys)).toEqual(["Ctrl+N", "Ctrl+1 … Ctrl+9", "Ctrl+J", "Ctrl+K", "Ctrl+Enter"]);
  });

  it("lists the keys with Cmd on macOS", () => {
    onMac();
    expect(shortcutList().map((s) => s.keys)).toEqual(["Cmd+N", "Cmd+1 … Cmd+9", "Cmd+J", "Cmd+K", "Cmd+Enter"]);
  });
});
