// Protection turns on with the setup approval. Orbit's review carries the protection line it will act on; showing it is never
// consent. The user's own approval click on this page records the acknowledgement of exactly that line, just before the
// approval. If that fails, the approval still goes ahead and protection stays a later click.
import {callOrbit} from '../transport';
export interface ProtectionDisclosure { words: string; setup_digest: string; /** The hash of the disclosed limits. */ protection_revision: string;
  cap_base_units?: string; fee_budget_base_units?: string; gas_ceiling_wei?: string; native_symbol?: string; guardian?: string; agent_wallet?: string }

export function ProtectionDisclosureLine({ disclosure }: { disclosure: ProtectionDisclosure | null | undefined }) {
  return disclosure?.words ? <p className="setup-allows-line" data-protection-disclosure="">{disclosure.words}</p> : null;
}

export async function acknowledgeProtection(safe: string, disclosure: ProtectionDisclosure | null | undefined, token: string): Promise<boolean> {
  if (!disclosure?.setup_digest || !disclosure.protection_revision) return false;
  try {
    const r = await callOrbit("/api/onboarding/protection-ack", { method: "POST", cache: "no-store",
      headers: { Authorization: `Bearer ${token}`, "Content-Type": "application/json" },
      body: JSON.stringify({ safe, setup_digest: disclosure.setup_digest, protection_revision: disclosure.protection_revision }) });
    return r.ok;
  } catch { return false; }
}
