import { signerHint } from "../ownerSign";
import {Trouble} from '../wizard/Trouble';
import { useEffect, useState } from "react";
import { useAccount, useSignMessage } from "wagmi";
import { ConnectButton } from "@rainbow-me/rainbowkit";
import { deactivateGlobal, getGlobalMandate, type DeactivateResult, type GlobalMandateInfo } from "../api";
import { AdvancedPaste } from "./AdvancedPaste";

// The G1 (global) mandate, and the only place it can be rolled back.
//
// Rollback is a LOOSENING: it removes every global-NAV cap at once and returns
// each safe to its own per-chain mandate. So it is gated exactly like
// activation (a Safe-owner signature over its own EIP-191 domain) and there
// is no agent-facing path to it. It also sits behind a confirm step, not as a
// security control (the signature is), but because its effect is subtractive
// and it should not be one stray click away.
export function GlobalMandatePanel({ onBusy }: { onBusy: (b: boolean) => void }) {
  const { address, isConnected } = useAccount();
  const { signMessageAsync, isPending: signing } = useSignMessage();
  const [info, setInfo] = useState<GlobalMandateInfo | null>(null);
  const [armed, setArmed] = useState(false);
  const [result, setResult] = useState<DeactivateResult | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    getGlobalMandate()
      .then(setInfo)
      .catch(() => setInfo(null));
  }, [result]);

  const busy = signing || submitting;
  useEffect(() => { onBusy(busy); return () => onBusy(false); }, [busy, onBusy]);

  // Nothing to show when the fleet is already per-chain: an empty panel
  // inviting a rollback that does not apply is noise.
  if (!info?.active) return null;

  async function submitSignature(signature: string, signerAddress?: string) {
    setSubmitting(true);
    setError(null);
    try {
      setResult(await deactivateGlobal(signature, signerAddress));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setSubmitting(false);
    }
  }

  async function connectAndSign() {
    setError(null);
    try {
      // Sign the server's exact message, verbatim — never reconstruct it. The
      // rollback domain differs from the activation domain by one line, and a
      // client that rebuilt it could quietly produce the wrong one.
      const signature = await signMessageAsync({ message: info!.deactivation_message_to_sign! });
      await submitSignature(signature, signerHint(signature, address));
    } catch (e) {
      const msg = (e as Error).message || "signing was cancelled";
      setError(msg.includes("User rejected") ? "You cancelled the signing request." : msg);
    }
  }

  return (
    <section>
      <h2>Global (G1) mandate</h2>
      <div className="proposal card">
        <div className="pr-head">
          <span className="pill">v{info.version}</span>
          <span className="muted small">governs {(info.safes ?? []).join(", ")}</span>
        </div>

        <p className="muted small">
          Every wallet above is governed by one document, with caps measured against the whole portfolio's NAV.
        </p>

        {result ? (
          <div className={`outcome ${result.deactivated ? "ok" : "bad"}`}>
            <div className="outcome-title">
              {result.deactivated
                ? `Rolled back v${result.rolled_back_version}. Every wallet is on its own per-chain mandate again.`
                : result.error || "Refused."}
            </div>
            {result.explanation && <div className="muted small">{result.explanation}</div>}
            {result.note && <div className="muted small">{result.note}</div>}
          </div>
        ) : !armed ? (
          <button onClick={() => setArmed(true)}>
            Roll back to per-chain mandates…
          </button>
        ) : (
          <div className="sign-area">
            <p className="wz-lede">Each wallet goes back to its own per-chain mandate, which keeps its per-action cap, daily deployment and position concentration. What goes away: protocol concentration, group and perp leverage caps, and chain allocation. Because this loosens what your agent may do, it needs your signature.</p>

            <div className="connect-row">
              <ConnectButton showBalance={false} chainStatus="none" accountStatus="address" />
            </div>
            {isConnected && <div className="guard muted">Connected {short(address!)}.</div>}

            <button className="primary" disabled={busy || !isConnected} onClick={connectAndSign}>
              {signing ? "Check your approval key…" : submitting ? "Submitting…" : "Sign rollback"}
            </button>
            <button disabled={busy} onClick={() => setArmed(false)}>
              Cancel
            </button>
            {error && <Trouble sentence="The signature didn’t go through."/>}

            <AdvancedPaste onSubmit={submitSignature} busy={busy} message={info.deactivation_message_to_sign!} />
          </div>
        )}
      </div>
    </section>
  );
}

const short = (a: string) => `${a.slice(0, 6)}…${a.slice(-4)}`;
