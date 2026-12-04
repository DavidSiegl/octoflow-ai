import { type KeyboardEvent, type ReactNode, useEffect, useId, useLayoutEffect, useRef, useState } from "react";

/** One tab: key tells it from the others and is what onChoose is given; label is what it shows, and its accessible
 * name; title, if any, its tooltip. */
export interface Tab<K extends string> {
  key: K;
  label: ReactNode;
  title?: string;
}

interface Props<K extends string> {
  tabs: Tab<K>[];
  /** The key of the tab shown; one of tabs'. */
  chosen: K;
  /** Called with the key of the tab clicked, or chosen from the keyboard. */
  onChoose: (key: K) => void;
  /** What the panel of the tab keyed key holds. Every tab's panel is drawn, those of the tabs not chosen hidden, so
   * what they hold stays mounted, its state with it; a caller that wants a panel dropped while hidden returns null for
   * it. */
  panel: (key: K) => ReactNode;
  /** Makes the tabs closable: called with the key of a tab whose × is clicked, or that has the focus as Delete is
   * pressed, or Backspace, which the Mac's delete key sends. The caller removes it from tabs, choosing another if it
   * was chosen; the focus, if it was on the strip, goes to the tab then chosen. Without it, tabs have no ×. */
  onClose?: (key: K) => void;
  /** Drawn after the tablist, before the panels, as a sibling of both: what the strip ends with, such as a button
   * that adds a tab. */
  end?: ReactNode;
}

/** Tabs as the WAI-ARIA tabs pattern has them (https://www.w3.org/WAI/ARIA/apg/patterns/tabs/): a tablist, unnamed,
 * with the chosen tab alone in the Tab order, ArrowLeft and ArrowRight (wrapping round), Home and End choosing and
 * focusing another; then end, if any; then a panel for each tab, named by it, all but the chosen tab's hidden. A
 * closable tab's × is named "Close " and the tab's title, or its key without one, and is left out of the Tab order:
 * Delete or Backspace closes the focused tab from the keyboard. The ×s are drawn after the tablist, which holds only
 * tabs as the pattern asks (axe's aria-required-children), each laid over the right edge of its tab; the tablist and
 * its ×s then share a `.tab-strip`, the element that scrolls. */
export function Tabs<K extends string>({ tabs, chosen, onChoose, panel, onClose, end }: Props<K>) {
  const id = useId();
  // The tabs' buttons, by key, for the arrow keys to focus the one they choose.
  const buttons = useRef(new Map<K, HTMLButtonElement>());
  // True from a close made while the focus was on the strip until the tab then chosen has it.
  const refocus = useRef(false);
  // The element holding the tablist and the ×s, which the ×s are placed within; null without onClose.
  const strip = useRef<HTMLDivElement>(null);
  // Where each closable tab's × goes, by key: the tab's right edge, top and height in px within the strip, as last
  // measured; a tab not yet measured has no entry.
  const [edges, setEdges] = useState<ReadonlyMap<K, Edge>>(new Map());
  // The tabs' keys in order, as one string: a tab added, closed or moved shifts the tabs after it without resizing any.
  const order = JSON.stringify(tabs.map((t) => t.key));
  const closable = onClose !== undefined;
  // Measured when the tabs change order, and when any tab changes size: its label changed, or the strip narrowed or
  // widened, by the window or a scrollbar, so that the tabs shrank or grew. A measure that finds the edges as they were
  // renders nothing.
  useLayoutEffect(() => {
    const within = strip.current;
    if (!within) {
      return;
    }
    const measure = () =>
      setEdges((before) => {
        const box = within.getBoundingClientRect();
        const left = box.left + within.clientLeft - within.scrollLeft;
        const top = box.top + within.clientTop - within.scrollTop;
        const after = new Map<K, Edge>();
        for (const [key, b] of buttons.current) {
          const tab = b.getBoundingClientRect();
          after.set(key, { left: tab.right - left, top: tab.top - top, height: tab.height });
        }
        return sameEdges(before, after) ? before : after;
      });
    measure();
    const observer = new ResizeObserver(measure);
    for (const b of buttons.current.values()) {
      observer.observe(b);
    }
    return () => observer.disconnect();
  }, [order, closable]);
  useEffect(() => {
    if (refocus.current) {
      refocus.current = false;
      buttons.current.get(chosen)?.focus();
    }
  });
  // By position, not key: a key, a project's folder say, may hold what an id cannot, such as a space.
  const tabId = (at: number) => `${id}-tab-${at}`;
  const panelId = (at: number) => `${id}-panel-${at}`;
  const close = (key: K, strip: Element) => {
    refocus.current = strip.contains(document.activeElement);
    onClose?.(key);
  };
  const onKeyDown = (event: KeyboardEvent) => {
    const at = tabs.findIndex((t) => t.key === chosen);
    if ((event.key === "Delete" || event.key === "Backspace") && onClose) {
      const focused = tabs.find((t) => buttons.current.get(t.key) === document.activeElement);
      if (focused) {
        event.preventDefault();
        close(focused.key, event.currentTarget);
      }
      return;
    }
    const to = { ArrowRight: at + 1, ArrowLeft: at - 1, Home: 0, End: tabs.length - 1 }[event.key];
    if (to === undefined) {
      return;
    }
    event.preventDefault();
    const next = tabs[(to + tabs.length) % tabs.length];
    if (next) {
      onChoose(next.key);
      buttons.current.get(next.key)?.focus();
    }
  };
  const tablist = (
    <div role="tablist" onKeyDown={onKeyDown}>
      {tabs.map((t, at) => (
        <button
          key={t.key}
          ref={(button) => {
            if (button) buttons.current.set(t.key, button);
            else buttons.current.delete(t.key);
          }}
          id={tabId(at)}
          type="button"
          role="tab"
          aria-selected={t.key === chosen}
          aria-controls={panelId(at)}
          tabIndex={t.key === chosen ? 0 : -1}
          title={t.title}
          onClick={() => onChoose(t.key)}
        >
          {t.label}
        </button>
      ))}
    </div>
  );
  return (
    <>
      {onClose ? (
        <div className="tab-strip" ref={strip}>
          {tablist}
          {tabs.map((t) => {
            const edge = edges.get(t.key);
            return (
              <button
                key={t.key}
                type="button"
                className="tab-close"
                aria-label={`Close ${t.title ?? t.key}`}
                title="Close"
                tabIndex={-1}
                style={edge && { left: edge.left, top: edge.top, height: edge.height }}
                onClick={(event) => close(t.key, event.currentTarget.parentElement ?? event.currentTarget)}
              >
                ×
              </button>
            );
          })}
        </div>
      ) : (
        tablist
      )}
      {end}
      {tabs.map((t, at) => (
        <div key={t.key} role="tabpanel" id={panelId(at)} aria-labelledby={tabId(at)} hidden={t.key !== chosen}>
          {panel(t.key)}
        </div>
      ))}
    </>
  );
}

/** Where a closable tab's × is laid: left is the tab's right edge, and top and height the tab's, in px (fractions
 * kept, so the × meets a shrunk tab without a seam) from the strip's padding edge, as scrolled to its start. */
interface Edge {
  left: number;
  top: number;
  height: number;
}

/** Whether before and after place every × alike. */
function sameEdges<K>(before: ReadonlyMap<K, Edge>, after: ReadonlyMap<K, Edge>): boolean {
  if (before.size !== after.size) {
    return false;
  }
  for (const [key, a] of after) {
    const b = before.get(key);
    if (!b || b.left !== a.left || b.top !== a.top || b.height !== a.height) {
      return false;
    }
  }
  return true;
}
