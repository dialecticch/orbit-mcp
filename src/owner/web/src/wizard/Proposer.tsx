import type { ReactNode } from "react";
import { Address } from "./Address";
import { SafeKeyLink } from "./SafeKeyRecovery";
import { GO_AHEAD } from "./Working";
import { serviceCatchingUp, serviceFault, type ServiceFault, type Stage } from "./types";

/** Live owner facts from the status; the wallet approval or proposer address appears only when a human owner is verified. */
export interface OwnerFacts { operatorIsOwner: boolean | null; humanOwnerCount: number | null }
export function ownerVerdict(owners: OwnerFacts | null | undefined): "human" | "operator" | "unknown" {
  if (owners?.operatorIsOwner === false && (owners.humanOwnerCount ?? 0) >= 1) return "human";
  if (owners?.operatorIsOwner === true) return "operator";
  return "unknown";
}

export function Proposer({ stage, safe, operator, readyToContinue=false, stoppedContinue=false, owners=null, ownersLoading=false, exportOffered=false, runFault=null, actions=null, approve=null, onRecheck=null }: {
  stage: Stage; safe: string | null; operator: string | null; readyToContinue?:boolean;
  /** The last run stopped after the wallet step with the wallet known; the caller renders Continue setup. */
  stoppedContinue?: boolean; owners?: OwnerFacts | null;
  /** The owner facts are still being read; not yet a failure. */
  ownersLoading?: boolean;
  /** The caller renders "Continue with owner export" as the primary action; the sentence names it only then. */
  exportOffered?: boolean;
  /** The last run stopped on a typed Safe-service fault (the report's `stopped_code`); the stage itself may still read pending. */
  runFault?: ServiceFault | null;
  /** The service card's actions (primary, ghosts), rendered before the disclosure. */
  actions?: ReactNode;
  /** The wallet approval control, rendered when an owner must act. */
  approve?: ReactNode;
  /** Reads the owners again when they could not be read. A read only: it never sends, signs or registers anything. */
  onRecheck?: (() => void) | null;
}) {
  const needsOwner = stage.status.kind === "waiting" && stage.status.actor === "user";
  const unknown = stage.status.kind === "could_not_observe";
  // Safe's transaction service did not answer (rate limit, quota, outage):
  // the rail says so with a typed code on this stage, or the run report says
  // so with a typed stop code; never a text match. The service's own wording
  // stays behind the disclosure.
  const fault = serviceFault(stage.status) ?? runFault;
  const serviceDown = fault !== null;
  const busy = fault === "rate_limited" || fault === "monthly_quota";
  const verdict = ownerVerdict(owners);
  const catchingUp = !serviceDown && serviceCatchingUp(stage.status);
  const reading = !serviceDown && (needsOwner || unknown) && verdict === "unknown" && ownersLoading;
  const heading = readyToContinue || stoppedContinue ? "Connect your agent to your wallet."
    : catchingUp ? "Waiting for Safe’s service"
    : reading ? "Checking proposer access"
    : (needsOwner || unknown) && verdict === "operator" && !serviceDown ? "Checking proposer access"
    : serviceDown ? (busy ? "Safe’s service is busy right now." : "Safe’s service did not answer.")
    : (needsOwner || unknown) && verdict === "unknown" ? "Could not verify who controls your wallet"
    : needsOwner ? "Approve Orbit’s proposal key once"
    : unknown ? "Proposer verification unavailable" : stage.status.kind === "done" ? "Proposer registered" : "Checking proposer access";
  return <section className="wz-stop" data-stop="proposer" data-service-down={serviceDown || undefined}>
    <h2 className="wz-h">{heading}</h2>
    {readyToContinue ? <>
      {/* What it means for the owner; the two addresses are in the agent's details, not here. */}
      <p className="wz-lede">Your agent can then suggest changes to your wallet. Nothing happens until you approve it.</p>
    </> : stoppedContinue ? <>
      <p className="wz-lede">{GO_AHEAD}</p>
    </> : catchingUp ? <>
      <div className="wz-activity" data-running="true" aria-hidden="true"><i /></div>
      <p className="wz-lede" role="status">Waiting for Safe’s service to see your new wallet. This usually takes a minute.</p>
      <p className="wz-small">This page checks automatically.</p>
    </> : reading ? <>
      <div className="wz-activity" data-running="true" aria-hidden="true"><i /></div>
      <p className="wz-lede" role="status">Checking who controls your wallet…</p>
    </> : (needsOwner || unknown) && verdict === "operator" && !serviceDown ? <>
      <p className="wz-lede" role="status">Your agent still owns the wallet, so it registers the proposer itself before handing over; there is nothing for you to do.</p>
    </> : serviceDown ? <>
      <p className="wz-lede" role="status">{exportOffered
        ? "Your setup can continue without it. Export the setup batch and approve it in your Safe app; nothing is sent twice."
        : "Your setup can continue without it once the deployed wallet is saved. Resume setup, then export the setup batch; nothing is sent twice."}</p>
      {busy && <p className="wz-small">Safe’s service allows more requests with a free API key. Get one at <SafeKeyLink/>, then add it here.</p>}
      {actions}
    </> : (needsOwner || unknown) && verdict === "unknown" ? <>
      <p className="wz-lede" role="status">Orbit couldn’t confirm this yet. Check again in a moment.</p>
      {onRecheck && <button className="wz-primary" onClick={onRecheck}>Check again</button>}
    </> : needsOwner ? <>
      <p className="wz-lede">Approve Orbit’s proposal key once with your approval key. After that, changes wait in the queue of your wallet, a Safe smart wallet that you control.<br />The key can only suggest changes; you still approve them. It can never sign, approve or execute anything. If the queue can’t be used, you get the file instead.</p>
      <div className="wz-proposer-safe"><Address value={safe} label="Wallet" /></div>
      {approve && operator ? approve
        : <p className="wz-small" role="status">The wallet or its network is unavailable. Reconnect before approving.</p>}
      <p className="wz-small" role="status">Waiting for Safe to confirm. This page checks automatically.</p>
    </> : unknown ? <>
      <p className="wz-lede" role="status">Safe’s service could not confirm whether Orbit’s proposal key is approved. Its status is unknown.</p>
      <p className="wz-small">The key can only suggest changes; you still approve them. Do not approve again or sign again because this check failed.</p>
    </> : <>
      <div className="wz-activity" data-running={stage.status.kind === "active"} aria-hidden="true"><i /></div>
      <p className="wz-lede" role="status">{stage.status.kind === "done" ? "Proposer registration confirmed." : stage.status.kind === "pending" ? "Proposer registration has not started." : "Waiting for Safe’s service. This page updates automatically."}</p>
    </>}

  </section>;
}
