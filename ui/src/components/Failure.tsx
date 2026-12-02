import type { ReactNode } from "react";
import { focusOnShow } from "../hooks";

/** Why something the user asked for failed: a submit, a save, a delete, a dialog the system would not show. Shown in
 * the error colour and said at once by a screen reader (role="alert"). When it appears after the focus fell to the
 * page, as it does from a button disabled while its request ran, it takes the focus, so that a keyboard user is
 * left at the message and Tab goes on from there; an element that still has the focus keeps it. children is the message,
 * with any action it offers (a Reload, say); text whose line breaks matter goes in a `<pre>`, which wraps.
 *
 * Not for what is checked as the user types, which changes with each key: that is `role="status"`, which waits for
 * the reader to pause. */
export function Failure({ children }: { children: ReactNode }) {
  return (
    <div className="problem" role="alert" tabIndex={-1} ref={focusOnShow}>
      {children}
    </div>
  );
}
