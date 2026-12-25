// A review the owner approved on this page stays on the list, with its line, after the server's list stops
// showing it: Orbit takes a review off the list as soon as it starts sending, which can be long before the
// approval answers (an unconfirmed send answers after about two minutes). Without this the card and its line
// would go at the next list read. Held for this page's life; a settled success drops it.
import {useSyncExternalStore} from 'react';
import {getNeedsYou,type NeedItem} from '../api';

export type ReviewHold={item:NeedItem;phase:'approving'|'said'|'error';line:string|null;ended:boolean;sending:boolean};
const holds=new Map<string,ReviewHold>();
const subs=new Set<()=>void>();
let version=0;
const emit=()=>{version++;subs.forEach(f=>f());};
const subscribe=(f:()=>void)=>{subs.add(f);return ()=>{subs.delete(f);};};
const snap=()=>version;

/** The owner pressed Approve: hold the item until the answer says it is settled. */
export function startHold(item:NeedItem){holds.set(item.review!.id,{item,phase:'approving',line:null,ended:false,sending:false});emit();}
/** The owner signed this approval. */
export function holdSending(id:string){const h=holds.get(id);if(h&&h.phase==='approving'&&!h.sending){holds.set(id,{...h,sending:true});emit();}}
/** The approval answered with something to say: keep the item with that line. */
export function holdAnswer(id:string,a:{phase:'said'|'error';line:string|null;ended?:boolean}){const h=holds.get(id);if(h){holds.set(id,{...h,phase:a.phase,line:a.line,ended:!!a.ended,sending:false});emit();}}
export function dropHold(id:string){if(holds.delete(id))emit();}

/** After an approval whose outcome isn't known, Approve stays away until Orbit has said again that the action still waits.
 *  `reading`: being asked; `failed`: the read failed; `gone`: Orbit answered and doesn't list it. Rejecting is never held back. */
export type ReviewCheck='reading'|'failed'|'gone';
const checks=new Map<string,ReviewCheck>();
/** Reads the waiting list again. It approves nothing; still waiting gives Approve back, with `line`. */
export function checkReview(id:string,line:string):Promise<void>{
 if(checks.get(id)==='reading')return Promise.resolve();
 checks.set(id,'reading');emit();
 return Promise.resolve().then(getNeedsYou).then(r=>{
  if(!r.items.some(i=>i.review?.id===id)){checks.set(id,'gone');emit();return;}
  checks.delete(id);const h=holds.get(id);if(h)holds.set(id,{...h,phase:'error',line,ended:false,sending:false});emit();
 }).catch(()=>{checks.set(id,'failed');emit();});
}
export function useReviewCheck(id:string):ReviewCheck|undefined{useSyncExternalStore(subscribe,snap,snap);return checks.get(id);}
/** Tests only. */
export function clearReviewHolds(){holds.clear();checks.clear();emit();}

export function useReviewHold(id:string):ReviewHold|undefined{useSyncExternalStore(subscribe,snap,snap);return holds.get(id);}
/** The held reviews the server no longer lists. */
export function useHeldOutside(server:NeedItem[]):ReviewHold[]{useSyncExternalStore(subscribe,snap,snap);const ids=new Set(server.map(i=>i.id));return [...holds.values()].filter(h=>!ids.has(h.item.id));}
/** How many held reviews the server no longer lists: the Overview keeps its card for them. */
export function useHeldCount(server:NeedItem[]):number{return useHeldOutside(server).length;}
/** The review no longer waits for the owner: signed and sending, answered, refused for good, or off Orbit's list.
 *  Its "Waits for you until …" is then untrue. */
export function pastWaiting(h:ReviewHold|undefined,held:boolean):boolean{return held||!!h&&(h.phase==='said'||h.phase==='approving'&&h.sending||h.phase==='error'&&h.ended);}
/** The server's items, then every held review the server no longer lists (`held`: only the line, no buttons). */
export function useWithHeld(server:NeedItem[]):{item:NeedItem;held:boolean}[]{
 useSyncExternalStore(subscribe,snap,snap);
 const ids=new Set(server.map(i=>i.id));
 return [...server.map(item=>({item,held:false})),...[...holds.values()].filter(h=>!ids.has(h.item.id)).map(h=>({item:h.item,held:true}))];
}
