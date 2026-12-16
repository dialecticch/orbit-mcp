import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import { useEffect, useId, useRef, useState } from "react";
import { fieldName, fieldValue, fieldValueIn } from "../components/MandateView";
/** Nested proposal values as dotted field ids, so they read through the same names as the sign screen. */
function flatten(value: Record<string, unknown>, prefix = ""): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(value)) {
    const key = prefix ? `${prefix}.${k}` : k;
    if (v && typeof v === "object" && !Array.isArray(v)) Object.assign(out, flatten(v as Record<string, unknown>, key));
    else out[key] = Array.isArray(v) ? v.join(", ") : v ?? "<none>";
  }
  return out;
}
/** With no review, nothing waits, so the other review settings are not shown beside it. */
export function withoutNoReviewLeftovers(rows: Record<string, unknown>): Record<string, unknown> {
  const noReview = Object.entries(rows).some(([k, v]) => /(^|\.)review\.mode$/.test(k) && v === "no_review");
  if (!noReview) return rows;
  return Object.fromEntries(Object.entries(rows).filter(([k]) => !/(^|\.)review\./.test(k) || /(^|\.)review\.mode$/.test(k)));
}
/** The review settings that only mean something when an action can wait for you. */
export const REVIEW_SETTINGS = ["global.review.above_per_tx", "global.review.above_daily", "global.review.window_s", "global.review.quiet_hours", "global.review.expiry_multiplier"];
/** Choosing no review clears the other review settings for the owner, so nothing is left to set by hand. */
export function withFieldChange(values: Record<string, string>, field: string, value: string): Record<string, string> {
  const next = { ...values, [field]: value };
  if (field === "global.review.mode" && value.trim() === "no_review") for (const k of REVIEW_SETTINGS) if (k in next) next[k] = "none";
  return next;
}
/** With no review in the form, the other review settings are not shown. */
export function visibleFields<F extends { field: string; baseline: string | null }>(fields: F[], values: Record<string, string>): F[] {
  const mode = fields.find((f) => f.field === "global.review.mode");
  const current = mode ? (values[mode.field] ?? mode.baseline ?? "").trim() : "";
  return current === "no_review" ? fields.filter((f) => !REVIEW_SETTINGS.includes(f.field)) : fields;
}
/** Proposed values as readable rows: the same names and words as the sign screen, never raw keys. */
function ProposedValues({ values }: { values: unknown }) {
  if (!values || typeof values !== "object" || Array.isArray(values)) return <ReadableDetails value={values}/>;
  return <table className="rows"><tbody>{Object.entries(withoutNoReviewLeftovers(flatten(values as Record<string, unknown>))).map(([k, v]) => <tr key={k}><td className="k">{fieldName(k)}</td><td className="v">{fieldValue(k, String(v))}</td></tr>)}</tbody></table>;
}
import { ReadableDetails } from "./ReadableDetails";
import { ruleDef, ruleValue } from "./rulesModel";
import { consoleCall } from "../api";

import {Glyph} from '../components/Glyph';
// The mandate, edit before sign, over `propose_global_mandate` (both call shapes, nothing else):
//   * open -> `{}`: the interview, every field with the tool's own question, accepted-answer format and rationale
//     verbatim, pre-filled with the active document's value (`baseline`, a revision) or empty (adoption);
//   * submit -> `{answers}` (every field id -> the owner's value; "none" is a decision) or `{profile}` (the five
//     questions) -> the tool's response verbatim, refusals included.
// What comes back is a proposal; this panel cannot activate, approve or roll back anything. The owner signs it in
// Settings > Approvals > Mandate proposals (SignCeremony), so this panel ends by pointing there and renders no
// second copy of the rows. No per-chain form; no client-side validation beyond "not empty": the tool's refusals
// are the validation.
export interface Field {
  field: string;
  question: string;
  accepts: string;
  baseline: string | null;
  suggested_value?: string|null;
  rationale: string;
  decided: boolean;
  /** The smallest whole number Orbit accepts, in the field's own unit (seconds for a waiting time); null when none is decided. */
  minimum?: number | null;
  /** The field this one must stay strictly below (Orbit refuses an equal value); absent when none. */
  must_be_below?: string | null;
}

export interface Interview {
  base_fingerprint?: string;
  stage: string;
  safes: string[];
  fields: Field[];
  undecided: string[];
  next: string;
  note: string;
  scope_correction?: {reason:string; prior_entries:unknown;prefill_ready?:boolean;proposal?:{rows:{source_key:string;value:unknown;proposed_destination:{chain:string;chain_id:number;safes:{name:string;address:string}[]}|null;candidates:{chain:string}[];issues:{kind:string}[]}[];issues:{kind:string;detail?:string}[]}} | null;
}

function ScopeCorrection({interview}:{interview:Interview}) {
  const correction=interview.scope_correction;if(!correction)return null;
  return <section className="card" aria-label="Chain scope migration">
    <h4>{correction.prefill_ready?'Review chain scope update':'Choose corrected chain limits'}</h4>
    <p className="small">{correction.prefill_ready?'Existing values are prefilled below for a new signature. The signed document has not changed.':'Some legacy entries are ambiguous. Choose the canonical chain values below; nothing is merged automatically.'}</p>
    {correction.proposal?.rows.map(row=><div key={row.source_key} className="small"><strong>{row.source_key}</strong> <Glyph c="→"/> {row.proposed_destination?`${chainName(row.proposed_destination.chain)} · ${row.proposed_destination.safes.map(s=>`${s.name} (${s.address})`).join(', ')}`:`Owner choice required${row.candidates.length?` · ${row.candidates.map(c=>chainName(c.chain)).join(', ')}`:''}`}</div>)}
    <details><summary>Original values and scope evidence</summary><p>{correction.reason}</p><ReadableDetails value={correction.proposal??correction.prior_entries}/></details>
  </section>;
}

interface Proposed {
  stage: "proposed";
  proposal_id: string;
  safes: string[];
  proposed_version: number;
  numbered_above?: number;
  owner_values: Record<string, string>;
  consequence_preview?: unknown;
  consequence_line?: string | null;
  changes?: { field: string; from: string; to: string; loosening?: boolean; tightening?: boolean }[];
  message_to_sign: string;
  approve_hint?: string;
  atomic?: string;
  [k: string]: unknown;
}

/** Why "Propose changes" is disabled, in plain words; `null` when it is not
 *  (or while a proposal is being prepared). */
export function proposeBlockedReason(s:{busy:boolean;proposed:boolean;hasBase:boolean;undecided:number;changed:boolean}):string|null {
  if(s.busy)return null;
  if(s.proposed)return 'A proposal is already waiting for your signature under Approvals.';
  if(!s.hasBase)return 'Reload settings before proposing changes.';
  if(s.undecided>0)return `Fill in the ${s.undecided} setting${s.undecided===1?' that is':'s that are'} still empty first.`;
  if(!s.changed)return 'Change a setting to propose it.';
  return null;
}

export function MandatePanel({settingsView=false,readOnly=false,plainRules=false,fieldFilter,onProposed,onClose}: {settingsView?:boolean;readOnly?:boolean;/** Rules' plain values (Settings › Protection). */plainRules?:boolean;fieldFilter?:(field:Field)=>boolean;onProposed?:(id:string)=>void;onClose?:()=>void}) {
  const generation=useRef(0);
  const [interview, setInterview] = useState<Interview | null>(null);
  const [values, setValues] = useState<Record<string, string>>({});
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [proposed, setProposed] = useState<Proposed | null>(null);
  const [mode, setMode] = useState<"long" | "profile">("profile");
  // The five questions.
  const [intent, setIntent] = useState("yield");
  const [allowDebt, setAllowDebt] = useState(false);
  const [deposit, setDeposit] = useState("");
  const [risk, setRisk] = useState("balanced");
  // Never preselected; the owner ticks it by choice.
  const [noReview, setNoReview] = useState(false);

  useEffect(() => {
    let alive = true;const current=++generation.current;
    consoleCall<Interview>("propose_global_mandate", {})
      .then((iv) => {
        if (!alive) return;
        setInterview(iv);
        if(iv.scope_correction)setMode("long");
        // Baseline pre-fill: keeping it is still a decision — the value sits
        // in the input, and the submit sends whatever is there.
        const v: Record<string, string> = {};
        for (const f of iv.fields) v[f.field] = f.suggested_value ?? f.baseline ?? "";
        setValues(v);
        setError(null);
      })
      .catch((e) => alive && setError((e as Error).message));
    return () => {
      alive = false;if(generation.current===current)generation.current++;
    };
  }, []);

  const submit = async (input: Record<string,unknown>) => {
    if(busy)return;const current=generation.current;
    setBusy(true);
    setError(null);
    setProposed(null);
    try {
      const r = await consoleCall<Proposed>("propose_global_mandate", {...input,...(interview?.base_fingerprint?{expected_base:interview.base_fingerprint}:{})});
      if(current!==generation.current)return;
      setProposed(r);onProposed?.(r.proposal_id);
    } catch (e) {
      if(current===generation.current)setError((e as Error).message);
    } finally {
      if(current===generation.current)setBusy(false);
    }
  };
  const submitLong = () => {
    if(settingsView&&!interview?.base_fingerprint){setError('Draft base is unavailable. Refresh before applying changes.');return;}
    return submit(settingsView?{answers:values,expected_base:interview!.base_fingerprint}:{answers:values});
  };
  const submitProfile = () =>
    submit({
      profile: {
        intent,
        allow_debt: allowDebt,
        intended_deposit: deposit.trim(),
        risk,
        ...(noReview ? { no_review: true } : {}),
      },
    });
  const undecided = interview ? interview.fields.filter((f) => !(values[f.field] ?? "").trim()).length : 0;

  if(settingsView) return <section data-console-panel="mandate" className="mandate-settings-fields">
    {error&&<Trouble sentence="Couldn’t read the mandate." primary={{label:"Reload settings",onClick:()=>window.location.reload()}}/>}
    {!interview&&!error&&<p role="status">Reading your mandate…</p>}
    {interview&&<><ScopeCorrection interview={interview}/><p className="small muted">{interview.safes.length>1?'Applies to all your wallets.':'Applies to your wallet.'} Your current limits stay until you sign new ones.</p>
      {!readOnly&&!interview.base_fingerprint&&<Trouble sentence="The draft base is unavailable. Reload before applying changes." primary={{label:"Reload settings",onClick:()=>window.location.reload()}}/>}
      <MandateFields fields={fieldFilter?interview.fields.filter(fieldFilter):interview.fields} values={values} busy={busy||!!proposed} readOnly={readOnly} plainRules={plainRules} onChange={(field,value)=>setValues(v=>withFieldChange(v,field,value))}/>
      {!readOnly&&<div className="actions mandate-apply">{(()=>{const blocked=proposeBlockedReason({busy,proposed:!!proposed,hasBase:!!interview.base_fingerprint,undecided,changed:interview.fields.some(f=>values[f.field]!==f.baseline)});return <>{blocked&&<p className="small muted" role="status" data-propose-blocked>{blocked}</p>}<button className="primary" disabled={busy||blocked!==null} onClick={submitLong}>{busy?'Preparing proposal…':'Propose changes'}</button></>;})()}{(onClose||interview.fields.some(f=>(values[f.field]??'')!==(f.suggested_value??f.baseline??'')))&&<button disabled={busy} onClick={()=>{const v:Record<string,string>={};for(const f of interview.fields)v[f.field]=f.suggested_value??f.baseline??'';setValues(v);onClose?.();}}>Cancel</button>}<p className="small muted">You review and sign the change; nothing changes until then.</p></div>}
    </>}
    {proposed&&<div role="status"><h4>Proposal v{proposed.proposed_version} recorded</h4><p>Pending owner review and signature. Active values have not changed.</p><dl className="readable-details">{interview?.fields.filter(f=>proposed.owner_values[f.field]!==f.baseline&&f.field in withoutNoReviewLeftovers(proposed.owner_values)).map(f=><div key={f.field}><dt>{mandateFieldName(f)[0]}</dt><dd>{f.baseline??'Not set'} <Glyph c="→"/> {proposed.owner_values[f.field]} <span className="small muted">{mandateFieldName(f)[1]}</span></dd></div>)}</dl><details><summary>Everything you proposed</summary><ProposedValues values={proposed.owner_values}/></details></div>}
  </section>;
  return (
    <section data-console-panel="mandate">
      <h2>Mandate</h2>
      <div className="card">
        {error && <Trouble sentence="Couldn’t read the mandate." primary={{label:"Reload settings",onClick:()=>window.location.reload()}}/>}
        {!interview && !error && <p className="muted">Loading the interview…</p>}
        {interview && (
          <>
            <p className="muted small">
              <span className="pill">{interview.stage}</span> governs {interview.safes.join(", ")} — {interview.note}
            </p>
            <ScopeCorrection interview={interview}/>
            <div className="actions">
              <button className={mode === "profile" ? "primary" : ""} onClick={() => setMode("profile")}>
                Guided choices
              </button>
              <button className={mode === "long" ? "primary" : ""} onClick={() => setMode("long")}>
                Every field ({interview.fields.length})
              </button>
            </div>
            {mode === "profile" && (
              <div data-mandate-profile>
                <label className="field">
                  <span>Intent</span>
                  <select value={intent} onChange={(e) => setIntent(e.target.value)}>
                    <option value="yield">yield</option>
                    <option value="trading">trading</option>
                    <option value="borrow_leverage">borrow_leverage</option>
                  </select>
                </label>
                <label className="field">
                  <span>
                    <input type="checkbox" checked={allowDebt} onChange={(e) => setAllowDebt(e.target.checked)} /> allow debt
                    positions
                  </span>
                </label>
                <label className="field">
                  <span>Intended deposit (accounting currency units)</span>
                  <input className="mono" placeholder="100000" value={deposit} onChange={(e) => setDeposit(e.target.value)} />
                </label>
                <label className="field">
                  <span>Risk</span>
                  <select value={risk} onChange={(e) => setRisk(e.target.value)}>
                    <option value="conservative">conservative</option>
                    <option value="balanced">balanced</option>
                    <option value="active">active</option>
                  </select>
                </label>
                <label className="field" data-mandate-no-review>
                  <span>
                    <input type="checkbox" checked={noReview} onChange={(e) => setNoReview(e.target.checked)} /> No review
                  </span>
                  <span className="muted">There is no human checkpoint: your agent acts on its own within your limits, without waiting for you. The limits and the loss brake still apply.</span>
                </label>
                <div className="actions">
                  <button className="primary" disabled={busy || !deposit.trim()} onClick={submitProfile}>
                    Propose from these answers
                  </button>
                </div>
              </div>
            )}
            {mode === "long" && (
              <div data-mandate-long>
                {visibleFields(interview.fields, values).map((f) => (
                  <label key={f.field} className="field" data-mandate-field={f.field}>
                    <span>
                      <code>{f.field}</code> — {f.question}
                    </span>
                    <input
                      className="mono"
                      placeholder={f.accepts}
                      value={values[f.field] ?? ""}
                      onChange={(e) => setValues((v) => withFieldChange(v, f.field, e.target.value))}
                    />
                    <span className="muted">
                      accepts: {f.accepts}
                      {f.baseline != null && <> · in force: {f.baseline}</>}
                    </span>
                    <details className="small"><summary>Why this setting matters</summary>{f.rationale}</details>
                  </label>
                ))}
                <div className="actions">
                  <button className="primary" disabled={busy || undecided > 0} onClick={submitLong}>
                    {undecided > 0 ? `Propose (${undecided} field(s) still empty)` : "Propose this mandate"}
                  </button>
                </div>
              </div>
            )}
          </>
        )}
        {proposed && (
          <div data-mandate-proposed>
            <h3 className="wz-h">Proposal v{proposed.proposed_version} is ready for you to sign.</h3>
            <p className="wz-lede">It applies to {proposed.safes.join(", ")}. Nothing is in force until an owner signs it.</p>
            {proposed.consequence_line && <p data-consequence-line>{proposed.consequence_line}</p>}
            {!!proposed.changes?.length && <table className="rows" data-what-changes><tbody>{proposed.changes.map(c => <tr key={c.field}><td className="k">{fieldName(c.field)}</td><td className="v">{fieldValue(c.field, c.from)} <Glyph c="→"/> {fieldValueIn(c.field, c.to, 'proposed')} <span className={`pill ${c.loosening ? "loosen" : c.tightening ? "tighten" : ""}`}>{c.loosening ? "loosens" : c.tightening ? "tightens" : "changes"}</span></td></tr>)}</tbody></table>}
            <details className="advanced">
              <summary>Everything you proposed</summary>
              <ProposedValues values={proposed.owner_values}/>
            </details>
            {proposed.consequence_preview != null && (
              <details className="advanced">
                <summary>Consequence preview</summary>
                <ReadableDetails value={proposed.consequence_preview}/>
              </details>
            )}

            {proposed.atomic && <p className="muted small">{proposed.atomic}</p>}

          </div>
        )}
      </div>
    </section>
  );
}

const mandateNames: Record<string,[string,string]> = {
 'caps.per_tx':['Most per action','accounting currency'], 'caps.per_token':['Per-token caps','accounting currency per action'],
 'caps.per_target':['Transfer recipient caps','accounting currency per transfer'], 'caps.per_target_daily':['Daily recipient caps','accounting currency per rolling 24 hours'],
 'caps.daily_deployment':['Most per day','accounting currency per rolling 24 hours'],
 'caps.max_position_concentration_pct':['Most in one holding','% of global NAV'], 'caps.max_protocol_concentration_pct':['Most with one provider','% of global NAV'],
 'caps.max_group_leverage':['Maximum group leverage','gross ÷ net'], 'caps.max_perp_leverage':['Max perp leverage','gross open notional plus resting orders ÷ verified Core equity'], 'caps.exit_capacity_pct':['Exit capacity limit','% of 24-hour exit capacity'], 'auto_renew':['Automatic renewal','one period at a time, up to a price you sign'],
 'cadence.max_actions_per_hour':['Hourly action limit','actions per rolling hour'], 'cadence.max_actions_per_day':['Daily action limit','actions per rolling 24 hours'],
 'review.mode':['Review mode',''], 'review.above_per_tx':['Review above per action','accounting currency'], 'review.above_daily':['Review above per day','accounting currency'],
 'review.window_s':['Objection window','seconds'], 'review.quiet_hours':['Quiet hours','reported time range'], 'review.expiry_multiplier':['Unanswered review expiry','× objection window'],
 'scope.allow_debt_positions':['Debt positions allowed','yes / no'], 'scope.denied_position_ids':['Denied positions','position IDs'],
 'staleness.l1_after_s':['Stale data: stop increases after','seconds'], 'staleness.l2_after_s':['Stale data: defensive state after','seconds'],
 'staleness.l2_policy':['Defensive data policy',''], 'staleness.require_market_data':['Require market data','yes / no'],
 'circuit_breaker_enabled':['Loss circuit breaker','enabled'], 'circuit_breaker.enabled':['Loss circuit breaker','enabled'], 'circuit_breaker.bleed_threshold':['An action counts as losing when it loses','share of the most one action may lose'],
 'circuit_breaker.window_cooldown_multiple':['Loss window','times the wait between actions'], 'circuit_breaker.max_bleeding_actions':['Pause after this many losing actions','in one loss window'],
 'circuit_breaker.max_window_loss_bps_of_nav':['Pause when losses in one window reach','share of everything in your Orbit wallets'], 'circuit_breaker.retrip_escalation_window_s':['Waits for you if it stops again within','time'],
};
/** The row's name on the page: per-chain overrides take the sign screen's wording, never the interview question. */
export function mandateRowName(field: Field): string { return field.field.startsWith('chains.') ? fieldName(field.field) : mandateFieldName(field)[0]; }
export function mandateFieldName(field: Field): [string,string] {
 return mandateNames[field.field.replace(/^global\./,'')] ?? [field.question,field.accepts];
}
/** Groups, in page order. Data and safety joins freshness and the loss circuit breaker. */
const GROUP_ORDER=['Limits','Review','Pace','Scope','Data and safety','Subscription','Per-chain overrides','Other'];
function mandateGroup(field:Field):string {
 if(field.field.startsWith('chains.'))return 'Per-chain overrides';
 const key=field.field.replace(/^global\./,'').split('.')[0];
 return ({caps:'Limits',review:'Review',cadence:'Pace',scope:'Scope',staleness:'Data and safety',circuit_breaker:'Data and safety',circuit_breaker_enabled:'Data and safety',auto_renew:'Subscription'} as Record<string,string>)[key]??'Other';
}
/** The plain hint under an editor, instead of the interview's `accepts`. Fields whose syntax is the identifier keep `accepts`. */
const fieldHints:Record<string,string>={
 'caps.per_tx':'Amount in the accounting currency','caps.per_token':'None, or a list of token addresses and amounts','caps.per_target':'None, or a list of recipient addresses and amounts',
 'caps.per_target_daily':'None, or a list of recipient addresses and daily amounts','caps.daily_deployment':'Amount per rolling 24 hours',
 'caps.max_position_concentration_pct':'Percent of portfolio value, or none','caps.max_protocol_concentration_pct':'Percent of portfolio value, or none','caps.max_group_leverage':'A number like 2, or none',
 'caps.max_perp_leverage':'A number like 3, "no perps" to forbid perps, or "no cap" to remove the limit.','caps.exit_capacity_pct':'Percent of 24-hour exit capacity', 'auto_renew':'"none", or a plan and the most one period may cost, e.g. "pro up to 20.00"',
 'cadence.max_actions_per_hour':'Actions per rolling hour','cadence.max_actions_per_day':'Actions per rolling 24 hours',
 'review.above_per_tx':'Amount in the accounting currency','review.above_daily':'Amount per rolling 24 hours','review.window_s':'Seconds','review.quiet_hours':'A time range like 22:00-07:00, or none','review.expiry_multiplier':'A multiplier like 3',
 'scope.allow_debt_positions':'yes or no','scope.denied_position_ids':'None, or a list of position ids',
 'staleness.l1_after_s':'Seconds','staleness.l2_after_s':'Seconds','staleness.require_market_data':'yes or no',
};
export function mandateFieldHint(field:Field):string {return fieldHints[field.field.replace(/^global\./,'')]??field.accepts;}
export function MandateFields({fields,values,busy,readOnly=false,plainRules=false,onChange}: {fields:Field[];values:Record<string,string>;busy:boolean;readOnly?:boolean;
 /** A rule Rules knows shows in Rules' own plain words ("30% or more…"), with no unit tag. */ plainRules?:boolean;onChange:(field:string,value:string)=>void}) {
 const [editing,setEditing]=useState<string|null>(null);
 const editHelpId=useId();
 const groups=new Map<string,Field[]>();for(const field of visibleFields(fields,values)){const group=mandateGroup(field);groups.set(group,[...(groups.get(group)??[]),field]);}
 const ordered=[...groups].sort(([a],[b])=>GROUP_ORDER.indexOf(a)-GROUP_ORDER.indexOf(b));
 // The interview writes the literal words "none", "no cap" and "inherit" for optional rows; the page shows their signed meaning.
 const key=(f:Field)=>f.field.replace(/^global\./,'');
 const bare=(f:Field,v:string|null|undefined)=>v==null||v===''||/^none$/i.test(v.trim())||/^inherit$/i.test(v.trim())||(key(f)==='caps.max_perp_leverage'&&/^no cap$/i.test(v.trim()));
 const ruled=(f:Field)=>plainRules&&!!ruleDef(f.field);
 const shown=(f:Field,v:string|null|undefined)=>ruled(f)&&!bare(f,v)?ruleValue(f.field,v):fieldValue(key(f),bare(f,v)?'<none>':(v as string));
 return <div className="mandate-field-list">{ordered.map(([group,members],groupIndex)=><details className="mandate-category" key={group} open={groupIndex===0||group!=='Per-chain overrides'}><summary>{group} <span className="small muted">({members.length})</span></summary>{members.map(f=>{const name=mandateRowName(f),unit=f.field.startsWith('chains.')||ruled(f)?'':mandateFieldName(f)[1],current=shown(f,f.baseline),plain=!bare(f,f.baseline)&&current===(f.baseline??'').trim(),changed=!readOnly&&(values[f.field]??'')!==(f.baseline??'');return <div key={f.field} className="mandate-field-row" data-mandate-field={f.field}>
  <div className="mandate-field-value"><div className="mandate-field-label"><strong>{name}</strong><FieldHelp field={f}/></div><span>{current}{unit&&plain&&<span className="small muted"> · {unit}</span>}</span>
    {/* An edit nobody has signed reads as the proposal's content,
        never as a permission that is in force. */}
    {changed&&<p className="small">{fieldValueIn(key(f),bare(f,values[f.field])?'<none>':(values[f.field] as string),'edited')}</p>}
    {!readOnly&&editing===f.field&&<div className="mandate-field-editor"><input autoFocus disabled={busy} aria-label={name} aria-describedby={editHelpId} value={values[f.field]??''} placeholder={mandateFieldHint(f)} onChange={e=>onChange(f.field,e.target.value)}/><p id={editHelpId} className="small muted">{mandateFieldHint(f)}</p></div>}
  </div>
  {!readOnly&&<button disabled={busy} aria-label={`${editing===f.field?'Done changing':'Change'} ${name}`} onClick={()=>setEditing(editing===f.field?null:f.field)}>{editing===f.field?'Done':'Change'}</button>}
 </div>;})}</details>)}</div>;
}

const fieldHelp:Record<string,string>={
 'caps.per_tx':'Maximum value of one exposure-increasing action on any wallet. Exits and neutral actions skip this cap.',
 'caps.per_token':'Per-action overrides for matching outflow token addresses. None uses the general per-action cap.',
 'caps.per_target':'Maximum value per transfer to each recipient you added. A recipient without an entry is refused.',
 'caps.per_target_daily':'Optional cap per recipient over rolling 24 hours. The per-transfer and global daily caps still apply.',
 'caps.daily_deployment':'Deployment budget shared by all wallets over rolling 24 hours. Exits and recognized internal bridges to mandate-governed wallets are exempt.',
 'caps.max_position_concentration_pct':'Maximum share of global NAV in one position, measured net of linked debt. None means no concentration limit.',
 'caps.max_protocol_concentration_pct':'Maximum share of global NAV in one protocol across all chains. None means no protocol concentration limit.',
 'caps.max_group_leverage':'Maximum gross credit divided by net exposure for a protocol-and-chain group. An unlevered deposit is 1. None means no limit.',
 'caps.exit_capacity_pct':'Maximum position size as a share of the curator’s reported 24-hour exit estimate. Missing estimates pass with a warning.',
 'cadence.max_actions_per_hour':'Shared action limit across all wallets over a rolling hour. Emergency exits and exits to reduce blacklisted exposure are exempt.',
 'cadence.max_actions_per_day':'Shared action limit across all wallets over rolling 24 hours. Emergency exits and exits to reduce blacklisted exposure are exempt.',
 'review.mode':'Explicit approval waits for your approval. A veto window gives you time to object before execution. No review means there is no human checkpoint: your agent acts on its own within your limits.',
 'review.above_per_tx':'Exposure-increasing actions above this value require review. This threshold must be below the per-action refusal cap.',
 'review.above_daily':'Increases require review when prior rolling 24-hour deployment plus the proposed action exceeds this accounting-currency amount.',
 'review.window_s':'How long you have to object in veto-window mode.',
 'review.quiet_hours':'Pauses the veto-window clock during these host-local hours. None means no pause.',
 'review.expiry_multiplier':'Explicit-approval items expire after the objection-window duration multiplied by this value.',
 'scope.allow_debt_positions':'No blocks increases in debt positions. Exits and deleveraging remain allowed. Chain-specific limits can be tighter.',
 'scope.denied_position_ids':'Refuses all actions on these position IDs, including exits. None leaves this denial list empty.',
 'staleness.l1_after_s':'After this age, stale market data prevents increasing exposure.',
 'staleness.l2_after_s':'After this age, increases and harvests stop; exits, repayment and closing remain allowed.',
 'staleness.l2_policy':'L2 blocks increases and harvests while allowing exits, repayment and closing.',
 'staleness.require_market_data':'Controls market-data requirements where a curator feed is expected. No expected feed bypasses feed-age rules; a never-polled expected feed triggers L2 regardless.',
};
export function mandateFieldHelp(field:Field):string {
 return fieldHelp[field.field.replace(/^global\./,'')]??field.rationale.replace(/\s+/g,' ').split(/(?<=[.!?])\s/)[0]??field.question;
}
function FieldHelp({field}:{field:Field}){
 const id=useId(),button=useRef<HTMLButtonElement>(null),[open,setOpen]=useState(false),[position,setPosition]=useState({left:16,top:16});
 const show=()=>{const r=button.current?.getBoundingClientRect();if(r){setPosition({left:Math.max(16,Math.min(r.left,window.innerWidth-296)),top:Math.max(16,Math.min(r.bottom+8,window.innerHeight-180))});}setOpen(true);};
 const help=mandateFieldHelp(field);
 return <span className="field-help" onMouseEnter={show} onMouseLeave={()=>{if(document.activeElement!==button.current)setOpen(false);}}>
  <button ref={button} type="button" className="field-help-button" aria-label={`About ${mandateRowName(field)}`} aria-expanded={open} aria-describedby={open?id:undefined} onFocus={show} onBlur={()=>setOpen(false)} onClick={show} onKeyDown={e=>{if(e.key==='Escape')setOpen(false);}}>i</button>
  {open&&<span id={id} role="tooltip" className="field-help-tooltip" style={position}>{help}</span>}
 </span>;
}
