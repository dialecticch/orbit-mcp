import {createContext} from 'react';
import type {OnboardingStatus} from '../api';

/** #367: a permission update the agent prepared is waiting for the owner, or executed and not yet finished by Orbit,
 *  for this wallet. Pending changes then keeps the page's earlier checkout out of view only when that checkout is
 *  finished: its "Done." and what it covered describe an earlier change, not the one waiting. */
export const UpdateInFlight=createContext(false);

export function updateInFlightFor(status:OnboardingStatus|null|undefined,safe:string):boolean{
 const p=status?.batch_prerequisites,state=p?.root_update?.state;
 return status?.safe===safe&&p?.machine===safe&&(state==='waiting'||state==='executed');
}
