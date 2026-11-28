import { useEffect, useLayoutEffect, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { Project } from "../api";

interface Props {
  /** The dialog's accessible name. */
  label: string;
  title: string;
  /** The project the dialog is about, shown under the title; none, or one with no folder (cwd ""), for a dialog about
   * no project. */
  project?: Project;
  /** A class for the box besides `dialog`, for what its content needs. */
  className: string;
  /** What Escape does while this dialog is in front of any other; without it, Escape does nothing to it. */
  onEscape?: () => void;
  children: ReactNode;
}

/** A modal box over the rest of the window: its title, the project it is about if any, and children. While it is
 * open, everything else in the window is inert, unreachable by Tab, clicks and keys, so that nothing behind it, such
 * as the project bar, can change what it is about. A dialog opened later is in front of one opened earlier, which is
 * inert until the later one closes. A child with `autoFocus` takes the focus when the dialog opens; when it closes,
 * the focus goes back to whatever had it when the dialog opened, if that is still in the window, or, when that is
 * disabled, to the nearest enabled control around it. */
export function Dialog({ label, title, project, className, onEscape, children }: Props) {
  // The child of document.body the dialog is rendered into, outside the app's root, so that the root can be inert.
  const [host] = useState(() => document.createElement("div"));
  // True once host is in the document. The children render only then: React focuses an `autoFocus` child as it
  // commits it, before this component's layout effect could attach host, and a detached node does not take focus.
  const [attached, setAttached] = useState(false);
  useLayoutEffect(() => {
    const opener = document.activeElement;
    document.body.append(host);
    open.push(host);
    settleInert();
    // The one extra render this causes, on opening, is the one that renders the children.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setAttached(true);
    return () => {
      open.splice(open.indexOf(host), 1);
      host.remove();
      madeInert.delete(host);
      settleInert();
      // Only now: the webviews do not focus an element under `inert`, which settleInert has just lifted.
      if (opener instanceof HTMLElement && opener.isConnected) {
        giveBackFocus(opener);
      }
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
      <section className={`dialog ${className}`} role="dialog" aria-modal="true" aria-label={label}>
        <h2>{title}</h2>
        {project?.cwd && (
          <p className="where">
            {project.cwd} on this computer
          </p>
        )}
        {children}
      </section>
    </div>,
    host,
  );
}

// The controls that can take the focus, as far as a selector can tell: disabled ones are weeded out by trying.
const FOCUSABLE = "button, input, select, textarea, a[href], [tabindex]:not([tabindex='-1'])";

// Focuses opener, or when it does not take the focus, as a disabled one does not, the first control that does in its
// nearest ancestor holding one.
function giveBackFocus(opener: HTMLElement) {
  opener.focus();
  if (document.activeElement === opener) {
    return;
  }
  // Later: the render that closed the dialog may enable the controls around opener, and React can run this cleanup
  // before it applies that. Only if nothing took the focus meanwhile, such as a dialog opened in the same render.
  queueMicrotask(() => {
    if (!opener.isConnected || (document.activeElement !== null && document.activeElement !== document.body)) {
      return;
    }
    for (let around: HTMLElement | null = opener; around; around = around.parentElement) {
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
// Escape's repeats are not presses: each would close the next dialog to come to the front.
window.addEventListener("keydown", (event) => {
  const front = open.at(-1);
  if (event.key === "Escape" && !event.repeat && front) {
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
