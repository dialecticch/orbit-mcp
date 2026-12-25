// The mandate step on a setup with extra packages. Says why in plain words and, when nothing is waiting to be signed
// yet, lets the owner set their limits right here: how much the agent manages, and a preset.
import { useEffect, useState } from "react";
import type { ServedPresets } from "./presets";
import { CARD_FIELDS } from "./presets";
import { every, saveWaitChoice } from "../components/WaitChoice";

/// The global mandate proposal key, as the server stores it.
const GLOBAL_PROPOSAL = "*global*";

/// "Ready" means a PENDING global mandate proposal is waiting to be signed.
export function limitsPending(proposals: { machine?: string; status?: string }[]): boolean {
  return proposals.some((p) => p.machine === GLOBAL_PROPOSAL && p.status === "pending");
}

const NAMES: Record<string, string> = { cautious: "Cautious", balanced: "Balanced", active: "Active" };
/// The served review mode, in plain words; an unknown mode says nothing rather than guess.
const REVIEW: Record<string, string> = { explicit_approval: "you approve larger actions first", veto_window: "you can stop larger actions before they run" };
const pct = (bps: number) => `${(bps / 100).toLocaleString("en-US", { maximumFractionDigits: 2 })}%`;
/// Who each preset is for (page words; the limits themselves always come from the served values).
const FOR_WHOM: Record<string, string> = {
  cautious: "For a first try, or money you’d rather keep safe.",
  balanced: "For most people: steady activity with room to act.",
  active: "For larger or busier portfolios you keep an eye on.",
};
/// What a preset allows, as short points from its served values: the money caps (in dollars once an amount is typed,
/// as shares of it until then), actions a day, and how larger actions are reviewed.
/// The care level also sets the wait between actions, from the module's existing choices (setup/cooldowns.rs OPTIONS_SECONDS).
export const PRESET_WAIT: Record<string, number> = { cautious: 600, balanced: 120, active: 30 };
/// How long the limits form waits for the wait to save before moving on; Approve asks for it if it didn't.
export const WAIT_SAVE_DEADLINE_MS = 10_000;
/// The wait a tier sets: Orbit's served value when it is there, else the page's copy of the same table.
const tierWait = (t: { id: string; wait_seconds?: number }) => t.wait_seconds ?? PRESET_WAIT[t.id];
function presetPoints(values: Record<string, unknown>, amount: string, waitSeconds?: number): string[] {
  const cap = (field: string) => {
    const c = values[field];
    if (!c || typeof c !== "object" || typeof (c as { bps?: unknown }).bps !== "number") return null;
    const bps = (c as { bps: number }).bps;
    const v = shareOf(amount, bps);
    return v !== null ? `$${v} (${pct(bps)})` : `${pct(bps)} of the amount`;
  };
  const perTx = cap(CARD_FIELDS.perTx), daily = cap(CARD_FIELDS.daily);
  const per = typeof values[CARD_FIELDS.actionsPerDay] === "string" ? values[CARD_FIELDS.actionsPerDay] as string : null;
  const review = REVIEW[String(values[CARD_FIELDS.reviewMode])];
  const wait = waitSeconds ? `Waits ${every(waitSeconds)} before repeating an action` : null;
  return [perTx && `Up to ${perTx} per action`, daily && `Up to ${daily} a day`, per && `Up to ${per} actions a day`, wait,
    review && review.charAt(0).toUpperCase() + review.slice(1)].filter((x): x is string => !!x);
}
const cleanAmount = (v: string) => v.split(",").join("").split("$").join("").trim();

/// `amount` × bps / 10 000, for the card line. Display only: the machine
/// does the signed arithmetic from the same two answers.
export function shareOf(amount: string, bps: number): string | null {
  if (!/^\d+(\.\d+)?$/.test(amount.trim()) || Number(amount) <= 0) return null;
  const v = (Number(amount) * bps) / 10_000;
  return v.toLocaleString("en-US", { maximumFractionDigits: 2 });
}

type Phase = "reading" | "needed" | "ready" | "unread";

/// The limits proposal this setup drafted, so Approve signs exactly that one (never "the first pending").
const SETUP_LIMITS_KEY = "orbit:setup-limits-proposal";
export function rememberSetupLimits(id: string): void { try { localStorage.setItem(SETUP_LIMITS_KEY, id); } catch { /* Approve falls back to the one owner-console proposal */ } }
export function setupLimitsId(): string | null { try { return localStorage.getItem(SETUP_LIMITS_KEY); } catch { return null; } }
/// The draft that carries the signed limits over to a new wallet, so Approve calls only that one "the same".
const CARRIED_LIMITS_KEY = "orbit:setup-limits-carried";
export function rememberCarriedLimits(id: string): void { try { localStorage.setItem(CARRIED_LIMITS_KEY, id); } catch { /* Approve then shows the rows without calling them the same */ } }
export function carriedLimitsId(): string | null { try { return localStorage.getItem(CARRIED_LIMITS_KEY); } catch { return null; } }

const LIMITS_DRAFT_KEY = "orbit:setup-limits-form";
function readLimitsDraft(): { amount?: string; preset?: string } {
  try { const v = JSON.parse(sessionStorage.getItem(LIMITS_DRAFT_KEY) ?? "{}"); return v && typeof v === "object" ? { amount: typeof v.amount === "string" ? v.amount : undefined, preset: typeof v.preset === "string" ? v.preset : undefined } : {}; } catch { return {}; }
}
function writeLimitsDraft(d: { amount: string; preset: string }): void { try { sessionStorage.setItem(LIMITS_DRAFT_KEY, JSON.stringify(d)); } catch { /* this screen only */ } }
/** Why "Continue" is greyed out while the amount is empty. */
export const AMOUNT_NEEDED = "Enter about how much your agent will manage to continue.";
export function MandateLimits({ why, presets, onReady, readPending, propose, onPhase, waitChainId, submitLabel = "Set these limits" }: {
  /// In a first setup the form is the first half of Approve.
  submitLabel?: string;
  /// The served reason (`mandate_why`), shown verbatim: one copy, server-side.
  why: string;
  presets: ServedPresets | { unavailable: string };
  onReady?: () => void;
  /// Tells the card whether the form is showing, so its heading matches.
  onPhase?: (phase: string) => void;
  /// Injected for tests; default reads the owner page's pending list.
  readPending?: () => Promise<{ proposals: { machine?: string; status?: string }[] }>;
  /// Injected for tests; default proposes through the owner console.
  propose?: (profile: Record<string, unknown>) => Promise<unknown>;
  /// The setup network, so the chosen care level's wait is saved for it. Absent: no wait is saved here.
  waitChainId?: number;
}) {
  const [phase, setPhase] = useState<Phase>("reading");
  // Browser Forward/Back remounts the form; the typed amount and the chosen care level stay for this visit.
  const [amount, setAmountState] = useState(() => readLimitsDraft().amount ?? "");
  const [preset, setPresetState] = useState(() => readLimitsDraft().preset ?? "cautious");
  const setAmount = (v: string) => { setAmountState(v); writeLimitsDraft({ amount: v, preset }); };
  const setPreset = (v: string) => { setPresetState(v); writeLimitsDraft({ amount, preset: v }); };
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => { onPhase?.(phase); }, [phase, onPhase]);
  useEffect(() => {
    let alive = true;
    const read = readPending ?? (async () => (await import("../api")).getPending());
    read().then((p) => alive && setPhase(limitsPending(p.proposals) ? "ready" : "needed")).catch(() => alive && setPhase("unread"));
    return () => { alive = false; };
  }, [readPending]);
  const tiers = "tiers" in presets ? presets.tiers : [];
  const valid = shareOf(amount, 1) !== null && tiers.some((t) => t.id === preset);
  const submit = async () => {
    if (!valid || busy) return;
    setBusy(true); setFailed(null);
    try {
      const profile = { intent: "yield", intended_deposit: amount.trim(), risk: preset };
      const answer = propose ? await propose(profile) : await (await import("../api")).consoleCall("propose_global_mandate", { profile });
      const id = (answer as { proposal_id?: unknown } | null)?.proposal_id;
      if (typeof id === "string") rememberSetupLimits(id);
      try { sessionStorage.removeItem(LIMITS_DRAFT_KEY); } catch { /* nothing kept */ }
      // The wait rides with the care level. If saving it fails, the limits stay set and Approve asks for the wait.
      // A save that never answers can't keep the form busy (WAIT_SAVE_DEADLINE_MS).
      const chosen = tiers.find((t) => t.id === preset), seconds = chosen ? tierWait(chosen) : undefined;
      if (waitChainId !== undefined && seconds) {
        // A save still pending at the deadline is cancelled, so it can't overwrite a wait chosen on Approve.
        const stop = new AbortController();
        let deadline: ReturnType<typeof setTimeout> | undefined;
        await Promise.race([saveWaitChoice(waitChainId, seconds, stop.signal).catch(() => {}), new Promise<void>((done) => { deadline = setTimeout(() => { stop.abort(); done(); }, WAIT_SAVE_DEADLINE_MS); })]);
        clearTimeout(deadline);
      }
      setPhase("ready"); onReady?.();
    } catch (e) { setFailed((await import("./OwnConnection")).ownerWords(e) ?? "Your limits couldn’t be prepared. Try again, or ask your agent to set them."); } finally { setBusy(false); }
  };
  return (
    <div className="wz-limits" data-limits={phase}>
      <p className="wz-lede">{why} You can change these limits at any time later.</p>
      {phase === "needed" && tiers.length > 0 && <>
        <label className="field wz-amount-field"><span>About how much will your agent manage?</span>
          <span className="wz-amount"><span aria-hidden="true">$</span><input className="wz-input" inputMode="decimal" placeholder="Enter an amount" aria-label="Amount in US dollars" value={amount} onChange={(e) => setAmount(cleanAmount(e.target.value))} /></span>
          <small className="wz-small wz-muted">Your limits are sized from this.</small></label>
        <fieldset className="wz-field"><legend className="wz-legend">How careful should your agent be?</legend>
          {tiers.map((t) => {
            const points = presetPoints(t.values as Record<string, unknown>, amount, tierWait(t));
            return <label className="wz-choice wz-preset-card" key={t.id}>
              <input type="radio" name="limits-preset" checked={preset === t.id} onChange={() => setPreset(t.id)} />
              <span className="wz-preset-body"><span className="wz-preset-name">{NAMES[t.id] ?? t.id}</span>
                {FOR_WHOM[t.id] && <span className="wz-preset-for">{FOR_WHOM[t.id]}</span>}
                {points.length > 0 && <ul className="wz-preset-points">{points.map(p => <li key={p}>{p}</li>)}</ul>}</span>
            </label>;
          })}
        </fieldset>
        <button className="wz-primary" disabled={!valid || busy} onClick={() => void submit()}>{busy ? "Preparing…" : submitLabel}</button>
        {/* A greyed button says what it waits for. */}
        {!valid && !busy && shareOf(amount, 1) === null && <p className="wz-small wz-muted" data-limits-waiting>{AMOUNT_NEEDED}</p>}
        {failed && <p className="wz-small" role="alert">{failed}</p>}
      </>}
      {phase === "needed" && tiers.length === 0 && <p className="wz-small">Ask your agent to set your limits.</p>}
      {phase === "unread" && <p className="wz-small">Your limits couldn’t be checked just now. If nothing is waiting on the Approvals tab, ask your agent to set them.</p>}
    </div>
  );
}
