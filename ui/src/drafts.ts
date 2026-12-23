import type { Project } from "./api";
import { tabKey } from "./projectTabs";

/** The box a draft was typed into, which sets it apart from every other draft: the message box of a run's agent of
 * role in the session that started at start (the server's session_start), the needs-you dialog's box for one ask, by
 * its placedId, or New run's task in a project. */
export type DraftBox =
  | { kind: "message"; project: Project; run: string; role: string; start: number }
  | { kind: "answer"; ask: string }
  | { kind: "task"; project: Project };

// What localStorage holds under a box's key, as JSON: the text, and the session it was typed in, null for a box that
// has no sessions.
interface Kept {
  session: number | null;
  text: string;
}

// The last keepDraft of each box, by its key, that storage did not take: it stands in for what storage holds there,
// which is older. The text "" is a draft forgotten.
const unstored = new Map<string, Kept>();

/** The text kept for box from an earlier keepDraft, on this computer and across restarts; "" when none is, when it
 * holds no text, or when storage cannot be read (logged to the console), unless keepDraft could not write it either. A message box's draft typed in another of the
 * role's sessions than box.start is no longer the role's: it is dropped, and "" returned. */
export function keptDraft(box: DraftBox): string {
  const { key, session } = place(box);
  try {
    const kept = unstored.get(key) ?? (JSON.parse(localStorage.getItem(key) ?? "null") as Partial<Kept> | null);
    if (kept?.session !== session) {
      if (kept !== null) {
        unstored.delete(key);
        localStorage.removeItem(key);
      }
      return "";
    }
    return typeof kept.text === "string" ? kept.text : "";
  } catch (error) {
    console.warn(`A draft kept on this computer could not be read: ${String(error)}`);
    return "";
  }
}

/** Keep text as box's draft for keptDraft, replacing the one kept before; a text of blanks only forgets it. Where
 * storage cannot be written, that holds until the window closes, not across restarts, and the problem goes to the
 * console. */
export function keepDraft(box: DraftBox, text: string): void {
  const { key, session } = place(box);
  try {
    if (text.trim() === "") {
      localStorage.removeItem(key);
    } else {
      localStorage.setItem(key, JSON.stringify({ session, text } satisfies Kept));
    }
    unstored.delete(key);
  } catch (error) {
    unstored.set(key, { session, text: text.trim() === "" ? "" : text });
    console.warn(`A draft could not be kept on this computer: ${String(error)}`);
  }
}

/** Where box's draft is kept, and the session it must have been typed in to be box's. The key's parts are JSON, so
 * that no project path, run id or role can make two boxes' keys meet. */
function place(box: DraftBox): { key: string; session: number | null } {
  switch (box.kind) {
    case "message":
      return { key: `orchestrator.draft.message ${JSON.stringify([tabKey(box.project), box.run, box.role])}`, session: box.start };
    case "answer":
      return { key: `orchestrator.draft.answer ${JSON.stringify(box.ask)}`, session: null };
    case "task":
      return { key: `orchestrator.draft.task ${JSON.stringify(tabKey(box.project))}`, session: null };
  }
}
