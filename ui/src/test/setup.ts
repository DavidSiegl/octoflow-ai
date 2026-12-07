import "@testing-library/jest-dom/vitest";
import { cleanup, configure } from "@testing-library/react";
import { afterEach, vi } from "vitest";
import { quietMediaQuery } from "./fakes";

// How long a test, a hook and a testing-library wait (waitFor, findBy) may take before failing on time: the one home
// of the suite's timeouts, which tests use as they are, or add their own polling to (App.test.tsx's POLLED). The
// tests share agentbox0 with Jenkins's builds and the agents' cargo runs, and a test that steps fake timers yields to
// the event loop at every timer, so a loaded machine stretches it far past its CPU share: App.test.tsx's "stops
// reading an agent that has exited", 0.45 s alone, took up to 13 s (before todo/134, when it also stepped the map's
// frames) with 2 busy threads per CPU, against Vitest's
// default 5 s, and CloseGuard.test.tsx's openApp waited past testing-library's 1 s (ui-test-timeout-flake/01). Set
// here, not in vite.config.ts, as a change to the build's config is a change to what is released
// (ci/version-raised.sh).
vi.setConfig({ testTimeout: 30_000, hookTimeout: 30_000 });
configure({ asyncUtilTimeout: 5_000 });

// Node 25 and later define a localStorage global of their own, undefined without --localstorage-file, and Vitest's
// jsdom environment copies no jsdom global over one Node already has. So the app and the tests get jsdom's storage
// here, on every Node; `jsdom` is the JSDOM instance that environment puts on the global.
const { jsdom } = globalThis as unknown as { jsdom: { window: Window } };
Object.defineProperty(globalThis, "localStorage", {
  value: jsdom.window.localStorage,
  configurable: true,
  writable: true,
});

// jsdom has no matchMedia. The tests get quietMediaQuery, a viewer who prefers reduced motion: so a running run's map
// (RunMap) draws no animation frames, of which jsdom draws 60 a second on the timers a test fakes, and a test that
// steps 20 s of fake time would step some 1250, yielding to the event loop at each (todo/134). A test that looks at
// the animation, or at a layout a query picks, stubs its own (vi.stubGlobal, undone after each test below).
Object.defineProperty(globalThis, "matchMedia", {
  value: quietMediaQuery,
  configurable: true,
  writable: true,
});

// jsdom has no ResizeObserver, and lays nothing out for one to report: Tabs' closable tabs observe their sizes, so
// this one observes nothing. A test that resizes stubs its own (vi.stubGlobal, undone after each test below).
class NoResizeObserver {
  observe() {}
  unobserve() {}
  disconnect() {}
}
Object.defineProperty(globalThis, "ResizeObserver", { value: NoResizeObserver, configurable: true, writable: true });

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.useRealTimers();
  localStorage.clear();
});
