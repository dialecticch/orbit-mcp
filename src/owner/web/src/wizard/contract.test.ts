// The shared wizard-driver contract, consumed.
//
// `testdata/wizard-driver-contract/samples.json` is read from disk and parsed verbatim; the driver endpoint's tests
// assert its responses match the same shapes. This file does not paraphrase the samples, so the contract has one description.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { parseWizardState } from "./adapter";
import { d6Line } from "./Gather";
import type { PaymentMode } from "./types";
import { stateOf } from "./Stepper";

/// The wire shape as it sits in the contract file, deliberately loose: raw payloads include ones the adapter must refuse.
interface RawStage {
  id: string;
  label: string;
  status: { kind: string } & Record<string, unknown>;
  authority: string;
  receipt?: { source: string } & Record<string, unknown>;
}

const CONTRACT = fileURLToPath(
  new URL("../../../../../testdata/wizard-driver-contract/samples.json", import.meta.url),
);
const contract = JSON.parse(readFileSync(CONTRACT, "utf8"));

describe("the shared driver contract", () => {
  it("is reachable from here", () => {
    // Positive control: assertions below are vacuous against an empty object.
    expect(Object.keys(contract.samples).length).toBeGreaterThan(2);
    expect(Object.keys(contract.must_be_refused).length).toBeGreaterThan(3);
  });

  for (const [name, sample] of Object.entries<{ why: string; payload: unknown }>(
    contract.samples,
  )) {
    it(`accepts sample \`${name}\``, () => {
      const state = parseWizardState(sample.payload);
      expect(state.stages.length).toBeGreaterThan(0);
    });
  }

  for (const [name, bad] of Object.entries<{ why: string; payload: unknown }>(
    contract.must_be_refused,
  )) {
    if (name.startsWith("$")) continue;
    it(`REFUSES \`${name}\` — ${bad.why.split(".")[0]}`, () => {
      // Refusal is the contract: repairing would put a confident wrong value on screen.
      expect(() => parseWizardState(bad.payload)).toThrow();
    });
  }
});

describe("the contract's own kind list, derived — never a copy of it", () => {
  // Both renderer suites derive the kind list from this file, so a kind added to the contract fails any renderer lacking a case for it.
  const stages = Object.values<{ payload: { stages: RawStage[] } }>(contract.samples as never)
    .flatMap((s) => s.payload.stages);
  const kinds = [...new Set(stages.map((s) => s.status.kind))].sort();

  it("exercises enough kinds for the rest of this file to mean anything", () => {
    // A floor, not an equality: adding a kind changes the contract, not a number here. A floor of nothing is vacuous.
    expect(kinds.length, `the contract exercises only ${kinds.join(", ")}`).toBeGreaterThanOrEqual(7);
  });

  for (const kind of kinds) {
    it(`the stepper has a visual state for \`${kind}\``, () => {
      const st = parseWizardState({
        stages: [stages.find((s) => s.status.kind === kind)],
        current_stage_id: null,
        payment_modes: ["operator_pays"],
        // One wrapped stage is the funding stop, which is refused on a rail naming no operator, so these wrappers carry a wallet.
        operator: `0x${"1".repeat(40)}`,
        complete: false,
      }).stages[0];
      // The three could-not-happen kinds never wear the tick.
      const visual = stateOf(st, false);
      // Only `done` may wear the tick; stated generally so new kinds are covered.
      if (kind !== "done") {
        expect(visual, `\`${kind}\` renders as done`).not.toBe("done");
      }
      expect(visual).toBeTruthy();
    });
  }
});

describe("the facts the contract requires survive the boundary", () => {
  // The harness does not render: it proves the adapter keeps these values on the way in. The text renderer asserts the rendering half.
  const verbatim: Record<string, string[]> = contract.required_facts.verbatim;

  it("is reading a non-empty rule set", () => {
    expect(Object.keys(verbatim).length).toBeGreaterThan(3);
  });

  for (const [name, sample] of Object.entries<{ payload: { stages: RawStage[] } }>(
    contract.samples as never,
  )) {
    it(`\`${name}\` keeps every required fact in the model`, () => {
      const parsed = parseWizardState(sample.payload);
      let checked = 0;
      sample.payload.stages.forEach((raw, i) => {
        const st = parsed.stages[i];
        for (const f of verbatim[`status.${raw.status.kind}`] ?? []) {
          checked++;
          expect(JSON.stringify(st.status), `status.${f}`).toContain(
            (raw.status as Record<string, string>)[f],
          );
        }
        for (const f of verbatim[`receipt.${raw.receipt?.source}`] ?? []) {
          checked++;
          expect(JSON.stringify(st.receipt), `receipt.${f}`).toContain(
            (raw.receipt as unknown as Record<string, string>)[f],
          );
        }
      });
      // Per-sample positive control: something must be checked wherever something applies.
      if (sample.payload.stages.some((r) => verbatim[`status.${r.status.kind}`])) {
        expect(checked).toBeGreaterThan(0);
      }
    });
  }
});

describe("the contract file itself stays comprehensive", () => {
  // Enumerates on purpose: the question is whether the contract covers the type space. A file that stopped exercising
  // `from_disk_receipt` would make the provenance tests vacuous.
  const all = Object.values<{ payload: { stages: RawStage[] } }>(
    contract.samples as never,
  ).flatMap((s) => s.payload.stages);

  it("exercises both authority values and all three provenances", () => {
    expect(new Set(all.map((s) => s.authority))).toEqual(
      new Set(["auto", "needs_owner_signature"]),
    );
    const sources = new Set(all.map((s) => s.receipt?.source).filter(Boolean));
    for (const s of ["verified_on_chain", "from_disk_receipt", "unverified"]) {
      expect(sources, `no sample carries provenance \`${s}\``).toContain(s);
    }
  });
});

/** The key prefix marking a declared name at the root of a payload rather than inside a stage. */
const PAYLOAD_NS = "payload.";

/** The tokens a payload-level field contributes across every sample: a list contributes each entry, a string itself, `null` or absent nothing. */
function payloadTokens(field: string): Set<string> {
  const out = new Set<string>();
  for (const s of Object.values<{ payload: Record<string, unknown> }>(
    contract.samples as never,
  )) {
    const v = s.payload[field];
    if (Array.isArray(v)) {
      for (const x of v) if (typeof x === "string") out.add(x);
    } else if (typeof v === "string") {
      out.add(v);
    }
  }
  return out;
}

describe("the closed vocabularies, checked both ways against the data", () => {
  // The declaration is asserted equal to what the samples exercise, in both directions: declared-but-never-exercised fails.
  const vocab: Record<string, string[]> = contract.vocabularies;
  const stages = Object.values<{ payload: { stages: RawStage[] } }>(
    contract.samples as never,
  ).flatMap((s) => s.payload.stages);

  // Extractors for names inside a stage: what this suite can read. A declared name with no extractor fails below.
  const stageLevel: Record<string, Set<string>> = {
    actor: new Set(
      stages.map((s) => (s.status as Record<string, unknown>).actor).filter(Boolean) as string[],
    ),
    authority: new Set(stages.map((s) => s.authority)),
    receipt_source: new Set(
      stages.map((s) => s.receipt?.source).filter(Boolean) as string[],
    ),
  };

  // The key list is derived from the file, never restated here.
  const declaredKeys = Object.keys(vocab).filter((k) => !k.startsWith("$"));
  it("is reading a plausible set of declared vocabularies", () => {
    expect(declaredKeys.length).toBeGreaterThanOrEqual(3);
  });

  for (const key of declaredKeys) {
    it(`\`${key}\` is declared exactly as the samples exercise it`, () => {
      const field = key.startsWith(PAYLOAD_NS) ? key.slice(PAYLOAD_NS.length) : null;
      const actual =
        field === null
          ? // A declared name nothing extracts fails instead of comparing against an empty set.
            (stageLevel[key] ??
              (() => {
                throw new Error(
                  `vocabularies.${key} is declared and nothing here extracts it. Give it an ` +
                    `extractor, or name it \`${PAYLOAD_NS}${key}\` if it lives at the root of ` +
                    `the payload`,
                );
              })())
          : payloadTokens(field);
      expect(new Set(vocab[key]), `vocabularies.${key}`).toEqual(actual);
    });
  }

  it("the adapter accepts every declared actor", () => {
    // A vocabulary the samples agree with and this side refuses would be read differently by the two implementations.
    for (const actor of vocab.actor) {
      const parsed = parseWizardState({
        stages: [
          {
            id: "proposer_set",
            label: "Register the operator as proposer",
            status: { kind: "failed", reason: "the tx-service is down", actor },
            authority: "auto",
          },
        ],
        current_stage_id: null,
        payment_modes: ["operator_pays"],
        complete: false,
      });
      expect(parsed.stages[0].status.kind === "failed" && parsed.stages[0].status.actor).toBe(actor);
    }
  });
});

describe("the anchored cross product, both directions", () => {
  // `status.<kind>.actor.<token>` anchors are checked declared-to-exercised and back, like `vocabularies`.
  const anchored: Record<string, unknown> = contract.required_facts.anchored;
  const stages = Object.values<{ payload: { stages: RawStage[] } }>(
    contract.samples as never,
  ).flatMap((s) => s.payload.stages);
  const pairs = new Set(
    stages
      .filter((s) => (s.status as Record<string, unknown>).actor)
      .map((s) => `${s.status.kind}.${(s.status as Record<string, string>).actor}`),
  );
  const kindsCarryingAnActor = new Set(
    [...pairs].map((p) => p.slice(0, p.lastIndexOf("."))),
  );
  // Selected by shape (`status.<kind>.actor.<token>`), not by excluding known metadata names.
  const keys = Object.keys(anchored).filter((k) => /^status\.[a-z_]+\.actor\.[a-z_]+$/.test(k));
  // The payload shape. A shape match is a whitelist, so a new shape falls through unless a row below covers it.
  const payloadKeys = Object.keys(anchored).filter((k) =>
    /^payload\.[a-z_]+\.[a-z_]+$/.test(k),
  );
  // Anything that is neither prose, configuration, nor an anchored shape fails loudly.
  const metadata = new Set(["unit", "constant"]);
  const unclassified = Object.keys(anchored).filter(
    (k) =>
      !k.startsWith("$") &&
      !metadata.has(k) &&
      !keys.includes(k) &&
      !payloadKeys.includes(k),
  );

  it("has data to check at all", () => {
    expect(pairs.size).toBeGreaterThan(0);
    expect(keys.length).toBeGreaterThan(0);
  });

  it("anchors no shape this suite would silently skip", () => {
    expect(unclassified, "declared, and no selector here picks it up").toEqual([]);
  });

  for (const key of payloadKeys) {
    it(`\`${key}\` anchors the payment statement on both halves`, () => {
      const [, field, token] = key.split(".");
      expect(anchored[key], `unknown anchor for ${key}`).toBe("agent_pays_not_the_reader");
      expect(field, `no unit is declared for ${key}`).toBe("payment_modes");

      // The unit: the single producer of this side's payment sentence, a pure string function anchorable like the text rail's line.
      const fragment = d6Line([token as PaymentMode]).toLowerCase();

      expect(fragment, `${key}: the fragment does not attribute payment to the agent`).toContain(
        "agent pays",
      );
      // The teeth: catches a renderer telling the reader they pay when the operator does. Person does not discriminate.
      for (const claim of ["you pay", "you will pay", "your wallet", "your own wallet"]) {
        expect(fragment, `${key}: the fragment tells the READER they pay`).not.toContain(claim);
      }

      // Declared to exercised: a token no sample uses makes this row run over nothing.
      expect(payloadTokens(field), `${key} has no positive half`).toContain(token);
    });
  }

  it("every payment mode the samples exercise is anchored", () => {
    // Exercised to declared: a mode with no entry has unchecked wording.
    for (const token of payloadTokens("payment_modes")) {
      expect(payloadKeys).toContain(`payload.payment_modes.${token}`);
    }
  });

  for (const key of keys) {
    it(`\`${key}\` is exercised on both halves`, () => {
      const [, kind, , token] = key.split(".");
      // A vacuous half is fixed by adding a sample, never by deleting the check.
      expect(pairs, `${key} has no positive half`).toContain(`${kind}.${token}`);
      const constant: Record<string, string> =
        (anchored.constant as Record<string, string>) ?? {};
      const declared = constant[`status.${kind}.actor`];
      if (declared !== undefined) {
        expect(declared).toBe(token);
      } else {
        // Catches a swapped mapping. A constant is declared, never inferred from an empty set.
        const negative = [...pairs].some(
          (p) => p.startsWith(`${kind}.`) && p !== `${kind}.${token}`,
        );
        expect(negative, `${key} has no negative half`).toBe(true);
      }
    });
  }

  for (const kind of kindsCarryingAnActor) {
    it(`\`${kind}\` carries an actor, so it is anchored`, () => {
      expect(keys).toContain(`status.${kind}.actor.user`);
    });
  }
});

describe("the cursor may only overwrite the state that says nothing", () => {
  // A stage's status rendering is a function of its `status.kind`, never of whether it is the cursor.
  // The cursor may only replace `upcoming`; `current` decorates `pending`, `active` and `waiting`. No kind list, so new kinds are covered.
  const stages = Object.values<{ payload: { stages: RawStage[] } }>(
    contract.samples as never,
  ).flatMap((s) => s.payload.stages);
  const byKind = new Map<string, RawStage>();
  for (const s of stages) if (!byKind.has(s.status.kind)) byKind.set(s.status.kind, s);

  const states = (raw: RawStage) => {
    const st = parseWizardState({
      stages: [raw],
      current_stage_id: null,
      payment_modes: ["operator_pays"],
      operator: `0x${"1".repeat(40)}`,
      complete: false,
    }).stages[0];
    return { off: stateOf(st, false), on: stateOf(st, true) };
  };
  for (const [kind, raw] of byKind) {
    it(`\`${kind}\``, () => {
      const { off, on } = states(raw);
      if (on !== off) {
        expect(on, `the cursor changed \`${kind}\` into something other than "current"`).toBe(
          "current",
        );
        expect(off, `the cursor overwrote \`${kind}\`'s own state "${off}"`).toBe("upcoming");
      }
    });
  }

  it("the cursor does something at all", () => {
    // The mirror: a `stateOf` ignoring `isCurrent` would pass everything above. Computed here so it holds in any test order.
    expect([...byKind.values()].some((raw) => { const { off, on } = states(raw); return on !== off; })).toBe(true);
  });
});
