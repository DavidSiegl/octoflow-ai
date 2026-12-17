import { invoke } from "@tauri-apps/api/core";
import { useState, type ReactNode } from "react";

/** What the app opens outside itself, as the Tauri shell's `open_outside` takes it (`Outside`,
 * ui/src-tauri/src/lib.rs): a web page by its `https` URL, which the shell refuses otherwise; a third-party license
 * file a packaged app bundles, by its name; or a run's folder, by the project's checkout and the run's id, which the
 * shell finds in the run's saved state (RunDetail's Open folder). */
export type Outside =
  | { page: string }
  | { license: "crate-licenses" | "npm-licenses" }
  | { "run-folder": { project: string; run: string } };

// How many OutsideLinks have been clicked, in any of them: an open that fails after a later click, of this link or
// another, says nothing.
let clicks = 0;

/** A link that opens target outside the app, in the system's browser or HTML viewer, and does nothing else: a click
 * on it, or on its failure, goes no further, so a link inside a clickable row does not also select the row. It is a
 * button drawn as a link, since a webview could follow an `<a href>` itself, into the app's own window. Why its last
 * click could not open it shows beside it, said at once by a screen reader, until it is clicked again, unless some
 * OutsideLink was clicked after. title is the button's tooltip.
 *
 * Its failure is an inline alert, not a `Failure`: a `Failure` is a `<div>`, invalid in the link's own `<span>` and in
 * the phrasing content the link sits in (a `<p>`, a Markdown heading); and outside the link's span a click on the
 * failure would reach the row around it. */
export function OutsideLink({ target, title, children }: { target: Outside; title?: string; children: ReactNode }) {
  // Why this link's last click could not open target; null while it has not failed.
  const [failure, setFailure] = useState<string | null>(null);
  const open = () => {
    const click = ++clicks;
    setFailure(null);
    invoke("open_outside", { target }).catch((error: unknown) => {
      if (click === clicks) setFailure(String(error));
    });
  };
  return (
    // Not interactive itself: it only keeps its clicks from the row or element around it.
    <span className="outside-link" onClick={(event) => event.stopPropagation()}>
      <button type="button" className="link" title={title} onClick={open}>
        {children}
      </button>
      {failure && (
        <span className="problem" role="alert">
          {" "}
          Could not open it: {failure}
        </span>
      )}
    </span>
  );
}
