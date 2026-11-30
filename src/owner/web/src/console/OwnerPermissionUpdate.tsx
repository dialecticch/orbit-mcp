import { useState } from "react";
import { consoleCallRaw, rawJsonField } from "../api";
import { SettingsApproval, settingsBlocked } from "../components/SettingsApproval";

/** What compose_root says the owner approves and the Safe transaction number it is bound to. */
export interface ApprovalReview { sentences: string[]; note: string | null; transactionNumber: number | null; settings?: unknown; chainId?: number | null }

export function approvalReview(text: string): ApprovalReview | null {
  try {
    const body = JSON.parse(text);
    const scope: unknown = body?.approval_scope;
    const sentences = Array.isArray(scope) ? scope.map(s => (s as { sentence?: unknown })?.sentence).filter((s): s is string => typeof s === "string") : [];
    const note = typeof body?.approval_scope_note === "string" ? body.approval_scope_note : null;
    const transactionNumber = typeof body?.safe_nonce === "number" ? body.safe_nonce : null;
    const settings: unknown = body?.settings_review ?? null;
    const chainId = typeof body?.reviewed_batch?.expected_chain_id === "number" ? body.reviewed_batch.expected_chain_id : null;
    // A list that can't be read is never shown as if it were complete.
    if (Array.isArray(scope) && sentences.length !== scope.length) return { sentences: [], note: "What this approval covers couldn't be summarised. Review the details in your Safe app before you approve.", transactionNumber, settings, chainId };
    return { sentences, note, transactionNumber, settings, chainId };
  } catch { return null; }
}

export function ApprovalCovers({ review }: { review: ApprovalReview }) {
  return <div className="permission-review">
    {(review.sentences.length > 0 || review.note) && <h4>What this approval covers</h4>}
    {review.sentences.map((s, i) => <p className="small" key={i}>{s}</p>)}
    {review.note && <p className="small">{review.note}</p>}
    {review.transactionNumber !== null && <p className="small">In your Safe app this is transaction #{review.transactionNumber}.</p>}
    <SettingsApproval value={review.settings} chain={review.chainId ?? null} />
  </div>;
}

export function OwnerPermissionUpdate({ safe, composition, enabled, onActivated }: {
  safe: string; composition: Record<string, unknown>; enabled: boolean; onActivated: () => Promise<void>;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [batch, setBatch] = useState<string | null>(null);
  // What the owner is about to sign, from the same compose answer.
  const [review, setReview] = useState<ApprovalReview | null>(null);
  async function run(finalize: boolean) {
    setBusy(true); setError(null);
    try {
      const result = await consoleCallRaw(finalize ? "finalize_root_update" : "compose_root", finalize ? { safe } : { ...composition, safe, keep_existing: true });
      if (finalize) {
        if (JSON.parse(result.text)?.finalization?.finalized === true) { setBatch(null); setReview(null); }
        await onActivated();
      }
      else { setBatch(rawJsonField(result.text, "tx_builder_json")); setReview(approvalReview(result.text)); }
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  }
  function download() {
    if (!batch || batch === "null" || settingsBlocked(review?.settings)) return;
    const url = URL.createObjectURL(new Blob([batch], { type: "application/json" }));
    const link = document.createElement("a"); link.href = url; link.download = `${safe}-permissions.json`; link.click(); URL.revokeObjectURL(url);
  }
  return <section aria-label="Owner permission update">
    {enabled && !batch && <button className="wz-primary" disabled={busy} onClick={() => void run(false)}>Prepare owner review</button>}
    {batch ? <button className="wz-primary" disabled={busy} onClick={() => void run(true)}>Check owner execution</button> : <details className="permission-details"><summary>Already submitted an update?</summary><button disabled={busy} onClick={() => void run(true)}>Check owner execution</button></details>}
    {batch && batch !== "null" && review && <ApprovalCovers review={review} />}
    {batch && batch !== "null" && <div className="console-context"><span>Awaiting owner approval</span><button disabled={settingsBlocked(review?.settings)} onClick={download}>Download owner batch</button></div>}
    {error && <p role="alert">The update could not be confirmed. Check owner execution before trying again.</p>}

  </section>;
}
