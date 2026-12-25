import { useEffect, useRef, useState } from "react";
import type { BatchPrerequisites } from "../api";
import { PREPARATION_COPY, type PreparationCause } from "./envelope";
import { Trouble } from "./Trouble";

/**
 * A preparation stop that retrying cannot fix (e.g. two instruction sources define the same key differently).
 * One plain sentence, the one thing that helps, and the exact cause copied only for the agent.
 */
export function PreparationCauseTrouble({ cause, onBack }: { cause: PreparationCause; onBack?: () => void }) {
  const copy = () => { try { void navigator.clipboard?.writeText(cause.detail); } catch { /* the agent can read the setup report itself */ } };
  return <Trouble sentence="This package can’t be prepared with your current setup." note="Your curator needs to publish an update. Nothing was sent."
    primary={{ label: "Copy details for your agent", onClick: copy }}
    secondary={onBack ? { label: "Back to packages", onClick: onBack } : undefined}/>;
}

/** The update is already prepared and waits in the Safe app (`owner_batch_ready`). */
export const UPDATE_WAITING='Your update is ready and waiting for your approval in your Safe app. Nothing else is needed here. You can also ask your agent in chat.';

/** How long after a run the next status may take before the screen stops saying "Preparing". */
export const PREPARED_SHOWN_MS = 30_000;

export function PreparePackages({ readiness, registrationUnknown, running, canRun, preparationError, preparationCause, awaitingConfirmation, runError, onRun, onBack, onCheck, checkingRequest, paidWait = null, runErrorLine, runWait = null, runAgainHelps = false }: {
  /** Trying again can help with what runWait says; without it the sentence stands alone. */
  runAgainHelps?: boolean;
  /** What to say about runError: Orbit's own sentence when it gave one. */
  runErrorLine?: string;
  /** The last run only couldn't read the network, in Orbit's words; the button then says Try again. */
  runWait?: string | null;
  /** A paid package waiting for an access code's grant; a short wait with a retry, never an error. */
  paidWait?: string | null;
  readiness: BatchPrerequisites | null;
  registrationUnknown?: boolean;
  running: boolean;
  canRun: boolean;
  preparationError?: unknown;
  preparationCause?: PreparationCause | null;
  awaitingConfirmation?: boolean;
  runError?: string | null;
  onRun: () => void;
  onBack: () => void;
  onCheck?: () => void;
  checkingRequest?: boolean;
}) {
  const waiting = registrationUnknown || awaitingConfirmation || !!runError;
  // A prepared update already waits in the Safe app, so nothing is generated again (never automatically, no Prepare button).
  const batchWaiting = readiness?.owner_batch_ready === true;
  // Preparation runs by itself once the credential is paid for; the rows show progress. A failure keeps an explicit retry.
  const automatic = !!readiness && !batchWaiting && readiness.credential_saved && canRun && !waiting && !running && !preparationError && !paidWait && !readiness.selection_error;
  const started = useRef<string | null>(null);
  const autoKey = readiness ? `${readiness.chain}:${readiness.safe_address ?? ""}:${readiness.packages_ready}:${readiness.composition_available}` : null;
  useEffect(() => { if (automatic && autoKey && started.current !== autoKey) { started.current = autoKey; onRun(); } }, [automatic, autoKey]); // eslint-disable-line react-hooks/exhaustive-deps
  // A run that ended without an error and changed nothing: nothing runs any more, so the owner gets the button.
  const ran = useRef(false), [idleFor, setIdleFor] = useState<string | null>(null);
  useEffect(() => {
    if (running) { ran.current = true; setIdleFor(null); return; }
    if (!ran.current || !automatic || !autoKey) return;
    const t = setTimeout(() => setIdleFor(autoKey), PREPARED_SHOWN_MS);
    return () => clearTimeout(t);
  }, [running, automatic, autoKey]);
  const idle = automatic && idleFor !== null && idleFor === autoKey;
  return <section className="wz-stop" data-stop="prepare-packages">
    <h2 className="wz-h">Prepare your setup packages</h2>
    <p className="wz-lede" role="status">{batchWaiting ? UPDATE_WAITING
      : registrationUnknown
      ? "Proposer access is still being checked. You can switch to owner export on the previous screen."
      : waiting ? "Waiting for a confirmed result. The page keeps checking."
      : running ? "Preparing your selected packages…"
      : paidWait ? paidWait
      : runWait ? runWait
      : preparationCause ? "Your selected packages are saved."
      : preparationError ? "Preparation needs attention before you try again."
      : readiness ? (readiness.credential_saved && !idle ? "Preparing your packages for owner approval…" : "Prepare your selected packages for owner approval.")
      : "Checking packages and instructions…"}</p>
    {readiness && <ol className="wz-preparation" aria-label="Package preparation progress">
      {[
        {label:"Data credential", done:readiness.credential_saved},
        {label:"Selected packages", done:readiness.packages_ready},
        {label:"Instructions", done:readiness.composition_available},
      ].map(row => <li key={row.label} data-status={row.done ? "done" : "pending"}>
        <span className="wz-stage-mark" aria-hidden="true" data-mark={row.done ? "done" : undefined}/>
        <span className="wz-row-label">{row.label}</span>
        <span className="wz-stage-status">{row.done ? "Complete" : registrationUnknown ? "Status unavailable" : waiting ? "Waiting" : "Up next"}</span>
      </li>)}
    </ol>}
    {readiness && !readiness.credential_saved && !waiting && !running && <p className="wz-small">A data credential may require a one-time purchase from your agent wallet. Strategy subscriptions are separate.</p>}

    {readiness?.selection_error && <Trouble sentence="Your package selection needs another look before preparation." secondary={readiness.credential_saved && !running ? {label: "Back to packages", onClick: onBack} : undefined}/>}
    {!!preparationError && preparationCause && <PreparationCauseTrouble cause={preparationCause} onBack={running ? undefined : onBack}/>}
    {!!preparationError && !preparationCause && <Trouble sentence={(Object.values(PREPARATION_COPY) as unknown[]).includes(preparationError) ? preparationError as string : PREPARATION_COPY.packages}/>}
    {runError && <Trouble sentence={runErrorLine ?? "Setup stopped before finishing. Check the current status before continuing."} primary={onCheck ? {label: "Check status", onClick: onCheck, disabled: checkingRequest} : undefined}/>}

    {batchWaiting && onCheck && <button className="wz-primary" disabled={checkingRequest} onClick={onCheck}>Check again</button>}
    {!running && readiness && !batchWaiting && !preparationCause && (!readiness.credential_saved || idle || !!preparationError || (!!runWait && runAgainHelps && !paidWait)) && <button className="wz-primary" disabled={!canRun || waiting} onClick={onRun}>{preparationError || runWait ? "Try again" : "Prepare selected packages"}</button>}
    {paidWait && !running && <button className="wz-primary" disabled={!canRun || waiting} onClick={onRun}>Try again</button>}
    {readiness?.credential_saved && !running && !preparationCause && <button className="wz-ghost" onClick={onBack}>{paidWait ? "Choose again without it" : "Back to packages"}</button>}
  </section>;
}
