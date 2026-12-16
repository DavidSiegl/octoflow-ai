import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useRef, useState } from "react";
import { REPOSITORY } from "./About";
import type { Leave } from "./CloseGuard";
import { OutsideLink } from "./OutsideLink";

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

/** Where the banner is: offering the update; updating, from the click until leave settles; or failed, saying why the
 * install failed, with the update offered again. */
type Phase = { step: "offered" } | { step: "updating" } | { step: "failed"; problem: string };

/** The banner offering a newer release than version, the app's own (`Connection.version`), with "Update and restart",
 * or "Download" where the shell's `updates_itself` says this install cannot install it (a `.deb`, a build from source),
 * and "Dismiss"; nothing while there is none to offer,
 * and always nothing in a dev build (DEV_VERSION).
 *
 * It asks the shell's `check_update` when it mounts, unless the last check, in this run of the app or an earlier one,
 * was less than UPDATE_CHECK_EVERY ago, and then each UPDATE_CHECK_EVERY while it stays mounted. The newer release the
 * last check found is offered until a check finds none or an even newer one, also after a restart; a check that fails
 * changes nothing and shows nothing, so the app stays quiet offline. Dismiss hides the banner until a still newer
 * release is offered.
 *
 * "Update and restart" takes the app out by leave (CloseGuardHandle.leave), which asks what closing the window asks and
 * only then calls the shell's `install_update`, which installs the release and restarts the app on it. When the
 * install fails, the app stays as it is and the banner says why, offering the update again. "Download" only opens the
 * release's GitHub page outside the app, from which the user updates by hand. */
export function UpdateBanner({ version, leave }: { version: string; leave: (way: Leave) => Promise<boolean> }) {
  const [saved, setSaved] = useState<Saved>(readSaved);
  // Saved as last kept, for keep, which may run after the banner has unmounted and between renders.
  const latest = useRef(saved);
  const [phase, setPhase] = useState<Phase>({ step: "offered" });
  const dev = version === DEV_VERSION;
  // Whether this install updates itself, as the shell answers at mount; null until it has. Asked each run, never
  // saved: an AppImage and a .deb of the app share localStorage. An answer that fails is taken as false, so the banner
  // links the release rather than offering an install the shell may refuse.
  const [installs, setInstalls] = useState<boolean | null>(null);
  // Keeps change over what the banner holds, in its state and in localStorage, where a store that cannot be written
  // keeps nothing: the banner then holds it for this run only.
  const keep = useCallback((change: Partial<Saved>) => {
    latest.current = { ...latest.current, ...change };
    store(latest.current);
    setSaved(latest.current);
  }, []);

  useEffect(() => {
    if (dev) {
      return;
    }
    let mounted = true;
    Promise.resolve()
      .then(() => invoke<boolean>("updates_itself"))
      .then(
        (answer) => mounted && setInstalls(answer === true),
        () => mounted && setInstalls(false),
      );
    return () => {
      mounted = false;
    };
  }, [dev]);

  useEffect(() => {
    if (dev) {
      return;
    }
    let timer: ReturnType<typeof setTimeout>;
    const check = () => {
      timer = setTimeout(check, UPDATE_CHECK_EVERY);
      keep({ checked: Date.now() });
      // Through a promise, so that an invoke that throws, as outside the Tauri shell, fails the check as a rejection
      // does.
      Promise.resolve()
        .then(() => invoke<Offer | null>("check_update"))
        .then(
          (answer) => keep({ offer: isOffer(answer) ? { version: answer.version, notes: answer.notes } : null }),
          // The app works offline: a failed check is retried at the next.
          () => {},
        );
    };
    timer = setTimeout(check, Math.max(0, latest.current.checked + UPDATE_CHECK_EVERY - Date.now()));
    return () => clearTimeout(timer);
  }, [dev, keep]);

  const offer = saved.offer;
  if (dev || installs === null || !offer || !newer(offer.version, version) || (saved.dismissed !== null && !newer(offer.version, saved.dismissed))) {
    return null;
  }
  const busy = phase.step === "updating";
  const update = () => {
    setPhase({ step: "updating" });
    const way = {
      title: RESTART_TITLE,
      going: `Installing Octoflow v${offer.version}…`,
      // On success the shell restarts the app, which ends this page.
      go: async () => {
        await invoke("install_update");
      },
    };
    leave(way).then(
      (left) => {
        if (!left) {
          setPhase({ step: "offered" });
        }
      },
      (error: unknown) => setPhase({ step: "failed", problem: String(error) }),
    );
  };
  return (
    <div className="notice update-banner" role="status">
      <p>
        Octoflow v{offer.version} is available.{" "}
        {installs ? (
          <button type="button" className="primary" disabled={busy} onClick={update}>
            Update and restart
          </button>
        ) : (
          <OutsideLink target={{ page: `${REPOSITORY}/releases/tag/v${offer.version}` }}>Download</OutsideLink>
        )}{" "}
        <button type="button" disabled={busy} onClick={() => keep({ dismissed: offer.version })}>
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

/** Writes saved to localStorage under UPDATE_KEY; a store that cannot be written keeps nothing, and the app then checks
 * at each start, as on a first run. */
function store(saved: Saved): void {
  try {
    localStorage.setItem(UPDATE_KEY, JSON.stringify(saved));
  } catch {
    // Nothing kept across restarts; the caller holds it for this run.
  }
}
