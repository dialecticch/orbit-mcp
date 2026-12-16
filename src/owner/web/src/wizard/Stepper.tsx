// The stepper: orientation at a glance, as chrome. It answers "where am I" and then gets out of the way; receipts live
// behind the completed step's title text (hover/focus) and in the working state as they land.
//
// `skipped` cannot look like `done` (a hollow ring, never a filled dot) and `failed` keeps its own colour.

import { createContext, useContext, useLayoutEffect } from "react";
import type { Stage, WizardState } from "./types";
import { activeIndex } from "./types";

/** A setup frame's done screen can sit inside the frame of the step it finished (the add-network end follows Protect).
 * The frame provides this, and the done screen reports itself through `useSetupDone`, so the rail ticks every phase. */
export const SetupDoneContext = createContext<((done: boolean) => void) | null>(null);

/** Called by a done screen: while it is shown, the enclosing setup frame reads as complete. */
export function useSetupDone(): void {
  const report = useContext(SetupDoneContext);
  useLayoutEffect(() => {
    if (!report) return;
    report(true);
    return () => report(false);
  }, [report]);
}

/// Exported for test: the mapping itself is the cheapest place to assert that a skip never looks done.
export function stateOf(st: Stage, isCurrent: boolean): string {
  switch (st.status.kind) {
    case "done":
      return "done";
    case "skipped":
      return "skipped";
    case "failed":
      return "failed";
    case "contradicted":
      return "conflict";
    case "could_not_observe":
      return "unknown";
    // Only these three yield to the cursor: they say nothing on their own ("queued", "running", "stopped for you"), so marking
    // the current one adds information. A cursor may say where the reader is; it may not overwrite what a stage is
    // (on a chain with no provider every stage is `could_not_observe`).
    case "pending":
    case "active":
    case "waiting":
      return isCurrent ? "current" : "upcoming";
  }
  const unhandled: never = st.status;
  return unhandled;
}

/// Receipts, compacted to one line for the title attribute — reachable
/// without occupying the visual line.
function summarise(st: Stage): string {
  if (!st.receipt) return st.label;
  const src =
    st.receipt.source === "verified_on_chain"
      ? "verified on chain"
      : st.receipt.source === "from_disk_receipt"
        ? "from an earlier receipt, not re-read"
        : `could not verify: ${st.receipt.why ?? ""}`;
  const detail = Object.entries(st.receipt.detail)
    .map(([k, v]) => `${k}: ${v}`)
    .join(" · ");
  return `${st.label} — ${src}${detail ? ` — ${detail}` : ""}`;
}

/// The word a non-current step shows, or null for a silent dot, exported for test. Every not-fine kind names its stage
/// with its state; only upcoming steps stay silent.
export function stepName(st: Stage, isCurrent: boolean): string | null {
  const s = stateOf(st, isCurrent);
  if (s === "current") return st.label;
  switch (s) {
    // A done step keeps its name so the rail agrees with its own counter ("1 of 8 done"). `upcoming` stays silent.
    case "done":
      return st.label;
    case "skipped":
      return `${st.label} — skipped`;
    case "failed":
      return `${st.label} — failed`;
    case "unknown":
      return `${st.label} — could not check`;
    case "conflict":
      return `${st.label} — mismatch`;
    default:
      return null;
  }
}

export function stageTitle(st: Stage): string {
  return ({collect_inputs:"Owner address",operator_ready:"Your agent’s wallet",safe_deployed:"Create Orbit wallet",module_deployed:"Prepare module",proposer_set:"Proposer access",ownership_transferred:"Confirm ownership",mandate_signed:"Strategy permissions",batch_proposed:"Approve setup"} as Record<string,string>)[st.id] ?? st.label;
}
export function stageAction(st: Stage): string {
  if (st.status.kind === "active") return "In progress";
  if (st.status.kind === "waiting") return st.status.actor === "user" ? "Your action" : "Waiting for service";
  if (st.status.kind === "could_not_observe") return st.status.actor === "user" ? "Your action" : "Status unavailable";
  return st.status.kind === "pending" ? "Up next" : st.status.kind === "done" ? "Complete" : st.status.kind;
}
export function SetupProgress({state, phaseOverride}:{state:WizardState; phaseOverride?: string}) {
  const current=activeIndex(state), stage=state.stages[current];
  // The phases in the order the owner meets them.
  const phase = phaseOverride ?? (state.complete ? "Setup complete" : !stage ? "Checking setup" :
    ["routing","collect_inputs"].includes(stage.id) ? "Start" :
    // Creating the agent's wallet and saving its backup are Start (owner, 2 Dec); Fund begins when the page asks for the
    // gas: the wallet exists, or the stage waits for the owner's funds.
    stage.id === "operator_ready" ? (state.operator || stage.status.kind === "waiting" ? "Fund" : "Start") :
    stage.id.startsWith("batch") || stage.authority === "needs_owner_signature" ? "Approve" : "Create");
  return <PhaseSteps phase={phase}/>;
}

/** The setup milestones, in order. Phases, not click counts. */
/** Choosing packages and limits is part of Approve. */
export const SETUP_PHASES = ["Start", "Fund", "Create", "Approve", "Protect"] as const;

/** Adding a network names its third phase "Add": the wallet on the new network is added to the Orbit, not created
 * from nothing. Only the shown word changes; the phase keys stay the first-setup ones. */
export const ADD_NETWORK_PHASES = ["Start", "Fund", "Add", "Approve", "Protect"] as const;

/** Set by the add-network journey so every step bar inside it shows the add-network words. */
export const AddNetworkPhases = createContext(false);

/** The milestone stepper shown in the setup top bar. The current phase is the one the rail already names; earlier ones
 * read as passed. A finished setup marks every phase passed; any other phase word (such as "Checking setup") marks none
 * and is kept as its own quiet line. */
export function PhaseSteps({phase: given, addNetwork}:{phase: string; addNetwork?: boolean}) {
  const inAddNetwork = useContext(AddNetworkPhases);
  const labels: readonly string[] = (addNetwork ?? inAddNetwork) ? ADD_NETWORK_PHASES : SETUP_PHASES;
  const phase = given === "Packages" ? "Approve" : given;
  const complete = phase === "Setup complete";
  const at = complete ? SETUP_PHASES.length : (SETUP_PHASES as readonly string[]).indexOf(phase);
  return <aside className="wz-progress" aria-label="Setup phase" data-phase-at={at < 0 ? "none" : complete ? "complete" : SETUP_PHASES[at]}>
    <ol className="wz-phases">
      {SETUP_PHASES.map((p, i) => <li key={p} data-phase={at >= 0 && i < at ? "done" : i === at ? "now" : "todo"} aria-current={i === at ? "step" : undefined}>{labels[i]}</li>)}
    </ol>
    {(at < 0 || complete) && <span className="wz-milestone sr-only">{phase}</span>}
  </aside>;
}

export function Stepper({ state }: { state: WizardState }) {
  const current = activeIndex(state);
  return (
    <ol className="wz-stepper" data-wizard-rail aria-label="setup progress">
      {state.stages.map((st, i) => {
        const s = stateOf(st, i === current);
        return (
          <li
            className="wz-step"
            key={st.id}
            data-stage={st.id}
            data-status={st.status.kind}
            data-state={s}
            data-current={i === current ? "" : undefined}
            aria-current={i === current ? "step" : undefined}
            title={st.id === "proposer_set" && st.status.kind === "done" ? "Confirmed by the Safe transaction service (off chain)" : summarise(st)}
          >
            <span className="wz-dot" aria-hidden="true" data-mark={s === "done" || s === "skipped" ? s : undefined}>{s === "done" || s === "skipped" ? null : i + 1}</span>
            {/* The current step and every not-fine step name themselves, pairing the stage with its state; fine steps stay dots. */}
            {(
              <span className="wz-step-name">{stageTitle(st)}{s === "skipped" && " · not needed"}{i === current && <small className="wz-step-action">{stageAction(st)}</small>}</span>
            )}
            {i < state.stages.length - 1 && <span className="wz-tick" aria-hidden="true" />}
          </li>
        );
      })}
    </ol>
  );
}
