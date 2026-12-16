import type { Ref } from "react";
import { inComposition } from "../composition";
import { useNow } from "../hooks";
import type { PrState } from "../api";
import type { RunEntry, RunGroup, RunGroupName } from "../runs";
import { blockedLine, formatAge, heartbeatAge, outcome, outcomeLine, runGroups, runLook, runMatches } from "../runs";
import { PullRequestLink } from "./PullRequestLink";
import { StepProgress } from "./StepProgress";

interface Props {
  /** Every run, closed ones included, in the order each group lists them. */
  runs: RunEntry[];
  onSelect: (run: string) => void;
  /** The id of the run shown beside the list, whose button is marked aria-current; null while none is. */
  current: string | null;
  /** Whether the closed runs are listed in place of the open ones: the Open / Closed toggle, which onShowClosed
   * reports changes of. */
  showClosed: boolean;
  onShowClosed: (show: boolean) => void;
  /** Called on a click of "Delete closed runs…". */
  onForget: () => void;
  /** The text of the filter field, which narrows the list to the runs runMatches lets through; onFilter reports what
   * the user types there, and "" as Escape clears it. */
  filter: string;
  onFilter: (filter: string) => void;
  /** Given the filter field, for the key that focuses it (App's ProjectRuns). */
  filterRef?: Ref<HTMLInputElement>;
  /** By run id, the state of each run's pull request that the server has looked up (usePrStates), which its link's
   * badge shows. */
  prStates: Record<string, PrState>;
}

/** The project's runs, open or closed as showClosed says and narrowed by filter, under the headings runGroups gives
 * them; a click on a run's row selects its run. Each row holds the run's button, marked data-opens-run, which
 * focusRunButton (hooks.ts) finds it by. With the closed runs listed, a button deletes them. */
export function RunsOverview({
  runs,
  onSelect,
  current,
  showClosed,
  onShowClosed,
  onForget,
  filter,
  onFilter,
  filterRef,
  prStates,
}: Props) {
  const closedCount = runs.filter((entry) => entry.record.closed).length;
  const groups = runGroups(runs.filter((entry) => runMatches(entry.record, filter)), showClosed);
  // Why the list is empty: the filter, only when it hid a run that would be listed without it.
  const unfiltered = showClosed ? "No closed runs." : closedCount > 0 ? "No open runs." : "No runs.";
  const empty = runGroups(runs, showClosed).length > 0 ? "No run matches." : unfiltered;
  return (
    <>
      <div className="run-filter">
        <div className="segmented" role="group" aria-label="Which runs">
          <button type="button" aria-pressed={!showClosed} onClick={() => onShowClosed(false)}>
            Open
          </button>
          <button type="button" aria-pressed={showClosed} onClick={() => onShowClosed(true)}>
            Closed · {closedCount}
          </button>
        </div>
        {showClosed && closedCount > 0 && (
          <button type="button" onClick={onForget}>
            Delete closed runs…
          </button>
        )}
        <input
          ref={filterRef}
          type="search"
          className="run-search"
          aria-label="Filter runs"
          placeholder="Filter by task, key, branch or PR"
          value={filter}
          onChange={(event) => onFilter(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape" && !inComposition(event.nativeEvent)) {
              onFilter("");
            }
          }}
        />
      </div>
      {groups.length === 0 ? (
        <p className="empty">{empty}</p>
      ) : (
        <RunList groups={groups} onSelect={onSelect} current={current} prStates={prStates} />
      )}
    </>
  );
}

/** The groups of runs under their headings, the heartbeats aged to the clock, which re-renders them every tick. */
function RunList({
  groups,
  onSelect,
  current,
  prStates,
}: Pick<Props, "onSelect" | "current" | "prStates"> & { groups: RunGroup[] }) {
  const now = useNow();
  return (
    <div className="run-list">
      {groups.map((group) => (
        <section key={group.name} className={`run-group ${GROUP_CLASSES[group.name]}`}>
          <h2>
            {group.name} · {group.runs.length}
          </h2>
          <ul>
            {group.runs.map((entry) => (
              <RunRow
                key={entry.record.id}
                entry={entry}
                now={now}
                onSelect={onSelect}
                current={entry.record.id === current}
                prState={prStates[entry.record.id]}
              />
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

// Each group's class, which colours its heading.
const GROUP_CLASSES: Record<RunGroupName, string> = {
  "Needs you": "needs-you",
  Running: "running",
  Finished: "finished",
  Closed: "closed",
};

interface RunRowProps {
  entry: RunEntry;
  /** The clock, in milliseconds since the epoch. */
  now: number;
  onSelect: (run: string) => void;
  /** Whether the run is the one shown beside the list. */
  current: boolean;
  /** Its pull request's state, as the server last looked it up; undefined before it has, or for a run without one. */
  prState: PrState | undefined;
}

/** One run: its state's dot, key and heartbeat age; its task; its progress and where it is: the question a blocked
 * run waits on, else its outcome. The dot, key, age and task are the run's button, named by the key and task alone,
 * as the age ticks; its pull request's link sits beside it, as a link cannot be inside a button, and a click on the
 * link does not select the run (OutsideLink); a badge of its state follows it (PullRequestLink). */
function RunRow({ entry, now, onSelect, current, prState }: RunRowProps) {
  const { record } = entry;
  const age = heartbeatAge(entry, now);
  const blocked = record.waiting?.reason === "blocked";
  const line = blocked ? blockedLine(record.waiting?.detail ?? null) : outcomeLine(record, age);
  const whole = outcome(record, age);
  return (
    // The whole row takes a click, its button's too, which bubbles to it; the button is the way to the run from the
    // keyboard.
    <li className="run-row" data-run={record.id} onClick={() => onSelect(record.id)}>
      <button
        type="button"
        data-opens-run={record.id}
        title={record.id}
        aria-label={`${record.key} ${record.task}`}
        aria-current={current ? "true" : undefined}
      >
        <span className="run-head">
          <span className={`dot ${runLook(record).dot}`} aria-hidden="true" />
          <span className="key">{record.key}</span>
          <span className="age">{formatAge(age)}</span>
        </span>
        <span className="task" title={record.task}>
          {record.task}
        </span>
      </button>
      <span className="where">
        <StepProgress record={record} />
        {/* The line is cut to the row's width: its title is the whole of what it stands for. */}
        <span className="line" title={blocked ? line : whole.was + whole.closing}>
          {line}
        </span>
      </span>
      {record.pr && <PullRequestLink url={record.pr.url} state={prState} />}
    </li>
  );
}
