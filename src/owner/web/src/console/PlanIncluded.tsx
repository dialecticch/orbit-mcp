// The confirmation shows the plan's signed perks (the catalog's tiers[].perks, verbatim, as Change plan shows them)
// and one plain line with a button to the packages to add. Nothing is added by itself and no step is added: the
// button is optional, Done stays the primary.
import {useEffect,useState} from 'react';
import {getPlans} from '../contracts/v015Client';
import {tierPerks} from './BillingPage';
import {Card,Icon} from './ui';
import './ui/pages-packages.css';

/** The one line under the perks, exactly. */
export const PLAN_PACKAGES_LINE='Your plan’s packages are added with one approval per network in the Safe app.';
export const PLAN_PACKAGES_BUTTON='Add included packages';

/** The signed perks of `tier` from the plans read for the payer `safe`; null while unread, unreadable or absent. */
export function usePlanPerks(safe:string|null|undefined,tier:string|null|undefined,read:typeof getPlans=getPlans):string[]|null {
 const [perks,setPerks]=useState<string[]|null>(null);
 useEffect(()=>{
  setPerks(null);if(!safe||!tier)return;let alive=true;
  read({safe}).then(r=>{if(alive&&r.available)setPerks(tierPerks(r.data.tiers?.find(t=>t.id===tier)));},()=>{/* unreadable: no list */});
  return()=>{alive=false;};
 },[safe,tier,read]);
 return perks;
}

export function PlanIncluded({perks,onAddPackages}:{perks:string[]|null;onAddPackages:()=>void}) {
 return <>
  {perks&&<Card><ul className="v-bl-perks v-small" aria-label="Now included" data-plan-ok="perks">{perks.map((line,i)=><li key={i} data-perk><Icon name="check"/><span>{line}</span></li>)}</ul></Card>}
  <p className="v-small" data-plan-ok="packages">{PLAN_PACKAGES_LINE} <button type="button" className="v-link" onClick={onAddPackages}>{PLAN_PACKAGES_BUTTON}</button></p>
 </>;
}
