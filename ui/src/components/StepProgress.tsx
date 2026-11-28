import type { RunRecord } from "../api";
import { progress, STAGE_STATE_WORDS } from "../runs";

/** The run's stages in order, each marked by its state (StageState), which its accessible name words. */
export function StepProgress({ record }: { record: RunRecord }) {
  return (
    <ol className="progress" aria-label="progress">
      {progress(record).map((stage) => (
        <li
          key={`${stage.kind}:${stage.step ?? stage.label}`}
          className={`stage ${stage.state}`}
          data-state={stage.state}
          aria-label={`${stage.label}, ${STAGE_STATE_WORDS[stage.state]}`}
        >
          {stage.label}
        </li>
      ))}
    </ol>
  );
}
