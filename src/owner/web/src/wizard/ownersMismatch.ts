// On add-network Orbit checks the recorded owner wallets against a fresh read of the source wallet. When they differ
// (owners_match_source: false) the user sees Orbit's current owners and decides; nothing goes on silently.
export class OwnersMismatch extends Error {
  constructor(public readonly signers: string[], public readonly threshold: number | null) {
    super("These wallets differ from the ones that control your other Orbit wallet.");
  }
}
/** The record_quick_setup_inputs answer, read for a mismatch; null when the owners match or weren't compared. */
export function ownersMismatch(answer: unknown): OwnersMismatch | null {
  const a = answer as { owners_match_source?: unknown; source_owners?: { signers?: unknown; threshold?: unknown } | null } | null;
  if (a?.owners_match_source !== false) return null;
  const signers = Array.isArray(a.source_owners?.signers) ? (a.source_owners!.signers as unknown[]).filter((x): x is string => typeof x === "string") : [];
  // A missing approval count is never guessed; the owners screen keeps its own choice for it.
  const threshold = typeof a.source_owners?.threshold === "number" ? a.source_owners.threshold : null;
  return new OwnersMismatch(signers, threshold);
}
