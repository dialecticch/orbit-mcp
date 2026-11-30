// DESIGN HARNESS — development only. Never used by `pnpm build`.
//
// The production build reads `../vite.config.ts`, which imports nothing from
// `design/`, so no mock or proxy code can reach `dist/`. This config refuses
// to build at all, so it cannot be used to produce a shipped page by mistake.
//
//   ORBIT_DESIGN_MODE=mock   -> real App, every /api call answered by design/mock
//   ORBIT_DESIGN_MODE=live   -> real App, /api proxied read-only to a running Orbit
import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { orbitDesign, type DesignMode } from "./plugin";

const here = path.dirname(fileURLToPath(import.meta.url));
const webRoot = path.resolve(here, "..");

export default defineConfig(({ command }) => {
  if (command === "build") {
    throw new Error("design/vite.design.config.ts is a dev-server config only; build with the default vite.config.ts");
  }
  const mode: DesignMode = process.env.ORBIT_DESIGN_MODE === "live" ? "live" : "mock";
  const port = Number(process.env.ORBIT_DESIGN_PORT ?? (mode === "live" ? 5274 : 5273));
  return {
    root: webRoot,
    // Separate dep cache per mode so mock and live can run side by side.
    cacheDir: path.join(webRoot, ".design-run", "vite-cache-" + mode),
    plugins: [react(), orbitDesign({ mode, webRoot })],
    server: {
      host: "127.0.0.1",
      port,
      strictPort: true,
      // Only loopback names; anything else is refused by Vite's host check.
      allowedHosts: ["127.0.0.1", "localhost"],
      open: false,
    },
    preview: { host: "127.0.0.1" },
  };
});
