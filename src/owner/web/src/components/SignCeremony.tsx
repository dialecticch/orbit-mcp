import { signerHint } from "../ownerSign";
import { Address } from "../wizard/Address";
import { useEffect, useMemo, useRef, useState } from "react";
import { useAccount, useSignMessage } from "wagmi";
import { ConnectButton } from "@rainbow-me/rainbowkit";
import { approve, getOwners, type ApproveResult, type OwnersInfo, type Proposal } from "../api";
import { MandateView, changeSummary, mandateReviewError } from "./MandateView";
import { parseDiff, DIFF_UNREADABLE } from "../mandate";
import { AdvancedPaste } from "./AdvancedPaste";
import { Trouble } from "../wizard/Trouble";

// ONE reusable ceremony for BOTH mandate activation and mandate revision —
// they are the same endpoint (POST /api/proposals/{id}/approve) and the same
// EIP-191 signing shape; a revision is just a newer proposal. Flow:
//   fetch canonical message (already in proposal.message_to_sign)
//     → connect wallet → pre-sign owner guard → sign verbatim → auto-submit
//     → render the endpoint's distinct outcome.
// The version a proposal carries in its own rows. Never derived from where
// the proposal sits in a list.
export function proposalVersion(proposal: Pick<Proposal, "rows">): string | undefined {
  return proposal.rows?.find(r => /version/i.test(r.label))?.value;
}

/** The one signing core for a mandate proposal: the wallet signs the server's EXACT message (never rebuilt), and
 *  that signature goes to the same approve endpoint. Used by this ceremony and by setup's Approve page, so
 *  the two submissions are identical. */
export async function signMandateMessage(proposal: Proposal, signMessage: (args: { message: string }) => Promise<string>): Promise<string> {
  const reviewError = mandateReviewError(proposal);
  if (reviewError) throw new Error(reviewError);
  if (!proposal.message_to_sign) throw new Error("There is nothing safe to sign for this proposal.");
  return signMessage({ message: proposal.message_to_sign });
}
/** `connected` is the wallet that signs; it is named to Orbit only when its signature needs it (see `signerHint`). */
export async function signAndApproveMandate(proposal: Proposal, signMessage: (args: { message: string }) => Promise<string>, connected?: string, onSigned?: (signature: string) => void): Promise<ApproveResult> {
  const signature = await signMandateMessage(proposal, signMessage);
  // The caller keeps the signature, so an answer that says "try again" is resent without asking the wallet again.
  onSigned?.(signature);
  return approve(proposal.id, signature, signerHint(signature, connected));
}
/** Whether an approve answer left the limits active. */
export const mandateActive = (r: ApproveResult) => r.outcome === "activated" || r.outcome === "already_approved" || (!r.outcome && !!r.approved && !r.error);

export function proposalTitle(proposal: Pick<Proposal, "rows">): string {
  const v = proposalVersion(proposal);
  return v ? `Mandate v${v}` : "Mandate proposal";
}

export function SignCeremony({
  proposal,
  onBusy,
  onActivated,
}: {
  proposal: Proposal;
  wcConfigured: boolean;
  onBusy: (b: boolean) => void;
  /** The signature activated the limits; the record around this card updates at once. */
  onActivated?: () => void;
}) {
  const generation=useRef(0);
  const { address, isConnected } = useAccount();
  const { signMessageAsync, isPending: signing } = useSignMessage();
  const [owners, setOwners] = useState<OwnersInfo | null>(null);
  const [result, setResult] = useState<ApproveResult | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [signed, setSigned] = useState<{ signature: string; signerAddress?: string; message: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const reviewError = mandateReviewError(proposal);

  // Pre-sign guard: fetch the Safe's owner set once (UX only — the endpoint
  // verifies authoritatively at submit). Degrades gracefully if unreadable.
  useEffect(() => {
    const current=++generation.current;
    setOwners(null);setSigned(null);setResult(null);setError(null);
    getOwners(proposal.id).then(value=>{if(current===generation.current)setOwners(value);}).catch(()=>{if(current===generation.current)setOwners(null);});
    return()=>{if(current===generation.current)generation.current++;};
  }, [proposal.id,proposal.message_to_sign]);

  const isOwner = useMemo(() => {
    if (!address || !owners?.owners) return null; // null = unknown (can't verify)
    const set = owners.owners.map((o) => o.toLowerCase());
    return set.includes(address.toLowerCase());
  }, [address, owners]);

  const busy = signing || submitting;
  useEffect(() => { onBusy(busy); return () => onBusy(false); }, [busy, onBusy]);

  async function submitSignature(signature: string, signerAddress?: string) {
    const current=generation.current;
    if (reviewError) { setError(reviewError); return; }
    setSubmitting(true);
    setError(null);
    setSigned({ signature, signerAddress, message: proposal.message_to_sign ?? "" });
    try {
      const outcome=await approve(proposal.id, signature, signerAddress);
      if(current===generation.current){setResult(outcome);if(mandateActive(outcome))onActivated?.();}
    } catch (e) {
      if(current===generation.current)setError((e as Error).message);
    } finally {
      if(current===generation.current)setSubmitting(false);
    }
  }

  async function connectAndSign() {
    const current=generation.current;
    if (reviewError) { setError(reviewError); return; }
    setError(null);
    try {
      // Sign the EXACT server message, verbatim. Never reconstruct or hash it
      // client-side: we sign precisely what the server will ecrecover, and
      // that string comes from the same function the verifier uses.
      if (signed && signed.message === proposal.message_to_sign) {
        await submitSignature(signed.signature, signed.signerAddress);
        return;
      }
      const signature = await signMandateMessage(proposal, signMessageAsync);
      if(current!==generation.current)return;
      await submitSignature(signature, signerHint(signature, address));
    } catch (e) {
      const msg = (e as Error).message || "signing was cancelled";
      if(current===generation.current)setError(msg.includes("User rejected") ? "You cancelled the signing request." : msg);
    }
  }

  // Nothing to sign is not something to sign: when the server could not
  // determine the message, the ceremony refuses rather than offering a
  // plausible-looking string.
  const canRetry = !!signed && signed.message === proposal.message_to_sign;
  const expired = proposal.expires_unix * 1000 <= Date.now();
  const signDisabled = !!reviewError || expired || busy || (!canRetry && (!isConnected || isOwner === false)) || !proposal.message_to_sign;

  // A cancelled signature's card carries the Sign button itself.
  const cancelled = !!error && /cancelled/i.test(error) && !canRetry;
  const summary = changeSummary(parseDiff(proposal.diff_json));
  const version = proposalVersion(proposal);
  const expiresAt = new Date(proposal.expires_unix * 1000);
  const tomorrow = expiresAt.toDateString() !== new Date().toDateString();
  const signBefore = `Sign before ${expiresAt.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}${tomorrow ? " tomorrow" : ""}.`;
  return (
    <div className="proposal card" data-sign-screen>
      <h2 className="wz-h">Approve mandate{version ? ` v${version}` : ""}.</h2>
      <p className="wz-lede">{summary.unreadable ? DIFF_UNREADABLE : summary.first ? `First mandate: ${summary.changed} setting${summary.changed === 1 ? "" : "s"} set.` : summary.changed === 0 ? "No settings change." : `${summary.changed} setting${summary.changed === 1 ? "" : "s"} change${summary.changed === 1 ? "s" : ""}; ${summary.loosens === 0 ? "nothing loosens" : `${summary.loosens} of them loosen${summary.loosens === 1 ? "s" : ""} what your agent may do`}.`} {signBefore}</p>
      {proposal.schema === "g1" ? <p className="wz-small">Applies to all your wallets{proposal.scope?.length ? `: ${proposal.scope.map(s => s.safe).join(", ")}` : ""}.</p> : <p className="wz-small">Applies to {proposal.machine}.</p>}

      <MandateView proposal={proposal} />

      {proposal.message_error && (
        <Trouble sentence="There is nothing safe to sign for this proposal." note="Ask your agent to propose again; nothing reconstructed here is signed."/>
      )}

      {result ? (
        <Outcome result={result} canRetry={canRetry} activationState={proposal.activation?.state}
          onRetry={result.outcome === "activation_failed" || result.error === "owners_unreadable" ? () => setResult(null) : undefined}
          onAnotherWallet={result.error === "owner_signature_invalid" ? () => { setSigned(null); setResult(null); setError(null); } : undefined}
          busy={busy || expired}/>
      ) : (
        <div className="sign-area">
          {expired && <div className="wz-trouble" role="alert"><p className="wz-lede">This proposal expired.</p><p className="wz-small">Ask your agent for a fresh proposal, or propose again from Agent mandate.</p></div>}
          {!cancelled && <button className="primary" disabled={signDisabled} onClick={connectAndSign}>
            {signing ? "Check your approval key…" : submitting ? "Submitting…" : canRetry ? "Retry with the same signature" : "Sign with your approval key"}
          </button>}
          <div className="connect-row">
            <ConnectButton showBalance={false} chainStatus="none" accountStatus="address" />
          </div>
          {isConnected && <OwnerGuard schema={proposal.schema} isOwner={isOwner} address={address} owners={owners}/>}
          {error && <SignTrouble error={error} canRetry={canRetry} onSign={connectAndSign} signDisabled={signDisabled}/>}
          {!reviewError && proposal.message_to_sign && (
            <details className="wz-details"><summary>Sign another way</summary>
              <AdvancedPaste onSubmit={submitSignature} busy={busy} message={proposal.message_to_sign} />
            </details>
          )}
        </div>
      )}
    </div>
  );
}


/** The pre-sign owner guard. A global mandate also says who signs it, and a
 * wallet that owns only some of its Safes is told so. */
export function OwnerGuard({ schema, isOwner, address, owners }: { schema?: string; isOwner: boolean | null; address?: string; owners: OwnersInfo | null }) {
  const global = schema === "g1";
  const reason = owners?.note;
  const whoSigns = global ? owners?.who_signs : undefined;
  const notRunHere = global && owners?.owners?.length === 0 && !!reason;
  return (
    <div className="wz-small guard" data-owner-check={isOwner === true ? "owner" : isOwner === false ? "not-owner" : "unknown"}>
      {isOwner === true && <><Address value={address ?? null} label="Connected account"/>Approval key<span className="drawn-mark" data-mark="done" aria-hidden="true"/></>}
      {isOwner === false && (notRunHere ? <>{reason}</> : global ? <>This account isn’t an approval key for every wallet this mandate covers; switch accounts.</> : <>This account isn’t an approval key; switch accounts.</>)}
      {isOwner === null && <><Address value={address ?? null} label="Connected account"/>Owner check unavailable; Orbit verifies at submit.</>}
      {whoSigns && <p className="wz-small">{whoSigns}</p>}
    </div>
  );
}

/** The trouble card under the sign button. A cancelled signature
 * says what to do next and offers Sign in the same card. */
export function SignTrouble({ error, canRetry, onSign, signDisabled }: { error: string; canRetry: boolean; onSign: () => void; signDisabled: boolean }) {
  if (/cancelled/i.test(error) && !canRetry) {
    return <Trouble sentence="Signing was cancelled." note="Sign again when you’re ready." primary={{ label: "Sign with your approval key", onClick: onSign, disabled: signDisabled }}/>;
  }
  return <Trouble sentence={/cancelled/i.test(error) ? "Signing was cancelled." : "That signature could not be submitted."} note={canRetry ? "Your signature is kept on this page. Retry without signing again; Orbit checks whether it is already active." : undefined}/>;
}

/** Each outcome as a headline, one sentence and one action; the server's words behind Technical details. */
export function Outcome({ result, canRetry = false, activationState, onRetry, onAnotherWallet, busy = false }: { result: ApproveResult; canRetry?: boolean; activationState?: string; onRetry?: () => void; onAnotherWallet?: () => void; busy?: boolean }) {
  const v = result.policy?.mandate_version;
  const noSecondSignature = canRetry && !["review_changed", "target_changed", "scope_changed"].includes(activationState ?? "");
  const table: Record<string, { ok: boolean; headline: string; sentence: string; action?: string }> = {
    activated: { ok: true, headline: `Your limits${v !== undefined ? ` (v${v})` : ""} are active.`, sentence: "Your agent now follows the new limits." },
    already_approved: { ok: true, headline: "Already active.", sentence: "This mandate was activated earlier; nothing to do." },
    superseded: { ok: false, headline: "A newer proposal exists.", sentence: "Sign the newest one instead; this one is closed." },
    expired: { ok: false, headline: "This proposal expired.", sentence: "Ask your agent for a fresh proposal, or propose again from Agent mandate." },
    stale_version: { ok: false, headline: "This proposal is out of date.", sentence: "A newer mandate was activated in the meantime. Propose again from the current values." },
    activation_failed: { ok: false, headline: "Signed, but not yet active.", sentence: noSecondSignature ? "Your signature is valid; activation didn’t finish. Try again; you won’t need to sign twice." : "Your signature is valid; activation didn’t finish. Sign again to activate.", action: noSecondSignature ? "Try again" : "Sign again" },
    unknown: { ok: false, headline: "This proposal can’t be found.", sentence: "Refresh; if it stays missing, propose again." },
  };
  const invalidOwner = result.error === "owner_signature_invalid";
  const unreadable = result.error === "owners_unreadable";
  const notRunHere = result.error === "safe_not_run_here";
  const row = unreadable ? { ok: false, headline: "Couldn’t check who controls the wallet.", sentence: "We couldn't check who controls the wallet right now. Try again in a moment.", action: "Try again" }
    : notRunHere ? { ok: false, headline: "Can’t be activated here.", sentence: "This mandate covers a wallet this computer doesn't manage, so it can't be activated here." }
    : invalidOwner ? { ok: false, headline: "This account can’t approve.", sentence: "Switch to an approval key and sign again.", action: "Use another approval key" }
    : (result.outcome ? table[result.outcome] : undefined) ?? { ok: !!result.approved, headline: result.approved ? "Done." : "That didn’t work.", sentence: result.approved ? "Orbit accepted your signature." : "Nothing was changed. Check again in a moment." };
  return (
    <div className={`outcome ${row.ok ? "ok" : "bad"}`} data-outcome={unreadable || notRunHere ? result.error : invalidOwner ? "owner_signature_invalid" : result.outcome ?? "unknown"}>
      <h3 className="wz-h">{row.headline}</h3>
      <p className="wz-lede" role={row.ok ? "status" : "alert"}>{row.sentence}</p>
      {row.action && (onRetry || onAnotherWallet) && <button className="primary" disabled={busy} onClick={invalidOwner ? onAnotherWallet : onRetry}>{row.action}</button>}

    </div>
  );
}
