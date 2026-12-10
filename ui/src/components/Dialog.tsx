import { useEffect, useId, useLayoutEffect, useState, useSyncExternalStore, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Project } from "../api";

interface Props {
  /** Shown at the top of the dialog; also its accessible name, what a screen reader announces it by. */
  title: string;
  /** The project the dialog is about, shown under the title; none, or one with no folder (cwd ""), for a dialog about
   * no project. */
  project?: Project;
  /** A sentence on what the dialog is about that its title does not say, shown under it: also its accessible
   * description, which a screen reader says after the name as the dialog opens. None by default. */
  description?: string;
  /** A class for the box besides `dialog`, for what its content needs. */
  className: string;
  /** What Escape does while this dialog is in front of any other; without it, Escape does nothing to it. */
  onEscape?: () => void;
  children: ReactNode;
}

/** A modal box over the rest of the window: its title, the project it is about if any, and children. While it is
 * open, everything else in the window is inert, unreachable by Tab, clicks and keys, so that nothing behind it, such
 * as the project tabs, can change what it is about. A dialog opened later is in front of one opened earlier,
 * which is inert until the later one closes. A child with `autoFocus` takes the focus when the dialog opens; when it
 * closes, the focus goes back to whatever had it when the dialog opened, or, when that is disabled or no longer in
 * the window, to the first enabled control in the nearest of its ancestors at the opening that still is and holds
 * one. */
export function Dialog({ title, project, description, className, onEscape, children }: Props) {
  // The child of document.body the dialog is rendered into, outside the app's root, so that the root can be inert.
  const [host] = useState(() => document.createElement("div"));
  const titleId = useId();
  const descriptionId = useId();
  // True once host is in the document. The children render only then: React focuses an `autoFocus` child as it
  // commits it, before this component's layout effect could attach host, and a detached node does not take focus.
  const [attached, setAttached] = useState(false);
  useLayoutEffect(() => {
    // What had the focus as the dialog opened, then its ancestors, nearest first; empty when nothing had it. Read now:
    // the render that closes the dialog may take that element out of the document, and with it the way up.
    const returnTo: HTMLElement[] = [];
    if (document.activeElement !== document.body) {
      for (let e = document.activeElement; e instanceof HTMLElement; e = e.parentElement) {
        returnTo.push(e);
      }
    }
    document.body.append(host);
    open.push(host);
    settleInert();
    tellOpenChanged();
    // The one extra render this causes, on opening, is the one that renders the children.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setAttached(true);
    return () => {
      open.splice(open.indexOf(host), 1);
      host.remove();
      madeInert.delete(host);
      settleInert();
      tellOpenChanged();
      // Only now: the webviews do not focus an element under `inert`, which settleInert has just lifted.
      giveBackFocus(returnTo);
    };
  }, [host]);
  useEffect(() => {
    if (!onEscape) {
      return;
    }
    escapes.set(host, onEscape);
    return () => {
      escapes.delete(host);
    };
  }, [host, onEscape]);
  if (!attached) {
    return null;
  }
  return createPortal(
    <div className="dialog-backdrop">
      <section className={`dialog ${className}`} role="dialog" aria-modal="true" aria-labelledby={titleId}
        aria-describedby={description === undefined ? undefined : descriptionId}
      >
        <h2 id={titleId}>{title}</h2>
        {project?.cwd && (
          <p className="where">
            {project.cwd} on this computer
          </p>
        )}
        {description !== undefined && <p id={descriptionId}>{description}</p>}
        {children}
      </section>
    </div>,
    host,
  );
}

/** How many Dialogs are open in the window now; the component re-renders as one opens or closes. */
// A hook over this module's own list of open dialogs; Fast Refresh reloading the module whole costs nothing here.
// eslint-disable-next-line react-refresh/only-export-components
export function useOpenDialogs(): number {
  return useSyncExternalStore(subscribeToOpen, () => open.length);
}

function subscribeToOpen(listener: () => void): () => void {
  openListeners.add(listener);
  return () => openListeners.delete(listener);
}

// What useOpenDialogs is told by when a dialog opens or closes.
const openListeners = new Set<() => void>();

function tellOpenChanged() {
  for (const listener of openListeners) {
    listener();
  }
}

// The controls that can take the focus, as far as a selector can tell: disabled ones are weeded out by trying.
const FOCUSABLE = "button, input, select, textarea, a[href], [tabindex]:not([tabindex='-1'])";

// Focuses returnTo's first element, the opener; or when it does not take the focus, being disabled or gone from the
// document, the first control that does in the nearest of the rest, its ancestors, still in the document.
function giveBackFocus(returnTo: HTMLElement[]) {
  const [opener] = returnTo;
  opener?.focus();
  // Checked later: the render that closed the dialog may remove or disable opener, or enable the controls around it,
  // and React can run this cleanup before it applies that. Only if nothing has the focus then: removing the focused
  // element leaves it on body, and something else may have taken it, such as a dialog opened in the same render.
  queueMicrotask(() => {
    if (document.activeElement !== null && document.activeElement !== document.body) {
      return;
    }
    for (const around of returnTo.filter((e) => e.isConnected)) {
      const candidates = around === opener ? [opener] : around.querySelectorAll<HTMLElement>(FOCUSABLE);
      for (const control of candidates) {
        control.focus();
        if (document.activeElement === control) {
          return;
        }
      }
    }
  });
}

// The open dialogs' hosts, in the order they opened: the last is in front.
const open: HTMLElement[] = [];
// What Escape does, by the host of each open dialog that has onEscape.
const escapes = new Map<HTMLElement, () => void>();
// One listener for every dialog, which reads the front one once per key: with a listener each, a dialog behind could
// find itself in front after an earlier listener closed the front one, as React may commit between listeners. A held
// Escape's repeats are not presses: each would close the next dialog to come to the front. An Escape during an input
// method's composition, as in typing Japanese, is the composition's: it drops the candidate being picked. WebKit, the
// web view on Linux and macOS, sends the key that ends a composition after compositionend, with isComposing false and
// keyCode 229 (https://bugs.webkit.org/show_bug.cgi?id=165004).
window.addEventListener("keydown", (event) => {
  const front = open.at(-1);
  const composing = event.isComposing || event.keyCode === 229;
  if (event.key === "Escape" && !event.repeat && !composing && front) {
    escapes.get(front)?.();
  }
});
// The children of document.body that are inert because a dialog is in front of them, not because anything else made
// them so.
const madeInert = new Set<Element>();

// Makes every child of document.body but the front dialog's host inert, and lets go of those it made inert once no
// dialog is in front of them.
function settleInert() {
  const front = open.at(-1);
  for (const child of document.body.children) {
    if (front && child !== front) {
      if (!child.hasAttribute("inert")) {
        child.setAttribute("inert", "");
        madeInert.add(child);
      }
    } else if (madeInert.delete(child)) {
      child.removeAttribute("inert");
    }
  }
}
