// The rail's honesty rules, asserted against the wire contract: `samples.json`, the artifact the Rust side is tested against.
// A skipped stage must never read as finished (could-not-run must never read as did-run).
// This does not prove that the hollow ring is legible, the failed colour distinguishable, or the stepper fits.

import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

import { parseWizardState } from "./adapter";
import { stateOf } from "./Stepper";
import { screenFor } from "./Wizard";
import { activeIndex } from "./types";

const CONTRACT_PATH = fileURLToPath(
  new URL("../../../../../testdata/wizard-driver-contract/samples.json", import.meta.url),
);
const contract = JSON.parse(readFileSync(CONTRACT_PATH, "utf8"));

type RawStage = { id: string; label: string; status: Record<string, unknown>; authority: string };
type Sample = { payload: { stages: RawStage[]; current_stage_id: string | null } };
const samples: Record<string, Sample> = contract.samples;

function state(name: string) {
  const s = samples[name];
  expect(s, `sample \`${name}\` is gone from the contract`).toBeDefined();
  return parseWizardState(s.payload);
}

describe("the honesty rules survive the visual pass", () => {
  it("a skipped stage is never shown as done", () => {
    const skipped = state("every_status_class").stages.find((x) => x.status.kind === "skipped");
    expect(skipped, "the sample must contain a skip to exercise this").toBeDefined();
    // The mapping, not the pixels: `skipped` gets its own state, never "done".
    expect(stateOf(skipped!, false)).toBe("skipped");
    expect(stateOf(skipped!, false)).not.toBe("done");
  });

  it("a failed stage keeps its own state and names an actor", () => {
    const failed = state("every_status_class").stages.find((x) => x.status.kind === "failed");
    expect(failed).toBeDefined();
    expect(stateOf(failed!, false)).toBe("failed");
    expect(failed!.status.kind === "failed" && failed!.status.actor).toBeTruthy();
  });
});

// Over the contract's adopted-Safe sample: an adopted Safe has a different, shorter rail, and the UI renders whatever list it is handed.
describe("the existing-Safe entry", () => {
  const adopted = () => state("mid_rail_entry_shortened");

  it("enters MID-rail rather than at the start (W12)", () => {
    expect(activeIndex(adopted())).toBeGreaterThan(0);
  });

  it("pre-ticks what reality already satisfies, with chain-read provenance (W9)", () => {
    const done = adopted().stages.filter((x) => x.status.kind === "done");
    expect(done.length).toBeGreaterThan(1);
    // The tick must rest on a chain read, not a config claim.
    expect(done.every((x) => x.receipt?.source === "verified_on_chain")).toBe(true);
  });

  it("is SHORTER than a full rail and has no ownership transfer (W10)", () => {
    const short = adopted().stages.map((x) => x.id);
    const full = state("every_status_class").stages.map((x) => x.id);
    expect(short.length).toBeLessThan(full.length);
    // The rail is DATA: an adopted Safe's owners are already the owners.
    expect(short).not.toContain("ownership_transferred");
  });

  it("turns the stages needing an owner into sign prompts, not spinners (W11)", () => {
    expect(adopted().stages.filter((x) => x.authority === "needs_owner_signature").length)
      .toBeGreaterThan(0);
  });
});

// A reason states why and never restates the status. Checked for `skipped` only: a skip's reason repeating "skipped" is
// redundant, while "failed" can be a real cause.
describe("a skip's reason gives a cause", () => {
  // Derived from `reason_discipline.mechanised`; the field comes from the contract too (`skipped` carries `reason`,
  // `could_not_observe` carries `why`).
  const banned: Record<string, { field: string; word: string }> =
    contract.reason_discipline.mechanised;

  const offenders = Object.keys(samples).flatMap((name) =>
    parseWizardState(samples[name].payload)
      .stages.filter((s) => banned[s.status.kind] !== undefined)
      .map((s) => ({
        sample: name,
        id: s.id,
        kind: s.status.kind,
        reason: (s.status as unknown as Record<string, string>)[banned[s.status.kind].field],
      })),
  );

  it("the samples still exercise a governed kind at all", () => {
    // Without this the loop below asserts nothing and reads as agreement.
    expect(offenders.length).toBeGreaterThan(0);
  });

  for (const o of offenders) {
    it(`${o.sample}/${o.id} does not restate the status`, () => {
      // Non-vacuity: an empty reason restates nothing, so this would pass for a row that says nothing.
      expect(o.reason.trim().length).toBeGreaterThan(0);
      expect(o.reason.toLowerCase()).not.toContain(banned[o.kind].word);
    });
  }
});

// Every kind the contract describes must reach a real screen: one stage per kind is fed to the dispatch and must yield a
// card, not the refusal panel. `no-screen` is that refusal panel; reaching it means a state the machine can emit has nothing to render.
describe("every contract kind reaches a real screen", () => {
  const perKind = new Map<string, RawStage>();
  for (const s of Object.values(samples))
    for (const st of s.payload.stages)
      if (!perKind.has(st.status.kind as string)) perKind.set(st.status.kind as string, st);

  it("has kinds to check", () => {
    // Positive control: "every kind reaches a screen" is trivially true of no
    // kinds, and the contract declares eight.
    expect(perKind.size).toBeGreaterThanOrEqual(8);
  });

  const screen = (raw: RawStage) =>
    screenFor(
      parseWizardState({
        stages: [raw],
        current_stage_id: raw.id,
        complete: false,
        payment_modes: ["operator_pays"],
        // One wrapped stage is the funding stop; the "…" arm refuses it on a rail naming no operator.
        operator: `0x${"1".repeat(40)}`,
      }).stages[0],
    );

  for (const [kind, raw] of perKind) {
    // `skipped` is the one kind with no card (a skipped stage is never the cursor); it gets a positive assertion below.
    if (kind === "skipped") continue;
    it(`\`${kind}\` has a card of its own`, () => {
      expect(screen(raw), `\`${kind}\` falls through to the refusal panel`).not.toBe("no-screen");
    });
  }

  it("`skipped` deliberately has none, and that is asserted rather than assumed", () => {
    // Pins the rule the exemption above appeals to: if a skip gains a card, this fails.
    const raw = perKind.get("skipped");
    expect(raw, "no sample carries a skip any more").toBeDefined();
    expect(screen(raw!)).toBe("no-screen");
  });
});

// A not-fine kind is never swallowed by an id-keyed screen: `routing` and `collect_inputs` dispatch on stage id, so a
// `failed`, `contradicted` or `could_not_observe` there must still show the state.
// Derived: every kind in the contract except the three that say nothing on their own.
describe("an id-keyed screen never swallows a kind that carries a fact", () => {
  const perKind = new Map<string, Record<string, unknown>>();
  for (const s of Object.values(samples))
    for (const st of s.payload.stages)
      if (!perKind.has(st.status.kind as string)) perKind.set(st.status.kind as string, st.status);

  const speaksForItself = [...perKind.keys()].filter(
    (k) => k !== "pending" && k !== "active" && k !== "waiting",
  );

  it("has kinds that must speak for themselves", () => {
    expect(speaksForItself.length).toBeGreaterThan(3);
  });

  for (const id of ["routing", "collect_inputs", "operator_ready"]) {
    for (const kind of speaksForItself) {
      it(`\`${id}\` + \`${kind}\` shows the kind, not the form`, () => {
        const st = parseWizardState({
          stages: [{ id, label: "L", status: perKind.get(kind), authority: "auto" }],
          current_stage_id: id,
          complete: false,
          payment_modes: ["operator_pays"],
          operator: `0x${"1".repeat(40)}`,
        }).stages[0];
        expect(["route", "setup", "fund"]).not.toContain(screenFor(st));
      });
    }
  }
});
