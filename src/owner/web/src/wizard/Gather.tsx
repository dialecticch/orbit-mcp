// Shared validation for Quiet setup questions.
// Legacy decision-budget helpers below are not screen or milestone counts.

import { getAddress } from "viem";
import type { PaymentMode } from "./types";

export interface GatherAnswers {
  hasSafe: boolean;
  safeAddress: string;
  /// Private/paid (recommended) or public (fragile/slow). Asked before signers.
  rpcProfile: "private" | "public";
  rpcUrl: string;
  signers: string[];
  threshold: number;
  tier: "free" | "basic" | "pro";
  /// The anchor question: how much value will be kept on the Safe, as a plain decimal string. The browser validates
  /// the shape and passes it through; the machine's own parser does the money math.
  balanceAnchor: string;
  /// The `id` of a served tier, never a UI-defined one. A string because the browser holds no tier enum;
  /// the record boundary validates and normalizes the spelling.
  preset: string;
}

/// A cost row on the review screen.
///
/// Either an exact amount the machine quoted, or an estimate that carries its bound; an unbounded estimate is unwritable.
export type CostRow =
  | { kind: "exact"; label: string; amount: string; note?: string }
  | { kind: "estimate"; label: string; upTo: string; note?: string };

/// Whether payment mode is a decision stop, decided by the machine (see `curator_x402::payment_modes`).
///
/// With one mode there is no choice to present, so it costs zero stops; with two the user picks.
export function d6IsAStop(modes: PaymentMode[]): boolean {
  return modes.length > 1;
}

/// The one-line statement shown when D6 is not a stop.
export function d6Line(modes: PaymentMode[]): string {
  if (modes.length !== 1) {
    throw new Error("d6Line is for the single-mode case; use the chooser otherwise");
  }
  return modes[0] === "operator_pays"
    ? "If a data credential is needed, your agent pays from the funds you send it next."
    : "If a data credential is needed, you pay from your own wallet at the payment step.";
}

/// The budget table: one row per user decision stop, mirroring the spec's stop table.
///
/// No total is written anywhere; every consumer, the progress indicator included, reads the count off this table.
export const STOP_TABLE: { stop: string; counts: (modes: PaymentMode[]) => number }[] = [
  { stop: "D2 Safe have/new", counts: () => 1 },
  { stop: "D-rpc connection profile", counts: () => 1 },
  { stop: "D3 signers + threshold", counts: () => 1 },
  { stop: "D4 tier", counts: () => 1 },
  { stop: "D5 balance anchor B", counts: () => 1 },
  { stop: "D5 preset pick", counts: () => 1 },
  // 1 iff the machine offers a real choice, else 0.
  { stop: "D6 payment", counts: (modes) => (d6IsAStop(modes) ? 1 : 0) },
  { stop: "review confirm", counts: () => 1 },
];

/// The stop count for this configuration, read off the table.
export function stopCount(modes: PaymentMode[]): number {
  return STOP_TABLE.reduce((n, row) => n + row.counts(modes), 0);
}

function isAddress(v: string): boolean {
  return /^0x[0-9a-fA-F]{40}$/.test(v.trim());
}

/// Every reason these answers cannot be submitted, as sentences.
///
/// A list rather than a boolean so the form can say which answer is wrong.
export function ownerAddressProblem(value: string): string | null {
  const v=value.trim();
  if (!isAddress(v) || /^0x0{39}[01]$/i.test(v)) return "Enter a valid approval key address; zero and reserved addresses cannot be approval keys.";
  if (getAddress(v.toLowerCase()) !== v) return "Use the full checksum address exactly as your wallet shows it, including uppercase letters.";
  return null;
}
export function validOwnerAddress(value: string): boolean {
  return ownerAddressProblem(value) === null;
}

export function gatherProblems(a: GatherAnswers): string[] {
  const out: string[] = [];
  if (a.hasSafe && !isAddress(a.safeAddress)) {
    out.push("The wallet address needs to be a 0x address, 40 characters after the 0x.");
  }
  if (a.rpcProfile !== "private" && a.rpcProfile !== "public") {
    out.push("Pick a private connection (recommended) or a public one.");
  }
  if (a.rpcProfile === "private") {
    const u = a.rpcUrl.trim();
    if (!/^https?:\/\/\S+$/.test(u)) {
      out.push("A private connection needs an address starting with https:// — from Alchemy, Infura or any other provider.");
    }
  }
  const bad = a.signers.filter((s) => s.trim() !== "" && !validOwnerAddress(s));
  if (bad.length > 0) {
    out.push(`${bad.length === 1 ? "An owner address is" : `${bad.length} owner addresses are`} invalid. ${[...new Set(bad.map(ownerAddressProblem))].join(" ")}`);
  }
  const filled = a.signers.filter((s) => s.trim() !== "");
  if (filled.length === 0) {
    out.push("Add at least one approval key — these are the addresses that will control the wallet.");
  }
  // Checked before the money moment because the chain checks it after: a duplicated owner reverts at Safe deployment.
  // Case-insensitive: 0xAB and 0xab are one wallet.
  const seen = new Set<string>();
  const dupes = new Set<string>();
  for (const s of filled) {
    const k = s.trim().toLowerCase();
    if (seen.has(k)) dupes.add(s.trim());
    seen.add(k);
  }
  if (dupes.size > 0) {
    out.push(
      `${dupes.size === 1 ? "An owner address is" : `${dupes.size} owner addresses are`} listed twice — each approval key can only be listed once.`,
    );
  }
  if (!Number.isInteger(a.threshold) || a.threshold < 1) {
    out.push("Require a whole number of signatures, at least one.");
  }
  if (filled.length > 0 && a.threshold > filled.length) {
    out.push(
      `You asked for ${a.threshold} signatures from ${filled.length} owner${filled.length === 1 ? "" : "s"} — the wallet could never be used.`,
    );
  }
  // Shape only: a positive decimal. Zero is refused because every preset cap is a fraction of it;
  // the machine's parser remains the authority.
  if (a.tier !== "free") {
  const anchor = a.balanceAnchor.trim();
  if (anchor === "") {
    out.push("Say how much value the agent will manage — the safety caps are sized from it.");
  } else if (!/^\d+(\.\d+)?$/.test(anchor) || Number(anchor) === 0) {
    out.push(
      "The amount to manage needs to be a plain positive number, like 10000 or 2500.50.",
    );
  }
  if (a.preset.trim() === "") {
    out.push("Pick one of the three safety presets — they size what the agent may do alone.");
  }
  }
  return out;
}

export function TierChoice({
  tier,
  onChange,
}: {
  tier: GatherAnswers["tier"];
  onChange: (t: GatherAnswers["tier"]) => void;
}) {
  return (
    <fieldset className="wz-field">
      <legend className="wz-legend">Plan</legend>
      <label className="wz-choice">
        <input type="radio" checked={tier === "free"} onChange={() => onChange("free")} />
        <span>
          <strong>Free</strong> — swaps and the starter kit. No subscription.
        </span>
      </label>
      <p className="wz-small wz-muted">
        Paid plans add more package instructions. You can change this later; upgrading is its own
        flow.
      </p>
    </fieldset>
  );
}
