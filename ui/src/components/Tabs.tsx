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
  /** The chosen tab's panel. */
  children: ReactNode;
}

/** Tabs as the WAI-ARIA tabs pattern has them (https://www.w3.org/WAI/ARIA/apg/patterns/tabs/): a tablist, unnamed,
 * with the chosen tab alone in the Tab order, ArrowLeft and ArrowRight (wrapping round), Home and End choosing and
 * focusing another; then one panel, the chosen tab's, named by it, holding children. The other tabs' panels are not
 * drawn, so only the chosen tab controls one. */
export function Tabs<K extends string>({ tabs, chosen, onChoose, children }: Props<K>) {
  const id = useId();
  // The tabs' buttons, by key, for the arrow keys to focus the one they choose.
  const buttons = useRef(new Map<K, HTMLButtonElement>());
  const tabId = (key: K) => `${id}-tab-${key}`;
  const panelId = `${id}-panel`;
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
            aria-controls={t.key === chosen ? panelId : undefined}
            tabIndex={t.key === chosen ? 0 : -1}
            title={t.title}
            onClick={() => onChoose(t.key)}
          >
            {t.label}
          </button>
        ))}
      </div>
      <div role="tabpanel" id={panelId} aria-labelledby={tabId(chosen)}>
        {children}
      </div>
    </>
  );
}
