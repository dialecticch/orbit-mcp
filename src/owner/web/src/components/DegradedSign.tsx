import { useEffect, useState } from "react";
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
  // The cause is for support, not for the owner: log it, keep the screen plain.
  useEffect(() => { console.error("owner page: showing the simpler sign view", error); }, [error]);
  return (
    <div className="wrap">
      {/* No tabs: in this view they would be buttons for surfaces that are
          not rendered. The header still says what the page IS, from the one
          producer, so a reader who arrived here sideways is not told they are
          somewhere else. */}
      <PageHeader />

      <div className="warn" data-degraded-sign>
        Something went wrong while loading this page, so we're showing a simpler version. You can still approve
        changes below.
        <p>
          <strong>Nothing is lost.</strong> Your setup is saved, and reloading brings the full page back where you
          left off.
        </p>
        <div style={{ marginTop: 8 }}>
          <button className="primary" onClick={() => location.reload()}>
            Reload page
          </button>
        </div>
      </div>

      <section>
        <h2>Changes to approve</h2>
        {proposals.length === 0 && <p className="muted">Nothing needs you.</p>}
        {proposals.map((p) => (
          <PasteOnly key={p.id} proposal={p} onBusy={onBusy} />
        ))}
      </section>

      <footer className="muted">
        Your approval is checked against your wallet's approval keys. This page never holds your keys.
      </footer>
    </div>
  );
}

function PasteOnly({ proposal, onBusy }: { proposal: Proposal; onBusy: (b: boolean) => void }) {
  const [result, setResult] = useState<ApproveResult | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const reviewError = mandateReviewError(proposal);
  useEffect(() => {
    if (!proposal.message_to_sign && proposal.message_error) {
      console.error("owner page: no message to sign", proposal.message_error);
    }
  }, [proposal.message_to_sign, proposal.message_error]);

  async function submit(signature: string, signerAddress?: string) {
    if (reviewError) { setErr(reviewError); return; }
    setBusy(true);
    onBusy(true);
    setErr(null);
    try {
      setResult(await approve(proposal.id, signature, signerAddress));
    } catch (e) {
      console.error("owner page: approval failed", e);
      setErr("That didn't go through. Please try again. If it keeps happening, reload the page.");
    } finally {
      setBusy(false);
      onBusy(false);
    }
  }

  return (
    <div className="proposal card">
      <div className="pr-head">
        <span className="pill">{proposal.machine}</span>
        <span className="muted small">Open until {new Date(proposal.expires_unix * 1000).toLocaleString()}</span>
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
              This change can't be approved right now. Ask your agent to suggest it again.
            </div>
          )}
          {err && <div className="warn">{err}</div>}
        </div>
      )}
    </div>
  );
}
