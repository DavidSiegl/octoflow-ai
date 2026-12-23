import { act, render, screen, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RunRecord, Step, Turn } from "../api";
import { fakeMediaQuery } from "../test/fakes";
import { RunMap } from "./RunMap";

const NOW = Date.parse("2026-11-13T14:30:00Z");
const ago = (seconds: number) => new Date(NOW - seconds * 1000).toISOString();

const STEPS: Step[] = [
  { id: "spec", role: "spec", role_label: "Spec Collector", loop_to: null, quality_gated: false },
  { id: "build", role: "build", role_label: "Builder", loop_to: null, quality_gated: true },
  { id: "review", role: "review", role_label: "Reviewer", loop_to: "build", quality_gated: false },
];

/** A turn of step in round, started `start` seconds before NOW and ended `end` seconds before it, or still running
 * with end null. */
function turn(step: string, round: number, file: string, start: number, end: number | null, extra: Partial<Turn> = {}): Turn {
  const quality = step === "quality";
  return {
    step, role: step, round, quality_round: 0, file, agent: quality ? null : "claude", model: quality ? null : "opus-5.5",
    unoffered_model: null, session: null, tokens: null, human_paced: false, started_at: ago(start), ended_at: end === null ? null : ago(end),
    seconds: end === null ? null : start - end, ...extra,
  };
}

/** A default-workflow run back in build after a review asked for changes. */
function record(overrides: Partial<RunRecord> = {}): RunRecord {
  return {
    id: "20261113-130000-fea142", key: "fea142", task: "t", workflow: "default", steps: STEPS, pull_request: true,
    phase: "build", round: 2, quality_round: null, role: "build", pane: null, agents: [], backend: "herdr",
    health: "running", health_reason: null, condition: "running", heartbeat_age: 3, waiting: null, asks: [], verdict: null,
    verdict_words: null, error: null,
    closed: null, branch: null, worktree: null, pr: null, nothing_to_publish: false, push_only: null, watch: null, watch_words: null,
    resumable: false, verdicts: [{ round: 1, step: "review", verdict: "CHANGES_REQUESTED" }],
    turns: [
      turn("spec", 0, "spec.md", 3900, 3480, { human_paced: true }),
      turn("build", 1, "build-1.md", 3470, 2010),
      turn("quality", 1, "quality-1.md", 2000, 1880, { quality_round: 1 }),
      turn("review", 1, "review-1.md", 1870, 1150, { agent: "codex", model: "gpt-5.3" }),
      turn("build", 2, "build-2.md", 1140, null),
    ],
    resume_command: null, ...overrides,
  };
}

function stations(): HTMLElement[] {
  return within(screen.getByRole("list", { name: "stages" })).getAllByRole("listitem");
}

describe("RunMap", () => {
  // The map counts a running turn's length to the clock: NOW, which only Date is faked to (setup.ts restores it).
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(NOW);
  });

  it("gives each stage a station in order, named with who holds it and its state", () => {
    render(<RunMap record={record()} />);
    expect(stations().map((s) => s.getAttribute("aria-label"))).toEqual([
      "spec, Spec Collector, claude opus-5.5, done",
      "build, Builder, claude opus-5.5, working, 2 rounds",
      "quality, quality gate, ran before, to do again",
      "review, Reviewer, codex gpt-5.3, ran before, to do again, last verdict CHANGES_REQUESTED, loops to build",
      "publish, pull request, to do",
    ]);
  });

  it("shows the harness and model of each stage's last turn, a rounds badge and the last verdict", () => {
    render(<RunMap record={record()} />);
    const [spec, build, , review] = stations();
    expect(spec && within(spec).getByText("claude opus-5.5")).toBeInTheDocument();
    expect(build && within(build).getByText("×2")).toBeInTheDocument();
    expect(review && within(review).getByText("codex gpt-5.3")).toBeInTheDocument();
    expect(review && within(review).getByText("changes")).toBeInTheDocument();
    expect(spec && within(spec).queryByText(/×/)).not.toBeInTheDocument();
  });

  it("shows no verdict on a verdict step while it runs again, as its last verdict is an earlier round's", () => {
    const turns = [...record().turns.slice(0, 4), turn("build", 2, "build-2.md", 1140, 600), turn("review", 2, "review-2.md", 590, null)];
    render(<RunMap record={record({ phase: "review", role: "review", turns })} />);
    const review = stations()[3];
    expect(review).toHaveAccessibleName(/working.*last verdict CHANGES_REQUESTED/);
    expect(review && within(review).queryByText("changes")).not.toBeInTheDocument();
  });

  it("shows no earlier round's verdict on a verdict step the run failed at", () => {
    const turns = [...record().turns.slice(0, 4), turn("build", 2, "build-2.md", 1140, 600), turn("review", 2, "review-2.md", 590, 500)];
    render(<RunMap record={record({ phase: "review", role: "review", health: null, condition: "failed", error: "review: agent exited", turns })} />);
    const review = stations()[3];
    expect(review).toHaveAttribute("data-state", "failed");
    expect(review && within(review).queryByText("changes")).not.toBeInTheDocument();
  });

  it("shows the verdict a verdict step gave in the run's round while the run is still at it", () => {
    const turns = [...record().turns.slice(0, 4), turn("build", 2, "build-2.md", 1140, 600), turn("review", 2, "review-2.md", 590, 500)];
    const verdicts = [...(record().verdicts ?? []), { round: 2, step: "review", verdict: "APPROVE" }];
    render(<RunMap record={record({ phase: "review", role: "review", turns, verdicts })} />);
    const review = stations()[3];
    expect(review).toHaveAttribute("data-state", "current");
    expect(review && within(review).getByText("approve")).toBeInTheDocument();
  });

  it("cuts a harness too wide for the room between neighbouring stations, and names it whole", () => {
    const steps: Step[] = ["a", "b", "c", "d", "e", "f", "g", "h"].map((id) => ({
      id, role: id, role_label: id.toUpperCase(), loop_to: null, quality_gated: false,
    }));
    const turns = steps.map((st, i) => turn(st.id, 1, `${st.id}.md`, 900 - i * 100, 850 - i * 100, { model: "claude-opus-4-5-20251101" }));
    render(<RunMap record={record({ steps, pull_request: false, phase: "done", health: null, condition: "finished", turns })} />);
    // d's station has e's beside it, about 106 units away; a's, at the left edge, has 180 units of room.
    const [a, , , d] = stations();
    expect(d?.querySelector(".harness")?.textContent).toMatch(/^claude .*…$/);
    expect(d).toHaveAccessibleName("d, D, claude claude-opus-4-5-20251101, done");
    expect(a?.querySelector(".harness")?.textContent).toMatch(/^claude .*…$/);
    expect(a?.querySelector(".holder")?.textContent).toBe("A");
  });

  it("lets a station's texts take the room a neighbour's shorter texts leave", () => {
    // Three stations, as an ungated run without a pull request has, its turns on the harness's own model:
    // "Spec Collector" is wider than the gap to the build station, but "Builder" and "claude" leave it the rest.
    const steps = STEPS.map((st) => ({ ...st, quality_gated: false }));
    const turns = record().turns.filter((t) => t.step !== "quality").map((t) => ({ ...t, agent: "claude", model: null }));
    render(<RunMap record={record({ steps, pull_request: false, turns })} />);
    const [spec, build] = stations();
    expect(spec?.querySelector(".holder")?.textContent).toBe("Spec Collector");
    expect(build?.querySelector(".holder")?.textContent).toBe("Builder");
  });

  it("draws a verdict step's loop, solid once a verdict took it", () => {
    const { container, rerender } = render(<RunMap record={record()} />);
    expect(screen.getByText("changes → build")).toBeInTheDocument();
    expect(container.querySelector(".loop.taken")).not.toBeNull();
    rerender(<RunMap record={record({ verdicts: [], phase: "spec", round: 0, turns: [] })} />);
    expect(screen.getByText("loops to build")).toBeInTheDocument();
    expect(container.querySelector(".loop.taken")).toBeNull();
  });

  it("names the pull request at publish", () => {
    const pr = { url: "https://github.com/o/r/pull/408", state: "OPEN", error: null };
    render(<RunMap record={record({ phase: "done", health: null, condition: "finished", verdict: "APPROVE", pr })} />);
    expect(stations().at(-1)).toHaveAccessibleName("publish, #408, done");
    expect(screen.getByText("done · APPROVE · pull request opened")).toBeInTheDocument();
  });

  it("says at publish that a run with nothing to publish had nothing to publish", () => {
    render(<RunMap record={record({ phase: "done", health: null, condition: "finished", verdict: "APPROVE", pr: null, nothing_to_publish: true })} />);
    expect(stations().at(-1)).toHaveAccessibleName("publish, nothing to publish, done");
  });

  it("says at publish that a run pushes its branch alone, and once it has", () => {
    const { rerender } = render(<RunMap record={record({ push_only: "asked" })} />);
    expect(stations().at(-1)).toHaveAccessibleName("publish, push branch only, to do");
    const done: Partial<RunRecord> = { phase: "done", health: null, condition: "finished", verdict: "APPROVE" };
    rerender(<RunMap record={record({ ...done, push_only: "pushed" })} />);
    expect(stations().at(-1)).toHaveAccessibleName("publish, branch pushed, done");
    // A run asked to push its branch alone that found nothing to push never pushes it.
    rerender(<RunMap record={record({ ...done, push_only: "asked", nothing_to_publish: true })} />);
    expect(stations().at(-1)).toHaveAccessibleName("publish, nothing to publish, done");
  });

  it("asks the human when the run waits on them", () => {
    const { rerender } = render(<RunMap record={record({ waiting: { reason: "interview", detail: "spec" } })} />);
    expect(screen.getByText("your answer?")).toBeInTheDocument();
    rerender(<RunMap record={record({ waiting: { reason: "blocked", detail: "which key?" } })} />);
    expect(screen.getByText("blocked")).toBeInTheDocument();
    rerender(<RunMap record={record({ waiting: { reason: "stale", detail: "octoflow resume fea142" } })} />);
    expect(screen.queryByText("blocked")).not.toBeInTheDocument();
  });

  it("says an interview waits on the human only while the run's record does", () => {
    const interviewing: Partial<RunRecord> = {
      phase: "spec", round: 0, role: "spec", verdicts: [], backend: "acp",
      turns: [turn("spec", 0, "spec.md", 39, null, { human_paced: true })],
    };
    const { rerender } = render(<RunMap record={record(interviewing)} />);
    expect(screen.getByText("spec · claude opus-5.5 · running 39s")).toBeInTheDocument();
    expect(screen.queryByText("your answer?")).not.toBeInTheDocument();
    rerender(<RunMap record={record({ ...interviewing, waiting: { reason: "interview", detail: "spec" } })} />);
    expect(screen.getByText("spec · claude opus-5.5 · waiting on you 39s")).toBeInTheDocument();
    expect(screen.getByText("your answer?")).toBeInTheDocument();
    rerender(<RunMap record={record({ ...interviewing, waiting: { reason: "blocked", detail: "which key?" } })} />);
    expect(screen.getByText("spec · claude opus-5.5 · waiting on you 39s")).toBeInTheDocument();
  });

  it("says what runs now, then lists the turns newest first", () => {
    render(<RunMap record={record()} />);
    expect(screen.getByText("build · claude opus-5.5 · running 19m")).toBeInTheDocument();
    const rows = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect(rows.map((row) => [...row.children].map((cell) => cell.textContent))).toEqual([
      ["●", "build", "build-2.md · claude opus-5.5", "running"],
      ["·", "review", "review-1.md · codex gpt-5.3", "12m"],
      ["·", "quality q1", "quality-1.md · quality gate", "2m"],
      ["·", "build", "build-1.md · claude opus-5.5", "24m"],
      ["·", "spec", "spec.md · claude opus-5.5", "7m"],
    ]);
  });

  it("says how much of an ended turn's length its waits took, as summary.md does", () => {
    const turns = [
      turn("build", 1, "both.md", 1000, 100, { waited_seconds: 199, outside_wait_seconds: 360 }),
      turn("build", 1, "outside.md", 1000, 100, { waited_seconds: 0, outside_wait_seconds: 360 }),
      turn("build", 1, "for-you.md", 1000, 100, { waited_seconds: 199 }),
      turn("build", 1, "zero.md", 1000, 100, { waited_seconds: 0, outside_wait_seconds: 0 }),
      turn("build", 1, "neither.md", 1000, 100),
    ];
    render(<RunMap record={record({ phase: "done", health: null, condition: "finished", verdict: "APPROVE", verdicts: [], turns })} />);
    const rows = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect(rows.map((row) => row.children[3]?.textContent)).toEqual([
      "15m",
      "15m",
      "15m (3m waiting for you)",
      "15m (6m waiting outside the run)",
      "15m (3m waiting for you, 6m waiting outside the run)",
    ]);
  });

  it("says what the running turn's role waits on outside the run, and for how long, while it does", () => {
    const waiting = turn("build", 2, "build-2.md", 1140, null, { waiting_on: { on: "the merge of pull request #526", since: ago(240) } });
    const { rerender } = render(<RunMap record={record({ turns: [...record().turns.slice(0, -1), waiting] })} />);
    expect(screen.getByText("build · claude opus-5.5 · running 19m · waiting 4m on the merge of pull request #526")).toBeInTheDocument();
    rerender(<RunMap record={record()} />);
    expect(screen.getByText("build · claude opus-5.5 · running 19m")).toBeInTheDocument();
  });

  it("names the model a turn ran on, and the role's model its harness did not offer", () => {
    const turns = [
      turn("spec", 0, "spec.md", 3900, 3480, { model: "opus-5.5", unoffered_model: "haiku-5.5" }),
      turn("build", 1, "build-1.md", 3470, null, { model: null, unoffered_model: "haiku-5.5" }),
    ];
    render(<RunMap record={record({ phase: "build", round: 1, verdicts: [], turns })} />);
    const [spec, build] = stations();
    expect(spec).toHaveAccessibleName("spec, Spec Collector, claude opus-5.5 (haiku-5.5 not offered), done");
    expect(build).toHaveAccessibleName("build, Builder, claude (haiku-5.5 not offered), working");
    const rows = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect(rows.map((row) => row.children[2]?.textContent)).toEqual([
      "build-1.md · claude (haiku-5.5 not offered)",
      "spec.md · claude opus-5.5 (haiku-5.5 not offered)",
    ]);
    // Why, as the run's log says it, on hovering the station or the turn.
    expect(spec?.querySelector("title")?.textContent).toBe("claude offers no model haiku-5.5; starting it on opus-5.5");
    expect(rows.map((row) => row.getAttribute("title"))).toEqual([
      "claude offers no model haiku-5.5; starting it on its own",
      "claude offers no model haiku-5.5; starting it on opus-5.5",
    ]);
    expect(stations()[3]?.querySelector("title")).toBeNull();
  });

  it("marks where a failed run stopped", () => {
    const { container } = render(<RunMap record={record({ error: "boom", health: null, condition: "failed" })} />);
    expect(screen.getByText("failed at build")).toBeInTheDocument();
    expect(stations()[1]).toHaveAttribute("data-state", "failed");
    expect(container.querySelector(".head.failed")).not.toBeNull();
  });

  it("marks the turn the run failed in, not an earlier step's", () => {
    const ended = record().turns.slice(0, 4);
    render(<RunMap record={record({ phase: "publish", error: "push refused", health: null, condition: "failed", turns: ended })} />);
    const rows = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect(rows.map((row) => row.firstChild?.textContent)).toEqual(["·", "·", "·", "·"]);
  });

  it("marks no turn when the run failed before its step's new turn started", () => {
    // Back in build after the review's changes, the Builder would not start: build-1.md ended well in round 1.
    const ended = record().turns.slice(0, 4);
    render(<RunMap record={record({ error: "herdr refused", health: null, condition: "failed", turns: ended })} />);
    const rows = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect(rows.map((row) => row.firstChild?.textContent)).toEqual(["·", "·", "·", "·"]);
  });

  it("marks a failed run's turn that never ended as failed, not running", () => {
    render(<RunMap record={record({ error: "boom", health: null, condition: "failed" })} />);
    const [newest] = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect([...(newest?.children ?? [])].map((cell) => cell.textContent)).toEqual(["✕", "build", "build-2.md · claude opus-5.5", ""]);
  });

  it("does not count up a turn of a stale run, which nothing drives", () => {
    render(<RunMap record={record({ health: "stale", condition: "stale" })} />);
    expect(screen.getByText("build · claude opus-5.5 · stale")).toBeInTheDocument();
    const [newest] = within(screen.getByRole("list", { name: "turns" })).getAllByRole("listitem");
    expect([newest?.firstChild?.textContent, newest?.lastChild?.textContent]).toEqual(["–", "unfinished"]);
  });

  it("keeps eight arms, the spare ones curled", () => {
    const { container } = render(<RunMap record={record()} />);
    expect(container.querySelectorAll(".arm")).toHaveLength(8);
    expect(container.querySelectorAll(".arm.spare")).toHaveLength(3);
  });

  it("animates until unmounted, and not at all under reduced motion", () => {
    vi.stubGlobal("matchMedia", () => fakeMediaQuery(false));
    const request = vi.fn(() => 7);
    const cancel = vi.fn();
    vi.stubGlobal("requestAnimationFrame", request);
    vi.stubGlobal("cancelAnimationFrame", cancel);
    const { unmount } = render(<RunMap record={record()} />);
    expect(request).toHaveBeenCalled();
    unmount();
    expect(cancel).toHaveBeenCalledWith(7);

    request.mockClear();
    const reduce = fakeMediaQuery(true);
    vi.stubGlobal("matchMedia", () => reduce);
    const { container } = render(<RunMap record={record()} />);
    expect(request).not.toHaveBeenCalled();
    expect(container.querySelector("[data-pulse]")).toBeNull();
    expect(stations()).toHaveLength(5);
  });

  it("animates only while the run runs, and comes to rest when it stops", () => {
    vi.stubGlobal("matchMedia", () => fakeMediaQuery(false));
    const request = vi.fn<(draw: FrameRequestCallback) => number>(() => 5);
    const cancel = vi.fn();
    vi.stubGlobal("requestAnimationFrame", request);
    vi.stubGlobal("cancelAnimationFrame", cancel);
    const ended = record({ health: null, condition: "finished", phase: "done", role: null, verdict: "APPROVE" });
    const { container, rerender } = render(<RunMap record={ended} />);
    expect(request).not.toHaveBeenCalled();
    expect(container.querySelector("svg")).not.toHaveClass("moving");
    const resting = [...container.querySelectorAll("path[data-arm]")].map((path) => path.getAttribute("d"));

    rerender(<RunMap record={record()} />);
    expect(request).toHaveBeenCalledTimes(1);
    // The working station's halo pulses in CSS while the svg is moving.
    expect(container.querySelector("svg")).toHaveClass("moving");
    expect(container.querySelector("[data-pulse]")).not.toBeNull();
    const draw = request.mock.calls[0]?.[0] as unknown as FrameRequestCallback;
    // How far the head bobs below its rest, in viewBox units, as the animation last drew it.
    const bob = () => Number(/translate\(0 (\S+)\)/.exec(container.querySelector("g[data-head]")?.getAttribute("transform") ?? "")?.[1] ?? 0);
    act(() => draw(1234));
    expect(bob()).not.toBe(0);

    rerender(<RunMap record={ended} />);
    expect(cancel).toHaveBeenCalledWith(5);
    expect(container.querySelector("svg")).not.toHaveClass("moving");
    expect(container.querySelector("[data-pulse]")).toBeNull();
    expect(bob()).toBe(0);
    expect([...container.querySelectorAll("path[data-arm]")].map((path) => path.getAttribute("d"))).toEqual(resting);
  });

  it("does not animate a stale run, which nothing drives", () => {
    vi.stubGlobal("matchMedia", () => fakeMediaQuery(false));
    const request = vi.fn(() => 6);
    vi.stubGlobal("requestAnimationFrame", request);
    render(<RunMap record={record({ health: "stale", condition: "stale" })} />);
    expect(request).not.toHaveBeenCalled();
  });

  it("stops moving when the viewer turns on reduced motion while it shows", () => {
    const cancel = vi.fn();
    vi.stubGlobal("requestAnimationFrame", vi.fn(() => 9));
    vi.stubGlobal("cancelAnimationFrame", cancel);
    const reduce = fakeMediaQuery(false);
    vi.stubGlobal("matchMedia", () => reduce);
    const { container } = render(<RunMap record={record()} />);
    expect(container.querySelector("[data-pulse]")).not.toBeNull();
    act(() => reduce.set(true));
    expect(cancel).toHaveBeenCalledWith(9);
    expect(container.querySelector("[data-pulse]")).toBeNull();
  });
});
