import { act, fireEvent, render, screen, within } from "@testing-library/react";
import { type ComponentProps, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { type Api, HttpError, type RunRecord } from "../api";
import { AGENT_POLL_MS, AgentPanes } from "./AgentPanes";

const PROJECT = { cwd: "/home/me/proj", machine: "" };

/** AgentPanes, its chosen agent kept as the user chooses, as RunDetail keeps it. */
function Panes(props: Omit<ComponentProps<typeof AgentPanes>, "chosen" | "onChoose" | "visible">) {
  const [chosen, setChosen] = useState<string | null>(null);
  return <AgentPanes {...props} visible chosen={chosen} onChoose={setChosen} />;
}

describe("the herdr pane of an agent", () => {
  it("follows its end while the reader is there, and stays where they scrolled up to", async () => {
    vi.useFakeTimers();
    let lines = 0;
    // Each read shows three lines more than the last.
    const agentText = vi.fn(async () => {
      lines += 3;
      return Array.from({ length: lines }, (_, i) => `line ${i}`).join("\n");
    });
    const api = { agentText } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "spec",
      backend: "herdr",
      agents: [{ role: "spec", name: "spec-1", kind: "claude" }],
    } as unknown as RunRecord;
    render(<Panes api={api} project={PROJECT} record={record} />);
    const pane = screen.getByLabelText("what the spec agent shows");
    // jsdom lays nothing out: each line is 20px high, in a pane 100px high. Nothing fires the scroll events a browser
    // would, so each read lands before its scroll's event, as one can in a browser.
    Object.defineProperty(pane, "scrollHeight", { get: () => 20 * (pane.textContent ?? "").split("\n").length });
    Object.defineProperty(pane, "clientHeight", { value: 100 });
    const readAgain = () =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
      });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await readAgain();
    expect(pane.scrollTop).toBe(pane.scrollHeight);

    pane.scrollTop = 0;
    await readAgain();
    expect(pane.scrollTop).toBe(0);

    pane.scrollTop = pane.scrollHeight - pane.clientHeight;
    await readAgain();
    expect(pane.scrollTop).toBe(pane.scrollHeight);
  });
});

describe("the herdr pane of an agent whose output outgrows the lines read", () => {
  it("keeps its text while the reader is scrolled up, and shows the newest read back at the end", async () => {
    vi.useFakeTimers();
    let lines = 0;
    // Each read shows the last five lines of an output three lines longer than the last read's, as a full window does.
    const agentText = vi.fn(async () => {
      lines += 3;
      return Array.from({ length: lines }, (_, i) => `line ${i}`)
        .slice(-5)
        .join("\n");
    });
    const api = { agentText } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "spec",
      backend: "herdr",
      agents: [{ role: "spec", name: "spec-1", kind: "claude" }],
    } as unknown as RunRecord;
    render(<Panes api={api} project={PROJECT} record={record} />);
    const pane = screen.getByLabelText("what the spec agent shows");
    // Each line 20px high, in a pane 60px high: five lines overflow it.
    Object.defineProperty(pane, "scrollHeight", { get: () => 20 * (pane.textContent ?? "").split("\n").length });
    Object.defineProperty(pane, "clientHeight", { value: 60 });
    const readAgain = () =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
      });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await readAgain();
    expect(pane.textContent).toBe("line 1\nline 2\nline 3\nline 4\nline 5");

    // Scrolled up with no scroll event yet, as a read can land before it: the read that brings new lines is held.
    pane.scrollTop = 0;
    await readAgain();
    expect(pane.textContent).toBe("line 1\nline 2\nline 3\nline 4\nline 5");
    expect(screen.getByRole("status")).toHaveTextContent("newer output");
    await act(async () => {
      fireEvent.scroll(pane);
    });
    await readAgain();
    expect(pane.textContent).toBe("line 1\nline 2\nline 3\nline 4\nline 5");

    pane.scrollTop = pane.scrollHeight - pane.clientHeight;
    await act(async () => {
      fireEvent.scroll(pane);
    });
    expect(pane.textContent).toBe("line 7\nline 8\nline 9\nline 10\nline 11");
    expect(pane.scrollTop).toBe(pane.scrollHeight);
    expect(screen.getByRole("status")).toHaveTextContent("");
  });

  it("goes to its end and follows it again once input the reader sent while it held arrives", async () => {
    vi.useFakeTimers();
    let lines = 0;
    const agentText = vi.fn(async () => {
      lines += 3;
      return Array.from({ length: lines }, (_, i) => `line ${i}`)
        .slice(-5)
        .join("\n");
    });
    const typeInto = vi.fn(async () => undefined);
    const api = { agentText, typeInto } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "spec",
      backend: "herdr",
      agents: [{ role: "spec", name: "spec-1", kind: "claude" }],
    } as unknown as RunRecord;
    render(<Panes api={api} project={PROJECT} record={record} />);
    const pane = screen.getByLabelText("what the spec agent shows");
    Object.defineProperty(pane, "scrollHeight", { get: () => 20 * (pane.textContent ?? "").split("\n").length });
    Object.defineProperty(pane, "clientHeight", { value: 60 });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    pane.scrollTop = 0;
    await act(async () => {
      fireEvent.scroll(pane);
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(pane.textContent).toBe("line 1\nline 2\nline 3\nline 4\nline 5");

    await act(async () => {
      fireEvent.click(screen.getByRole("button", { name: "press enter" }));
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(typeInto).toHaveBeenCalled();
    expect(pane.textContent).toBe("line 7\nline 8\nline 9\nline 10\nline 11");
    expect(pane.scrollTop).toBe(pane.scrollHeight);
    expect(screen.getByRole("status")).toHaveTextContent("");
  });
});

describe("the herdr pane of an agent of a running run", () => {
  it("reads on at its pace when a record that differs only by its heartbeat arrives, and at once at a change past it", async () => {
    vi.useFakeTimers();
    const agentText = vi.fn().mockResolvedValue("working");
    const api = { agentText } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: "running",
      health_reason: "beat 30s ago",
      heartbeat_age: 30,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const { rerender } = render(<Panes api={api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS / 2);
    });
    expect(agentText).toHaveBeenCalledTimes(1);

    // The orchestrator saved its state.json again, and nothing else changed.
    rerender(<Panes api={api} project={PROJECT} record={{ ...record, health_reason: "beat 0s ago", heartbeat_age: 0 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS / 2);
    });
    expect(agentText).toHaveBeenCalledTimes(2);

    // A change past the heartbeat, after a record kept for one, reads at once.
    rerender(<Panes api={api} project={PROJECT} record={{ ...record, health_reason: "beat 0s ago", heartbeat_age: 0, round: 2 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(3);
  });
});

describe("the herdr pane of an agent that has exited", () => {
  it("says there is no output, offers nothing to type or press, and reads no more", async () => {
    vi.useFakeTimers();
    const agentText = vi.fn(async () => {
      throw new HttpError(404, "the build agent has exited");
    });
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: "running",
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    render(<Panes api={{ agentText } as unknown as Api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3 * AGENT_POLL_MS);
    });

    expect(agentText).toHaveBeenCalledTimes(1);
    expect(screen.getByText("the build agent has exited")).toBeInTheDocument();
    expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("No output to show.");
    expect(screen.queryByText("Reading…")).not.toBeInTheDocument();
    expect(screen.getByLabelText("Message to the build agent")).toBeDisabled();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    for (const key of ["esc", "enter", "up", "down", "ctrl+c"]) {
      expect(screen.getByRole("button", { name: `press ${key}` })).toBeDisabled();
    }
  });

  it("reads again once the run's record changes, as when the engine starts the agent again", async () => {
    vi.useFakeTimers();
    const agentText = vi.fn().mockRejectedValueOnce(new HttpError(404, "the build agent has exited")).mockResolvedValue("again");
    const api = { agentText } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: "running",
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const { rerender } = render(<Panes api={api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("button", { name: "press esc" })).toBeDisabled();

    rerender(<Panes api={api} project={PROJECT} record={{ ...record, pane: "w1:p2" }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(2);
    expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("again");
    expect(screen.getByRole("button", { name: "press esc" })).toBeEnabled();
  });

  it("reads again at a record that differs only by its heartbeat, as when the engine starts the agent again in its old pane", async () => {
    vi.useFakeTimers();
    const agentText = vi.fn().mockRejectedValueOnce(new HttpError(404, "the build agent has exited")).mockResolvedValue("again");
    const api = { agentText } as unknown as Api;
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: "running",
      health_reason: "beat 30s ago",
      heartbeat_age: 30,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const { rerender } = render(<Panes api={api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3 * AGENT_POLL_MS);
    });
    expect(agentText).toHaveBeenCalledTimes(1);

    // The restart saves state.json, which changes nothing the run record carries but its heartbeat.
    rerender(<Panes api={api} project={PROJECT} record={{ ...record, health_reason: "beat 0s ago", heartbeat_age: 0 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(2);
    expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("again");
    expect(screen.getByRole("button", { name: "press esc" })).toBeEnabled();
  });
});

describe("the herdr pane of an agent of a run nothing drives", () => {
  it("is read once, a failed read too, and again once its record changes", async () => {
    vi.useFakeTimers();
    const agentText = vi.fn().mockRejectedValueOnce(new HttpError(502, "herdr did not answer")).mockResolvedValue("done");
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const api = { agentText } as unknown as Api;
    const { rerender } = render(<Panes api={api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3 * AGENT_POLL_MS);
    });
    expect(agentText).toHaveBeenCalledTimes(1);
    expect(screen.getByText("herdr did not answer")).toBeInTheDocument();

    rerender(<Panes api={api} project={PROJECT} record={{ ...record, round: 2 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3 * AGENT_POLL_MS);
    });
    expect(agentText).toHaveBeenCalledTimes(2);
    expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("done");
  });

  it("offers to read again after a failure that can pass, reading nothing on its own until it is pressed", async () => {
    vi.useFakeTimers();
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    for (const failure of [new HttpError(502, "herdr did not answer"), new HttpError(408, "slow"), new HttpError(429, "too often"), new TypeError("Failed to fetch")]) {
      const agentText = vi.fn().mockRejectedValueOnce(failure).mockResolvedValue("done");
      const { unmount } = render(<Panes api={{ agentText } as unknown as Api} project={PROJECT} record={record} />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
      });
      expect(agentText).toHaveBeenCalledTimes(1);
      expect(screen.getByText(failure.message)).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Read again" }));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(agentText).toHaveBeenCalledTimes(2);
      expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("done");
      expect(screen.queryByText(failure.message)).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Read again" })).not.toBeInTheDocument();
      unmount();
    }
  });

  it("says each failure of a read asked for again, keeps the focus on the agent's tab, and withdraws an offer once a read starts", async () => {
    vi.useFakeTimers();
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const agentText = vi
      .fn()
      .mockRejectedValueOnce(new HttpError(502, "herdr did not answer"))
      .mockRejectedValueOnce(new HttpError(502, "herdr did not answer"))
      .mockRejectedValueOnce(new HttpError(502, "herdr did not answer"))
      .mockReturnValue(new Promise(() => {}));
    const api = { agentText } as unknown as Api;
    const { rerender } = render(<Panes api={api} project={PROJECT} record={record} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const first = screen.getByRole("alert");
    expect(first).toHaveTextContent("herdr did not answer");

    // Pressed, the failure goes while the read runs, and the next failure is a new alert.
    fireEvent.click(within(first).getByRole("button", { name: "Read again" }));
    expect(screen.getByRole("tab", { name: "build" })).toHaveFocus();
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(2);
    expect(screen.getByRole("alert")).not.toBe(first);
    expect(screen.getByRole("alert")).toHaveTextContent("herdr did not answer");

    // As its record changes, it reads at once: the offer made for the read before goes while that read runs.
    rerender(<Panes api={api} project={PROJECT} record={{ ...record, round: 2 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("alert")).toHaveTextContent("herdr did not answer");
    rerender(<Panes api={api} project={PROJECT} record={{ ...record, round: 3 }} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentText).toHaveBeenCalledTimes(4);
    expect(screen.getByText("herdr did not answer")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Read again" })).not.toBeInTheDocument();
  });

  it("offers no read again after a failure reading will not change, nor while something drives the run", async () => {
    vi.useFakeTimers();
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    const cases: [RunRecord, Error][] = [
      [record, new HttpError(404, "the agent has exited")],
      [{ ...record, health: "running" }, new HttpError(502, "herdr did not answer")],
    ];
    for (const [shown, failure] of cases) {
      const agentText = vi.fn().mockRejectedValue(failure);
      const { unmount } = render(<Panes api={{ agentText } as unknown as Api} project={PROJECT} record={shown} />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByText(failure.message)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Read again" })).not.toBeInTheDocument();
      unmount();
    }
  });
});

describe("the herdr pane of an agent shown again", () => {
  it("offers its input and keys only once a read since it was shown says the agent is still there", async () => {
    vi.useFakeTimers();
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    // Each read after the first waits until the test lands it, with what it is given.
    const lands: ((read: string | Error) => void)[] = [];
    const agentText = vi
      .fn()
      .mockResolvedValueOnce("working")
      .mockImplementation(() => new Promise((resolve, reject) => lands.push((read) => (read instanceof Error ? reject(read) : resolve(read)))));
    const api = { agentText } as unknown as Api;
    const pane = (visible: boolean) => <AgentPanes api={api} project={PROJECT} record={record} chosen={null} onChoose={() => {}} visible={visible} />;
    const offered = () =>
      [screen.getByLabelText("Message to the build agent"), ...KEY_NAMES.map((key) => screen.getByRole("button", { name: `press ${key}` }))].map(
        (control) => !(control as HTMLInputElement | HTMLButtonElement).disabled,
      );
    const { rerender } = render(pane(true));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(offered()).toEqual(ALL_OFFERED);

    for (const [read, after] of [
      ["still working", ALL_OFFERED],
      [new HttpError(404, "the agent has exited"), NONE_OFFERED],
    ] as const) {
      rerender(pane(false));
      rerender(pane(true));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(lands).toHaveLength(1);
      expect(offered()).toEqual(NONE_OFFERED);
      // What it read before it was hidden stays on show meanwhile.
      expect(screen.getByLabelText("what the build agent shows")).toHaveTextContent("working");

      await act(async () => (lands.shift() as (read: string | Error) => void)(read));
      expect(offered()).toEqual(after);
      // The next read is the poll's, which this test does not land: the pane is hidden before it comes.
      rerender(pane(false));
      lands.length = 0;
    }
  });

  it("offers nothing before its first read lands, and a failure other than 404 leaves what it offers as it was", async () => {
    vi.useFakeTimers();
    const record = {
      id: "20261122-120000-c0ffee",
      role: "build",
      backend: "herdr",
      health: null,
      agents: [{ role: "build", name: "build-1", kind: "claude" }],
    } as unknown as RunRecord;
    // Every read waits until the test lands it, with what it is given.
    const lands: ((read: string | Error) => void)[] = [];
    const land = (read: string | Error) => act(async () => (lands.shift() as (read: string | Error) => void)(read));
    const agentText = vi.fn(() => new Promise((resolve, reject) => lands.push((read) => (read instanceof Error ? reject(read) : resolve(read)))));
    const typeInto = vi.fn(async () => undefined);
    const api = { agentText, typeInto } as unknown as Api;
    const offered = () =>
      [screen.getByLabelText("Message to the build agent"), ...KEY_NAMES.map((key) => screen.getByRole("button", { name: `press ${key}` }))].map(
        (control) => !(control as HTMLInputElement | HTMLButtonElement).disabled,
      );
    const screenText = () => screen.getByLabelText("what the build agent shows");
    const pane = render(<AgentPanes api={api} project={PROJECT} record={record} chosen={null} onChoose={() => {}} visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(offered()).toEqual(NONE_OFFERED);
    expect(screenText()).toHaveTextContent("Reading…");

    // Unknown stays unknown: a failure that is not a 404 says nothing of whether the agent is there.
    await land(new HttpError(502, "herdr did not answer"));
    expect(offered()).toEqual(NONE_OFFERED);
    expect(screenText()).toHaveTextContent("Reading…");
    fireEvent.click(screen.getByRole("button", { name: "Read again" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await land("working");
    expect(offered()).toEqual(ALL_OFFERED);

    // Known stays known: a key pressed reads again, and that read failing so leaves the input offered.
    fireEvent.click(screen.getByRole("button", { name: "press esc" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await land(new HttpError(502, "herdr did not answer"));
    expect(offered()).toEqual(ALL_OFFERED);
    pane.unmount();

    // A first read answering 404 offers nothing, and says there is no output rather than that it is reading.
    render(<AgentPanes api={api} project={PROJECT} record={record} chosen={null} onChoose={() => {}} visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await land(new HttpError(404, "the agent has exited"));
    expect(offered()).toEqual(NONE_OFFERED);
    expect(screenText()).toHaveTextContent("No output to show.");
  });
});

/** The keys AgentPane offers, as their buttons are named. */
const KEY_NAMES = ["esc", "enter", "up", "down", "ctrl+c"];
const ALL_OFFERED = [true, ...KEY_NAMES.map(() => true)];
const NONE_OFFERED = [false, ...KEY_NAMES.map(() => false)];
