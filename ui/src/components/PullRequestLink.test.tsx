import { render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { PrState } from "../api";
import { PullRequestLink } from "./PullRequestLink";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

const URL = "https://github.com/o/r/pull/12";
const CHECKED = "2026-12-16T10:04:00+00:00";

/** The link to URL with state, and its badge; null without one. */
function shown(state: PrState | undefined) {
  render(<PullRequestLink url={URL} state={state} />);
  return { link: screen.getByRole("button", { name: "#12" }), badge: document.querySelector<HTMLElement>(".pr-badge") };
}

describe("a pull request's link", () => {
  it.each([
    [{ state: "OPEN", draft: false }, "Open"],
    [{ state: "OPEN", draft: true }, "Draft"],
    [{ state: "MERGED", draft: false }, "Merged"],
    [{ state: "CLOSED", draft: false }, "Closed"],
    // A draft closed unmerged is closed.
    [{ state: "CLOSED", draft: true }, "Closed"],
  ] as const)("badges %o as %s, when it was checked in the badge's tooltip", (found, word) => {
    const { link, badge } = shown({ ...found, checked_at: CHECKED });
    expect(badge).toHaveTextContent(new RegExp(`^${word}$`));
    expect(badge).toHaveClass(word.toLowerCase());
    expect(badge).toHaveAttribute("title", `Checked ${new Date(CHECKED).toLocaleString()}`);
    expect(link).toHaveAttribute("title", URL);
  });

  it("has no badge for a lookup that failed, and gives its error in the link's tooltip", () => {
    const { link, badge } = shown({ error: "gh pr view failed with status 4: To get started with GitHub CLI, please run: gh auth login" });
    expect(badge).toBeNull();
    expect(link).toHaveAttribute(
      "title",
      `${URL}\nState unknown: gh pr view failed with status 4: To get started with GitHub CLI, please run: gh auth login`,
    );
  });

  it("has no badge before its state is looked up", () => {
    const { link, badge } = shown(undefined);
    expect(badge).toBeNull();
    expect(link).toHaveAttribute("title", URL);
  });
});
