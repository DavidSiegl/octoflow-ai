import { act, renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { Api, type Project } from "./api";
import { type SweepCalls, usePreviewedSweep } from "./hooks";
import { CONNECTION } from "./test/fakes";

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

  it("applies nothing before the preview gave its runs, or after it failed, and only once", async () => {
    const { calls, previews } = scripted();
    const { result } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    act(() => result.current.apply());
    expect(calls.apply).not.toHaveBeenCalled();

    await act(async () => previews[0]?.reject(new Error("ssh: connection refused")));
    expect(result.current).toMatchObject({ preview: { error: "ssh: connection refused" }, previewed: null });
    act(() => result.current.apply());
    expect(calls.apply).not.toHaveBeenCalled();

    const again = scripted();
    const second = renderHook(() => usePreviewedSweep(API, PROJECT, again.calls));
    await act(async () => again.previews[0]?.resolve(["a"]));
    act(() => {
      second.result.current.apply();
      second.result.current.apply();
    });
    act(() => second.result.current.apply());
    expect(again.calls.apply).toHaveBeenCalledTimes(1);
  });

  it("shows why the real sweep failed", async () => {
    const { calls, previews, applies } = scripted();
    const { result } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    await act(async () => previews[0]?.resolve(["a"]));
    act(() => result.current.apply());
    await act(async () => applies[0]?.reject(new Error("502")));
    expect(result.current.applied).toEqual({ error: "502" });
  });

  it("previews again for another project, and drops the answer of the one it left", async () => {
    const { calls, previews } = scripted();
    const { result, rerender } = renderHook(({ project }) => usePreviewedSweep(API, project, calls), { initialProps: { project: PROJECT } });
    const first = previews[0];
    previews.push(deferred<string[]>());
    rerender({ project: { cwd: "/home/me/other" } });
    expect(calls.preview).toHaveBeenLastCalledWith(API, { cwd: "/home/me/other" });

    await act(async () => first?.resolve(["stale"]));
    expect(result.current.preview).toBeNull();
    await act(async () => previews[1]?.resolve(["fresh"]));
    await waitFor(() => expect(result.current.previewed).toEqual(["fresh"]));
  });

  it("drops a preview answered once unmounted", async () => {
    const { calls, previews } = scripted();
    const { result, unmount } = renderHook(() => usePreviewedSweep(API, PROJECT, calls));
    unmount();
    await act(async () => previews[0]?.resolve(["a"]));
    expect(result.current.preview).toBeNull();
  });
});
