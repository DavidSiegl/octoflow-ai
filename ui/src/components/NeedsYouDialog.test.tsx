// The needs-you dialog on its own, given its asks; App.test opens it from the run stream.
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type Api, HttpError, type RunRecord } from "../api";
import type { Ask, PlacedAsk } from "../runs";
import { NeedsYouDialog } from "./NeedsYouDialog";

const PROJECT = { cwd: "/home/me/proj" };
const RECORD = { id: "20261024-140000-c0ffee", key: "c0ffee", task: "add rate limiting", health: "running" } as RunRecord;
const PERMISSION: Ask = {
  record: RECORD,
  role: "build",
  id: "build permission 1",
  kind: "permission",
  request: 1,
  title: "cargo test",
  options: [
    { optionId: "allow", name: "Allow", kind: "allow_once" },
    { optionId: "reject", name: "Reject", kind: "reject_once" },
  ],
};
const MESSAGE: Ask = { record: RECORD, role: "build", id: "build waits", kind: "message", why: "idle", said: null, saidCut: false };

/** An Api whose answerPermission and messageAgent resolve, or reject with refused, once released resolves; at once
 * without it. */
function fakeApi(refused?: Error, released: Promise<void> = Promise.resolve()) {
  const settle = vi.fn(async () => {
    await released;
    if (refused) {
      throw refused;
    }
  });
  return { answerPermission: settle, messageAgent: settle } as unknown as Api;
}

const GONE = new HttpError(409, "the agent does not wait");

/** Render the dialog over api, asked ask alone, onOpenRun called by Open run; returns the dialog. */
function show(api: Api, ask: Ask, onOpenRun: (placed: PlacedAsk) => void = () => {}): HTMLElement {
  const placed: PlacedAsk = { ask, project: PROJECT, tab: "tab-1", inView: false };
  render(<NeedsYouDialog api={api} asks={[placed]} onOpenRun={onOpenRun} />);
  return screen.getByRole("dialog", { name: "Run c0ffee needs you" });
}

/** Drop the focus to the page, as a webview does when the button holding it becomes disabled. jsdom keeps the focus
 * there, and does nothing on blur() of a disabled element, so this focuses a button it then takes out of the page. */
function dropFocus() {
  const elsewhere = document.body.appendChild(document.createElement("button"));
  act(() => elsewhere.focus());
  elsewhere.remove();
  expect(document.activeElement).toBe(document.body);
}

describe("NeedsYouDialog", () => {
  it("moves the focus to Later once a permission's option is taken", async () => {
    const dialog = show(fakeApi(), PERMISSION);
    const allow = within(dialog).getByRole("button", { name: "Allow" });
    allow.focus();
    fireEvent.click(allow);
    expect(await within(dialog).findByText("The build agent has your answer: Allow.")).toHaveAttribute("role", "status");
    expect(within(dialog).queryByRole("button", { name: "Allow" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("moves the focus to Later once the agent no longer waits for the answer", async () => {
    const dialog = show(fakeApi(GONE), PERMISSION);
    const reject = within(dialog).getByRole("button", { name: "Reject" });
    reject.focus();
    fireEvent.click(reject);
    expect(await within(dialog).findByText("The build agent no longer waits for this answer.")).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: "Reject" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("leaves the focus where the user put it while the answer went", async () => {
    let release = () => {};
    const dialog = show(fakeApi(undefined, new Promise((resolve) => (release = resolve))), PERMISSION);
    const allow = within(dialog).getByRole("button", { name: "Allow" });
    allow.focus();
    fireEvent.click(allow);
    const openRun = within(dialog).getByRole("button", { name: "Open run" });
    openRun.focus();
    await act(async () => release());
    expect(within(dialog).getByText("The build agent has your answer: Allow.")).toBeInTheDocument();
    expect(openRun).toHaveFocus();
  });

  it("says in a sentence that the agent has the message sent, and moves the focus to Later", async () => {
    const dialog = show(fakeApi(), MESSAGE);
    const box = within(dialog).getByLabelText("Message to the build agent");
    expect(box).toHaveFocus();
    fireEvent.change(box, { target: { value: "Go on with the tests" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText("The build agent has your message.")).toHaveAttribute("role", "status");
    expect(within(dialog).queryByRole("textbox")).toBeNull();
    expect(within(dialog).queryByText("The build agent")).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("says the agent no longer waits for a message when the server says so", async () => {
    const dialog = show(fakeApi(GONE), MESSAGE);
    fireEvent.change(within(dialog).getByLabelText("Message to the build agent"), { target: { value: "Go on" } });
    fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
    expect(await within(dialog).findByText("The build agent no longer waits for a message.")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("keeps the options, enabled, says why the answer was refused, and leaves the focus at the message", async () => {
    let release = () => {};
    const dialog = show(fakeApi(new Error("the server is gone"), new Promise((resolve) => (release = resolve))), PERMISSION);
    const allow = within(dialog).getByRole("button", { name: "Allow" });
    act(() => allow.focus());
    fireEvent.click(allow);
    expect(allow).toBeDisabled();
    dropFocus();
    await act(async () => release());
    const failure = await within(dialog).findByRole("alert");
    expect(failure).toHaveTextContent("the server is gone");
    expect(failure).toHaveFocus();
    expect(allow).toBeEnabled();
  });

  it("keeps the message, says why sending it was refused, and leaves the focus at the message", async () => {
    let release = () => {};
    const dialog = show(fakeApi(new Error("the server is gone"), new Promise((resolve) => (release = resolve))), MESSAGE);
    fireEvent.change(within(dialog).getByLabelText("Message to the build agent"), { target: { value: "Go on" } });
    const send = within(dialog).getByRole("button", { name: "Send" });
    act(() => send.focus());
    fireEvent.click(send);
    expect(send).toBeDisabled();
    dropFocus();
    await act(async () => release());
    const failure = await within(dialog).findByRole("alert");
    expect(failure).toHaveTextContent("the server is gone");
    expect(failure).toHaveFocus();
    expect(within(dialog).getByLabelText("Message to the build agent")).toHaveValue("Go on");
  });

  it("leaves the focus where the user put it while an answer that is refused went", async () => {
    let release = () => {};
    const dialog = show(fakeApi(new Error("the server is gone"), new Promise((resolve) => (release = resolve))), PERMISSION);
    const allow = within(dialog).getByRole("button", { name: "Allow" });
    act(() => allow.focus());
    fireEvent.click(allow);
    const openRun = within(dialog).getByRole("button", { name: "Open run" });
    act(() => openRun.focus());
    await act(async () => release());
    expect(await within(dialog).findByRole("alert")).toHaveTextContent("the server is gone");
    expect(openRun).toHaveFocus();
  });

  it("drops a refused answer once it shows another ask, so falling back to the ask shows it unanswered and says nothing", async () => {
    const api = { answerPermission: vi.fn(async () => Promise.reject(new Error("the server is gone"))), messageAgent: vi.fn(async () => {}) };
    const refused: PlacedAsk = { ask: PERMISSION, project: PROJECT, tab: "tab-1", inView: false };
    const next: PlacedAsk = { ask: MESSAGE, project: PROJECT, tab: "tab-2", inView: false };
    const dialogFor = (asks: PlacedAsk[]) => <NeedsYouDialog api={api as unknown as Api} asks={asks} onOpenRun={() => {}} />;
    const { rerender } = render(dialogFor([refused]));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Allow" }));
    expect(await within(screen.getByRole("dialog")).findByRole("alert")).toHaveTextContent("the server is gone");
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Later" }));
    expect(screen.queryByRole("dialog")).toBeNull();

    rerender(dialogFor([refused, next]));
    const box = within(screen.getByRole("dialog")).getByLabelText("Message to the build agent");
    fireEvent.change(box, { target: { value: "Go on" } });
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Send" }));
    expect(await within(screen.getByRole("dialog")).findByText("The build agent has your message.")).toBeInTheDocument();

    rerender(dialogFor([refused]));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("button", { name: "Allow" })).toBeEnabled();
    expect(within(dialog).queryByRole("alert")).toBeNull();
  });

  it("drops a refusal that comes while another ask is shown, so falling back to its ask shows it unanswered", async () => {
    let release = () => {};
    const released = new Promise<void>((resolve) => (release = resolve));
    const api = { answerPermission: vi.fn(async () => released.then(() => Promise.reject(new Error("the server is gone")))) };
    const refused: PlacedAsk = { ask: PERMISSION, project: PROJECT, tab: "tab-1", inView: false };
    const next: PlacedAsk = { ask: MESSAGE, project: PROJECT, tab: "tab-2", inView: false };
    const dialogFor = (asks: PlacedAsk[]) => <NeedsYouDialog api={api as unknown as Api} asks={asks} onOpenRun={() => {}} />;
    const { rerender } = render(dialogFor([refused]));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Allow" }));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Later" }));
    rerender(dialogFor([refused, next]));
    expect(within(screen.getByRole("dialog")).getByLabelText("Message to the build agent")).toBeInTheDocument();
    await act(async () => release());

    rerender(dialogFor([refused]));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByRole("button", { name: "Allow" })).toBeEnabled();
    expect(within(dialog).queryByRole("alert")).toBeNull();
  });

  it.each([
    ["taken", undefined, "The build agent has your message."],
    ["refused", new Error("the server is gone"), "the server is gone"],
  ])("leaves a later ask with the id of one gone unanswered when the reply to the one gone comes %s", async (_, refused, said) => {
    let release = () => {};
    const api = fakeApi(refused, new Promise((resolve) => (release = resolve)));
    const gone: PlacedAsk = { ask: MESSAGE, project: PROJECT, tab: "tab-1", inView: false };
    const later: PlacedAsk = { ...gone, ask: { ...MESSAGE, said: "And now?" } };
    const dialogFor = (asks: PlacedAsk[]) => <NeedsYouDialog api={api} asks={asks} onOpenRun={() => {}} />;
    const { rerender } = render(dialogFor([gone]));
    fireEvent.change(within(screen.getByRole("dialog")).getByLabelText("Message to the build agent"), { target: { value: "Go on" } });
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Send" }));
    rerender(dialogFor([]));
    rerender(dialogFor([later]));
    fireEvent.change(within(screen.getByRole("dialog")).getByLabelText("Message to the build agent"), { target: { value: "Stop" } });
    await act(async () => release());

    const dialog = screen.getByRole("dialog");
    expect(within(dialog).queryByText(said)).toBeNull();
    expect(within(dialog).queryByRole("alert")).toBeNull();
    expect(within(dialog).getByLabelText("Message to the build agent")).toHaveValue("Stop");
    expect(within(dialog).getByRole("button", { name: "Send" })).toBeEnabled();
  });

  it("keeps a refusal on screen while its ask stays shown, as other asks come", async () => {
    const refused: PlacedAsk = { ask: PERMISSION, project: PROJECT, tab: "tab-1", inView: false };
    const next: PlacedAsk = { ask: MESSAGE, project: PROJECT, tab: "tab-2", inView: false };
    const api = fakeApi(new Error("the server is gone"));
    const dialogFor = (asks: PlacedAsk[]) => <NeedsYouDialog api={api} asks={asks} onOpenRun={() => {}} />;
    const { rerender } = render(dialogFor([refused]));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Allow" }));
    expect(await within(screen.getByRole("dialog")).findByRole("alert")).toHaveTextContent("the server is gone");

    rerender(dialogFor([refused, next]));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("1 of 2")).toBeInTheDocument();
    expect(within(dialog).getByRole("alert")).toHaveTextContent("the server is gone");
  });

  it("shows what the agent last said as Markdown above the message box", () => {
    const dialog = show(fakeApi(), { ...MESSAGE, said: "Which **one** do you want?" });
    const said = within(dialog).getByRole("region", { name: "The agent's message" });
    expect(within(said).getByText("one").tagName).toBe("STRONG");
    expect(said.compareDocumentPosition(within(dialog).getByRole("textbox")) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(within(dialog).queryByRole("button", { name: "Read in run" })).toBeNull();
    expect(within(dialog).queryByText(/Shortened/)).toBeNull();
  });

  it("starts a cut message with an ellipsis and offers to read it in the run", () => {
    const onOpenRun = vi.fn();
    const dialog = show(fakeApi(), { ...MESSAGE, said: "the end of it", saidCut: true }, onOpenRun);
    expect(within(dialog).getByRole("region", { name: "The agent's message" })).toHaveTextContent("…the end of it");
    expect(within(dialog).getByText(/Shortened. Read the whole message in the run./)).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Read in run" }));
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[0].ask).toMatchObject({ id: "build waits" });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("shows no box for a wait the agent said nothing before", () => {
    const dialog = show(fakeApi(), MESSAGE);
    expect(within(dialog).queryByRole("region")).toBeNull();
    expect(within(dialog).getByRole("textbox")).toBeInTheDocument();
  });

  describe("a message typed for an ask, kept on this computer", () => {
    const placed: PlacedAsk = { ask: MESSAGE, project: PROJECT, tab: "tab-1", inView: false };
    const typeIn = (dialog: HTMLElement, text: string) =>
      fireEvent.change(within(dialog).getByLabelText("Message to the build agent"), { target: { value: text } });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    it("comes back as the dialog mounts again, as after a restart", () => {
      typeIn(show(fakeApi(), MESSAGE), "Go on");
      cleanup();

      expect(within(show(fakeApi(), MESSAGE)).getByLabelText("Message to the build agent")).toHaveValue("Go on");
    });

    it("is forgotten once sent", async () => {
      const dialog = show(fakeApi(), MESSAGE);
      typeIn(dialog, "Go on");
      fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
      await within(dialog).findByText("The build agent has your message.");
      cleanup();

      expect(within(show(fakeApi(), MESSAGE)).getByLabelText("Message to the build agent")).toHaveValue("");
      expect(localStorage.length).toBe(0);
    });

    it("is kept when sending it is refused", async () => {
      const dialog = show(fakeApi(new Error("the server is gone")), MESSAGE);
      typeIn(dialog, "Go on");
      fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
      await within(dialog).findByRole("alert");
      cleanup();

      expect(within(show(fakeApi(), MESSAGE)).getByLabelText("Message to the build agent")).toHaveValue("Go on");
    });

    it("is forgotten once its ask leaves the asks, the one restored too, and not before the asks arrive", () => {
      typeIn(show(fakeApi(), MESSAGE), "Go on");
      cleanup();
      const { rerender } = render(<NeedsYouDialog api={fakeApi()} asks={[]} onOpenRun={() => {}} />);
      rerender(<NeedsYouDialog api={fakeApi()} asks={[placed]} onOpenRun={() => {}} />);
      expect(screen.getByLabelText("Message to the build agent")).toHaveValue("Go on");

      rerender(<NeedsYouDialog api={fakeApi()} asks={[]} onOpenRun={() => {}} />);

      expect(localStorage.length).toBe(0);
      rerender(<NeedsYouDialog api={fakeApi()} asks={[placed]} onOpenRun={() => {}} />);
      expect(screen.getByLabelText("Message to the build agent")).toHaveValue("");
    });

    it("is forgotten once its ask leaves the asks though the dialog never showed it, as one answered in its agent's tab", () => {
      typeIn(show(fakeApi(), MESSAGE), "Go on");
      cleanup();
      const inView = { ...placed, inView: true };
      const { rerender } = render(<NeedsYouDialog api={fakeApi()} asks={[inView]} onOpenRun={() => {}} />);
      expect(screen.queryByRole("dialog")).toBeNull();

      rerender(<NeedsYouDialog api={fakeApi()} asks={[]} onOpenRun={() => {}} />);

      expect(localStorage.length).toBe(0);
    });

    it("stays in the box, and is sent as ever, where storage cannot be written", async () => {
      vi.spyOn(console, "warn").mockImplementation(() => {});
      vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
        throw new Error("QuotaExceededError");
      });
      const api = fakeApi();
      const dialog = show(api, MESSAGE);

      typeIn(dialog, "Go on");

      expect(within(dialog).getByLabelText("Message to the build agent")).toHaveValue("Go on");
      fireEvent.click(within(dialog).getByRole("button", { name: "Send" }));
      expect(api.messageAgent).toHaveBeenCalledWith(PROJECT, RECORD.id, "build", "Go on", []);
      expect(await within(dialog).findByText("The build agent has your message.")).toBeInTheDocument();
    });
  });
});

describe("attachments in the needs-you dialog's message box", () => {
  const REVIEW: Ask = { ...MESSAGE, role: "review", id: "review waits" };
  const placed = (ask: Ask): PlacedAsk => ({ ask, project: PROJECT, tab: `tab-${ask.id}`, inView: false });

  /** An Api whose attach answers upload's path, or rejects with its error, and whose messageAgent resolves. */
  function attachingApi(upload: (file: File) => Promise<string> = async (f) => `/runs/r/attachments/1-${f.name}`) {
    const attach = vi.fn((_p: unknown, _r: string, _role: string, f: File) => upload(f));
    const messageAgent = vi.fn(async () => {});
    return { api: { attach, messageAgent, answerPermission: vi.fn() } as unknown as Api, attach, messageAgent };
  }

  const file = (name: string, size?: number) => {
    const made = new File(["bytes"], name, { type: "text/plain" });
    return size === undefined ? made : Object.defineProperty(made, "size", { value: size });
  };
  const choose = (dialog: HTMLElement, ...files: File[]) =>
    fireEvent.change(within(dialog).getByLabelText("Files to attach"), { target: { files } });
  /** The names on the dialog's chips, none without a list of them. */
  const names = (dialog: HTMLElement) =>
    within(dialog)
      .queryAllByRole("listitem")
      .map((c) => c.querySelector(".name")?.textContent);

  it("sends a message with the files attached to it, uploaded to the ask's run and role", async () => {
    const { api, attach, messageAgent } = attachingApi();
    const dialog = show(api, MESSAGE);

    choose(dialog, file("trace.log"));
    const send = within(dialog).getByRole("button", { name: "Send" });
    await waitFor(() => expect(send).toBeEnabled());
    fireEvent.click(send);

    expect(attach).toHaveBeenCalledWith(PROJECT, RECORD.id, "build", expect.any(File));
    expect(messageAgent).toHaveBeenCalledWith(PROJECT, RECORD.id, "build", "", ["/runs/r/attachments/1-trace.log"]);
    expect(await within(dialog).findByText("The build agent has your message.")).toBeInTheDocument();
  });

  it("refuses a file over the limit before uploading it, and shows a failed upload with Retry, keeping Send disabled", async () => {
    let tries = 0;
    const { api, attach } = attachingApi(async (f) => {
      if (tries++ === 0) {
        throw new Error("the run is not running");
      }
      return `/runs/r/attachments/1-${f.name}`;
    });
    const dialog = show(api, MESSAGE);

    choose(dialog, file("huge.bin", 10 * 1024 * 1024 + 1));
    expect(within(dialog).getByRole("alert")).toHaveTextContent("huge.bin is 10.0 MiB, over the 10.0 MiB a file may be.");
    expect(attach).not.toHaveBeenCalled();
    choose(dialog, file("notes.txt"));

    expect(await within(dialog).findByText(/failed: the run is not running/)).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Send" })).toBeDisabled();
    fireEvent.click(within(dialog).getByRole("button", { name: "Retry" }));
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Send" })).toBeEnabled());
  });

  it("keeps an ask's text and files while another ask is shown, and drops them once the ask goes", async () => {
    const { api } = attachingApi();
    const dialogFor = (asks: Ask[]) => <NeedsYouDialog api={api} asks={asks.map(placed)} onOpenRun={() => {}} />;
    const { rerender } = render(dialogFor([MESSAGE]));
    const first = screen.getByRole("dialog");
    fireEvent.change(within(first).getByLabelText("Message to the build agent"), { target: { value: "see the log" } });
    choose(first, file("trace.log"));
    await waitFor(() => expect(within(first).getByRole("button", { name: "Send" })).toBeEnabled());
    fireEvent.click(within(first).getByRole("button", { name: "Later" }));

    rerender(dialogFor([MESSAGE, REVIEW]));
    const second = screen.getByRole("dialog");
    expect(within(second).getByText("2 of 2")).toBeInTheDocument();
    expect(within(second).getByLabelText("Message to the review agent")).toHaveValue("");
    expect(names(second)).toEqual([]);
    choose(second, file("diff.patch"));
    await waitFor(() => expect(names(second)).toEqual(["diff.patch"]));

    rerender(dialogFor([MESSAGE]));
    const back = screen.getByRole("dialog");
    expect(within(back).getByLabelText("Message to the build agent")).toHaveValue("see the log");
    expect(names(back)).toEqual(["trace.log"]);

    rerender(dialogFor([]));
    rerender(dialogFor([MESSAGE]));
    const again = screen.getByRole("dialog");
    expect(within(again).getByLabelText("Message to the build agent")).toHaveValue("");
    expect(names(again)).toEqual([]);
  });

  it("takes a text paste of 8 KiB as the file pasted-1.txt, leaves one of 8 KiB − 1 to the box, and puts it back on Undo", async () => {
    const { api, attach } = attachingApi();
    const dialog = show(api, MESSAGE);
    const box = within(dialog).getByLabelText("Message to the build agent") as HTMLTextAreaElement;
    fireEvent.change(box, { target: { value: "see  here" } });
    const pasteAt = (text: string, at: number) => {
      box.setSelectionRange(at, at);
      return fireEvent.paste(box, { clipboardData: { files: [], getData: () => text } });
    };

    expect(pasteAt("x".repeat(8 * 1024 - 1), 4)).toBe(true);
    expect(attach).not.toHaveBeenCalled();
    const log = "x".repeat(8 * 1024);
    expect(pasteAt(log, 4)).toBe(false);
    await waitFor(() => expect(names(dialog)).toEqual(["pasted-1.txt"]));
    fireEvent.click(within(dialog).getByRole("button", { name: "Undo pasted-1.txt" }));

    expect(box).toHaveValue(`see ${log} here`);
    expect(names(dialog)).toEqual([]);
    expect([box.selectionStart, box.selectionEnd]).toEqual([4 + log.length, 4 + log.length]);
  });
});
