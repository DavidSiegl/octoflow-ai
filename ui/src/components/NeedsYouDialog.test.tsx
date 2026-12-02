// The needs-you dialog on its own, given its asks; App.test opens it from the run stream.
import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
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
const MESSAGE: Ask = { record: RECORD, role: "build", id: "build waits", kind: "message", why: "idle" };

/** An Api whose answerPermission and messageAgent resolve, or reject with refused. */
function fakeApi(refused?: Error) {
  const settle = vi.fn(async () => {
    if (refused) {
      throw refused;
    }
  });
  return { answerPermission: settle, messageAgent: settle } as unknown as Api;
}

/** Render the dialog over api, asked ask alone; returns the dialog. */
function show(api: Api, ask: Ask): HTMLElement {
  const placed: PlacedAsk = { ask, project: PROJECT, tab: "tab-1", inView: false };
  render(<NeedsYouDialog api={api} asks={[placed]} onOpenRun={() => {}} />);
  return screen.getByRole("dialog", { name: "Run c0ffee needs you" });
}

describe("NeedsYouDialog", () => {
  it("moves the focus to Later once a permission's option is taken", async () => {
    const dialog = show(fakeApi(), PERMISSION);
    const allow = within(dialog).getByRole("button", { name: "Allow" });
    allow.focus();
    fireEvent.click(allow);
    expect(await within(dialog).findByText("Answered: Allow.")).toHaveAttribute("role", "status");
    expect(within(dialog).queryByRole("button", { name: "Allow" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });

  it("moves the focus to Later once another answer came first", async () => {
    const dialog = show(fakeApi(new HttpError(409, "the request was answered")), PERMISSION);
    const reject = within(dialog).getByRole("button", { name: "Reject" });
    reject.focus();
    fireEvent.click(reject);
    expect(await within(dialog).findByText("Already answered.")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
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

  it("keeps the options, and Later the focus, when the answer is refused", async () => {
    const dialog = show(fakeApi(new Error("the server is gone")), PERMISSION);
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
    fireEvent.click(within(dialog).getByRole("button", { name: "Allow" }));
    expect(await within(dialog).findByText("the server is gone")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Allow" })).toBeEnabled();
    expect(within(dialog).getByRole("button", { name: "Later" })).toHaveFocus();
  });
});
