// "Changes to approve": one tray for every edit, approved together. The tray owns no signing, batch or proposal
// logic: the signature step is the existing mandate ceremony (SignCeremony), the one-time registration is
// ProposerApprove, and each Safe transaction is CheckoutHost (prepare, send or download, status, finalize). The
// tray adds the order, the plain status lines around them, and the held-removals gate.
// Progress lives in the backend (drafts, reviews, proposals), so leaving mid-flow is fine: coming back reads it
// again, and Needs you says "Finish approving your changes".
import {useCallback,useEffect,useMemo,useRef,useState,type ReactNode} from 'react';
import {CopyPrompt} from '../CopyPrompt';
import {consoleCall,getBillingRead,getProposal,getTimeline,refusalData,rejectProposal,type BillingStatus,type Proposal} from '../api';
import {getChangePlan,getPendingChanges} from '../contracts/v015Client';
import type {ChangePlan,PendingChanges,PositionWithValue,ChangedPosition} from '../contracts/v015';
import {SignCeremony} from '../components/SignCeremony';
import {ProposerApprove} from '../wizard/ProposerApprove';
import {safeQueueUrl,chainKeyForId} from '../wizard/safeApp';
import {CheckoutHost,checkoutScope,removePackagesNow,stageCheckoutIntent,type CheckoutProgress} from './checkoutHost';
import {checkoutArgs,checkoutComplete,checkoutDraftMatches,type CheckoutDraft,type CheckoutReview,type CheckoutReviewState} from './PendingChangesPanel';
import {chainName} from './ChainIcon';
import {confirmedIntent,dropHeld,heldRemovals,holdRemoval,type HeldRemoval} from './changesHold';
import {LOCAL_REASONS,OPENABLE_BLOCKS,PAID_UNAVAILABLE_REASON,PLAN_ACTIVATING_REASON,PLAN_PAYMENT_PROMPT,PLAN_WAIT_NOTE,REMOVE_NOW_REASON,confirmedIds,currentStep,draftItemLabel,flowStarted,OUTCOME_WORDS,packageRefusal,pendingFromDrafts,positionValue,proposalOutcome,refusalSentence,safeTimeline,signatureSettledWords,startBlocked,stepTag,stepWhat,trayPlan,traySummary,type ItemOutcome,type PlanGate,type TimelineLine,type TrayItem,type TrayPlan,type TrayStep,confirmFlag} from './changesModel';
import type {OwnerRoute,SafeScope} from './ownerNavigation';
import {TIER_NAME,TIER_RANK,tierOf} from './packagesModel';
import {paidAmount,planActivated,reconcilePayment,sameAddress,type PaymentCall} from './subscriptionPayment';
import {dayWords} from './BillingPage';
import type {PackageList} from './PackagesPanel';
import type {Navigate} from './ownerNavigationHost';
import {Card,Icon,Notice,PageHead} from './ui';
import {PlanIncluded,usePlanPerks} from './PlanIncluded';
/** The tray's heading; "Changes to approve" only while a step still asks the owner for something. */
export const NOTHING_TO_APPROVE_HEAD='Nothing to approve right now';
export function trayHead(steps:readonly Pick<TrayStep,'kind'|'state'>[],held:number):string {
 return !held&&steps.every(s=>s.kind==='wait'||s.state==='done')?NOTHING_TO_APPROVE_HEAD:'Changes to approve';
}
import './ui/pages-changes.css';

export const TRAY_RECHECK_MS=15_000;
export const CHANGES_ROUTE:OwnerRoute={page:'changes'};
/** The done page lists each change once: rows that read the same and ended the same are one row. */
export function doneRows<T extends {label:string;outcome:string;after?:string|null}>(rows:readonly T[]):T[]{
 const seen=new Set<string>();
 return rows.filter(r=>{const k=`${r.label}\u0000${r.outcome}\u0000${r.after??''}`;if(seen.has(k))return false;seen.add(k);return true;});
}
interface SafeRow {name:string;chain:string;safe:string;module:string}
const net=(n:string|null|undefined)=>n?chainName(n):'';
const FAILED='That didn’t go through. Nothing changed. Check again in a moment.';
/** A plan payment that already started on chain (approved in the wallet, or a payment being confirmed) can't be
 * discarded: what waits, and the one step that finishes it. A plan payment that hasn't started is discarded like any change. */
export const PLAN_STARTED_WORDS='Your plan payment has already started, so it stays here until it’s finished. Tell your agent: “Finish my plan payment.”';

// ------------------------------------------------------------- reads ----

export interface TrayRead {pending:PendingChanges;plan:TrayPlan;partial:boolean}
/**
 * The tray's contents and order from Orbit's reads. Without the contents read, the drafts each Safe already
 * has plus the pending mandate proposals; without the order read, the fixed order. Never sample data.
 */
export async function readTray(scopes:readonly SafeScope[],safes:readonly SafeRow[],proposals:readonly Proposal[]|null):Promise<TrayRead> {
 const [b7,b11]=await Promise.all([getPendingChanges(),getChangePlan().catch(()=>({available:false as const}))]);
 let pending:PendingChanges,labels:Record<string,string>={},saved:Record<string,string|null>={},partial=false,contents:TrayPlan['source']['contents']='pending_changes';
 const drafts:Record<string,CheckoutDraft>={};
 if(b7.available)pending=b7.data;
 else {
  contents='drafts';
  const read=await Promise.all(scopes.map(async s=>{
   const module=safes.find(r=>r.name===s.safe)?.module;if(!module)return null;
   const cs=checkoutScope(s,module);
   try{const d=await consoleCall<CheckoutDraft>('get_checkout_draft',checkoutArgs(cs));if(!checkoutDraftMatches(d,cs)){partial=true;return null;}return {safe:s.safe,network:s.chain,chainId:s.chainId,draft:d};}
   catch{partial=true;return null;}
  }));
  const found=read.filter((d):d is NonNullable<typeof d>=>!!d);
  for(const d of found)drafts[d.safe]=d.draft;
  saved=Object.fromEntries(found.map(d=>{const m=safes.find(r=>r.name===d.safe)!.module;let v:string|null=null;try{v=localStorage.getItem(`orbit.checkout.v1:${d.safe}:${d.chainId}:${d.draft.scope.expected_safe.toLowerCase()}:${m.toLowerCase()}`);}catch{/* no saved review */}return [d.safe,v&&v!=='preparing'?v:null];}));
  for(const d of found)for(const item of d.draft.items)labels[item.id]=draftItemLabel(item);
  if(!proposals)partial=true;
  pending=pendingFromDrafts(found,proposals??[]);
  pending={...pending,checkouts:pending.checkouts.map(c=>({...c,review_id:saved[c.safe]??null}))};
 }
 const plan:ChangePlan|null=b11.available?b11.data:null;
 const gate=plan?undefined:await planGate(pending,scopes,drafts);
 return {pending,plan:trayPlan(pending,plan,labels,contents,gate),partial};
}

/** Billing states in which the plan's tier is ACTIVE for installs ('activating' is not: installs are refused until collected). */
const ACTIVE_STATES=['current','due','granted'];
/** Right after a payment leaves the draft, billing reads 'unconfirmed' before 'activating'; both mean the plan is on its way, so paid installs wait. */
const PLAN_ARRIVING=['activating','unconfirmed'];
/**
 * The paid-plan gate for the fallback: the billing read (which tier is active) and the catalog's access_min_tier
 * for each package a staged item installs. Without the full drafts (the contents read gives kinds only), a package
 * item waits only while a plan payment is also pending. The gate applies only when a plan is actually being bought:
 * a payment is in the tray, or billing says the plan is on its way ('activating', or 'unconfirmed' just after
 * paying). Otherwise the backend's own refusal is shown in plain words (never an invented "Activating" state).
 */
export async function planGate(pending:PendingChanges,scopes:readonly SafeScope[],drafts:Record<string,CheckoutDraft>):Promise<PlanGate|undefined> {
 const paying=pending.checkouts.some(c=>c.items.some(i=>i.kind==='subscription'));
 const pkgItems=Object.values(drafts).flatMap(d=>d.items).filter(i=>i.intent.kind==='permission_root'&&(i.intent as {package_ids?:string[]}).package_ids?.length);
 const unknownPkgItems=!Object.keys(drafts).length?pending.checkouts.flatMap(c=>c.items.filter(i=>i.kind==='permission_root').map(i=>i.item_id)):[];
 if(!pkgItems.length&&!(paying&&unknownPkgItems.length))return undefined;
 const payer=scopes.find(s=>s.chain==='base')??scopes[0];
 // The catalog is slow to read; ask for it only once a plan is actually being bought.
 const billingRead=payer?getBillingRead(payer.safe).catch(()=>null):Promise.resolve(null);
 if(!paying&&!PLAN_ARRIVING.includes((await billingRead)?.state??''))return undefined;
 const [billing,catalog]=await Promise.all([
  billingRead,
  pkgItems.length?consoleCall<PackageList>('list_packages',{}).catch(()=>null):Promise.resolve(null),
 ]);
 const tier=billing&&ACTIVE_STATES.includes(billing.state)?tierOf(billing.plan.trim().toLowerCase()):null;
 const activeRank=billing?(tier?TIER_RANK[tier]:0):null;
 const itemNeeds:Record<string,number>={};
 for(const item of pkgItems){
  const ids=(item.intent as {package_ids:string[]}).package_ids;
  const needs=ids.map(id=>{const row=catalog?.packages?.find(r=>r.package_id===id);const t=row?tierOf(row.access_min_tier):null;return row?(t?TIER_RANK[t]:0):1;});
  itemNeeds[item.id]=Math.max(0,...needs);
 }
 if(paying)for(const id of unknownPkgItems)itemNeeds[id]=1;
 return {activeRank,itemNeeds};
}

// ------------------------------------------------ plan activation ----

/** What the confirmation screen says. Fields the reads didn't give are null and left out. */
export interface PlanConfirmation {tier:'basic'|'pro';network:string;amount:string|null;token:string|null;nextPaymentDue:string|null;
 /** The paid item left the draft (the tray and the Overview count drop with it). */
 cleared:boolean;
 /** The payer Safe and this payment's time, so the amount can be looked for again in Activity. */
 safe:string;lastPaymentAt:string}
/**
 * The Activity row for the payment can land after the plan is on. The amount is looked for again, only in this
 * payment's own Activity row (paidAmount), never a catalog price. Null while it still isn't there or unreadable.
 */
export async function recheckPlanAmount(ok:PlanConfirmation,timeline:()=>Promise<{entries:import('../api').TimelineEntry[]}>=()=>getTimeline()):Promise<PlanConfirmation|null> {
 const paid=await timeline().then(t=>paidAmount(t.entries??[],ok.safe,ok.tier,ok.lastPaymentAt),()=>null);
 return paid?{...ok,amount:paid.amount,token:paid.token}:null;
}
/**
 * One check while the tray waits for a plan payment. The tier is the paid item's own (the payer Safe's
 * draft); the answer is get_billing_status with refresh_index, the read "Check again" uses. Only a confirmed active
 * paid plan for this Safe and tier counts (planActivated); anything else, or any read failing, is null and the page
 * keeps waiting. Once confirmed, the paid item has done its job, so it leaves the draft: the same remove the tray's
 * own Remove makes, with nothing signed or sent.
 */
export async function confirmPlanActive(scope:SafeScope,module:string,call:PaymentCall=consoleCall,timeline:()=>Promise<{entries:import('../api').TimelineEntry[]}>=()=>getTimeline()):Promise<PlanConfirmation|null> {
 const cs=checkoutScope(scope,module);
 const draft=await call<CheckoutDraft>('get_checkout_draft',checkoutArgs(cs));
 if(!checkoutDraftMatches(draft,cs))return null;
 const subs=draft.items.filter(i=>i.intent.kind==='subscription');
 if(subs.length!==1)return null;
 const sub=subs[0],intent=sub.intent as Extract<CheckoutDraft['items'][number]['intent'],{kind:'subscription'}>;
 if(intent.payment?.payer?.safe!==scope.safe||!sameAddress(intent.payment.payer.safe_address,scope.address)||intent.payment.payer.chain_id!==scope.chainId)return null;
 const status=await reconcilePayment(scope,call) as BillingStatus;
 const on=planActivated(status,scope,intent.tier);
 if(!on)return null;
 const paid=await timeline().then(t=>paidAmount(t.entries??[],scope.safe,on.tier,on.lastPaymentAt),()=>null);
 let cleared=false;
 try{const next=await call<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(cs),expected_revision:draft.revision,change:{kind:'remove',item_id:sub.id}});cleared=checkoutDraftMatches(next,cs);}
 catch{/* the plan is on either way; the next visit clears it */}
 return {tier:on.tier,network:scope.chain,amount:paid?.amount??null,token:paid?.token??null,nextPaymentDue:on.nextPaymentDue,cleared,safe:scope.safe,lastPaymentAt:on.lastPaymentAt};
}

// --------------------------------------------------------- the chip ----

/** The top bar's "N Changes to approve" button. Nothing renders at zero. */
export function ChangesChip({count,onOpen}:{count:number;onOpen:()=>void}) {
 if(!(count>0))return null;
 return <button type="button" className="v-btn v-changes-chip" onClick={onOpen}><span className="v-dot-n" aria-hidden="true">{count}</span><span className="v-sr">{count} </span>{count===1?'Change':'Changes'} to approve</button>;
}
/** The change plan, for Overview's plan-wait item (#378): read again on `revision` and, while a plan payment waits, every
 * TRAY_RECHECK_MS like the tray, so the item goes as soon as the step does. Null when not read. Read only. */
export function usePlanWaitRead(revision:unknown):ChangePlan|null {
 const [plan,setPlan]=useState<ChangePlan|null>(null);
 const waiting=!!plan?.steps?.some(s=>s.kind==='wait'&&s.reason_code===PLAN_ACTIVATING_REASON&&s.state!=='done');
 useEffect(()=>{let alive=true;const read=()=>getChangePlan().then(r=>{if(alive)setPlan(r.available?r.data:null);},()=>{if(alive)setPlan(null);});
  void read();const t=waiting?setInterval(()=>void read(),TRAY_RECHECK_MS):null;
  return()=>{alive=false;if(t)clearInterval(t);};},[revision,waiting]);
 return plan;
}
/** The chip's count: the total from the contents read when it exists, else what the page already counts. */
export function usePendingTotal(fallback:number,revision:unknown):number {
 const [total,setTotal]=useState<number|null>(null);
 useEffect(()=>{let alive=true;getPendingChanges().then(r=>{if(alive)setTotal(r.available&&typeof r.data?.total==='number'?r.data.total:null);},()=>{if(alive)setTotal(null);});return()=>{alive=false;};},[revision]);
 return total??fallback;
}

// ------------------------------------------------------ small pieces ----

function Timeline({lines}:{lines:TimelineLine[]}) {
 return <ol className="v-timeline">{lines.map((l,i)=><li key={i} className={l.state}><span className="v-tdot" aria-hidden="true"/><span>{l.text}{l.note&&<span className="v-tnote">{l.note}</span>}</span>{l.state==='now'&&<span className="v-sr"> (now)</span>}</li>)}</ol>;
}
function ItemRows({items,onRemove,busy}:{items:TrayItem[];onRemove?:(item:TrayItem)=>void;busy:boolean}) {
 if(!items.length)return null;
 const diff=items.some(i=>i.before!==null||i.after!==null);
 return <div className="v-tray-table-wrap"><table className="v-tray-table">
  {diff&&<thead><tr><th scope="col">Change</th><th scope="col" className="r">Now</th><th scope="col" className="r">After</th>{onRemove&&<th scope="col"><span className="v-sr">Remove</span></th>}</tr></thead>}
  <tbody>{items.map(it=><tr key={it.key}>
   <td>{it.label}</td>
   {diff&&<td className="r was v-num">{it.before??''}</td>}
   {diff&&<td className="r now v-num">{it.after??''}</td>}
   {onRemove&&<td className="r v-tray-x"><button type="button" className="v-icon-btn sm" disabled={busy} aria-label={`Remove ${it.label}`} title="Remove" onClick={()=>onRemove(it)}><Icon name="close"/></button></td>}
  </tr>)}</tbody>
 </table></div>;
}
/** The positions that still hold money, and the box that lets Start go ahead. */
/** Why a step is blocked, for the reasons the owner can act on. Anything else keeps the plain default. */
export const BLOCKED_WORDS:Record<string,string>={
 removal_needs_no_signature:'Nothing to sign here. Remove the package in its own step.',
 removal_needs_root_record:'Orbit can’t find the record of this wallet’s current permissions, so it can’t work out what to remove yet. Your agent can check why. Nothing was sent.',
 positions_hold_value:'Some positions here still hold money. Open this step to look at them and confirm.',
 positions_changed:'This update changes positions you already have. Open this step to look at the change and confirm.',
 root_changed:'Your wallet changed since these were saved. Open this step and prepare again.',
 review_must_be_replaced:'An earlier approval for this wallet is still open. Open it and start over with these changes to go ahead. Nothing was sent.',
 draft_invalid:'Your saved changes for this wallet couldn’t be read. Remove them and add them again. Nothing was sent.',
 package_update_required:'A package here needs an update from its publisher first. Your agent can check for it.',
 [PAID_UNAVAILABLE_REASON]:'Paid plans can’t be bought from this Orbit right now. Your current plan and Free keep working. Nothing was charged.',
 permissions_update_required:'Your wallet’s permissions need an update first. Your next permissions change brings it in.',
};
/** `remove:<safe>`: a removal with nothing to sign. Remove runs remove_package (no signature). */
function RemoveNowStep({scope,module,onDone}:{scope:SafeScope|null;module:string|null;onDone:()=>void}) {
 const [busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 if(!scope||!module)return <div className="v-step-body"><Notice tone="error">This wallet isn’t in your list just now. Nothing changed.</Notice></div>;
 const go=async()=>{
  setBusy(true);setError(null);
  try{await removePackagesNow(checkoutScope(scope,module));onDone();}
  catch(e){setError(refusalData(e)?.code==='package_in_root'?'This package still has positions on your wallet, so removing it needs your approval after all. Nothing changed. Its transaction step comes back here.':FAILED);onDone();}
  finally{setBusy(false);}
 };
 return <div className="v-step-body">
  <p className="v-small">Nothing on your {net(scope.chain)} wallet changes, so there’s nothing to sign. Your agent stops using it straight away.</p>
  <div className="v-step-actions"><button type="button" className="v-btn primary" disabled={busy} onClick={()=>void go()}>{busy?'Removing…':'Remove now'}</button></div>
  {error&&<Notice tone="error">{error}</Notice>}
 </div>;
}
export function HoldWarning({label,positions,checked,onToggle}:{label:string;positions:readonly PositionWithValue[];checked:boolean;onToggle:(on:boolean)=>void}) {
 return <div className="v-hold-warn" data-hold>
  <p><strong>{label} {positions.some(p=>p.value==='unknown')?'may still hold money':'still holds money'}.</strong> After this runs, your agent can’t exit these for you. You’d exit them from your wallet yourself.</p>
  <ul>{positions.map(p=><li key={`${p.safe}:${p.position_id}`}><span>{p.label}</span><span className="v-num">{positionValue(p.value,p.currency)}</span></li>)}</ul>
  <label className="v-ack"><input type="checkbox" checked={checked} onChange={e=>onToggle(e.target.checked)}/> I’ll handle these positions myself</label>
 </div>;
}
function ChangedWarning({changed,checked,onToggle}:{changed:readonly ChangedPosition[];checked:boolean;onToggle:(on:boolean)=>void}) {
 return <div className="v-hold-warn" data-changed>
  <p><strong>This update changes positions you already have.</strong></p>
  <ul>{changed.map(c=><li key={c.position_id}><span>{c.what}</span></li>)}</ul>
  <label className="v-ack"><input type="checkbox" checked={checked} onChange={e=>onToggle(e.target.checked)}/> I’ve read what changes</label>
 </div>;
}
function StepCard({step,n,state,children,showItems=true,onRemove,busy=false,warn}:{step:TrayStep;n:number;state:'todo'|'now'|'done';children?:ReactNode;showItems?:boolean;onRemove?:(i:TrayItem)=>void;busy?:boolean;warn?:ReactNode}) {
 return <section className={`v-card v-step ${state}`} data-step={step.kind} data-step-id={step.id} aria-labelledby={`step-${step.id}`} aria-current={state==='now'?'step':undefined}>
  <div className="v-step-head">
   <span className="v-step-n" aria-hidden="true">{state==='done'?<Icon name="check"/>:n}</span>
   <div className="v-step-what"><h2 id={`step-${step.id}`}>{step.title}</h2><p className="v-muted v-small">{stepWhat(step)}</p></div>
   <span className="v-tag">{state==='done'?'Done':stepTag(step.kind,step.reason)}</span>
  </div>
  {state!=='done'&&showItems&&<ItemRows items={step.items} onRemove={onRemove} busy={busy}/>}
  {warn}
  {children}
 </section>;
}

// ---------------------------------------------------------- the steps ----

function SignatureStep({ids,wcConfigured,onSettled}:{ids:string[];wcConfigured:boolean;onSettled:()=>void}) {
 const [rows,setRows]=useState<Record<string,Proposal|'failed'>>({});
 useEffect(()=>{let alive=true;for(const id of ids)getProposal(id).then(r=>{if(alive)setRows(o=>({...o,[id]:r.proposal}));},()=>{if(alive)setRows(o=>({...o,[id]:'failed'}));});return()=>{alive=false;};},[ids.join('|')]); // eslint-disable-line react-hooks/exhaustive-deps
 const settled=useRef(onSettled);settled.current=onSettled;
 const busyWas=useRef(false);
 const onBusy=useCallback((b:boolean)=>{if(busyWas.current&&!b)settled.current();busyWas.current=b;},[]);
 return <div className="v-step-body">{ids.map(id=>{const p=rows[id];
  if(p===undefined)return <p key={id} className="v-muted" role="status">Reading what you’re signing…</p>;
  if(p==='failed')return <Notice key={id} tone="error">What you’re signing couldn’t be read just now. Nothing changed. Check again in a moment.</Notice>;
  if(p.status!=='pending')return <p key={id} className="v-muted" role="status" data-outcome={proposalOutcome(p.status)}>{signatureSettledWords(p.status)}</p>;
  return <div key={id} className="v-sign"><SignCeremony proposal={p} wcConfigured={wcConfigured} onBusy={onBusy}/></div>;
 })}</div>;
}

function RegistrationStep({step,scope,onDone,onDownload}:{step:TrayStep;scope:SafeScope|null;onDone:()=>void;onDownload:()=>void}) {
 if(!scope)return <div className="v-step-body"><Notice tone="error">This wallet isn’t in your list just now. Nothing changed.</Notice></div>;
 return <div className="v-step-actions">
  <ProposerApprove safe={scope.safe} chain={scope.chain} chainId={scope.chainId} label="Connect your approval key and sign" className="v-btn primary lg" onDone={onDone}/>
  <button type="button" className="v-btn ghost" onClick={onDownload}>Download the transaction instead</button>
  <span className="v-sr">{net(step.network)}</span>
 </div>;
}

/** A host navigation the tray keeps on its own page (the host's "open Pending changes" after Prepare, its close). */
export function trayNavigation(navigate:Navigate,onStay:()=>void):Navigate {
 return (next,replace)=>{
  if(next.page==='changes'||next.page==='settings'&&(next.item==='pending-changes'||next.item==='catalog')){onStay();return;}
  navigate(next,replace);
 };
}

function SafeTxStep({step,scope,module,navigate,downloadOnly,onDownload,onDone}:{step:TrayStep;scope:SafeScope;module:string;navigate:Navigate;downloadOnly:boolean;onDownload:()=>void;onDone:()=>void}) {
 const cs=useMemo(()=>checkoutScope(scope,module),[scope.safe,scope.chainId,scope.address,module]); // eslint-disable-line react-hooks/exhaustive-deps
 const [progress,setProgress]=useState<CheckoutProgress|null>(null),[mount,setMount]=useState(0);
 const [ack,setAck]=useState(false),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const closed=useRef<string|null>(null);
 const remount=()=>{setProgress(null);setAck(false);setMount(n=>n+1);};
 const nav=useMemo(()=>trayNavigation(navigate,()=>{}),[navigate]);
 const review=progress?.review??null,proposal=progress?.proposal??null;
 const sent=proposal?.proposal_status==='submitted'||proposal?.proposal_status==='proposed';
 // Finishing needs nothing from the owner: once the host reports the change
 // complete (finalize ran), the tray closes the finished draft, the same call
 // the host's own "done" button makes, and moves on.
 useEffect(()=>{
  if(!progress?.complete||!review||closed.current===review.id)return;closed.current=review.id;
  consoleCall<{closed:boolean;draft:CheckoutDraft}>('close_checkout',{...checkoutArgs(cs),id:review.id}).then(r=>{if(r.closed===true&&checkoutDraftMatches(r.draft,cs))localStorage.removeItem(`orbit.checkout.v1:${cs.safe}:${cs.expected_chain_id}:${cs.expected_safe.toLowerCase()}:${cs.module.toLowerCase()}`);}).catch(()=>{}).finally(onDone);
 },[progress?.complete,review?.id]); // eslint-disable-line react-hooks/exhaustive-deps
 const refusal=progress?.prepareRefusal?packageRefusal({data:progress.prepareRefusal.data}):null;
 // At Prepare, values can move between staging and Prepare, so Orbit asks again here.
 const confirm=async()=>{
  const draft=progress?.draft;if(!draft||!refusal)return;
  setBusy(true);setError(null);
  try{
   let current=draft;
   for(const item of draft.items){
    if(item.intent.kind!=='permission_root')continue;
    const flag=confirmFlag(item.intent,refusal,cs.safe);
    if(!flag)continue;
    current=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(cs),expected_revision:current.revision,change:{kind:'replace',item_id:item.id,intent:{...item.intent,...flag}}});
    if(!checkoutDraftMatches(current,cs))throw new Error('unverified');
   }
   remount();
  }catch(e){const r=packageRefusal(e);setError(r?refusalSentence(r):FAILED);}
  finally{setBusy(false);}
 };
 // A new list is a new question: the owner confirms again what they are now shown.
 const refusalKey=refusal?JSON.stringify(confirmedIds(refusal,cs.safe)):'';
 useEffect(()=>{setAck(false);},[refusalKey]);
 const url=checkoutSafeQueue(scope);
 const lines=review?safeTimeline(step.network,progress?.state as never,{sent,refused:proposal?.proposal_status==='refused',complete:progress?.complete}):null;
 const needsRegistration=!!review&&proposal?.registration==='absent'&&!downloadOnly&&!sent;
 return <div className="v-step-body">
  {lines&&<Timeline lines={lines}/>}
  {sent&&url&&<p className="v-step-link"><a className="v-btn" href={url} target="_blank" rel="noopener noreferrer">Open in Safe app <Icon name="ext"/></a></p>}
  {refusal&&<div className="v-step-gate">
   {refusal.code==='positions_hold_value'?<HoldWarning label="This change" positions={refusal.positions} checked={ack} onToggle={setAck}/>:<ChangedWarning changed={refusal.changed} checked={ack} onToggle={setAck}/>}
   <div className="v-step-actions"><button type="button" className="v-btn" disabled={!ack||busy} onClick={()=>void confirm()}>{busy?'Saving…':'Confirm and continue'}</button></div>
  </div>}
  {error&&<Notice tone="error">{error}</Notice>}
  {needsRegistration&&<div className="v-step-sub">
   <p><strong>First time on {net(step.network)}:</strong> let Orbit send changes to your {net(step.network)} Safe app. It can’t approve or move anything itself.</p>
   <div className="v-step-actions"><ProposerApprove safe={scope.safe} chain={scope.chain} chainId={scope.chainId} label="Connect your approval key and sign" className="v-btn" onDone={remount}/><button type="button" className="v-btn ghost" onClick={onDownload}>Download the transaction instead</button></div>
  </div>}
  <div className="v-step-host"><CheckoutHost key={`${cs.safe}:${cs.expected_chain_id}:${mount}`} scope={cs} ownerScope={scope} navigate={nav} returnTo={{page:'rules',section:'onchain',scope}} onProgress={setProgress} embedded/></div>
  {review&&!progress?.complete&&<p className="v-muted v-small">You can leave this page. Progress stays here and in Needs you.</p>}
 </div>;
}
const checkoutSafeQueue=(scope:SafeScope)=>safeQueueUrl(chainKeyForId(scope.chainId),scope.address);

// ----------------------------------------------------------- the page ----

export interface ChangesPageProps {
 scopes:readonly SafeScope[];safes:readonly SafeRow[];
 /** The mandate proposals the page already polls (`/api/pending`); null while unread. Used only when the contents read is missing. */
 proposals:readonly Proposal[]|null;
 navigate:Navigate;wcConfigured?:boolean;
 /** Stage a held removal once confirmed. Defaults to the exact checkout staging. */
 stage?:(scope:SafeScope,intent:import('./PendingChangesPanel').CheckoutIntent)=>Promise<void>;
 /** Test seam: the reads. */
 read?:typeof readTray;
}
export function ChangesPage({scopes,safes,proposals,navigate,wcConfigured=false,stage,read=readTray}:ChangesPageProps) {
 const [tray,setTray]=useState<TrayRead|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 const [started,setStarted]=useState<boolean|null>(null),[chosen,setChosen]=useState<string|null>(null);
 const [held,setHeld]=useState<HeldRemoval[]>(()=>heldRemovals()),[acked,setAcked]=useState<Set<string>>(new Set());
 const [busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[discarding,setDiscarding]=useState(false);
 const [skipped,setSkipped]=useState<Set<string>>(new Set());
 const [keptNote,setKeptNote]=useState(false);
 // The newest read was partial (the page may still show the last full one): keep saying the list may be incomplete.
 const [latestPartial,setLatestPartial]=useState(false);
 const [applied,setApplied]=useState<(TrayItem&{outcome:ItemOutcome})[]|null>(null);
 // Evidence for the done page: Safes whose change the checkout itself confirmed complete (finalized).
 const confirmedSafes=useRef(new Set<string>()),resolving=useRef(false),startedNow=useRef<boolean|null>(null);
 // The draft digests each Safe showed during this flow: a review frozen from one of them is this flow's change.
 const seenDigests=useRef(new Map<string,Set<string>>());
 // The reviews each Safe showed during this flow. Orbit closes a finished review itself (its latest then
 // reads empty), so the done page asks for these by id before it ever says it can't tell.
 const seenReviews=useRef(new Map<string,Set<string>>());
 startedNow.current=started;
 const reload=useCallback(()=>setTick(t=>t+1),[]);
 const key=scopes.map(s=>`${s.safe}:${s.chainId}`).join('|');
 useEffect(()=>{
  let alive=true;setFailed(false);
  // Once started, a partial read shows nothing new: steps that drop out of it may simply not have been read.
  read(scopes,safes,proposals).then(r=>{if(!alive)return;setLatestPartial(r.partial);setTray(prev=>startedNow.current&&r.partial&&prev?prev:r);setStarted(s=>s??flowStarted(r.plan,r.pending));},()=>{if(alive)setFailed(true);});
  return()=>{alive=false;};
 },[tick,key,proposals]); // eslint-disable-line react-hooks/exhaustive-deps
 // Signatures and Safe approvals happen elsewhere (a wallet, the Safe app); the tray re-reads by itself.
 const steps=useMemo(()=>(tray?.plan.steps??[]).filter(s=>!(s.kind==='registration'&&s.network&&skipped.has(s.network))),[tray,skipped]);
 // A refused plan payment is re-read too, started or not: a new attempt or a paid plan replaces the words by itself.
 const planRefused=steps.some(s=>s.kind==='wait'&&s.reason===PAID_UNAVAILABLE_REASON);
 useEffect(()=>{if(!started&&!planRefused)return;const t=setInterval(reload,TRAY_RECHECK_MS);return()=>clearInterval(t);},[started,planRefused,reload]);
 const scopeOf=(safe:string|null)=>scopes.find(s=>s.safe===safe)??null;
 const moduleOf=(safe:string|null)=>safes.find(r=>r.name===safe)?.module??null;
 const allItems=steps.flatMap(s=>s.items.map(i=>({...i,label:s.network?`${i.label} · ${net(s.network)}`:i.label})));
 // While the tray waits for a plan payment (the current step, or one the plan already calls done), billing
 // is read again by itself on the tray's own cadence, started or not. Success only on a confirmed active paid plan.
 const [planOk,setPlanOk]=useState<PlanConfirmation|null>(null);
 const planWait=useMemo(()=>{const cur=currentStep(steps,chosen);return steps.find(s=>s.kind==='wait'&&(s.reason===PLAN_ACTIVATING_REASON&&(s.state==='done'||s.id===cur?.id)||s.reason===PAID_UNAVAILABLE_REASON))??null;},[steps,chosen]);
 // The draft items of a plan payment that has started (the plan's wait is active before Start: approved on chain,
 // or a payment being confirmed). Discard keeps them and says why; every other item, a not-yet-started plan included, goes.
 const startedPayment=useMemo(()=>new Set(steps.filter(s=>s.kind==='wait'&&s.reason===PLAN_ACTIVATING_REASON&&s.state==='active')
  .flatMap(s=>s.items.map(i=>i.itemId)).filter((x):x is string=>!!x)),[steps]);
 const planScope=planWait?scopeOf(planWait.safe)??scopes.find(s=>s.chain==='base')??null:null,planModule=planScope?moduleOf(planScope.safe):null;
 const planChecking=useRef(false);
 useEffect(()=>{
  if(!planScope||!planModule||planOk)return;
  let alive=true;
  const check=()=>{
   if(planChecking.current)return;planChecking.current=true;
   confirmPlanActive(planScope,planModule).then(r=>{if(alive&&r){setPlanOk(r);reload();}},()=>{/* unreadable: keep waiting */}).finally(()=>{planChecking.current=false;});
  };
  check();
  const t=setInterval(check,TRAY_RECHECK_MS);
  return()=>{alive=false;clearInterval(t);};
 },[planScope?.safe,planScope?.chainId,planScope?.address,planModule,planOk]); // eslint-disable-line react-hooks/exhaustive-deps
 // The confirmation is up but Activity had no row for the payment yet: look again on the same cadence.
 const planAmountWanted=!!planOk&&!planOk.amount;
 useEffect(()=>{
  if(!planAmountWanted||!planOk)return;
  let alive=true;const ok=planOk;
  const t=setInterval(()=>{recheckPlanAmount(ok).then(r=>{if(alive&&r)setPlanOk(cur=>cur&&cur.safe===r.safe&&cur.lastPaymentAt===r.lastPaymentAt?r:cur);},()=>{});},TRAY_RECHECK_MS);
  return()=>{alive=false;clearInterval(t);};
 },[planAmountWanted,planOk?.safe,planOk?.lastPaymentAt]); // eslint-disable-line react-hooks/exhaustive-deps
 // The plan's signed perks for the confirmation.
 const planPerks=usePlanPerks(planOk?.safe,planOk?.tier);
 // The done page: everything collected at Start has gone through.
 useEffect(()=>{if(started&&tray&&!tray.partial&&applied===null&&steps.length&&steps.every(s=>s.state==='done'))setApplied(allItems.map(i=>({...i,outcome:'applied' as const})));},[started,tray,steps]); // eslint-disable-line react-hooks/exhaustive-deps
 // What the owner is approving, kept as steps finish and drop out of the reads, for the done page.
 const startItems=useRef<TrayItem[]>([]);
 useEffect(()=>{if(!started)return;const known=new Set(startItems.current.map(i=>i.key));startItems.current=[...startItems.current,...allItems.filter(i=>!known.has(i.key))];
  for(const c of tray?.pending.checkouts??[]){const set=seenDigests.current.get(c.safe)??new Set<string>();set.add(c.digest.toLowerCase());seenDigests.current.set(c.safe,set);
   if(c.review_id){const ids=seenReviews.current.get(c.safe)??new Set<string>();ids.add(c.review_id);seenReviews.current.set(c.safe,ids);}}
 },[started,tray]); // eslint-disable-line react-hooks/exhaustive-deps
 // A Safe change this tab didn't see finish (a reload, another tab, chat) is read from Orbit: the
 // Safe's latest review, if frozen from a draft seen in this flow, counts only when its completion is confirmed.
 // `close:<safe>`: an earlier review ran and finished but isn't closed, and the newer changes wait
 // behind it. Closing needs no signature (the same close_checkout a finished review gets), so the page runs it
 // once, only for that Safe's latest review and only when Orbit confirms it complete, then reads the plan again.
 const closing=useRef(new Set<string>());
 useEffect(()=>{
  for(const step of tray?.plan.steps??[]){
   if(!step.id.startsWith('close:')||step.state!=='active'||!step.safe||closing.current.has(step.safe))continue;
   const safe=step.safe,scope=scopeOf(safe),module=moduleOf(safe);if(!scope||!module)continue;
   closing.current.add(safe);
   const cs=checkoutScope(scope,module);
   (async()=>{
    const r=await consoleCall<{review:CheckoutReview|null}>('get_checkout_review',{...checkoutArgs(cs),id:null});
    if(!r.review)return;
    const st=await consoleCall<CheckoutReviewState>('get_checkout_status',{...checkoutArgs(cs),id:r.review.id});
    if(!checkoutComplete(st,r.review))return;
    const c=await consoleCall<{closed:boolean;draft:CheckoutDraft}>('close_checkout',{...checkoutArgs(cs),id:r.review.id});
    if(c.closed===true&&checkoutDraftMatches(c.draft,cs))localStorage.removeItem(`orbit.checkout.v1:${cs.safe}:${cs.expected_chain_id}:${cs.expected_safe.toLowerCase()}:${cs.module.toLowerCase()}`);
   // Read the plan again only after it worked. A failure unmarks the Safe without reloading, so a lasting
   // error (Orbit refusing, network down) is retried once per normal plan read, never in a loop.
   })().then(reload,()=>{closing.current.delete(safe);});
  }
 },[tray]); // eslint-disable-line react-hooks/exhaustive-deps
 const safeFinished=async(safe:string):Promise<boolean>=>{
  if(confirmedSafes.current.has(safe))return true;
  const scope=scopeOf(safe),module=moduleOf(safe),seen=seenDigests.current.get(safe);
  if(!scope||!module||!seen?.size)return false;
  const cs=checkoutScope(scope,module);
  const complete=async(id:string|null):Promise<boolean>=>{
   const r=await consoleCall<{review:CheckoutReview|null}>('get_checkout_review',{...checkoutArgs(cs),id});
   if(!r.review||!seen.has(r.review.draft_digest.toLowerCase()))return false;
   const st=await consoleCall<CheckoutReviewState>('get_checkout_status',{...checkoutArgs(cs),id:r.review.id});
   return checkoutComplete(st,r.review);
  };
  try{if(await complete(null))return true;}catch{/* the reviews seen in this flow are asked next */}
  for(const id of seenReviews.current.get(safe)??[]){try{if(await complete(id))return true;}catch{/* next */}}
  return false;
 };
 // Steps leaving the read is not success: each item is called live only with evidence (the proposal says
 // approved or activated; the checkout confirmed completion). Everything else says plainly what happened.
 useEffect(()=>{
  if(!(started&&tray&&!tray.partial&&!steps.length&&!held.length&&startItems.current.length&&applied===null)||resolving.current)return;
  resolving.current=true;
  const statuses=new Map<string,Promise<ItemOutcome>>(),finished=new Map<string,Promise<boolean>>();
  const ofProposal=(id:string)=>{if(!statuses.has(id))statuses.set(id,getProposal(id).then(r=>proposalOutcome(r.proposal.status),()=>'unknown' as const));return statuses.get(id)!;};
  const ofSafe=(safe:string)=>{if(!finished.has(safe))finished.set(safe,safeFinished(safe));return finished.get(safe)!;};
  Promise.all(startItems.current.map(async i=>({...i,outcome:i.source==='mandate'?(i.proposalId?await ofProposal(i.proposalId):'unknown' as const):(i.safe&&await ofSafe(i.safe)?'applied' as const:'unknown' as const)})))
   .then(setApplied).finally(()=>{resolving.current=false;});
 },[started,tray,steps.length,held.length,applied]);

 const removeItem=async(item:TrayItem)=>{
  if(item.itemId&&startedPayment.has(item.itemId)){setKeptNote(true);return;}
  setBusy(true);setError(null);
  try{
   if(item.source==='mandate'){if(!item.proposalId)throw new Error('missing');const r=await rejectProposal(item.proposalId);if(r.rejected!==true)throw new Error(r.outcome);}
   else {
    const scope=scopeOf(item.safe??null),module=moduleOf(item.safe??null),draft=tray?.pending.checkouts.find(c=>c.safe===item.safe);
    if(!scope||!module||!draft||!item.itemId)throw new Error('missing');
    const cs=checkoutScope(scope,module);
    const next=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(cs),expected_revision:draft.revision,change:{kind:'remove',item_id:item.itemId}});
    if(!checkoutDraftMatches(next,cs))throw new Error('unverified');
   }
   reload();
  }catch(e){const r=packageRefusal(e);setError(r?refusalSentence(r):FAILED);}
  finally{setBusy(false);}
 };
 const discardAll=async()=>{
  setBusy(true);setError(null);
  try{
   for(const h of held)dropHeld(h.key);setHeld([]);
   for(const id of new Set(tray?.pending.mandate.map(m=>m.proposal_id)??[])){const r=await rejectProposal(id);if(r.rejected!==true)throw new Error(r.outcome);}
   for(const c of tray?.pending.checkouts??[]){
    const scope=scopeOf(c.safe),module=moduleOf(c.safe);if(!scope||!module)throw new Error('missing');
    const cs=checkoutScope(scope,module);let revision=c.revision;
    for(const it of c.items){if(startedPayment.has(it.item_id))continue;const next=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(cs),expected_revision:revision,change:{kind:'remove',item_id:it.item_id}});if(!checkoutDraftMatches(next,cs))throw new Error('unverified');revision=next.revision;}
   }
   setDiscarding(false);
   if(startedPayment.size)setKeptNote(true);
  }catch{setError(FAILED);}
  finally{setBusy(false);reload();}
 };
 const start=async()=>{
  setBusy(true);setError(null);
  try{
   // The held removals go into the draft only now, with the owner's confirmation on the intent.
   for(const h of held){
    try{
     if(stage)await stage(h.scope,confirmedIntent(h));
     else {const module=moduleOf(h.scope.safe);if(!module)throw new Error('missing');await stageCheckoutIntent(checkoutScope(h.scope,module),confirmedIntent(h));}
    }catch(e){
     // Refused again: more positions hold value now. Keep the new list, ask again, send nothing more.
     if(holdRemoval(h.scope,h.intent,e)){setHeld(heldRemovals());setAcked(a=>{const x=new Set(a);x.delete(h.key);return x;});}
     throw e;
    }
    dropHeld(h.key);
   }
   setHeld([]);setStarted(true);setChosen(null);reload();
  }catch(e){const r=packageRefusal(e);setError(r?refusalSentence(r):FAILED);}
  finally{setBusy(false);}
 };

 const resetFlow=()=>{setApplied(null);setStarted(false);startItems.current=[];confirmedSafes.current.clear();seenDigests.current.clear();seenReviews.current.clear();};
 // The plan payment went through. Other changes still waiting (a paid install) carry on here.
 if(planOk){
  const more=steps.some(s=>s.state!=='done'&&!(s.kind==='wait'&&s.reason===PLAN_ACTIVATING_REASON));
  const next=dayWords(planOk.nextPaymentDue),paid=planOk.amount&&planOk.token?`${planOk.amount} ${planOk.token}`:null;
  return <div className="v-tray v-narrow" data-tray="plan-ok">
   <div className="v-done-mark" aria-hidden="true"><Icon name="check"/></div>
   <PageHead title={`You’re on ${TIER_NAME[planOk.tier]}`} sub="Your payment went through and your plan is active."/>
   {(paid||next)&&<Card><ul className="v-tray-list">
    {paid&&<li data-plan-ok="paid">Paid <span className="v-num">{paid}</span> from your {net(planOk.network)} wallet</li>}
    {next&&<li data-plan-ok="next">Next payment <span className="v-num">{next}</span></li>}
   </ul></Card>}
   <PlanIncluded perks={planPerks} onAddPackages={()=>{setPlanOk(null);resetFlow();navigate({page:'packages',section:'browse'});}}/>
   <div>{more
    ?<button type="button" className="v-btn primary lg" onClick={()=>{setPlanOk(null);reload();}}>Continue</button>
    :<button type="button" className="v-btn primary lg" onClick={()=>{setPlanOk(null);resetFlow();navigate({page:'billing'});}}>Done</button>}</div>
  </div>;
 }
 if(applied)return <div className="v-tray v-narrow" data-tray="done">
  <div className="v-done-mark" aria-hidden="true"><Icon name="check"/></div>
  {applied.every(i=>i.outcome==='applied')
   ?<PageHead title="Your changes are live" sub="Everything below is now in force."/>
   :<PageHead title="Nothing left to approve here" sub="Here’s what happened to each change."/>}
  {!!applied.length&&<Card><ul className="v-tray-list">{doneRows(applied).map(i=><li key={i.key} data-outcome={i.outcome}>{i.label}{i.outcome==='applied'?i.after&&<span className="v-num"> {i.after}</span>:<span className="v-muted v-small"> {OUTCOME_WORDS[i.outcome]}</span>}</li>)}</ul></Card>}
  <div><button type="button" className="v-btn primary lg" onClick={()=>{resetFlow();navigate({page:'home'});}}>Back to overview</button></div>
 </div>;
 if(failed&&!tray)return <div className="v-tray v-narrow" data-tray="failed"><PageHead title="Changes to approve"/>
  <Notice tone="error" action={<button type="button" className="v-btn" onClick={reload}>Check again</button>}>Your changes couldn’t be read just now. Nothing changed.</Notice></div>;
 if(!tray)return <div className="v-tray v-narrow" data-tray="loading"><PageHead title="Changes to approve"/><p className="v-muted" role="status">Reading your changes…</p></div>;
 if(!steps.length&&!held.length)return <div className="v-tray v-narrow" data-tray="empty"><PageHead title="Changes to approve"/>
  {(tray.partial||latestPartial)&&<Notice>Some of your wallets couldn’t be read just now, so this list may be incomplete.</Notice>}
  <Card><p className="v-tray-empty">Nothing to approve. Changes you make in Rules, Packages and Billing collect here, so you approve them together.</p></Card></div>;

 const now=started?currentStep(steps,chosen):null;
 const n=steps.length;
 const at=now?steps.indexOf(now)+1:steps.filter(s=>s.state==='done').length;
 const holdsBlock=startBlocked(held,acked);
 const holdWarn=(step:TrayStep)=>!started&&held.filter(h=>step.kind==='safe_transaction'&&h.scope.safe===step.safe).map(h=><HoldWarning key={h.key} label="This package" positions={h.positions} checked={acked.has(h.key)} onToggle={on=>setAcked(a=>{const x=new Set(a);if(on)x.add(h.key);else x.delete(h.key);return x;})}/>);
 // A held removal on a Safe with nothing else pending still needs its card.
 const heldOnly=held.filter(h=>!steps.some(s=>s.kind==='safe_transaction'&&s.safe===h.scope.safe));
 const body=(step:TrayStep):ReactNode=>{
  if(step.kind==='signature')return <SignatureStep ids={[...new Set(step.items.map(i=>i.proposalId).filter((x):x is string=>!!x))]} wcConfigured={wcConfigured} onSettled={reload}/>;
  if(step.kind==='registration')return <RegistrationStep step={step} scope={scopeOf(step.safe)} onDone={reload} onDownload={()=>{if(step.network)setSkipped(s=>new Set(s).add(step.network!));setChosen(null);}}/>;
  if(step.reason===REMOVE_NOW_REASON)return <RemoveNowStep scope={scopeOf(step.safe)} module={moduleOf(step.safe)} onDone={reload}/>;
  if(step.kind==='wait')return <><div className="v-step-status" role="status"><span className="v-spin" aria-hidden="true"/>{LOCAL_REASONS.has(step.reason)?'Orbit is finishing this by itself. There’s nothing for you to do.':'Activating your plan. Your agent is paying and Orbit is waiting for the payment to be collected.'}</div>
   {step.reason===PLAN_ACTIVATING_REASON&&<><p className="v-step-note v-muted v-small">{PLAN_WAIT_NOTE}</p><div className="setup-prompts" data-plan-prompt><CopyPrompt text={PLAN_PAYMENT_PROMPT}/></div></>}</>;
  const scope=scopeOf(step.safe),module=moduleOf(step.safe);
  if(!scope||!module)return <div className="v-step-body"><Notice tone="error">This wallet isn’t in your list just now. Nothing changed.</Notice></div>;
  return <SafeTxStep step={step} scope={scope} module={module} navigate={navigate} downloadOnly={!!step.network&&skipped.has(step.network)} onDownload={()=>{if(step.network)setSkipped(s=>new Set(s).add(step.network!));}} onDone={()=>{if(step.safe)confirmedSafes.current.add(step.safe);reload();}}/>;
 };
 return <div className="v-tray v-narrow wide" data-tray={started?'flow':'review'}>
  {/* A tray where every step left only waits (e.g. Activating your plan) has nothing to approve. */}
  <PageHead title={trayHead(steps,held.length)} sub={started&&now?`Step ${at} of ${n}.`:traySummary(steps)}/>
  {(tray.partial||latestPartial)&&<Notice>Some of your wallets couldn’t be read just now, so this list may be incomplete.</Notice>}
  {error&&<Notice tone="error">{error}</Notice>}
  {keptNote&&<Notice>{PLAN_STARTED_WORDS}</Notice>}
  {steps.map((step,i)=>{
   const state=step.state==='done'?'done':now?.id===step.id?'now':'todo';
   const open=state==='now';
   return <StepCard key={step.id} step={step} n={i+1} state={state} onRemove={started?undefined:removeItem} busy={busy} warn={holdWarn(step)}>
    {open&&body(step)}
    {started&&state==='todo'&&step.state==='unknown'&&<p className="v-step-note v-muted v-small">Orbit can’t check this step yet. It keeps trying.</p>}
    {step.state==='blocked'&&state!=='done'&&(started||BLOCKED_WORDS[step.reason])&&<p className="v-step-note v-muted v-small">{BLOCKED_WORDS[step.reason]??'This step can’t go ahead yet.'}</p>}
    {started&&state==='todo'&&step.state==='pending'&&<p className="v-step-note v-muted v-small">Comes after the step above.</p>}
    {started&&state==='todo'&&(step.state==='active'&&(step.kind!=='wait'||step.reason===REMOVE_NOW_REASON)||step.state==='blocked'&&OPENABLE_BLOCKS.has(step.reason))&&<div className="v-step-actions"><button type="button" className="v-btn" onClick={()=>setChosen(step.id)}>Go to this step</button></div>}
   </StepCard>;
  })}
  {!started&&heldOnly.map(h=><section key={h.key} className="v-card v-step todo" data-step="held"><div className="v-step-head"><span className="v-step-n" aria-hidden="true">·</span><div className="v-step-what"><h2>Stop your agent using a package on {net(h.scope.chain)}</h2><p className="v-muted v-small">One transaction on your {net(h.scope.chain)} wallet, a Safe smart wallet that you control.</p></div><span className="v-tag">Transaction</span></div>
   <HoldWarning label="This package" positions={h.positions} checked={acked.has(h.key)} onToggle={on=>setAcked(a=>{const x=new Set(a);if(on)x.add(h.key);else x.delete(h.key);return x;})}/></section>)}
  {!started&&<div className="v-tray-actions">
   {discarding?<><span className="v-small">{startedPayment.size?'Discard the other changes here? Your plan payment has already started, so it stays.':'Discard every change here? Nothing has changed yet, so nothing is undone.'}</span><button type="button" className="v-btn" disabled={busy} onClick={()=>void discardAll()}>Discard all</button><button type="button" className="v-btn ghost" disabled={busy} onClick={()=>setDiscarding(false)}>Keep them</button></>
   :<><button type="button" className="v-btn primary lg" disabled={busy||holdsBlock} onClick={()=>void start()}>Start</button>{holdsBlock&&<span className="v-muted v-small">Confirm the positions above first.</span>}<button type="button" className="v-btn ghost" disabled={busy} onClick={()=>setDiscarding(true)}>Discard all</button></>}
  </div>}
 </div>;
}
