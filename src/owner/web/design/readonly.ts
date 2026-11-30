// LIVE mode's read-only policy, derived from the Rust source every time the
// dev server starts (never a hand-kept copy that can drift):
//
//   src/owner/console.rs     -> the console actions the page can call
//   src/tools/annotations.rs -> each tool's Effect (Read / ReadLocal / writes)
//
// A console action is allowed only when its MCP tool is classified `Read` or
// `ReadLocal`, minus the reads that the annotations themselves say write a
// ledger row. Anything that cannot be parsed is BLOCKED (fail closed).
import fs from "node:fs";
import path from "node:path";

export interface ReadOnlyPolicy {
  readConsole: Set<string>;
  blockedConsole: Map<string, string>; // action -> effect (or reason)
  source: string;
}

/// Reads that annotations.rs documents as writing a row anyway. Kept out.
const READS_THAT_WRITE: Record<string, string> = {
  refresh_bridge_operation: "Read, but writes a bridge ledger row (annotations.rs)",
  recheck_network_pause: "Read, but lifts a network pause when it agrees (setup_tools.rs)",
};

/// GET routes that are not plain reads.
export const BLOCKED_GET_PREFIXES = ["/launch"];

export function loadPolicy(repoRoot: string): ReadOnlyPolicy {
  return policyFrom(
    fs.readFileSync(path.join(repoRoot, "src/owner/console.rs"), "utf8"),
    fs.readFileSync(path.join(repoRoot, "src/tools/annotations.rs"), "utf8"),
  );
}

/// The policy from the two sources' text (separate so it can be tested on fixtures).
export function policyFrom(consoleRs: string, annotationsRs: string, minimum = { actions: 20, effects: 50 }): ReadOnlyPolicy {
  const actions = new Map<string, string>(); // url name -> mcp tool
  for (const m of consoleRs.matchAll(/name:\s*"([a-z0-9_]+)"\s*,\s*mcp_tool:\s*"([a-z0-9_]+)"/g)) actions.set(m[1], m[2]);
  const effects = new Map<string, string>();
  const table = annotationsRs.split("pub const EFFECTS")[1] ?? "";
  for (const m of table.matchAll(/\(\s*"([a-z0-9_]+)"\s*,\s*([A-Za-z]+)\s*\)/g)) effects.set(m[1], m[2]);
  if (actions.size < minimum.actions || effects.size < minimum.effects) {
    throw new Error(`read-only policy: could not parse console.rs (${actions.size}) / annotations.rs (${effects.size}); refusing to start live mode`);
  }
  const readConsole = new Set<string>();
  const blockedConsole = new Map<string, string>();
  for (const [name, tool] of actions) {
    const effect = effects.get(tool);
    if (READS_THAT_WRITE[name]) blockedConsole.set(name, READS_THAT_WRITE[name]);
    else if (effect === "Read" || effect === "ReadLocal") readConsole.add(name);
    else blockedConsole.set(name, effect ?? "unclassified");
  }
  return { readConsole, blockedConsole, source: "src/owner/console.rs + src/tools/annotations.rs" };
}

export type Verdict = { allow: true } | { allow: false; why: string; unknown?: boolean };

/// Decide one request. `body` is the parsed JSON body for POSTs (or null).
export function judge(policy: ReadOnlyPolicy, method: string, pathname: string, body: unknown): Verdict {
  if (method === "GET" || method === "HEAD") {
    if (BLOCKED_GET_PREFIXES.some((p) => pathname.startsWith(p))) return { allow: false, why: "not a plain read" };
    return { allow: true };
  }
  const console = /^\/api\/console\/([a-z0-9_]+)$/.exec(pathname);
  if (method === "POST" && console) {
    const action = console[1];
    if (!policy.readConsole.has(action)) {
      // Not a tool staging has at all: answer as an Orbit without it would (404), never forward.
      if (!policy.blockedConsole.has(action)) return { allow: false, why: `${action} is not a known console action`, unknown: true };
      return { allow: false, why: `${action} is ${policy.blockedConsole.get(action)}` };
    }
    // The page always sends a JSON object; anything else (null, an array, unparsable text) is refused.
    if (!body || typeof body !== "object" || Array.isArray(body)) return { allow: false, why: `${action} without a plain JSON object body` };
    // `get_billing_status {refresh_index:true}` re-indexes and writes a row.
    if (Object.entries(body as Record<string, unknown>).some(([k, v]) => /^refresh/.test(k) && v)) {
      return { allow: false, why: `${action} with a refresh flag writes a row` };
    }
    return { allow: true };
  }
  return { allow: false, why: `${method} ${pathname} changes state` };
}

/// The browser guard: only the design page itself, on loopback at this port. A DNS-rebinding or cross-site
/// page never reaches the proxy (which adds the staging owner bearer in live mode).
export function browserAllowed(headers: { host?: string; origin?: string; site?: string }, port: number | undefined): boolean {
  if (!port) return false;
  const hosts = [`127.0.0.1:${port}`, `localhost:${port}`];
  if (!hosts.includes(headers.host ?? "")) return false;
  if (headers.origin !== undefined && !hosts.some((h) => headers.origin === `http://${h}`)) return false;
  if (headers.site !== undefined && headers.site !== "same-origin" && headers.site !== "none") return false;
  return true;
}

/// True only for a path strictly inside `dir` (not `dir` itself, not a sibling that shares its prefix).
export function insideDir(dir: string, file: string): boolean {
  const root = path.resolve(dir), target = path.resolve(file);
  return target.startsWith(root + path.sep);
}
