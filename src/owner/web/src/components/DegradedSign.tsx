import { useState } from "react";
import { approve, type ApproveResult, type Pending, type Proposal } from "../api";
import { MandateView, mandateReviewError } from "./MandateView";
import { AdvancedPaste } from "./AdvancedPaste";
import { Outcome } from "./SignCeremony";
import { PageHeader } from "./PageHeader";

// Shown when the in-page wallet/provider layer throws (the ErrorBoundary
// catches it). Signing is NOT blocked: the owner signs the exact message
// with any external tool and pastes the 65-byte hex, through the same submit
// path and on-chain owner verification as the wallet flow. Proposals come
// from the poll that runs ABOVE the providers, so they remain available.
export function DegradedSign({
  error,
  pending,
  onBusy,
}: {
  error: Error;
  pending: Pending | null;
  onBusy: (b: boolean) => void;
}) {
  const proposals: Proposal[] = pending?.proposals ?? [];
  return (
    <div className="wrap">
      {/* No tabs: in this view they would be buttons for surfaces that are
          not rendered. The header still says what the page IS, from the one
          producer, so a reader who arrived here sideways is not told they are
          somewhere else. */}
      <PageHeader />

      <div className="warn" data-degraded-sign>
        The in-page wallet UI hit an error and was disabled ({error.message}). This is a REDUCED VIEW of the
        same page — the setup corridor and the console are not rendered here, and the one thing that needs no
        wallet still works: signing a pending mandate by pasting a signature from any wallet.
        <p>
          <strong>Nothing you had set up is lost.</strong> Setup progress lives on the server, not in this
          tab, and reloading brings the full page back — including the corridor, if that is where you were.
        </p>
        <div style={{ marginTop: 8 }}>
          <button className="primary" onClick={() => location.reload()}>
            Reload
          </button>
        </div>
      </div>

      <section>
        <h2>Pending mandate proposals</h2>
        {proposals.length === 0 && <p className="muted">No mandate awaiting your signature.</p>}
        {proposals.map((p) => (
          <PasteOnly key={p.id} proposal={p} onBusy={onBusy} />
        ))}
      </section>

      <footer className="muted">
        Signs the exact message the server verifies (EIP-191). Your signature is checked on-chain against the
        approval keys that control the wallet. This page never holds your keys.
      </footer>
    </div>
  );
}

function PasteOnly({ proposal, onBusy }: { proposal: Proposal; onBusy: (b: boolean) => void }) {
  const [result, setResult] = useState<ApproveResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const reviewError = mandateReviewError(proposal);

  async function submit(signature: string, signerAddress?: string) {
    if (reviewError) { setErr(reviewError); return; }
    setBusy(true);
    onBusy(true);
    setErr(null);
    try {
      setResult(await approve(proposal.id, signature, signerAddress));
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
      onBusy(false);
    }
  }

  return (
    <div className="proposal card">
      <div className="pr-head">
        <span className="pill">{proposal.machine}</span>
        <span className="muted small">expires {new Date(proposal.expires_unix * 1000).toLocaleString()}</span>
      </div>
      <MandateView proposal={proposal} />
      {result ? (
        <Outcome result={result} />
      ) : (
        <div className="sign-area">
          {/* Force-open the paste box: it is the only signing path in this mode. */}
          {reviewError ? null : proposal.message_to_sign ? (
            <AdvancedPaste onSubmit={submit} busy={busy} message={proposal.message_to_sign} />
          ) : (
            <div className="warn">
              The server served no message for this proposal{proposal.message_error ? `: ${proposal.message_error}` : ""}.
              There is nothing safe to sign — ask the agent to re-propose.
            </div>
          )}
          {err && <div className="warn">{err}</div>}
        </div>
      )}
    </div>
  );
}
