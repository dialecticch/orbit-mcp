// What Overview and Activity share for activity lines: the status pill, the Safe a line belongs to, and the details drawer.
import {useState} from 'react';
import type {TimelineEntry} from '../api';
import {chainName} from './ChainIcon';
import {Drawer,StatusPill} from './ui';
import {activityStatus,doneBy} from './overviewModel';
import {clock,dayLabel,transactionLink,type TimelineLine} from './timelineModel';

/** The owner's names for their Safes: their own name, else "<network> Safe". */
export interface SafeNames {rows:readonly {name:string;display_name?:string|null;chain:string}[]}
export function safeLabel(entry:TimelineEntry,names?:SafeNames):string {
 const safe=(entry.technical as {safe?:unknown}|null|undefined)?.safe;
 const row=typeof safe==='string'?names?.rows.find(r=>r.name===safe):undefined;
 if(row){
  const own=row.display_name?.trim();
  if(own)return own;
  const shared=(names?.rows.filter(r=>r.chain===row.chain).length??0)>1;
  return shared?`${chainName(row.chain)} wallet · ${row.name}`:`${chainName(row.chain)} wallet`;
 }
 if(entry.network)return `${chainName(entry.network)} wallet`;
 return 'All chains';
}

export function ActivityPill({entry}:{entry:TimelineEntry}) {
 const s=activityStatus(entry);
 return <StatusPill status={s.status}>{s.label}</StatusPill>;
}

/** The reason line, unless it only repeats the status. */
export function why(entry:TimelineEntry):string|null {
 const line=entry.line?.trim();
 if(!line||/^(Done|Info|Payment|Waiting for you|In progress|Didn’t go through)$/i.test(line))return null;
 return line;
}

/** One line's details: when, which Safe, who did it, and the transaction. */
/**
 * A review the owner decides opens its review. A Safe change waiting in Activity (`checkout:` ids) is
 * approved in the Safe app from Changes to approve, never with a review button here.
 */
export function reviewable(entry:TimelineEntry):boolean {
 return !!entry.review_id&&!entry.id.startsWith('checkout:');
}

/** A line's details, opened in place on Activity: the reason, the facts, and what can be done with it. */
export function ActivityDetails({entry,names,onReview,onClear}:{entry:TimelineEntry&Partial<Pick<TimelineLine,'count'|'clearIds'>>;names?:SafeNames;
 onReview?:()=>void;onClear?:(ids:string[])=>Promise<void>}) {
 const link=transactionLink(entry.technical),by=doneBy(entry),reason=why(entry);
 const [busy,setBusy]=useState(false),[failed,setFailed]=useState(false),[cleared,setCleared]=useState(false);
 const clearIds=entry.clearIds??(entry.dismiss_id?[entry.dismiss_id]:[]);
 const canClear=!!onClear&&clearIds.length>0&&!cleared;
 return <div className="v-adetails" data-activity-details>
  {reason&&<p>{reason}</p>}
  <dl className="v-facts">
   {(entry.count??1)>1&&<div><dt>How often</dt><dd>{entry.count} times that day</dd></div>}
   <div><dt>Wallet</dt><dd>{safeLabel(entry,names)}</dd></div>
   {by&&<div><dt>Done by</dt><dd>{by}</dd></div>}
  </dl>
  {canClear&&<p className="v-muted">This didn’t go through and can’t run again. Clear it so it no longer counts as unfinished; it stays in your history.</p>}
  {(reviewable(entry)&&onReview||link||canClear)&&<div className="v-do">
   {reviewable(entry)&&onReview&&<button type="button" className="v-btn primary" onClick={onReview}>Review</button>}
   {canClear&&<button type="button" className="v-btn" disabled={busy} onClick={()=>{setBusy(true);setFailed(false);onClear!(clearIds).then(()=>setCleared(true),()=>setFailed(true)).finally(()=>setBusy(false));}}>{busy?'Clearing…':clearIds.length>1?`Clear these ${clearIds.length}`:'Clear'}</button>}
   {link&&<a className="v-btn" href={link} target="_blank" rel="noreferrer noopener">View on block explorer<span className="v-sr"> (opens in a new tab)</span></a>}
  </div>}
  {failed&&<p role="alert" className="v-need-error">Nothing changed. Try again.</p>}
 </div>;
}

export function ActivityDrawer({entry,names,onClose,onReview,onClear}:{entry:TimelineEntry&Partial<Pick<TimelineLine,'count'|'clearIds'>>;names?:SafeNames;onClose:()=>void;
 /** A review waiting for the owner opens where it is decided. */
 onReview?:()=>void;
 /** A failed attempt that can't run again can be cleared; it stays in the history. */
 onClear?:(ids:string[])=>Promise<void>}) {
 const link=transactionLink(entry.technical),by=doneBy(entry),reason=why(entry);
 const [busy,setBusy]=useState(false),[failed,setFailed]=useState(false),[cleared,setCleared]=useState(false);
 const clearIds=entry.clearIds??(entry.dismiss_id?[entry.dismiss_id]:[]);
 const when=`${dayLabel(entry.time,Date.now())}, ${clock(entry.time)}`;
 return <Drawer title={entry.title} onClose={onClose} footer={<>
  {reviewable(entry)&&onReview&&<button type="button" className="v-btn primary" onClick={onReview}>Review</button>}
  <button type="button" className="v-btn" onClick={onClose}>Close</button>
 </>}>
  <div className="v-drawer-status" data-activity-status><ActivityPill entry={entry}/></div>
  {reason&&<p>{reason}</p>}
  <dl className="v-rows">
   <div className="v-row"><dt>When</dt><dd>{when}</dd></div>
   {(entry.count??1)>1&&<div className="v-row"><dt>How often</dt><dd>{entry.count} times that day</dd></div>}
   <div className="v-row"><dt>Wallet</dt><dd>{safeLabel(entry,names)}</dd></div>
   {by&&<div className="v-row"><dt>Done by</dt><dd>{by}</dd></div>}
   {link&&<div className="v-row"><dt>Transaction</dt><dd><a className="v-link" href={link} target="_blank" rel="noreferrer noopener">View on block explorer<span className="v-sr"> (opens in a new tab)</span></a></dd></div>}
  </dl>
  {onClear&&clearIds.length>0&&!cleared&&<div className="v-drawer-note">
   <p>This didn’t go through and can’t run again. Clear it so it no longer counts as unfinished; it stays in your history.</p>
   <button type="button" className="v-btn" disabled={busy} onClick={()=>{setBusy(true);setFailed(false);onClear(clearIds).then(()=>setCleared(true),()=>setFailed(true)).finally(()=>setBusy(false));}}>{busy?'Clearing…':clearIds.length>1?`Clear these ${clearIds.length}`:'Clear'}</button>
   {failed&&<p role="alert" className="v-need-error">Nothing changed. Try again.</p>}
  </div>}
 </Drawer>;
}
