import { Fragment, type KeyboardEvent, type ReactNode, useEffect, useId, useRef } from "react";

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
 * closable tab's ×, after it in the tablist, is named "Close " and the tab's title, or its key without one, and is left
 * out of the Tab order: Delete or Backspace closes the focused tab from the keyboard. */
export function Tabs<K extends string>({ tabs, chosen, onChoose, panel, onClose, end }: Props<K>) {
  const id = useId();
  // The tabs' buttons, by key, for the arrow keys to focus the one they choose.
  const buttons = useRef(new Map<K, HTMLButtonElement>());
  // True from a close made while the focus was on the strip until the tab then chosen has it.
  const refocus = useRef(false);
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
  return (
    <>
      <div role="tablist" onKeyDown={onKeyDown}>
        {tabs.map((t, at) => (
          <Fragment key={t.key}>
            <button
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
            {onClose && (
              <button
                type="button"
                className="tab-close"
                aria-label={`Close ${t.title ?? t.key}`}
                title="Close"
                tabIndex={-1}
                onClick={(event) => close(t.key, event.currentTarget.parentElement ?? event.currentTarget)}
              >
                ×
              </button>
            )}
          </Fragment>
        ))}
      </div>
      {end}
      {tabs.map((t, at) => (
        <div key={t.key} role="tabpanel" id={panelId(at)} aria-labelledby={tabId(at)} hidden={t.key !== chosen}>
          {panel(t.key)}
        </div>
      ))}
    </>
  );
}
