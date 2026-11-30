// WIZARD-SPEC screen 1. Three honest bullets, an estimate, one CTA.

import type { WizardState } from "./types";

/// Whether this is a fresh run, or work is already behind the user. Read from the rail the machine sent; `done` and
/// `skipped` both count, since a stage the machine declined to run is still behind the user.
export function isFresh(s: WizardState): boolean {
  return !s.stages.some((st) => st.status.kind === "done" || st.status.kind === "skipped");
}


/// The landing decision, as a pure function so it can be tested without a DOM.
///
/// `null` state → `null`: no rail has arrived, so there is nothing to decide from.
export function landingFrom(s: WizardState | null): { at: string | null } | null {
  if (!s) return null;
  return { at: isFresh(s) ? null : s.current_stage_id };
}

/// The estimate is a range and the corridor's own budget (NORTH-STAR.md: ~6 questions, money in one sitting, 2 signatures
/// in one session); if the budget changes, this line changes with it.
export function Welcome({ onStart }: { onStart: () => void }) {
  return (
    <section className="wz-stop" data-stop="welcome">
      <h2 className="wz-h">Set up your agent</h2>
      <p className="wz-lede">
        Set up a wallet for your agent, as a Safe smart wallet that you control.
        Orbit will show you what it needs at each step.
      </p>
      <ol className="wz-steps-ahead">
        <li><strong>Choose your setup.</strong> Confirm the network and the approval keys for your wallet.</li>
        <li><strong>Prepare your agent.</strong> Create its key, save the backup, and fund setup when asked.</li>
        <li><strong>Review what you authorize.</strong> Orbit names each signature your setup needs.</li>
      </ol>
      <p className="wz-small wz-muted">Your progress comes from Orbit’s saved receipts and chain checks, so you can return to it.</p>
      <button className="wz-primary" onClick={onStart}>
        Start
      </button>
    </section>
  );
}

/// The resume note. The machine chose the stage via `current_stage_id`; this only says so out loud.
///
/// "Settled", not "done": over a rail whose only non-pending stage was skipped, nothing was done.
export function ResumeNote({ label }: { label: string }) {
  return (
    <p className="wz-resume" role="status">
      Resuming at <strong>{label}</strong>. Everything before this is settled.
    </p>
  );
}
