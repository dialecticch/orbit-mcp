// The preset columns as the machine serves them on `/api/config` from Orbit's one producer (`presets::served()`). This module
// parses strictly at the boundary and hands the form a shape it can render without defining a preset value of its own.
// A block that is not exactly the served shape is refused with the reason, so a partial column is never shown as a whole one.

/// One money cell: a fraction of the intended deposit, in basis points.
///
/// Served as `{"bps": N}` objects because the interview fields under the same ids take absolute amounts; the parser refuses a
/// bare string where a money object belongs.
export interface MoneyCell {
  bps: number;
}

export interface ServedTier {
  /// "cautious" | "balanced" | "active" — the enum's own serde name, kept a string so the browser holds no tier enum of its own.
  id: string;
  /// The ruled cells, keyed by interview field id. Money cells are [`MoneyCell`]s; everything else is a string.
  values: Record<string, string | MoneyCell>;
  /// The wait between actions this care level sets, in seconds (one of the module's offered values).
  wait_seconds?: number;
}

export interface ServedPresets {
  /// The ruling this block came from. Required: a block without one is refused.
  spec_revision: string;
  money_unit: string;
  tiers: ServedTier[];
}

/// The field ids the cards render. Everything else in `values` rides along unrendered; the parse keeps all cells.
export const CARD_FIELDS = {
  perTx: "global.caps.per_tx",
  daily: "global.caps.daily_deployment",
  reviewMode: "global.review.mode",
  reviewWindowS: "global.review.window_s",
  actionsPerDay: "global.cadence.max_actions_per_day",
  allowDebt: "global.scope.allow_debt_positions",
  // Optional: not in `parsePresets`'s required cells, so an older served block (no perp column) still parses.
  perpLeverage: "global.caps.max_perp_leverage",
} as const;

function isMoneyCell(v: unknown): v is MoneyCell {
  return (
    typeof v === "object" &&
    v !== null &&
    !Array.isArray(v) &&
    Object.keys(v).length === 1 &&
    typeof (v as { bps?: unknown }).bps === "number" &&
    Number.isFinite((v as { bps: number }).bps)
  );
}

/// Parse the served block, or throw with the reason it is not the block.
///
/// `raw` is `config.presets` verbatim; an absent block is refused too.
export function parsePresets(raw: unknown): ServedPresets {
  if (raw === undefined || raw === null) {
    throw new Error("the config carries no `presets` block");
  }
  if (typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error("`presets` is not an object");
  }
  const b = raw as Record<string, unknown>;
  if (typeof b.spec_revision !== "string" || b.spec_revision === "") {
    throw new Error(
      "`presets.spec_revision` is missing — without the ruling marker a stale block is indistinguishable from the current one",
    );
  }
  if (typeof b.money_unit !== "string") {
    throw new Error("`presets.money_unit` is missing");
  }
  if (!Array.isArray(b.tiers) || b.tiers.length === 0) {
    throw new Error("`presets.tiers` is not a non-empty array");
  }
  const tiers = b.tiers.map((t, i) => {
    if (typeof t !== "object" || t === null || Array.isArray(t)) {
      throw new Error(`presets.tiers[${i}] is not an object`);
    }
    const tier = t as Record<string, unknown>;
    if (typeof tier.id !== "string" || tier.id === "") {
      throw new Error(`presets.tiers[${i}].id is missing`);
    }
    if (typeof tier.values !== "object" || tier.values === null || Array.isArray(tier.values)) {
      throw new Error(`presets.tiers[${i}].values is not an object`);
    }
    const values: Record<string, string | MoneyCell> = {};
    for (const [k, v] of Object.entries(tier.values as Record<string, unknown>)) {
      if (typeof v === "string") {
        values[k] = v;
      } else if (isMoneyCell(v)) {
        values[k] = v;
      } else {
        throw new Error(
          `presets.tiers[${i}].values["${k}"] is neither a ruled literal nor a {bps} money cell`,
        );
      }
    }
    // The card's own rows must exist, each with the shape the card renders; other cells in `values` may come and go.
    for (const field of [CARD_FIELDS.perTx, CARD_FIELDS.daily]) {
      if (!isMoneyCell(values[field])) {
        throw new Error(`presets.tiers[${i}] serves no money cell for ${field}`);
      }
    }
    for (const field of [
      CARD_FIELDS.reviewMode,
      CARD_FIELDS.reviewWindowS,
      CARD_FIELDS.actionsPerDay,
      CARD_FIELDS.allowDebt,
    ]) {
      if (typeof values[field] !== "string") {
        throw new Error(`presets.tiers[${i}] serves no value for ${field}`);
      }
    }
    const wait = typeof tier.wait_seconds === "number" && Number.isInteger(tier.wait_seconds) && tier.wait_seconds > 0 ? tier.wait_seconds : undefined;
    return { id: tier.id, values, ...(wait !== undefined ? { wait_seconds: wait } : {}) };
  });
  return { spec_revision: b.spec_revision, money_unit: b.money_unit, tiers };
}

/// "1000 bps" → "10%", "2500" → "25%", "12.34%" when it is not whole.
///
/// Display only: no arithmetic against the deposit happens in the browser.
export function pctLabel(bps: number): string {
  const pct = bps / 100;
  return `${Number.isInteger(pct) ? pct : pct.toFixed(2).replace(/0+$/, "").replace(/\.$/, "")}%`;
}

/// The parsed block, or the refusal's own words as the `unavailable` reason the form shows, so a malformed block degrades to a sentence.
export function presetsOrReason(raw: unknown): ServedPresets | { unavailable: string } {
  try {
    return parsePresets(raw);
  } catch (e) {
    return { unavailable: (e as Error).message };
  }
}
