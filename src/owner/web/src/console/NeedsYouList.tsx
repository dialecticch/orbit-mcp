// Needs you: one list, from the server (reviews, signatures, notices) plus what the page reads from each Safe's
// setup status (a permissions update to approve, setup to finish). Reviews are approved or rejected here, in plain
// words; the record is behind "details".
import {useState} from 'react';
import {decideReview,resetLossLimit,hyperliquidNoticeSeen,hyperliquidResume,hyperliquidSelfTrading,type NeedItem} from '../api';
import {chainName} from './ChainIcon';
import {ReadableDetails} from './ReadableDetails';
import {reviewTiming} from './timelineModel';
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

export function ReviewActions({item,onDone,...look}:{item:NeedItem;onDone:()=>void}&Look) {
 const [busy,setBusy]=useState<'approve'|'reject'|null>(null),[error,setError]=useState<string|null>(null);
 const decide=(d:'approve'|'reject')=>{setBusy(d);setError(null);Promise.resolve().then(()=>decideReview(item.review!.id,d)).then(onDone,e=>setError(refusalLine(e,DECIDE_FAILED))).finally(()=>setBusy(null));};
 return <><div className={look.v15?'v-need-actions':'op-need-actions'}>
  <button type="button" className={cls(look,true)} disabled={!!busy} onClick={()=>decide('approve')}>{busy==='approve'?'Approving…':'Approve'}</button>
  <Sep look={look}/>
  <button type="button" className={cls(look)} disabled={!!busy} onClick={()=>decide('reject')}>{busy==='reject'?'Rejecting…':'Reject'}</button>
 </div>{error&&<Fail look={look} text={error}/>}</>;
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
export const OPEN_LABELS:Record<NeedItemOpenV015,string>={billing:'Open Billing',wallets:'Confirm approval keys',connections:'Open connections',protection:'Open protection',layout:'See the new layout',changes:'Review changes',hyperliquid:'Open Hyperliquid'};
/** Where a server item's button goes, `changes` included. */
export function openTarget(item:NeedItem):NeedItemOpenV015|null {const o=(item as {open?:unknown}).open;return typeof o==='string'&&o in OPEN_LABELS?o as NeedItemOpenV015:null;}

/** "details" only when there is a record to show. */
export function hasDetails(t:unknown):boolean {return t!=null&&(typeof t!=='object'||Object.keys(t as object).length>0);}

function ServerNeed({item,onOpenProposal,onOpenPage,onChanged}:{item:NeedItem;onOpenProposal:(id:string)=>void;onOpenPage:(a:NeedsYouAction)=>void;onChanged:()=>void}) {
 const [open,setOpen]=useState(false);
 const timing=reviewTiming(item),network=item.network?chainName(item.network):null;
 return <li className="op-need" data-need={item.id} data-kind={item.kind}>
  <div className="op-need-body">
   <strong>{item.title}{network&&<span className="op-tag">{network}</span>}</strong>
   {item.detail&&<span className="op-need-detail">{item.detail}</span>}
   {timing&&<span className="op-need-detail">{timing}</span>}
   {item.kind==='signature'&&item.sign_return&&<span className="op-need-detail" data-sign-return={item.sign_return.state}>{item.sign_return.state==='received'?'Signature received':'Waiting for your signature. It reaches Orbit by itself once you sign.'}</span>}
   {hasDetails(item.technical)&&<span className="op-need-detail"><button type="button" className="op-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>details</button></span>}
   {open&&<div className="op-tl-details"><ReadableDetails value={item.technical}/></div>}
  </div>
  <div className="op-need-side">
   {item.kind==='review'&&item.review&&<ReviewActions item={item} onDone={onChanged}/>}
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
 if(!server.length&&!page.length)return <p className="op-empty-line">Nothing needs you.</p>;
 return <ul className="op-needs">
  {server.map(item=><ServerNeed key={item.id} item={item} onOpenProposal={id=>onPage({kind:'proposal',id})} onOpenPage={onPage} onChanged={onChanged}/>)}
  {page.map(item=><li key={item.id} className="op-need" data-need={item.id}>
   <div className="op-need-body"><strong>{item.title}</strong>{item.detail&&<span className="op-need-detail">{item.detail}</span>}</div>
   {item.action&&<div className="op-need-side"><button type="button" className="op-link" onClick={()=>onPage(item.action!.to)}>{item.action.label}</button></div>}
  </li>)}
 </ul>;
}
