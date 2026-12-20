// The pure part of the "Changes to approve" tray. Contents come from get_pending_changes, order from
// get_change_plan. When either read is missing, the tray falls back to what this Orbit already has: each Safe's
// checkout draft and the pending mandate proposals, in a fixed order (the signature first, then one Safe transaction
// per network). Nothing here invents a step, a count or a wallet the backend did not report.
import type {ChangePlan,ChangePlanStep,ChangePlanStepState,CheckoutApprovals,PendingChanges,PendingCheckout,PositionWithValue,PackageChangeRefusal,NetworkKey} from '../contracts/v015';
import {settlingNote,settlingReason,type CheckoutDraft,type CheckoutItem,type CheckoutReviewState} from './PendingChangesPanel';
import {chainName} from './ChainIcon';
import {otherRuleLabel,ruleDef,ruleValue} from './rulesModel';

export type TrayStepKind='signature'|'registration'|'safe_transaction'|'wait';
export interface TrayItem {
 /** Unique within the tray. */
 key:string;
 source:'mandate'|'checkout';
 label:string;
 before:string|null;after:string|null;
 /** The mandate proposal this line belongs to (mandate lines). */
 proposalId?:string;
 /** The Safe and draft item this line belongs to (checkout lines). */
 safe?:string|null;itemId?:string|null;
}
export interface TrayStep {
 id:string;kind:TrayStepKind;title:string;
 network:NetworkKey|null;safe:string|null;
 items:TrayItem[];
 state:ChangePlanStepState;
 reason:string;
 /** Safe transactions only: is Orbit registered to send changes to this Safe's app? */
 registration:'registered'|'absent'|'unknown'|null;
}
export interface TrayPlan {steps:TrayStep[];total:number;
 /** Where the contents and order came from, for the page's own honesty. */
 source:{contents:'pending_changes'|'drafts';order:'change_plan'|'fixed'}}

const net=(n:string|null|undefined)=>n?chainName(n):'';

/** Plain words for a draft item when Orbit sends no label. */
export function itemKindLabel(kind:CheckoutItem['intent']['kind']):string {
 return kind==='module_control'?'On-chain limits':kind==='subscription'?'Let your wallet pay for your plan':'Package permissions';
}
/** A draft item in plain words, from its full intent (the fallback path reads the whole draft). */
export function draftItemLabel(item:CheckoutItem):string {
 const i=item.intent;
 if(i.kind!=='permission_root')return itemKindLabel(i.kind);
 // Removals read "Stop your agent using …", updates "Update … for your agent".
 const removing=(i as {remove_package_ids?:string[]}).remove_package_ids,update=(i as {update?:boolean}).update===true;
 const n=(k:number)=>k===1?'a package':`${k} packages`;
 if(removing?.length&&!i.package_ids.length)return `Stop your agent using ${n(removing.length)}`;
 if(removing?.length)return `Change ${i.package_ids.length+removing.length} packages for your agent`;
 if(update)return `Update ${n(i.package_ids.length)} for your agent`;
 if(i.gas_top_up_revision&&i.erc20_allowlist_revision)return 'Fee top-ups and token transfers';
 if(i.gas_top_up_revision)return 'Fee top-ups';
 if(i.erc20_allowlist_revision)return 'Token transfers';
 return i.package_ids.length===1?'Add or update a package':`Add or update ${i.package_ids.length} packages`;
}
const proposalLabel=(changes:number|null)=>changes===null||changes<1?'Your agent’s rules':changes===1?'Your agent’s rules (1 change)':`Your agent’s rules (${changes} changes)`;

/**
  * The tray contents from what this Orbit already has: each Safe's checkout draft and every pending mandate proposal.
  * Drafts with no items are left out.
 */
export function pendingFromDrafts(drafts:readonly {safe:string;network:string;chainId:number;draft:CheckoutDraft}[],proposals:readonly {id:string;created_unix?:number;expires_unix:number;origin?:string;status?:string}[]):PendingChanges {
 const mandate=proposals.filter(p=>!p.status||p.status==='pending').map(p=>({proposal_id:p.id,created_unix:p.created_unix??0,expires_unix:p.expires_unix,origin:(p.origin==='owner_console'?'owner_console':'agent_mcp') as 'owner_console'|'agent_mcp',change_count:0}));
 const checkouts:PendingCheckout[]=drafts.filter(d=>d.draft.items.length>0).map(d=>({safe:d.safe,network:d.network,chain_id:d.chainId,revision:d.draft.revision,digest:d.draft.digest,items:d.draft.items.map(i=>({item_id:i.id,kind:i.intent.kind})),review_id:null,proposal_status:null}));
 return {mandate,checkouts,total:mandate.length+checkouts.reduce((n,c)=>n+c.items.length,0)};
}

/**
  * The fixed order when there is no change plan, shown one step at a time. Without the plan the page cannot tell every
  * dependency, so only the first open step is active and the rest wait:
 * 1. the mandate signature first: a package that needs a mandate needs it drafted before its Safe
 *    transaction, and signing first is always safe;
 * 2. a Safe whose batch carries the plan payment before the others: a paid package can't be installed
 *    (and so can't be staged) until the plan is active, so it never shares that batch;
 * 3. inside each Safe's batch the backend already orders the calls, permission update last.
 * No wait or registration step: without the plan there is no data that says one is needed.
 * `labels` are draft-item labels the fallback read could work out (by item id).
 */
/**
 * Paid-plan gating for the fallback. After the payment batch runs, the plan is not active
 * until the agent approves the payment and the curator collects it; until then any paid install is refused,
 * including a second Base batch. `activeRank` is the tier rank the existing billing read shows ACTIVE
 * (null when it couldn't be read); `itemNeeds` maps a draft item id to the tier rank it needs (from the
 * catalog's access_min_tier, only for items that install packages). Nothing here is invented: both come
 * from existing reads.
 */
export interface PlanGate {activeRank:number|null;itemNeeds:Readonly<Record<string,number>>}
export function fallbackPlan(p:PendingChanges,labels:Record<string,string>={},contents:TrayPlan['source']['contents']='pending_changes',gate?:PlanGate):TrayPlan {
 const steps:TrayStep[]=[];
 if(p.mandate.length)steps.push({id:'mandate',kind:'signature',title:'Sign your agent’s new rules',network:null,safe:null,state:'pending',reason:'mandate_proposal',registration:null,
  items:p.mandate.map(m=>({key:`mandate:${m.proposal_id}`,source:'mandate' as const,label:proposalLabel(m.change_count||null),before:null,after:null,proposalId:m.proposal_id}))});
 const pays=(c:PendingCheckout)=>c.items.some(i=>i.kind==='subscription');
 const checkouts=[...p.checkouts.filter(pays),...p.checkouts.filter(c=>!pays(c))];
 for(const c of checkouts){
  if(!c.items.length)continue;
  steps.push({id:`checkout:${c.safe}`,kind:'safe_transaction',title:`Approve in your ${net(c.network)} Safe app`,network:c.network,safe:c.safe,state:'pending',reason:'checkout_draft',registration:null,
   items:c.items.map(i=>({key:`checkout:${c.safe}:${i.item_id}`,source:'checkout' as const,label:labels[i.item_id]??itemKindLabel(i.kind),before:null,after:null,safe:c.safe,itemId:i.item_id}))});
 }
 // Paid installs wait for an ACTIVE plan: those Safe steps go behind an "Activating your plan" wait,
 // placed right after the step that carries the payment (or first, when the payment already ran).
 if(gate){
  const active=gate.activeRank??0;
  const gated=(s:TrayStep)=>s.kind==='safe_transaction'&&s.items.some(i=>i.itemId!=null&&(gate.itemNeeds[i.itemId]??0)>active);
  const held=steps.filter(gated);
  if(held.length){
   const rest=steps.filter(s=>!gated(s));
   const payAt=rest.findIndex(s=>s.items.some(i=>i.itemId!=null&&p.checkouts.some(c=>c.safe===s.safe&&c.items.some(x=>x.item_id===i.itemId&&x.kind==='subscription'))));
   const wait:TrayStep={id:'activate-plan',kind:'wait',title:'Activating your plan',network:'base',safe:null,state:'pending',reason:PLAN_ACTIVATING_REASON,registration:null,items:[]};
   const at=payAt>=0?payAt+1:rest.findIndex(s=>s.kind!=='signature')<0?rest.length:rest.findIndex(s=>s.kind!=='signature');
   steps.splice(0,steps.length,...rest.slice(0,at),wait,...held,...rest.slice(at));
  }
 }
 // One at a time: a finished step leaves the pending list (signed proposal, finalized draft),
 // so the next one becomes the first and turns active. The wait leaves once billing shows the plan active.
 if(steps.length)steps[0].state='active';
 return {steps,total:p.total,source:{contents,order:'fixed'}};
}

/** The "Activating your plan" wait (`activating:<safe>`, the fallback's `activate-plan`). */
export const PLAN_ACTIVATING_REASON='plan_activating';
/** The plan wait's note and the sentence the owner pastes to their agent (the wait step and its Overview item). */
export const PLAN_PAYMENT_PROMPT='Finish my plan payment.';
export const PLAN_WAIT_NOTE=`Your agent makes this payment. If your plan isn’t active in a few minutes, tell your agent: “${PLAN_PAYMENT_PROMPT}” This page updates by itself.`;
/** The plan's wait when its payment was refused before anything was collected: blocked, with the plain reason. */
export const PAID_UNAVAILABLE_REASON='paid_unavailable';
/** The local steps Orbit runs by itself (`finishing:`, `close:`, `finalize:`). Shown, never an owner action. */
export const LOCAL_REASONS=new Set(['finalize_checkout','close_checkout']);
/** `remove:<safe>`: a removal with nothing to sign; the owner removes it here (Remove, no signature). */
export const REMOVE_NOW_REASON='remove_package';
/** Blocked for a reason the owner settles inside the step itself (confirm positions, start over, prepare again), so it opens. */
export const OPENABLE_BLOCKS=new Set(['positions_hold_value','positions_changed','review_must_be_replaced','root_changed']);
/**
 * The change plan as the tray renders it. Local steps (finishing, close, finalize) are shown as steps Orbit runs by
 * itself, so an earlier change that ran keeps its items on screen and the next transaction is never left waiting
 * behind a step nobody can see. Item words are the page's own: a checkout item's `label` is its kind and a mandate
 * item's is the field path, with raw `before`/`after` values.
 */
export function planFromChangePlan(plan:ChangePlan,pending:PendingChanges|null,labels:Record<string,string>={}):TrayPlan {
 // Per-Safe step ids are "<kind>:<safe>"; `remove:<safe>` sends no `safe`, so it comes from the id.
 const safeOf=(s:ChangePlanStep)=>s.safe??(/^(remove|close|finalize|finishing|safe_transaction|activating):(.+)$/.exec(s.id)?.[2]??null);
 const steps:TrayStep[]=plan.steps.map((s:ChangePlanStep)=>{
  const kind:TrayStepKind=s.kind==='signature'&&s.reason_code==='proposer_registration'?'registration':s.kind==='local'?'wait':s.kind;
  const items:TrayItem[]=s.items.map((it,i)=>{
   const key=`${s.id}:${it.item_id??i}:${i}`;
   if(it.source==='mandate'){const field=it.item_id??it.label;
    return {key,source:'mandate' as const,label:ruleDef(field)?.label??otherRuleLabel(field),before:ruleValue(field,it.before),after:ruleValue(field,it.after),proposalId:s.id.startsWith('mandate:')?s.id.slice(8):pending?.mandate[0]?.proposal_id};}
   const kindWord=['permission_root','module_control','subscription'].includes(it.label)?itemKindLabel(it.label as CheckoutItem['intent']['kind']):'Pending change';
   return {key,source:'checkout' as const,label:(it.item_id&&labels[it.item_id])||kindWord,before:null,after:null,safe:safeOf(s),itemId:it.item_id??null};
  });
  return {id:s.id,kind,title:s.title,network:s.network??null,safe:safeOf(s),items,state:s.state,reason:s.reason_code,registration:s.kind==='safe_transaction'?s.registration??null:null};
 });
 return {steps,total:pending?.total??plan.pending_total,source:{contents:pending?'pending_changes':'drafts',order:'change_plan'}};
}

/** The plan to render: the change plan when it answered and matches the contents read, else the fixed order. */
export function trayPlan(pending:PendingChanges,plan:ChangePlan|null,labels:Record<string,string>={},contents:TrayPlan['source']['contents']='pending_changes',gate?:PlanGate):TrayPlan {
 if(plan&&plan.pending_total===pending.total)return planFromChangePlan(plan,pending,labels);
 return fallbackPlan(pending,labels,contents,gate);
}

const times=(n:number)=>n===1?'once':n===2?'twice':`${n} times`;
const plural=(n:number,w:string)=>`${n} ${w}${n===1?'':'s'}`;
/** "You'll sign once and approve 2 transactions in your Safe app. Nothing changes until then." */
export function traySummary(steps:readonly TrayStep[]):string {
 const signs=steps.filter(s=>s.kind==='signature'||s.kind==='registration').length;
 const txs=steps.filter(s=>s.kind==='safe_transaction').length;
 const parts=[signs?`sign ${times(signs)}`:'',txs?`approve ${plural(txs,'transaction')} in your Safe app`:''].filter(Boolean);
 return parts.length?`You’ll ${parts.join(' and ')}. Nothing changes until then.`:'Nothing changes until you approve.';
}
/** The tag on a step card. */
export function stepTag(kind:TrayStepKind,reason?:string):string {
 if(reason===REMOVE_NOW_REASON)return 'No signature';
 if(reason===PAID_UNAVAILABLE_REASON)return 'Stopped';
 return kind==='signature'?'Signature':kind==='registration'?'One-time signature':kind==='wait'?'Wait':'Transaction';
}
/** What the step is, in one sentence. */
export function stepWhat(step:TrayStep):string {
 if(step.kind==='wait'&&LOCAL_REASONS.has(step.reason))return 'Orbit finishes this by itself. There’s nothing for you to do.';
 if(step.reason===REMOVE_NOW_REASON)return 'Nothing on your wallet changes, so there’s nothing to sign. Remove it now and your agent stops using it straight away.';
 if(step.kind==='signature')return 'A signature from an approval key for your wallets. It’s free and nothing moves on-chain.';
 if(step.kind==='registration')return `A one-time signature for ${net(step.network)}. Orbit can then put changes in your Safe app’s queue for you to approve. It can’t approve or move anything itself.`;
 if(step.reason===PAID_UNAVAILABLE_REASON)return 'Nothing is being paid, and there’s nothing for you to do.';
 if(step.kind==='wait')return 'Your agent pays from your Base wallet and Orbit waits for the payment to be collected. There’s nothing for you to do.';
 return `One transaction on your ${net(step.network)} wallet, a Safe smart wallet that you control. You approve it with your approval keys in the Safe app. The wallet pays a small network fee.`;
}
/** The step to work on now: the first one in order the backend marks active and not done. */
export function currentStep(steps:readonly TrayStep[],chosen?:string|null):TrayStep|null {
 const open=steps.filter(s=>s.state!=='done');
 const openable=(s:TrayStep)=>s.state==='blocked'&&OPENABLE_BLOCKS.has(s.reason);
 return open.find(s=>s.id===chosen&&s.state!=='pending')??open.find(s=>s.state==='active'||openable(s))??open.find(s=>s.state==='unknown')??null;
}
/** Has the owner already started? True once any step is done or a Safe transaction was prepared or sent. */
export function flowStarted(plan:TrayPlan,pending:PendingChanges|null):boolean {
 return plan.steps.some(s=>s.state==='done')||!!pending?.checkouts.some(c=>!!c.review_id||c.proposal_status==='submitted');
}

// ------------------------------------------------------------ status ----

export type TimelineState='done'|'now'|'todo'|'problem';
export interface TimelineLine {text:string;state:TimelineState;note?:string}
/**
 * The Safe transaction's status lines. Wallet progress comes only from `approvals`; without it the line stays
 * "Waiting for your wallets in the Safe app". A one-wallet Safe skips the count. Copy is always "your wallets".
 */
export function safeTimeline(network:string|null,status:Partial<CheckoutReviewState>&{approvals?:CheckoutApprovals|null;ready_to_run?:boolean|null}|null,opts:{sent:boolean;refused?:boolean;complete?:boolean}):TimelineLine[] {
 const where=net(network)||'your network';
 const exec=status?.execution_status;
 const approvals=status?.approvals&&typeof status.approvals.have==='number'&&typeof status.approvals.need==='number'?status.approvals:null;
 const done=!!opts.complete||!!status?.completion_confirmed&&exec==='confirmed';
 // Settling means it ran and the network is settling it; Orbit's sentence is the current line, never "waiting".
 const settling=done?null:settlingNote(status),ran=exec==='confirmed'||!!settling;
 if(opts.refused)return [{text:'Your Safe app refused this transaction. Nothing changed. Prepare it again.',state:'problem'}];
 if(exec==='not_observed')return [{text:'Your wallet changed since this was prepared, so it can’t run. Prepare again.',state:'problem'}];
 if(exec==='reverted')return [{text:`It ran on ${where} and failed, so nothing changed. Prepare again.`,state:'problem'}];
 const lines:TimelineLine[]=[{text:'Waiting for your approval keys in the Safe app',state:ran?'done':opts.sent?'now':'todo'}];
 if(approvals&&approvals.need>1){
  const enough=approvals.have>=approvals.need||status?.ready_to_run===true;
  const left=approvals.need-approvals.have;
  lines.push({text:enough?`${approvals.need} of your ${approvals.need} approval keys approved`:`${approvals.have} of your ${approvals.need} approval keys approved. Approve with ${left===1?'one more approval key':`${left} more approval keys`} next`,state:ran?'done':enough?'done':approvals.have>0?'now':'todo'});
  if(!enough&&approvals.have>0)lines[0].state='done';
 }
 const why=settling?settlingReason(status):null;
 lines.push(settling?{text:settling,state:'now',...(why?{note:why}:{})}:{text:`Done on ${where}`,state:ran?'done':'todo'});
 lines.push({text:'Finishing',state:done?'done':settling?'todo':ran?'now':'todo'});
 if(exec==='unknown'&&!settling)lines.push({text:'Orbit can’t check this yet. It keeps trying.',state:'problem'});
 return lines;
}

// ----------------------------------------------------------- refusals ----

/** A positions-hold-value refusal (HTTP 400, keyed on `data.code`, never the status), or null. */
export function packageRefusal(e:unknown):PackageChangeRefusal|null {
 const holder=e as {body?:{data?:unknown};data?:unknown}|null;
 const data=(holder?.body?.data??holder?.data) as {code?:unknown;positions?:unknown;changed?:unknown}|undefined;
 if(data?.code==='positions_hold_value'&&Array.isArray(data.positions))return {code:'positions_hold_value',positions:data.positions as PositionWithValue[]};
 if(data?.code==='positions_changed'&&Array.isArray(data.changed))return {code:'positions_changed',changed:data.changed as {position_id:string;what:string}[]};
 return null;
}
/**
 * The positions a confirmation covers: exactly the ids the owner was shown in this refusal.
 * The item is per Safe, so rows for another Safe are left out; a new refusal brings a new list.
 */
export function confirmedIds(r:PackageChangeRefusal,safe?:string):string[] {
 const rows:{position_id:string;safe?:string}[]=r.code==='positions_hold_value'?r.positions:r.changed;
 return [...new Set(rows.filter(p=>!safe||!p.safe||p.safe===safe).map(p=>p.position_id))];
}
/**
 * Which confirmation an item gets after a refusal at Prepare, or none. The ids are exactly the ones shown.
 * An update also removes the positions it drops, so a value refusal can come for an update item
 * too; `confirm_changed_positions` is accepted only with `update: true`.
 */
export function confirmFlag(intent:CheckoutItem['intent'],r:PackageChangeRefusal,safe?:string):{confirm_positions_with_value:string[]}|{confirm_changed_positions:string[]}|null {
 if(intent.kind!=='permission_root')return null;
 const i=intent as typeof intent&{remove_package_ids?:string[];update?:boolean};
 const ids=confirmedIds(r,safe);
 if(r.code==='positions_hold_value')return i.remove_package_ids?.length||i.update?{confirm_positions_with_value:ids}:null;
 return i.update?{confirm_changed_positions:ids}:null;
}
/** The plain sentence for that refusal. */
export function refusalSentence(r:PackageChangeRefusal):string {
 return r.code==='positions_hold_value'
  ?'Some of these positions still hold money. After this runs, your agent can’t exit them for you. You’d exit them from your wallet yourself.'
  :'This update changes positions you already have. Look at what changes, then confirm it.';
}
/** A position value as dollars, verbatim digits (no rounding to a threshold). */
export function positionValue(v:string,currency?:string|null):string {
 // Orbit couldn't read it (missing, unreadable or stale). It still has to be confirmed like any other.
 if(v==='unknown')return 'Value unknown';
 const n=Number(v);if(!Number.isFinite(n))return v;
 // `currency`: dollars by default; another code is shown with its code, never converted or guessed.
 const code=(currency??'USD').toUpperCase();
 if(code==='USD')return n.toLocaleString('en-US',{style:'currency',currency:'USD',minimumFractionDigits:2,maximumFractionDigits:2});
 return `${n.toLocaleString('en-US',{minimumFractionDigits:2,maximumFractionDigits:2})} ${code}`;
}
/** Start stays off until every removal that holds value is confirmed. */
export function startBlocked(holds:readonly {key:string}[],confirmed:ReadonlySet<string>):boolean {
 return holds.some(h=>!confirmed.has(h.key));
}

// ------------------------------------------------- what happened to each ----

/** What became of a change the owner started approving. Only `applied` may be called live. */
export type ItemOutcome='applied'|'unsigned'|'waiting'|'expired'|'declined'|'unknown';
/** A mandate proposal's status in the owner's terms: in force only once Orbit says approved or activated. */
export function proposalOutcome(status:string|null|undefined):ItemOutcome {
 switch(status){
  case 'approved':case 'activated':return 'applied';
  case 'pending':return 'unsigned';
  case 'signed':case 'executing':return 'waiting';
  case 'expired':return 'expired';
  case 'rejected':return 'declined';
  default:return 'unknown';
 }
}
export const OUTCOME_WORDS:Record<ItemOutcome,string>={
 applied:'Now in force.',
 unsigned:'Not signed yet. Nothing changed.',
 waiting:'Signed. Orbit is putting it in place.',
 expired:'This request ran out of time. Nothing changed.',
 declined:'Declined. Nothing changed.',
 unknown:'No longer waiting here. Activity shows what happened.',
};
/** What a signature step says once its proposal is no longer waiting for a signature. */
export function signatureSettledWords(status:string):string {
 const o=proposalOutcome(status);
 return o==='applied'?'This signature is done.':OUTCOME_WORDS[o];
}
