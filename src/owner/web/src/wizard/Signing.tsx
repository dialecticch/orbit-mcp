import { useState } from "react";
// Owner approval steps follow the rail; each may require multiple signatures.

import type { Stage } from "./types";
import type { ServedPresets } from "./presets";
import { MandateLimits } from "./MandateLimits";
import { setupPackageLine, setupPackageName, setupPackageOrder } from "./PackageSelection";

export interface SignatureRow {
  id: string;
  label: string;
  done: boolean;
  current: boolean;
}

/// The sitting's ledger: every signature the rail says an owner owes, in rail order. `skipped` sign-stages are excluded:
/// a skip is not a signature to make. The skip stays visible on the rail and timeline with its reason.
export function signatureLedger(stages: Stage[], currentId: string | null): SignatureRow[] {
  return stages
    .filter((st) => st.authority === "needs_owner_signature" && st.status.kind !== "skipped")
    .map((st) => ({
      id: st.id,
      label: st.label,
      done: st.status.kind === "done",
      current: st.id === currentId,
    }));
}

// Count approval stages, not wallet signatures or remaining setup work.
export function sittingHeadline(ledger: SignatureRow[]): string {
  const owed = ledger.filter((r) => !r.done).length;
  if (owed === 0) return "All approvals done";
  return `${owed} approval${owed === 1 ? "" : "s"} left`;
}

/// What the owner does at this signature, in their words.
export function ownerSignSentence(id: string): string {
  switch (id) {
    case "mandate_signed": return "You sign the rules that set what your agent may do.";
    case "batch_proposed": return "You approve and run the setup in your Safe app.";
    default: return "This step needs your approval.";
  }
}

/** Said once, under what the agent can use, before the setup that creates the wallet's limits is approved. */
export const SWAP_FEE_LINE = "Swaps may pay a fee, depending on your Orbit plan. Your agent shows it before each swap.";
/** Adding a network: kept once the spending-plan summary said the line for that network, so the Approve screen doesn't repeat it. */
export const swapFeeSaidKey = (chain: string) => `orbit:swap-fee-said:${chain}`;
export function markSwapFeeSaid(chain: string) { try { localStorage.setItem(swapFeeSaidKey(chain), "yes"); } catch { /* the Approve screen then says it */ } }
export function swapFeeSaid(chain: string): boolean { try { return localStorage.getItem(swapFeeSaidKey(chain)) === "yes"; } catch { return false; } }
export const LIMITS_PURPOSE = "Limits cap what your agent can do with your Orbit wallet, such as how much it can move in one action or in a day. Orbit refuses anything outside them.";
export function SigningCard({
  st,
  stages,
  onCeremonies,
  presets,
  mandateWhy,
  onLimitsReady,
  waitChainId,
  packages,
  onChangePackages,
  readinessKnown = true,
  packagesNote,
}: {
  /// Orbit's words for a paid package still waiting for an access code's grant.
  packagesNote?: string | null;
  /// False until Orbit's readiness read lands; a first setup holds the Approve framing meanwhile.
  readinessKnown?: boolean;
  /// The packages chosen for this setup; with them the limits read as the first half of Approve.
  packages?: string[];
  /// Opens the package screens again (first setup only).
  onChangePackages?: () => void;
  /// The served reason, present only when extra packages were chosen.
  /// The reason and the limits form show only with it.
  mandateWhy?: string | null;
  /// The served presets, so the mandate step can collect the owner's
  /// limits when nothing is waiting to be signed yet. Absent: not offered.
  presets?: ServedPresets | { unavailable: string };
  onLimitsReady?: () => void;
  /// The setup network's chain id, so the care level's wait is saved with the limits.
  waitChainId?: number;
  /// The current sign-prompt stage (isSignPrompt held by the caller).
  st: Stage;
  stages: Stage[];
  /// Switch this page to the Approvals tab, where the mandate is signed
  /// in-page. Absent on the ?chain= deep-link path (no tabs there) — the
  /// card states where to go instead of offering a button that does nothing.
  onCeremonies?: () => void;
}) {
  // One thing at a time. While the limits aren't set, only the limits form; once they are, one
  // "Review and sign". The approvals checklist and the stage list are gone (the step bar says where setup is).
  const [limits, setLimits] = useState<string>("reading");
  const form = st.id === "mandate_signed" && !!presets && !!mandateWhy;
  const setting = form && limits === "needed";
  const approving = !!packages?.length;
  const ledger = signatureLedger(stages, st.id);
  if (onChangePackages && st.id === "mandate_signed" && !readinessKnown) return <section className="wz-stop wz-working" data-stop="signing" data-reading="">
    <h2 className="wz-h">Approve your setup.</h2>
    <p className="wz-small wz-muted" role="status">Getting your setup ready…</p>
  </section>;
  return (
    <section className="wz-stop" data-stop="signing">
      <h2 className="wz-h">{form && approving ? "Approve your setup." : setting ? "Set your agent’s limits." : st.id === "mandate_signed" ? "Sign your agent’s limits." : sittingHeadline(ledger)}</h2>
      {!form && <p className="wz-lede">{ownerSignSentence(st.id)}</p>}
      {/* What the limits are for, before the presets are read. */}
      {form && <p className="wz-lede">{LIMITS_PURPOSE}</p>}
      {form && approving && <section className="setup-allows" aria-label="What your agent can use">
        <h3 className="setup-allows-title">What your agent can use{onChangePackages && <> <button type="button" className="wz-text-link setup-allows-change" onClick={onChangePackages}>Change</button></>}</h3>
        <ul>{setupPackageOrder(packages!).map(id => <li key={id}><span className="setup-allows-name">{setupPackageName(id)}</span>{setupPackageLine(id) && <span className="setup-allows-line">{setupPackageLine(id)}</span>}</li>)}</ul>
        {packagesNote && <p className="setup-allows-line" role="status">{packagesNote}</p>}
        <p className="setup-allows-line" data-swap-fee="">{SWAP_FEE_LINE}</p>
      </section>}
      {form && <MandateLimits why={mandateWhy!} presets={presets!} onReady={onLimitsReady} onPhase={setLimits} waitChainId={waitChainId} submitLabel={approving ? "Continue to approve" : undefined} />}
      {/* In a first setup the limits are signed on Approve, in the wizard; this card never routes to the console. */}
      {st.id === "mandate_signed" && onChangePackages && (!form || (!setting && limits !== "reading")) &&
        <p className="wz-small wz-muted" role="status">Getting your approval ready…</p>}
      {st.id === "mandate_signed" && !onChangePackages && (!form || (!setting && limits !== "reading")) &&
        (onCeremonies ? (
          <button className="wz-primary" onClick={onCeremonies}>Review and sign</button>
        ) : (
          <p className="wz-small">
            Review and sign on this page&apos;s <strong>Approvals</strong> tab.
          </p>
        ))}
    </section>
  );
}
