import type { RunRecord } from "../api";
import { progress, STAGE_STATE_WORDS } from "../runs";

/**
 * The run's stages in order, each marked by its state (StageState). The state's words follow the label as hidden
 * text, not as an aria-label: screen readers drop a list item's aria-label.
 */
export function StepProgress({ record }: { record: RunRecord }) {
  return (
    <ol className="progress" aria-label="progress">
      {progress(record).map((stage) => (
        <li
          key={`${stage.kind}:${stage.step ?? stage.label}`}
          className={`stage ${stage.state}`}
          data-state={stage.state}
        >
          {stage.label}
          <span className="visually-hidden">, {STAGE_STATE_WORDS[stage.state]}</span>
        </li>
      ))}
    </ol>
  );
}
