// The owner chooses how long the agent
// waits between actions of the same kind. Nothing is preselected; the choice
// rides in the batch the owner already signs. The server records it through
// an owner-only route and never picks one itself.

import {callOrbit} from '../transport';
import { useEffect, useState } from "react";

export const WAIT_ROUTE = "/api/setup/module-cooldown";
export const WAIT_CHOICE_NEEDED = "module_cooldown_choice_needed";
/** Seconds: 30 seconds, 2, 10 and 30 minutes. */
export const WAIT_OPTIONS = [30, 120, 600, 1800] as const;
export const WAIT_QUESTION = "How long should your agent wait between actions of the same kind?";

/** One choice as a length of time: "30 seconds", "2 minutes". */
export const every = (seconds: number) => (seconds % 60 !== 0 ? `${seconds} seconds` : seconds === 60 ? "1 minute" : `${seconds / 60} minutes`);
/** What one choice means, in plain words. */
export const waitMeaning = (seconds: number) =>
  `At most one swap every ${every(seconds)}, and the same action on the same position at most once every ${every(seconds)}. Steps inside one action aren't slowed.`;

/**
 * A module wait takes only these four (setup/cooldowns.rs OPTIONS_SECONDS), written
 * exactly ("030" is not "30"). 0 is "never set" on a fresh module: verify_setup counts it as missing and it shrinks
 * the loss brake's window, so it is never offered.
 */
export const isWaitChoice = (wire: string) => String(Number(wire)) === wire && (WAIT_OPTIONS as readonly number[]).includes(Number(wire));
/** Plain words for a wait the module holds now, which may be outside the four. */
export const currentWaitWords = (wire: string) => (/^0*$/.test(wire) ? "Not set yet" : /^[0-9]+$/.test(wire) ? every(Number(wire)) : wire);
/** The four choices; a current value outside them shows as it is, and keeping it is no change. */
export function WaitSelect({ wire, current, label, disabled, onChange }: { wire: string; current: string; label: string; disabled?: boolean; onChange: (next: { wire: string }) => void }) {
  return (
    <select className="v-input v-unit-pick" aria-label={label} disabled={disabled} value={wire} onChange={(e) => onChange({ wire: e.target.value })}>
      {!isWaitChoice(current) && <option value={current}>{currentWaitWords(current)}</option>}
      {WAIT_OPTIONS.map((n) => <option key={n} value={String(n)}>{every(n)}</option>)}
    </select>
  );
}

/** Whether a refusal asks for this choice. */
export const asksForWait = (error: unknown) =>
  (error as { data?: { code?: unknown } } | null)?.data?.code === WAIT_CHOICE_NEEDED;

/** Orbit refused the choice. Its own technical text is never shown; only a sentence it wrote for the owner is. */
export const WAIT_NOT_SAVED = "Orbit couldn’t save your choice. Try again, or ask your agent to set it.";
/** No answer came: the choice may or may not be saved. Saving the same one again changes nothing more. */
export const WAIT_NO_ANSWER = "Orbit didn’t answer, so your choice may not be saved yet. Press the button again.";
class WaitUnanswered extends Error { constructor() { super(WAIT_NO_ANSWER); } }
/** Orbit says it can't save this choice from the page (`can_save: false`), so no choice is offered here. */
export const WAIT_ASK_AGENT = "This choice can’t be saved on this page. Ask your agent to set it to 30 seconds, 2 minutes, 10 minutes or 30 minutes, and to keep your other setup answers as they are.";

/** The owner route: owner token, same origin (the browser sends it). An error's message is always one for the owner. */
export async function saveWaitChoice(chainId: number, seconds: number, signal?: AbortSignal): Promise<void> {
  const { TOKEN } = await import("../api");
  const res = await callOrbit(WAIT_ROUTE, {
    method: "POST",
    headers: { Authorization: `Bearer ${TOKEN}`, "Content-Type": "application/json" },
    cache: "no-store",
    signal,
    body: JSON.stringify({ chain_id: chainId, seconds }),
  }).catch(() => { throw new WaitUnanswered(); });
  if (!res.ok) {
    const words = (await res.json().catch(() => null))?.data?.owner_words;
    throw new Error(typeof words === "string" && words.trim() ? words.trim() : WAIT_NOT_SAVED);
  }
}

/** One question, four choices, none preselected. `onSaved` prepares again. A refused choice stays selected.
 *  `canSave` is Orbit's own answer for this network; without one the choices are offered.
 *  `onPicked` says while an own pick waits to be saved: a wait Orbit fills in meanwhile must not take the question away.
 *  After a refusal it no longer does until the next pick, so the agent can answer instead. After a save without an answer only the picked wait
 *  itself (`chosen`, what Orbit has now) answers the question; any other needs the press again. */
export function WaitChoice({ chainId, onSaved, busy = false, canSave = true, chosen, onPicked }: { chainId: number; onSaved: () => void; busy?: boolean; canSave?: boolean; chosen?: number | null; onPicked?: (picked: boolean) => void }) {
  const [seconds, setSeconds] = useState<number | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<Error | null>(null);
  const unanswered = error instanceof WaitUnanswered;
  const picked = canSave && seconds !== null && (error === null || (unanswered && chosen !== seconds));
  useEffect(() => { onPicked?.(picked); return () => onPicked?.(false); }, [picked]); // eslint-disable-line react-hooks/exhaustive-deps
  const save = async () => {
    if (seconds === null) return;
    setSaving(true);
    setError(null);
    try {
      await saveWaitChoice(chainId, seconds);
      onSaved();
    } catch (e) {
      setError(e as Error);
    } finally {
      setSaving(false);
    }
  };
  if (!canSave) return <section className="wait-choice" data-stop="wait-choice" aria-label="Wait between actions">
    <h3>{WAIT_QUESTION}</h3>
    <p role="status">{WAIT_ASK_AGENT}</p>
  </section>;
  return <section className="wait-choice" data-stop="wait-choice" aria-label="Wait between actions">
    <h3>{WAIT_QUESTION}</h3>
    <p className="small">This limits how fast your agent can repeat a swap or the same action. You approve it with this transaction.</p>
    <div role="radiogroup" aria-label="Wait between actions">
      {WAIT_OPTIONS.map(option => <label key={option} className="field">
        <input type="radio" name="wait-choice" value={option} checked={seconds === option} disabled={busy || saving} onChange={() => { setSeconds(option); setError(null); }} />
        {" "}{every(option)}
      </label>)}
    </div>
    {seconds !== null && <p className="small" role="status">{waitMeaning(seconds)}</p>}
    {error && <p role="alert">{error.message}</p>}
    <button className="wz-primary" disabled={seconds === null || busy || saving} onClick={() => void save()}>{saving ? "Saving…" : "Use this wait"}</button>
  </section>;
}
