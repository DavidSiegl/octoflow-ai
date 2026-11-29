import { type KeyboardEvent, type ReactNode, useId, useRef } from "react";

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
}

/** Tabs as the WAI-ARIA tabs pattern has them (https://www.w3.org/WAI/ARIA/apg/patterns/tabs/): a tablist, unnamed,
 * with the chosen tab alone in the Tab order, ArrowLeft and ArrowRight (wrapping round), Home and End choosing and
 * focusing another; then a panel for each tab, named by it, all but the chosen tab's hidden. */
export function Tabs<K extends string>({ tabs, chosen, onChoose, panel }: Props<K>) {
  const id = useId();
  // The tabs' buttons, by key, for the arrow keys to focus the one they choose.
  const buttons = useRef(new Map<K, HTMLButtonElement>());
  const tabId = (key: K) => `${id}-tab-${key}`;
  const panelId = (key: K) => `${id}-panel-${key}`;
  const onKeyDown = (event: KeyboardEvent) => {
    const at = tabs.findIndex((t) => t.key === chosen);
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
        {tabs.map((t) => (
          <button
            key={t.key}
            ref={(button) => {
              if (button) buttons.current.set(t.key, button);
              else buttons.current.delete(t.key);
            }}
            id={tabId(t.key)}
            type="button"
            role="tab"
            aria-selected={t.key === chosen}
            aria-controls={panelId(t.key)}
            tabIndex={t.key === chosen ? 0 : -1}
            title={t.title}
            onClick={() => onChoose(t.key)}
          >
            {t.label}
          </button>
        ))}
      </div>
      {tabs.map((t) => (
        <div key={t.key} role="tabpanel" id={panelId(t.key)} aria-labelledby={tabId(t.key)} hidden={t.key !== chosen}>
          {panel(t.key)}
        </div>
      ))}
    </>
  );
}
