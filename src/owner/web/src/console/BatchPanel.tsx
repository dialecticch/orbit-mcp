import { useEffect, useRef, useState } from "react";
import { consoleCall, consoleCallRaw, getReviewedBatchStatus, rawJsonField, savedAnswer, type BatchPrerequisites, type OnboardingStatus } from "../api";

import { proposalKey, readProposalAttempt, recordProposalResult, type ProposalAttempt } from "./proposalAttempt";
import { STEP_UNCONFIRMED, lostAnswer } from "../transport";
import { Address } from "../wizard/Address";
import { safeQueueUrl } from "../wizard/safeApp";
import { SetupEffects, SetupOmissions } from "../wizard/SetupEffects";

// The onboarding batch: `generate_onboarding_batch`, then either
//   * download the Tx-Builder JSON and import it in the Safe app; the file's bytes are the server's own
//     `tx_builder_json` text, cut out of the response verbatim (the page never re-serializes the batch), or
//   * propose it to the Safe tx-service by its reviewed hash (`propose_reviewed_batch`), which needs the operator
//     to be a registered delegate; the service's outcome is shown verbatim.
// The consent section (`review`, "MONEY LEAVING THE SAFE — targets you added") is rendered when the tool carries it,
// with the address in full.
interface Review {
  section: string;
  rows: { label: string; value: string }[];
  caps_source: string;
}

/** The proposal engine's answer: `owner_summary` is the owner's sentence; `export_allowed` alone says whether the file may be used. */
interface ProposalResult {
  outcome: string;
  reason_code?: string;
  owner_summary?: string;
  export_allowed?: boolean;
  safe_tx_hash?: string;
}

export function BatchPanel({ safe, embedded = false }: { safe: string | null; embedded?: boolean }) {
  const [prerequisites, setPrerequisites] = useState<BatchPrerequisites | null>(null);
  const [prerequisiteError, setPrerequisiteError] = useState<string | null>(null);
  const [retry, setRetry] = useState(0);
  useEffect(() => {
    setPrerequisites(null);
    setPrerequisiteError(null);
    let alive = true;
    if (!safe) return;
    void consoleCall<OnboardingStatus>("get_onboarding_status", { safe }).then(s => {
      if (alive) {
        if (!s.batch_prerequisites) setPrerequisiteError("The service returned no batch prerequisites.");
        else setPrerequisites(s.batch_prerequisites);
      }
    }).catch(() => { if (alive) setPrerequisiteError("Batch prerequisites could not be checked. Check your connection and try again."); });
    return () => { alive = false; };
  }, [safe, retry]);
  const [attempt, setAttempt] = useState<ProposalAttempt | null>(null);
  const [attemptReady, setAttemptReady] = useState(false);
  const submitting = useRef(false);
  const attemptKey = prerequisites ? proposalKey(prerequisites.chain, prerequisites.safe_address) : null;
  useEffect(() => {
    setAttemptReady(false);
    if (!attemptKey) return;
    try {
      if (prerequisites?.execution_confirmed) sessionStorage.removeItem(attemptKey);
      setAttempt(readProposalAttempt(sessionStorage, attemptKey));
    }
    catch { setAttempt({outcome:"unknown"}); }
    setAttemptReady(true);
  }, [attemptKey, prerequisites?.execution_confirmed]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [raw, setRaw] = useState<string | null>(null);
  const [body, setBody] = useState<any>(null);
  const [proposal, setProposal] = useState<ProposalResult | null>(null);
  // After a reload, the engine's last answer for this exact review (kept server-side) still decides whether the file is offered.
  const reviewedHash: string | undefined = body?.reviewed_batch?.safe_tx_hash;
  useEffect(() => {
    if (!body?.reviewed_batch) return;
    let alive = true;
    getReviewedBatchStatus(body.reviewed_batch)
      .then((status) => {
        if (alive && status.proposal_answer && status.safe_tx_hash?.toLowerCase() === reviewedHash?.toLowerCase()) {
          setProposal((current) => current ?? savedAnswer(status.proposal_answer!));
        }
      })
      .catch(() => { /* no saved answer: nothing to restore */ });
    return () => { alive = false; };
  }, [reviewedHash]); // eslint-disable-line react-hooks/exhaustive-deps

  const generate = async () => {
    if (!safe) return;
    setBusy(true);
    setError(null);
    setBody(null); setRaw(null);
    setProposal(null);
    try {
      const { text, body } = await consoleCallRaw("generate_onboarding_batch", { safe });
      setBody(body);
      setRaw(rawJsonField(text, "tx_builder_json"));
    } catch (e) {
      setError(lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const download = () => {
    if (!raw || !safe) return;
    const blob = new Blob([raw], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${safe}-onboarding-batch.json`;
    a.click();
    URL.revokeObjectURL(url);
  };
  const propose = async () => {
    if (!safe || !attemptKey || !attemptReady || attempt || submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setError(null);
    try {
      // The exact reviewed change on screen, by its hash: the saved hash is then provably the one sent.
      if (!reviewedHash) throw new Error("This review has no transaction reference. Refresh the review before sending.");
      // If durable recording fails, do not dispatch an irreversible request.
      sessionStorage.setItem(attemptKey, JSON.stringify({ outcome: "unknown", safe_tx_hash: reviewedHash }));
      setAttempt({ outcome: "unknown", safe_tx_hash: reviewedHash });
      const result = await consoleCall<ProposalResult>("propose_reviewed_batch", { safe, safe_tx_hash: reviewedHash });
      recordProposalResult(sessionStorage, attemptKey, { ...result, safe_tx_hash: result.safe_tx_hash ?? reviewedHash });
      setAttempt(readProposalAttempt(sessionStorage, attemptKey));
      setProposal(result);
    } catch (e) {
      setError(lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  // An unknown send is checked again. The engine looks it up by hash first and never sends at another nonce;
  // its answer replaces the unknown state.
  const recheck = async () => {
    if (!safe || !attemptKey || attempt?.outcome !== "unknown" || submitting.current) return;
    submitting.current = true;
    setBusy(true);
    setError(null);
    try {
      // Only the hash the send was made with.
      const hash = attempt.safe_tx_hash;
      if (!hash) throw new Error("The original transaction reference is unavailable. Check your Safe app before doing anything else.");
      const result = await consoleCall<ProposalResult>("propose_reviewed_batch", { safe, safe_tx_hash: hash });
      recordProposalResult(sessionStorage, attemptKey, { ...result, safe_tx_hash: result.safe_tx_hash ?? hash });
      setAttempt(readProposalAttempt(sessionStorage, attemptKey));
      setProposal(result);
    } catch (e) {
      setError(lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message);
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };
  const review: Review | null = body?.review ?? null;
  // Embedded in setup (a configuration-only network), the review is prepared on arrival, shows grouped readable
  // changes and the same two approval actions, with no raw evidence.
  const autoPrepared = useRef(false);
  useEffect(() => {
    if (embedded && !autoPrepared.current && safe && prerequisites?.can_generate && attemptReady && !attempt && !raw && !busy && !error) {
      autoPrepared.current = true;
      void generate();
    }
  }, [embedded, safe, prerequisites?.can_generate, attemptReady, attempt, raw, busy, error]); // eslint-disable-line react-hooks/exhaustive-deps
  const artifact = embedded && raw && body?.reviewed_batch ? { identity: body.reviewed_batch, json: raw, body } : null;
  const exportRoute = prerequisites?.proposal_transport === "owner_export";
  // The file only when nothing can be pending: no attempt that may have
  // reached the service, and no answer that forbids it (a change waiting at
  // this nonce, a Safe that moved on).
  const downloadAllowed = !attempt && (!proposal || proposal.export_allowed === true);

  return (
    <section data-console-panel="batch">
      {!embedded && <h2>Wallet configuration</h2>}
      <div className="card">
        {!embedded && <p className="muted small">Prepare and review the configuration batch, then approve and execute it in your Safe app.</p>}
        {prerequisites && <div className="batch-identity" data-batch-identity>{!embedded && <p className="small"><strong>Network: {prerequisites.chain === "mainnet" ? "Ethereum mainnet" : prerequisites.chain}</strong></p>}<Address label="Wallet receiving these changes" value={prerequisites.safe_address} /></div>}
        {prerequisiteError && <div className="warn" role="alert">{prerequisiteError}<button onClick={() => setRetry(n => n + 1)}>Retry prerequisite check</button></div>}
        {safe && !prerequisiteError && !prerequisites?.can_generate && <p className="warn">{prerequisites ? "Required packages or instructions are not ready. Return to Setup to prepare them before generating an owner batch." : "Checking batch prerequisites…"}</p>}
        {!safe && <p className="muted small">No wallet is selected.</p>}
        {!embedded && prerequisites?.proposal_transport === "owner_export" && <p className="small">Owner export selected. Download this batch, then import and execute it in your Safe app. No Safe-service proposal will be sent.</p>}
        {attempt && <p className="warn small" role="status">{attempt.outcome === "proposed" ? "Proposal submitted. You still need to approve and execute it in your Safe app." : "Proposal outcome is unknown. It may have reached the Safe service. Check the wallet before submitting anything again."} This page will not resubmit it after reload.
          {prerequisites && safeQueueUrl(prerequisites.chain, prerequisites.safe_address) && <> <a href={safeQueueUrl(prerequisites.chain, prerequisites.safe_address)!} target="_blank" rel="noreferrer">Review in Safe app</a></>}
        </p>}
        {attempt?.outcome === "unknown" && <button className={embedded ? "wz-ghost" : ""} disabled={busy} onClick={() => void recheck()}>Check and finish sending</button>}
        {error && (embedded ? <p className="wz-lede" role="alert">{error===STEP_UNCONFIRMED?error:"That step did not complete. Nothing was sent twice."}</p> : <div className="warn" role="alert">{error}</div>)}
        {artifact && <section className="setup-readable-review" aria-label="Setup summary"><SetupEffects artifact={artifact} exportMode={exportRoute}/></section>}
        {body && !artifact && (
          <div data-batch>
            {review && (
              <div className="card" data-batch-review>
                <strong>{review.section}</strong>
                <table className="rows">
                  <tbody>
                    {review.rows.map((r) => (
                      <tr key={r.label}>
                        <td className="k">{r.label}</td>
                        <td className="v small mono">{r.value}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
            {body.installs_root && <p className="small">Your agent can use these permissions without an owner signature each time.</p>}
            <SetupOmissions omitted={body.omitted} dropped={body.requirements_dropped}/>
            <p className="small">
              {body.installs_root ? "This batch will update the agent’s instruction permissions." : "This batch will update the wallet configuration."} {Array.isArray(body.calls) ? body.calls.length : "?"} changes require owner approval and execution.
            </p>
            <p className={typeof body.sim === "string" && body.sim.startsWith("verified:") ? "ok small" : "warn small"}>
              {typeof body.sim === "string" && body.sim.startsWith("verified:") ? "Simulation passed." : "Simulation needs attention. Ask your agent before approving."}
            </p>
            {raw == null && <div className="warn">There is no file to download for this review.</div>}

          </div>
        )}
        {embedded ? <div className="wz-actions">
          {!raw ? (error ? <button className="wz-primary" disabled={busy || !safe || !prerequisites?.can_generate} onClick={generate}>{busy ? "Preparing…" : "Try again"}</button>
              : <p className="wz-small" role="status">Preparing your setup…</p>)
            : exportRoute ? <button className="wz-primary" disabled={busy} onClick={download}>Download for your Safe app</button>
            : <><button className="wz-primary" disabled={busy || !attemptReady || !!attempt} onClick={propose}>Send to your wallet for approval</button>
              {downloadAllowed && <button className="wz-ghost" disabled={busy} onClick={download}>Download for your Safe app instead</button>}</>}
        </div> : <div className="actions">
          {!raw ? <button className="primary" disabled={busy || !safe || !prerequisites?.can_generate} onClick={generate}>{busy ? "Preparing review…" : embedded ? "Review setup batch" : "Generate the batch"}</button>
            : prerequisites?.proposal_transport === "owner_export" ? <button className="primary" disabled={busy} onClick={download}>Download wallet batch</button>
            : <button className="primary" disabled={busy || !attemptReady || !!attempt} onClick={propose}>Propose to the Safe app</button>}
        </div>}
        {raw && !embedded && <details className="advanced"><summary>Other options</summary><div className="actions">
          <button disabled={busy || !safe || !prerequisites?.can_generate} onClick={generate}>Refresh review</button>
          {prerequisites?.proposal_transport !== "owner_export" && downloadAllowed && <button disabled={busy} onClick={download}>Download wallet batch</button>}
        </div>
          {/* No transaction hash in the main view; the console keeps it in this collapsed section. */}
          {proposal?.safe_tx_hash && <p className="small" data-proposal-reference>Wallet transaction reference: <span className="mono">{proposal.safe_tx_hash}</span></p>}
        </details>}
        {proposal && (
          <div data-batch-proposal>
            {!embedded && <div className="pr-head">
              <strong>proposal: {proposal.outcome}</strong>
            </div>}
            <p className="small" role="status">{proposal.owner_summary
              ?? (proposal.outcome === "proposed"
                ? "Review the proposal in your Safe app. Setup completes only after execution is confirmed."
                : "The submission outcome could not be confirmed. Check your wallet’s queue before considering another submission.")}</p>
          </div>
        )}
      </div>
    </section>
  );
}
