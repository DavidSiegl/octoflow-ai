import { describe, expect, it } from "vitest";
import { withHome } from "./projectTabs";

describe("withHome", () => {
  it("replaces a leading ~ by the home directory, given with or without a trailing /", () => {
    expect(withHome("~/a", "/home/me/")).toBe("/home/me/a");
    expect(withHome("~", "/home/me")).toBe("/home/me");
  });

  it("leaves a folder not from ~ as it is", () => {
    expect(withHome("/a", "/home/me")).toBe("/a");
    expect(withHome("~me/a", "/home/me")).toBe("~me/a");
  });

  it("gives / for ~ when the home directory is /", () => {
    expect(withHome("~", "/")).toBe("/");
    expect(withHome("~/a", "/")).toBe("/a");
  });
});
