import { runTag } from "../runs";

/** A run as a dialog's line names it: its task, then its short id and start in muted type (runTag), so that runs of
 * one task read apart; its id alone when task is undefined, as for a run the overview has no record of. */
export function RunName({ id, task }: { id: string; task: string | undefined }) {
  if (task === undefined) {
    return <span className="name">{id}</span>;
  }
  return (
    <>
      <span className="name">{task}</span> <span className="run-tag">({runTag(id)})</span>
    </>
  );
}
