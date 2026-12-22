import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Api } from "../api";
import { chooseOutputSize } from "../outputSize";
import { stubResizeObserver } from "../test/fakes";
import { ORCHESTRATOR_FILE_LINES, ORCHESTRATOR_FILE_REFETCH_MS, RunFileView } from "./RunFileView";

const invoke = vi.hoisted(() => vi.fn(() => Promise.resolve()));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const PROJECT = { cwd: "/home/me/proj", machine: "" };
const RUN = "20261122-120000-c0ffee";

/** An Api whose fileText answers only when the test settles it, so a test can look at the page while a read is
 * pending. names holds the file each read asked for, in order, and linesAsked the lines it asked for (undefined for the
 * whole file); settle(n, text) answers the nth read (from 0) with
 * text, or rejects it with an Error. */
function pendingReads() {
  const answers: ((text: string | Error) => void)[] = [];
  const names: string[] = [];
  const linesAsked: (number | undefined)[] = [];
  const fileText = (_project: unknown, _run: string, name: string, lines?: number) =>
    new Promise<string>((resolve, reject) => {
      names.push(name);
      linesAsked.push(lines);
      answers.push((text) => (text instanceof Error ? reject(text) : resolve(text)));
    });
  const settle = (n: number, text: string | Error) =>
    act(async () => {
      const answer = answers[n];
      if (!answer) {
        throw new Error(`read ${n} never started; ${answers.length} did`);
      }
      answer(text);
    });
  return { api: { fileText } as unknown as Api, reads: answers, names, linesAsked, settle };
}

describe("the handoff file on show", () => {
  it("keeps the text it shows while a newer version of the file is read, then shows the newer", async () => {
    const { api, reads, settle } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "# First draft");
    expect(screen.getByRole("heading", { name: "First draft" })).toBeInTheDocument();

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 2, size: 10 }} visible />);
    expect(reads).toHaveLength(2);
    expect(screen.queryByText(/Loading/)).toBeNull();
    expect(screen.getByRole("heading", { name: "First draft" })).toBeInTheDocument();

    await settle(1, "# Second draft");
    expect(screen.getByRole("heading", { name: "Second draft" })).toBeInTheDocument();
  });

  it("reads the file again when its size changes within the second of its mtime", async () => {
    const { api, reads, settle } = pendingReads();
    const file = { name: "spec.md", mtime: 1, size: 7 };
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={file} visible />);
    // The first read caught the agent's write partway.
    await settle(0, "# First");

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ ...file, size: 14 }} visible />);
    expect(reads).toHaveLength(2);
    await settle(1, "# First draft");
    expect(screen.getByRole("heading", { name: "First draft" })).toBeInTheDocument();
  });

  it("reads only the last ORCHESTRATOR_FILE_LINES lines of an orchestrator's file, and says so, but a handoff file whole", async () => {
    const { api, names, linesAsked, settle } = pendingReads();
    const view = (name: string) => <RunFileView api={api} project={PROJECT} run={RUN} file={{ name, mtime: 1, size: 9 }} visible />;
    const { rerender } = render(view("run.log"));
    await settle(0, "the end\n");
    expect(screen.getByText(`Only the end of run.log: at most its last ${ORCHESTRATOR_FILE_LINES} lines.`)).toBeInTheDocument();
    rerender(view("build.acp.log"));
    await settle(1, "stderr\n");
    rerender(view("spec.md"));
    await settle(2, "# The spec");
    expect(screen.queryByText(/Only the end/)).toBeNull();
    expect(names).toEqual(["run.log", "build.acp.log", "spec.md"]);
    expect(linesAsked).toEqual([ORCHESTRATOR_FILE_LINES, ORCHESTRATOR_FILE_LINES, undefined]);
  });

  it("reads a growing file of the orchestrator's again at most once per ORCHESTRATOR_FILE_REFETCH_MS, the newest version", async () => {
    vi.useFakeTimers();
    const { api, reads, settle } = pendingReads();
    const log = (size: number) => ({ name: "run.log", mtime: size, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={log(1)} visible />);
    await settle(0, "line 1");

    // The log grows every second for three bounds; each read answers at once.
    for (let second = 1; second <= (3 * ORCHESTRATOR_FILE_REFETCH_MS) / 1000; second++) {
      await act(async () => {
        await vi.advanceTimersByTimeAsync(1000);
      });
      rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={log(1 + second)} visible />);
      const last = reads.length - 1;
      if (last > 0) {
        await settle(last, `line ${second}`);
      }
    }
    expect(reads.length).toBeLessThanOrEqual(1 + 3);

    // Once the log stops growing, the version last seen is read within the bound.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ORCHESTRATOR_FILE_REFETCH_MS);
    });
    await settle(reads.length - 1, "the end");
    expect(screen.getByText("the end")).toBeInTheDocument();
  });

  it("shows the answer of a read that outlasts the bound, though a later read started while it was under way", async () => {
    vi.useFakeTimers();
    const { api, reads, settle } = pendingReads();
    const log = (size: number) => ({ name: "run.log", mtime: size, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={log(1)} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={log(2)} visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ORCHESTRATOR_FILE_REFETCH_MS);
    });
    expect(reads).toHaveLength(2);

    await settle(0, "the first read");
    expect(screen.getByText("the first read")).toBeInTheDocument();
    await settle(1, "the second read");
    expect(screen.getByText("the second read")).toBeInTheDocument();
  });

  it("shows no older answer over a newer one", async () => {
    vi.useFakeTimers();
    const { api, settle } = pendingReads();
    const log = (size: number) => ({ name: "run.log", mtime: size, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={log(1)} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={log(2)} visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ORCHESTRATOR_FILE_REFETCH_MS);
    });
    await settle(1, "the second read");
    await settle(0, "the first read");
    expect(screen.getByText("the second read")).toBeInTheDocument();
  });

  it("is not put off by a clock set back since the last read", async () => {
    vi.useFakeTimers();
    vi.setSystemTime(Date.parse("2026-12-02T12:00:00Z"));
    const { api, reads } = pendingReads();
    const log = (size: number) => ({ name: "run.log", mtime: size, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={log(1)} visible />);
    vi.setSystemTime(Date.parse("2026-12-02T11:00:00Z"));
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={log(2)} visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(ORCHESTRATOR_FILE_REFETCH_MS);
    });
    expect(reads).toHaveLength(2);
  });

  it("reads nothing while hidden, and once shown only a version it has not read", async () => {
    const { api, names, settle } = pendingReads();
    const spec = (size: number) => ({ name: "spec.md", mtime: 1, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(10)} visible={false} />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible={false} />);
    expect(names).toEqual([]);

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible />);
    expect(names).toEqual(["spec.md"]);
    await settle(0, "# The spec");

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible={false} />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible />);
    expect(names).toEqual(["spec.md"]);
    expect(screen.getByRole("heading", { name: "The spec" })).toBeInTheDocument();
  });

  it("reads a file whose read failed again once it is hidden and shown again", async () => {
    const { api, names, settle } = pendingReads();
    const spec = { name: "spec.md", mtime: 1, size: 10 };
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={spec} visible />);
    await settle(0, new Error("spec.md: connection reset"));
    expect(screen.getByText("spec.md: connection reset")).toBeInTheDocument();

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec} visible={false} />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec} visible />);
    expect(names).toEqual(["spec.md", "spec.md"]);

    await settle(1, "# The spec");
    expect(screen.getByRole("heading", { name: "The spec" })).toBeInTheDocument();
  });

  it("does not read a newer version again on show for the failure of an older one's read that answered after it", async () => {
    const { api, names, settle } = pendingReads();
    const spec = (size: number) => ({ name: "spec.md", mtime: 1, size });
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(10)} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible />);
    await settle(1, "# The spec");
    await settle(0, new Error("spec.md: connection reset"));

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible={false} />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={spec(20)} visible />);
    expect(names).toEqual(["spec.md", "spec.md"]);
    expect(screen.getByRole("heading", { name: "The spec" })).toBeInTheDocument();
  });

  it("reads a handoff file again at once whenever it changes", () => {
    vi.useFakeTimers();
    const { api, reads } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 20 }} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 30 }} visible />);
    expect(reads).toHaveLength(3);
  });

  it("shows another file chosen as loading until it arrives, never the last file's text", async () => {
    const { api, names, settle } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "# The spec");

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "plan.md", mtime: 1, size: 10 }} visible />);
    expect(names).toEqual(["spec.md", "plan.md"]);
    expect(screen.getByText("Loading plan.md…")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "The spec" })).toBeNull();

    await settle(1, "# The plan");
    expect(screen.getByRole("heading", { name: "The plan" })).toBeInTheDocument();
  });

  it("keeps a file's text on show when another file chosen and left again answers late", async () => {
    const { api, names, settle } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "# The spec");
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "plan.md", mtime: 1, size: 10 }} visible />);
    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    expect(names).toEqual(["spec.md", "plan.md", "spec.md"]);

    await settle(1, "# The plan");
    expect(screen.queryByText(/Loading/)).toBeNull();
    expect(screen.getByRole("heading", { name: "The spec" })).toBeInTheDocument();

    await settle(2, "# The spec, read again");
    expect(screen.getByRole("heading", { name: "The spec, read again" })).toBeInTheDocument();
  });

  it("shows the error of a failed read of a newer version", async () => {
    const { api, settle } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "# First draft");

    rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 2, size: 10 }} visible />);
    await settle(1, new Error("spec.md: no such file"));
    expect(screen.getByText("spec.md: no such file")).toBeInTheDocument();
    expect(screen.queryByRole("heading", { name: "First draft" })).toBeNull();
  });

  it("opens an https link outside the app and follows no other link", async () => {
    const { api, settle } = pendingReads();
    render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "summary.md", mtime: 1, size: 10 }} visible />);
    await settle(0, '[the PR](https://github.com/o/r/pull/1 "PR 1"), [the spec](spec.md), [a page](http://example.com)');

    expect(screen.queryAllByRole("link")).toHaveLength(0);
    const pr = screen.getByRole("button", { name: "the PR" });
    expect(pr).toHaveAttribute("title", "PR 1 — https://github.com/o/r/pull/1");
    fireEvent.click(pr);
    expect(invoke).toHaveBeenLastCalledWith("open_outside", { target: { page: "https://github.com/o/r/pull/1" } });
    invoke.mockClear();
    fireEvent.click(screen.getByText("the spec"));
    fireEvent.click(screen.getByText("a page"));
    expect(invoke).not.toHaveBeenCalled();
    expect(screen.getByText("the spec").title).toMatch(/^spec\.md \(not opened/);
  });

  it("puts a table in a box of its own, which scrolls sideways and can be scrolled from the keyboard", async () => {
    const { api, settle } = pendingReads();
    render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "summary.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "## Turns\n\n| Turn | Agent |\n| --- | --- |\n| 1 | implementer |\n");

    const table = screen.getByRole("table");
    const box = table.parentElement;
    expect(box).toBe(screen.getByRole("region", { name: "Table" }));
    expect(box).toHaveClass("scroll-box");
    expect(box).toHaveAttribute("tabindex", "0");
    expect(box?.children).toHaveLength(1);
  });

  it("puts a code block in a box of its own, which scrolls sideways and can be scrolled from the keyboard", async () => {
    const { api, settle } = pendingReads();
    render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "summary.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "Run:\n\n```sh\ncargo nextest run --workspace --all-features\n```\n");

    const code = screen.getByText("cargo nextest run --workspace --all-features").closest("pre");
    const box = code?.parentElement;
    expect(box).toBe(screen.getByRole("region", { name: "Code" }));
    expect(box).toHaveClass("scroll-box");
    expect(box).toHaveAttribute("tabindex", "0");
    expect(box?.children).toHaveLength(1);
  });

  it("puts the file's headings below the run's own h2, from h3 down to h6", async () => {
    const { api, settle } = pendingReads();
    render(<RunFileView api={api} project={PROJECT} run={RUN} file={{ name: "spec.md", mtime: 1, size: 10 }} visible />);
    await settle(0, "# One\n\n## Two\n\n### Three\n\n#### Four\n\n##### Five\n\n###### Six");

    const levels = screen.getAllByRole("heading").map((heading) => [heading.textContent, heading.tagName]);
    expect(levels).toEqual([
      ["One", "H3"],
      ["Two", "H4"],
      ["Three", "H5"],
      ["Four", "H6"],
      ["Five", "H6"],
      ["Six", "H6"],
    ]);
  });
});

describe("an orchestrator's file past the lines read, growing while on show", () => {
  /** The last five of the first n lines of a log, "line 1" to "line n", as the read of a window of five lines answers. */
  const tail = (n: number) =>
    Array.from({ length: n }, (_, i) => `line ${i + 1}`)
      .slice(-5)
      .join("\n");
  const log = (size: number) => ({ name: "run.log", mtime: size, size });

  /** RunFileView on run.log, its first read answered with tail(5), its text's box laid out as jsdom does not: each line
   * 20px high, in a box 60px high, so five lines overflow it. grow(n) brings the version of the log n lines long and
   * answers its read, with tail(n) unless given another text, the bound between reads passed. layOut(false) takes the
   * box out of the layout, as the hidden project tab around it does (display: none): its sizes read 0 and
   * checkVisibility false; layOut(true) puts it back. Each calls what a ResizeObserver of the box was given, as its
   * size going to 0 and back does. */
  async function growingLog() {
    vi.useFakeTimers();
    const resized = stubResizeObserver();
    const { api, reads, settle } = pendingReads();
    const { rerender } = render(<RunFileView api={api} project={PROJECT} run={RUN} file={log(5)} visible />);
    await settle(0, tail(5));
    const box = screen.getByLabelText("the last lines of run.log");
    let laidOut = true;
    // A line is 20px high, 30px at Largest, as the box's text grows with the output size and its height (70vh) does not.
    const line = () => (document.documentElement.dataset.outputSize === "largest" ? 30 : 20);
    Object.defineProperty(box, "scrollHeight", { get: () => (laidOut ? line() * (box.textContent ?? "").split("\n").length : 0) });
    Object.defineProperty(box, "clientHeight", { get: () => (laidOut ? 60 : 0) });
    box.checkVisibility = () => laidOut;
    const layOut = (on: boolean) =>
      act(async () => {
        laidOut = on;
        resized(box);
      });
    const grow = async (n: number, text = tail(n)) => {
      rerender(<RunFileView api={api} project={PROJECT} run={RUN} file={log(n)} visible />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(ORCHESTRATOR_FILE_REFETCH_MS);
      });
      await settle(reads.length - 1, text);
    };
    return { box, grow, layOut };
  }

  it("keeps the text and the place of a reader scrolled up, says newer output came, and shows it on Show latest", async () => {
    const { box, grow } = await growingLog();
    box.scrollTop = 20;
    await grow(8);
    expect(box.textContent).toBe(tail(5));
    expect(box.scrollTop).toBe(20);
    expect(screen.getByRole("status")).toHaveTextContent("New output arrived");

    fireEvent.click(screen.getByRole("button", { name: "Show latest" }));
    expect(box.textContent).toBe(tail(8));
    expect(box.scrollTop).toBe(box.scrollHeight);
    // The button is gone, so the focus goes to the box, where the arrow keys scroll what it now shows.
    expect(box).toHaveFocus();
    expect(screen.queryByRole("button", { name: "Show latest" })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("shows newer output that came while the reader was scrolled up once they scroll back to the end", async () => {
    const { box, grow } = await growingLog();
    box.scrollTop = 0;
    await grow(8);
    box.scrollTop = box.scrollHeight - box.clientHeight;
    await act(async () => {
      fireEvent.scroll(box);
    });
    expect(box.textContent).toBe(tail(8));
    expect(box.scrollTop).toBe(box.scrollHeight);
  });

  it("keeps the text and the place of a reader scrolled up through reads that land while its project tab is hidden", async () => {
    const { box, grow, layOut } = await growingLog();
    box.scrollTop = 20;
    // Its scroll's event fired, as it has by the time the reader chooses another project tab.
    await act(async () => {
      fireEvent.scroll(box);
    });
    await layOut(false);
    await grow(8);
    await grow(11);
    await layOut(true);
    expect(box.textContent).toBe(tail(5));
    expect(box.scrollTop).toBe(20);
    expect(screen.getByRole("status")).toHaveTextContent("New output arrived");
  });

  it("follows the tail of a reader at the end through reads that land while its project tab is hidden", async () => {
    const { box, grow, layOut } = await growingLog();
    box.scrollTop = box.scrollHeight - box.clientHeight;
    await layOut(false);
    await grow(8);
    await layOut(true);
    expect(box.textContent).toBe(tail(8));
    expect(box.scrollTop).toBe(box.scrollHeight);
    expect(screen.queryByRole("button", { name: "Show latest" })).toBeNull();
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("follows the tail of a reader at the end", async () => {
    const { box, grow } = await growingLog();
    // Where the box's start at its end put it in a browser; jsdom had no height to scroll by at the first read.
    box.scrollTop = box.scrollHeight - box.clientHeight;
    await grow(8);
    expect(box.textContent).toBe(tail(8));
    expect(box.scrollTop).toBe(box.scrollHeight);
    expect(screen.queryByRole("button", { name: "Show latest" })).toBeNull();
  });

  it("follows the tail of a reader at the end after a larger output size is picked", async () => {
    const { box, grow } = await growingLog();
    box.scrollTop = box.scrollHeight - box.clientHeight;
    try {
      act(() => chooseOutputSize("largest"));
      await grow(8);
      expect(box.textContent).toBe(tail(8));
      expect(box.scrollTop).toBe(box.scrollHeight);
      expect(screen.queryByRole("button", { name: "Show latest" })).toBeNull();
    } finally {
      delete document.documentElement.dataset.outputSize;
      localStorage.clear();
    }
  });

  describe("hidden while a smaller output size is picked", () => {
    afterEach(() => {
      delete document.documentElement.dataset.outputSize;
    });

    /** growingLog's box at Largest, scrolled to top, then hidden while Small is picked, and shown again. Its scrollTop
     * is kept while it is hidden and pulled back within its end, as a browser does. */
    async function shownSmaller(top: number) {
      chooseOutputSize("largest");
      const log = await growingLog();
      const { box, grow, layOut } = log;
      let kept = 0;
      const end = () => box.scrollHeight - box.clientHeight;
      Object.defineProperty(box, "scrollTop", {
        get: () => (box.checkVisibility() ? (kept = Math.max(0, Math.min(kept, end()))) : 0),
        set: (to: number) => {
          kept = to;
        },
      });
      // A read at this size, so that the view has measured its end there.
      box.scrollTop = end();
      await grow(6);
      box.scrollTop = top;
      await act(async () => {
        fireEvent.scroll(box);
      });
      await layOut(false);
      act(() => chooseOutputSize("small"));
      await layOut(true);
      return { ...log, end };
    }

    // The tail grows by lines here, not only slides, as it does where TAIL_MAX_BYTES bounds it.
    const lines = (n: number) => Array.from({ length: n }, (_, i) => `line ${i + 1}`).join("\n");

    it("is at its end once shown again, and goes on following it", async () => {
      const { box, grow, end } = await shownSmaller(1000);
      expect(box.scrollTop).toBe(end());
      for (const n of [7, 9]) {
        await grow(n, lines(n));
        expect(box.textContent).toBe(lines(n));
        expect(box.scrollTop).toBe(end());
      }
    });

    it("leaves a reader scrolled up where they were", async () => {
      const { box, grow } = await shownSmaller(20);
      expect(box.scrollTop).toBe(20);
      await grow(7, lines(7));
      expect(box.textContent).toBe(tail(6));
      expect(box.scrollTop).toBe(20);
    });
  });
});
