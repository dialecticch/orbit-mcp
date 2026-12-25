import {PROTECTION_STUCK_TITLE} from './ProtectionRestartCard';
import {callOrbit,lostAnswer,noAnswer,STEP_UNCONFIRMED} from '../transport';
import { formatEther } from "viem";
import { PhaseSteps } from "./Stepper";
import {Address} from './Address';
import { PackageSaveTrouble, packageSaveRefusal, type PackageSaveRefusal } from "./packageSave";
import {explicitScreens,rememberExplicitScreens,rememberReview,rememberedReview,reviewForScope} from './reviewReceipts';
import type {WizardIntegration,LiveSetupContext} from './setupIntegration';
import {requireFeatureScope} from '../console/featureDraft';
import { PreparePackages } from "./PreparePackages";
import { Trouble } from "./Trouble";
import { PackageSelection, copiedForChain, withoutUnavailable, STARTER_PACKAGES_LEDE, showPackageSelection, selectedPackages, readPackageSelection, persistPackageSelection, hasPackageSelection } from "./PackageSelection";
import { Erc20Allowlist, allowlistChoiceComplete, type AllowlistStatus } from "./Erc20Allowlist";
import { SetupMarkets } from "./SetupMarkets";
import { MARKET_LIST_NEEDED } from "../components/MarketsChoice";
import { GasTopUp, gasChoiceComplete, type GasStatus } from "./GasTopUp";
import { needsLocalRootActivation, setupLocallyActive } from "./readiness";
// Quiet task shell; machine stage dispatch and transaction gates remain authoritative.
import { useEffect, useRef, useState, type ReactNode } from "react";

import type { Envelope } from "./envelope";
import { ownerWords } from "./OwnConnection";
import { fetchRail, recordInputs, recordRpcProfile, runSetup, paidAccessWait, PAID_WAIT_RETRY_MS, preparationFailure, setupStop, setupWait, WAIT_UNREAD, SAVED_WAIT_MS, stopStage, typedStopCleared, connectionTrouble, connectionStillDown, START_LOST, START_LOST_AGAIN, preparationCause as typedPreparationCause, preparationRetryable, type PreparationCause } from "./envelope";
import { useRail } from "./useRail";
import { Held } from "./useHeld";
import { walletCreated } from "./setupIntegration";
import { connectionKept, ownerConnectionSaved } from "./productionSetupTransport";
import { readSetupStatus, useSetupStatus } from "./useSetupStatus";
import { stepsKey } from "./stepsKey";
import { StatusSource } from "./statusSource";
import { AccessCodeStep, countryRefusal } from "./AccessCodeGate";
import type { NetworkCapability, BatchPrerequisites, ProtectionStatus } from "../api";
import { chainKey } from "./timeline";
import { consoleCall } from "../api";
import { rememberCarriedLimits, rememberSetupLimits } from "./MandateLimits";
import { refusalData } from "../api";
import { SetupProgress, SetupDoneContext } from "./Stepper";
import { QuietChecking } from "./QuietChecking";
import { Working, PreparationProgress, NOTHING_TO_CONTINUE, RUNNING_LEDE, goAheadLede, CHECKING_SETUP } from "./Working";
import { StopFund } from "./StopFund";
import { APPROVAL_UNCONFIRMED, approvalFailedLine, postApproval, readAfterLost, type FundingPlan } from "./FundingPlanCard";
import { NewPlanOffer, askNewPlan, lowerFeesOn, lowerFeesWords, newPlanToApprove, noteLowerFees } from "./lowerFees";
import { askHandBack, askPriceWait, handedBack, HAND_BACK_AGAIN, HandBack, HandBackApproval, handBackToApprove, PLAN_WAIT_LONG, PLAN_WAIT_LONG_MS, PRICE_WAIT_LONG_MS, PRICE_SECOND_WAY, PRICE_SECOND_WAY_FAILED } from "./handBack";
import { OtherKeysNote } from "./OtherKeysNote";
import { PLAN_RUN_EVERY_MS, PLAN_RUN_MAX, PLAN_TOP_UP_PATIENCE_MS, planBusy, gasMoveState, PLAN_FUND_MAY_ARRIVE, gasByHand, gasByHandUnread, gasMayStillArrive, gasStepDigest, openBesides, statusSaysByHand, planReadFailure, planUnworked, planRunOutcome, planTopUpOpen, planSourceShort, PLAN_PRICE_WAIT, SourceShortFund, type SourceFunding } from "./SetupFunding";
import { Proposer, type OwnerFacts } from "./Proposer";
import { BatchPanel } from "../console/BatchPanel";
import { keystoreStopActions } from "./keystoreStop";
import { setSetupBusy } from "./setupActivity";
import { StopKeystore, keystoreBackupPending, clearKeystoreBackup } from "./StopKeystore";
import { SetAsideDone } from "./SetAsideWallets";
import { RecoveryBackup, backupHoldsSetup, backupScreenHeld, backupShownBefore, forgetBackupShown, rememberBackupShown } from "./RecoveryBackup";
import type { GatherSubmission } from "./GatherForm";
import { GatherForm } from "./GatherForm";
import { SigningCard } from "./Signing";
import { Complete } from "./Complete";
import { chainName } from "../console/ChainIcon";
import type { ServedPresets } from "./presets";
import type { PaymentMode } from "./types";

import type { ServiceFault, Stage, WizardState } from "./types";
import { asServiceFault, isSignPrompt, serviceFault, shownIndex } from "./types";


/// Which screen a stage gets, as a pure function, exported for test.
///
/// Keyed on the machine's stage ID first, never on position, because an adopted Safe's rail is shorter.
export function screenFor(st: Stage): string {
  // When a stage carries a fact of its own (`failed`, `contradicted`, `could_not_observe`), that fact owns the screen; only when
  // it does not does its identity decide. `pending`, `active` and `waiting` say nothing on their own, so identity may speak
  // for them. Same rule as the cursor's.
  const inPlay =
    st.status.kind === "pending" || st.status.kind === "active" || st.status.kind === "waiting";
  if (inPlay) {
    if (st.id === "routing") return "route";
    if (st.id === "operator_ready" && st.status.kind === "waiting") return "fund";
    if (st.id === "collect_inputs") return "setup";
  }
  switch (st.status.kind) {
    case "contradicted":
      return "contradicted";
    case "failed":
      return "failed";
    case "waiting":
      return "waiting";
    case "could_not_observe":
      return "could-not-observe";
    case "active":
    case "pending":
    case "done":
      // The fallback asserts ("your agent is doing this itself"), so it is narrow on purpose: it claims only for the kinds it is true of.
      return "working";
    case "skipped":
      return "no-screen";
  }
  const unhandled: never = st.status;
  return unhandled;
}

/** Leads the copied details: Orbit's words after it can name a fix, which is only right once a fresh check confirms it. */
export const CHECK_FIRST = "Run a setup check first. Change or remove nothing unless that check says the same.";

function Screen({
  st,
  operator,
  safe,
  lastSeen,
  stages,
  chain,
  onCeremonies,
  paymentModes,
  presets,
  mandateWhy = null,
  packages,
  packagesNote,
  onChangePackages,
  readinessKnown = true,
  justDone,
  onAdvance,
  onSubmitInputs,
  onPauseUpdates,
  onConfigure,
  requiresSetupPlan,
  workingLede,
  setupRunning,
  proposerOwners = null,
  received = null,
  chainId,
  fundNote,
  fundBelow,
  owners = null,
}: {
  /** The wallets that will own the new Orbit wallet (Orbit's prediction), shown before the start click. */
  owners?: string[] | null;
  /// One line above the funding screen (adding a network, when the spending plan couldn’t pay the gas).
  fundNote?: string;
  /** Below the address: the way back to Orbit sending the fees. */
  fundBelow?: ReactNode;
  /// The setup network's chain id, so the care level's wait is saved with the limits.
  chainId?: number;
  /// The served reason for the limits step, only with extra packages.
  mandateWhy?: string | null;
  /// The chosen packages, so the limits read as the first half of Approve.
  packages?: string[];
  packagesNote?: string | null;
  onChangePackages?: () => void;
  readinessKnown?: boolean;
  st: Stage;
  /// One-line next step for the idle working card, decided from typed facts upstream.
  workingLede?: string;
  setupRunning?: boolean;
  /// Live owner facts from the status; the proposer screen links to Safe settings only for a verified human owner.
  proposerOwners?: OwnerFacts | null;
  /** The gas received, for the gas-arrived screen. */
  received?: string | null;
  /// The rail's structured operator field, never mined out of a stage's prose or receipt detail.
  operator: string | null;
  safe: string | null;
  /// Wall-clock time of the machine's last rail answer, the funding screen's honest-wait fact. Null before the first rail.
  lastSeen: string | null;
  /// The whole rail, for the working screen's receipt timeline.
  stages: Stage[];
  /// Switch to the Ceremonies tab (mandate signing). Absent on the ?chain=
  /// deep-link path, which has no tabs.
  onCeremonies?: () => void;
  /// The envelope's own chain key, for explorer links. Null → no links.
  chain: string | null;
  /// The rail's own statement of how the credential can be paid.
  paymentModes: PaymentMode[];
  /// The served preset block from /api/config, or the reason there is none.
  presets: ServedPresets | { unavailable: string };
  justDone?: Stage;
  onAdvance: () => void;
  /// The real write, when there is one. Absent means the button is disabled
  /// and says why — never a spinner over nothing.
  onSubmitInputs?: (s: GatherSubmission) => Promise<void>;
  onPauseUpdates?: (paused: boolean) => void;
  onConfigure?: (route: "new" | "existing") => void;
  requiresSetupPlan?: boolean;
}) {
  const screen = screenFor(st);
  // An automatic, not-yet-done proposer step is just another row ticking over under the progress list.
  if (st.id === "proposer_set" && st.authority === "auto" && ["pending", "active"].includes(st.status.kind) && !serviceFault(st.status)) {
    return <Working stage={st} stages={stages} chain={chain} justDone={justDone} lede={workingLede} running={setupRunning} owners={owners} received={received} />;
  }
  if (st.id === "proposer_set" && !["failed", "contradicted"].includes(st.status.kind)) {
    return <Proposer stage={st} safe={safe} operator={operator} owners={proposerOwners} onRecheck={onAdvance} />;
  }
  if (screen === "route") return <GatherForm chain={chain} requiresSetupPlan={requiresSetupPlan} paymentModes={requiresSetupPlan ? [] : paymentModes} presets={presets} onSubmit={onSubmitInputs} onExisting={onConfigure ? () => onConfigure("existing") : undefined} />;
  if (screen === "fund") {
    // `backup` is null until the machine mints one and puts it on the wire; the screen renders no backup block for it.
    // The address is the rail's own `operator` field.
    return <>{fundNote && <p className="wz-small" role="status" data-fund-note="">{fundNote}</p>}{owners?.length?<OtherKeysNote owners={owners} chain={chain}/>:null}<StopFund address={operator} chain={chain} backup={null} lastSeen={lastSeen} onDone={onAdvance} />{fundBelow}</>;
  }
  // The composed gather form: the choices in one pass, the preset cards rendered from the served block, and the widened
  // record wire behind the one submit.
  if (screen === "setup") {
    return <GatherForm chain={chain} requiresSetupPlan={requiresSetupPlan} paymentModes={requiresSetupPlan ? [] : paymentModes} presets={presets} onSubmit={onSubmitInputs} onExisting={onConfigure ? () => onConfigure("existing") : undefined} />;
  }

  if (screen === "contradicted" && st.status.kind === "contradicted") {
    return (
      <Trouble stop="contradicted" headline="Saved progress and the chain disagree."
        sentence="Ask your agent to run a setup check before continuing; nothing will be sent until this is resolved."
        primary={{label: "Copy details for your agent", onClick: () => { try { void navigator.clipboard?.writeText(`${CHECK_FIRST} ${st.label}: this machine recorded ${st.status.kind === "contradicted" ? st.status.receipt_says : ""}; the chain says ${st.status.kind === "contradicted" ? st.status.chain_says : ""}`); } catch { /* clipboard unavailable; the details stay on screen */ } }}}/>
    );
  }
  if (screen === "failed" && st.status.kind === "failed") {
    return (
      <Trouble stop="failed" headline={`${st.label} didn’t finish.`}
        sentence={st.status.actor === "user"
          ? "Ask your agent to check this step, then try again. Completed steps are saved."
          : "This is on our side. Completed steps are saved; try again in a moment or ask your agent to check."}
        primary={{label: st.status.actor === "user" ? "Check again" : "Try again", onClick: onAdvance}}/>
    );
  }
  if (screen === "waiting" && st.status.kind === "waiting") {
    // A signature stop gets the sitting frame: the whole ledger of owed signatures, not an anonymous wait. Everything else
    // keeps the plain waiting card.
    if (isSignPrompt(st)) {
      return <SigningCard st={st} stages={stages} onCeremonies={onCeremonies} presets={presets} mandateWhy={mandateWhy} packages={packages} packagesNote={packagesNote} onChangePackages={onChangePackages} readinessKnown={readinessKnown} onLimitsReady={onAdvance} waitChainId={chainId} />;
    }
    return (
      <section className="wz-stop" data-stop="waiting">
        <h2 className="wz-h">{st.label}</h2>
        <p className="wz-lede">{NOTHING_TO_CONTINUE}</p>
      </section>
    );
  }
  // Gated by `keystoreStopActions`, so routing here and having something to
  // offer are one decision rather than two that can disagree.
  if (keystoreStopActions(st, operator).length > 0) {
    return <StopKeystore chain={chain ?? undefined} onCreated={onAdvance} onPauseUpdates={onPauseUpdates} />;
  }
  if (screen === "could-not-observe" && st.status.kind === "could_not_observe") {
    return (
      <Trouble stop="could-not-observe" headline={st.id==='ownership_transferred'?'Checking who controls your wallet.':st.id==='operator_ready'?'Orbit couldn’t check your agent’s wallet just now.':`${st.label} could not be checked.`}
        sentence={st.id==='operator_ready'?'Your progress is safe. Check again in a moment; nothing is sent until the payment is confirmed.':"We can’t confirm this step yet. Don’t send it again."}
        primary={{label: "Check again", onClick: onAdvance}}/>
    );
  }
  // The fallback asserts, so it must be narrow: it claims "your agent is doing this itself" only for the three kinds it is
  // true of, and says so plainly for anything else rather than guessing.
  if (screen === "working" && isSignPrompt(st)) {
    return <SigningCard st={st} stages={stages} onCeremonies={onCeremonies} presets={presets} mandateWhy={mandateWhy} packages={packages} packagesNote={packagesNote} onChangePackages={onChangePackages} readinessKnown={readinessKnown} onLimitsReady={onAdvance} waitChainId={chainId} />;
  }
  if (screen === "working") {
    return <Working stage={st} stages={stages} chain={chain} justDone={justDone} lede={workingLede} running={setupRunning} owners={owners} received={received} />;
  }
  return (
    <Trouble stop="no-screen" headline="This step has no screen yet."
      sentence="Ask your agent to continue this step in chat."/>
  );
}

/// The six answers that are not a rail. One switch, one voice: `unreachable` and `malformed` stay inside the same
/// vocabulary as the endpoint's own outcomes rather than beside it.
export function chainDisplayName(chain: string): string {
  return chainName(chain);
}

/** The card for an envelope that is not a rail: headline, one sentence, one primary. */
export function Outcome({ env, onRetry, checking = false }: { env: Envelope; onRetry?: () => void; checking?: boolean }) {
  if (env.outcome === "rail") return null;
  const network = chainDisplayName(env.chain);
  const retry = (label: string) => onRetry ? { label, onClick: onRetry, disabled: checking } : undefined;
  const reload = { label: "Reload", onClick: () => window.location.reload() };
  const card = (headline: string, sentence: string, primary?: { label: string; onClick?: () => void; disabled?: boolean; href?: string }) =>
    <Trouble stop={`outcome-${env.outcome}`} headline={headline} sentence={sentence} primary={primary}/>;
  switch (env.outcome) {
    case "not_started":
      // The start of a new network, said as what happens, with the step bar like first setup.
      return <><PhaseSteps phase="Start" addNetwork/>{card(`Add ${network.replace(/ mainnet$/, "")} to your Orbit.`, `Orbit sets up your Orbit wallet on ${network.replace(/ mainnet$/, "")} with the same owner address and limits you already use.`, retry("Start"))}</>;
    case "unreachable":
      return card("Orbit isn’t answering.", "Make sure Orbit is running on this computer, then reconnect.", retry("Reconnect") ?? reload);
    case "malformed":
    case "invalid_rail":
      return card("Orbit sent an answer this page can’t read.", "Reload the page. If this keeps happening, restart Orbit.", reload);
    case "could_not_observe":
      return card(`Could not check ${network} right now.`, "Your progress is safe. Orbit keeps checking and will pick up where you left off.", retry("Check again"));
    case "not_addressable":
      // Orbit's own sentence; the connection is chosen right here (the connection bar below), then Check again.
      return card(`Connect Orbit to ${network.replace(/ mainnet$/, "")}.`, env.actor === "user" && env.why ? env.why : `Orbit has no network connection for ${network.replace(/ mainnet$/, "")} yet. Choose how Orbit connects, then check again.`, retry("Check again"));
    default:
      return card("Something did not work.", "Nothing was sent twice. Check again in a moment.", retry("Check again"));
  }
}

/// The live wizard: the same chrome, driven by the endpoint.
///
/// The polling interval (five seconds, suited to watching for funds to land) belongs to the page, not the contract,
/// so it can change without a re-pin.

/// The token is a prop, not an import: the entry point owns browser globals (`../api` reads `location.search` at import
/// time), so the wizard stays a function of its arguments.
export function canResumeStage(stage: Stage | undefined): boolean {
  return stage?.status.kind === "pending" && stage.authority === "auto" &&
    !["routing", "collect_inputs"].includes(stage.id);
}

export interface BroadcastRecord { step: string; state: 'confirmed' | 'unconfirmed' | 'reverted' | 'send_failed'; tx_hash?: string | null; detail?: string; at_unix?: number }
/** Typed from the executor's own broadcast record; a stop sentence never decides this. */
export function hasUnconfirmedRequest(log: { stopped?: string | null; stopped_state?: string | null; broadcast?: BroadcastRecord | null; send_dropped?: boolean | null } | null, stageId: string | null): boolean {
  // A send Orbit proved dropped is not confirming any more.
  return !!log?.broadcast && log.broadcast.state === 'unconfirmed' && log.broadcast.step === stageId && log.stopped_state === stageId && log.send_dropped !== true;
}
/** The line under a confirming send, one Orbit can no longer
 * see (one node's view: safe to retry, never "it never happened"), or one
 * another transaction replaced. */
export function confirmingCopy(state: "waiting" | "gone" | "replaced"): string {
  return state === "gone"
    ? "We can’t see this transaction on the network anymore. It’s safe to try again: Orbit checks the chain first and won’t do anything twice."
    : state === "replaced"
      ? "Another transaction from Orbit’s account took this one’s place, so this one won’t go through. Continue setup: Orbit checks the chain first and won’t do anything twice."
      : "Waiting for the network to confirm your transaction. Do not send it again.";
}
/**
 * The executor's typed record says the last send for THIS step failed
 * (`send_failed`: the network connection refused it) or mined and reverted.
 * Keyed on the record, never on the stop sentence, which is technical.
 */
export function lastSendFailure(log: { stopped_state?: string | null; broadcast?: BroadcastRecord | null } | null, stageId: string | null): 'send_failed' | 'reverted' | null {
  const state = log?.broadcast?.state;
  if (!stageId || log?.stopped_state !== stageId || log?.broadcast?.step !== stageId) return null;
  return state === 'send_failed' || state === 'reverted' ? state : null;
}
/**
 * A failed send may still have been accepted by the network (the executor
 * calls it "a cause, not a verdict"), so the screen never claims nothing
 * changed and never re-sends until a check shows the step did not land. A
 * revert is definite: it was mined and changed nothing.
 */
const SEND_FAILURE_COPY = {
  send_failed: { lede: "The last step may not have gone through.", sentence: "Check before trying again." },
  checked_absent: { lede: "The last step didn’t go through.", sentence: "It didn’t go through, so nothing changed. You can try again." },
  check_failed: { lede: "The last step may not have gone through.", sentence: "The check didn’t finish. Check again in a moment." },
  // The network holds a transaction it has not confirmed yet.
  still_pending: { lede: "The last step may still be on its way.", sentence: "The network hasn’t confirmed it yet. Check again in a moment." },
  reverted: { lede: "The last step didn’t go through.", sentence: "The network turned it down, so nothing changed. Try again, and if it happens again, ask your agent to check your setup." },
} as const;
export type DominantSetupScreen = 'handoff_waiting' | 'handoff_reverted' | 'handoff_unknown' | 'credential' | 'credential_unavailable' | 'credential_unreadable' | 'credential_legacy' | null;
/** One dominant next action from typed facts; everything else is collapsed detail. */
export function dominantSetupScreen(prereq: BatchPrerequisites | null | undefined, activeId: string | null | undefined, options: { integrationCredential: boolean }): DominantSetupScreen {
  const handoff = prereq?.handoff, credential = prereq?.credential;
  if (!handoff || !credential) return null;
  if (activeId === 'ownership_transferred' && handoff.state === 'broadcast_unconfirmed') return 'handoff_waiting';
  if (activeId === 'ownership_transferred' && handoff.state === 'reverted') return 'handoff_reverted';
  if (activeId === 'ownership_transferred' && handoff.state === 'unknown') return 'handoff_unknown';
  const settled = handoff.state === 'confirmed' || handoff.state === 'not_applicable';
  if (!settled) return null;
  // A file Orbit cannot read is a repair; a key from an earlier release is unsupported. Neither opens a quote.
  if (credential.state === 'unreadable') return 'credential_unreadable';
  if (credential.state === 'legacy_unscoped') return 'credential_legacy';
  const needs = credential.state === 'missing' || credential.state === 'wrong_safe_only';
  if (!needs) return null;
  if (credential.issuance_unavailable) return 'credential_unavailable';
  return options.integrationCredential ? 'credential' : null;
}

/** Stages that continue by themselves after the one "Continue setup" click of this session. */
/** Adding a network, the line above the funding screen when the spending plan couldn’t pay the gas. */
export const PLAN_FUND_FALLBACK="Your spending plan couldn’t move the network fees. Send them yourself below.";
/** The same line when the plan couldn’t be read at all within the bounded wait. */
export const PLAN_FUND_UNREAD="Orbit couldn’t work out how to move your agent’s network fees just now, so nothing was moved. Send them yourself below.";
/** The same line when Orbit stopped its own transfer because the owner chose to send the fees. */
export const PLAN_FUND_CHOSEN="Orbit now waits for your agent’s network fees from you. Send them below.";
/** Another run holds the plan for a moment, so ending the transfer is asked again soon, a few times. */
export const END_SOON_MS=5000,END_SOON_TRIES=3;
type FundingPlanRead={status?:string;approved?:boolean;networks?:{chain?:string;lines?:{kind?:string}[]}[]}|null;
/** An approved, active spending plan with a gas line for this network: it pays the new agent wallet's gas. */
export function planPaysGas(plan:FundingPlanRead,chain:string):boolean{
  return !!plan&&plan.status==="active"&&plan.approved===true&&!!plan.networks?.find(n=>n.chain===chain)?.lines?.some(l=>l.kind==="gas_route");
}
/** After the owner's Start click, every pending stage only Orbit does runs by itself
 *  (the module, the proposer, the handover, and any later automatic stage). The Start click itself, the owner's
 *  input and funding, and anything that needs the owner's signature never run by themselves. */
// module_deployed is created inside the owner's approval (covered by Approve), never run on its own.
// safe_deployed runs only after the owner's own Start click recorded consent (the corridor key), never before it.
const OWNER_GIVEN_STAGES=['collect_inputs','operator_ready','module_deployed'];
/** A wei amount as a short decimal (up to 6 places, trailing zeros dropped). */
export function trimEther(wei:string):string{const [w,f='']=formatEther(BigInt(wei)).split('.');const cut=f.slice(0,6).replace(/0+$/,'');return `${w}${cut?'.'+cut:''}`;}
export function corridorStageFor(active:Stage|undefined|null):string|null{
 return active&&active.status.kind==='pending'&&active.authority==='auto'&&!OWNER_GIVEN_STAGES.includes(active.id)?active.id:null;
}
/** A stage still pending after its run is tried again after a fresh read, this many times, before the page asks. */
export const CORRIDOR_TRIES=3;
/** How long the proposal-key step must hold before it shows. */
export const PROPOSER_HOLD_MS=1000;
/** How long setup waits to take the default packages before showing the packages screen. */
export const AUTO_PACKAGES_MS=8000;
/** The run the owner starts with "Start Orbit setup"; when it ends, the page says so before moving on. */
export const WALLET_RUN_STAGES=['safe_deployed','proposer_set','ownership_transferred'];
export const WALLET_READY_MS=2500;
/** "Your Orbit wallet is ready." shows once per wallet; a flapping read must not replay it. */
export function firstReadyMoment(storage:Pick<Storage,'getItem'|'setItem'>,chain:string,operator:string|null|undefined):boolean{
 const key=`orbit:wallet-ready:${chain}:${(operator??'').toLowerCase()}`;
 try{if(storage.getItem(key))return false;storage.setItem(key,'1');}catch{/* shown; nothing to remember it in */}
 return true;
}
/** When the setup can't be prepared, drafted limits waiting for a signature are signed on their own
 *  (the two-step path) instead of inside a setup review whose Prepare can't run. */
export function limitsSignedAlone(active:Stage|undefined|null,prereq:BatchPrerequisites|null|undefined):boolean{
 return active?.id==='mandate_signed'&&prereq?.mandate?.pending_proposal===true&&prereq.mandate.answers_needed!==true&&prereq.composition_available===false;
}
/** The last rail each network's setup showed, for the moment a re-keyed view has not read Orbit yet (display only). */
const shownRail=new Map<string,WizardState>();
/** Packages still to prepare, so a run has something to do: at the setup review, whatever the review can't generate yet;
 * before it, once the wallet is handed over and package access is paid for but the selected packages aren't installed or
 * composed. `run_quick_setup` installs and composes them itself (never buys), so the preparation screen and its Continue
 * apply at any stage. */
export function packagesStillToPrepare(active: Stage | undefined, prereq: BatchPrerequisites | null | undefined, rail: WizardState | null): boolean {
  if (!active || !prereq || prereq.execution_confirmed) return false;
  if (active.id.startsWith("batch")) return !prereq.can_generate;
  // The owner's limits are the blocker: the limits form or the sign card, never a Prepare that stops again.
  if (prereq.mandate?.answers_needed === true || prereq.mandate?.pending_proposal === true) return false;
  const handoffStage = rail?.stages.find(s => s.id === "ownership_transferred");
  const handedOver = (!handoffStage || handoffStage.status.kind === "done") && (!prereq.handoff || ["confirmed", "not_applicable"].includes(prereq.handoff.state));
  // Only uninstalled packages, not composition alone: once installed, composing can wait on the owner's limits
  // (mandate_required), and a run would stop at the same place again. The
  // limits step gets its own screen from Orbit's typed mandate fact.
  return handedOver && !!prereq.credential_saved && !prereq.packages_ready;
}
/** On the owner page the proposal key is never a first-setup screen. A proposer stage
 *  waiting on the owner, or one Safe's service couldn't serve, goes on to Approve: the owner approves with their
 *  wallet or the file, neither of which needs the key. The key is asked once, at the first later Safe-app change (or
 *  here, only if the owner picks "Send to your Safe app instead"). A proposer Orbit runs by itself keeps running; a
 *  wallet Orbit still has to record keeps its screen (its Resume lives there). */
/** The stage the page shows (a cursor on a skipped step shows the next one), so the setup route and the screen never disagree. */
export function routeStage(rail: WizardState | null | undefined): Stage | undefined {
  if (!rail) return undefined;
  const i = shownIndex(rail);
  return i >= 0 ? rail.stages[i] : undefined;
}
export function proposerScreen(active: Stage | undefined | null, o: { walletNotRecorded: boolean; runFault?: unknown }): 'proposer' | 'approve' | 'auto' | 'other' | null {
  if (active?.id !== 'proposer_set') return null;
  if (o.walletNotRecorded) return 'proposer';
  const st = active.status;
  if ((st.kind === 'waiting' && st.actor === 'user') || serviceFault(st) !== null || !!o.runFault) return 'approve';
  if (active.authority === 'auto' && ['pending', 'active'].includes(st.kind)) return 'auto';
  // Anything else (an unreadable or contradicted proposer) keeps the recovery screen.
  return 'other';
}
/** The limits form needs a reason to show. Orbit serves one with extra packages; when the owner still has
 *  limits to answer for another reason, this plain one stands in, so the step never waits with no form. */
export const LIMITS_WHY_DEFAULT = "Your agent acts only within limits you set. Set them here, then you sign them with your setup.";
export function limitsWhy(readiness: BatchPrerequisites | null | undefined): string | null {
  if (readiness?.mandate_why) return readiness.mandate_why;
  return readiness?.mandate?.answers_needed === true && readiness.mandate.pending_proposal !== true ? LIMITS_WHY_DEFAULT : null;
}
export function canStartSetup(stage: Stage | undefined, context: {
  railAvailable: boolean; recoveryPending: boolean; registrationUnknown: boolean;
  needsPackagePreparation: boolean; awaitingConfirmation: boolean; requestFailed: boolean;
}): boolean {
  if (!context.railAvailable || context.recoveryPending || context.awaitingConfirmation || context.requestFailed) return false;
  // Proposer access cannot be checked before deployment. It gates package
  // preparation, not recording a funded operator or creating the Safe.
  if (stage?.id.startsWith("batch") && context.registrationUnknown) return false;
  return canResumeStage(stage) || context.needsPackagePreparation;
}

export function SetupSitting({ rail, children, phase, credentialPaymentNotice, checking }: { rail: WizardState | null; children: ReactNode; phase?: string; credentialPaymentNotice?: string|null;
  /** The status answer keeps a fact Orbit could not determine this time: the step stays and says it is checking. */
  checking?: boolean }) {
  // A done screen inside this frame (see useSetupDone) marks every phase passed.
  const [done, setDone] = useState(false);
  return <div className="wz-chrome" data-wizard>

    <div className="wz-layout">
      <div className="wz-body"><div className="wz-col">
        {rail && <SetupProgress state={rail} phaseOverride={done ? "Setup complete" : phase} />}
        {checking&&<p className="wz-small wz-muted wz-quiet-later" role="status" data-held="">Checking your setup…</p>}
        {credentialPaymentNotice&&<p className="wz-small" role="status">{credentialPaymentNotice}</p>}<SetupDoneContext.Provider value={setDone}>{children}</SetupDoneContext.Provider>
      </div></div>
    </div>
  </div>;
}

/** The protection step's headline by typed status; the backend's sentence stays the lede. */
/**
 * Protection's next names the tool that does the step, `prepare_watchdog` or
 * `get_protection_plan`, with the Safe's full identity. The page's one button stands for it when that identity is
 * this network's (matched on `expected_chain_id`). An older Orbit's `run_quick_setup` with the chain still counts.
 */
export function protectionNextRuns(next: ProtectionStatus["next_action"] | undefined, chain: string, chainId?: number): boolean {
  if (!next) return false;
  if (next.tool === "run_quick_setup") return next.args?.chain === chain;
  if (next.tool !== "prepare_watchdog" && next.tool !== "get_protection_plan") return false;
  const id = Number((next.args as { expected_chain_id?: unknown } | undefined)?.expected_chain_id);
  if (!Number.isInteger(id) || id <= 0) return false;
  return chainId !== undefined ? id === chainId : chainKey(id) === chain;
}
export function protectionHeadline(status: string | undefined): string {
  switch (status) {
    case "needs_funding": return "Turn on protection.";
    case "needs_watchdog": return "Turn on protection.";
    case "watchdog_stuck": return PROTECTION_STUCK_TITLE;
    case "unknown": return "Your protection wallet’s balance couldn’t be read.";
    case "watchdog_unverified": return "Protection is running but hasn’t reported yet.";
    case "unsupported_host": return "Protection can’t run on this computer.";
    default: return "Finish protection setup.";
  }
}

export function LiveWizard({
  chain,
  token,
  presets,
  onCeremonies,
  network,
  onConsole,
  onManage,
  onSetupConfirmed,
  onConfigure,
  integration,
}: {
  chain: string;
  token: string;
  integration?:WizardIntegration;
  /// See Screen — absent on the ?chain= deep-link path.
  onCeremonies?: () => void;
  network?: NetworkCapability;
  onConsole?: () => void;
  onBatch?: () => void;
  onManage?: () => void;
  onSetupConfirmed?: () => void;
  onConfigure?: (route: "new" | "existing") => void;
  /// Parsed once at the boundary by the entry point; the wizard owns no fetch of config. `unavailable` carries the parse refusal's words.
  presets: ServedPresets | { unavailable: string };
}) {
  const { env: readEnv, rail, lastSeen, checking, settling, doubted, paused, setPaused, recheck: recheckRail } = useRail(chain, token, network?.quick_setup !== false, integration?.readRail, integration?.key);
  const [statusRevision, setStatusRevision] = useState(0);
  const recheck = () => { recheckRail(); setStatusRevision(n => n + 1); };
  // Status polling can replace the child that paused rail updates during
  // key creation. Recovery completion therefore releases the pause here.
  const recoveryCompleted = () => { setPaused(false); recheck(); };
  const [running, setRunning] = useState(false);
  const setupStatus = useSetupStatus(chain, token, !!rail, statusRevision, integration?.scope, integration?.sourceSafe,
    { live: running, steps: stepsKey(rail) });
  useEffect(()=>integration?.onStatus?.(setupStatus.data),[setupStatus.data,integration?.onStatus]);
  const recovery = setupStatus.data?.recovery_backup ?? null;
  const protection = setupStatus.data?.protection;
  const batchPrerequisites = setupStatus.data?.batch_prerequisites ?? null;
  // Orbit's answer contradicts the saved progress and no second read has confirmed it yet: it counts as not read, so nothing is
  // offered or started. An executed setup goes by its own screens, as before.
  const secondRead = !!doubted && !batchPrerequisites?.execution_confirmed;
  const env = secondRead ? null : readEnv;
  // Adding a network under signed limits never asks for the limits again. When Orbit says this
  // wallet isn't covered, the page drafts the same limits plus this wallet (never active without the owner's signature)
  // and keeps its id, so Approve signs exactly that draft. Asked once per wallet; Orbit's refusal is not shown.
  const carryOverAsked = useRef<string | null>(null);
  const carryOverTries = useRef(0);
  const [carryOverTick, setCarryOverTick] = useState(0);
  // When the carry-over proposal was last sent or answered (issue 361): a status read that began before it is stale.
  const carryOverAt = useRef(0);
  const carryOverKey = `${chain}:${setupStatus.data?.safe ?? ""}`;
  useEffect(() => {
    const m = batchPrerequisites?.mandate;
    // Orbit says so on the setup prerequisites, or on the add-network record (also before the new wallet exists).
    const uncovered = m?.uncovered === true || setupStatus.data?.add_chain?.mandate?.uncovered === true;
    if (!uncovered || m?.pending_proposal === true || carryOverAsked.current === carryOverKey) return;
    carryOverAsked.current = carryOverKey;
    carryOverAt.current = Date.now();
    consoleCall<{ proposal_id?: unknown }>("propose_global_mandate", { carry_over: true })
      .finally(() => { carryOverAt.current = Date.now(); })
      .then(answer => { if (typeof answer?.proposal_id === "string") { rememberSetupLimits(answer.proposal_id); rememberCarriedLimits(answer.proposal_id); } })
      .catch(e => {
        // Nothing to carry over, or other limits already wait: Approve shows those as they are. Anything
        // else may pass: asked again after 15 s, at most three times.
        const code = refusalData(e)?.code;
        if (code === "nothing_uncovered" || code === "proposal_pending" || code === "carry_over_alone" || carryOverTries.current >= 2) return;
        carryOverTries.current += 1;
        setTimeout(() => { carryOverAsked.current = null; setCarryOverTick(n => n + 1); }, 15_000);
      });
  }, [batchPrerequisites?.mandate?.uncovered, batchPrerequisites?.mandate?.pending_proposal, setupStatus.data?.add_chain?.mandate?.uncovered, carryOverKey, carryOverTick]);
  // The server's confirmation after old wallets were set aside, held
  // here so the next status read can't replace it before the owner reads it.
  const [setAsideNote, setSetAsideNote] = useState<string | null>(null);
  const [initialGather, setInitialGather] = useState(false);
  useEffect(() => {
    if (env?.outcome === "not_addressable" && network?.quick_setup) setInitialGather(true);
  }, [env?.outcome, network?.quick_setup]);
  const [preparationError, setPreparationError] = useState<string | null>(null);
  // The typed cause behind preparationError, when the report names one.
  const [preparationCause, setPreparationCause] = useState<PreparationCause | null>(null);
  // preparationError came from a connection that failed while preparing; the setup screen tries again by itself.
  const [preparationRetry, setPreparationRetry] = useState(false);
  const [runError, setRunError] = useState<string | null>(null);
  // Orbit's own sentence for the refusal behind runError, when it gave one.
  const [runErrorWords, setRunErrorWords] = useState<string | null>(null);
  // The request that starts setup got no answer. Said until the next run, or until setup has moved past its start.
  const [startLostFor, setStartLostFor] = useState<string | null>(null);
  const runErrorLine = runErrorWords ?? "Setup stopped before finishing. Check the current status before continuing.";
  const [runFault, setRunFault] = useState<ServiceFault | null>(null);
  // A run that only couldn't read the network, in Orbit's words. Shown, nothing more: automatic runs don't look at it.
  const [runWait, setRunWait] = useState<{ sentence: string; stage: string | null; /** The steps were all done already, so that can't be what ends it: only the next try does. */ late: boolean;
    /** The run's own text when only the general sentence stands for it. That one waits for this run's record: a send that isn't
     *  confirmed yet can look like a lost connection too, and then nothing may invite another try. */ unproven: string | null; run: number;
    /** Trying again can help. */ again: boolean } | null>(null);
  // How many runs of this page have ended, and up to which one the saved record has been read since.
  const runsEnded = useRef(0);
  const [recordOf, setRecordOf] = useState(-1);
  // The setup this page has run itself; its own answer then counts, not the saved record.
  const [ranScope, setRanScope] = useState<string | null>(null);
  const [runStop, setRunStop] = useState<(NonNullable<ReturnType<typeof setupStop>> & { stage: string | null }) | null>(null);
  // The one setup click is remembered in this browser for this wallet's setup (its network and operator key),
  // so a reload or a new tab carries on by itself. A stop or failure still revokes it.
  // No key (and nothing stored) until the operator is known; never a shared "…:none" entry.
  const corridorKey=rail?.operator?`orbit:setup-corridor:${chain}:${rail.operator.toLowerCase()}`:null;
  // The typed code behind runError, when the server gave one.
  const [runErrorCode, setRunErrorCode] = useState<string | null>(null);
  // The run got no answer: Orbit may have carried it out, also while a later check of it fails.
  const [runLostAt, setRunLostAt] = useState<number | null>(null);
  const runLost = runLostAt !== null;
  useEffect(() => { if (!runError) { setRunErrorCode(null); setRunLostAt(null); } }, [runError]);
  const [checkingRequest, setCheckingRequest] = useState(false);
  const currentScope = useRef({ chain, token, key:integration?.key });
  currentScope.current = { chain, token, key:integration?.key };
  // Only this page's explicit confirmation records review. Background status
  // polling may invalidate it but must never substitute another tab's consent.
  // This tab's own review also comes back after a reload in the same tab (never another tab's).
  const [reviewedGas, storeReviewedGas] = useState<GasStatus | null>(()=>reviewForScope(integration?.reviewReceipts?.gas,chain,integration?.scope)??rememberedReview<GasStatus>('gas',chain,integration?.scope));
  const setReviewedGas=(status:GasStatus)=>{if(integration?.reviewReceipts)integration.reviewReceipts.gas=status;rememberReview('gas',status);storeReviewedGas(status);};
  const [reviewedAllowlist, storeReviewedAllowlist] = useState<AllowlistStatus | null>(()=>reviewForScope(integration?.reviewReceipts?.allowlist,chain,integration?.scope)??rememberedReview<AllowlistStatus>('allowlist',chain,integration?.scope));
  const setReviewedAllowlist=(status:AllowlistStatus)=>{if(integration?.reviewReceipts)integration.reviewReceipts.allowlist=status;rememberReview('allowlist',status);storeReviewedAllowlist(status);};
  useEffect(() => {
    storeReviewedGas(reviewForScope(integration?.reviewReceipts?.gas,chain,integration?.scope)??rememberedReview<GasStatus>('gas',chain,integration?.scope));
    storeReviewedAllowlist(reviewForScope(integration?.reviewReceipts?.allowlist,chain,integration?.scope)??rememberedReview<AllowlistStatus>('allowlist',chain,integration?.scope));
    setGasStatus(null);setAllowlistStatus(null);
  }, [chain,integration?.key]);
  const [allowlistStatus,setAllowlistStatus] = useState<AllowlistStatus|null>(null);
  const [allowlistError,setAllowlistError] = useState<string|null>(null);
  useEffect(()=>{if(!rail?.operator)return;let alive=true;
    void import("../api").then(({consoleCall})=>consoleCall<AllowlistStatus>("get_erc20_allowlist",{chain,...(integration?.scope?{safe:integration.scope.safe}:{})}))
      .then(s=>{requireFeatureScope(s,chain,integration?.scope?.safe,integration?.scope?.address);if(alive){setAllowlistStatus(s);setAllowlistError(null);}}).catch(e=>{if(alive)setAllowlistError(String(e));});
    return()=>{alive=false;};
  },[chain,rail?.operator,lastSeen,integration?.key]);
  const [gasStatus, setGasStatus] = useState<GasStatus | null>(null);
  const [gasError, setGasError] = useState<string | null>(null);
  const gasSupported = ["base", "mainnet", "eth", "optimism", "op", "hyperevm"].includes(chain);
  useEffect(() => {
    if (!gasSupported || !rail?.operator) return;
    let alive = true;
    void import("../api").then(({consoleCall}) => consoleCall<GasStatus>("get_gas_top_up", {chain,...(integration?.scope?{safe:integration.scope.safe}:{})}))
      .then(s => { requireFeatureScope(s,chain,integration?.scope?.safe,integration?.scope?.address);if (alive) { setGasStatus(s); setGasError(null); } })
      .catch(e => { if (alive) setGasError(String(e)); });
    return () => { alive = false; };
  }, [chain, gasSupported, rail?.operator, lastSeen,integration?.key]);
  const requiredPackages = batchPrerequisites?.required_package_ids;
  const selectedPlanKey = JSON.stringify(batchPrerequisites?.setup_plan?.package_ids ?? []);
  const [selectedOptional,setSelectedOptional]=useState(()=>readPackageSelection(chain));
  const [packageAvailability,setPackageAvailability]=useState(false);
  const [packageLoadFailed,setPackageLoadFailed]=useState(false);
  const [packagesAccepted,setPackagesAccepted]=useState<string|null>(null);
  const [requestedPackagesScope,setRequestedPackagesScope]=useState<string|null>(null);
  const [packageSaveError,setPackageSaveError]=useState<PackageSaveRefusal|null>(null);
  const [savingPackages,setSavingPackages]=useState(false);
  // Orbit's words for a paid package waiting for an access code's grant (selection), and the same wait at
  // preparation; both are waits, never errors.
  const [packagesNote,setPackagesNote]=useState<string|null>(null),[paidWait,setPaidWait]=useState<string|null>(null);
  // A first setup takes the default packages without the packages screen;
  // Approve lists them with Change. The screen shows when the owner asks (Change), or when the defaults can't be
  // taken (the list can't load, a default isn't available, saving fails, or it takes too long).
  const [autoDefaults,setAutoDefaults]=useState<string[]|null>(null),[autoFellBack,setAutoFellBack]=useState<string|null>(null);
  const autoAccepted=useRef<string|null>(null);
  // After the owner's Change, every package screen shows as before; nothing is taken by itself again.
  const [changing,setChanging]=useState(false),[gasFellBack,setGasFellBack]=useState<string|null>(null);
  const selectionKey=`makina-package-confirmed:${chain}:${batchPrerequisites?.safe_address??""}`;
  const packageViewScope=JSON.stringify([chain,batchPrerequisites?.safe_address,integration?.key,token]);
  // Once on the package screens in this tab (Change, or a fallback), a reload keeps the owner there.
  const explicitKey=`${chain}:${(batchPrerequisites?.safe_address??'').toLowerCase()}:${integration?.key??''}`;
  const explicit=changing||explicitScreens(explicitKey);
  const backToPackages=()=>{setChanging(true);rememberExplicitScreens(explicitKey);setRequestedPackagesScope(packageViewScope);setPackagesAccepted(null);try{sessionStorage.removeItem(selectionKey);}catch{}};
  useEffect(()=>{setSelectedOptional(batchPrerequisites?.package_selection_confirmed ? (batchPrerequisites.setup_plan?.package_ids ?? []).filter(id=>!requiredPackages?.includes(id)) : readPackageSelection(chain));try{setPackagesAccepted(sessionStorage.getItem(selectionKey) ?? (batchPrerequisites?.package_selection_confirmed ? JSON.stringify(batchPrerequisites.setup_plan?.package_ids) : null));}catch{setPackagesAccepted(null);}},[chain,selectionKey,batchPrerequisites?.package_selection_confirmed,selectedPlanKey]);
  const scopeIsCurrent=()=>currentScope.current.chain===chain&&currentScope.current.token===token&&currentScope.current.key===integration?.key;
  const acceptPackages=async(optionalOverride?:string[])=>{
    const optional=optionalOverride??selectedOptional;
    if (!requiredPackages) { setPackageSaveError({sentence:"Your required packages are still loading. Try again in a moment.",detail:"Required packages are still loading."}); return; }
    setSavingPackages(true);setPackageSaveError(null);
    try{
      const {consoleCall}=await import("../api");
      if(!scopeIsCurrent())return;
      const answer=integration?.selectPackages?await integration.selectPackages(selectedPackages(optional,requiredPackages)):await consoleCall<import('./setupIntegration').PackageSelectionAnswer>("select_setup_packages",{chain,package_ids:selectedPackages(optional,requiredPackages)});
      setPackagesNote(answer&&typeof answer.paid_access_pending_words==='string'&&answer.paid_access_pending?.length?answer.paid_access_pending_words:null);
      if(!scopeIsCurrent())return;
      const accepted=JSON.stringify(selectedPackages(optional,requiredPackages));
      try{sessionStorage.setItem(selectionKey,accepted);}catch{/* selected plan is also recorded by Orbit */}
      setPackagesAccepted(accepted);setRequestedPackagesScope(null);recheck();
    }catch(e){
      // A package this network lacks is dropped and the rest saved, once; any other refusal shows.
      const rest=withoutUnavailable(optional,e);
      if(rest&&rest.length!==optional.length&&scopeIsCurrent()){setSelectedOptional(rest);persistPackageSelection(chain,rest);setSavingPackages(false);void acceptPackages(rest);return;}
      if(scopeIsCurrent())setPackageSaveError(packageSaveRefusal(e));}finally{if(scopeIsCurrent())setSavingPackages(false);}
  };
  // Adding a network records the source wallet's packages once, with no packages
  // screen. Approve still lists what the setup allows; packages change later in Settings. If recording fails, the screen shows.
  const copiedPackages=integration?.copiedPackages;
  const copyTried=useRef<string|null>(null);
  const copyingPackages=!!copiedPackages&&!packageSaveError&&requestedPackagesScope!==packageViewScope;
  useEffect(()=>{
    const access=batchPrerequisites?.catalog_access_available??!!batchPrerequisites?.credential_saved;
    if(!copiedPackages||!requiredPackages||!access||packagesAccepted||batchPrerequisites?.package_selection_confirmed||copyTried.current===packageViewScope)return;
    copyTried.current=packageViewScope;
    // Only what the new network offers is copied, so arriving never shows a failed save.
    void (async()=>{
      let catalog:{package_id:string;chains:number[]}[]|null=null;
      try{const {consoleCall}=await import("../api");catalog=(await consoleCall<{packages:{package_id:string;chains:number[]}[]}>("list_packages",{chain:network?.chain_id})).packages;}catch{catalog=null;}
      if(!scopeIsCurrent())return;
      const optional=copiedForChain(copiedPackages,requiredPackages,catalog,network?.chain_id??0);
      setSelectedOptional(optional);void acceptPackages(optional);
    })();
  },[copiedPackages,requiredPackages,batchPrerequisites?.catalog_access_available,batchPrerequisites?.credential_saved,packagesAccepted,batchPrerequisites?.package_selection_confirmed,packageViewScope]); // eslint-disable-line react-hooks/exhaustive-deps
  // Package selection remains a separate, explicit step after access is ready.
  const [lastRun, setLastRun] = useState<{ chain: string; stopped?: string | null; stopped_state?: string | null; stopped_code?: string | null; retry?: boolean | null; reached?: string | null; at_unix?: number | null; broadcast?: BroadcastRecord | null; send_dropped?: boolean | null; send_replaced?: boolean | null } | null>(null);
  // Which scope's last-run has been read at
  // least once. Until then nothing runs by itself and nothing says "ready".
  const lastRunScope = `${chain}:${integration?.key ?? ""}`;
  const [lastRunReadFor, setLastRunReadFor] = useState<string | null>(null);
  const lastRunRead = lastRunReadFor === lastRunScope;
  // A read for this scope was tried and failed.
  const [lastRunFailedFor, setLastRunFailedFor] = useState<string | null>(null);
  useEffect(() => {
    let alive = true;
    const ended = runsEnded.current;
    const refresh = async () => {
      try {
        if(integration?.readLastRun){const result=await integration.readLastRun();
          // An answer for another network says nothing about this one: no last run here.
          if(alive){setLastRun(result.chain===chain&&result.exists?result:null);setLastRunReadFor(lastRunScope);setRecordOf(ended);}return;}
        const response = await callOrbit(`/api/onboarding/last-run?chain=${encodeURIComponent(chain)}`, { headers: { Authorization: `Bearer ${token}` } });
        if (!response.ok) { if (alive) setLastRunFailedFor(lastRunScope); return; }
        const result = await response.json();
        if (alive && result.chain === chain) { setLastRun(result.exists ? result : null); setLastRunReadFor(lastRunScope); setRecordOf(ended); }
      } catch { /* keep the previous pending evidence across failed reads */ if (alive) setLastRunFailedFor(lastRunScope); }
    };
    void refresh();
    return () => { alive = false; };
  }, [chain, token, lastSeen, running,integration?.key,integration?.readLastRun]);
  const active = rail?.stages.find((s) => s.id === rail.current_stage_id);
  // Add-network, issue 361: right after the new wallet exists the rail reads limits-next while the status is not yet read for the new scope
  // or began before the carry-over proposal; hold on the checking screen instead of the first-setup signing card. A failed read shows the error card.
  const awaitingScopeStatus = !!integration && active?.id === 'mandate_signed' && (!setupStatus.data || (carryOverAt.current > 0 && (setupStatus.startedAt ?? 0) <= carryOverAt.current));
  // Once the setup batch carries the saved gas and token settings (or the limits it waits on are
  // drafted), Orbit's own confirmed draft counts as reviewed, so a reopened link never walks the owner back through them.
  // Approve still shows them ("What this setup allows", with Change).
  const settingsInBatch=batchPrerequisites?.owner_batch_ready===true||!!active?.id.startsWith('batch')||(active?.id==='mandate_signed'&&batchPrerequisites?.mandate?.pending_proposal===true);
  useEffect(()=>{if(settingsInBatch&&gasStatus&&gasStatus.chain===chain&&gasChoiceComplete(gasStatus)&&reviewedGas?.draft.revision!==gasStatus.draft.revision)setReviewedGas(gasStatus);},[settingsInBatch,gasStatus,chain]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{if(settingsInBatch&&allowlistStatus&&allowlistStatus.chain===chain&&allowlistChoiceComplete(allowlistStatus)&&reviewedAllowlist?.draft.revision!==allowlistStatus.draft.revision)setReviewedAllowlist(allowlistStatus);},[settingsInBatch,allowlistStatus,chain]); // eslint-disable-line react-hooks/exhaustive-deps
  // A typed stop survives the status updates after it (the run's own recheck moves the current stage). It clears when a
  // new run starts, when the status reads the stopped stage done, or when the owner presses its button.
  useEffect(() => { if (runStop && typedStopCleared(runStop.stage, rail)) setRunStop(null); }, [runStop, rail]);
  useEffect(() => { if (runWait && !runWait.late && typedStopCleared(runWait.stage, rail)) setRunWait(null); }, [runWait, rail]);
  // As in session, a step the run had already
  // reached when it stopped cannot signal the end of the stop, so it holds.
  const savedStage = () => {
    const ids = rail?.stages.map(st => st.id) ?? [];
    const named = lastRun?.stopped_state ?? null;
    const reached = lastRun?.reached ? ids.indexOf(lastRun.reached) : -1;
    return named && reached >= 0 && ids.indexOf(named) >= 0 && ids.indexOf(named) <= reached ? null : named;
  };
  // After a reload, the stop the last run recorded, until its step
  // reads done or a new run replaces the record. Never "Ready to continue".
  const savedStop = (() => {
    if (runStop || running || lastRun?.chain !== chain || !lastRun.stopped_code) return null;
    const stop = setupStop({ stopped: lastRun.stopped, stopped_code: lastRun.stopped_code, reached: lastRun.reached, retry: lastRun.retry }, chainDisplayName(chain));
    const stage = savedStage();
    return stop && !typedStopCleared(stage, rail) ? { ...stop, stage } : null;
  })();
  const shownStop = runStop ?? savedStop;
  // The same for a run that only couldn't read the network, while "just now" is still true.
  const savedWait = (() => {
    if (ranScope === lastRunScope || lastRun?.chain !== chain || lastRun.broadcast?.state === 'unconfirmed' || !lastRun.at_unix || Math.abs(Date.now() - lastRun.at_unix * 1000) > SAVED_WAIT_MS) return null;
    return typedStopCleared(savedStage(), rail) ? null : setupWait(lastRun);
  })();
  // A stop recorded by the agent or another tab
  // takes back this tab's continue-setup consent too.
  useEffect(() => { if (savedStop) revokeCorridor(); }, [savedStop?.code, savedStop?.stage]); // eslint-disable-line react-hooks/exhaustive-deps
  // Once setup is complete (or its transaction executed), the remembered click has done its job.
  useEffect(() => { if (rail?.complete || batchPrerequisites?.execution_confirmed) revokeCorridor(); }, [rail?.complete, batchPrerequisites?.execution_confirmed, corridorKey]); // eslint-disable-line react-hooks/exhaustive-deps
  // Never while the network still does not answer. A thrown run names no step, so only a complete rail clears it
  // by itself; otherwise Check status or a new run does.
  // "This page updates by itself" after a connection error: once the status (read every few seconds) says
  // this network answers again, the card clears by itself. Nothing runs by itself: the setup consent was taken back.
  // After a run with no answer, only a status read that began later says where things stand; until then no button sends again.
  const readSinceLost = runLostAt === null || (!setupStatus.held && (setupStatus.startedAt ?? 0) > runLostAt);
  useEffect(() => { if (runError && readSinceLost && (rail?.complete || runErrorCode === 'rpc_unreachable') && !connectionStillDown(runErrorCode, setupStatus.data, chain)) setRunError(null); }, [runError, readSinceLost, runErrorCode, rail?.complete, setupStatus.data, chain]);
  useEffect(() => {
    if (setupLocallyActive(batchPrerequisites)) onSetupConfirmed?.();
  }, [batchPrerequisites?.execution_confirmed, batchPrerequisites?.local_root_active, batchPrerequisites?.configuration_only, onSetupConfirmed]);
  // A saved list holds until Orbit's status has caught up with it.
  // Asked when the status says so (a list skipped elsewhere is asked again), or when Orbit's own answer does.
  const [marketsAsked, setMarketsAsked] = useState(false);
  const marketsWanted = marketsAsked || batchPrerequisites?.perp_market_list === 'needed' || batchPrerequisites?.perp_market_list === 'skipped';
  const [marketsSaved, setMarketsSaved] = useState<string | null>(null);
  useEffect(() => { if (!marketsWanted) setMarketsSaved(null); }, [marketsWanted]);
  const askMarkets = () => { setMarketsSaved(null); setMarketsAsked(true); };
  useEffect(() => { setMarketsAsked(false); }, [batchPrerequisites?.machine]);
  const needsPackagePreparation = packagesStillToPrepare(active, batchPrerequisites, rail);
  const registrationStatus = rail?.stages.find(s => s.id === "proposer_set")?.status;
  const registrationUnknown = registrationStatus?.kind === "could_not_observe";
  const awaitingConfirmation = lastRun?.chain === chain && hasUnconfirmedRequest(lastRun, active?.id ?? null);
  const [confirmCheckFailed, setConfirmCheckFailed] = useState(false);
  const droppedSend = lastRun?.chain === chain && lastRun.send_dropped === true && lastRun.broadcast?.state === 'unconfirmed' && lastRun.broadcast.step === active?.id;
  const sendFailure = lastRun?.chain === chain && !running ? lastSendFailure(lastRun, active?.id ?? null) : null;
  // The check result belongs to one failure record; a new record resets it.
  const failureKey = sendFailure ? `${lastRun?.stopped_state}:${lastRun?.broadcast?.at_unix ?? ""}:${lastRun?.broadcast?.state}` : null;
  const [sendCheck, setSendCheck] = useState<{ key: string; result: "checking" | "absent" | "pending" | "failed" } | null>(null);
  const sendCheckResult = sendCheck && sendCheck.key === failureKey ? sendCheck.result : null;
  const sendCopy = sendFailure === "reverted" ? SEND_FAILURE_COPY.reverted
    : sendCheckResult === "absent" ? SEND_FAILURE_COPY.checked_absent
    : sendCheckResult === "failed" ? SEND_FAILURE_COPY.check_failed
    : sendCheckResult === "pending" ? SEND_FAILURE_COPY.still_pending
    : SEND_FAILURE_COPY.send_failed;
  const canRetrySend = sendFailure === "reverted" || sendCheckResult === "absent";
  /** Read the executor's record and the chain again; Try again only if the step is still absent. */
  const checkSend = async () => {
    if (!failureKey) return;
    const key = failureKey;
    setSendCheck({ key, result: "checking" });
    const controller = new AbortController();
    const deadline = setTimeout(() => controller.abort(), 30000);
    try {
      const [fresh, log] = await Promise.all([
        integration?.readRail ? integration.readRail(controller.signal) : fetchRail(chain, token, controller.signal),
        integration?.readLastRun ? integration.readLastRun(controller.signal)
          : callOrbit(`/api/onboarding/last-run?chain=${encodeURIComponent(chain)}`, { signal: controller.signal, headers: { Authorization: `Bearer ${token}` } })
            .then(r => { if (!r.ok) throw new Error("unverified"); return r.json(); }),
      ]);
      if (!scopeIsCurrent()) return;
      if (fresh.outcome !== "rail" || log.chain !== chain) throw new Error("unverified");
      const step = fresh.rail.stages.find(st => st.id === fresh.rail.current_stage_id);
      const notLanded = fresh.rail.current_stage_id === lastRun?.stopped_state && step?.status.kind !== "done" && step?.status.kind !== "active"
        && lastSendFailure(log.exists ? log : null, fresh.rail.current_stage_id) === "send_failed";
      // Accepted but not yet mined is pending, not absent: only a
      // read that answered `false` shows it absent; `null` (the pending read
      // failed or timed out) proves nothing, so the check did not finish.
      const pending = log.send_pending;
      setLastRun(log.exists ? log : null);
      setLastRunReadFor(lastRunScope);
      setSendCheck(notLanded ? { key, result: pending === true ? "pending" : pending === false ? "absent" : "failed" } : null);
      recheck();
    } catch {
      if (scopeIsCurrent()) setSendCheck({ key, result: "failed" });
    } finally {
      clearTimeout(deadline);
    }
  };
  // An unsaved backup holds setup only while Orbit says it blocks; otherwise it is asked after setup.
  // Once shown, the backup screen stays until Download or the owner's "I'll do it later".
  const backupShown=useRef(false);const [backupPutOff,setBackupPutOff]=useState(false);
  const recoveryPending = !!rail?.operator && !rail.stages.some(s => s.id === "safe_deployed" && s.status.kind === "done") && backupScreenHeld(backupShown.current || backupShownBefore(chain), recovery, backupPutOff);
  if (recoveryPending && !backupShown.current) { backupShown.current = true; rememberBackupShown(chain); }
  const canRun = canStartSetup(active, { registrationUnknown: !!registrationUnknown, recoveryPending,
    railAvailable: env?.outcome === "rail", needsPackagePreparation: !!needsPackagePreparation,
    awaitingConfirmation, requestFailed: !!runError });
  // The last run stopped right after the wallet step: the rail shows the module step as skipped (it is created in the
  // owner's approval), so canRun stays false. Only the stopped-run Continue may run it again; never an automatic run.
  // The general sentence only with this run's own record read, and no unconfirmed send in it, whichever step it belongs to.
  const waitProven = !!runWait && (runWait.unproven === null || (recordOf >= runWait.run && lastRun?.chain === chain && lastRun.stopped === runWait.unproven && lastRun.broadcast?.state !== 'unconfirmed'));
  const shownWait = running || shownStop || runError || awaitingConfirmation ? null : runWait ? (waitProven ? runWait.sentence : null) : savedWait;
  // The same on the screens that have no stop card of their own.
  const saidHere = shownWait ?? (shownStop && !running && !runError && !awaitingConfirmation ? shownStop.sentence : null);
  const againHelps = shownWait ? runWait?.again ?? true : shownStop?.retry === true;
  const canContinueModule = env?.outcome === "rail" && !recoveryPending && !awaitingConfirmation && !runError &&
    active?.id === "module_deployed" && active.authority === "auto" && ["pending", "skipped"].includes(active.status.kind);
  const revokeCorridor = () => { if (!corridorKey) return; try { localStorage.removeItem(corridorKey); } catch { /* no consent stored */ } };
  // One setup run at a time: a double click (or a click racing the automatic run) never sends twice.
  const runInFlight = useRef(false);
  // A run the owner started (the Start click, or a go-ahead they gave) tells Orbit so (owner_started), which
  // Orbit requires before it starts a first setup. Automatic preparation runs never claim it.
  const run = async (ownerStarted = false) => {
    if (runInFlight.current) return;
    runInFlight.current = true;
    setRunning(true);
    // A new run replaces the saved stop, even if the
    // next read of the record fails.
    setLastRun(prev => prev && prev.chain === chain ? { ...prev, stopped_code: null } : prev);
    setRunError(null);
    setRunErrorWords(null);
    setStartLostFor(null);
    setRunFault(null);
    setRunStop(null);
    setRunWait(null);
    setRanScope(lastRunScope);
    setPreparationError(null);
    setPreparationCause(null);
    setPreparationRetry(false);
    setPaidWait(null);
    try {
      const revisions={gas_top_up_revision:reviewedGas?.draft.revision,erc20_allowlist_revision:reviewedAllowlist?.draft.revision,...(ownerStarted?{owner_started:true}:{})};
      const report = integration?.run ? await integration.run(revisions) : await runSetup(chain, token, revisions);
      if(!scopeIsCurrent())return;
      const failed = preparationFailure(report);
      if (!failed && report.corridor?.composed?.ok === false && report.corridor.composed.code === MARKET_LIST_NEEDED) askMarkets();
      setPreparationError(failed);
      setPaidWait(paidAccessWait(report));
      setPreparationCause(failed ? typedPreparationCause(report) : null);
      setPreparationRetry(preparationRetryable(report));
      setRunFault(failed ? null : asServiceFault(report.stopped_code));
      const stop = failed ? null : setupStop(report, chainDisplayName(chain));
      // A step that already reads done cannot signal the stop is
      // over, so such a stop holds until a new run or completion.
      const stage = stopStage(report, rail);
      const holds = stage && typedStopCleared(stage, rail) ? null : stage;
      setRunStop(stop ? { ...stop, stage: holds } : null);
      // With every step done (finishing, protection), a stop card would clear at once: its sentence is kept here instead.
      const late = !!rail?.complete;
      const wait = failed ? null : setupWait(report);
      const said = wait ?? (late && stop ? stop.sentence : null);
      setRunWait(said ? { sentence: said, stage: holds, late, unproven: wait === WAIT_UNREAD ? report.stopped ?? "" : null, run: runsEnded.current + 1, again: wait !== null || stop?.retry === true } : null);
      // A stopped run takes back the corridor consent, so no mount runs the step again by itself. Try again and Continue setup grant it again.
      if (stop) revokeCorridor();
    } catch (e) {
      revokeCorridor();
      if(scopeIsCurrent()){if(startsSetup&&noAnswer(e))setStartLostFor(lastRunScope);setRunLostAt(lostAnswer(e)?Date.now():null);setRunError((e as Error).message);setRunErrorWords(ownerWords(e));setRunErrorCode(((e as {data?:{code?:string}}).data?.code)??null);}
    } finally {
      runInFlight.current = false;
      runsEnded.current += 1;
      if(scopeIsCurrent()){setRunning(false);recheck();}
    }
  };
  // While paid access is being confirmed, the run is tried again by itself (never owner_started; nothing is sent).
  useEffect(()=>{if(!paidWait||running||secondRead)return;const t=setTimeout(()=>void run(),PAID_WAIT_RETRY_MS);return()=>clearTimeout(t);},[paidWait,running,secondRead]); // eslint-disable-line react-hooks/exhaustive-deps
  const checkRequestStatus = async () => {
    if (!runError && !awaitingConfirmation) { recheck(); return; }
    setCheckingRequest(true);
    setConfirmCheckFailed(false);
    const controller = new AbortController();
    const deadline = setTimeout(() => controller.abort(), 30000);
    try {
      const [fresh, status, response] = await Promise.all([
        integration?.readRail ? integration.readRail(controller.signal) : fetchRail(chain, token, controller.signal),
        readSetupStatus(chain, token, controller.signal,integration?.scope,integration?.sourceSafe),
        integration?.readLastRun ? integration.readLastRun(controller.signal).then(body=>({ok:true,json:async()=>body})) : callOrbit(`/api/onboarding/last-run?chain=${encodeURIComponent(chain)}`, {
          signal: controller.signal, headers: { Authorization: `Bearer ${token}` },
        }),
      ]);
      if (!response.ok) throw new Error("Could not verify the last setup request.");
      const log = await response.json();
      if (currentScope.current.chain !== chain || currentScope.current.token !== token || currentScope.current.key!==integration?.key) return;
      if (fresh.outcome !== "rail" || log.chain !== chain || typeof log.exists !== "boolean") {
        throw new Error("Setup status is still unverified. Check again before continuing.");
      }
      setLastRun(log.exists ? log : null);
      setLastRunReadFor(lastRunScope);
      const next = fresh.rail.stages.find(s => s.id === fresh.rail.current_stage_id);
      const protectionResume = setupLocallyActive(status.batch_prerequisites ?? null) &&
        protectionNextRuns(status.protection?.next_action, chain, network?.chain_id);
      // The network still does not answer; the card stays.
      if (connectionStillDown(runErrorCode, status, chain)) throw new Error(runError ?? "The network still does not answer.");
      if (!hasUnconfirmedRequest(log.exists ? log : null, fresh.rail.current_stage_id) &&
          next?.status.kind !== "active" && (canResumeStage(next) || protectionResume || fresh.rail.complete ||
            packagesStillToPrepare(next, status.batch_prerequisites ?? null, fresh.rail))) {
        setRunError(null);
      }
      recheck();
    } catch (error) {
      if (currentScope.current.chain === chain && currentScope.current.token === token && currentScope.current.key===integration?.key) {
        setRunErrorWords(null); // this error is the check's own
        // A check that fails while a send is confirming
        // is still a wait, never "Setup stopped".
        if (awaitingConfirmation && !runError) setConfirmCheckFailed(true);
        else setRunError((error as Error).message);
      }
    } finally {
      clearTimeout(deadline);
      setCheckingRequest(false);
    }
  };

  // The write vocabulary is the tool path, not the envelope: the console route runs the same `#[tool]` method an agent's MCP
  // call runs, so a refusal comes back word-identical to the agent's. Envelope discipline applies to the re-read below.
  // Only the user's own answers are sent.
  const submitInputs = async (s: GatherSubmission) => {
    if(integration?.recordInputs){await integration.recordInputs(s);if(!scopeIsCurrent())return;setInitialGather(false);recheck();return;}
    // The gather answers ride the same record call as the Safe shape: one wire, one refusal voice. Absent strings stay absent
    // (`recordBody`'s pin); `hasSafe` does not travel: the route that could use it is closed in the form itself.
    // The default public connection never replaces one the owner saved for this network.
    if (!(s.rpcProfile === "public" && await ownerConnectionSaved(chain))) await recordRpcProfile(
      chain,
      {
        kind: s.rpcProfile,
        url: s.rpcProfile === "private" ? s.rpcUrl : undefined,
      },
      token,
    ).catch((e: unknown) => { if (!connectionKept(e)) throw e; });
    await recordInputs(
      chain,
      {
        signers: s.signers,
        threshold: s.threshold,
        tier: s.tier,
        preset: s.preset,
        balanceAnchor: s.balanceAnchor,
        packageIds: s.packageIds,
        proposalTransport: s.proposalTransport,
      },
      token,
    );
    setInitialGather(false);
    // Re-read immediately rather than waiting out the poll, so the screen reflects the action at once.
    recheck();
  };

  // One "Continue setup" in this session carries deploy → module → proposer → handover.
  // The consent is the click; later automatic stages only run for the same chain in the same browser session,
  // only while the rail says the next stage is pending and automatic, and never while a request is unconfirmed or failed.
  useEffect(()=>{setSetupBusy(running||awaitingConfirmation);return()=>setSetupBusy(false);},[running,awaitingConfirmation]);
  // Each automatic stage is tried up to CORRIDOR_TRIES times, each after a fresh rail read; then it waits for a click.
  const corridorAttempted=useRef(new Map<string,{tries:number;seen:string|null}>());
  // Consent is recorded ONLY here, in the owner's own click; automatic starts use run() and record nothing.
  // The click runs the current stage itself, so the automatic run doesn't start it a second time.
  const markRun=(id:string|undefined)=>{if(corridorKey&&id)corridorAttempted.current.set(`${corridorKey}:${id}`,{tries:CORRIDOR_TRIES,seen:lastSeen});};
  const runFromUser=()=>{if(corridorKey){try{localStorage.setItem(corridorKey,'yes');}catch{/* the click still runs this stage */}}corridorAttempted.current.clear();markRun(active?.id);return run(true);};
  // The gas the agent's wallet holds, as Orbit read it, for "… received" on the gas-arrived screen.
  const funded=(setupStatus.data as {operator_funding?:{balance_wei?:string;asset?:string;chain?:string}}|null)?.operator_funding;
  const receivedGas=funded&&funded.chain===chain&&/^\d+$/.test(funded.balance_wei??'')&&BigInt(funded.balance_wei!)>0n&&funded.asset?`${trimEther(funded.balance_wei!)} ${funded.asset}`:null;
  const corridorStage=corridorStageFor(active);
  // The gas-arrived screen's click starts setup (Orbit's funding check, then creating the wallet).
  const startsSetup=active?.id==="safe_deployed"||(active?.id==="operator_ready"&&active.status.kind==="pending");
  const startLost=startsSetup&&startLostFor!==null&&startLostFor===lastRunScope;
  useEffect(()=>{
    if(!corridorStage||!lastRunRead||env?.outcome!=='rail'||!canRun||running||awaitingConfirmation||runError||shownStop||connectionStillDown(runErrorCode,setupStatus.data,chain))return;
    let started=false;if(corridorKey){try{started=localStorage.getItem(corridorKey)==='yes';}catch{started=false;}}
    const attempt=`${corridorKey}:${corridorStage}`,before=corridorAttempted.current.get(attempt);
    if(!started||before&&(before.tries>=CORRIDOR_TRIES||before.seen===lastSeen))return;
    corridorAttempted.current.set(attempt,{tries:(before?.tries??0)+1,seen:lastSeen});void run(true);
  },[corridorStage,env?.outcome,canRun,running,awaitingConfirmation,runError,shownStop,lastRunRead,corridorKey,lastSeen]); // eslint-disable-line react-hooks/exhaustive-deps
  // Adding a network, the Add click (or Fund gas from another address) on the picker is the owner's
  // go-ahead. When the new wallet is ready to be created, it is turned into this setup's remembered click once and
  // creation starts, so there is no "Start Orbit setup" to press. First setup keeps its Start click (no key there).
  useEffect(()=>{
    const startKey=integration?.startConsentKey;
    if(!startKey||!corridorKey||!(active?.id==="safe_deployed"||active?.id==="operator_ready")||active.status.kind!=="pending"||!lastRunRead||env?.outcome!=="rail"||!canRun||running||awaitingConfirmation||runError||shownStop||connectionStillDown(runErrorCode,setupStatus.data,chain))return;
    let given=false;try{given=localStorage.getItem(startKey)==="yes";}catch{given=false;}
    if(!given)return;
    try{localStorage.setItem(corridorKey,"yes");localStorage.removeItem(startKey);}catch{/* the go-ahead still starts this step */}
    corridorAttempted.current.clear();markRun(active?.id);void run(true);
  },[integration?.startConsentKey,corridorKey,active?.id,active?.status.kind,lastRunRead,env?.outcome,canRun,running,awaitingConfirmation,runError,shownStop]); // eslint-disable-line react-hooks/exhaustive-deps
  // Adding a network, while the new agent wallet waits for gas and an approved spending plan pays it,
  // the running list stays up and the plan is run on its slow schedule (at most PLAN_RUN_MAX times). A plan that ended,
  // a failed line or spent tries fall back to the funding screen with one line saying so.
  // Also without the add-a-network link in the address (setup continued later): Orbit can send fees to every network but Base.
  const fundingWait=!secondRead&&(!!integration?.addedNetwork||chain!=="base")&&!!rail?.operator&&active?.id==="operator_ready"&&active.status.kind==="waiting";
  // The self-send screen only after the plan refused or its line failed. Gas the plan already sent keeps
  // the list up (and is only read again, never run again); a plan that can't be read keeps the list up and reads again.
  const [planFund,setPlanFund]=useState<"idle"|"reading"|"running"|"unread"|"fallback"|"approve">("idle");
  const planTries=useRef(0);
  const planUnread=useRef(0);
  const topUpSince=useRef<number|null>(null);
  // The gas move waits for the owner to add gas on its source network (Orbit's figure and address).
  const [sourceShort,setSourceShort]=useState<SourceFunding|null>(null);
  const shortSince=useRef<number|null>(null);
  const gasSent=useRef(false);
  // The gas move may be on its way and Orbit can't say yet how it ended: the owner is never asked to pay it then.
  const gasUnknown=useRef(false);
  const [planReadTick,setPlanReadTick]=useState(0);
  // A wait on gas already sent, or on a plan that can't be read, says so after PLAN_WAIT_LONG_MS instead
  // of "Nothing for you to do" forever. Check again starts the clock over.
  const waitSince=useRef<number|null>(null);
  if(!fundingWait)waitSince.current=null;
  else if(waitSince.current===null&&(planFund==="running"||planFund==="unread"))waitSince.current=Date.now();
  const longWait=fundingWait&&(gasSent.current||gasUnknown.current||planFund==="unread")&&waitSince.current!==null&&Date.now()-waitSince.current>PLAN_WAIT_LONG_MS;
  // What Orbit said right after the last run; only while this page runs the plan and nothing went out.
  // While only the price is missing the owner is never asked to pay instead; after a while the page says it takes longer.
  const priceMissing=useRef(false);
  const priceWait=fundingWait&&planFund==="running"&&!sourceShort&&!gasSent.current&&!gasUnknown.current&&priceMissing.current;
  const priceLong=priceWait&&waitSince.current!==null&&Date.now()-waitSince.current>=PRICE_WAIT_LONG_MS;
  const [planTick,setPlanTick]=useState(0);
  // The owner's own choice to send the fees while the price is missing: Orbit ends the plan's transfer for good first, and only
  // its word `ended` (or that the transfer had failed) opens the screen with the address.
  const [ending,setEnding]=useState<"idle"|"busy"|"failed">("idle");
  // The address is open: the line above it, and whether Orbit holds its own transfer back (then the way back is offered).
  const fundLine=useRef<string|undefined>(undefined),byHand=useRef(false),endSoon=useRef(0);
  // The plan as last read: what handing back would stop, and the plan that waits for its approval.
  const [planSeen,setPlanSeen]=useState<unknown>(null);
  const [handing,setHanding]=useState<"idle"|"busy">("idle"),[handLine,setHandLine]=useState<string|null>(null);
  const approvedBack=useRef(false);
  const judged=useRef<unknown>(null);
  // The approved plan's last answer while it waits for lower costs: the owner is never asked to pay instead then.
  const [lowerWait,setLowerWait]=useState<unknown>(null);
  // The owner's press for a new plan is being answered: Orbit's transfer isn't stopped meanwhile.
  const askingNew=useRef(false);
  const openAddress=(line:string|undefined,late:boolean,held=true)=>{fundLine.current=late?PLAN_FUND_MAY_ARRIVE:line;byHand.current=held;gasSent.current=false;gasUnknown.current=false;setPlanFund("fallback");};
  /** The plan that hands the fees back, as the page can show it for the owner's approval. */
  const waitsForApproval=(plan:unknown)=>handBackToApprove(plan,chain)||newPlanToApprove(plan,chain);
  const showApproval=()=>{gasSent.current=false;gasUnknown.current=false;setPlanFund("approve");};
  /** Orbit ends its own transfer for good, so no other page and no agent can still send it once the owner paid. */
  const endTransfer=async(plan:unknown):Promise<{state?:string;late:boolean}>=>{
    const digest=gasStepDigest(plan,chain);
    const r=await consoleCall<{state?:string;may_still_arrive?:unknown}|null>("end_plan_gas_transfer",digest?{digest,chain}:{chain});
    return {state:r?.state,late:r?.may_still_arrive===true};
  };
  /** Everything known about the transfer is dropped and the plan is read again. */
  const readAfresh=()=>{gasSent.current=false;gasUnknown.current=false;priceMissing.current=false;planTries.current=0;waitSince.current=null;setSourceShort(null);setLowerWait(null);setEnding("idle");setPlanFund("idle");setPlanReadTick(n=>n+1);};
  // The step is done: nothing known about this transfer counts the next time the step waits, not even Orbit's `ended`. Orbit
  // lifts its hold when the money arrives. An answer still on its way then belongs to the old wait and is dropped.
  const waitNo=useRef(0),wasWaiting=useRef(false);
  useEffect(()=>{
    if(fundingWait){wasWaiting.current=true;return;}
    if(!wasWaiting.current)return;
    wasWaiting.current=false;waitNo.current+=1;
    fundLine.current=undefined;byHand.current=false;endSoon.current=0;approvedBack.current=false;judged.current=null;
    planUnread.current=0;topUpSince.current=null;shortSince.current=null;
    setPlanSeen(null);setHanding("idle");setHandLine(null);readAfresh();
  },[fundingWait]); // eslint-disable-line react-hooks/exhaustive-deps
  /** Whether an answer still belongs to the wait it was asked in. */
  const sameWait=()=>{const n=waitNo.current;return()=>scopeIsCurrent()&&waitNo.current===n;};
  const sendMyself=async()=>{
    if(ending==="busy")return;
    const current=sameWait();
    setEnding("busy");
    try{
      const plan=await consoleCall<unknown>("get_funding_plan",{});
      if(!current())return;
      const {state,late}=await endTransfer(plan);
      if(!current())return;
      if(state==="ended"){setPlanSeen(plan);setHandLine(null);setEnding("idle");openAddress(PLAN_FUND_CHOSEN,late);return;}
      // It went out after all, or isn't needed: the list goes on, nothing to send.
      if(state==="sent"||state==="not_needed"){gasSent.current=true;setEnding("idle");setPlanTick(n=>n+1);return;}
      setEnding("failed");
    }catch{if(current())setEnding("failed");}
  };
  // Only Orbit's fresh `ended`, or its word that the owner sends the fees, opens the address. Anything else keeps the list up
  // and reads again.
  useEffect(()=>{
    if(!fundingWait||planFund!=="idle")return;
    let alive=true;setPlanFund("reading");
    const readAgain=(soon=false)=>{endSoon.current=soon?endSoon.current+1:0;setPlanFund("unread");};
    const endFirst=async(plan:unknown,line:string|undefined)=>{
      try{
        const {state,late}=await endTransfer(plan);
        if(!alive)return;
        if(state==="ended"){endSoon.current=0;openAddress(line,late);return;}
        if(state==="sent"||state==="not_needed"){gasSent.current=true;setPlanFund("running");return;}
        gasUnknown.current=true;readAgain();
      }catch(e){
        if(!alive)return;
        // Orbit never moves fees there, so there is nothing to stop.
        if(refusalData(e)?.code==="unknown_network"){openAddress(line,false,false);return;}
        readAgain(planBusy(e)||refusalData(e)?.code==="plan_changed");
      }
    };
    void consoleCall<FundingPlanRead>("get_funding_plan",{}).then(plan=>{
      if(!alive)return;
      planUnread.current=0;setPlanSeen(plan);
      const approved=approvedBack.current;approvedBack.current=false;
      if(waitsForApproval(plan)){showApproval();return;}
      if(gasByHand(plan,chain)){if(approved)setHandLine(HAND_BACK_AGAIN);openAddress(gasStepDigest(plan,chain)?PLAN_FUND_CHOSEN:undefined,gasMayStillArrive(plan,chain));return;}
      if(gasByHandUnread(plan,chain)){void endFirst(plan,undefined);return;}
      const gas=gasMoveState(plan,chain);
      if(gas==="sent")gasSent.current=true;else gasUnknown.current=gas==="on_its_way";
      if(planPaysGas(plan,chain)||gas==="sent"||gas==="on_its_way"){setPlanFund("running");return;}
      void endFirst(plan,plan?.approved===true&&gasStepDigest(plan,chain)?PLAN_FUND_FALLBACK:undefined);
    },e=>{
      if(!alive)return;
      // Orbit works a plan out only while none is saved, so a typed refusal here means no gas move was ever started.
      // A plan Orbit keeps answering it can't work out is not waited on forever: after PLAN_UNREAD_MAX such answers the owner sends the fees.
      const why=planReadFailure(e,planUnread.current);
      if(planUnworked(e))planUnread.current+=1;
      if(why==="refused"||why==="unreadable")void endFirst(null,why==="unreadable"?PLAN_FUND_UNREAD:PLAN_FUND_FALLBACK);
      else readAgain();
    });
    // A read dropped mid-way (the step moved on) is read again if the step comes back.
    return()=>{alive=false;setPlanFund(p=>p==="reading"?"idle":p);};
  },[fundingWait,planReadTick]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{
    if(!fundingWait||planFund!=="unread")return;
    const t=setTimeout(()=>{setPlanFund("idle");setPlanReadTick(n=>n+1);},endSoon.current>0&&endSoon.current<=END_SOON_TRIES?END_SOON_MS:PLAN_RUN_EVERY_MS);
    return()=>clearTimeout(t);
  },[fundingWait,planFund]);
  // Another tab may have handed the fees back: once the status no longer says the owner sends them, the plan decides, and the
  // address goes only when the plan doesn't say so either.
  // Each status is judged once, so the two never disagree in a loop.
  useEffect(()=>{
    if(!fundingWait||planFund!=="fallback"||!byHand.current||setupStatus.held||judged.current===setupStatus.data||statusSaysByHand(setupStatus.data,chain)!==false)return;
    judged.current=setupStatus.data;
    let alive=true;
    void consoleCall<unknown>("get_funding_plan",{}).then(plan=>{if(alive&&!gasByHand(plan,chain))readAfresh();},()=>{/* the next status asks again */});
    return()=>{alive=false;};
  },[fundingWait,planFund,setupStatus.data,setupStatus.held]); // eslint-disable-line react-hooks/exhaustive-deps
  // Once the wallet is known the regular status doesn't say who sends the fees, so the plan itself is looked at again.
  const [handedTick,setHandedTick]=useState(0);
  const statusSilent=(setupStatus.data as {operator_funding?:{chain?:string}|null}|null)?.operator_funding?.chain!==chain;
  useEffect(()=>{
    if(!fundingWait||planFund!=="fallback"||!byHand.current||!statusSilent)return;
    let alive=true;
    const t=setTimeout(()=>void consoleCall<unknown>("get_funding_plan",{}).then(plan=>{if(!alive)return;if(handedBack(plan,chain))readAfresh();else setHandedTick(n=>n+1);},()=>{if(alive)setHandedTick(n=>n+1);}),PLAN_RUN_EVERY_MS);
    return()=>{alive=false;clearTimeout(t);};
  },[fundingWait,planFund,statusSilent,handedTick]); // eslint-disable-line react-hooks/exhaustive-deps
  /** The owner's press on the way back: Orbit looks at the wallet again and prepares a plan for what is missing. Nothing is
   *  sent before that plan is approved. */
  const handBack=async()=>{
    if(handing==="busy")return;
    const current=sameWait();
    setHanding("busy");setHandLine(null);
    const r=await askHandBack(chain,rail?.operator);
    if(!current())return;
    setHanding("idle");
    if(r.kind==="enough"){gasSent.current=true;gasUnknown.current=false;planTries.current=0;waitSince.current=null;setPlanFund("running");recheck();}
    else if(r.kind==="line")setHandLine(r.line);
    else if(r.kind==="approve"){setPlanSeen(r.plan);showApproval();}
    else readAfresh();
  };
  /** The owner's press for a new plan with today's costs; it ends the approval in force. */
  const newPlan=async()=>{
    if(handing==="busy"||ending==="busy")return;
    const current=sameWait();
    setHanding("busy");setHandLine(null);
    askingNew.current=true;
    let r:Awaited<ReturnType<typeof askNewPlan>>;
    try{r=await askNewPlan(lowerWait);}finally{askingNew.current=false;}
    if(!current())return;
    setHanding("idle");
    if(r.kind==="line")setHandLine(r.line);
    else if(r.kind==="approve"){setPlanSeen(r.plan);setLowerWait(null);showApproval();}
    else readAfresh();
  };
  const approvalChecked=async(current:()=>boolean)=>{const r=await readAfterLost((planSeen as FundingPlan).digest);if(!current())return;if(r.same)setHandLine(r.line);else{setHandLine(null);readAfresh();}};
  const checkApproval=async()=>{if(handing==="busy")return;const current=sameWait();setHanding("busy");try{await approvalChecked(current);}finally{if(current())setHanding("idle");}};
  const approveBack=async()=>{
    if(handing==="busy")return;
    const current=sameWait();
    setHanding("busy");setHandLine(null);
    try{await postApproval((planSeen as FundingPlan).digest);if(!current())return;approvedBack.current=true;readAfresh();}
    catch(e){
      if(!current())return;
      setHandLine(approvalFailedLine(e));
      if(approvalFailedLine(e)===APPROVAL_UNCONFIRMED){await approvalChecked(current);return;}
      // The plan changed, ran out, or was approved from another tab: what Orbit says now is what counts.
      void consoleCall<unknown>("get_funding_plan",{}).then(plan=>{if(!current())return;if(waitsForApproval(plan))setPlanSeen(plan);else readAfresh();},()=>{/* the card stays */});
    }finally{if(current())setHanding("idle");}
  };
  useEffect(()=>{
    if(!fundingWait||planFund!=="running")return;
    let alive=true;let timer:ReturnType<typeof setTimeout>|undefined;
    const later=()=>{timer=setTimeout(()=>setPlanTick(n=>n+1),PLAN_RUN_EVERY_MS);};
    // The gas is on its way: read the step again on the same schedule; never run the plan again for it.
    if(gasSent.current){recheck();later();return()=>{alive=false;clearTimeout(timer);};}
    // The owner is asked to pay only once Orbit says that nothing went out or that it failed. While that is unknown, or the
    // move is on its way, the page keeps asking Orbit instead.
    const askOwner=(plan:unknown)=>{
      if(askingNew.current){later();return;}
      const gas=gasMoveState(plan,chain);
      const wait=(sent:boolean)=>{if(sent)gasSent.current=true;else{gasUnknown.current=true;setSourceShort(null);}recheck();later();};
      if(gas!=="nothing_out"){wait(gas==="sent");return;}
      if(gasByHand(plan,chain)){setPlanSeen(plan);openAddress(PLAN_FUND_CHOSEN,gasMayStillArrive(plan,chain));return;}
      void endTransfer(plan).then(({state,late})=>{
        if(!alive)return;
        if(state==="ended"){setPlanSeen(plan);openAddress(PLAN_FUND_FALLBACK,late);}else wait(state==="sent"||state==="not_needed");
      },()=>{if(alive)wait(false);});
    };
    const readThen=(next:(plan:unknown)=>void)=>void consoleCall<unknown>("get_funding_plan",{}).then(plan=>{if(alive)next(plan);},()=>{if(!alive)return;gasUnknown.current=true;setSourceShort(null);recheck();later();});
    if(planTries.current>=PLAN_RUN_MAX&&!gasUnknown.current&&!priceMissing.current){readThen(askOwner);return()=>{alive=false;clearTimeout(timer);};}
    planTries.current+=1;
    void consoleCall<unknown>("run_funding_plan",{}).then(reply=>{
      if(!alive)return;
      // A new plan took this one's place while it waited: it is shown for approval, and nothing is stopped or asked for.
      if(waitsForApproval(reply)){setPlanSeen(reply);setLowerWait(null);showApproval();return;}
      const outcome=planRunOutcome(reply,chain,"gas_route");
      const lower=outcome==="continue"&&lowerFeesOn(reply,chain);
      noteLowerFees(reply,chain);setLowerWait(lower?reply:null);
      // A check while costs are above the plan is not a try.
      if(lower){planTries.current-=1;gasUnknown.current=false;priceMissing.current=false;waitSince.current=Date.now();setSourceShort(null);recheck();later();return;}
      if(outcome==="ended"||outcome==="line_failed"){askOwner(reply);return;}
      gasUnknown.current=gasMoveState(reply,chain)==="on_its_way";
      // While the plan's Safe-paid top-up on Base is still open the gas move waits for it; that run is not a try.
      if(outcome==="continue"&&planTopUpOpen(reply)){
       topUpSince.current??=Date.now();
       if(Date.now()-topUpSince.current<PLAN_TOP_UP_PATIENCE_MS)planTries.current-=1;
      }
      // While the owner adds gas on the source network the plan only waits for it; those runs are not tries.
      // Not while the plan's own top-up there is still open: that brings them, and the owner would pay as well.
      const short=outcome==="continue"&&!planTopUpOpen(reply)?planSourceShort(reply,chain):null;
      setSourceShort(short);
      if(short){shortSince.current??=Date.now();if(Date.now()-shortSince.current<PLAN_TOP_UP_PATIENCE_MS)planTries.current-=1;}
      else shortSince.current=null;
      if(outcome==="sent")gasSent.current=true;
      if(outcome!=="continue"||planTopUpOpen(reply)||gasUnknown.current||short){priceMissing.current=false;recheck();later();return;}
      // Nor is a run that only found no price.
      void askPriceWait(chain,integration?.scope?.safe??integration?.sourceSafe).then(missing=>{
        if(!alive)return;
        priceMissing.current=missing;if(missing)planTries.current-=1;
        recheck();later();
      });
    },e=>{if(!alive)return;if(planBusy(e)){later();return;}
      priceMissing.current=false;
      // No answer doesn't mean nothing went out: Orbit's saved plan says. A move still waiting there is tried again.
      readThen(plan=>{const gas=gasMoveState(plan,chain);if(gas==="nothing_out"&&planPaysGas(plan as FundingPlanRead,chain)){gasUnknown.current=false;recheck();later();}else askOwner(plan);});});
    return()=>{alive=false;clearTimeout(timer);};
  },[fundingWait,planFund,planTick]); // eslint-disable-line react-hooks/exhaustive-deps
  // When the automatic run (create → proposer → handover) finishes in front of the owner, the list first shows
  // every row done and says the wallet is ready, then the next screen opens by itself, so the run ends before the owner
  // is asked for anything again.
  // The free access key is set up in the same run (one more row, after the handover); nothing is paid.
  const credentialState=batchPrerequisites?.credential;
  const credentialNeeded=(credentialState?.state==='missing'||credentialState?.state==='wrong_safe_only')&&!credentialState?.issuance_unavailable;
  // Before the wallet exists there is no credential state yet; on Base the row is coming.
  const accessInRun=chain==='base'&&(credentialNeeded||!credentialState);
  const paidInRun=useRef(false);
  const awaitingAccess=useRef(false);
  const packageAccessRow:"pending"|"done"|undefined=accessInRun?"pending":paidInRun.current?"done":undefined;
  if (rail) shownRail.set(chain, rail);
  const previousActive=useRef<string|undefined>(undefined);
  const [walletReady,setWalletReady]=useState(false);
  const readyOnce=()=>typeof sessionStorage==='undefined'||firstReadyMoment(sessionStorage,chain,rail?.operator);
  // Only a run the owner watched here earns the moment: this page ran it, or showed one of its steps running.
  const runSeenHere=useRef(false);
  useEffect(()=>{if(running||(active&&WALLET_RUN_STAGES.includes(active.id)&&active.status.kind==='active'))runSeenHere.current=true;},[running,active?.id,active?.status.kind]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{
    const prev=previousActive.current;previousActive.current=active?.id;
    if(runSeenHere.current&&prev&&WALLET_RUN_STAGES.includes(prev)&&active&&!WALLET_RUN_STAGES.includes(active.id)&&active.id!=='module_deployed'){
      // When package access is still to be paid in this run, the "ready" moment waits for it.
      if(accessInRun)awaitingAccess.current=true;else if(readyOnce())setWalletReady(true);
    }
  },[active?.id]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{
    if(awaitingAccess.current&&!credentialNeeded&&batchPrerequisites?.credential){awaitingAccess.current=false;paidInRun.current=true;if(readyOnce())setWalletReady(true);}
  },[credentialNeeded,batchPrerequisites?.credential?.state]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(()=>{if(!walletReady)return;const t=setTimeout(()=>setWalletReady(false),WALLET_READY_MS);return()=>clearTimeout(t);},[walletReady]);
  const catalogAccess=batchPrerequisites?.catalog_access_available??!!batchPrerequisites?.credential_saved;
  const typedCredential=batchPrerequisites?.credential?.state;
  // The packages this setup will grant, as accepted here or recorded by Orbit.
  const chosenPackages=((()=>{try{const v=packagesAccepted?JSON.parse(packagesAccepted):null;if(Array.isArray(v))return v as string[];}catch{/* Orbit's plan below */}return batchPrerequisites?.setup_plan?.package_ids;})())??undefined;
  const packagesByDefault=!batchPrerequisites?.package_selection_confirmed&&!hasPackageSelection(chain);
  // The paid tier the stored access code includes (absent means free only).
  const codeTier=setupStatus.data?.access_code?.perk_tier??null;
  const autoPackages=showPackageSelection(packageViewScope,requestedPackagesScope,packagesAccepted,catalogAccess)&&requestedPackagesScope!==packageViewScope
    &&!explicit&&!packageLoadFailed&&!packageSaveError&&autoFellBack!==packageViewScope&&!integration?.addedNetwork;
  const autoGas=!explicit&&!integration?.addedNetwork&&gasFellBack!==packageViewScope&&!gasError;
  useEffect(()=>{if(!autoGas)return;const t=setTimeout(()=>setGasFellBack(packageViewScope),AUTO_PACKAGES_MS);return()=>clearTimeout(t);},[autoGas,packageViewScope]);
  useEffect(()=>{
    if(!autoPackages||!requiredPackages||savingPackages||!packageAvailability||autoAccepted.current===packageViewScope)return;
    if(packagesByDefault&&autoDefaults===null)return;
    autoAccepted.current=packageViewScope;void acceptPackages(autoDefaults??undefined);
  },[autoPackages,requiredPackages,savingPackages,packageAvailability,autoDefaults,packagesByDefault,packageViewScope]); // eslint-disable-line react-hooks/exhaustive-deps
  // Defaults that can't be taken in a few seconds (one isn't available, say) open the screen instead.
  useEffect(()=>{if(!autoPackages)return;const t=setTimeout(()=>setAutoFellBack(packageViewScope),AUTO_PACKAGES_MS);return()=>clearTimeout(t);},[autoPackages,packageViewScope]);
  const needsCredential=typedCredential?['missing','wrong_safe_only'].includes(typedCredential):!catalogAccess;
  // Adopted Safe rails omit transfer: gate it only when the server includes it.
  const handoff=rail?.stages.find(s=>s.id==='ownership_transferred');
  const typedHandoff=batchPrerequisites?.handoff?.state;
  // Both must agree: the typed fact and the rail stage the driver reports; either alone can be stale.
  const railHandoffDone=!handoff||handoff.status.kind==='done';
  const handoffConfirmed=typedHandoff?['confirmed','not_applicable'].includes(typedHandoff)&&railHandoffDone:railHandoffDone;
  const proposerReady=rail?.stages.some(s=>s.id==='proposer_set'&&['done','skipped'].includes(s.status.kind));
  const dominant=rail&&!rail.complete&&!batchPrerequisites?.execution_confirmed?dominantSetupScreen(batchPrerequisites,active?.id,{integrationCredential:!!integration?.credential}):null;
  const credentialByType=dominant==='credential'&&handoffConfirmed&&proposerReady&&!!integration?.credential&&!!batchPrerequisites?.safe_address&&!/^0x0{40}$/i.test(batchPrerequisites.safe_address)&&!!active&&['ownership_transferred','mandate_signed','batch_proposed','complete'].includes(active.id);
  const credentialByFallback=!typedCredential&&handoffConfirmed&&!!proposerReady&&!!integration?.credential&&!!rail&&!rail.complete&&!batchPrerequisites?.execution_confirmed&&!!batchPrerequisites?.safe_address&&!/^0x0{40}$/i.test(batchPrerequisites.safe_address)&&!!active&&['ownership_transferred','mandate_signed','batch_proposed','complete'].includes(active.id)&&needsCredential;
  // The network-connection and Safe-API-key utilities appear only where
  // they can help. A new connection helps when the chain could not be read
  // or a send failed, and on the package-access screen (it reads payment
  // receipts from the chain). A Safe API key helps only on a route that
  // uses Safe's transaction service: at the setup review it is sent to, or
  // when that service limited a request. The proposer screen offers its own.
  const approvalRoute=batchPrerequisites?.proposal_transport??batchPrerequisites?.setup_plan?.proposal_transport;
  // A Safe-service fault from an attempt before the owner took the file is over once the route is the file.
  useEffect(()=>{if(approvalRoute==='owner_export')setRunFault(null);},[approvalRoute]);
  const utilities={
    rpc:(env?.outcome==='could_not_observe'&&!settling)||env?.outcome==='not_addressable'||!!sendFailure||!!runError||!!setupStatus.error,
    // The Safe API key is offered only when Safe's service is actually busy, not on every approval screen.
    safeKey:approvalRoute==='safe_service'&&!rail?.complete&&!batchPrerequisites?.execution_confirmed&&(runFault==='rate_limited'||runFault==='monthly_quota'),
  };
  useEffect(()=>{integration?.onUtilities?.(utilities);},[utilities.rpc,utilities.safeKey,integration?.onUtilities]); // eslint-disable-line react-hooks/exhaustive-deps
  const live:LiveSetupContext={limitsFirst:limitsSignedAlone(active,batchPrerequisites),limitsForm:{why:batchPrerequisites?.mandate_why??LIMITS_WHY_DEFAULT,presets,chainId:network?.chain_id},paidAccessWait:paidWait,status:setupStatus.data,rail,readiness:batchPrerequisites,running,canRun,canContinueModule,registrationUnknown:!!registrationUnknown,awaitingConfirmation,runError,runErrorLine,runWait:shownWait,stopped:!!shownStop&&!awaitingConfirmation,preparationError,preparationCause,preparationRetry,runFault,reviewedGas,reviewedAllowlist,run:runFromUser,runAuto:run,askMarkets,recheck,checkRequestStatus,backToPackages,retryCarryOver:()=>{carryOverTries.current=0;carryOverAsked.current=null;setCarryOverTick(n=>n+1);}};
  if (secondRead && rail) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail}><QuietChecking chain={chain}/></SetupSitting>;
  // With a last good answer the screen stays (its own reads say quietly that they're checking again).
  if (rail && ((setupStatus.error && (!setupStatus.data || awaitingScopeStatus)) || recovery?.error)) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail}>
    <Trouble stop="setup-status-error" headline="Setup status could not be read."
      sentence="Check again in a moment; nothing was changed."
      primary={setupStatus.checking ? {label: "Checking…", disabled: true} : {label: "Check again", onClick: recheck}}/>
  </SetupSitting>;
  // The agent wallet just created keeps its backup screen (and the reconnect after it) until the owner saves
  // the backup, even though Orbit already reports the new wallet.
  // Saved elsewhere (Orbit says so): the hold ends and the usual reconnect takes over.
  if (recovery?.saved_by_user && keystoreBackupPending()) clearKeystoreBackup();
  if (rail && keystoreBackupPending()) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Start">
    <StopKeystore chain={chain} onCreated={recoveryCompleted} onPauseUpdates={setPaused} backupCanWait={!!recovery&&!backupHoldsSetup(recovery)} />
  </SetupSitting>;
  if (rail && setAsideNote) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail}>
    <SetAsideDone message={setAsideNote} onContinue={() => { setSetAsideNote(null); recheck(); }} />
  </SetupSitting>;
  if (rail && !rail.operator && recovery?.keys?.some(key => key.role === "operator")) {
    const operatorStage = rail.stages.find(stage => stage.id === "operator_ready");
    if (operatorStage) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Start">
      {backupHoldsSetup(recovery) ? <RecoveryBackup onSaved={recoveryCompleted} />
        : <StopKeystore existingKey locked={setupStatus.data?.operator_signer?.state === "locked"} onSetAside={setSetAsideNote} onCreated={recoveryCompleted} />}
    </SetupSitting>;
  }
  // The backup comes before funding, so the owner only ever funds a key they have already saved.
  if (rail && recoveryPending) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Start">
    {recovery === null ? <p role="status">Checking recovery backup…</p> : <RecoveryBackup onSaved={recoveryCompleted} onLater={backupHoldsSetup(recovery) ? undefined : () => { forgetBackupShown(chain); backupShown.current = false; setBackupPutOff(true); }} />}
  </SetupSitting>;
  // A setup step refused because Orbit needs an access code: ask it here, then carry on.
  // The same screen also asks for the Terms when Orbit still needs them.
  if (runErrorCode === 'access_code_needed' || runErrorCode === 'terms_acceptance_needed') return <AccessCodeStep token={token} terms={setupStatus.data?.terms} codeNeeded={runErrorCode === 'access_code_needed'} refused={countryRefusal(setupStatus.data?.access_code)} onAccepted={() => { setRunError(null); recheck(); }} />;
  if (network?.quick_setup === false) return <section className="wizard-loading">
    <p className="eyebrow">{chainDisplayName(network.chain)}</p>
    <h2>{network.setup_retired ? "Not available in this release" : "Not available on this network yet"}</h2>
    <p className="muted">{network.note}</p>
    {onManage && <button className="wz-primary" onClick={onManage}>Back to Overview</button>}
  </section>;
  // A newly selected supported network has no provider yet. Collect its RPC
  // before asking the rail to observe it; the record tool validates chain ID.
  if(integration?.gather&&(initialGather||(env?.outcome==='not_addressable'&&network?.quick_setup)))return <>{integration.gather(submitInputs)}</>;
  if (initialGather || (env?.outcome === "not_addressable" && network?.quick_setup)) return (
    <GatherForm key={chain} chain={chain} requiresSetupPlan={network?.requires_setup_plan} paymentModes={network?.requires_setup_plan ? [] : ["operator_pays"]} presets={presets} onSubmit={submitInputs} onExisting={onConfigure ? () => onConfigure("existing") : undefined} onSaveConnection={url => recordRpcProfile(chain, { kind: "private", url }, token)} />
  );
  // When setup re-keys mid-run (the new wallet is adopted), the next view starts from the list the owner was
  // watching instead of flashing "Checking your setup". Display only; nothing acts on it until Orbit is read again.
  const cachedRail = env === null && !secondRead ? shownRail.get(chain) : undefined;
  const cachedActive = cachedRail?.stages.find(s => s.id === cachedRail.current_stage_id);
  if (env === null && cachedRail && cachedActive && [...WALLET_RUN_STAGES, 'module_deployed'].includes(cachedActive.id)) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={cachedRail} phase="Create">
    <section className="wz-stop wz-working" data-stop="working" data-cached="">
      <h2 className="wz-h">Setting up your Orbit wallet.</h2>
      <p className="wz-lede" role="status">{RUNNING_LEDE}</p>
      <PreparationProgress stage={cachedActive} stages={cachedRail.stages} packageAccess={packageAccessRow} />
    </section>
  </SetupSitting>;
  if (env === null) return <section className="wizard-loading" role="status">
    <p className="eyebrow">Setup · {chainDisplayName(chain)}</p><h2>{CHECKING_SETUP}</h2>
    <p className="muted">Reading Orbit’s saved progress and chain evidence. This can take a moment.</p>
  </section>;
  if(dominant==='handoff_waiting')return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Create"><section className="wz-stop" data-stop="handoff-waiting">
    <h2 className="wz-h">Waiting for ownership transfer to confirm.</h2>
    <p className="wz-lede" role="status">Your wallet is being handed to your approval keys. Do not send it again.</p>
    {batchPrerequisites?.handoff?.tx_hash&&<dl className="wz-kv"><div><dt>Transaction</dt><dd className="wz-mono">{batchPrerequisites.handoff.tx_hash}</dd></div>{batchPrerequisites.handoff.observed_at_unix&&<div><dt>Sent</dt><dd>{new Date(batchPrerequisites.handoff.observed_at_unix*1000).toLocaleString()}</dd></div>}</dl>}
    <button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check status</button>
  </section></SetupSitting>;
  if(dominant==='handoff_reverted')return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Create"><section className="wz-stop" data-stop="handoff-reverted">
    <h2 className="wz-h">Ownership transfer did not go through.</h2>
    <p className="wz-lede" role="status">The transaction was mined and reverted, so who controls your wallet did not change. Nothing else was sent.</p>
    {batchPrerequisites?.handoff?.tx_hash&&<dl className="wz-kv"><div><dt>Transaction</dt><dd className="wz-mono">{batchPrerequisites.handoff.tx_hash}</dd></div></dl>}
    {runError&&<Trouble sentence={runErrorWords??(runLost?STEP_UNCONFIRMED:"The transfer did not go through. Nothing was sent twice.")}/>}
    {saidHere&&<Trouble sentence={saidHere}/>}
    <button className="wz-primary" disabled={running||awaitingConfirmation||!!runError} onClick={()=>void run(true)}>{running?"Sending…":"Try the transfer again"}</button>
    <button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check status</button>
  </section></SetupSitting>;
  if(dominant==='handoff_unknown')return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Create"><section className="wz-stop" data-stop="handoff-unknown">
    <h2 className="wz-h">Could not verify who controls your wallet.</h2>
    <p className="wz-lede" role="status">Orbit found no record of a transfer, but who controls the wallet could not be confirmed. No transaction is sent until they are.</p>
    <button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check status</button>
  </section></SetupSitting>;
  if(dominant==='credential_unreadable')return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Packages"><section className="wz-stop" data-stop="credential-unreadable">
    <h2 className="wz-h">A saved credential could not be read.</h2>
    <p className="wz-lede" role="status">The credential file for this wallet is present but unreadable. Restore it from your backup or register the key again in your terminal; no quote is requested until it can be read.</p>

    <button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check status</button>
  </section></SetupSitting>;
  if(dominant==='credential_legacy')return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Packages"><section className="wz-stop" data-stop="credential-legacy">
    <h2 className="wz-h">Register a credential for this wallet.</h2>
    <p className="wz-lede" role="status">A credential saved by an earlier release has no wallet binding and cannot be used. Register a scoped key for this wallet in your terminal with orbit-mcp register-api-key --curator dialectic --safe &lt;your wallet address&gt;, then check status; no quote is requested and nothing is paid.</p>
    <button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check status</button>
  </section></SetupSitting>;
  // Every manifest read needs a bearer, free
  // tier included, and a Safe-bound key follows its address across chains.
  // This screen shows only when no key exists for this exact address, so the
  // way through is a key for this address: an Orbit-deployed Safe sets up Base
  // (same address, a key issued there unlocks packages here); an adopted Safe
  // asks its agent to register one. Nothing promises free packages.
  if(dominant==='credential_unavailable'){
    const address=batchPrerequisites?.safe_address??'';
    const adopted=typedHandoff==='not_applicable';
    const networkName=chainDisplayName(chain);
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Packages"><section className="wz-stop" data-stop="credential-unavailable" data-credential-route={adopted?'adopted':'base'}>
    <h2 className="wz-h">{adopted?'Package access isn’t available for this wallet yet.':'Package access is set up on Base.'}</h2>
    <p className="wz-lede">{adopted
      ? `Keys are issued on Base, and Orbit can’t request one for an adopted wallet on ${networkName}. Ask your agent to register a key for this wallet.`
      : 'This wallet needs its own key, and keys are issued on Base. Set up Base for this wallet; the same address then unlocks packages here.'}</p>
    {adopted
      ? <button className="wz-primary" onClick={()=>{try{void navigator.clipboard?.writeText(`Register a wallet-bound key for wallet ${address} on ${networkName} (curator dialectic).`);}catch{/* the details stay on screen */}}}>Copy details for your agent</button>
      : (integration?.addChain||onManage)
        ? <button className="wz-primary" onClick={()=>integration?.addChain?integration.addChain(live):onManage?.()}>Set up Base for this wallet</button>
        : <button className="wz-primary" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check again</button>}
    {(adopted||integration?.addChain||onManage)&&<button className="wz-ghost" disabled={checkingRequest} onClick={()=>void checkRequestStatus()}>Check again</button>}

  </section></SetupSitting>;
  }
  if(rail&&walletReady&&active&&!runError&&!shownStop)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Create">
    <section className="wz-stop wz-working" data-stop="wallet-ready">
      <h2 className="wz-h">Your Orbit wallet is ready.</h2>
      <p className="wz-lede" role="status">Only your address can approve changes to it. Next, set up what your agent can use.</p>
      <PreparationProgress stage={rail.stages.find(s=>s.id==="ownership_transferred")??active} stages={rail.stages} packageAccess={packageAccessRow}/>
    </section>
  </SetupSitting>;
  if(integration?.credential&&credentialByType)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase={accessInRun?"Create":"Packages"}>{integration.credential(live)}</SetupSitting>;
  if(integration?.credential&&credentialByFallback)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase={accessInRun?"Create":"Packages"}>{integration.credential(live)}</SetupSitting>;
  if (rail && !rail.complete && !batchPrerequisites?.execution_confirmed && !copyingPackages && autoPackages) {
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Approve"><section className="wz-stop wz-working" data-stop="packages-auto">
      <h2 className="wz-h">Preparing your setup.</h2>
      <p className="wz-lede" role="status">{RUNNING_LEDE}</p>
      <div hidden><PackageSelection chain={chain} required={requiredPackages} selected={selectedOptional} onSelected={ids=>{setSelectedOptional(ids);persistPackageSelection(chain,ids);}} onAvailability={setPackageAvailability} onLoadFailed={setPackageLoadFailed}
        selectByDefault={packagesByDefault} includedTier={codeTier} chosenElsewhere={batchPrerequisites?.setup_plan?.package_ids??[]} onDefaulted={setAutoDefaults}/></div>
    </section></SetupSitting>;
  }
  if (rail && !rail.complete && !batchPrerequisites?.execution_confirmed && !copyingPackages && showPackageSelection(packageViewScope,requestedPackagesScope,packagesAccepted,catalogAccess)) {
    rememberExplicitScreens(explicitKey);
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Packages"><section className="wz-stop" data-stop="packages"><h2 className="wz-h">Choose your packages.</h2>
      <p className="wz-lede">{STARTER_PACKAGES_LEDE}</p>
      <PackageSelection chain={chain} required={requiredPackages} selected={selectedOptional} onSelected={ids=>{setSelectedOptional(ids);persistPackageSelection(chain,ids);}} onAvailability={setPackageAvailability} onLoadFailed={setPackageLoadFailed}
        selectByDefault={packagesByDefault} includedTier={codeTier} chosenElsewhere={batchPrerequisites?.setup_plan?.package_ids??[]}/>
      {packageSaveError&&<PackageSaveTrouble refusal={packageSaveError}/>}
      {!packageLoadFailed&&<button className="wz-primary" disabled={!packageAvailability||savingPackages} onClick={()=>void acceptPackages()}>{savingPackages?"Saving…":"Continue"}</button>}
    </section></SetupSitting>;
  }
  if (gasSupported && batchPrerequisites?.setup_plan?.package_ids.includes("dialectic/gas-top-up") && rail?.operator && active && !rail.complete && !batchPrerequisites?.execution_confirmed
      && keystoreStopActions(active, rail.operator).length === 0 && !(gasStatus?.chain === chain && gasChoiceComplete(gasStatus) && reviewedGas?.draft.revision === gasStatus.draft.revision && reviewedGas.draft.skipped === gasStatus.draft.skipped && reviewedGas.operator_address === gasStatus.operator_address && reviewedGas.guardian_address === gasStatus.guardian_address)) {
    if(autoGas)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Approve"><section className="wz-stop wz-working" data-stop="gas-auto">
      <h2 className="wz-h">Preparing your setup.</h2><p className="wz-lede" role="status">{RUNNING_LEDE}</p>
      <div hidden><GasTopUp chain={chain} status={gasStatus} error={gasError} onChanged={setGasStatus} onReviewed={s=>{setReviewedGas(s);setPreparationError(null);setPreparationCause(null);}} autoSave/></div>
    </section></SetupSitting>;
    rememberExplicitScreens(explicitKey);
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Packages"><GasTopUp chain={chain} status={gasStatus} error={gasError} onChanged={setGasStatus} onReviewed={s=>{setReviewedGas(s);setPreparationError(null);setPreparationCause(null);}}/><p className="wz-small"><button className="wz-text-link" onClick={backToPackages}>Change packages</button></p></SetupSitting>;
  }
  if (batchPrerequisites?.setup_plan?.package_ids.includes("dialectic/erc20-transfers") && rail?.operator && active && !rail.complete && !batchPrerequisites.execution_confirmed
      && keystoreStopActions(active, rail.operator).length === 0 && !(allowlistStatus?.chain === chain && allowlistChoiceComplete(allowlistStatus) && reviewedAllowlist?.draft.revision === allowlistStatus.draft.revision && reviewedAllowlist.draft.skipped === allowlistStatus.draft.skipped)) {
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Packages"><Erc20Allowlist chain={chain} status={allowlistStatus} error={allowlistError} onChanged={setAllowlistStatus} onReviewed={s=>{
      setReviewedAllowlist(s);
      // Confirmed inputs supersede the previous preparation attempt.
      // A fresh run reports any failure against these reviewed settings.
      setPreparationError(null);setPreparationCause(null);setRunFault(null);
      if(s.draft.skipped){
        const remaining=selectedOptional.filter(id=>id!=="dialectic/erc20-transfers");
        setSelectedOptional(remaining);persistPackageSelection(chain,remaining);
        const accepted=JSON.stringify(selectedPackages(remaining,requiredPackages ?? []));setPackagesAccepted(accepted);
        try{sessionStorage.setItem(selectionKey,accepted);}catch{/* server plan remains authoritative */}
        recheck();
      }
    }}/><p className="wz-small"><button className="wz-text-link" onClick={backToPackages}>Change packages</button></p></SetupSitting>;
  }
  // Hyperliquid's markets are chosen here once Orbit can save them: Orbit prepares nothing without the list.
  if (marketsWanted && marketsSaved !== batchPrerequisites?.machine && batchPrerequisites?.machine && rail && !rail.complete && !batchPrerequisites.execution_confirmed) {
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites.credential_payment?.notice} rail={rail} phase="Packages"><SetupMarkets key={batchPrerequisites.machine} safe={batchPrerequisites.machine} onSaved={()=>{
      setMarketsSaved(batchPrerequisites.machine);setMarketsAsked(false);setPreparationError(null);setPreparationCause(null);setRunFault(null);recheck();
    }}/><p className="wz-small"><button className="wz-text-link" onClick={backToPackages}>Change packages</button></p></SetupSitting>;
  }
  // Screens that own their stage still say why setup stopped.
  const stopCard=shownStop&&!awaitingConfirmation?<Trouble sentence={shownStop.sentence} note={shownStop.note} primary={shownStop.retry===false?{label:"Check again",onClick:recheck}:{label:"Try again",onClick:()=>void runFromUser(),disabled:running}}/>:null;
  if(integration && (batchPrerequisites?.execution_confirmed || rail?.complete)) {
    // Funding needs the locally activated root and its token library as well as execution.
    // Configuration-only has no reviewed root identity to poll, so the wizard's
    // own protection path (get_onboarding_status.protection) is the one that
    // can finish without inventing a rootfile.
    const activated=setupLocallyActive(batchPrerequisites);
    if (!(activated && batchPrerequisites?.configuration_only && batchPrerequisites.local_root_active !== true)) {
      return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase={batchPrerequisites?.execution_confirmed?"Protect":"Approve"}>{stopCard}{activated?integration.afterExecution(live):integration.review(live)}</SetupSitting>;
    }
  }
  // Service uncertainty stays at proposer recovery; only batch stages open review.
  // Registering the proposer needs nothing from the owner, so it runs under the progress list like the
  // other automatic steps. The proposer screen opens only when it does: Safe's service failed, the wallet still has
  // to be recorded, or the stage is not one Orbit runs by itself.
  // The same test the proposer screen uses: the wallet and module were deployed but Orbit hasn't recorded the wallet yet.
  // (A status read that simply hasn't caught up with the rail is not that, and must not flash the proposer screen.)
  const walletNotRecorded=!batchPrerequisites?.safe_address&&!!rail&&walletCreated(rail.stages);
  // On owner export the proposal key is never asked for. The owner gets the file on Approve; a
  // service fault from an earlier attempt, or a proposer stage Orbit hasn't moved past yet, never brings this screen
  // back. Only a wallet Orbit still has to record keeps it (its Resume lives here).
  const ownerExportRoute=approvalRoute==='owner_export';
  const proposerStep=proposerScreen(routeStage(rail)??active,{walletNotRecorded,runFault});
  const proposerNeedsOwner=proposerStep==='proposer'||(proposerStep==='other'&&!ownerExportRoute);
  const ownerExportPastProposer=proposerStep==='approve'||(ownerExportRoute&&(proposerStep==='auto'||proposerStep==='other'));
  // The proposal-key step shows once it has held a second; passing by (add-network), it never flashes.
  if(integration?.proposer&&proposerNeedsOwner)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Create">{stopCard}<Held ms={PROPOSER_HOLD_MS}>{integration.proposer(live)}</Held></SetupSitting>;
  // Packages still to prepare open the same review before the batch stage too; its Prepare runs them.
  // Limits drafted and waiting for the owner's signature are signed on Approve, with the setup (limits first).
  const limitsAlone=limitsSignedAlone(active,batchPrerequisites);
  // Limits waiting while the setup can't be prepared are signed first on Approve (SetupReview), never in the console.
  const limitsOnApprove=active?.id==='mandate_signed'&&batchPrerequisites?.mandate?.pending_proposal===true&&batchPrerequisites?.mandate?.answers_needed!==true;
  if(integration && (active?.id.startsWith('batch') || needsPackagePreparation || limitsOnApprove || ownerExportPastProposer) && !batchPrerequisites?.configuration_only)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase={active?.id.startsWith('batch')||limitsOnApprove||ownerExportPastProposer?"Approve":"Packages"}>{stopCard}{integration.review(live)}</SetupSitting>;
  if (needsLocalRootActivation(batchPrerequisites)) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Approve">
    <section className="wz-stop" data-stop="finalize-setup">
      <h2 className="wz-h">Finish your local setup.</h2>
      <p className="wz-lede">Your transaction is confirmed.</p>
      <p className="wz-small">Activate your reviewed instructions, then check your protection wallet and start protection. If needed, your fee top-ups fund your protection wallet.</p>
      {/* Orbit can’t tell which of two setups ran, and asking again won’t change that: only its words. */}
      {runError && <Trouble sentence={runErrorLine} primary={runErrorCode === "which_setup_ran_unknown" ? undefined : {label: "Check status", onClick: () => void checkRequestStatus(), disabled: checkingRequest}}/>}
      {awaitingConfirmation && !runError && <p className="wz-small" role="status">{confirmingCopy("waiting")}</p>}
      {awaitingConfirmation && confirmCheckFailed && <p className="wz-small" role="status">The check couldn’t finish. Your transaction is still being confirmed; check again in a moment.</p>}
      {droppedSend && !runError && <p className="wz-small" role="status">{confirmingCopy(lastRun?.send_replaced ? "replaced" : "gone")}</p>}
      {saidHere && <Trouble sentence={saidHere}/>}
      {!runError && <button className="wz-primary" disabled={running || awaitingConfirmation} onClick={() => void run(true)}>{running ? "Verifying and activating…" : saidHere ? "Try again" : "Finish setup"}</button>}
      {!running && !runError && awaitingConfirmation && <button className="wz-ghost" disabled={checkingRequest} onClick={() => void checkRequestStatus()}>Check status</button>}

    </section>
  </SetupSitting>;
  if (setupLocallyActive(batchPrerequisites) && protection?.ready !== true) {
    // The integration's own protection step (guardian plan, one
    // Enable) is the way forward on a configuration-only network.
    if (integration?.protect) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Protect">{integration.protect(live)}</SetupSitting>;
    // Every protection status has exactly one primary action. A run
    // that failed shows one sentence and keeps its words behind a disclosure.
    const canRun = protectionNextRuns(protection?.next_action, chain, network?.chain_id);
    // Orbit's reason for an unknown status names what failed, so it is the card's only line.
    const unknownReason = !running && !runError && protection?.status === "unknown" ? protection.reason?.trim() || null : null;
    const headline = running ? "Checking protection." : unknownReason ?? protectionHeadline(protection?.status);
    const sentence = running ? "Checking your protection wallet and protection. This page updates by itself."
      : runError ? runErrorWords ?? (runLost ? STEP_UNCONFIRMED : protection?.status === "needs_funding" ? "The transfer to your protection wallet was refused before sending. Nothing was sent." : "That step did not complete. Nothing was sent twice.")
      : protection?.reason ?? "Checking protection status…";
    return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Protect">
    <section className="wz-stop" data-stop="protection" data-protection-status={protection?.status}>
      <h2 className="wz-h">{headline}</h2>
      {!unknownReason && <p className="wz-lede" role={runError ? "alert" : "status"}>{sentence}</p>}
      {/* Adding the fees keeps its own button words: it says what the press sends. */}
      {saidHere && canRun && <Trouble sentence={saidHere}/>}
      {protection?.status === "unsupported_host" || protection?.status === "watchdog_stuck"
        ? <button className="wz-primary" onClick={onManage ?? onConsole}>Open console</button>
        : canRun && !runError
          ? <button className="wz-primary" disabled={running || awaitingConfirmation} onClick={() => void run(true)}>{protection?.status === "needs_funding" ? "Fund the protection wallet" : saidHere ? "Try again" : "Turn on protection"}</button>
          : <button className="wz-primary" disabled={checkingRequest || running} onClick={() => void checkRequestStatus()}>{runError ? "Try again" : "Check again"}</button>}
      {runError && canRun && <button className="wz-ghost" disabled={checkingRequest || running} onClick={() => void checkRequestStatus()}>Check again</button>}
      {runError && !runLost && protection?.status === "needs_funding" && protection.guardian?.address && <p className="wz-small">Or send the network fees yourself to the protection wallet below.</p>}
      {protection?.guardian?.address && <section aria-label="Protection wallet">
        <dl className="wz-kv"><div><dt>Network</dt><dd>{chainDisplayName(protection.chain)}</dd></div>
          <div><dt>Address</dt><dd><Address value={protection.guardian.address} label="Protection wallet" chain={protection.chain}/></dd></div></dl>
      </section>}

    </section>
  </SetupSitting>;
  }
  if (env.outcome === "rail" && ((active?.id.startsWith("batch") && (registrationUnknown || !batchPrerequisites || !batchPrerequisites.can_generate)) || (needsPackagePreparation&&!limitsAlone))) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase={active?.id.startsWith("batch")?"Approve":"Packages"}>
    <PreparePackages readiness={batchPrerequisites} registrationUnknown={registrationUnknown} running={running} canRun={canRun}
      preparationError={preparationError} preparationCause={preparationCause} paidWait={paidWait} awaitingConfirmation={awaitingConfirmation} runError={runError} runErrorLine={runErrorLine} runWait={saidHere} runAgainHelps={againHelps}
      onRun={()=>void run(true)} onCheck={()=>void checkRequestStatus()} checkingRequest={checkingRequest} onBack={backToPackages}/>
  </SetupSitting>;
  // A configuration-only network approves through the batch panel
  // (its artifact installs no root), with the same stop, heading and actions
  // as every other network's review.
  if (env.outcome === "rail" && active?.id.startsWith("batch") && batchPrerequisites?.can_generate && !batchPrerequisites.execution_confirmed) return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={batchPrerequisites?.credential_payment?.notice} rail={rail} phase="Approve">
    <section className="wz-stop" data-stop="setup-review" data-review-kind={batchPrerequisites.configuration_only ? "configuration-only" : undefined}>
      <h2 className="wz-h">Approve your setup.</h2>
      <p className="wz-lede">{batchPrerequisites.configuration_only ? `You approve the settings your packages use on ${chainDisplayName(batchPrerequisites.chain ?? chain)}, such as price feeds and swap routes, in one transaction.` : "You approve these permissions once, as one transaction."}</p>
      <BatchPanel safe={batchPrerequisites.machine} embedded />
    </section>
  </SetupSitting>;
  // The agent's gas is still being arranged here, and may end on the send screen: the step bar says Fund, so it never goes back.
  if(rail&&active&&(longWait||priceLong))return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Fund"><Trouble sentence={PLAN_WAIT_LONG} primary={{label:"Check again",onClick:()=>{waitSince.current=Date.now();setEnding("idle");recheck();setPlanReadTick(n=>n+1);setPlanTick(n=>n+1);}}}>
    {priceLong&&<div data-second-way=""><p className="wz-small wz-muted">{PRICE_SECOND_WAY} <button type="button" className="wz-text-link" disabled={ending==="busy"} onClick={()=>void sendMyself()}>{ending==="busy"?"Stopping Orbit’s transfer…":"Send them myself"}</button></p>
      {ending==="failed"&&<p className="wz-small" role="alert">{PRICE_SECOND_WAY_FAILED}</p>}</div>}
  </Trouble></SetupSitting>;
  // The fees are handed back to Orbit, but only the owner's approval of this plan does it; a reload comes straight here.
  if(rail&&active&&fundingWait&&planFund==="approve")return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Fund">
    <section className="wz-stop" data-stop="hand-back">
      <HandBackApproval plan={planSeen as FundingPlan} chain={chain} busy={handing==="busy"} line={handLine} onApprove={()=>void approveBack()} onRefresh={readAfresh} onReadAgain={()=>void checkApproval()} ending={ending} onSendMyself={()=>void sendMyself()}/>
    </section>
  </SetupSitting>;
  // Not read yet counts as well: the address never shows, not even for a moment, before Orbit has answered.
  if(rail&&active&&fundingWait&&(planFund==="idle"||planFund==="reading"||planFund==="running"||planFund==="unread"))return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Fund">
    <section className="wz-stop wz-working" data-stop="plan-funding">
      {/* A short source brings its own fee panel heading; one heading per screen. */}
      {!sourceShort&&<h2 className="wz-h">{`Setting up ${chainDisplayName(chain)}.`}</h2>}
      {sourceShort?<SourceShortFund funding={sourceShort} to={chainDisplayName(chain)}/>
       :<p className="wz-lede" role="status">{lowerFeesWords(lowerWait)??(priceWait?PLAN_PRICE_WAIT:RUNNING_LEDE)}</p>}
      {lowerWait!==null&&!sourceShort&&<><NewPlanOffer busy={handing==="busy"||ending==="busy"} line={handLine} onPress={()=>void newPlan()}/>
        <p className="wz-small wz-muted">{PRICE_SECOND_WAY} <button type="button" className="wz-text-link" disabled={ending==="busy"||handing==="busy"} onClick={()=>void sendMyself()}>{ending==="busy"?"Stopping Orbit’s transfer…":"Send them myself"}</button></p>
        {ending==="failed"&&<p className="wz-small" role="alert">{PRICE_SECOND_WAY_FAILED}</p>}</>}
      <PreparationProgress stage={active} stages={rail.stages} running packageAccess={packageAccessRow} />
    </section>
  </SetupSitting>;
  if(integration?.gather&&active&&['route','setup'].includes(screenFor(active)))return <>{integration.gather(submitInputs)}</>;
  if(rail&&awaitingScopeStatus)return <SetupSitting checking={setupStatus.held} credentialPaymentNotice={null} rail={rail} phase="Approve"><QuietChecking chain={chain} onCheck={recheck}/></SetupSitting>;
  return (<StatusSource.Provider value={integration?.scope?undefined:integration?.sourceSafe}>
    <RailView
      key={chain}
      packages={integration?.addedNetwork?undefined:chosenPackages}
      packagesNote={packagesNote}
      onChangePackages={integration?.addedNetwork?undefined:backToPackages}
      chainId={network?.chain_id}
      owners={setupStatus.data?.predicted_safe?.owners ?? null}
      received={receivedGas}
      setupRunning={running || awaitingConfirmation}
      packageAccessRow={packageAccessRow}
      workingLede={shownStop&&!awaitingConfirmation?'Setup can’t continue right now.':!lastRunRead?(lastRunFailedFor===lastRunScope?(canRun?'Orbit couldn’t read your last setup run. Continue setup when you’re ready.':'Orbit couldn’t read your last setup run.'):CHECKING_SETUP):sendFailure?sendCopy.lede:active?.id==='ownership_transferred'&&typedHandoff==='not_started'?'Next, your Orbit wallet is handed to your own wallet, so only you can approve changes to it.':typedHandoff&&['confirmed','not_applicable'].includes(typedHandoff)&&!railHandoffDone?'Setup evidence is being reconciled; check status.':!canRun&&!running?NOTHING_TO_CONTINUE:goAheadLede(active??undefined,canRun,running||awaitingConfirmation)}
      state={rail}
      setupSafe={batchPrerequisites?.safe_address}
      readiness={batchPrerequisites}
      onManage={setupLocallyActive(batchPrerequisites) ? onManage : undefined}
      outcome={env}
      presets={presets}
      lastSeen={lastSeen}
      onCeremonies={onCeremonies}
      onAdvance={recheck}
      checking={checking}
      settling={settling}
      paused={paused}
      onPauseUpdates={setPaused}
      onConfigure={onConfigure}
      requiresSetupPlan={network?.requires_setup_plan}
      addedNetwork={integration?.addedNetwork}
      fundNote={planFund === "fallback" ? fundLine.current : undefined}
      fundBelow={planFund === "fallback" && byHand.current ? <HandBack besides={openBesides(planSeen,chain)} busy={handing==="busy"} line={handLine} onPress={()=>void handBack()}/> : undefined}
      onSubmitInputs={env.outcome === "rail" ? submitInputs : undefined}
      runControl={<>
        {stopCard}
        {runError && (connectionTrouble(runErrorCode, chainDisplayName(chain))
          ? <Trouble sentence={connectionTrouble(runErrorCode, chainDisplayName(chain))!.sentence} note={connectionTrouble(runErrorCode, chainDisplayName(chain))!.note}
            primary={{label: "Check again", onClick: () => void checkRequestStatus(), disabled: checkingRequest}}/>
          : <Trouble sentence={startLost ? START_LOST : runErrorLine}
          primary={{label: "Check status", onClick: () => void checkRequestStatus(), disabled: checkingRequest}}/>)}
        {awaitingConfirmation && <p className="wz-small" role="status">{confirmingCopy("waiting")}</p>}
      {awaitingConfirmation && confirmCheckFailed && <p className="wz-small" role="status">The check couldn’t finish. Your transaction is still being confirmed; check again in a moment.</p>}
        {droppedSend && <p className="wz-small" role="status">{confirmingCopy(lastRun?.send_replaced ? "replaced" : "gone")}</p>}
        {!rail?.complete && setupLocallyActive(batchPrerequisites) && onManage && <button className="wz-primary" onClick={onManage}>Open Manage</button>}

        {running || (!lastRunRead && lastRunFailedFor !== lastRunScope) ? null : canRun && !stopCard && (sendFailure
          ? <Trouble sentence={sendCopy.sentence} primary={canRetrySend
              ? {label: "Try again", onClick: () => void runFromUser()}
              : {label: "Check again", onClick: () => void checkSend(), disabled: sendCheckResult === "checking"}}/>
          : <div className="wz-run-control">
          {!startsSetup && <p className="wz-small wz-muted">Network fees are paid from your agent’s wallet.</p>}
          {shownWait ? <Trouble sentence={shownWait}/> : startLost && <Trouble sentence={START_LOST_AGAIN}/>}
          <button className="wz-primary" onClick={() => void runFromUser()}>{shownWait ? "Try again" : startsSetup ? "Start Orbit setup" : "Continue setup"}</button>
        </div>)}
      </>}
    /></StatusSource.Provider>
  );
}

/// The chrome, kept separate from [`LiveWizard`] so the presentation is testable without a poll loop. `outcome` is the
/// endpoint's answer when it was not a rail.
export function RailView({
  packagesNote,
  packages,
  onChangePackages,
  state,
  setupSafe,
  readiness,
  onManage,
  outcome,
  presets,
  lastSeen,
  onCeremonies,
  error,
  checking = false,
  settling = false,
  paused = false,
  runControl,
  onAdvance,
  onSubmitInputs,
  onPauseUpdates,
  onConfigure,
  requiresSetupPlan,
  workingLede,
  setupRunning,
  packageAccessRow,
  addedNetwork,
  chainId,
  fundNote,
  fundBelow,
  owners,
  received,
}: {
  /** Who will own the wallet being created. */
  owners?: string[] | null;
  received?: string | null;
  state: WizardState | null;
  /** See Screen. */
  fundNote?: string;
  /** Below the address: the way back to Orbit sending the fees. */
  fundBelow?: ReactNode;
  /** The setup network's chain id, for the care level's wait. */
  chainId?: number;
  /** Set when this setup adds a network to an existing Safe. */
  addedNetwork?: string;
  workingLede?: string;
  setupRunning?: boolean;
  packageAccessRow?: "pending" | "active" | "done";
  setupSafe?: string;
  readiness?: BatchPrerequisites | null;
  onManage?: () => void;
  outcome: Envelope | null;
  presets: ServedPresets | { unavailable: string };
  /// See LiveWizard — null in fixture-driven views, which render the
  /// waiting line's "first answer" shape.
  lastSeen?: string | null;
  onCeremonies?: () => void;
  error?: string | null;
  checking?: boolean;
  /// A could-not-check answer inside the expected short gap after a step
  /// lands (see `settlingSince`): keep the last screen, disabled, no card.
  settling?: boolean;
  paused?: boolean;
  runControl?: ReactNode;
  onAdvance: () => void;
  onSubmitInputs?: (s: GatherSubmission) => Promise<void>;
  onPauseUpdates?: (paused: boolean) => void;
  onConfigure?: (route: "new" | "existing") => void;
  packagesNote?: string | null;
  packages?: string[];
  onChangePackages?: () => void;
  requiresSetupPlan?: boolean;
}) {
  const stages = state?.stages ?? [];
  const idx = state ? shownIndex(state) : -1;
  const active = idx >= 0 ? stages[idx] : undefined;
  // Welcome is shown only on a rail with nothing
  // behind it; a returning user lands on their stop, never on a start screen
  // that implies the work was lost.
  const quiet = settling && !!state && outcome?.outcome === "could_not_observe";
  const unavailable = !!outcome && outcome.outcome !== "rail" && !quiet;
  const justDone = [...stages.slice(0, Math.max(idx, 0))].reverse().find((x) => x.status.kind === "done");
  return (
    <div className="wz-chrome" data-wizard>
      <div className="wz-layout">
      <div className="wz-body">
        <div className="wz-col">
          {state && <SetupProgress state={state} />}
          {error && (
            <Trouble stop="rail-refused" headline="Orbit sent an answer this page can’t read."
              sentence="Reload the page. If this keeps happening, restart Orbit."
              primary={{label: "Reload", onClick: () => window.location.reload()}}
              secondary={{label: "Check again", onClick: onAdvance, disabled: checking || paused}}/>
          )}
          {!error && unavailable && outcome && <Outcome env={outcome} onRetry={onAdvance} checking={checking || paused} />}
          {unavailable && state && <p className="wz-small wz-muted">Your last setup screen is preserved. It will return when Orbit answers again.</p>}
          {/* The quiet hold can last about 20 s; say the page is still at work. */}
          {quiet && <p className="wz-small wz-muted" role="status">Checking…</p>}
          <fieldset className="wz-screen" hidden={unavailable} disabled={unavailable || quiet} aria-busy={quiet || undefined}>

          {!error && active && (
            <Screen
              workingLede={workingLede}
              setupRunning={setupRunning}
              proposerOwners={readiness?.handoff?{operatorIsOwner:readiness.handoff.operator_is_owner??null,humanOwnerCount:readiness.handoff.human_owner_count??null}:null}
              key={active.id}
              st={active}
              operator={state?.operator ?? null}
              safe={setupSafe ?? state?.safe ?? null}
              lastSeen={lastSeen ?? null}
              stages={stages}
              chain={outcome?.chain ?? null}
              chainId={chainId}
              owners={owners}
              received={received}
              fundNote={fundNote}
              fundBelow={fundBelow}
              onCeremonies={onCeremonies}
              paymentModes={state?.payment_modes ?? []}
              presets={presets}
              mandateWhy={limitsWhy(readiness)}
              packages={packages}
              packagesNote={packagesNote}
              onChangePackages={onChangePackages}
              readinessKnown={!!readiness}
              justDone={justDone}
              onAdvance={onAdvance}
              requiresSetupPlan={requiresSetupPlan}
              onSubmitInputs={onSubmitInputs}
              onPauseUpdates={onPauseUpdates}
              onConfigure={onConfigure}
            />
          )}
          {/* The running list belongs to steps Orbit does by itself; a step the owner signs has its own screen. */}
          {!error && !state?.complete && active && !["routing", "collect_inputs", "operator_ready"].includes(active.id) && active.authority !== "needs_owner_signature" &&
            keystoreStopActions(active, state?.operator ?? null).length === 0 &&
            // The list is always open and moves on its own, so the owner never wonders whether it's still running.
            <PreparationProgress stage={active} stages={stages} running={setupRunning} packageAccess={packageAccessRow} />}
          {!error && state?.complete && <Complete state={state} readiness={readiness} onManage={onManage} onCheck={onAdvance} addedNetwork={addedNetwork} />}
          {!error && runControl}
          </fieldset>
        </div>
      </div>
      </div>
    </div>
  );
}
