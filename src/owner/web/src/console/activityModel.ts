import {actionLabel,activityMetadata,type ActivityMetadata} from './ActivityEntry';
import type {ExecutionRow,OperationRow,EventsList} from '../api';
export const activityTabs=[['actions','Agent actions'],['operations','Transfers and setup'],['subscription_payments','Payments'],['safe_events','Wallet changes'],['mandate_events','Mandate changes']] as const;
/** Row status pills come from a fixed map; anything else shows no pill and keeps its raw status in the technical details. */
export type StatusPill='Sent'|'Confirmed'|'Failed'|'Pending';
export function statusPill(status:string|undefined|null):StatusPill|null {
 const s=(status??'').toLowerCase();
 if(['success','done','confirmed','executed','observed','active','approval_confirmed','observed_active'].includes(s))return 'Confirmed';
 if(['failed','reverted','dropped','refused','never_broadcast','rejected','cancelled'].includes(s))return 'Failed';
 if(['send_unconfirmed','submitted','sent','proposed','broadcast'].includes(s))return 'Sent';
 if(['pending','ready','waiting','prepared','queued','review','not_dispatched','stop_pending'].includes(s))return 'Pending';
 return null;
}
export type ActivityCategory=typeof activityTabs[number][0];
export interface HistoryItem {id:string;time:number;/** A chain change no Orbit action in the list made: the owner should look. */flagged?:boolean;category:ActivityCategory;label:string;status?:string;context:string;hash?:string|null;activity?:ActivityMetadata;execution?:ExecutionRow;operation?:OperationRow;event?:EventsList['events'][number]}
function category(row:object,fallback:ActivityCategory):ActivityCategory {
 const c=activityMetadata(row)?.category;
 return activityTabs.some(([id])=>id===c)?c as ActivityCategory:fallback;
}
export function historyItems(executions:ExecutionRow[],operations:OperationRow[],events:EventsList['events']) {
 const ids=new Set(executions.map(x=>x.idempotency_key));
 const items:HistoryItem[]=executions.map(x=>({id:`execution:${x.idempotency_key}`,time:x.ts_unix,category:category(x,'actions'),label:actionLabel(activityMetadata(x)?.kind,activityMetadata(x)?.label),status:x.status,context:`${x.safe} · ${x.initiator}`,hash:x.tx_hash,activity:activityMetadata(x),execution:x}));
 items.push(...operations.filter(o=>!ids.has(o.id)).map(o=>({id:`operation:${o.id}`,time:o.updated_unix,category:category(o,'actions'),label:actionLabel(activityMetadata(o)?.kind??o.kind,activityMetadata(o)?.label),status:o.disposition??o.status,context:o.machine,hash:o.tx_hash,activity:activityMetadata(o),operation:o})));
 // A position-change event is left out only when an Orbit action in the list made its transaction (it is that
 // action's echo). One Orbit didn't make, or with no transaction, stays, said plainly and flagged: nothing on chain vanishes.
 const ours=new Set([...executions.map(x=>x.tx_hash),...operations.map(o=>o.tx_hash)].filter((h):h is string=>typeof h==='string'&&!!h).map(h=>h.toLowerCase()));
 const echo=(e:EventsList['events'][number])=>e.kind==='PositionManaged'&&typeof e.tx_hash==='string'&&ours.has(e.tx_hash.toLowerCase());
 items.push(...events.filter(e=>!echo(e)).map(e=>{const unmatched=e.kind==='PositionManaged';return {id:`event:${(e as {id?:string}).id??`${e.tx_hash}:${e.block}:${e.kind}:${JSON.stringify(e.payload)}`}`,time:e.ts??0,category:category(e,'safe_events'),label:unmatched?'A position changed with no matching Orbit action':actionLabel(activityMetadata(e)?.kind??e.kind,activityMetadata(e)?.label),...(unmatched?{flagged:true}:{}),context:`${e.initiator} · Block ${e.block}`,hash:e.tx_hash,activity:activityMetadata(e),event:e};}));
 return [...new Map(items.map(x=>[x.id,x])).values()].sort((a,b)=>b.time-a.time||a.id.localeCompare(b.id));
}
export function mergeHistoryRows<T>(current:T[],next:T[],id:(row:T)=>string):T[]{return [...new Map([...current,...next].map(row=>[id(row),row])).values()];}
