/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// tauri dev loads the app from this port (src-tauri/tauri.conf.json's devUrl), so it must be this one or none.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, watch: { ignored: ["**/src-tauri/**"] } },
  // The tests share agentbox0 with Jenkins's builds and the agents' cargo runs, and a test that steps fake timers
  // yields to the event loop at every timer, so a loaded machine stretches it far past its CPU share:
  // App.test.tsx's "stops reading an agent that has exited", 0.45 s alone, took up to 13 s with 2 busy threads per
  // CPU (ui-test-timeout-flake/01). So a test fails on time only well beyond that, here and in testing-library's
  // waits (asyncUtilTimeout, src/test/setup.ts).
  test: { environment: "jsdom", setupFiles: ["./src/test/setup.ts"], testTimeout: 30_000 },
});
