import {SafeText} from '../wizard/Address';
import {chainName} from '../console/ChainIcon';
import { parseDiff, DIFF_UNREADABLE, type Diff } from "../mandate";
import type { Proposal } from "../api";
import { Trouble } from "../wizard/Trouble";

import {Glyph} from './Glyph';
/** A signing message binds a hash; it cannot replace readable approval terms. */
export function mandateReviewError(proposal: Proposal): string | null {
  return (proposal.scope_matches===false?"Proposal scope changed. Refresh the mandate before signing.":null) || proposal.rows_error || (Array.isArray(proposal.rows) && proposal.rows.length > 0
    ? null : "Readable mandate terms are unavailable.");
}

// Shows WHAT is being approved in plain terms, next to the exact bytes to
// sign. The signature is over the server's message_to_sign (which binds
// keccak256 of the mandate TOML). The rows arrive FROM THE SERVER
// (src/owner/rows.rs), so both signing surfaces render the same rows.
export function changeSummary(diff: Diff | null): { changed: number; loosens: number; first: boolean; unreadable: boolean } {
  // An unreadable diff is not "no change"; callers say so instead.
  if (diff === null) return { changed: 0, loosens: 0, first: false, unreadable: true };
  const changes = diff.changes ?? [];
  // A first activation has no "before": every row reads from <none> and carries no direction.
  const first = changes.length > 0 && changes.every((c) => c.from === "<none>" && !c.loosening && !c.tightening);
  return { changed: changes.length, loosens: changes.filter((c) => c.loosening).length, first, unreadable: false };
}

/** A field id as a person reads it. */
export function fieldName(field: string): string {
  const names: Record<string, string> = {
    "caps.per_tx": "Most per action", "caps.daily_deployment": "Most per day", "caps.max_position_concentration_pct": "Most in one holding",
    "caps.max_protocol_concentration_pct": "Most with one provider", "caps.max_group_leverage": "Group leverage", "caps.max_perp_leverage": "Perp leverage cap",
    "caps.exit_capacity_pct": "Exit capacity", "cadence.max_actions_per_hour": "Actions per hour", "cadence.max_actions_per_day": "Actions per day",
    "review.mode": "Review", "review.above_per_tx": "Review above (per action)", "review.above_daily": "Review above (daily)", "review.window_s": "Review window",
    "review.quiet_hours": "Quiet hours", "review.expiry_multiplier": "Review expiry", "staleness.l1_after_s": "Data stale after", "staleness.l2_after_s": "Data too old after",
    "staleness.require_market_data": "Require market data", "circuit_breaker_enabled": "Circuit breaker",
    "staleness.l2_policy": "When data is too old", "circuit_breaker.bleed_threshold": "Loss counted as bleeding at",
    "circuit_breaker.window_cooldown_multiple": "Breaker window", "circuit_breaker.max_bleeding_actions": "Breaker trips after",
    "circuit_breaker.max_window_loss_bps_of_nav": "Breaker loss limit", "circuit_breaker.retrip_escalation_window_s": "Breaker waits for you if it trips again within",
    "scope.allow_debt_positions": "Debt positions", "scope.denied_position_ids": "Denied positions",
    "caps.per_token": "Per-token caps", "caps.per_target": "Transfer caps per recipient", "caps.per_target_daily": "Daily transfer caps per recipient",
    "mandate.safes": "Wallets covered", "auto_renew": "Automatic renewal",
  };
  if (names[field]) return names[field];
  const chain = field.match(/^chains\.([^.]+)\.(.+)$/);
  if (chain) {
    const sub: Record<string, string> = { max_nav_allocation_pct: "Allocation", max_actions_per_hour: "Actions per hour", max_actions_per_day: "Actions per day", allow_debt_positions: "Debt positions", denied_position_ids: "Denied positions", max_position_concentration_pct: "Position concentration", max_protocol_concentration_pct: "Protocol concentration" };
    return `${sub[chain[2]] ?? chain[2]} · ${chainName(chain[1])}`;
  }
  return field.replace(/[._]/g, " ");
}

/** A value as a person reads it: the signed meaning of "none" per row. */
export function fieldValue(field: string, value: string): string {
  if (value === "<none>" || value === "") {
    if (field === "review.mode") return "No review";
    if (field.startsWith("caps.per_target")) return "No limit per address set";
    if (field.startsWith("caps.per_token")) return "Same as per-action cap";
    if (field.endsWith("allow_debt_positions")) return "Inherits global";
    if (field === "caps.max_perp_leverage") return "No cap";
    if (field === "review.quiet_hours") return "None";
    return "No limit";
  }
  if (field === "review.mode") return ({ none: "No review", no_review: "No review (no human checkpoint)", veto_window: "Veto window", explicit_approval: "Explicit approval" } as Record<string, string>)[value] ?? value;
  if (field.endsWith("_s")) { const n = Number(value); if (Number.isFinite(n)) return n % 3600 === 0 ? `${n / 3600} h` : n % 60 === 0 ? `${n / 60} min` : `${n} s`; }
  if (field.endsWith("_pct")) return `${value}%`;
  if (field.endsWith("enabled") || field.endsWith("require_market_data") || field.endsWith("allow_debt_positions")) return value === "true" ? "On" : value === "false" ? "Off" : value;
  return value;
}

/**
 * What state is this row's value in?
 *
 * `fieldValue`'s readings of an absent value (No limit, No review, No
 * limit per address set) are true only of a SIGNED mandate. On a proposed row the
 * same words would assert a permission nobody has granted.
 */
export type MandateRowState='signed'|'proposed'|'edited'|'unset';

/**
 * The value a person reads, taking its meaning from the row's STATE rather
 * than from the value alone. The state is carried by whatever produces the
 * row, not inferred from emptiness.
 */
export function fieldValueIn(field:string,value:string,state:MandateRowState='signed'):string {
  if(state==='unset')return 'Not set yet';
  if(state==='signed')return fieldValue(field,value);
  // A local edit nobody proposed yet: nothing awaits a
  // signature until the change is proposed.
  if(state==='edited')return `Not proposed yet · ${value==='<none>'||value===''?'no limit':fieldValue(field,value)}`;
  // Proposed. The lower case reads as the proposal's content rather than as a
  // statement about what is currently allowed.
  const proposed=value==='<none>'||value===''?'no limit':fieldValue(field,value);
  return `Awaiting your signature · ${proposed}`;
}

/** A first mandate shows these up front; every other setting is under All settings. */
const MAIN_CAPS = ["caps.per_tx", "caps.daily_deployment", "caps.max_position_concentration_pct", "caps.max_protocol_concentration_pct", "caps.max_perp_leverage"];
/** What changes, first; every setting, the feeds and the exact message behind Details. */
export function MandateView({ proposal }: { proposal: Proposal }) {
  const rows = proposal.rows ?? [];
  const error = mandateReviewError(proposal);
  const diff = parseDiff(proposal.diff_json);
  const changes = diff?.changes ?? [];
  const first = changeSummary(diff).first;
  const version = proposal.rows?.find(r => /version/i.test(r.label))?.value;
  return (
    <div className="mandate">
      {error ? (
        <Trouble sentence="These terms can’t be read, so there is nothing safe to sign." note="Ask your agent for a proposal with readable terms before signing."/>
      ) : changes.length > 0 ? (
        <table className="rows" data-what-changes>
          <tbody>
            {(first ? changes.filter(c => MAIN_CAPS.includes(c.field)) : changes).map((c) => (
              <tr key={c.field}>
                <td className="k">{fieldName(c.field)}</td>
                {/* The left side is what was signed; the right side is what this proposal asks for. Plain rows; the
                    header says it awaits the signature, and a first mandate shows values only. */}
                <td className="v">{first ? fieldValue(c.field, c.to) : <>{fieldValue(c.field, c.from)} <Glyph c="→"/> {fieldValue(c.field, c.to)} <span className={`pill ${c.loosening ? "loosen" : c.tightening ? "tighten" : ""}`}>{c.loosening ? "loosens" : c.tightening ? "tightens" : "changes"}</span></>}</td>
              </tr>
            ))}
          </tbody>
        </table>
      ) : diff === null ? (
        <p className="wz-small" data-what-changes data-diff-unreadable>{DIFF_UNREADABLE}</p>
      ) : (
        <p className="wz-small" data-what-changes>The first mandate, or one with no differences recorded; every setting is listed under Details.</p>
      )}

      {!error && <details className="wz-details"><summary>All settings{version ? ` in v${version}` : ""}</summary>
        <table className="rows"><tbody>{rows.map((r) => (<tr key={r.label}><td className="k">{r.label}</td><td className="v">{r.value}</td></tr>))}</tbody></table>
      </details>}

      {proposal.feed_review && <details className="wz-details feed-review">
        <summary>Selected feeds</summary>
        <p className="wz-small">Reference snapshot. Mandate limits and the approved instruction root control execution.</p>
        {proposal.feed_review.machines.map(machine => <div key={machine.safe}>
          <div className="wz-small"><SafeText value={machine.safe} label="Wallet" chain={machine.chain_id}/> · {chainName(machine.chain_id)}</div>
          <p className="wz-small">{machine.unavailable ?? (machine.tokens.length ? machine.tokens.join(", ") : "No usable token declarations in the selected feeds.")}</p>
          {machine.sources.map(source => <p className="wz-small" key={source.package_id}>
            {source.package_id} · {source.version}{source.status === "recorded" ? "" : ` · ${source.status.replace(/_/g, " ")}`}
          </p>)}
        </div>)}
      </details>}
    </div>
  );
}
