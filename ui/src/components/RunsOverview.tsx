import { useNow } from "../hooks";
import type { RunEntry } from "../runs";
import { blockedLine, formatRound, heartbeatAge, outcome, outcomeLine, prLabel, roundAndRole } from "../runs";
import { OutsideLink } from "./OutsideLink";
import { StepProgress } from "./StepProgress";

interface TableProps {
  /** The runs to list, in the order the table lists them. */
  runs: RunEntry[];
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

/** A table of the project's runs, one row per run; a click on a row, or on its run's button, selects its run. The
 * button is marked data-opens-run, which focusRunButton (hooks.ts) finds it by. Closed runs are listed only with
 * showClosed; the checkbox that sets it, and the button that deletes them, are there only while some run is closed. */
export function RunsOverview({ runs, onSelect, showClosed, onShowClosed, onForget }: Props) {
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
      {shown.length > 0 && <RunsTable runs={shown} onSelect={onSelect} />}
    </>
  );
}

/** The table of runs, its heartbeats aged to the clock, which re-renders it every tick. */
function RunsTable({ runs, onSelect }: TableProps) {
  const now = useNow();
  return (
    <table className="runs">
      <thead>
        <tr>
          <th>Run</th>
          <th>Task</th>
          <th>Progress</th>
          <th className="round">Round</th>
          <th className="role">Role</th>
          <th>Status</th>
          <th>Pull request</th>
        </tr>
      </thead>
      <tbody>
        {runs.map((entry) => {
          const { record } = entry;
          const age = heartbeatAge(entry, now);
          const line = outcomeLine(record, age);
          const roundRole = roundAndRole(record);
          const whole = outcome(record, age);
          return (
            // The whole row takes a click, its run's button's too, which bubbles to it; the button is the way to the
            // run from the keyboard.
            <tr key={record.id} data-run={record.id} className={record.closed ? "closed" : undefined} onClick={() => onSelect(record.id)}>
              <td className="key">
                <button type="button" className="link" title={record.id} data-opens-run={record.id}>
                  {record.key}
                </button>
              </td>
              <td className="task" title={record.task}>
                {record.task}
              </td>
              <td className="progress-cell">
                <StepProgress record={record} />
                {/* Round and role again, for a window too narrow for their columns: styles.css shows one or the other. */}
                {roundRole.length > 0 && <div className="round-role">{roundRole.join(" · ")}</div>}
              </td>
              <td className="round">{formatRound(record)}</td>
              <td className="role">{record.role ?? ""}</td>
              <td className={`status ${record.error ? "failed" : (record.health ?? "finished")}`} title={line === whole ? undefined : whole}>
                {line}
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
