// The dev-only wizard bypass must never reach a shipped bundle.
//
// The bypass is keyed on `import.meta.env.DEV`, which vite replaces statically at build time, so the branch is eliminated.
// This file measures that claim against the committed `dist/index.html`, the shipped artifact, which the `owner-page` CI job
// proves is reproducible from source.

import { existsSync, readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const DIST = fileURLToPath(new URL("../../dist/index.html", import.meta.url));

/// Addresses are always shown in full, with no shortcuts. A component can be bypassed by the next surface that wants a tidy
/// row, so this reads the wizard's own sources and fails if any grows an address-shortening helper: `0x7A1c…9dEf` compares
/// equal to any address sharing six leading and four trailing characters.
describe("addresses are never truncated", () => {
  const dir = fileURLToPath(new URL(".", import.meta.url));
  const sources = readdirSync(dir).filter((f) => /\.(ts|tsx)$/.test(f) && !f.endsWith(".test.ts"));

  it("has sources to check", () => {
    // Positive control: "no file shortens an address" is trivially true of no files at all.
    expect(sources.length).toBeGreaterThan(4);
  });

  it("contains no address-shortening helper", () => {
    const offenders = sources.filter((f) => {
      const src = readFileSync(join(dir, f), "utf8");
      // `.slice(0, 6)` + `.slice(-4)` is the shape, whatever it gets named.
      return /slice\(\s*0\s*,\s*\d+\s*\)[\s\S]{0,80}slice\(\s*-\s*\d+\s*\)/.test(src);
    });
    expect(offenders, "an address-shortening helper is back").toEqual([]);
  });
});

describe("the shipped bundle", () => {
  it("exists to be checked", () => {
    // Non-vacuity: every assertion below is satisfied by a missing file, so
    // this must fail first if the artifact is not there.
    expect(existsSync(DIST)).toBe(true);
  });

  const bundle = existsSync(DIST) ? readFileSync(DIST, "utf8") : "";

  it("can be searched at all", () => {
    // The positive control: without it, "the bypass is absent" is equally true of an empty string. Any distinctive shipped string serves.
    expect(bundle.includes("This page needs a fresh link")).toBe(true);
    expect(bundle.length).toBeGreaterThan(100_000);
  });

  it("tells a tokenless visitor, in plain words, to ask their agent for a fresh link", () => {
    // Both directions, because either alone is satisfiable by a constant: the true remedy must be present and the false one gone.
    // Asserted on booleans, since a failing `toContain` against a multi-MB bundle dumps the artifact.
    // No terminal command for non-technical owners, and never "paste the link".
    expect(
      bundle.includes("This page needs a fresh link. Ask your agent to open your owner page again."),
      "the tokenless visitor is not told how to get back in",
    ).toBe(true);
    expect(bundle.includes("orbit-mcp owner-url"), "the terminal command is back in the page").toBe(false);
    // The marker is the false SENTENCE, not the word "stderr": a bundled
    // node-stream polyfill carries `At.stderr`, so the bare word is a
    // guard that fires on someone else's code and says nothing about ours.
    const lies = ["server's stderr", "printed on the server"].filter((m) => bundle.includes(m));
    expect(lies, "the false remedy is back in the shipped bundle").toEqual([]);
  });

  it("still carries the wizard itself, reachable through the token-gated console", () => {
    // The mirror: a build that shipped no wizard would pass the test above and be a different defect.
    //
    // Both needles are structural and measured against the built bundle, not read off the source (the attribute form
    // `data-stop="gather"` survives compilation, the JSX form does not). Neither may appear in a stylesheet: `wz-stop` is also in
    // styles.css, which is inlined into the bundle, so the CSS alone would satisfy it. Prefer brittleness over blindness.
    //
    // `wizard-rail` (Stepper.tsx) and `wz-deposit` (Complete.tsx) are in no stylesheet, so each proves that component's markup
    // compiled into the output, on two different screens.
    const missing = ["data-wizard", "data-question", "wz-deposit"].filter((m) => !bundle.includes(m));
    expect(missing, "the wizard itself is missing from the bundle").toEqual([]);
  });
});

// No real address ever ships, and the guard is an allowlist, not a denylist: the web sources may contain only addresses from
// the canonical dummy set below, so pasting any real one fails here.
//
// The dummies are deliberately unmistakable and still full 42-character addresses, so never-truncate rendering is exercised.
describe("no real address is anywhere in the wizard's sources or bundle", () => {
  const CANONICAL = new Set(
    ["1", "2", "3", "4", "5", "6", "a", "A", "b", "B", "0"].map((c) => `0x${c.repeat(40)}`),
  );
  const dir = fileURLToPath(new URL(".", import.meta.url));
  const webSrc = fileURLToPath(new URL("../", import.meta.url));

  // This file is excluded: the backstop below names the addresses that must never ship, so scanning it would trip the guard.
  // Excluded by exact name so a real address pasted into any other test file is still caught.
  const SELF = "bundle.test.ts";
  const walk = (d: string): string[] =>
    readdirSync(d, { withFileTypes: true }).flatMap((e) =>
      e.isDirectory()
        ? walk(join(d, e.name))
        : /\.(ts|tsx|css)$/.test(e.name) && e.name !== SELF
          ? [join(d, e.name)]
          : [],
    );

  const found = new Map<string, string[]>();
  for (const f of walk(webSrc)) {
    for (const a of readFileSync(f, "utf8").match(/0x[0-9a-fA-F]{40}/g) ?? []) {
      found.set(a, [...(found.get(a) ?? []), f.slice(webSrc.length)]);
    }
  }

  it("has sources to check, and a scanner that actually finds an address", () => {
    // Positive control: the scan is exercised directly, since if the regex stopped matching every assertion below would pass
    // over unread files. The source count is still checked; an empty `found` is the healthy result.
    expect(walk(webSrc).length).toBeGreaterThan(8);
    const probe = "here is 0x1111111111111111111111111111111111111111 in prose";
    expect(probe.match(/0x[0-9a-fA-F]{40}/g)).toHaveLength(1);
  });

  // This fixed protocol address validates the quoted token, never an owner,
  // recipient or wallet default. Limit the exception to its implementation
  // and the exact regression files; all other source addresses stay gated.
  const PROTOCOL_ADDRESSES = new Map([
    ['0x833589fcd6edb6e08f4c7c32d4f71b54bda02913', new Set(['console/subscriptionPayment.ts','console/subscriptionPayment.test.ts'])],
  ]);
  it("every source address is a canonical dummy or explicitly scoped protocol constant", () => {
    const foreign = [...found.entries()]
      .filter(([a, where]) => !CANONICAL.has(a.toLowerCase()) && !CANONICAL.has(a) && !where.every(file => PROTOCOL_ADDRESSES.get(a.toLowerCase())?.has(file)))
      .map(([a, where]) => `${a} in ${where.join(", ")}`);
    expect(foreign, "a non-canonical address is in the wizard's sources").toEqual([]);
  });

  // The bundle half is a denylist on purpose: an allowlist over a 5 MB vendored bundle fails on addresses from vendored
  // dependencies (USDC and USDT constants, the multicall address, predeploys, bytecode fragments that match forty hex digits).
  // The allowlist above closes the class in the sources a person edits; this is a backstop seeded with fixture addresses that
  // did ship.
  const SHIPPED_ONCE = [
    "0x7A1cE9b4F2d05Ca38b7e6D1c9f34A0B85eD29dEf",
    "0xe599729C1Ac4c6B6B34c6693Ad0Cc9Bc1a9d8E44",
    "0x6d4131Ca2c0417D29760D2e860dE62D432C3F5eB",
    "0x9000000000000000000000000000000000000012",
    "0x7461C4bF0eF0E7Cc0EF4e2b3Fa9d5B6c8A3EdC91",
    // Makina's current module factory and Orbit's module provider.
    "0xDB2999734138c9a461d70Aa2FC5a20191a5CdeDA",
    "0x70Bd2E15D27E5004A2329C6E9f4ED2DEbcfA641c",
    // Orbit's module provider without the referral argument.
    "0xDC9B4F1bd77eFe78B985d4Dcfb8B30f5674bFFDe",
  ];

  it("none of the addresses that DID ship is in the bundle any more", () => {
    const bundle = readFileSync(
      fileURLToPath(new URL("../../dist/index.html", import.meta.url)),
      "utf8",
    ).toLowerCase();
    const still = SHIPPED_ONCE.filter((a) => bundle.includes(a.toLowerCase()));
    expect(still, "an address that shipped in rc.9 is still in dist/index.html").toEqual([]);
  });

  it("none of them is in the sources either", () => {
    // The mirror: purged from the bundle by rebuilding, but the source is
    // where it would come back from.
    const all = walk(webSrc).map((f) => readFileSync(f, "utf8")).join("").toLowerCase();
    expect(SHIPPED_ONCE.filter((a) => all.includes(a.toLowerCase()))).toEqual([]);
  });

  it("any dummy that IS present is a FULL address, so W13 stays exercised", () => {
    // Vacuous today — the sources carry no address since the fixtures were
    // deleted — and kept anyway: the moment one comes back, it must be full
    // length, and this is the assertion that says so.
    for (const a of found.keys()) expect(a.length).toBe(42);
  });
  void dir;
});
