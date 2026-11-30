// A request may reach the service even when the browser loses its response.
// Persist before dispatch so reload cannot silently turn uncertainty into retry.
export type ProposalAttempt = { outcome: "unknown" | "proposed"; safe_tx_hash?: string };
export function proposalKey(chain: string, safe: string) {
  return `makinax:onboarding-proposal:${chain}:${safe.toLowerCase()}`;
}
export function readProposalAttempt(storage: Pick<Storage, "getItem">, key: string): ProposalAttempt | null {
  const raw = storage.getItem(key);
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw);
    // The hash the send was made with is kept for both states: an unknown send is rechecked with exactly that hash.
    const hash = typeof parsed.safe_tx_hash === "string" && parsed.safe_tx_hash ? parsed.safe_tx_hash : undefined;
    return parsed.outcome === "proposed" ? { outcome: "proposed", safe_tx_hash: hash } : { outcome: "unknown", safe_tx_hash: hash };
  } catch { return { outcome: "unknown" }; }
}
export function recordProposalResult(storage: Pick<Storage, "setItem" | "removeItem">, key: string, result: { outcome?: string; safe_tx_hash?: string }) {
  if (result.outcome === "refused" || result.outcome === "wait") storage.removeItem(key);
  else storage.setItem(key, JSON.stringify({ outcome: result.outcome === "proposed" ? "proposed" : "unknown", safe_tx_hash: result.safe_tx_hash }));
}
