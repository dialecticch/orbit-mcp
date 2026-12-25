import { AddressText } from "../wizard/Address";

/** One settings row, in the owner's words, as Orbit sealed it. */
export interface SettingsRow { text: string; status: "added" | "changed" | "kept" | "removed"; address?: string; token?: string; detail?: string | null }
export interface SettingsSection { kind: string; title: string; rows: SettingsRow[]; note?: string | null }
export interface SettingsOwnerText { heading: string; lead: string; sections: SettingsSection[] }
/** The `settings_review` a compose, batch or checkout answer carries. */
export interface SettingsReview {
  digest: string; root: string;
  entries: { kind: string; chain: string; revision: string; approval: "with_this_batch" | "confirmed_earlier"; position_ids: string[]; removed_position_ids: string[]; leaf_digest: string }[];
  owner_text: SettingsOwnerText | null; relay?: string;
}

export const SETTINGS_UNREADABLE = "The settings in this approval couldn't be shown. Ask your agent before you approve.";
const TAGS: Record<SettingsRow["status"], string | null> = { added: "New", changed: "Changed", kept: null, removed: "Removed" };
const STATUSES = new Set(Object.keys(TAGS));

function readableText(value: unknown): value is SettingsOwnerText {
  const t = value as SettingsOwnerText | null;
  return !!t && typeof t.heading === "string" && t.heading !== "" && typeof t.lead === "string" && t.lead !== "" && Array.isArray(t.sections)
    && t.sections.every(s => !!s && typeof s.title === "string" && Array.isArray(s.rows) && (s.note == null || typeof s.note === "string")
      && s.rows.every(r => !!r && typeof r.text === "string" && r.text !== "" && STATUSES.has(r.status) && (r.detail == null || typeof r.detail === "string")));
}

/**
 * What a review's `settings_review` lets the owner see. `blocked` when it
 * carries settings that can't be shown: then nothing may be approved, sent or
 * downloaded from this page (fail closed). Absent settings block nothing.
 */
export function readSettingsReview(value: unknown): { text: SettingsOwnerText | null; blocked: boolean } {
  if (value == null) return { text: null, blocked: false };
  const review = value as Partial<SettingsReview>;
  if (typeof review !== "object" || !Array.isArray(review.entries)) return { text: null, blocked: true };
  // Every carried kind needs its own section: words for each, or nothing is approved.
  if (readableText(review.owner_text) && review.entries.every(e => review.owner_text!.sections.some(s => s.kind === (e as { kind?: unknown })?.kind)))
    return { text: review.owner_text, blocked: false };
  return { text: null, blocked: true };
}

export const settingsBlocked = (value: unknown) => readSettingsReview(value).blocked;

/** A settings read's `approval`. */
export interface SettingsApprovalState { state?: string; sentence?: string | null; safe_tx_hash?: string | null; root?: string | null }
const SAVED = new Set(["saved", "in_waiting_batch", "approved_with_batch", "already_active", "changed_after_batch"]);
/** Saved values are the owner's choice: they ride the next batch, approved by its signature. */
export const settingsSaved = (approval: SettingsApprovalState | null | undefined) => !!approval?.state && SAVED.has(approval.state);

/** The kinds the setup approval folds into its Technical details. Every other kind, known or not, stays in plain view. */
const FOLDED = new Set(["gas_top_up", "module_cooldowns"]);

/** A wait copied from another wallet: Orbit's note then has two lines, first the sentence that says so, then the note itself.
 *  Only the line break counts, never the words, and only in the wait's own section. */
function waitNote({ kind, note }: SettingsSection): { copied?: string; note?: string | null } {
  const cut = kind === "module_cooldowns" && note ? note.indexOf("\n") : -1;
  return cut > 0 ? { copied: note!.slice(0, cut), note: note!.slice(cut + 1) } : { note };
}

/** The settings this approval also approves, every row, with change tags. `part` splits them over two places, which
 *  together show every section once. A copied wait is said in the plain part, also while its section is folded. */
export function SettingsApproval({ value, chain, part }: { value: unknown; chain: string | number | null; part?: "plain" | "folded" }) {
  const { text, blocked } = readSettingsReview(value);
  if (blocked && part === "folded") return null;
  if (blocked) return <section className="settings-approval" aria-label="Settings in this approval"><p role="alert">{SETTINGS_UNREADABLE}</p></section>;
  const sections = (text?.sections ?? []).filter(s => !part || FOLDED.has(s.kind) === (part === "folded"));
  const copied = part === "plain" ? (text?.sections ?? []).filter(s => FOLDED.has(s.kind)).flatMap(s => waitNote(s).copied ?? []) : [];
  const said = copied.map(line => <p key={line} className="small" data-wait-copied="">{line}</p>);
  if (!text || sections.length === 0) return said.length ? <>{said}</> : null;
  return <section className="settings-approval" aria-label="Settings in this approval">
    <h3>{text.heading}</h3>
    <p className="small">{text.lead}</p>
    {sections.map((section, i) => { const { copied: copiedHere, note } = waitNote(section); return <div key={`${section.kind}-${i}`} data-settings-kind={section.kind}>
      <h4>{section.title}</h4>
      {section.rows.length > 0 && <ul className="setup-effect-list">{section.rows.map((row, j) => {
        const tag = TAGS[row.status];
        return <li key={j} data-row-status={row.status}>{tag && <strong className="settings-tag">{tag}</strong>}{tag && " "}<AddressText text={row.text} chain={chain} />{row.detail && <p className="small">{row.detail}</p>}</li>;
      })}</ul>}
      {part !== "folded" && copiedHere && <p className="small" data-wait-copied="">{copiedHere}</p>}
      {note && <p className="small">{note}</p>}
    </div>; })}
    {said}
  </section>;
}
