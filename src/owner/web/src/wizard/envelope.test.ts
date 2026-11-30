// The envelope contract, consumed.
//
// Reads `testdata/wizard-driver-contract/envelope.json` from disk, like the rail suite reads `samples.json`, so the
// contract has one description.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { parseEnvelope, parseScopedEnvelope, RAIL_PATH, recordBody } from "./envelope";

const CONTRACT = fileURLToPath(
  new URL("../../../../../testdata/wizard-driver-contract/envelope.json", import.meta.url),
);
const contract = JSON.parse(readFileSync(CONTRACT, "utf8"));

/// Samples reference rails by name rather than restating their bytes; a rail embeds verbatim, so wrapping one cannot change it.
const SAMPLES = fileURLToPath(
  new URL("../../../../../testdata/wizard-driver-contract/samples.json", import.meta.url),
);
const samples = JSON.parse(readFileSync(SAMPLES, "utf8"));

function resolve(payload: Record<string, unknown>): Record<string, unknown> {
  const ref = payload.$rail_from as string | undefined;
  if (!ref) return payload;
  const [block, name] = ref.split("/");
  const rail = samples[block]?.[name]?.payload;
  expect(rail, `\`${ref}\` does not resolve in samples.json`).toBeDefined();
  const { $rail_from: _drop, ...rest } = payload;
  return { ...rest, rail };
}

describe("the envelope contract", () => {
  it("is reachable, and the path is the contract's", () => {
    expect(Object.keys(contract.samples).length).toBeGreaterThan(4);
    expect(Object.keys(contract.must_be_refused).filter((k) => !k.startsWith("$")).length)
      .toBeGreaterThan(4);
    // The path this side asks for is asserted equal to the contract's, so it and the served path are one fact.
    expect(RAIL_PATH).toBe(contract.endpoint.path);
  });

  for (const [name, s] of Object.entries<{ payload: Record<string, unknown> }>(contract.samples)) {
    it(`accepts \`${name}\``, () => {
      const payload = resolve(s.payload);
      // `fromWire` is false: these include the two outcomes only this side may author; their refusal is exercised below.
      const env = parseEnvelope(payload, false);
      expect(env.outcome).toBe(payload.outcome);
      expect(env.chain).toBe(payload.chain);
    });
  }

  for (const [name, bad] of Object.entries<{ why: string; payload: Record<string, unknown> }>(
    contract.must_be_refused,
  )) {
    if (name.startsWith("$")) continue;
    it(`REFUSES \`${name}\``, () => {
      const fromWire = name === "consumer_only_outcome_on_the_wire";
      expect(() => parseEnvelope(resolve(bad.payload), fromWire)).toThrow();
    });
  }
});

describe("the outcome vocabulary is the contract's, both directions", () => {
  const declared = [...contract.emitted_by.endpoint, ...contract.emitted_by.consumer_only];
  const exercised = Object.values<{ payload: { outcome: string } }>(contract.samples).map(
    (s) => s.payload.outcome,
  );

  it("declared == exercised", () => {
    expect(new Set(declared)).toEqual(new Set(exercised));
  });

  for (const outcome of contract.emitted_by.consumer_only) {
    it(`\`${outcome}\` is refused over the wire and accepted from here`, () => {
      // The provenance pair: the same bytes are valid one way and banned the other, so it cannot be a shape check.
      const sample = Object.values<{ payload: Record<string, unknown> }>(contract.samples).find(
        (s) => s.payload.outcome === outcome,
      );
      expect(sample, `no sample exercises \`${outcome}\``).toBeDefined();
      expect(() => parseEnvelope(sample!.payload, true)).toThrow(/OVER THE WIRE/);
      expect(parseEnvelope(sample!.payload, false).outcome).toBe(outcome);
    });
  }
});

describe("the module loads outside a browser", () => {
  // Pins that `Wizard.tsx` does not import `TOKEN` from `../api`, whose module body reads `location.search` at import
  // time and would make every importing module unloadable in node.
  it("importing the wizard's modules touches no browser global", async () => {
    await expect(import("./Wizard")).resolves.toBeDefined();
    await expect(import("./envelope")).resolves.toBeDefined();
    await expect(import("./Stepper")).resolves.toBeDefined();
  });
});

// One example of every non-rail outcome. This proves each declared outcome parses, not that it renders.
const OUTCOME_EXAMPLES: Record<string, unknown> = {
  not_started: {
    outcome: "not_started",
    chain: "ethereum",
    why: "no quick-setup receipt exists for chain `ethereum` under Orbit's state directory, and no run is in flight",
  },
  could_not_observe: {
    outcome: "could_not_observe",
    chain: "base",
    why: "Orbit's config could not be read, so no chain, operator or state directory could be resolved and no rail could be built: expected `=` after key at line 12",
    actor: "user",
  },
  not_addressable: {
    outcome: "not_addressable",
    chain: "polygon",
    why: "Orbit has no `[chains.polygon]`, so there is no chain to build a rail for — configure it and ask again",
    actor: "user",
  },
  invalid_rail: {
    outcome: "invalid_rail",
    chain: "base",
    why: "stage `mandate_signed` carries an empty `reason` — a mandatory fact that is present and blank is as useless to a reader as one that is missing",
    actor: "kit",
  },
  unreachable: {
    outcome: "unreachable",
    chain: "base",
    why: "no answer from Orbit at http://127.0.0.1:8437/api/onboarding/rail (connection refused) — the server is not running, or not on this port",
    actor: "user",
  },
  malformed: {
    outcome: "malformed",
    chain: "base",
    why: "the response at /api/onboarding/rail was HTTP 200 with an HTML body (`<!doctype html>`) — no Orbit surface serves HTML at an /api/ path, so something other than Orbit answered here",
    actor: "user",
  },
};

describe("every outcome the contract declares has an example the parser accepts", () => {
  // Derived from the contract's own vocabulary, both directions: an outcome without an example fails, and so does an
  // example for an undeclared outcome.
  const declared: string[] = [
    ...contract.emitted_by.endpoint,
    ...contract.emitted_by.consumer_only,
  ].filter((o: string) => o !== "rail");

  it("the example set is exactly the contract's non-rail outcomes", () => {
    expect(new Set(Object.keys(OUTCOME_EXAMPLES))).toEqual(new Set(declared));
  });

  for (const [name, payload] of Object.entries(OUTCOME_EXAMPLES)) {
    it(`\`${name}\` parses as an envelope`, () => {
      expect(parseEnvelope(payload, false).outcome).toBe(name);
    });
  }
});

describe("recordBody: silence serializes as ABSENCE, and the endpoint is live", () => {
  const SIGNERS = [`0x${"a".repeat(40)}`];

  it("never-asked answers put NO key on the wire — not null, not empty string", () => {
    const body = recordBody("base", { signers: SIGNERS, threshold: 1 });
    // The exact key set: a new optional that defaults to null instead of absent fails here.
    expect(Object.keys(body).sort()).toEqual(["chain", "signers", "threshold"]);
  });

  it("preserves explicit HyperEVM package scope and owner-export without a Safe-service default", () => {
    const body = recordBody("hyperevm", {signers:SIGNERS,threshold:1,packageIds:["dialectic/starter-kit"],proposalTransport:"owner_export"});
    expect(body.setup_plan).toEqual({package_ids:["dialectic/starter-kit"],proposal_transport:"owner_export"});
    expect(body).not.toHaveProperty("api_key");
    expect(body).not.toHaveProperty("payment");
  });

  it("empty-string answers are the same silence", () => {
    const body = recordBody("base", {
      signers: SIGNERS,
      threshold: 1,
      tier: "",
      preset: "",
      balanceAnchor: "",
    });
    expect(Object.keys(body).sort()).toEqual(["chain", "signers", "threshold"]);
  });

  it("given answers travel under the tool's own field names", () => {
    const body = recordBody("base", {
      signers: SIGNERS,
      threshold: 1,
      tier: "free",
      preset: "cautious",
      balanceAnchor: "10000",
    });
    expect(body).toEqual({
      chain: "base",
      signers: SIGNERS,
      threshold: 1,
      tier: "free",
      preset: "cautious",
      balance_anchor: "10000",
    });
  });

  it("allow_debt cannot travel at all — the form never asks it, so the type has no member to send", () => {
    // `RecordableInputs` has no debt member, so this asserts the wire's whole vocabulary against the never-asked rule.
    const every = recordBody("base", {
      signers: SIGNERS,
      threshold: 1,
      tier: "free",
      preset: "cautious",
      balanceAnchor: "10000",
    });
    expect(Object.keys(every)).not.toContain("allow_debt");
  });

  it("the tool recordInputs posts to is REGISTERED in the console — a rename over there goes red here", () => {
    // The SPA POSTs a path string, which is a claim about the Rust console registry; hold it against the registry's source.
    const consoleRs = readFileSync(
      fileURLToPath(new URL("../../../console.rs", import.meta.url)),
      "utf8",
    );
    expect(consoleRs).toContain('name: "record_quick_setup_inputs"');
    expect(consoleRs).toContain('name: "record_rpc_profile"');
  });
});


describe('scoped envelope transport',()=>{
 for (const [name,sample] of Object.entries<{payload:Record<string,unknown>}>(contract.samples)) {
  if (!contract.emitted_by.endpoint.includes(sample.payload.outcome)) continue;
  it(`preserves ${name} and rejects unknown or conflicting scope metadata`,()=>{
   const inner=resolve(sample.payload);
   const setup_scope={chain:inner.chain,chain_id:1,safe:'destination',address:'0x'+'1'.repeat(40)};
   const wire={...inner,setup_scope};
   expect(parseScopedEnvelope(wire)).toEqual({envelope:parseEnvelope(inner,true),setup_scope});
   for(const bad of [inner,{...wire,unexpected:true},{...wire,setup_scope:{...setup_scope,unexpected:true}},{...wire,setup_scope:{...setup_scope,chain:'other'}},{...wire,setup_scope:{...setup_scope,address:'bad'}},{...wire,outcome:'unreachable'}])expect(()=>parseScopedEnvelope(bad)).toThrow();
  });
 }
});
