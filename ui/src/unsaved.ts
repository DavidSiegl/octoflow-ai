import { createContext, useContext, useEffect } from "react";

/** Work typed into the window and neither saved nor started: what, a phrase for the close dialog's list such as "the
 * task typed into New run", and what closing the window does to it: "drops" it, or "keeps" it on this computer for
 * the next start (as drafts.ts keeps New run's task). */
export interface Unsaved {
  what: string;
  closing: "keeps" | "drops";
}

/** The work typed into the window and neither saved nor started, which closing the window would drop or leave kept
 * for the next start: each holder says what it holds while it holds it (useUnsaved), and the close guard asks before
 * closing on it (CloseGuard). */
export class UnsavedWork {
  // What each holder now holds, by a token of the hold.
  private readonly held = new Map<symbol, Unsaved>();

  /** Record unsaved until the returned function is called. */
  hold(unsaved: Unsaved): () => void {
    const token = Symbol(unsaved.what);
    this.held.set(token, unsaved);
    return () => {
      this.held.delete(token);
    };
  }

  /** What is unsaved now, an entry per hold. */
  list(): Unsaved[] {
    return [...this.held.values()];
  }
}

/** The window's UnsavedWork (App provides it); null outside a provider, where nothing is held. */
export const UnsavedWorkContext = createContext<UnsavedWork | null>(null);

/** Hold what as unsaved in the window's UnsavedWork while what is not null and the calling component is mounted,
 * closing as Unsaved.closing says. */
export function useUnsaved(what: string | null, closing: Unsaved["closing"]): void {
  const work = useContext(UnsavedWorkContext);
  useEffect(() => (work && what !== null ? work.hold({ what, closing }) : undefined), [work, what, closing]);
}
