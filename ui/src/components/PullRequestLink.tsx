import type { PrState } from "../api";
import { prLabel } from "../runs";
import { OutsideLink } from "./OutsideLink";

/** What a pull request's badge says for each state the server gives (PrState); a draft that is open says Draft. */
const BADGE_WORDS = { OPEN: "Open", CLOSED: "Closed", MERGED: "Merged" } as const;

/** The link to a run's pull request at url, worded as prLabel words it, and after it a badge of the pull request's
 * state as the server last looked it up: Open, Draft, Merged or Closed, its tooltip saying when it was checked, in the
 * local zone. No badge without a state yet (undefined), nor for a lookup that failed, whose error the link's tooltip
 * gives after the URL. */
export function PullRequestLink({ url, state }: { url: string; state: PrState | undefined }) {
  const failure = state && "error" in state ? state.error : null;
  const found = state && !("error" in state) ? state : null;
  const word = found && (found.state === "OPEN" && found.draft ? "Draft" : BADGE_WORDS[found.state]);
  return (
    <span className="pr-link">
      <OutsideLink target={{ page: url }} title={failure === null ? url : `${url}\nState unknown: ${failure}`}>
        {prLabel(url)}
      </OutsideLink>
      {found && word && (
        <span className={`pr-badge ${word.toLowerCase()}`} title={`Checked ${new Date(found.checked_at).toLocaleString()}`}>
          {word}
        </span>
      )}
    </span>
  );
}
