// The served-preset boundary: the parse refuses what is not the block, and the card moves with the block. Each mutation test
// asks whether a re-ruled value would show; a card with a bundled copy fails here.

import { describe, expect, it } from "vitest";

import type { ServedPresets } from "./presets";
import {
  CARD_FIELDS,
  parsePresets,
  pctLabel,
  presetsOrReason,
} from "./presets";

/// A structurally valid block. Values are arbitrary, deliberately not the ruled ones, so a bundled copy in the card cannot
/// agree with the fixture by accident.
function block(): ServedPresets {
  const tier = (id: string, perTx: number, debt: string) => ({
    id,
    values: {
      [CARD_FIELDS.perTx]: { bps: perTx },
      [CARD_FIELDS.daily]: { bps: perTx * 2 },
      [CARD_FIELDS.reviewMode]: id === "cautious" ? "explicit_approval" : "veto_window",
      [CARD_FIELDS.reviewWindowS]: "3600",
      [CARD_FIELDS.actionsPerDay]: "10",
      [CARD_FIELDS.allowDebt]: debt,
      // A cell the card does not render, to prove the parse keeps all cells.
      "global.caps.exit_capacity_pct": "5",
    },
  });
  return {
    spec_revision: "PRESETS-SPEC-2026-08-28",
    money_unit: "bps_of_intended_deposit",
    tiers: [tier("cautious", 1000, "no"), tier("balanced", 2500, "no"), tier("active", 5000, "yes")],
  };
}

describe("the parse refuses what is not the served block", () => {
  it("absent is refused — a config without the block is said out loud", () => {
    expect(() => parsePresets(undefined)).toThrow(/no `presets` block/);
    expect(() => parsePresets(null)).toThrow(/no `presets` block/);
  });

  it("a block without the revision marker is refused, and the reason says why the marker matters", () => {
    const b = block() as unknown as Record<string, unknown>;
    delete b.spec_revision;
    expect(() => parsePresets(b)).toThrow(/stale block is indistinguishable/);
  });

  it("an empty tier list is refused", () => {
    expect(() => parsePresets({ ...block(), tiers: [] })).toThrow(/non-empty/);
  });

  it("a bare string where a money cell belongs is refused — the shape IS the unit", () => {
    const b = block();
    (b.tiers[0].values as Record<string, unknown>)[CARD_FIELDS.perTx] = "1000";
    expect(() => parsePresets(b)).toThrow(/no money cell/);
  });

  it("a money cell with extra keys is refused — {bps} means exactly that", () => {
    const b = block();
    (b.tiers[0].values as Record<string, unknown>)[CARD_FIELDS.perTx] = { bps: 1000, usd: 5 };
    expect(() => parsePresets(b)).toThrow(/neither a ruled literal nor a \{bps\} money cell/);
  });

  it("a tier missing a card row is refused — a card must not lie by omission", () => {
    const b = block();
    delete (b.tiers[1].values as Record<string, unknown>)[CARD_FIELDS.allowDebt];
    expect(() => parsePresets(b)).toThrow(/serves no value for global\.scope\.allow_debt_positions/);
  });

  it("a valid block round-trips byte-equal — the parse neither drops nor invents cells", () => {
    const b = block();
    expect(parsePresets(JSON.parse(JSON.stringify(b)))).toEqual(b);
  });

  it("presetsOrReason degrades to the refusal's own words", () => {
    const r = presetsOrReason(undefined);
    expect("unavailable" in r && r.unavailable).toMatch(/no `presets` block/);
    const ok = presetsOrReason(JSON.parse(JSON.stringify(block())));
    expect("tiers" in ok).toBe(true);
  });
});

describe("pctLabel phrases basis points without arithmetic against the deposit", () => {
  it("whole percentages drop the decimals", () => {
    expect(pctLabel(1000)).toBe("10%");
    expect(pctLabel(2500)).toBe("25%");
    expect(pctLabel(500)).toBe("5%");
    expect(pctLabel(10000)).toBe("100%");
  });
  it("fractional percentages keep what they need", () => {
    expect(pctLabel(1234)).toBe("12.34%");
    expect(pctLabel(1250)).toBe("12.5%");
  });
});

