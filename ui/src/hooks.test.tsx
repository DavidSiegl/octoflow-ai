import { act, renderHook, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Api, type Project } from "./api";
import { PR_STATES_EVERY_MS, type SweepCalls, usePreviewedSweep, usePrStates, useRunStream } from "./hooks";
import { CONNECTION, FakeEventSource } from "./test/fakes";

const API = new Api(CONNECTION);
const PROJECT: Project = { cwd: "/home/me/proj" };

/** A promise and the functions that settle it, for a call answered when the test says. */
function deferred<T>() {
  let resolve: (value: T) => void = () => {};
  let reject: (error: Error) => void = () => {};
  const promise = new Promise<T>((res, rej) => ((resolve = res), (reject = rej)));
  return { promise, resolve, reject };
}

/** Sweep calls whose preview and apply answer as the test settles them, recording what each was asked. */
function scripted() {
  const previews = [deferred<string[]>()];
  const applies = [deferred<string[]>()];
  const calls: SweepCalls<string> = {
    preview: vi.fn(() => (previews.at(-1) ?? deferred<string[]>()).promise),
    apply: vi.fn(() => (applies.at(-1) ?? deferred<string[]>()).promise),
  };
  return { calls, previews, applies };
}

describe("a previewed sweep", () => {
  it("previews on mount, and applies the previewed runs only when asked", async () => {
    const { calls, previews, applies } = scripted();
    const { result } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    expect(result.current).toMatchObject({ preview: null, applied: undefined, previewed: null });
    expect(calls.preview).toHaveBeenCalledWith(API, PROJECT);

    await act(async () => previews[0]?.resolve(["a", "b"]));
    expect(result.current).toMatchObject({ preview: { runs: ["a", "b"] }, applied: undefined, previewed: ["a", "b"] });
    expect(calls.apply).not.toHaveBeenCalled();

    act(() => result.current.apply());
    expect(result.current.applied).toBeNull();
    expect(calls.apply).toHaveBeenCalledWith(API, PROJECT, ["a", "b"]);
    await act(async () => applies[0]?.resolve(["a"]));
    expect(result.current.applied).toEqual({ runs: ["a"] });
  });

  it("applies nothing before the preview gave its runs, or after it failed", async () => {
    const { calls, previews } = scripted();
    const { result } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    act(() => result.current.apply());
    expect(calls.apply).not.toHaveBeenCalled();

    await act(async () => previews[0]?.reject(new Error("ssh: connection refused")));
    expect(result.current).toMatchObject({ preview: { error: "ssh: connection refused" }, previewed: null });
    act(() => result.current.apply());
    expect(calls.apply).not.toHaveBeenCalled();
  });

  it("shows why the real sweep failed", async () => {
    const { calls, previews, applies } = scripted();
    const { result } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    await act(async () => previews[0]?.resolve(["a"]));
    act(() => result.current.apply());
    await act(async () => applies[0]?.reject(new Error("502")));
    expect(result.current.applied).toEqual({ error: "502" });
  });

  it("starts over for another project, and drops the preview of the one it left", async () => {
    const { calls, previews, applies } = scripted();
    const { result, rerender } = renderHook(({ project }) => usePreviewedSweep(API, project, calls), { initialProps: { project: PROJECT } });
    const first = previews[0];
    await act(async () => first?.resolve(["a"]));
    act(() => result.current.apply());
    await act(async () => applies[0]?.resolve(["a"]));
    expect(result.current.applied).toEqual({ runs: ["a"] });

    const left = deferred<string[]>();
    previews.push(left);
    rerender({ project: { cwd: "/home/me/other" } });
    expect(result.current).toMatchObject({ preview: null, applied: undefined, previewed: null });
    act(() => result.current.apply());
    expect(calls.apply).toHaveBeenCalledTimes(1);

    previews.push(deferred<string[]>());
    rerender({ project: { cwd: "/home/me/third" } });
    await act(async () => left.resolve(["stale"]));
    expect(result.current.preview).toBeNull();
    await act(async () => previews[2]?.resolve(["fresh"]));
    await waitFor(() => expect(result.current.previewed).toEqual(["fresh"]));
    expect(calls.preview).toHaveBeenLastCalledWith(API, { cwd: "/home/me/third" });
  });
});

describe("a run stream", () => {
  /** A run stream that has listed the runs a and b, then reopened and told of a alone again. */
  function relistingStream() {
    FakeEventSource.opened = [];
    vi.stubGlobal("EventSource", FakeEventSource);
    const hook = renderHook(() => useRunStream(API, PROJECT));
    const source = FakeEventSource.last;
    const record = (id: string) => ({ id, key: id, task: "t", health: "running", turns: [] });
    act(() => {
      source.emit("open");
      source.emit("record", { run: "a", record: record("a") });
      source.emit("record", { run: "b", record: record("b") });
      source.emit("listed", {});
      source.emit("open");
      source.emit("record", { run: "a", record: record("a") });
    });
    return { ...hook, source };
  }

  it("keeps every run when the connection drops while it relists, saying it retries", () => {
    const { result, source } = relistingStream();
    act(() => source.emit("error"));
    expect(Object.keys(result.current.runs).sort()).toEqual(["a", "b"]);
    expect(result.current.problem).toBe("lost the connection to the orchestrator; retrying");
  });

  it("keeps every run when it is closed and the server cannot be asked why", async () => {
    vi.stubGlobal("fetch", vi.fn(() => Promise.reject(new Error("connection refused"))));
    const { result, source } = relistingStream();
    act(() => source.close());
    act(() => source.emit("error"));
    await waitFor(() =>
      expect(result.current.problem).toBe(
        "lost the connection to the orchestrator: connection refused; open the project again to retry",
      ));
    expect(Object.keys(result.current.runs).sort()).toEqual(["a", "b"]);
  });

  it("keeps every run when it is closed though the server gives no reason", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify([]), { status: 200 })));
    const { result, source } = relistingStream();
    act(() => source.close());
    act(() => source.emit("error"));
    await waitFor(() =>
      expect(result.current.problem).toBe("the orchestrator closed the project's event stream; open the project again to retry"));
    expect(Object.keys(result.current.runs).sort()).toEqual(["a", "b"]);
  });

  it("drops, when it is closed for the server's reason, the runs it has not told of again", async () => {
    vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ error: "no such folder" }), { status: 404 })));
    const { result, source } = relistingStream();
    act(() => source.close());
    act(() => source.emit("error"));
    await waitFor(() => expect(result.current.problem).toBe("no such folder; open the project again to retry"));
    expect(Object.keys(result.current.runs)).toEqual(["a"]);
  });
});

describe("the pull requests' states", () => {
  // The window's visibility, which setWindowHidden fakes.
  afterEach(() => {
    vi.restoreAllMocks();
  });

  const STATES = { r1: { state: "OPEN", draft: true, checked_at: "2026-12-16T10:00:00+00:00" } };

  /** fetch stubbed with a server whose /pr-states answers answer, and the cwd of each /pr-states asked, in order. */
  function stubStates(answer: () => Response) {
    const asked: (string | null)[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn(async (url: string) => {
        const { pathname, searchParams } = new URL(url);
        expect(pathname).toBe("/pr-states");
        asked.push(searchParams.get("cwd"));
        return answer();
      }),
    );
    return asked;
  }

  /** Let ms pass on the fake clock, settling what the hook does meanwhile. */
  const pass = (ms: number) => act(async () => void (await vi.advanceTimersByTimeAsync(ms)));

  /** Make the window hidden or shown, as minimizing or restoring it does. */
  function setWindowHidden(hidden: boolean) {
    vi.spyOn(document, "visibilityState", "get").mockReturnValue(hidden ? "hidden" : "visible");
    act(() => void document.dispatchEvent(new Event("visibilitychange")));
  }

  it("asks as the list shows, then once every 5 minutes while it stays shown", async () => {
    vi.useFakeTimers();
    const asked = stubStates(() => new Response(JSON.stringify(STATES)));
    const { result } = renderHook(() => usePrStates(API, PROJECT, true));
    await pass(0);
    expect(asked).toEqual([PROJECT.cwd]);
    expect(result.current).toEqual(STATES);
    await pass(PR_STATES_EVERY_MS - 1);
    expect(asked).toHaveLength(1);
    await pass(1);
    expect(asked).toHaveLength(2);
    await pass(PR_STATES_EVERY_MS);
    expect(asked).toHaveLength(3);
  });

  it("asks nothing while the list is hidden, nor while the window is, and asks once more as it shows again", async () => {
    vi.useFakeTimers();
    const asked = stubStates(() => new Response(JSON.stringify(STATES)));
    const { result, rerender } = renderHook(({ shown }) => usePrStates(API, PROJECT, shown), {
      initialProps: { shown: false },
    });
    await pass(2 * PR_STATES_EVERY_MS);
    expect(asked).toHaveLength(0);
    expect(result.current).toEqual({});

    rerender({ shown: true });
    await pass(0);
    expect(asked).toHaveLength(1);
    rerender({ shown: false });
    await pass(2 * PR_STATES_EVERY_MS);
    expect(asked).toHaveLength(1);
    // What it last had stays, for the run detail's badge.
    expect(result.current).toEqual(STATES);

    setWindowHidden(true);
    rerender({ shown: true });
    await pass(2 * PR_STATES_EVERY_MS);
    expect(asked).toHaveLength(1);
    setWindowHidden(false);
    await pass(0);
    expect(asked).toHaveLength(2);
  });

  it("asks no more while an ask is unanswered, and asks again once it is", async () => {
    vi.useFakeTimers();
    let answer: (response: Response) => void = () => {};
    const asked: string[] = [];
    vi.stubGlobal(
      "fetch",
      vi.fn((url: string) => {
        asked.push(url);
        return new Promise<Response>((resolve) => (answer = resolve));
      }),
    );
    const { result, rerender } = renderHook(({ shown }) => usePrStates(API, PROJECT, shown), {
      initialProps: { shown: true },
    });
    // Short of the request's own deadline (REQUEST_DEADLINE_MS), which would give up on it.
    await pass(2 * PR_STATES_EVERY_MS);
    rerender({ shown: false });
    rerender({ shown: true });
    await pass(0);
    expect(asked).toHaveLength(1);

    await act(async () => answer(new Response(JSON.stringify(STATES))));
    expect(result.current).toEqual(STATES);
    await pass(PR_STATES_EVERY_MS);
    expect(asked).toHaveLength(2);
  });

  it("keeps the states it had when a request fails", async () => {
    vi.useFakeTimers();
    let failing = false;
    stubStates(() =>
      failing ? new Response(JSON.stringify({ error: "ssh: connection refused" }), { status: 502 }) : new Response(JSON.stringify(STATES)),
    );
    const { result } = renderHook(() => usePrStates(API, PROJECT, true));
    await pass(0);
    failing = true;
    await pass(PR_STATES_EVERY_MS);
    expect(result.current).toEqual(STATES);
  });
});
