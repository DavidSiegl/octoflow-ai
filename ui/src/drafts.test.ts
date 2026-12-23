import { afterEach, describe, expect, it, vi } from "vitest";
import { type DraftBox, keepDraft, keptDraft } from "./drafts";

const PROJECT = { cwd: "/home/me/proj" };
const MESSAGE: DraftBox = { kind: "message", project: PROJECT, run: "20261216-120000-c0ffee", role: "spec", start: 1 };
const ANSWER: DraftBox = { kind: "answer", ask: "/home/me/proj\n20261216-120000-c0ffee/spec/message idle" };
const TASK: DraftBox = { kind: "task", project: PROJECT };

afterEach(() => {
  vi.restoreAllMocks();
});

describe("drafts", () => {
  it.each([
    ["a message box's", MESSAGE],
    ["the needs-you dialog's", ANSWER],
    ["New run's task", TASK],
  ])("keeps %s draft, and forgets it when kept blank", (_, box) => {
    keepDraft(box, "per client\n");
    expect(keptDraft(box)).toBe("per client\n");

    keepDraft(box, " \n");
    expect(keptDraft(box)).toBe("");
    expect(localStorage.length).toBe(0);
  });

  it("keeps each box's draft apart from the others'", () => {
    keepDraft(MESSAGE, "the message");
    keepDraft({ ...MESSAGE, role: "build" }, "the build's");
    keepDraft({ ...MESSAGE, project: { cwd: "/home/me/other" } }, "the other project's");
    keepDraft(TASK, "the task");
    keepDraft(ANSWER, "the answer");

    expect(keptDraft(MESSAGE)).toBe("the message");
    expect(keptDraft({ ...MESSAGE, role: "build" })).toBe("the build's");
    expect(keptDraft({ ...MESSAGE, project: { cwd: "/home/me/other" } })).toBe("the other project's");
    expect(keptDraft(TASK)).toBe("the task");
    expect(keptDraft(ANSWER)).toBe("the answer");
    expect(keptDraft({ kind: "task", project: { cwd: "/home/me/other" } })).toBe("");
  });

  it("finds a project's drafts whether its path ends in a slash or not", () => {
    keepDraft(TASK, "the task");

    expect(keptDraft({ kind: "task", project: { cwd: "/home/me/proj/" } })).toBe("the task");
  });

  it("drops a message box's draft typed in another of the role's sessions as it is read", () => {
    keepDraft(MESSAGE, "per client");

    expect(keptDraft({ ...MESSAGE, start: 12 })).toBe("");
    expect(localStorage.length).toBe(0);
    expect(keptDraft(MESSAGE)).toBe("");
  });

  it("reads nothing from a store that holds something else under a draft's key", () => {
    keepDraft(TASK, "the task");
    const key = localStorage.key(0) as string;
    localStorage.setItem(key, "not json");

    expect(keptDraft(TASK)).toBe("");
  });

  it("keeps a draft for the window alone, and says why on the console only, where storage cannot be read or written", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("SecurityError");
    });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });

    expect(() => keepDraft(TASK, "the task")).not.toThrow();
    expect(keptDraft(TASK)).toBe("the task");
    expect(warn).toHaveBeenCalledTimes(1);
    expect(keptDraft(ANSWER)).toBe("");
    expect(warn).toHaveBeenCalledTimes(2);

    keepDraft(TASK, "");
    expect(keptDraft(TASK)).toBe("");
  });

  it("gives the newest draft, not the older one stored, while storage takes no more, and stores the next it takes", () => {
    keepDraft(MESSAGE, "old");
    vi.spyOn(console, "warn").mockImplementation(() => {});
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("QuotaExceededError");
    });
    keepDraft(MESSAGE, "new");
    expect(keptDraft(MESSAGE)).toBe("new");
    expect(keptDraft({ ...MESSAGE, start: 12 })).toBe("");
    expect(keptDraft(MESSAGE)).toBe("");

    const removeItem = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(() => {
      throw new Error("SecurityError");
    });
    keepDraft(MESSAGE, " \n");
    expect(keptDraft(MESSAGE)).toBe("");
    removeItem.mockRestore();

    keepDraft(MESSAGE, "newer");
    setItem.mockRestore();
    keepDraft(MESSAGE, "newest");
    expect(localStorage.getItem(localStorage.key(0) as string)).toContain("newest");
    expect(keptDraft(MESSAGE)).toBe("newest");
  });
});
