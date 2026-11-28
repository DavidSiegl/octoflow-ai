import { createContext, useContext, useEffect } from "react";

/** The work typed into the window and neither saved nor started, which closing the window would drop: each holder
 * says what it holds while it holds it (useUnsaved), and the close guard asks before dropping it (CloseGuard). */
export class UnsavedWork {
  // What each holder now holds, by a token of the hold.
  private readonly held = new Map<symbol, string>();

  /** Record what, a phrase for the close dialog's list such as "the task typed into New run", as unsaved until the
   * returned function is called. */
  hold(what: string): () => void {
    const token = Symbol(what);
    this.held.set(token, what);
    return () => {
      this.held.delete(token);
    };
  }

  /** What is unsaved now, oldest hold first. */
  list(): string[] {
    return [...this.held.values()];
  }
}

/** The window's UnsavedWork (App provides it); null outside a provider, where nothing is held. */
export const UnsavedWorkContext = createContext<UnsavedWork | null>(null);

/** Hold what as unsaved in the window's UnsavedWork while what is not null and the calling component is mounted. */
export function useUnsaved(what: string | null): void {
  const work = useContext(UnsavedWorkContext);
  useEffect(() => (work && what !== null ? work.hold(what) : undefined), [work, what]);
}
