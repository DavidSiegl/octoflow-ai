import { resolve } from "node:path";
import { build, type Rollup } from "vite";
import { describe, expect, it } from "vitest";

// The stylesheet as `vite build` emits it for the app, minified and with light-dark() compiled for its targets.
async function builtCss(): Promise<string> {
  const root = resolve(import.meta.dirname, "..");
  const output = (await build({ root, logLevel: "silent", build: { write: false } })) as Rollup.RollupOutput;
  const css = output.output.filter((file) => file.fileName.endsWith(".css"));
  expect(css).toHaveLength(1);
  return (css[0] as Rollup.OutputAsset).source.toString();
}

describe("the built stylesheet", () => {
  // jsdom applies no stylesheet, so theme.test.tsx sees only the attribute; this is what makes it pick the colours.
  it("switches every role by the root's data-theme, whatever the system prefers", async () => {
    const css = await builtCss();
    const rule = (theme: string) => css.match(new RegExp(`:root\\[data-theme="?${theme}"?\\]\\{([^}]*)\\}`))?.[1] ?? "";
    if (css.includes("light-dark(")) {
      // Kept native: color-scheme alone picks each value.
      expect([rule("light"), rule("dark")]).toEqual([expect.stringContaining("color-scheme:light"), expect.stringContaining("color-scheme:dark")]);
    } else {
      expect(rule("light")).toMatch(/--lightningcss-light:initial;--lightningcss-dark: ;/);
      expect(rule("dark")).toMatch(/--lightningcss-light: ;--lightningcss-dark:initial;/);
    }
  }, 30_000);
});
