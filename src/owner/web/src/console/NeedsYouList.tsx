// Needs you: one list, from the server (reviews, signatures, notices) plus what the page reads from each Safe's
// setup status (a permissions update to approve, setup to finish). Reviews are approved or rejected here, in plain
// words; the record is behind "details".
import {useEffect,useState} from 'react';
import {OWNER_SIGNED_EVENT} from '../ownerSign';
import {dropHold,holdAnswer,holdSending,pastWaiting,startHold,useReviewHold,useWithHeld,checkReview,useReviewCheck} from './reviewHold';
import {lostAnswer} from '../transport';
import {decideReview,resetLossLimit,hyperliquidNoticeSeen,hyperliquidResume,hyperliquidSelfTrading,type NeedItem} from '../api';
import {chainName} from './ChainIcon';
import {ReadableDetails} from './ReadableDetails';
import {needTitle,reviewTiming} from './timelineModel';
import type {NeedsYouAction,NeedsYouItem} from './homeModel';
import type {NeedItemOpenV015} from '../contracts/v015';

export const DECIDE_FAILED='That didn’t go through. Nothing changed; check Activity, then try again.';
export const RESET_FAILED='Nothing changed. Orbit couldn’t restart it just now. Try again.';

/** What a refused review or restart shows. A cancelled wallet confirmation shows nothing new; a
 * signature Orbit refused (another wallet, an expired confirmation) shows Orbit's own words; anything
 * else keeps the fixed line. */
export function refusalLine(e:unknown,fixed:string):string|null {
 const err=e as {status?:number;body?:{code?:unknown;error?:unknown}}|null;
 if(err?.status!==403&&err?.status!==409)return fixed;
 if(err.body?.code==='owner_signature_required')return null;
 return typeof err.body?.error==='string'&&err.body.error.trim()?err.body.error:fixed;
}

/** The same actions as buttons, for the Overview card. `primary` marks the first item's main action. */
interface Look {v15?:boolean;primary?:boolean}
const cls=(look:Look,main=false)=>look.v15?`v-btn${main&&look.primary?' primary':''}`:'op-link';
const Sep=({look}:{look:Look})=>look.v15?null:<span aria-hidden="true">·</span>;
const Fail=({look,text}:{look:Look;text:string})=><p role="alert" className={look.v15?'v-need-error':'op-error-line'}>{text}</p>;

// After the owner approves a review (Docs Writer, wording for 0.1.19 c2, section 2).
export const REVIEW_SENDING='Approved. Orbit is sending it now.';
/** 200 `pending`: the node holds the send, unmined. */
export const REVIEW_SENT_UNCONFIRMED='Sent, not confirmed yet. Don’t approve it again; Activity shows its progress.';
/** `unknown_broadcast`, 422 `broadcast_unknown` or `unresolved`: whether it went out isn't known. */
export const REVIEW_OUTCOME_UNKNOWN='Not confirmed yet: it may or may not have gone out. Don’t approve it again; ask your agent to check.';
// {what} per refusal after the signature (Docs Writer, wording for 0.1.19 c2, section 2; codes from Orbit Dev:
// a price past the approved floor fails the re-simulation, so it is sim_failed too).
const STALE='your limits couldn’t be checked against your latest balances';
const REFUSED_WHAT:Record<string,string>={nav_stale_safe:STALE,nav_unread_safe:STALE,policy_denied:'it would go over one of your limits',
 sim_failed:'a check just before sending showed it wouldn’t go through'};
export const REVIEW_REVERTED='Orbit sent this after your approval, but the network turned it down, so nothing changed. If you still want it, ask your agent to prepare it again; this approval can’t be used a second time.';
/** Rarely, an action that read as dropped or failed still arrives later; this line stays while the page is open, so it sends the owner to Activity first. */
export const REVIEW_DROPPED='The network hasn’t taken this, so nothing has changed so far. Check Activity before you ask your agent to prepare it again; this approval can’t be used a second time.';
// An approval refused or failed with no code Orbit names (a network failure included): the send may have gone (Product).
export const APPROVE_UNCONFIRMED='Orbit couldn’t confirm what happened. Check Activity; don’t approve it again yet.';
/** Read again after that, and Orbit still lists it as waiting. */
export const APPROVE_STILL_WAITS='Orbit hasn’t sent this; it still waits for you. You can approve it again.';
// A refusal only on a wallet's reading while the review stays approvable (Docs Writer).
export const REVIEW_READING_RETRY='Not sent yet: your limits couldn’t be checked against your latest balances. Nothing was sent. You can approve it again; if it’s refused again, ask your agent.';
export const REVIEW_NOT_SENT='Orbit didn’t send this after your approval. Nothing was sent. If you still want it, ask your agent to prepare it again; this approval can’t be used a second time.';
// An approval of something Orbit had already dealt with (a second tab, a repeat): what became of it.
export const REVIEW_ALREADY_SENT='This already went out. Don’t approve it again; Activity shows its result.';
export const REVIEW_NOT_WAITING='This was no longer waiting for approval, so Orbit didn’t send it. If you still want it, ask your agent to prepare it again.';
/** `failed` alone doesn't say whether it went out: the network may have undone it. */
export const REVIEW_FAILED='This didn’t go through. Check Activity before you ask your agent to prepare it again; this approval can’t be used a second time.';
const NOT_SENT_CODE=/^(policy_denied$|sim_failed$|refused:)/;
export const reviewRefusedLine=(what:string)=>`Orbit didn’t send this after your approval: ${what}. Nothing was sent. If you still want it, ask your agent to prepare it again; this approval can’t be used a second time.`;

/** The refusal key Orbit names on a 422 (Orbit Dev, 0.1.19 c2: {approved:false,error,code,retry?,rule?}):
 * 'nav_stale_safe' / 'nav_unread_safe' for an old or unread balance reading (from `rule`, never shown), else `code`. */
export function refusalKey(body:{code?:unknown;rule?:unknown}|undefined):string {
 const code=typeof body?.code==='string'?body.code:'';
 const rule=typeof body?.rule==='string'?body.rule:'';
 if(code==='policy_denied'&&rule.endsWith('.nav_stale_safe'))return 'nav_stale_safe';
 if(code==='policy_denied'&&rule.endsWith('.nav_unread_safe'))return 'nav_unread_safe';
 return code;
}

/** What the card says once an approval's answer is in. Outcome unknown (a 422 `broadcast_unknown`, or a 200
 * whose result.status is 'unknown_broadcast'; a 200 'pending' is sent, not yet mined): the send may be on chain, so never "nothing changed,
 * try again", and no second try. A refusal Orbit names after the signature: what it was. Anything else as today. */
export function approveOutcome(r:{ok:true;body:unknown}|{ok:false;err:unknown}):{line:string|null;keep:boolean;done:boolean;ended?:boolean;/** Not known: read the list again before Approve comes back. */check?:boolean} {
 if(r.ok){
  const st=(r.body as {result?:{status?:unknown}}|null)?.result?.status;
  // The second: sent, and Hyperliquid hasn't confirmed the move yet.
  if(st==='pending'||st==='sent_waiting_for_hyperliquid')return {line:REVIEW_SENT_UNCONFIRMED,keep:true,done:false};
  if(st==='unknown_broadcast')return {line:REVIEW_OUTCOME_UNKNOWN,keep:true,done:false};
  if(st==='reverted')return {line:REVIEW_REVERTED,keep:true,done:false};
  if(st==='dropped')return {line:REVIEW_DROPPED,keep:true,done:false};
  return {line:null,keep:false,done:true};
 }
 const err=r.err as {status?:number;body?:{code?:unknown;rule?:unknown;review?:unknown}}|null;
 if(err?.status===422){
  const key=refusalKey(err.body);
  // The review as Orbit left it (Orbit Dev, 0.1.19 c2) decides whether Approve stays. 'pending': it can be
  // approved again, so Approve stays: the reading line for a reading refusal, today's line otherwise. 'unresolved': may land. 'failed': spent. 'executing': stranded, Orbit sweeps it back.
  const review=typeof err.body?.review==='string'?err.body.review:'';
  if(review==='pending'&&!lostAnswer(err))return {line:key==='nav_stale_safe'||key==='nav_unread_safe'?REVIEW_READING_RETRY:DECIDE_FAILED,keep:false,done:false};
  if(review==='unresolved')return {line:REVIEW_OUTCOME_UNKNOWN,keep:true,done:false};
  if(review==='executing')return {line:APPROVE_UNCONFIRMED,keep:false,done:false,ended:true};
  if(review==='failed')return {line:REFUSED_WHAT[key]?reviewRefusedLine(REFUSED_WHAT[key]):NOT_SENT_CODE.test(String(err.body?.code??''))?REVIEW_NOT_SENT:REVIEW_FAILED,keep:false,done:false,ended:true};
  if(review==='executed')return {line:REVIEW_ALREADY_SENT,keep:true,done:false};
  if(review==='broadcast_pending')return {line:REVIEW_SENT_UNCONFIRMED,keep:true,done:false};
  if(review==='dropped')return {line:REVIEW_DROPPED,keep:true,done:false};
  if(review==='expired'||review==='objected'||review==='rejected')return {line:REVIEW_NOT_WAITING,keep:false,done:false,ended:true};
  // A state this page doesn't know: it may have gone out.
  if(review&&review!=='pending')return {line:APPROVE_UNCONFIRMED,keep:false,done:false,check:true};
  if(key==='broadcast_unknown')return {line:REVIEW_OUTCOME_UNKNOWN,keep:true,done:false};
  // Orbit couldn't read the review: only these codes prove that nothing was sent.
  if(!review&&(err.body as {approved?:unknown}|undefined)?.approved===false&&!NOT_SENT_CODE.test(String(err.body?.code??'')))return {line:APPROVE_UNCONFIRMED,keep:false,done:false,check:true};
  if(REFUSED_WHAT[key])return {line:reviewRefusedLine(REFUSED_WHAT[key]),keep:false,done:false};
  // Orbit refused after the signature and says waiting won't change it: nothing was sent and this approval
  // is spent, so no "try again". A refusal that may pass on a retry keeps today's line.
  if((err.body as {retry?:unknown}|undefined)?.retry===false)return {line:REVIEW_NOT_SENT,keep:false,done:false};
 }
 if(lostAnswer(err))return {line:APPROVE_UNCONFIRMED,keep:false,done:false,check:true};
 const code=(err?.body as {code?:unknown}|undefined)?.code;
 if(typeof code!=='string'||!code){const l=refusalLine(r.err,APPROVE_UNCONFIRMED);return {line:l,keep:false,done:false,...(l===APPROVE_UNCONFIRMED?{check:true}:{})};}
 return {line:refusalLine(r.err,DECIDE_FAILED),keep:false,done:false};
}

export function ReviewActions({item,onDone,held=false,...look}:{item:NeedItem;onDone:()=>void;held?:boolean}&Look) {
 const id=item.review!.id;
 const h=useReviewHold(id),approving=h?.phase==='approving',check=useReviewCheck(id);
 const [busy,setBusy]=useState<'reject'|null>(null),[error,setError]=useState<string|null>(null);
 useEffect(()=>{
  if(!approving||typeof window==='undefined')return;
  const path=`/api/confirmations/${encodeURIComponent(id)}/approve`;
  const on=(ev:Event)=>{if((ev as CustomEvent<{path?:string}>).detail?.path===path)holdSending(id);};
  window.addEventListener(OWNER_SIGNED_EVENT,on);
  return ()=>window.removeEventListener(OWNER_SIGNED_EVENT,on);
 },[approving,id]);
 // The outcome goes to the hold, not this card's state: the server's list may drop the item while it is sending.
 const approve=()=>{setError(null);startHold(item);Promise.resolve().then(()=>decideReview(id,'approve')).then(body=>{
  const o=approveOutcome({ok:true,body});
  if(o.done){dropHold(id);onDone();}else holdAnswer(id,{phase:'said',line:o.line});
 },e=>{
  const o=approveOutcome({ok:false,err:e});
  holdAnswer(id,o.keep?{phase:'said',line:o.line}:{phase:'error',line:o.line,ended:o.ended});
  if(o.check)void checkReview(id,APPROVE_STILL_WAITS);
 });};
 const reject=()=>{setBusy('reject');setError(null);dropHold(id);Promise.resolve().then(()=>decideReview(id,'reject')).then(()=>onDone(),e=>setError(refusalLine(e,DECIDE_FAILED))).finally(()=>setBusy(null));};
 if(h?.phase==='said')return <p role="status" className={look.v15?'v-need-note':'op-need-detail'}>{h.line}</p>;
 const failed=(h?.phase==='error'?h.line:error)??(check?APPROVE_UNCONFIRMED:null);
 // Off the list as far as Orbit's own answer goes: nothing left to check.
 const again=check&&!(held&&check==='gone')&&<button type="button" className={cls(look)} disabled={check==='reading'} onClick={()=>void checkReview(id,APPROVE_STILL_WAITS)}>{check==='reading'?'Checking…':'Check again'}</button>;
 // Off the server's list, or refused after signing: only the line, nothing to press.
 if(failed&&(held||(h?.phase==='error'&&h.ended)))return <><Fail look={look} text={failed}/>{again&&<div className={look.v15?'v-need-actions':'op-need-actions'}>{again}</div>}</>;
 if(held&&!approving)return null;
 return <><div className={look.v15?'v-need-actions':'op-need-actions'}>
  {again||<button type="button" className={cls(look,true)} disabled={approving||!!busy||held} onClick={approve}>{approving?'Approving…':'Approve'}</button>}
  <Sep look={look}/>
  <button type="button" className={cls(look)} disabled={approving||!!busy||held} onClick={reject}>{busy==='reject'?'Rejecting…':'Reject'}</button>
 </div>{approving&&h?.sending&&<p role="status" className={look.v15?'v-need-note':'op-need-detail'}>{REVIEW_SENDING}</p>}{failed&&<Fail look={look} text={failed}/>}</>;
}

export function ResetAction({safe,onDone,...look}:{safe:string;onDone:()=>void}&Look) {
 const [busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 return <><button type="button" className={cls(look,true)} disabled={busy} onClick={()=>{setBusy(true);setError(null);Promise.resolve().then(()=>resetLossLimit(safe)).then(onDone,e=>setError(refusalLine(e,RESET_FAILED))).finally(()=>setBusy(false));}}>{busy?'Restarting…':'Restart now'}</button>{error&&<Fail look={look} text={error}/>}</>;
}

/** Orbit's Hyperliquid key on the first screen (owner, 18 Dec): the alert and the notice carry the same answers as the
 *  wallet's Hyperliquid settings, with the same calls and the same wallet confirmation, so nobody has to find them there.
 *  A stopped key without an alert keeps only its Open button: one click can't tell which kind of stop it is. */
export const HL_ORDERS='hyperliquid-orders:',HL_NOTICE='hyperliquid-notice:',HL_STOPPED='hyperliquid-stopped:';
export const HL_SELF_TRADING_LINE='Choose this if you trade this account yourself. Orbit then keeps using its key and shows such orders as a notice instead of stopping.';
export const HL_WRONG_KEY='That confirmation didn’t come from one of this wallet’s approval keys. Nothing changed. Switch to an approval key in your wallet app, then try again.';
export const HL_FAILED='Nothing changed. Orbit couldn’t do that just now. Try again.';
/** A cancelled wallet confirmation shows nothing new; a signature from another wallet says so; anything else the fixed line. */
export function hyperliquidRefusal(e:unknown):string|null {
 const code=(e as {body?:{code?:unknown}}|null)?.body?.code;
 if(code==='owner_signature_required')return null;
 return code==='owner_signature_invalid'?HL_WRONG_KEY:HL_FAILED;
}
export function hyperliquidKind(item:NeedItem):'orders'|'notice'|'stopped'|null {
 return item.id.startsWith(HL_ORDERS)?'orders':item.id.startsWith(HL_NOTICE)?'notice':item.id.startsWith(HL_STOPPED)?'stopped':null;
}
export function HyperliquidActions({item,onDone,...look}:{item:NeedItem;onDone:()=>void}&Look) {
 const [busy,setBusy]=useState<string|null>(null),[said,setSaid]=useState<string|null>(null),[error,setError]=useState<string|null>(null);
 const kind=hyperliquidKind(item),safe=item.open_safe;
 if(!safe||(kind!=='orders'&&kind!=='notice'))return null;
 const run=(which:string,call:()=>Promise<{sentence:string}>)=>{setBusy(which);setError(null);Promise.resolve().then(call).then(r=>{setSaid(r.sentence);onDone();},e=>setError(hyperliquidRefusal(e))).finally(()=>setBusy(null));};
 return <><div className={look.v15?'v-need-actions':'op-need-actions'} data-hl-actions={kind}>
  {kind==='orders'&&<>
   <button type="button" className={cls(look,true)} disabled={!!busy} onClick={()=>run('placed',()=>hyperliquidResume(safe))}>I placed these</button>
   <Sep look={look}/>
   <button type="button" className={cls(look)} disabled={!!busy} onClick={()=>run('self',()=>hyperliquidSelfTrading(safe,true))}>I also trade this account myself</button>
  </>}
  {kind==='notice'&&<button type="button" className={cls(look,true)} disabled={!!busy} onClick={()=>run('seen',()=>hyperliquidNoticeSeen(safe))}>Got it</button>}
 </div>
 {kind==='orders'&&!said&&<p className={look.v15?'v-need-note':'op-need-detail'}>{HL_SELF_TRADING_LINE}</p>}
 {said&&<p role="status" className={look.v15?'v-need-note':'op-need-detail'}>{said}</p>}
 {error&&<Fail look={look} text={error}/>}</>;
}

/** A change for the owner's Safe app: the file to import, and the app itself. */
export function BatchActions({batch,...look}:{batch:NonNullable<NeedItem['batch']>}&Look) {
 const download=()=>{const url=URL.createObjectURL(new Blob([JSON.stringify(batch.tx_builder_json,null,2)],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=batch.file_name;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);};
 const app=typeof batch.safe_app_url==='string'&&batch.safe_app_url.startsWith('https://')?batch.safe_app_url:null;
 return <div className={look.v15?'v-need-actions':'op-need-actions'}>
  <button type="button" className={cls(look,!app)} onClick={download}>Download the file</button>
  {app&&<><Sep look={look}/><a className={cls(look,true)} href={app} target="_blank" rel="noreferrer noopener">Open your Safe app</a></>}
 </div>;
}

/** `changes`: an unfinished set of changes to approve for one Safe. */
export const OPEN_LABELS:Record<NeedItemOpenV015,string>={billing:'Open Billing',wallets:'Confirm approval keys',connections:'Open connections',protection:'Open protection',layout:'See the new layout',changes:'Review changes',hyperliquid:'Open Hyperliquid',activity:'Open Activity'};
/** Where a server item's button goes, `changes` included. */
export function openTarget(item:NeedItem):NeedItemOpenV015|null {const o=(item as {open?:unknown}).open;return typeof o==='string'&&o in OPEN_LABELS?o as NeedItemOpenV015:null;}

/** "details" only when there is a record to show. */
export function hasDetails(t:unknown):boolean {return t!=null&&(typeof t!=='object'||Object.keys(t as object).length>0);}

function ServerNeed({item,held=false,onOpenProposal,onOpenPage,onChanged}:{item:NeedItem;held?:boolean;onOpenProposal:(id:string)=>void;onOpenPage:(a:NeedsYouAction)=>void;onChanged:()=>void}) {
 const [open,setOpen]=useState(false);
 const hold=useReviewHold(item.review?.id??''),timing=pastWaiting(hold,held)?null:reviewTiming(item),network=item.network?chainName(item.network):null;
 return <li className="op-need" data-need={item.id} data-kind={item.kind}>
  <div className="op-need-body">
   <strong>{needTitle(item)}{network&&<span className="op-tag">{network}</span>}</strong>
   {item.detail&&<span className="op-need-detail">{item.detail}</span>}
   {timing&&<span className="op-need-detail">{timing}</span>}
   {item.kind==='signature'&&item.sign_return&&<span className="op-need-detail" data-sign-return={item.sign_return.state}>{item.sign_return.state==='received'?'Signature received':'Waiting for your signature on the link your agent sent'}</span>}
   {hasDetails(item.technical)&&<span className="op-need-detail"><button type="button" className="op-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>details</button></span>}
   {open&&<div className="op-tl-details"><ReadableDetails value={item.technical}/></div>}
  </div>
  <div className="op-need-side">
   {item.kind==='review'&&item.review&&<ReviewActions item={item} held={held} onDone={onChanged}/>}
   {item.batch&&<BatchActions batch={item.batch}/>}
   {item.kind==='signature'&&item.proposal_id&&<button type="button" className="op-link" onClick={()=>onOpenProposal(item.proposal_id!)}>Review and sign</button>}
   {item.kind==='notice'&&item.reset_safe&&<ResetAction safe={item.reset_safe} onDone={onChanged}/>}
   <HyperliquidActions item={item} onDone={onChanged}/>
   {openTarget(item)&&<button type="button" className="op-link" onClick={()=>onOpenPage({kind:'open',to:openTarget(item)!,safe:item.open_safe??null})}>{OPEN_LABELS[openTarget(item)!]}</button>}
  </div>
 </li>;
}

export function NeedsYouList({server,page,onPage,onChanged}:{
 /** From /api/owner/needs-you (or Home's summary). */
 server:NeedItem[];
 /** From each Safe's setup status, read by the page. */
 page:NeedsYouItem[];
 onPage:(action:NeedsYouAction)=>void;
 onChanged:()=>void;
}) {
 const shown=useWithHeld(server);
 if(!shown.length&&!page.length)return <p className="op-empty-line">Nothing needs you.</p>;
 return <ul className="op-needs">
  {shown.map(({item,held})=><ServerNeed key={item.id} item={item} held={held} onOpenProposal={id=>onPage({kind:'proposal',id})} onOpenPage={onPage} onChanged={onChanged}/>)}
  {page.map(item=><li key={item.id} className="op-need" data-need={item.id}>
   <div className="op-need-body"><strong>{item.title}</strong>{item.detail&&<span className="op-need-detail">{item.detail}</span>}</div>
   {item.action&&<div className="op-need-side"><button type="button" className="op-link" onClick={()=>onPage(item.action!.to)}>{item.action.label}</button></div>}
  </li>)}
 </ul>;
}
