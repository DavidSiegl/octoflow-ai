import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

/** A release newer than the app, as the Tauri shell's `check_update` offers it (`Offer`, ui/src-tauri/src/lib.rs): its
 * version, `x.y.z`, and its release notes in Markdown, null when it has none. */
export interface Offer {
  version: string;
  notes: string | null;
}

/** The least time, in milliseconds, between two checks for an update, whether the app ran between them or not. */
export const UPDATE_CHECK_EVERY = 24 * 60 * 60 * 1000;

/** The version of a dev build, the tree's (ci/stamp-version.sh), which never checks for an update. */
export const DEV_VERSION = "0.0.0";

/** The title of the close guard's dialogs when an update asks to restart. */
export const RESTART_TITLE = "Restart to update?";

/** Where localStorage keeps Saved. */
const UPDATE_KEY = "orchestrator.update";

/** What the app keeps of updates across restarts. */
interface Saved {
  /** When the last check was started, in milliseconds since the epoch; 0 for never. */
  checked: number;
  /** The newer release the last check that answered offered; null when it offered none, or none answered yet. */
  offer: Offer | null;
  /** The version of the last offer the user dismissed; null for none. */
  dismissed: string | null;
}

/** Where the banner is: offering the update; asking the close guard whether the app may go (leave); installing, which
 * restarts the app when it succeeds; or failed, saying why, with the update offered again. */
type Phase = { step: "offered" } | { step: "leaving" } | { step: "installing" } | { step: "failed"; problem: string };

/** The banner offering a newer release than version, the app's own (`Connection.version`), with "Update and restart"
 * and "Dismiss"; nothing while there is none to offer, and always nothing in a dev build (DEV_VERSION).
 *
 * It asks the shell's `check_update` when it mounts, unless the last check, in this run of the app or an earlier one,
 * was less than UPDATE_CHECK_EVERY ago, and then each UPDATE_CHECK_EVERY while it stays mounted. The newer release the
 * last check found is offered until a check finds none or an even newer one, also after a restart; a check that fails
 * changes nothing and shows nothing, so the app stays quiet offline. Dismiss hides the banner until a still newer
 * release is offered.
 *
 * "Update and restart" first calls leave, which asks what closing the window asks (CloseGuard's leave) and resolves to
 * whether the app may go; only then is the shell's `install_update` called, which installs the release and restarts the
 * app on it. When the install fails, the app stays as it is and the banner says why, offering the update again. */
export function UpdateBanner({ version, leave }: { version: string; leave: () => Promise<boolean> }) {
  const [saved, setSaved] = useState<Saved>(readSaved);
  const [phase, setPhase] = useState<Phase>({ step: "offered" });
  const dev = version === DEV_VERSION;

  useEffect(() => {
    if (dev) {
      return;
    }
    let current = true;
    let timer: ReturnType<typeof setTimeout>;
    const check = () => {
      save({ checked: Date.now() });
      invoke<Offer | null>("check_update").then(
        (answer) => {
          const offer = isOffer(answer) ? { version: answer.version, notes: answer.notes } : null;
          const now = save({ offer });
          if (current) {
            setSaved(now);
          }
        },
        // The app works offline: a failed check is retried at the next.
        () => {},
      );
      timer = setTimeout(check, UPDATE_CHECK_EVERY);
    };
    timer = setTimeout(check, Math.max(0, readSaved().checked + UPDATE_CHECK_EVERY - Date.now()));
    return () => {
      current = false;
      clearTimeout(timer);
    };
  }, [dev]);

  const offer = saved.offer;
  if (dev || !offer || !newer(offer.version, version) || (saved.dismissed !== null && !newer(offer.version, saved.dismissed))) {
    return null;
  }
  const busy = phase.step === "leaving" || phase.step === "installing";
  const update = async () => {
    setPhase({ step: "leaving" });
    if (!(await leave())) {
      setPhase({ step: "offered" });
      return;
    }
    setPhase({ step: "installing" });
    // On success the shell restarts the app, which ends this page.
    await invoke("install_update").catch((error: unknown) => setPhase({ step: "failed", problem: String(error) }));
  };
  return (
    <div className="notice update-banner" role="status">
      <p>
        {phase.step === "installing" ? `Installing Octoflow v${offer.version}…` : `Octoflow v${offer.version} is available.`}{" "}
        <button type="button" className="primary" disabled={busy} onClick={() => void update()}>
          Update and restart
        </button>{" "}
        <button type="button" disabled={busy} onClick={() => setSaved(save({ dismissed: offer.version }))}>
          Dismiss
        </button>
      </p>
      {phase.step === "failed" && (
        <p className="problem" role="alert">
          The update failed, and Octoflow stays on v{version}: {phase.problem}
        </p>
      )}
      {offer.notes && (
        <details>
          <summary>What's new</summary>
          <p className="update-notes">{offer.notes}</p>
        </details>
      )}
    </div>
  );
}

/** Whether version a, `x.y.z`, is above b; false when either is not `x.y.z`. */
function newer(a: string, b: string): boolean {
  const parse = (v: string) => (/^\d+\.\d+\.\d+$/.test(v) ? v.split(".").map(Number) : null);
  const [x, y] = [parse(a), parse(b)];
  if (!x || !y) {
    return false;
  }
  for (let i = 0; i < 3; i++) {
    if (x[i] !== y[i]) {
      return (x[i] ?? 0) > (y[i] ?? 0);
    }
  }
  return false;
}

/** Whether answer is an Offer, as `check_update` answers for a newer release. */
function isOffer(answer: unknown): answer is Offer {
  const offer = answer as Partial<Offer> | null | undefined;
  return typeof offer?.version === "string" && (offer.notes === null || typeof offer.notes === "string");
}

/** What localStorage keeps under UPDATE_KEY, each part that is missing or not of its kind as for a first run. */
function readSaved(): Saved {
  let kept: Partial<Saved> | null = null;
  try {
    kept = JSON.parse(localStorage.getItem(UPDATE_KEY) ?? "null") as Partial<Saved> | null;
  } catch {
    // Not JSON: as for a first run.
  }
  return {
    checked: typeof kept?.checked === "number" ? kept.checked : 0,
    offer: isOffer(kept?.offer) ? kept.offer : null,
    dismissed: typeof kept?.dismissed === "string" ? kept.dismissed : null,
  };
}

/** Keeps change over what localStorage keeps, and returns the whole. A store that cannot be written keeps nothing: the
 * app then checks at each start, as on a first run. */
function save(change: Partial<Saved>): Saved {
  const now = { ...readSaved(), ...change };
  try {
    localStorage.setItem(UPDATE_KEY, JSON.stringify(now));
  } catch {
    // Kept for this run only, in the banner's state.
  }
  return now;
}
