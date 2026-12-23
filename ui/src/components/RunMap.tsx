import { useEffect, useRef } from "react";
import type { RunRecord, Turn } from "../api";
import { useMediaQuery, useNow } from "../hooks";
import { formatAge, formatRound, prLabel, progress, STAGE_STATE_WORDS, type Stage, type StageState } from "../runs";
import { along, armOutline, armSlots, armTip, HEAD, MAP_HEIGHT, MAP_WIDTH, spine, type ArmPose } from "../runMap";

interface Props {
  record: RunRecord;
}

/** The run as an octopus: the head is the run, each stage of its progress an arm ending in a station, left to right,
 * with its verdict steps' loops drawn below; then a line on what runs now and the run's turns, newest first. Moves
 * while the run runs, unless the viewer prefers reduced motion, and says everything at rest. */
export function RunMap({ record }: Props) {
  const stages = progress(record);
  const svg = useRef<SVGSVGElement>(null);
  const reduced = useMediaQuery("(prefers-reduced-motion: reduce)");
  const stale = record.condition === "stale";
  const moving = runDriven(record) && !reduced;
  const waiting = record.waiting && record.waiting.reason !== "stale" ? record.waiting.reason : null;
  const arms = armSlots(stages.length).map((slot) => {
    const stage = slot.stage === null ? null : (stages[slot.stage] ?? null);
    return { ...slot, stage, motion: armMotion(stage?.state ?? null) };
  });
  const working = arms.find((arm) => arm.stage?.state === "current");
  // The animation reads the latest render's arms each frame, so a new record changes the motion without restarting it.
  const scene = useRef<Scene | null>(null);
  useEffect(() => {
    const map = svg.current;
    scene.current = {
      arms: arms.map((arm, i) => {
        const path = map?.querySelectorAll<SVGPathElement>("path[data-arm]")[i] ?? null;
        const suckers = [...(path?.parentElement?.querySelectorAll("circle[data-sucker]") ?? [])];
        return { angle: arm.angle, motion: arm.motion, path, suckers };
      }),
      working: working ? [working.angle, working.motion] : null,
      back: waiting !== null,
      head: map?.querySelector("g[data-head]") ?? null,
      pulses: [...(map?.querySelectorAll("circle[data-pulse]") ?? [])],
    };
  });

  // The animation draws over what React rendered, so a map that stops moving is drawn once more at rest (time 0),
  // as it renders: a frame drawn before the stop would otherwise stay.
  useEffect(() => {
    if (!moving) {
      if (scene.current) {
        drawBody(scene.current, 0);
      }
      return;
    }
    let frame = requestAnimationFrame(function draw(time) {
      frame = requestAnimationFrame(draw);
      const current = scene.current;
      if (!current) {
        return;
      }
      drawBody(current, time);
      const { pulses, working, back } = current;
      pulses.forEach((pulse, k) => {
        if (!working) {
          return;
        }
        // Work handed out runs from the head to the working tip; a wait on the human runs back to the head.
        const [angle, motion] = working;
        const t = (time / 1400 + k / pulses.length) % 1;
        const at = along(spine(angle, { ...motion.pose, sway: sway(motion, time) }), back ? 1 - t : t);
        pulse.setAttribute("cx", at.x.toFixed(1));
        pulse.setAttribute("cy", at.y.toFixed(1));
        pulse.setAttribute("opacity", (Math.sin(t * Math.PI) * 0.9 + 0.1).toFixed(2));
      });
    });
    return () => cancelAnimationFrame(frame);
  }, [moving]);

  const stationAt = (stage: Stage) => {
    const arm = arms.find((a) => a.stage === stage);
    return arm ? armTip(arm.angle, arm.motion.pose.reach) : HEAD;
  };
  const loops = stages.flatMap((stage) => {
    const target = stages.find((st) => st.kind === "step" && st.step === stage.loopTo);
    if (stage.loopTo === null || !target) {
      return [];
    }
    const taken = record.verdicts.some((v) => v.step === stage.step && v.verdict !== "APPROVE");
    return [{ from: stationAt(stage), to: stationAt(target), step: stage.step, loopTo: stage.loopTo, taken }];
  }).sort((a, b) => a.from.y - b.from.y);
  const loopFloor = Math.max(...loops.flatMap((loop) => [loop.from.y, loop.to.y])) + 62 + 40;
  const tips = stages.map(stationAt);
  const texts = stages.map((stage) => stationTexts(stage, record));
  const wants = texts.map(({ holder, harness }) => Math.max(textWidth(holder, HOLDER_PX), textWidth(harness, HARNESS_PX)));
  const face = record.error ? "failed" : stale ? "asleep" : "awake";
  // A failed run failed in its phase, inside its newest turn if that is the phase's (quality's turns are saved under
  // the phase too). A turn is saved only once its prompt is delivered, so a failure before then, a builder that would
  // not start, say, leaves the newest turn another step's: none is marked.
  const newest = record.turns.at(-1);
  const failedTurn = record.error && newest?.step === record.phase ? newest : undefined;
  // The pupils look toward the working arm, or straight out at the viewer the run waits on.
  const look = waiting || !working ? { x: 0, y: 2 } : { x: Math.cos(working.angle) * 4, y: Math.sin(working.angle) * 4 };

  return (
    <div className="run-map">
      <svg
        ref={svg}
        viewBox={`0 0 ${MAP_WIDTH} ${MAP_HEIGHT}`}
        role="list"
        aria-label="stages"
        className={[stale && "stale", moving && "moving"].filter(Boolean).join(" ") || undefined}
      >
        <defs>
          <radialGradient id="run-map-glow">
            <stop offset="0" className="glow-centre" />
            <stop offset="1" className="glow-edge" />
          </radialGradient>
          <marker id="run-map-loop-head" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="7" markerHeight="7" orient="auto">
            <path d="M0,0 L10,5 L0,10 z" className="loop-head" />
          </marker>
        </defs>
        <g aria-hidden="true">
          {arms.map((arm, i) => {
            const shape = armShape(arm.angle, arm.motion, 0);
            const armState = arm.stage ? arm.stage.state : "spare";
            return (
              <g key={i} className={`arm ${armState}`}>
                <path data-arm="" d={shape.outline} />
                {(armState === "done" || armState === "again") &&
                  shape.suckers.map((at, k) => <circle key={k} data-sucker="" className="sucker" cx={at.x} cy={at.y} r={2.4} />)}
              </g>
            );
          })}
        </g>
        <g aria-hidden="true">
          {loops.map((loop, k) => {
            // Each loop dips below every station's text, from under its verdict station to under the step it goes
            // back to, and is named at its lowest point. The loops are ordered by how high their verdict station
            // sits, so each further one, dipping deeper from lower down, has its name clearly below the last's.
            const [y0, y1] = [loop.from.y + 62, loop.to.y + 62];
            const control = { x: (loop.from.x + loop.to.x) / 2, y: loopFloor + 30 * k };
            const bottom = 0.25 * (y0 + y1) + 0.5 * control.y;
            return (
              <g key={`${loop.step}-${loop.loopTo}`} className={`loop ${loop.taken ? "taken" : ""}`}>
                <path
                  d={`M${loop.from.x},${y0} Q${control.x},${control.y} ${loop.to.x},${y1}`}
                  markerEnd="url(#run-map-loop-head)"
                />
                <text x={control.x} y={bottom + 12} textAnchor="middle">
                  {loop.taken ? `changes → ${loop.loopTo}` : `loops to ${loop.loopTo}`}
                </text>
              </g>
            );
          })}
        </g>
        <g data-head="" className={`head ${face}`} aria-hidden="true">
          {working && !stale && !record.error && <circle className="glow" cx={HEAD.x} cy={HEAD.y + 10} r={95} />}
          <path className="mantle" d={MANTLE} />
          <ellipse className="shine" cx={HEAD.x - 30} cy={HEAD.y - 70} rx={10} ry={6} />
          {[-22, 22].map((dx) => (
            <Eye key={dx} x={HEAD.x + dx} y={HEAD.y + 12} face={face} look={look} />
          ))}
          <text className="round" x={HEAD.x} y={HEAD.y - 48} textAnchor="middle">
            {record.phase === "done" ? "done" : formatRound(record)}
          </text>
          <text className="key" x={HEAD.x} y={HEAD.y - 26} textAnchor="middle">
            {record.key}
          </text>
          {stale && (
            <text className="snore" x={HEAD.x + 52} y={HEAD.y - 70}>
              z z
            </text>
          )}
          {waiting && (
            <g className="bubble">
              <path d={BUBBLE} />
              <text x={HEAD.x + 104} y={HEAD.y - 70} textAnchor="middle">
                {waiting === "interview" ? "your answer?" : "blocked"}
              </text>
            </g>
          )}
        </g>
        {stages.map((stage, i) => (
          <Station
            key={`${stage.kind}:${stage.step ?? stage.label}`}
            stage={stage}
            record={record}
            waiting={waiting !== null}
            texts={texts[i] ?? { holder: "", harness: "", reason: "" }}
            at={tips[i] ?? HEAD}
            room={textRoom(tips, wants, i)}
          />
        ))}
        {moving && working && (
          <g aria-hidden="true" className={`pulses ${waiting ? "back" : ""}`}>
            {[0, 1, 2].map((k) => (
              <circle key={k} data-pulse="" r={4} cx={HEAD.x} cy={HEAD.y} opacity={0} />
            ))}
          </g>
        )}
      </svg>
      <NowLine record={record} />
      <ol className="feed" aria-label="turns">
        {[...record.turns].reverse().map((turn) => (
          <FeedRow
            key={`${turn.file}-${turn.started_at}`}
            turn={turn}
            state={turn === failedTurn ? "failed" : turn.ended_at !== null ? "ended" : runDriven(record) ? "running" : "unfinished"}
          />
        ))}
      </ol>
    </div>
  );
}

/** What the animation draws, as of the latest render: each arm by its angle and motion, left to right, with its
 * outline and suckers (null and [] before the map is mounted); the working arm, which carries the pulses, or null when
 * none works; whether the pulses run back to the head, the run waiting on the human; and the head, which bobs, and
 * pulse elements. */
interface Scene {
  arms: { angle: number; motion: ArmMotion; path: SVGPathElement | null; suckers: Element[] }[];
  working: [number, ArmMotion] | null;
  back: boolean;
  head: Element | null;
  pulses: Element[];
}

/** How an arm moves: its pose at rest, and its sway's size (viewBox units), period (ms) and phase (radians). */
interface ArmMotion {
  pose: ArmPose;
  sway: number;
  period: number;
  phase: number;
}

/** How the arm of a stage in state (null for a spare arm) lies and moves: a spare arm curls short, a stage to do
 * hangs a little short, and the working arm sways the most. */
function armMotion(state: StageState | null): ArmMotion {
  const reach = state === null ? 105 : state === "todo" ? 198 : 230;
  const curl = state === null ? 46 : state === "todo" ? 14 : 0;
  const swing = state === "current" ? 9 : state === null ? 6 : 3;
  return { pose: { reach, curl, sway: 0 }, sway: swing, period: state === "current" ? 380 : 900, phase: reach + curl };
}

/** An arm's sway at time (ms); 0 at time 0, so the first frame is the arm at rest. */
function sway(motion: ArmMotion, time: number): number {
  return time === 0 ? 0 : Math.sin(time / motion.period + motion.phase) * motion.sway;
}

/** Draw scene's arms and head as they are at time (ms of the animation's clock; 0 is at rest), over the DOM. */
function drawBody(scene: Scene, time: number) {
  scene.arms.forEach(({ angle, motion, path, suckers }) => {
    const shape = armShape(angle, motion, time);
    path?.setAttribute("d", shape.outline);
    suckers.forEach((sucker, k) => {
      const at = shape.suckers[k];
      sucker.setAttribute("cx", at?.x.toFixed(1) ?? "0");
      sucker.setAttribute("cy", at?.y.toFixed(1) ?? "0");
    });
  });
  const bob = (Math.sin(time / 700) * 2.5).toFixed(2);
  scene.head?.setAttribute("transform", `translate(0 ${bob})`);
}

/** The arm at angle as drawn at time: its outline, and the six suckers a resting arm shows along it. */
function armShape(angle: number, motion: ArmMotion, time: number) {
  const points = spine(angle, { ...motion.pose, sway: sway(motion, time) });
  const spare = motion.pose.reach < 150;
  const outline = armOutline(points, spare ? 8 : 11, spare ? 1.5 : 3.5);
  const suckers = Array.from({ length: 6 }, (_, i) => {
    const t = 0.2 + i * 0.12;
    const [p, q] = [along(points, t), along(points, t + 0.01)];
    const d = Math.hypot(q.x - p.x, q.y - p.y) || 1;
    const w = 5 * (1 - t * 0.6) * 0.4;
    return { x: p.x + ((q.y - p.y) / d) * w, y: p.y - ((q.x - p.x) / d) * w };
  });
  return { outline, suckers };
}

/** The width, in viewBox units, the texts centred under the station at tips[i] may take without reaching a
 * neighbour's texts or the map's edge, less a margin; wants[j] is the width station j's texts take uncut. Of the gap
 * to a station whose texts sit at about the same height, each side's texts have half; a side whose texts need less
 * leaves the rest to the other. So two stations whose texts both overflow get the gap each, and the map's edge
 * allows twice the distance to it. */
function textRoom(tips: { x: number; y: number }[], wants: number[], i: number): number {
  const tip = tips[i] ?? HEAD;
  const limits = tips.flatMap((other, j) => {
    const gap = Math.abs(other.x - tip.x);
    return j !== i && Math.abs(other.y - tip.y) < 60 ? [2 * gap - Math.min(wants[j] ?? 0, gap)] : [];
  });
  return Math.min(2 * tip.x, 2 * (MAP_WIDTH - tip.x), ...limits) - 4;
}

/** The font sizes, in viewBox units, of a station's holder and harness lines; styles.css sets the same. */
const HOLDER_PX = 11.5;
const HARNESS_PX = 10;

/** The width, in viewBox units, text takes at a font size of px; a character is taken as 0.6em wide, as Roboto
 * Mono's are and wider than most of Roboto's. */
function textWidth(text: string, px: number): number {
  return text.length * px * 0.6;
}

/** text cut to fit width viewBox units at a font size of px, ending in "…" when cut (textWidth's measure). */
function fit(text: string, width: number, px: number): string {
  const most = Math.max(1, Math.floor(width / textWidth("m", px)));
  return text.length <= most ? text : `${text.slice(0, most - 1)}…`;
}

/** What a station says under its ring: who holds its stage, and the harness and model of the stage's last turn;
 * an empty string for a line it leaves out. reason is what it says on hover: why that turn's model is not the role's
 * (unofferedReason), or "" when it is. */
interface StationTexts {
  holder: string;
  harness: string;
  reason: string;
}

/** What the publish station says record's run publishes: its pull request, by number once it is open, its branch alone,
 * or nothing. */
function publishText(record: RunRecord): string {
  if (record.pr) {
    return prLabel(record.pr.url);
  }
  // Before push_only, which stays "asked" in a run that found nothing to push.
  if (record.nothing_to_publish) {
    return "nothing to publish";
  }
  switch (record.push_only) {
    case "asked":
      return "push branch only";
    case "pushed":
      return "branch pushed";
    default:
      return "pull request";
  }
}

/** The texts stage's station shows; record says what a publish stage publishes. */
function stationTexts(stage: Stage, record: RunRecord): StationTexts {
  const holder =
    stage.kind === "step" ? (stage.roleLabel ?? "")
    : stage.kind === "quality" ? "quality gate"
    : stage.kind === "publish" ? publishText(record)
    : "";
  const last = stage.turns.at(-1);
  return { holder, harness: last ? harnessOf(last) : "", reason: last ? unofferedReason(last) : "" };
}

const { x: HX, y: HY } = HEAD;
/** The head's outline: a mantle, rounded on top, over a flatter lower edge where the arms grow. */
const MANTLE = `M${HX - 58},${HY + 42} C${HX - 70},${HY - 40} ${HX - 40},${HY - 92} ${HX},${HY - 92}
  C${HX + 40},${HY - 92} ${HX + 70},${HY - 40} ${HX + 58},${HY + 42}
  C${HX + 40},${HY + 58} ${HX - 40},${HY + 58} ${HX - 58},${HY + 42} Z`;
/** A speech bubble up and to the right of the head, its tail pointing down at it. */
const BUBBLE = `M${HX + 52},${HY - 96} h96 a10,10 0 0 1 10,10 v22 a10,10 0 0 1 -10,10 h-78 l-14,12 v-12 h-4
  a10,10 0 0 1 -10,-10 v-22 a10,10 0 0 1 10,-10z`;

/** One eye at (x, y): open with its pupil offset by look, closed while the run is asleep (stale), crossed out when it
 * failed. */
function Eye({ x, y, face, look }: { x: number; y: number; face: string; look: { x: number; y: number } }) {
  if (face === "asleep") {
    return <path className="lid" d={`M${x - 9},${y} q9,7 18,0`} />;
  }
  if (face === "failed") {
    return <path className="lid" d={`M${x - 7},${y - 7} l14,14 M${x + 7},${y - 7} l-14,14`} />;
  }
  return (
    <>
      <circle className="eye" cx={x} cy={y} r={11} />
      <circle className="pupil" cx={x + look.x} cy={y + look.y} r={5.5} />
    </>
  );
}

/** The station at the tip at of a stage's arm: the stage's name and state, its texts cut to room viewBox units (the
 * station's accessible label has them whole), a rounds badge for a step that ran in several rounds, and a verdict
 * step's last verdict, always named in the label, but drawn on the step the run is at (current or failed) only when it
 * is of the run's round: an earlier round's would read as this one's. */
function Station({ stage, record, texts: { holder, harness, reason }, waiting, at, room }: {
  stage: Stage; record: RunRecord; texts: StationTexts; waiting: boolean; at: { x: number; y: number }; room: number;
}) {
  const radius = 27;
  const rounds = stage.kind === "step" ? new Set(stage.turns.map((turn) => turn.round)).size : 0;
  const last = record.verdicts.filter((v) => v.step === stage.step && stage.kind === "step").at(-1);
  const verdict = last?.verdict;
  const atRun = stage.state === "current" || stage.state === "failed";
  const drawn = last && (!atRun || last.round === record.round) ? last.verdict : undefined;
  const glyph =
    stage.state === "done" ? "✓"
    : stage.state === "failed" ? "✕"
    : stage.state === "current" ? (waiting ? "?" : "●")
    : "";
  const said = [
    stage.label, holder, harness, STAGE_STATE_WORDS[stage.state], rounds > 1 && `${rounds} rounds`,
    verdict && `last verdict ${verdict}`, stage.loopTo && `loops to ${stage.loopTo}`,
  ];
  return (
    <g
      role="listitem"
      aria-label={said.filter(Boolean).join(", ")}
      className={`station ${stage.state}`}
      data-state={stage.state}
      transform={`translate(${at.x.toFixed(1)},${at.y.toFixed(1)})`}
    >
      {reason && <title>{reason}</title>}
      {stage.state === "current" && <circle className="halo" r={radius + 4} />}
      <circle className="ring" r={radius} />
      <text className="label" y={glyph ? -2 : 4} textAnchor="middle">
        {stage.label}
      </text>
      {glyph && (
        <text className="glyph" y={13} textAnchor="middle">
          {glyph}
        </text>
      )}
      {holder && (
        <text className="holder" y={radius + 15} textAnchor="middle">
          {fit(holder, room, HOLDER_PX)}
        </text>
      )}
      {harness && (
        <text className="harness" y={radius + 28} textAnchor="middle">
          {fit(harness, room, HARNESS_PX)}
        </text>
      )}
      {rounds > 1 && (
        <g className="rounds">
          <circle cx={radius - 4} cy={-radius + 4} r={10} />
          <text x={radius - 4} y={-radius + 7.5} textAnchor="middle">
            ×{rounds}
          </text>
        </g>
      )}
      {drawn && (
        <g className={`verdict ${drawn === "APPROVE" ? "approve" : "changes"}`}>
          <rect x={-27} y={-radius - 20} width={54} height={15} rx={7.5} />
          <text y={-radius - 9} textAnchor="middle">
            {drawn === "APPROVE" ? "approve" : "changes"}
          </text>
        </g>
      )}
    </g>
  );
}

/** A turn's harness and the model it ran on, as far as the record names them, and the role's model where the harness
 * did not offer it; "" for an analysis, which runs no agent. */
function harnessOf(turn: Turn): string {
  const unoffered = turn.unoffered_model && `(${turn.unoffered_model} not offered)`;
  return [turn.agent, turn.model, unoffered].filter(Boolean).join(" ");
}

/** Why a turn's model is not the role's, in the words the run's log gives it (the engine's set_model, acp.rs); "" for
 * a turn that ran on the role's model. */
function unofferedReason(turn: Turn): string {
  if (!turn.unoffered_model) {
    return "";
  }
  return `${turn.agent ?? ""} offers no model ${turn.unoffered_model}; starting it on ${turn.model ?? "its own"}`;
}

/** Who ran a turn: its harness and model, or "quality gate" for an analysis. */
function turnHolder(turn: Turn): string {
  return turn.agent ? harnessOf(turn) : "quality gate";
}

/** A turn's step as the feed names it: with its quality round, as in "build q1", when it answers or is one. */
function turnStep(turn: Turn): string {
  return turn.quality_round ? `${turn.step} q${turn.quality_round}` : turn.step;
}

/** Whether something drives the run, so that a turn with no end is under way; in a stale run, a closed one or one
 * nothing drives, such a turn was cut short. */
function runDriven(record: RunRecord): boolean {
  return record.condition === "running";
}

/** nowLine of record, counted to the clock. The rest of the map changes only with the record, so the clock's tick
 * re-renders this line alone, not the octopus. */
function NowLine({ record }: { record: RunRecord }) {
  const now = useNow();
  return <p className="now">{nowLine(record, now)}</p>;
}

/** What the run does now, in a line: where it failed, how it ended, or its running turn and for how long, and while
 * its role reports a wait outside the run, for how long and on what. A human-paced turn says "waiting on you" only
 * while the record's waiting has the run wait on the user, blocked or in an interview, and "running" otherwise, as
 * while an "acp" interview's agent works (RunRecord.waiting). */
function nowLine(record: RunRecord, now: number): string {
  if (record.error) {
    return `failed at ${record.phase}`;
  }
  if (record.phase === "done") {
    return ["done", record.verdict, record.pr && "pull request opened"].filter(Boolean).join(" · ");
  }
  const running = [...record.turns].reverse().find((turn) => turn.ended_at === null);
  if (!running) {
    return record.phase;
  }
  if (!runDriven(record)) {
    return `${turnStep(running)} · ${turnHolder(running)} · ${record.condition === "stale" ? "stale" : "stopped"}`;
  }
  const age = (since: string | null) => formatAge(Math.max(0, Math.round((now - (since ? Date.parse(since) : now)) / 1000)));
  const waits = record.waiting?.reason === "interview" || record.waiting?.reason === "blocked";
  const doing = running.human_paced && waits ? "waiting on you" : "running";
  const wait = running.waiting_on && `waiting ${age(running.waiting_on.since)} on ${running.waiting_on.on}`;
  return [turnStep(running), turnHolder(running), `${doing} ${age(running.started_at)}`, wait].filter(Boolean).join(" · ");
}

/** How a turn in the feed stands: ended; failed, the turn the run failed in; running; or unfinished, a turn with no
 * end in a run nothing drives any more. */
type FeedState = "ended" | "failed" | "running" | "unfinished";

const FEED_GLYPHS: Record<FeedState, string> = { ended: "·", failed: "✕", running: "●", unfinished: "–" };

/** An ended turn's length, seconds, and how much of it the turn's waits took, as summary.md's turn table words it
 * (TurnCells::of in engine/src/summary.rs): "12m (3m waiting for you, 6m waiting outside the run)", naming only
 * waits that are recorded and not zero. */
function endedLength(turn: Turn, seconds: number): string {
  const waits = [
    [turn.waited_seconds, "for you"],
    [turn.outside_wait_seconds, "outside the run"],
  ] as const;
  const parts = waits.flatMap(([n, on]) => (n ? [`${formatAge(n)} waiting ${on}`] : []));
  return parts.length === 0 ? formatAge(seconds) : `${formatAge(seconds)} (${parts.join(", ")})`;
}

/** One row of the turn feed: the step with its quality round, the file, who ran it, and its length (endedLength), or
 * "running" or "unfinished" for a turn with no end; on hover, why its model is not the role's (unofferedReason). */
function FeedRow({ turn, state }: { turn: Turn; state: FeedState }) {
  const length = state === "running" || state === "unfinished" ? state : turn.seconds === null ? "" : endedLength(turn, turn.seconds);
  return (
    <li className={state === "ended" ? undefined : state} title={unofferedReason(turn) || undefined}>
      <span>{FEED_GLYPHS[state]}</span>
      <span>{turnStep(turn)}</span>
      <span>
        {turn.file} · {turnHolder(turn)}
      </span>
      <span className="length">{length}</span>
    </li>
  );
}
