import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type AgentEvent, type Api, HttpError, type RunRecord, type Conversation as Session } from "../api";
import type { Attachments } from "../attachments";
import { chooseOutputSize } from "../outputSize";
import { stubResizeObserver } from "../test/fakes";
import { AGENT_POLL_MS } from "./AgentPanes";
import tauriConf from "../../src-tauri/tauri.conf.json";
import { Conversation, MessageBox } from "./Conversation";

const PROJECT = { cwd: "/home/me/proj" };
const RUN = "20261024-140000-c0ffee";
/** A record of RUN, driven. */
const RECORD = { id: RUN, health: "running" } as RunRecord;

/** An event of kind with its fields, numbered seq. */
function event(seq: number, fields: Record<string, unknown>): AgentEvent {
  return { seq, at: "2026-10-24T14:00:00Z", ...fields } as AgentEvent;
}

/** A session of every kind of event the conversation shows, up to a wait on the human for why. */
function session(why: string | null): AgentEvent[] {
  const events = [
    event(1, { kind: "session", session: "s-1", harness: "agy", resumed: false }),
    event(2, { kind: "prompt", text: "Write the spec", from: "orchestrator" }),
    event(3, { kind: "update", update: { sessionUpdate: "agent_thought_chunk", content: { type: "text", text: "pondering" } } }),
    event(4, { kind: "update", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Which " } } }),
    event(5, { kind: "update", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "limit?" } } }),
    event(6, { kind: "update", update: { sessionUpdate: "tool_call", toolCallId: "t1", title: "Read src/lib.rs", status: "pending" } }),
    event(7, { kind: "update", update: { sessionUpdate: "tool_call_update", toolCallId: "t1", status: "completed" } }),
    event(8, { kind: "update", update: { sessionUpdate: "plan", entries: [] } }),
    event(9, {
      kind: "permission",
      request: 1,
      toolCall: { toolCallId: "t2", title: "rm -rf target" },
      options: [
        { optionId: "allow", name: "Allow", kind: "allow_once" },
        { optionId: "deny", name: "Deny", kind: "reject_once" },
      ],
    }),
    event(10, { kind: "turn_end", stopReason: "end_turn" }),
  ];
  return why ? [...events, event(11, { kind: "waiting", why })] : events;
}

/** A copy of o whose field calls onRead each time it is read. */
function watch<T extends object>(o: T, field: keyof T, onRead: () => void): T {
  const held = o[field];
  return Object.defineProperty({ ...o }, field, { enumerable: true, get: () => (onRead(), held) });
}

/** An Api whose agentEvents answers sessions in turn, the last again and again, each from the seq asked for; and whose
 * answerPermission and messageAgent resolve, or reject with refused. */
function fakeApi(sessions: Session[], refused?: string) {
  let read = 0;
  const agentEvents = vi.fn(async (_p: unknown, _r: string, _role: string, after: number) => {
    const s = sessions[Math.min(read++, sessions.length - 1)] as Session;
    return { ...s, events: s.events.filter((e) => e.seq > after) };
  });
  const settle = vi.fn(async () => {
    if (refused) {
      throw new Error(refused);
    }
  });
  const api = { agentEvents, answerPermission: settle, messageAgent: settle } as unknown as Api;
  return { api, agentEvents, settle };
}

/** Render the spec agent's conversation of RECORD's run; returns its list. */
function show(api: Api) {
  render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
  return screen.getByRole("list", { name: "what the spec agent did" });
}

afterEach(() => {
  vi.useRealTimers();
  // jsdom has no scrollIntoView; a test that watches for one puts it there.
  delete (Element.prototype as Partial<Element>).scrollIntoView;
  delete document.documentElement.dataset.outputSize;
  localStorage.clear();
});

describe("the conversation of an agent over ACP", () => {
  it("shows text, thoughts collapsed, tool calls with their latest status and permissions with their options", async () => {
    const { api } = fakeApi([{ session_start: 1, events: session(null), answerable: true }]);
    const list = show(api);

    expect(await within(list).findByText("Which limit?")).toBeInTheDocument();
    expect(within(list).getByText("Started a session in agy")).toBeInTheDocument();
    expect(within(list).getByText("Write the spec")).toBeInTheDocument();
    const thought = within(list).getByText("pondering").closest("details");
    expect(thought).not.toHaveAttribute("open");
    expect(within(list).getByText("Read src/lib.rs").parentElement).toHaveTextContent("Read src/lib.rs completed");
    const permission = within(list).getByRole("group", { name: "permission 1" });
    expect(permission).toHaveTextContent("The agent asks to run rm -rf target");
    expect(within(permission).getAllByRole("button").map((b) => b.textContent)).toEqual(["Allow", "Deny"]);
    expect(within(list).getByText("Done")).toBeInTheDocument();
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
  });

  it("says a turn stopped, without a reason when the agent gave none", async () => {
    const ended = (stopReason: string | null) => [event(1, { kind: "turn_end", stopReason })];
    const { api } = fakeApi([{ session_start: 1, events: [...ended("max_tokens"), ...ended(null).map((e) => ({ ...e, seq: 2 }))], answerable: false }]);
    const list = show(api);

    expect(await within(list).findByText("Stopped: max_tokens")).toBeInTheDocument();
    expect(within(list).getByText("Stopped")).toBeInTheDocument();
    expect(within(list).queryByText(/null/)).not.toBeInTheDocument();
  });

  it("answers a permission by its option, and shows the answer the journal then holds", async () => {
    const answered = [...session(null), event(11, { kind: "answered", request: 1, option: "deny", by: "human" })];
    const { api, agentEvents, settle } = fakeApi([
      { session_start: 1, events: session(null), answerable: true },
      { session_start: 1, events: answered, answerable: true },
    ]);
    // Frozen time: the second read must be the one the answer causes, not a poll, which on a loaded machine could land
    // before the click and show the permission already answered, taking away the button the test clicks.
    vi.useFakeTimers();
    const list = show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const permission = within(list).getByRole("group", { name: "permission 1" });

    fireEvent.click(within(permission).getByRole("button", { name: "Deny" }));
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });

    expect(settle).toHaveBeenCalledWith(PROJECT, RUN, "spec", 1, "deny");
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(within(permission).getByText("Answered: Deny")).toBeInTheDocument();
    expect(within(permission).queryByRole("button")).not.toBeInTheDocument();
  });

  const answered = event(11, { kind: "answered", request: 1, option: "deny", by: "human" });
  it.each([
    ["a permission not answered", session(null), true, "The agent asks to run rm -rf target."],
    ["the wait on a message, its permission answered", [...session(null), answered, event(12, { kind: "waiting", why: "blocked" })], true,
      "The agent is blocked and waits for your answer to its question."],
    ["nothing while the run is not running", session("interview"), false, ""],
    ["the agent's exit", [...session(null), answered, event(12, { kind: "exited", error: "harness died" })], true, "The agent failed: harness died"],
  ])("announces what it asks of the human: %s", async (_, events, answerable, announced) => {
    const { api } = fakeApi([{ session_start: 1, events, answerable }]);
    const list = show(api);
    await within(list).findByText("Which limit?");
    expect(screen.getByRole("status")).toHaveTextContent(announced === "" ? /^$/ : announced);
  });

  it("shows a permission its agent exited from unanswered as closed, with nothing to click and its ask not announced", async () => {
    const exited = [...session(null), event(11, { kind: "exited" })];
    const { api } = fakeApi([{ session_start: 1, events: exited, answerable: true }]);
    const list = show(api);
    const permission = await within(list).findByRole("group", { name: "permission 1" });

    expect(within(permission).getByText("Not answered: the agent exited")).toBeInTheDocument();
    expect(within(permission).queryByRole("button")).not.toBeInTheDocument();
    expect(screen.getByRole("status")).not.toHaveTextContent("asks to run");
    expect(screen.getByRole("status")).toHaveTextContent("The agent exited");
  });

  it("sends one answer to a request clicked twice, or on two of its options", async () => {
    const { api, settle } = fakeApi([{ session_start: 1, events: session(null), answerable: true }]);
    const list = show(api);
    const permission = await within(list).findByRole("group", { name: "permission 1" });

    fireEvent.click(within(permission).getByRole("button", { name: "Allow" }));
    fireEvent.click(within(permission).getByRole("button", { name: "Allow" }));
    fireEvent.click(within(permission).getByRole("button", { name: "Deny" }));

    expect(settle).toHaveBeenCalledTimes(1);
    // The answer took, but the journal has yet to say so: the options stay disabled until its answered event.
    await act(async () => settle.mock.results[0]?.value);
    expect(within(permission).getByRole("button", { name: "Allow" })).toBeDisabled();
    expect(within(permission).getByRole("button", { name: "Deny" })).toBeDisabled();
  });

  it("offers a request's options again once its answer is refused, and says why", async () => {
    const { api } = fakeApi([{ session_start: 1, events: session(null), answerable: true }], "the run is not running");
    const list = show(api);
    const permission = await within(list).findByRole("group", { name: "permission 1" });

    fireEvent.click(within(permission).getByRole("button", { name: "Deny" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("the run is not running");
    expect(within(permission).getByRole("button", { name: "Deny" })).toBeEnabled();
  });

  it.each([
    ["interview", "The agent is waiting for your answer."],
    ["blocked", "The agent is blocked and waits for your answer to its question."],
    ["idle", "The agent is idle without writing its file. Tell it how to go on."],
  ])("offers a message box while the run waits on the human for the %s, and sends the message", async (why, says) => {
    const { api, settle } = fakeApi([{ session_start: 1, events: session(why), answerable: true }]);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    expect(screen.getByText(says)).toBeInTheDocument();

    fireEvent.change(box, { target: { value: "per client" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(settle).toHaveBeenCalledWith(PROJECT, RUN, "spec", "per client", []);
    await waitFor(() => expect(box).toHaveValue(""));
  });

  it("keeps a message that was refused, and says why until it is sent again", async () => {
    const { api, settle } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }], "not waiting");
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    fireEvent.change(box, { target: { value: "per client" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("not waiting");
    expect(box).toHaveValue("per client");
    // Gone while the send is tried again, so that a second refusal is said and takes the focus anew.
    settle.mockImplementation(() => new Promise<void>(() => {}));
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("offers no box once the turn the run waited in is over", async () => {
    const ended = [...session("idle"), event(12, { kind: "wait_ended" })];
    const { api } = fakeApi([{ session_start: 1, events: ended, answerable: true }]);
    const list = show(api);

    expect(await within(list).findByText("Which limit?")).toBeInTheDocument();
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
  });

  it("offers no box once a prompt follows the wait, and nothing to answer while the run is not running", async () => {
    const prompted = [...session("interview"), event(12, { kind: "prompt", text: "per client", from: "human" })];
    const { api } = fakeApi([{ session_start: 1, events: prompted, answerable: false }]);
    const list = show(api);

    expect(await within(list).findByText("per client")).toBeInTheDocument();
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
    expect(within(list).getByRole("button", { name: "Allow" })).toBeDisabled();
    expect(screen.getByText("The run is not running, so its agents cannot be answered here.")).toBeInTheDocument();
  });

  it("keeps the message being typed while the box is hidden and shown again", async () => {
    vi.useFakeTimers();
    const waiting = session("interview");
    const { api } = fakeApi([
      { session_start: 1, events: waiting, answerable: true },
      { session_start: 1, events: waiting, answerable: false },
      { session_start: 1, events: waiting, answerable: true },
    ]);
    show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    fireEvent.change(screen.getByLabelText("Message to the spec agent"), { target: { value: "per cli" } });

    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("per cli");
  });

  it("sends a message once while its box is hidden and shown again during the send", async () => {
    vi.useFakeTimers();
    let release = () => {};
    const waiting = session("interview");
    const { api, settle } = fakeApi([
      { session_start: 1, events: waiting, answerable: true },
      { session_start: 1, events: waiting, answerable: false },
      { session_start: 1, events: waiting, answerable: true },
    ]);
    settle.mockImplementation(() => new Promise<void>((resolve) => (release = resolve)));
    show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    fireEvent.change(screen.getByLabelText("Message to the spec agent"), { target: { value: "per client" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    // One act per poll: React renders an act's updates only when it ends, so one act for both would never hide it.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await act(async () => release());
    expect(settle).toHaveBeenCalledTimes(1);
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("");
  });

  it("starts a new session's message empty", async () => {
    vi.useFakeTimers();
    const resumed = [...session("interview"), event(12, { kind: "session", session: "s-1", harness: "agy", resumed: true }), event(13, { kind: "waiting", why: "interview" })];
    const { api } = fakeApi([
      { session_start: 1, events: session("interview"), answerable: true },
      { session_start: 12, events: resumed, answerable: true },
    ]);
    show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    fireEvent.change(screen.getByLabelText("Message to the spec agent"), { target: { value: "per cli" } });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("");
  });

  it("reads its events and renders its items again only when they change, not at each keystroke in the message box", async () => {
    // How often the conversation has looked at an event, and rendered the permission's options, since the counts were
    // last reset: each derivation of what it shows walks every event, and the permission's item reads its options'
    // names as it renders, and only then.
    let looks = 0;
    let renders = 0;
    const watched = session("interview").map((e) => {
      const counted = e.kind === "permission" ? { ...e, options: (e.options ?? []).map((o) => watch(o, "name", () => renders++)) } : e;
      return watch(counted, "kind", () => looks++);
    });
    const { api } = fakeApi([{ session_start: 1, events: watched, answerable: true }]);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    expect([looks, renders]).not.toContain(0);

    looks = 0;
    renders = 0;
    fireEvent.change(box, { target: { value: "p" } });
    fireEvent.change(box, { target: { value: "pe" } });

    expect(box).toHaveValue("pe");
    expect(looks).toBe(0);
    expect(renders).toBe(0);
  });

  it("reads on from the last event held, and starts over when a new session starts", async () => {
    vi.useFakeTimers();
    const resumed = [
      event(12, { kind: "session", session: "s-1", harness: "agy", resumed: true }),
      event(13, { kind: "exited", error: "not logged in" }),
    ];
    const { api, agentEvents } = fakeApi([
      { session_start: 1, events: session(null), answerable: true },
      { session_start: 12, events: [...session(null), ...resumed], answerable: true },
    ]);
    const list = show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(within(list).getByText("Which limit?")).toBeInTheDocument();

    await act(async () => {
      await vi.advanceTimersByTimeAsync(2000);
    });

    expect(agentEvents.mock.calls.map((c) => c[3])).toEqual([0, 10]);
    expect(within(list).queryByText("Which limit?")).not.toBeInTheDocument();
    expect(within(list).getByText("Resumed its session in agy")).toBeInTheDocument();
    expect(within(list).getByText("The agent failed: not logged in")).toBeInTheDocument();
  });

  it("reads on at its pace when a record of its running run that differs only by its heartbeat arrives, and at once at a change past it", async () => {
    vi.useFakeTimers();
    const beating = { ...RECORD, health_reason: "beat 30s ago", heartbeat_age: 30 } as RunRecord;
    const agentEvents = vi.fn().mockResolvedValue({ session_start: 1, events: [], answerable: true });
    const api = { agentEvents } as unknown as Api;
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={beating} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS / 2);
    });
    expect(agentEvents).toHaveBeenCalledTimes(1);

    // The orchestrator saved its state.json again, and nothing else changed.
    rerender(<Conversation api={api} project={PROJECT} record={{ ...beating, health_reason: "beat 0s ago", heartbeat_age: 0 }} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(1);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS / 2);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);

    // A change past the heartbeat, after a record kept for one, reads at once.
    rerender(<Conversation api={api} project={PROJECT} record={{ ...beating, health_reason: "beat 0s ago", heartbeat_age: 0, round: 2 }} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(3);
  });

  it("stops reading at a 404, shows what it last had, and reads again at the run's next record, a heartbeat's too", async () => {
    vi.useFakeTimers();
    const agentEvents = vi
      .fn()
      .mockResolvedValueOnce({ session_start: 1, events: session(null), answerable: true })
      .mockRejectedValueOnce(new HttpError(404, "no journal of the spec agent"))
      .mockResolvedValue({ session_start: 1, events: [], answerable: true });
    const api = { agentEvents } as unknown as Api;
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    const list = screen.getByRole("list", { name: "what the spec agent did" });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(3 * AGENT_POLL_MS);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(within(list).getByText("Which limit?")).toBeInTheDocument();
    expect(screen.getByText("no journal of the spec agent")).toBeInTheDocument();

    // The engine started the agent again under its old name: its save changes nothing the run record carries but its
    // heartbeat.
    rerender(<Conversation api={api} project={PROJECT} record={{ ...RECORD, heartbeat_age: 0 }} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents.mock.calls.map((c) => c[3])).toEqual([0, 10, 10]);
    expect(screen.queryByText("no journal of the spec agent")).not.toBeInTheDocument();
  });

  it("does not read again a 409 or other lasting 4xx until the run's next record, a heartbeat's too", async () => {
    vi.useFakeTimers();
    const agentEvents = vi
      .fn()
      .mockResolvedValueOnce({ session_start: 1, events: session(null), answerable: true })
      .mockRejectedValueOnce(new HttpError(409, "the spec agent's journal is of another version"))
      .mockResolvedValue({ session_start: 1, events: [], answerable: true });
    const api = { agentEvents } as unknown as Api;
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(screen.getByText("the spec agent's journal is of another version")).toBeInTheDocument();

    rerender(<Conversation api={api} project={PROJECT} record={{ ...RECORD, heartbeat_age: 0 }} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(3);
  });

  it("reads a run nothing drives once, a failed read too, and again when its record changes or it is shown again", async () => {
    vi.useFakeTimers();
    const finished = { ...RECORD, health: null } as RunRecord;
    const agentEvents = vi
      .fn()
      .mockRejectedValueOnce(new HttpError(502, "the project cannot be reached"))
      .mockResolvedValue({ session_start: 1, events: session(null), answerable: false });
    const api = { agentEvents } as unknown as Api;
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5 * AGENT_POLL_MS);
    });
    expect(agentEvents).toHaveBeenCalledTimes(1);
    expect(screen.getByText("the project cannot be reached")).toBeInTheDocument();

    // Hidden, as on the Handoff files tab, and shown again.
    rerender(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible={false} />);
    rerender(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5 * AGENT_POLL_MS);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(screen.getByText("Which limit?")).toBeInTheDocument();

    rerender(<Conversation api={api} project={PROJECT} record={{ ...finished, health: "running" }} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });
    expect(agentEvents.mock.calls.map((c) => c[3])).toEqual([0, 0, 10, 10]);
  });

  it("offers to read a run nothing drives again after a failure that can pass, reading nothing on its own until pressed", async () => {
    vi.useFakeTimers();
    const finished = { ...RECORD, health: null } as RunRecord;
    for (const failure of [new HttpError(502, "the project cannot be reached"), new HttpError(408, "slow"), new HttpError(429, "too often"), new TypeError("Failed to fetch")]) {
      const agentEvents = vi
        .fn()
        .mockRejectedValueOnce(failure)
        .mockResolvedValue({ session_start: 1, events: session(null), answerable: false });
      const { unmount } = render(<Conversation api={{ agentEvents } as unknown as Api} project={PROJECT} record={finished} role="spec" visible />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(10 * AGENT_POLL_MS);
      });
      expect(agentEvents).toHaveBeenCalledTimes(1);
      expect(screen.getByText(failure.message)).toBeInTheDocument();

      fireEvent.click(screen.getByRole("button", { name: "Read again" }));
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(agentEvents).toHaveBeenCalledTimes(2);
      expect(screen.getByText("Which limit?")).toBeInTheDocument();
      expect(screen.queryByText(failure.message)).not.toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Read again" })).not.toBeInTheDocument();
      unmount();
    }
  });

  it("offers no read again after a failure reading will not change, nor while something drives the run", async () => {
    vi.useFakeTimers();
    const finished = { ...RECORD, health: null } as RunRecord;
    const cases: [RunRecord, Error][] = [
      [finished, new HttpError(409, "the spec agent's journal is of another version")],
      [RECORD, new HttpError(502, "the project cannot be reached")],
    ];
    for (const [record, failure] of cases) {
      const agentEvents = vi.fn().mockRejectedValue(failure);
      const { unmount } = render(<Conversation api={{ agentEvents } as unknown as Api} project={PROJECT} record={record} role="spec" visible />);
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      expect(screen.getByText(failure.message)).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Read again" })).not.toBeInTheDocument();
      unmount();
    }
  });

  it("reads nothing while hidden, keeps what it holds, and reads on once shown", async () => {
    vi.useFakeTimers();
    const { api, agentEvents } = fakeApi([{ session_start: 1, events: session(null), answerable: true }]);
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible={false} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5 * AGENT_POLL_MS);
    });
    expect(agentEvents).not.toHaveBeenCalled();

    rerender(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Which limit?")).toBeInTheDocument();

    rerender(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible={false} />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(5 * AGENT_POLL_MS);
    });
    expect(agentEvents).toHaveBeenCalledTimes(1);
    expect(screen.getByText("Which limit?")).toBeInTheDocument();

    rerender(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents.mock.calls.map((c) => c[3])).toEqual([0, 10]);
  });

  it("offers nothing to answer once shown again until its first read since lands, and says its ask only once", async () => {
    vi.useFakeTimers();
    const { api, agentEvents } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(screen.getByRole("button", { name: "Allow" })).toBeEnabled();
    // A screen reader says the live region again whenever its text changes, so it must keep its text throughout.
    const asked = screen.getByRole("status");
    const said: string[] = [];
    new MutationObserver(() => said.push(asked.textContent ?? "")).observe(asked, { childList: true, subtree: true, characterData: true });
    expect(asked).toHaveTextContent("The agent asks to run rm -rf target.");

    rerender(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible={false} />);
    let land = () => {};
    const held = agentEvents.getMockImplementation();
    agentEvents.mockImplementationOnce(
      (...args) => new Promise((resolve) => (land = () => resolve((held as NonNullable<typeof held>)(...args)))),
    );
    rerender(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(screen.getByRole("button", { name: "Allow" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Deny" })).toBeDisabled();
    expect(screen.queryByLabelText("Message to the spec agent")).not.toBeInTheDocument();
    expect(screen.queryByText("The run is not running, so its agents cannot be answered here.")).not.toBeInTheDocument();

    await act(async () => land());
    expect(screen.getByRole("button", { name: "Allow" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Deny" })).toBeEnabled();
    expect(screen.getByLabelText("Message to the spec agent")).toBeInTheDocument();
    expect(asked).toHaveTextContent("The agent asks to run rm -rf target.");
    expect(said).toEqual([]);
  });

  it("keeps saying a finished run cannot be answered once shown again, though its first read since fails", async () => {
    vi.useFakeTimers();
    const finished = { ...RECORD, health: null } as RunRecord;
    const agentEvents = vi
      .fn()
      .mockResolvedValueOnce({ session_start: 1, events: session(null), answerable: false })
      .mockRejectedValue(new HttpError(404, "no journal of the spec agent"));
    const api = { agentEvents } as unknown as Api;
    const { rerender } = render(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    const note = "The run is not running, so its agents cannot be answered here.";
    expect(screen.getByText(note)).toBeInTheDocument();

    rerender(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible={false} />);
    rerender(<Conversation api={api} project={PROJECT} record={finished} role="spec" visible />);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    expect(agentEvents).toHaveBeenCalledTimes(2);
    expect(screen.getByText("no journal of the spec agent")).toBeInTheDocument();
    expect(screen.getByText(note)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Allow" })).toBeDisabled();
  });

  it("follows its end while the reader is there, stays where they scrolled up to, and leaves the page where it is", async () => {
    vi.useFakeTimers();
    const intoView = vi.fn();
    Element.prototype.scrollIntoView = intoView;
    const all = session(null);
    const restarted = [event(12, { kind: "session", session: "s-1", harness: "agy", resumed: true })];
    const { api } = fakeApi([
      ...[4, 7, 9, 10].map((n) => ({ session_start: 1, events: all.slice(0, n), answerable: true })),
      { session_start: 12, events: restarted, answerable: true },
    ]);
    const list = show(api);
    // jsdom lays nothing out: each item is 100px high, in a list 200px high. Nothing fires the scroll events a browser
    // would, a frame after the reader scrolls, so each read lands before its scroll's event, as one can in a browser.
    Object.defineProperty(list, "scrollHeight", { get: () => 100 * list.children.length });
    Object.defineProperty(list, "clientHeight", { value: 200 });
    const readAgain = () =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    await readAgain();
    expect(list.scrollTop).toBe(list.scrollHeight);

    list.scrollTop = 0;
    await readAgain();
    expect(list.scrollTop).toBe(0);

    list.scrollTop = list.scrollHeight - list.clientHeight;
    await readAgain();
    expect(list.scrollTop).toBe(list.scrollHeight);

    list.scrollTop = 0;
    await readAgain();
    expect(within(list).getByText("Resumed its session in agy")).toBeInTheDocument();
    expect(list.scrollTop).toBe(list.scrollHeight);
    expect(intoView).not.toHaveBeenCalled();
  });

  it("still follows its end after a smaller output size is picked while the reader is there", async () => {
    vi.useFakeTimers();
    chooseOutputSize("normal");
    const all = session(null);
    const { api } = fakeApi([4, 7, 9].map((n) => ({ session_start: 1, events: all.slice(0, n), answerable: true })));
    const list = show(api);
    // jsdom lays nothing out: each item is 100px high at Small, in a list 200px high (24em, so it scales too), both
    // times the step's factor; the browser keeps scrollTop within the end, so a list that shrinks pulls it back.
    const factor = () => (document.documentElement.dataset.outputSize === "normal" ? 1.15 : 1);
    Object.defineProperty(list, "scrollHeight", { get: () => 100 * factor() * list.children.length });
    Object.defineProperty(list, "clientHeight", { get: () => 200 * factor() });
    let top = 0;
    Object.defineProperty(list, "scrollTop", {
      get: () => Math.max(0, Math.min(top, list.scrollHeight - list.clientHeight)),
      set: (to: number) => (top = to),
    });
    const readAgain = () =>
      act(async () => {
        await vi.advanceTimersByTimeAsync(2000);
      });
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    list.scrollTop = list.scrollHeight;
    act(() => chooseOutputSize("small"));
    top = list.scrollTop;
    await readAgain();
    expect(list.children.length).toBeGreaterThan(4);
    expect(list.scrollTop).toBe(list.scrollHeight - list.clientHeight);
  });

  // jsdom drops a border shorthand that holds a var(), so of the rule down the left this sees only the colour set by
  // itself, the human's; the indent stands for the rest, being set beside it.
  it("indents a prompt once, on the element that has its sender's colour", async () => {
    const prompted = [...session("interview"), event(12, { kind: "prompt", text: "per client", from: "human" })];
    const list = show(fakeApi([{ session_start: 1, events: prompted, answerable: true }]).api);
    await within(list).findByText("per client");
    // The app's own stylesheet, which main.tsx loads and a test does not.
    const style = document.createElement("style");
    style.textContent = readFileSync(resolve(import.meta.dirname, "../styles.css"), "utf8");
    document.head.append(style);
    try {
      /** The class, indent and rule's colour of each indented element of the item holding text. */
      const indented = (text: string) => {
        const item = within(list).getByText(text).closest("li") as HTMLElement;
        return [item, ...item.querySelectorAll("*")]
          .map((el) => ({ of: el.className, css: getComputedStyle(el) }))
          .filter(({ css }) => parseFloat(css.paddingLeft) > 0)
          .map(({ of, css }) => [of, css.paddingLeft, css.borderLeftColor]);
      };
      expect(indented("Write the spec")).toEqual([["prompt from-orchestrator", "8px", expect.not.stringContaining("--accent")]]);
      expect(indented("per client")).toEqual([["prompt from-human", "8px", "var(--accent)"]]);
    } finally {
      style.remove();
    }
  });

  describe("hidden, as by its project's tab, while a smaller output size is picked", () => {
    /** The conversation at Largest, scrolled to top, then hidden while Small is picked, and shown again; its list, its
     * end's scrollTop, and readAgain, whose reads each bring more items. jsdom lays nothing out: each item is 100px
     * high at Small, in a list 200px high, both times the step's factor. While it is hidden its sizes read 0; its
     * scrollTop is kept, and pulled back within its end, as a browser does. */
    async function shownSmaller(top: number) {
      vi.useFakeTimers();
      const resized = stubResizeObserver();
      chooseOutputSize("largest");
      const all = session(null);
      const { api } = fakeApi([7, 9, 10].map((n) => ({ session_start: 1, events: all.slice(0, n), answerable: true })));
      const list = show(api);
      let laidOut = true;
      const factor = () => (document.documentElement.dataset.outputSize === "largest" ? 1.5 : 1);
      Object.defineProperty(list, "scrollHeight", { get: () => (laidOut ? 100 * factor() * list.children.length : 0) });
      Object.defineProperty(list, "clientHeight", { get: () => (laidOut ? 200 * factor() : 0) });
      list.checkVisibility = () => laidOut;
      const end = () => list.scrollHeight - list.clientHeight;
      let kept = 0;
      Object.defineProperty(list, "scrollTop", {
        get: () => (laidOut ? (kept = Math.max(0, Math.min(kept, end()))) : 0),
        set: (to: number) => {
          kept = to;
        },
      });
      const layOut = (on: boolean) =>
        act(async () => {
          laidOut = on;
          resized(list);
        });
      const readAgain = () =>
        act(async () => {
          await vi.advanceTimersByTimeAsync(2000);
        });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(0);
      });
      list.scrollTop = top;
      fireEvent.scroll(list);
      await layOut(false);
      act(() => chooseOutputSize("small"));
      await layOut(true);
      return { list, end, readAgain };
    }

    it("is at its end once shown again, and goes on following it", async () => {
      const { list, end, readAgain } = await shownSmaller(10_000);
      expect(end()).toBeGreaterThan(0);
      expect(list.scrollTop).toBe(end());
      const items = list.children.length;
      await readAgain();
      expect(list.children.length).toBeGreaterThan(items);
      expect(list.scrollTop).toBe(end());
    });

    it("leaves a reader scrolled up where they were", async () => {
      const { list, readAgain } = await shownSmaller(20);
      expect(list.scrollTop).toBe(20);
      const items = list.children.length;
      await readAgain();
      expect(list.children.length).toBeGreaterThan(items);
      expect(list.scrollTop).toBe(20);
    });
  });
});

describe("the message box's draft, kept on this computer", () => {
  const box = () => screen.findByLabelText("Message to the spec agent");

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("comes back as the conversation mounts again, as after a restart", async () => {
    const { api } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    const { unmount } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    fireEvent.change(await box(), { target: { value: "per client" } });
    unmount();

    show(api);

    expect(await box()).toHaveValue("per client");
  });

  it("is forgotten once sent", async () => {
    const { api } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    const { unmount } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    fireEvent.change(await box(), { target: { value: "per client" } });
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    await waitFor(() => expect(screen.getByLabelText("Message to the spec agent")).toHaveValue(""));
    unmount();

    show(api);

    expect(await box()).toHaveValue("");
    expect(localStorage.length).toBe(0);
  });

  it("is dropped when the role's session is no longer the one it was typed in", async () => {
    const first = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    const { unmount } = render(<Conversation api={first.api} project={PROJECT} record={RECORD} role="spec" visible />);
    fireEvent.change(await box(), { target: { value: "per client" } });
    unmount();
    const resumed = [...session("interview"), event(12, { kind: "session", session: "s-1", harness: "agy", resumed: true }), event(13, { kind: "waiting", why: "interview" })];
    const { api } = fakeApi([{ session_start: 12, events: resumed, answerable: true }]);

    show(api);

    expect(await box()).toHaveValue("");
    expect(localStorage.length).toBe(0);
  });

  it("stays in the box, typed and sent as ever, where storage cannot be written", async () => {
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    const { api, settle } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    show(api);

    fireEvent.change(await box(), { target: { value: "per client" } });

    expect(setItem).toHaveBeenCalled();
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("per client");
    fireEvent.click(screen.getByRole("button", { name: "Send" }));
    expect(settle).toHaveBeenCalledWith(PROJECT, RUN, "spec", "per client", []);
  });
});

describe("recalling what the human sent the agent", () => {
  /** The spec agent's session, in which the human sent "first" and then "second" and the agent waits again; around
   * them the orchestrator's prompt and one a reopened session replays. */
  function sentTwice(): Session {
    const events = [
      ...session(null),
      event(11, { kind: "waiting", why: "interview" }),
      event(12, { kind: "prompt", text: "first", from: "human" }),
      event(13, { kind: "update", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Which client?" } } }),
      event(14, { kind: "update", update: { sessionUpdate: "user_message_chunk", content: { type: "text", text: "replayed" } } }),
      event(15, { kind: "waiting", why: "interview" }),
      event(16, { kind: "prompt", text: "second", from: "human" }),
      event(17, { kind: "prompt", text: "Go on", from: "orchestrator" }),
      event(18, { kind: "waiting", why: "interview" }),
    ];
    return { session_start: 1, events, answerable: true };
  }
  const press = (key: string) => fireEvent.keyDown(screen.getByLabelText("Message to the spec agent"), { key });

  it("goes back from the newest with ArrowUp, forward with ArrowDown and on to the empty box, the orchestrator's prompts skipped", async () => {
    const { api } = fakeApi([sentTwice()]);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    expect(press("ArrowUp")).toBe(false);
    expect(box).toHaveValue("second");
    press("ArrowUp");
    expect(box).toHaveValue("first");
    // Nothing further back: the caret's own move.
    expect(press("ArrowUp")).toBe(true);
    expect(box).toHaveValue("first");
    press("ArrowDown");
    expect(box).toHaveValue("second");
    press("ArrowDown");
    expect(box).toHaveValue("");
    expect(press("ArrowDown")).toBe(true);
    expect(box).toHaveValue("");
    // Recalled, not typed: nothing is kept.
    press("ArrowUp");
    expect(localStorage.length).toBe(0);
  });

  it("makes a recalled message the draft once it is edited, after which the arrows move the caret", async () => {
    const { api } = fakeApi([sentTwice()]);
    const { unmount } = render(<Conversation api={api} project={PROJECT} record={RECORD} role="spec" visible />);
    const box = await screen.findByLabelText("Message to the spec agent");
    press("ArrowUp");

    fireEvent.change(box, { target: { value: "second, again" } });

    expect(press("ArrowUp")).toBe(true);
    expect(box).toHaveValue("second, again");
    expect(press("ArrowDown")).toBe(true);
    expect(box).toHaveValue("second, again");
    unmount();
    show(api);
    expect(await screen.findByLabelText("Message to the spec agent")).toHaveValue("second, again");
  });

  it("sends a recalled message as it stands, and keeps it in the box when the send is refused", async () => {
    const { api, settle } = fakeApi([sentTwice()], "not waiting");
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    press("ArrowUp");
    press("ArrowUp");

    press("Enter");

    expect(settle).toHaveBeenCalledWith(PROJECT, RUN, "spec", "first", []);
    expect(await screen.findByRole("alert")).toHaveTextContent("not waiting");
    expect(box).toHaveValue("first");
    expect(press("ArrowUp")).toBe(true);
    expect(box).toHaveValue("first");
  });

  it("sends a recalled message with the files attached to it, and then forgets both", async () => {
    const { api, settle } = fakeApi([sentTwice()]);
    const path = `/home/me/proj/.octoflow-ai/runs/${RUN}/attachments/1-notes.txt`;
    Object.assign(api, { attach: vi.fn(async () => path) });
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    press("ArrowUp");
    fireEvent.change(screen.getByLabelText("Files to attach"), { target: { files: [new File(["notes"], "notes.txt", { type: "text/plain" })] } });
    await screen.findByRole("button", { name: "Remove notes.txt" });

    press("Enter");

    expect(settle).toHaveBeenCalledWith(PROJECT, RUN, "spec", "second", [path]);
    await waitFor(() => expect(screen.queryByRole("button", { name: "Remove notes.txt" })).not.toBeInTheDocument());
    expect(box).toHaveValue("");
  });

  it("moves the caret through a recalled message of several lines, recalling only from its first line or its last", async () => {
    const several = sentTwice();
    several.events = [...several.events, event(19, { kind: "prompt", text: "one\ntwo\nthree", from: "human" }), event(20, { kind: "waiting", why: "interview" })];
    const { api } = fakeApi([several]);
    show(api);
    const box = (await screen.findByLabelText("Message to the spec agent")) as HTMLTextAreaElement;
    press("ArrowUp");
    expect(box).toHaveValue("one\ntwo\nthree");

    box.setSelectionRange(5, 5);
    expect(press("ArrowUp")).toBe(true);
    expect(press("ArrowDown")).toBe(true);
    expect(box).toHaveValue("one\ntwo\nthree");
    box.setSelectionRange(2, 2);
    expect(press("ArrowUp")).toBe(false);
    expect(box).toHaveValue("second");
    press("ArrowDown");
    box.setSelectionRange(0, 0);
    expect(press("ArrowDown")).toBe(true);
    box.setSelectionRange(10, 10);
    expect(press("ArrowDown")).toBe(false);
    expect(box).toHaveValue("");
  });

  it("keeps the message recalled in the box when a message sent meanwhile arrives", async () => {
    vi.useFakeTimers();
    const before = sentTwice();
    const after = { ...before, events: [...before.events, event(19, { kind: "prompt", text: "third", from: "human" }), event(20, { kind: "waiting", why: "interview" })] };
    const { api } = fakeApi([before, after]);
    show(api);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(0);
    });
    press("ArrowUp");
    press("ArrowUp");
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("first");

    await act(async () => {
      await vi.advanceTimersByTimeAsync(AGENT_POLL_MS);
    });

    expect(screen.getByText("third")).toBeInTheDocument();
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("first");
    press("ArrowDown");
    press("ArrowDown");
    expect(screen.getByLabelText("Message to the spec agent")).toHaveValue("third");
  });

  it("leaves the arrows to the caret while a key modifies them or the message is being sent", async () => {
    const { api, settle } = fakeApi([sentTwice()]);
    settle.mockImplementation(() => new Promise<void>(() => {}));
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    expect(fireEvent.keyDown(box, { key: "ArrowUp", altKey: true })).toBe(true);
    expect(fireEvent.keyDown(box, { key: "ArrowUp", shiftKey: true })).toBe(true);
    expect(fireEvent.keyDown(box, { key: "ArrowUp", isComposing: true })).toBe(true);
    expect(box).toHaveValue("");
    fireEvent.change(box, { target: { value: "per client" } });
    press("Enter");
    expect(press("ArrowUp")).toBe(true);
    expect(box).toHaveValue("per client");
  });
});

describe("an agent's plan in its conversation", () => {
  /** An update of seq. */
  const update = (seq: number, u: Record<string, unknown>) => event(seq, { kind: "update", update: u });
  /** A plan update of seq, each entry a content and its status. */
  const plan = (seq: number, ...entries: [string, string][]) =>
    update(seq, { sessionUpdate: "plan", entries: entries.map(([content, status]) => ({ content, priority: "medium", status })) });
  /** A text chunk of seq. */
  const said = (seq: number, text: string) => update(seq, { sessionUpdate: "agent_message_chunk", content: { type: "text", text } });
  const begun = [event(1, { kind: "session", session: "s-1", harness: "claude", resumed: false }), event(2, { kind: "prompt", text: "Build it", from: "orchestrator" })];

  /** Show the spec agent's conversation of events; returns its list once its first read has landed. */
  async function shown(events: AgentEvent[]) {
    const list = show(fakeApi([{ session_start: 1, events, answerable: true }]).api);
    await within(list).findByText("Build it");
    return list;
  }
  const pinned = () => screen.queryByRole("region", { name: "the spec agent's plan" });

  it("pins the plan of the turn under way above the conversation, each entry with its status", async () => {
    const list = await shown([...begun, plan(3, ["Read the spec", "completed"], ["Write the code", "in_progress"], ["Test it", "pending"])]);

    const entries = within(pinned() as HTMLElement).getAllByRole("listitem").map((li) => li.textContent);
    expect(entries).toEqual(["Read the spec completed", "Write the code in progress", "Test it pending"]);
    expect(within(list).queryByText("Read the spec")).not.toBeInTheDocument();
    expect(within(list).queryByText("Plan")).not.toBeInTheDocument();
  });

  it("replaces the plan in place with each later one", async () => {
    await shown([...begun, plan(3, ["Read the spec", "in_progress"]), said(4, "Reading."), plan(5, ["Read the spec", "completed"], ["Write the code", "pending"])]);

    expect(screen.getAllByRole("region", { name: "the spec agent's plan" })).toHaveLength(1);
    const entries = within(pinned() as HTMLElement).getAllByRole("listitem").map((li) => li.textContent);
    expect(entries).toEqual(["Read the spec completed", "Write the code pending"]);
  });

  it("shows a plan with no entries as empty", async () => {
    await shown([...begun, plan(3)]);

    expect(pinned()).toHaveTextContent("No entries");
  });

  /** A tool call of seq, completed. */
  const tool = (seq: number, title: string) => update(seq, { sessionUpdate: "tool_call", toolCallId: `t${seq}`, title, status: "completed" });

  it.each([
    ["its turn's end", event(7, { kind: "turn_end", stopReason: "end_turn" })],
    ["its agent's exit", event(7, { kind: "exited" })],
  ])("folds the plan where its last update came, collapsed, at %s", async (_, end) => {
    const list = await shown([...begun, plan(3, ["Read the spec", "in_progress"]), tool(4, "Read spec.md"), plan(5, ["Read the spec", "completed"]), said(6, "Read."), end]);

    expect(pinned()).not.toBeInTheDocument();
    const folded = within(list).getByText("Plan").closest("details") as HTMLElement;
    expect(folded).not.toHaveAttribute("open");
    expect(within(folded).getByRole("listitem")).toHaveTextContent("Read the spec completed");
    expect([...list.children].map((li) => li.className)).toEqual([
      "item session",
      "item prompt",
      "item tool",
      "item plan",
      "item text",
      `item ${end.kind}`,
    ]);
  });

  it("keeps what the agent says across a plan one item, pinned, replaced and folded", async () => {
    const turn = [...begun, said(3, "Which "), plan(4, ["Ask", "in_progress"]), said(5, "limit"), plan(6, ["Ask", "completed"]), said(7, "?")];
    const list = await shown([...turn, event(8, { kind: "turn_end", stopReason: "end_turn" })]);

    expect([...list.children].map((li) => li.textContent)).toEqual([
      "Started a session in claude",
      "octoflowBuild it",
      "Which limit?",
      "PlanAsk completed",
      "Done",
    ]);
  });

  it("pins none of a reopened session's replayed plans, each replayed turn keeping its last, and pins its next turn's", async () => {
    const replay = (seq: number, text: string) => update(seq, { sessionUpdate: "user_message_chunk", content: { type: "text", text } });
    const history = [
      event(1, { kind: "session", session: "s-1", harness: "claude", resumed: true }),
      replay(2, "Build it"),
      plan(3, ["First draft", "in_progress"]),
      plan(4, ["First draft", "completed"]),
      replay(5, "Go on"),
      plan(6, ["Second draft", "in_progress"]),
    ];
    const list = await shown(history);

    expect(pinned()).not.toBeInTheDocument();
    expect(within(list).getAllByText("Plan").map((summary) => summary.closest("details")?.textContent)).toEqual([
      "PlanFirst draft completed",
      "PlanSecond draft in progress",
    ]);

    cleanup();
    await shown([...history, event(7, { kind: "prompt", text: "Now test it", from: "human" }), plan(8, ["Test it", "pending"])]);
    expect(pinned()).toHaveTextContent("Test it pending");
  });

  it("leaves the plan in place, not pinned, once the run cannot go on though its turn never ended", async () => {
    const list = show(fakeApi([{ session_start: 1, events: [...begun, plan(3, ["Write the code", "in_progress"])], answerable: false }]).api);

    expect(await within(list).findByText("Plan")).toBeInTheDocument();
    expect(within(list).getByText("Plan").closest("details")).toHaveTextContent("Write the code in progress");
    expect(pinned()).not.toBeInTheDocument();
  });

  it("drops a plan's entries that have no text, and shows one with a status ACP does not know as pending", async () => {
    const entries = [null, { status: "completed" }, { content: { text: "x" }, status: "pending" }, { content: "Kept", status: "done" }];
    await shown([...begun, update(3, { sessionUpdate: "plan", entries })]);

    expect(within(pinned() as HTMLElement).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["Kept pending"]);
  });

  it("pins a later turn's plan anew, the earlier turn's staying folded", async () => {
    const list = await shown([
      ...begun,
      plan(3, ["First", "completed"]),
      event(4, { kind: "turn_end", stopReason: "end_turn" }),
      event(5, { kind: "prompt", text: "Go on", from: "human" }),
      plan(6, ["Second", "in_progress"]),
    ]);

    expect(within(list).getByText("Plan").closest("details")).toHaveTextContent("First completed");
    expect(pinned()).toHaveTextContent("Second in progress");
    expect(pinned()).not.toHaveTextContent("First");
  });

  it("ignores plan_update and plan_removed, and leaves the other updates as they were", async () => {
    const others = [
      ...begun,
      said(3, "Which "),
      update(4, { sessionUpdate: "plan_update", entries: [{ content: "Hidden", priority: "low", status: "pending" }] }),
      update(5, { sessionUpdate: "plan_removed" }),
      said(6, "limit?"),
      update(7, { sessionUpdate: "tool_call", toolCallId: "t1", title: "Read src/lib.rs", status: "completed" }),
    ];
    const list = await shown(others);

    expect(pinned()).not.toBeInTheDocument();
    expect(screen.queryByText("Hidden")).not.toBeInTheDocument();
    expect([...list.children].map((li) => li.textContent)).toEqual([
      "Started a session in claude",
      "octoflowBuild it",
      "Which limit?",
      "Read src/lib.rs completed",
    ]);
  });
});

describe("MessageBox", () => {
  /** Attachments with no chips, taking nothing. */
  const none: Attachments = {
    chips: [],
    refused: null,
    unsettled: false,
    paths: [],
    add: () => {},
    takePaste: () => false,
    edited: () => {},
    undo: () => null,
    remove: () => {},
    retry: () => {},
    clear: () => {},
  };

  /** The box with draft, sending or not; onSend's mock. */
  function box(draft: string, sending = false) {
    const onSend = vi.fn();
    render(
      <MessageBox role="spec" why="interview" draft={draft} sending={sending} attachments={none} onDraft={() => {}} onSend={onSend} />,
    );
    return { onSend, textarea: screen.getByLabelText("Message to the spec agent") };
  }

  // fireEvent returns false when the handler prevented the key's default, which for Enter in a textarea is the line.
  it("sends on Enter, as Send does, without adding a line", () => {
    const { onSend, textarea } = box("per client");

    expect(fireEvent.keyDown(textarea, { key: "Enter" })).toBe(false);

    expect(onSend).toHaveBeenCalledTimes(1);
  });

  // WebKit sends the Enter that ends a composition with isComposing false and keyCode 229 (../composition.ts).
  it.each([
    ["a blank draft", " \n ", false, {}, false],
    ["a message being sent", "per client", true, {}, false],
    ["a composition under way", "per client", false, { isComposing: true }, true],
    ["the key that ends a composition in WebKit", "per client", false, { keyCode: 229 }, true],
  ])("does not send on Enter with %s", (_, draft, sending, composition, composing) => {
    const { onSend, textarea } = box(draft, sending);

    const lined = fireEvent.keyDown(textarea, { key: "Enter", ...composition });

    expect(onSend).not.toHaveBeenCalled();
    // A composition's Enter is the input method's, which adds no line either.
    expect(lined).toBe(composing);
  });

  it("adds a line on Shift+Enter, and does not send", () => {
    const { onSend, textarea } = box("per client");

    expect(fireEvent.keyDown(textarea, { key: "Enter", shiftKey: true })).toBe(true);

    expect(onSend).not.toHaveBeenCalled();
  });

  it("says its keys", () => {
    const { textarea } = box("");

    expect(textarea).toHaveAccessibleDescription("Enter to send, Shift+Enter for a new line");
  });
});

describe("attachments in the conversation's message box", () => {
  /** A file named name of type, size bytes long as the box sees it. */
  function file(name: string, type: string, size?: number): File {
    const made = new File(["bytes"], name, { type });
    return size === undefined ? made : Object.defineProperty(made, "size", { value: size });
  }

  /** An Api whose agent waits on the human's message, with attach as given and messageAgent resolving, or rejecting
   * with an HttpError of refused. */
  function attachingApi(attach: (file: File) => Promise<string>, refused?: number) {
    const { api } = fakeApi([{ session_start: 1, events: session("interview"), answerable: true }]);
    const attached = vi.fn((_p: unknown, _r: string, _role: string, f: File) => attach(f));
    const messageAgent = vi.fn(async () => {
      if (refused) {
        throw new HttpError(refused, "the spec agent is not waiting");
      }
    });
    Object.assign(api, { attach: attached, messageAgent });
    return { api, attached, messageAgent };
  }

  const uploaded = async (f: File) => `/home/me/proj/.octoflow-ai/runs/${RUN}/attachments/1-${f.name}`;

  /** The box's chips, by their list. */
  const chips = () => within(screen.getByRole("list", { name: "Attached files" })).getAllByRole("listitem");

  it("adds a removable chip with name and size for a chosen, a dropped and a pasted image file", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    fireEvent.change(screen.getByLabelText("Files to attach"), { target: { files: [file("notes.txt", "text/plain")] } });
    const dropped = { dataTransfer: { types: ["Files"], files: [file("trace.log", "text/plain")] } };
    expect(fireEvent.drop(box.closest("form") as HTMLFormElement, dropped)).toBe(false);
    fireEvent.paste(box, { clipboardData: { files: [file("image.png", "image/png")] } });

    await waitFor(() => expect(chips()).toHaveLength(3));
    expect(chips().map((c) => c.querySelector(".name")?.textContent)).toEqual(["notes.txt", "trace.log", "image.png"]);
    expect(chips()[0]).toHaveTextContent("5 B");
    expect(attached).toHaveBeenCalledTimes(3);
    fireEvent.click(screen.getByRole("button", { name: "Remove trace.log" }));
    expect(chips().map((c) => c.querySelector(".name")?.textContent)).toEqual(["notes.txt", "image.png"]);
  });

  it("leaves a drag of text into the box to the textarea", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    const text = { dataTransfer: { types: ["text/plain"], files: [] } };

    expect(fireEvent.dragOver(box, text)).toBe(true);
    expect(fireEvent.drop(box, text)).toBe(true);

    expect(attached).not.toHaveBeenCalled();
    expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
  });

  // Tauri's own drop handler takes a file dropped on the window before the page sees it (wry): the box's drop needs
  // it off.
  it("lets the page take a file dropped on the app's window", () => {
    const main = tauriConf.app.windows.find((w) => w.label === "main");

    expect(main?.dragDropEnabled).toBe(false);
  });

  it("shows a thumbnail for an image only", async () => {
    const { api } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    fireEvent.change(screen.getByLabelText("Files to attach"), {
      target: { files: [file("shot.png", "image/png"), file("notes.txt", "text/plain")] },
    });

    await waitFor(() => expect(chips()[0]?.querySelector("img")?.getAttribute("src")).toMatch(/^data:image\/png/));
    expect(chips()[1]?.querySelector("img")).toBeNull();
    expect(box).toHaveValue("");
  });

  it("refuses a file over 10 MiB, or one taking the message past 25 MiB, before uploading it", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    await screen.findByLabelText("Message to the spec agent");
    const chooser = screen.getByLabelText("Files to attach");

    fireEvent.change(chooser, { target: { files: [file("empty.txt", "text/plain", 0)] } });
    expect(screen.getByRole("alert")).toHaveTextContent("empty.txt is empty.");
    fireEvent.change(chooser, { target: { files: [file("huge.bin", "", 10 * 1024 * 1024 + 1)] } });
    expect(screen.getByRole("alert")).toHaveTextContent("huge.bin is 10.0 MiB, over the 10.0 MiB a file may be.");
    const most = 10 * 1024 * 1024;
    fireEvent.change(chooser, { target: { files: [file("a.bin", "", most), file("b.bin", "", most), file("c.bin", "", most)] } });

    expect(screen.getByRole("alert")).toHaveTextContent("c.bin would take the message's files past the 25.0 MiB");
    expect(attached.mock.calls.map((call) => call[3].name)).toEqual(["a.bin", "b.bin"]);
  });

  it("shows a failed upload with why and Retry, and keeps Send disabled until it is uploaded", async () => {
    let tries = 0;
    const { api } = attachingApi(async (f) => {
      if (tries++ === 0) {
        throw new Error("the run is not running");
      }
      return uploaded(f);
    });
    show(api);
    await screen.findByLabelText("Message to the spec agent");

    fireEvent.change(screen.getByLabelText("Files to attach"), { target: { files: [file("notes.txt", "text/plain")] } });

    expect(await screen.findByText(/failed: the run is not running/)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());
    expect(screen.queryByRole("button", { name: "Retry" })).toBeNull();
  });

  it("keeps Send disabled while a file uploads, and sends a blank text with its file once it is up", async () => {
    let finish: (path: string) => void = () => {};
    const { api, messageAgent } = attachingApi(() => new Promise((resolve) => (finish = resolve)));
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    fireEvent.change(screen.getByLabelText("Files to attach"), { target: { files: [file("notes.txt", "text/plain")] } });
    expect(screen.getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.keyDown(box, { key: "Enter" });
    expect(messageAgent).not.toHaveBeenCalled();
    await act(async () => finish("/runs/r/attachments/1-notes.txt"));
    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(messageAgent).toHaveBeenCalledWith(PROJECT, RUN, "spec", "", ["/runs/r/attachments/1-notes.txt"]);
    await waitFor(() => expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull());
  });

  it("keeps the text and the chips when the send is refused with 409", async () => {
    const { api, messageAgent } = attachingApi(uploaded, 409);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    fireEvent.change(box, { target: { value: "see the log" } });
    fireEvent.change(screen.getByLabelText("Files to attach"), { target: { files: [file("trace.log", "text/plain")] } });
    await waitFor(() => expect(screen.getByRole("button", { name: "Send" })).toBeEnabled());

    fireEvent.click(screen.getByRole("button", { name: "Send" }));

    expect(await screen.findByRole("alert")).toHaveTextContent("the spec agent is not waiting");
    expect(messageAgent).toHaveBeenCalledWith(PROJECT, RUN, "spec", "see the log", [
      `/home/me/proj/.octoflow-ai/runs/${RUN}/attachments/1-trace.log`,
    ]);
    expect(box).toHaveValue("see the log");
    expect(chips()).toHaveLength(1);
  });

  it("shows a sent message's attached files by their names, not their paths", async () => {
    const dir = `/home/me/proj/.octoflow-ai/runs/${RUN}/attachments`;
    const sent = [
      event(12, { kind: "prompt", text: `see these\n\nAttached files:\n- ${dir}/1-shot.png\n- ${dir}/2-trace.log`, from: "human" }),
    ];
    const { api } = fakeApi([{ session_start: 1, events: [...session("interview"), ...sent], answerable: true }]);
    const list = show(api);

    expect(await within(list).findByText("see these")).toBeInTheDocument();
    const names = within(list).getByRole("list", { name: "Files you attached" });
    expect(within(names).getAllByRole("listitem").map((li) => li.textContent)).toEqual(["shot.png", "trace.log"]);
    expect(within(list).queryByText(/Attached files:/)).toBeNull();
  });

  /** Paste text into box, the selection [start, end) of its text; returns whether the paste kept its default, putting
   * the text in the box. */
  function paste(box: HTMLElement, text: string, start: number, end = start): boolean {
    (box as HTMLTextAreaElement).setSelectionRange(start, end);
    return fireEvent.paste(box, { clipboardData: { files: [], getData: (type: string) => (type === "text/plain" ? text : "") } });
  }

  // 8 KiB is of the text's UTF-8, the size of the file it becomes: 4096 "é" are 8192 bytes.
  it.each([
    ["ASCII", "x".repeat(8 * 1024)],
    ["two-byte characters", "é".repeat(4 * 1024)],
  ])("takes a text paste of 8 KiB in %s as the file pasted-1.txt, in place of text in the box", async (_, text) => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    expect(paste(box, text, 0)).toBe(false);

    await waitFor(() => expect(chips()).toHaveLength(1));
    expect(chips()[0]).toHaveTextContent("pasted-1.txt");
    expect(chips()[0]).toHaveTextContent("8.0 KiB");
    const sent = attached.mock.calls[0]?.[3] as File;
    expect(sent.name).toBe("pasted-1.txt");
    expect(await sent.text()).toBe(text);
    expect(box).toHaveValue("");
  });

  it("leaves a text paste of 8 KiB − 1 to the box", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    expect(paste(box, "x".repeat(8 * 1024 - 1), 0)).toBe(true);

    expect(attached).not.toHaveBeenCalled();
    expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
  });

  it("numbers the long pastes of a message", async () => {
    const { api } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    paste(box, "x".repeat(8 * 1024), 0);
    paste(box, "y".repeat(8 * 1024), 0);

    await waitFor(() => expect(chips().map((c) => c.querySelector(".name")?.textContent)).toEqual(["pasted-1.txt", "pasted-2.txt"]));
  });

  it("puts a long paste back where it was pasted on Undo, over the selection it was pasted on, with the caret after it", async () => {
    const { api } = attachingApi(uploaded);
    show(api);
    const box = (await screen.findByLabelText("Message to the spec agent")) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "see THIS log" } });
    const log = "x".repeat(8 * 1024);
    paste(box, log, 4, 8);
    await waitFor(() => expect(chips()).toHaveLength(1));

    fireEvent.click(screen.getByRole("button", { name: "Undo pasted-1.txt" }));

    expect(box).toHaveValue(`see ${log} log`);
    expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
    expect(box).toHaveFocus();
    expect([box.selectionStart, box.selectionEnd]).toEqual([4 + log.length, 4 + log.length]);
  });

  it("takes a long paste's line ends as the box would hold them, LF only, so Undo leaves the caret after the text", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = (await screen.findByLabelText("Message to the spec agent")) as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "see  here" } });
    const lines = "a line of the log\r\n".repeat(500);
    paste(box, lines, 4);
    await waitFor(() => expect(chips()).toHaveLength(1));
    const log = lines.replaceAll("\r\n", "\n");
    expect(await (attached.mock.calls[0]?.[3] as File).text()).toBe(log);

    fireEvent.click(screen.getByRole("button", { name: "Undo pasted-1.txt" }));

    expect(box).toHaveValue(`see ${log} here`);
    expect([box.selectionStart, box.selectionEnd]).toEqual([4 + log.length, 4 + log.length]);
  });

  it("refuses a long paste over 10 MiB as a file is, with why, and leaves it out of the box", async () => {
    const { api, attached } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");

    expect(paste(box, "x".repeat(10 * 1024 * 1024 + 1), 0)).toBe(false);

    expect(screen.getByRole("alert")).toHaveTextContent("pasted-1.txt is 10.0 MiB, over the 10.0 MiB a file may be.");
    expect(attached).not.toHaveBeenCalled();
    expect(screen.queryByRole("list", { name: "Attached files" })).toBeNull();
    expect(box).toHaveValue("");
  });

  it("offers Undo on a long paste only until the next edit", async () => {
    const { api } = attachingApi(uploaded);
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    paste(box, "x".repeat(8 * 1024), 0);
    await waitFor(() => expect(chips()).toHaveLength(1));
    expect(screen.getByRole("button", { name: "Undo pasted-1.txt" })).toBeInTheDocument();

    fireEvent.change(box, { target: { value: "see the log" } });

    expect(screen.queryByRole("button", { name: "Undo pasted-1.txt" })).toBeNull();
    expect(chips()).toHaveLength(1);
  });

  it("ends a long paste's Undo once ArrowUp or ArrowDown recalls another message into the box", async () => {
    const events = [
      ...session(null),
      event(11, { kind: "waiting", why: "interview" }),
      event(12, { kind: "prompt", text: "first", from: "human" }),
      event(13, { kind: "waiting", why: "interview" }),
      event(14, { kind: "prompt", text: "please check the build log", from: "human" }),
      event(15, { kind: "waiting", why: "interview" }),
    ];
    const { api } = fakeApi([{ session_start: 1, events, answerable: true }]);
    Object.assign(api, { attach: vi.fn((_p: unknown, _r: string, _role: string, f: File) => uploaded(f)) });
    show(api);
    const box = await screen.findByLabelText("Message to the spec agent");
    fireEvent.keyDown(box, { key: "ArrowUp" });
    expect(box).toHaveValue("please check the build log");
    paste(box, "x".repeat(8 * 1024), 17, 22);
    await waitFor(() => expect(chips()).toHaveLength(1));
    expect(screen.getByRole("button", { name: "Undo pasted-1.txt" })).toBeInTheDocument();

    fireEvent.keyDown(box, { key: "ArrowUp" });

    // The paste's offsets were into the message recalled before; Undo would splice them into "first".
    expect(box).toHaveValue("first");
    expect(screen.queryByRole("button", { name: "Undo pasted-1.txt" })).toBeNull();
    expect(chips()).toHaveLength(1);
  });
});
