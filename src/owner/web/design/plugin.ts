// DESIGN HARNESS Vite plugin — development only (see vite.design.config.ts).
//
// mock: answers every /api call from design/mock (Node side, hot-reloaded),
//       so the REAL App renders with fixture data. Scenario = cookie.
// live: forwards /api calls to the staging owner portal on loopback, adding
//       the owner bearer SERVER-SIDE (read from the staging state dir) and the
//       Host the portal expects; refuses anything that is not a read (403).
//
// Both modes also serve the landing site's /sign page (outside this repo) so
// it can be designed with live reload, and inject a small floating dev panel
// into index.html. None of this exists in the production build.
import type { Plugin, ViteDevServer } from "vite";
import type { IncomingMessage, ServerResponse } from "node:http";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { browserAllowed, insideDir, loadPolicy, judge, type ReadOnlyPolicy } from "./readonly";

export type DesignMode = "mock" | "live";
const COOKIE = "orbit_design_scenario";

function readBody(req: IncomingMessage): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const chunks: Buffer[] = [];
    req.on("data", (c: Buffer) => chunks.push(c));
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}
function cookie(req: IncomingMessage, name: string): string | null {
  const raw = req.headers.cookie ?? "";
  for (const part of raw.split(";")) {
    const [k, ...v] = part.trim().split("=");
    if (k === name) return decodeURIComponent(v.join("="));
  }
  return null;
}
function json(res: ServerResponse, status: number, body: unknown, extra: Record<string, string> = {}) {
  res.statusCode = status;
  res.setHeader("Content-Type", "application/json");
  res.setHeader("Cache-Control", "no-store");
  for (const [k, v] of Object.entries(extra)) res.setHeader(k, v);
  res.end(JSON.stringify(body));
}
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

export function orbitDesign({ mode, webRoot }: { mode: DesignMode; webRoot: string }): Plugin {
  const repoRoot = path.resolve(webRoot, "../../..");
  // The sign page lives in the landing repo, a sibling of the build folder; ORBIT_SIGN_DIR overrides it.
  const signDir = process.env.ORBIT_SIGN_DIR ?? path.resolve(repoRoot, "../../orbit-landing-preview/public/sign");
  const stateDir = process.env.ORBIT_DESIGN_STATE_DIR ?? "";
  const upstream = new URL(process.env.ORBIT_DESIGN_UPSTREAM ?? "http://127.0.0.1:8447");
  let policy: ReadOnlyPolicy | null = null;
  const blocked: { at: number; method: string; path: string; why: string }[] = [];

  if (mode === "live") {
    // Hard guards: loopback upstream, a staging state dir, never ~/.orbit.
    if (!["127.0.0.1", "localhost"].includes(upstream.hostname)) throw new Error("live upstream must be loopback");
    const real = stateDir && fs.existsSync(stateDir) ? fs.realpathSync(stateDir) : "";
    const forbidden = [path.join(process.env.ORBIT_REAL_HOME ?? os.homedir(), ".orbit"), path.join(os.homedir(), ".config", "orbit")];
    if (!real || forbidden.some((f) => real === f || real.startsWith(f + path.sep))) {
      throw new Error("live mode needs ORBIT_DESIGN_STATE_DIR set to the STAGING state dir (never ~/.orbit)");
    }
    policy = loadPolicy(repoRoot);
  }

  const token = () => {
    // Read per request, never logged, never sent to the browser.
    return fs.readFileSync(path.join(stateDir, "owner-token"), "utf8").trim();
  };

  async function mockApi(server: ViteDevServer, req: IncomingMessage, res: ServerResponse, url: URL) {
    const raw = req.method === "POST" ? await readBody(req) : Buffer.alloc(0);
    let body: unknown = null;
    try { body = raw.length ? JSON.parse(raw.toString("utf8")) : null; } catch { body = null; }
    const mock = await server.ssrLoadModule("/design/mock/index.ts");
    const scenario = cookie(req, COOKIE) ?? mock.DEFAULT_SCENARIO;
    const out = await mock.handle({ method: req.method ?? "GET", path: url.pathname, query: url.searchParams, body, scenario });
    if (out.unmodeled) server.config.logger.warn(`[design] mock does not simulate ${req.method} ${url.pathname} (scenario ${scenario})`, { timestamp: true });
    if (out.delayMs) await sleep(out.delayMs);
    json(res, out.status, out.body, out.unmodeled ? { "x-orbit-design": "unmodeled" } : {});
  }

  async function liveApi(req: IncomingMessage, res: ServerResponse, url: URL) {
    const raw = req.method === "POST" || req.method === "PUT" || req.method === "PATCH" || req.method === "DELETE" ? await readBody(req) : Buffer.alloc(0);
    let body: unknown = null;
    try { body = raw.length ? JSON.parse(raw.toString("utf8")) : null; } catch { body = "unparsed"; }
    const verdict = judge(policy!, req.method ?? "GET", url.pathname, body);
    if (!verdict.allow) {
      blocked.unshift({ at: Date.now(), method: req.method ?? "?", path: url.pathname, why: verdict.why });
      blocked.length = Math.min(blocked.length, 50);
      // Only method + path + the policy reason: never bodies or headers.
      console.warn(`[design] live read-only: refused ${req.method} ${url.pathname} (${verdict.why})`);
      if (verdict.unknown) return json(res, 404, { error: "unknown console action" }, { "x-orbit-design": "unknown" });
      return json(res, 403, {
        error: "Read-only design preview: this would change something on staging, so it was not sent.",
        data: { code: "design_preview_read_only", detail: verdict.why },
      }, { "x-orbit-design": "blocked" });
    }
    let bearer: string;
    try { bearer = token(); } catch { return json(res, 502, { error: "The staging owner token could not be read from the staging state dir." }); }
    const headers: Record<string, string> = {
      // The portal's Host check accepts only its own loopback names.
      host: `${upstream.hostname}:${upstream.port || 80}`,
      authorization: `Bearer ${bearer}`,
      accept: "application/json",
    };
    if (raw.length) { headers["content-type"] = "application/json"; headers["content-length"] = String(raw.length); }
    // No Origin / Sec-Fetch-* / Cookie / Referer: a bearer client need not send them.
    const upstreamReq = http.request(
      { host: upstream.hostname, port: upstream.port || 80, method: req.method, path: url.pathname + url.search, headers, timeout: 300_000 },
      (up) => {
        res.statusCode = up.statusCode ?? 502;
        for (const [k, v] of Object.entries(up.headers)) {
          if (v === undefined || ["set-cookie", "connection", "transfer-encoding", "keep-alive"].includes(k)) continue;
          res.setHeader(k, v as string | string[]);
        }
        up.pipe(res);
      },
    );
    upstreamReq.on("timeout", () => upstreamReq.destroy(new Error("timeout")));
    upstreamReq.on("error", () => {
      if (!res.headersSent) json(res, 502, { error: `The staging owner portal is not answering on ${upstream.host}. Start it, then reload.` });
      else res.end();
    });
    if (raw.length) upstreamReq.write(raw);
    upstreamReq.end();
  }

  function serveSign(_req: IncomingMessage, res: ServerResponse, url: URL) {
    let rel = url.pathname.replace(/^\/sign\/?/, "") || "index.html";
    if (rel === "__design-wallet.js") {
      res.setHeader("Content-Type", "text/javascript");
      return res.end(fs.readFileSync(path.join(webRoot, "design/sign-wallet-stub.js")));
    }
    const file = path.resolve(signDir, rel);
    if (!insideDir(signDir, file) || !fs.existsSync(file) || fs.statSync(file).isDirectory()) {
      res.statusCode = 404; return res.end("not found");
    }
    const type = file.endsWith(".js") ? "text/javascript" : file.endsWith(".css") ? "text/css" : file.endsWith(".html") ? "text/html" : file.endsWith(".woff2") ? "font/woff2" : "application/octet-stream";
    res.setHeader("Content-Type", type + (type.startsWith("text/") ? "; charset=utf-8" : ""));
    res.setHeader("Cache-Control", "no-store");
    // Binary files (the page's fonts) go out as bytes; only text is read as UTF-8.
    if (!type.startsWith("text/")) return res.end(fs.readFileSync(file));
    let content = fs.readFileSync(file, "utf8");
    if (rel === "index.html") {
      // Live reload (Vite client) + in mock mode a FAKE wallet that returns an obviously fake signature.
      const inject = `<script type="module" src="/@vite/client"></script>` + (mode === "mock" ? `<script src="/sign/__design-wallet.js"></script>` : "");
      content = content.replace("<head>", "<head>" + inject).replace(/connect-src 'none'/, "connect-src 'self' ws://127.0.0.1:* ws://localhost:*");
    }
    res.end(content);
  }

  return {
    name: "orbit-design-harness",
    apply: "serve",
    transformIndexHtml: {
      order: "pre",
      handler(html, ctx) {
        if (ctx.path !== "/index.html" && ctx.path !== "/") return html;
        // Each page load replays the mock's live setup run from its start (design/mock/setup.ts resolveSetupStep).
        (globalThis as { __orbitDesignRunStart?: number }).__orbitDesignRunStart = Date.now();
        (globalThis as { __orbitDesignAcquiredAt?: number }).__orbitDesignAcquiredAt = undefined;
        (globalThis as { __orbitDesignProtectAt?: number }).__orbitDesignProtectAt = undefined;
        (globalThis as { __orbitDesignPlanRunAt?: number }).__orbitDesignPlanRunAt = undefined;
        (globalThis as { __orbitDesignPlanApproved?: boolean }).__orbitDesignPlanApproved = undefined;
        (globalThis as { __orbitDesignPlanChain?: string }).__orbitDesignPlanChain = undefined;
        return html.replace("<head>", `<head><script src="/__design/panel.js"></script>`).replace("<title>ORBIT</title>", `<title>ORBIT · design ${mode}</title>`);
      },
    },
    configureServer(server) {
      if (fs.existsSync(signDir)) {
        server.watcher.add(signDir);
      }
      server.watcher.on("change", (file) => {
        if (file.startsWith(signDir) || file.startsWith(path.join(webRoot, "design", "mock")) || file.endsWith("design/panel.js")) {
          server.ws.send({ type: "full-reload" });
        }
      });
      if (policy) {
        server.config.logger.info(`\n  [design] LIVE read-only: ${policy.readConsole.size} console reads allowed, ${policy.blockedConsole.size} console actions blocked (from ${policy.source}); all GETs allowed except /launch; every other method refused.`);
      }
      server.middlewares.use(async (req, res, next) => {
        // Browser guard FIRST (both modes), before anything is served or proxied:
        // this middleware runs ahead of Vite's own host check, and in live mode
        // it adds the staging owner bearer, so a DNS-rebinding or cross-site
        // page must never reach it.
        const site = req.headers["sec-fetch-site"];
        if (!browserAllowed({ host: req.headers.host, origin: req.headers.origin, site: Array.isArray(site) ? site[0] : site }, server.config.server.port)) {
          return json(res, 403, { error: "This design server only answers requests from its own page on 127.0.0.1." });
        }
        const url = new URL(req.url ?? "/", "http://127.0.0.1");
        try {
          if (url.pathname === "/__design/panel.js") {
            res.setHeader("Content-Type", "text/javascript");
            res.setHeader("Cache-Control", "no-store");
            return res.end(fs.readFileSync(path.join(webRoot, "design/panel.js")));
          }
          if (url.pathname === "/__design/state") {
            let scenarios: { id: string; label: string; entry?: string | null }[] = [];
            let current: string | null = null;
            if (mode === "mock") {
              const mock = await server.ssrLoadModule("/design/mock/index.ts");
              scenarios = mock.SCENARIOS.map((s: { id: string; label: string; entry?: string | null }) => ({ id: s.id, label: s.label, entry: s.entry ?? null }));
              current = cookie(req, COOKIE) ?? mock.DEFAULT_SCENARIO;
              if (!scenarios.some((s) => s.id === current)) current = mock.DEFAULT_SCENARIO;
            }
            return json(res, 200, {
              mode, scenarios, current, blocked,
              allowlist: policy ? { reads: [...policy.readConsole].sort(), blocked: Object.fromEntries(policy.blockedConsole) } : null,
              sign_available: fs.existsSync(signDir),
            });
          }
          if (url.pathname === "/sign" || url.pathname.startsWith("/sign/")) {
            if (url.pathname === "/sign") { res.statusCode = 302; res.setHeader("Location", "/sign/" + url.search); return res.end(); }
            return serveSign(req, res, url);
          }
          if (url.pathname.startsWith("/api/") || url.pathname === "/livez") {
            return mode === "mock" ? await mockApi(server, req, res, url) : await liveApi(req, res, url);
          }
        } catch (e) {
          server.config.logger.error(`[design] ${(e as Error).message}`);
          return json(res, 500, { error: "Design harness error: " + (e as Error).message });
        }
        next();
      });
    },
  };
}
