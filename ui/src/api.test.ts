import { afterEach, describe, expect, it, vi } from "vitest";
import { Api } from "./api";
import { CONNECTION } from "./test/fakes";

const PROJECT = { cwd: "/home/me/proj" };
const RUN = "20261024-140000-c0ffee";

/** Stub fetch to answer every request with status and body, and give the requests it was asked, each its URL and
 * init. */
function serving(status: number, body: unknown) {
  const asked: { url: URL; init: RequestInit }[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    asked.push({ url: new URL(url), init });
    return new Response(JSON.stringify(body), { status });
  });
  return asked;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("attachments over the server's API", () => {
  it("uploads a file's bytes by its name and resolves to the path serve saved it at", async () => {
    const asked = serving(200, { path: "/p/attachments/1-a.txt", bytes: 5 });
    const file = new File(["bytes"], "a b.txt", { type: "text/plain" });

    const path = await new Api(CONNECTION).attach(PROJECT, RUN, "spec", file);

    expect(path).toBe("/p/attachments/1-a.txt");
    const [{ url, init }] = asked as [{ url: URL; init: RequestInit }];
    expect(url.pathname).toBe("/agent/attachment");
    expect(Object.fromEntries(url.searchParams)).toEqual({ cwd: PROJECT.cwd, run: RUN, role: "spec", name: "a b.txt" });
    expect(init.method).toBe("POST");
    expect(init.headers).toMatchObject({ "Content-Type": "application/octet-stream" });
    expect(init.body).toBe(file);
  });

  it("rejects an upload whose answer has no path, and one serve refused with its error", async () => {
    const file = new File(["bytes"], "a.txt");
    serving(200, { bytes: 5 });
    await expect(new Api(CONNECTION).attach(PROJECT, RUN, "spec", file)).rejects.toThrow("the answer has no path");
    serving(409, { error: "run r is not running, so its agents get no message" });
    await expect(new Api(CONNECTION).attach(PROJECT, RUN, "spec", file)).rejects.toMatchObject({ status: 409 });
  });

  it("posts a message without attachments as its text alone, and one with them with their paths", async () => {
    const asked = serving(200, { run: RUN, role: "spec" });
    const api = new Api(CONNECTION);

    await api.messageAgent(PROJECT, RUN, "spec", "per client");
    await api.messageAgent(PROJECT, RUN, "spec", "", ["/p/attachments/1-a.txt"]);

    expect(asked.map(({ init }) => JSON.parse(String(init.body)))).toEqual([
      { text: "per client" },
      { text: "", attachments: ["/p/attachments/1-a.txt"] },
    ]);
  });
});

describe("setting up the quality gate over the server's API", () => {
  const files = [{ path: ".config/nextest.toml", written: false }];

  it("resolves to the files and the notes, with notes and without", async () => {
    for (const notes of [["gate: needs its `gate` profile"], []]) {
      const asked = serving(200, { files, notes });
      expect(await new Api(CONNECTION).setUpGate(PROJECT)).toEqual({ files, notes });
      const [{ url, init }] = asked as [{ url: URL; init: RequestInit }];
      expect([init.method, url.pathname, url.searchParams.get("cwd")]).toEqual(["POST", "/setup/gate", PROJECT.cwd]);
    }
  });

  it("rejects an answer without files or without notes", async () => {
    serving(200, { notes: [] });
    await expect(new Api(CONNECTION).setUpGate(PROJECT)).rejects.toThrow("the answer has no files");
    serving(200, { files });
    await expect(new Api(CONNECTION).setUpGate(PROJECT)).rejects.toThrow("the answer has no notes");
  });
});
