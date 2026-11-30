// Removing a package whose positions still hold value is refused by Orbit (`positions_hold_value`, HTTP 400, keyed
// on data.code) unless the owner confirms "I'll handle these positions myself". The refused removal is not in the
// draft yet, so the tray keeps it here, shows the positions, and stages it again with
// `confirm_positions_with_value` only after the owner ticks the box and presses Start. Per tab (sessionStorage):
// nothing here is authority, and losing it only means asking again.
import type {PositionWithValue} from '../contracts/v015';
import type {CheckoutIntent} from './PendingChangesPanel';
import type {SafeScope} from './ownerNavigation';
import {packageRefusal} from './changesModel';

export interface HeldRemoval {key:string;scope:SafeScope;intent:CheckoutIntent;positions:PositionWithValue[]}
const KEY='orbit.changes.held.v1';
const read=():HeldRemoval[]=>{try{const v=JSON.parse(sessionStorage.getItem(KEY)??'[]');return Array.isArray(v)?v:[];}catch{return [];}};
const write=(rows:HeldRemoval[])=>{try{sessionStorage.setItem(KEY,JSON.stringify(rows));}catch{/* the owner is asked again */}};
export const heldRemovals=read;
/** Keep a refused removal for the tray. True when `e` was that refusal. */
export function holdRemoval(scope:SafeScope,intent:CheckoutIntent,e:unknown):boolean {
 const r=packageRefusal(e);
 if(r?.code!=='positions_hold_value'||intent.kind!=='permission_root')return false;
 const key=`${scope.safe}:${scope.chainId}:${JSON.stringify(intent)}`;
 write([...read().filter(h=>h.key!==key),{key,scope,intent,positions:r.positions}]);
 return true;
}
export function dropHeld(key:string):void {write(read().filter(h=>h.key!==key));}
/** The intent staged again once the owner confirmed: the ids they were shown (part of the draft digest). */
export const confirmedIntent=(h:HeldRemoval):CheckoutIntent=>({...h.intent,confirm_positions_with_value:[...new Set(h.positions.filter(p=>!p.safe||p.safe===h.scope.safe).map(p=>p.position_id))]} as unknown as CheckoutIntent);
