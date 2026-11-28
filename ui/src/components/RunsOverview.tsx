import { useEffect, useRef } from "react";
import { useNow } from "../hooks";
import type { RunEntry } from "../runs";
import { blockedLine, formatRound, heartbeatAge, outcome, prLabel } from "../runs";
import { OutsideLink } from "./OutsideLink";
import { StepProgress } from "./StepProgress";

interface TableProps {
  /** The runs to list, in the order the table lists them. */
  runs: RunEntry[];
  /** The run whose button takes the focus as the table shows, from New run… (App.tsx): the run last shown in detail,
   * so that the keyboard comes back where it left. null, or a run the table does not list, leaves the focus be. */
  returnTo: string | null;
  onSelect: (run: string) => void;
}

interface Props extends TableProps {
  /** Every run, closed ones included. */
  runs: RunEntry[];
  /** Whether closed runs are listed: the "Show closed runs" checkbox, which onShowClosed reports changes of. */
  showClosed: boolean;
  onShowClosed: (show: boolean) => void;
  /** Called on a click of "Delete closed runs…". */
  onForget: () => void;
}

/** A table of the project's runs, one row per run; a click on a row, or on its run's button, selects its run. Closed runs are listed only
 * with showClosed; the checkbox that sets it, and the button that deletes them, are there only while some run is
 * closed. */
export function RunsOverview({ runs, returnTo, onSelect, showClosed, onShowClosed, onForget }: Props) {
  const closedCount = runs.filter((entry) => entry.record.closed).length;
  const shown = showClosed ? runs : runs.filter((entry) => !entry.record.closed);
  return (
    <>
      {shown.length === 0 && <p className="empty">{closedCount > 0 ? "No open runs." : "No runs."}</p>}
      {closedCount > 0 && (
        <div className="closed-runs">
          <label>
            <input type="checkbox" checked={showClosed} onChange={(event) => onShowClosed(event.target.checked)} />
            Show closed runs ({closedCount})
          </label>
          <button type="button" onClick={onForget}>
            Delete closed runs…
          </button>
        </div>
      )}
      {shown.length > 0 && <RunsTable runs={shown} returnTo={returnTo} onSelect={onSelect} />}
    </>
  );
}

/** The table of runs, its heartbeats aged to the clock, which re-renders it every tick. */
function RunsTable({ runs, returnTo, onSelect }: TableProps) {
  const now = useNow();
  // The button of returnTo's run, while the table lists it.
  const returnButton = useRef<HTMLButtonElement>(null);
  // Only as the table shows: it is not drawn while a run is in detail, so it shows anew each time one closes.
  useEffect(() => {
    returnButton.current?.focus();
  }, []);
  return (
    <table className="runs">
      <thead>
        <tr>
          <th>Run</th>
          <th>Task</th>
          <th>Progress</th>
          <th>Round</th>
          <th>Role</th>
          <th>Status</th>
          <th>Pull request</th>
        </tr>
      </thead>
      <tbody>
        {runs.map((entry) => {
          const { record } = entry;
          return (
            // The whole row takes a click; its run's button is the way to it from the keyboard.
            <tr key={record.id} data-run={record.id} onClick={() => onSelect(record.id)}>
              <td className="key">
                <button
                  type="button"
                  className="link"
                  title={record.id}
                  ref={record.id === returnTo ? returnButton : undefined}
                  onClick={() => onSelect(record.id)}
                >
                  {record.key}
                </button>
              </td>
              <td className="task" title={record.task}>
                {record.task}
              </td>
              <td>
                <StepProgress record={record} />
              </td>
              <td>{formatRound(record)}</td>
              <td className="role">{record.role ?? ""}</td>
              <td className={`status ${record.error ? "failed" : (record.health ?? "finished")}`}>
                {outcome(record, heartbeatAge(entry, now))}
                {record.waiting?.reason === "blocked" && <div className="blocked">{blockedLine(record.waiting.detail)}</div>}
              </td>
              <td>
                {record.pr && (
                  <OutsideLink target={{ page: record.pr.url }} title={record.pr.url}>
                    {prLabel(record.pr.url)}
                  </OutsideLink>
                )}
              </td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}
