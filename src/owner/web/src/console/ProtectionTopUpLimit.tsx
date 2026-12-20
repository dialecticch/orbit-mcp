import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import type {GasStatus} from '../wizard/GasTopUp';
import {topUpWords} from './OnchainLimits';
import type {SafeScope} from './ownerNavigation';

/** The protection wallet's fee top-up, shown read-only next to protection. It is a signed rule, so its one home is
 * Rules: this line only shows it, in Rules' own words, and links there. One read (the same one Rules makes); nothing
 * is sent from here. */
export const CHANGE_IN_RULES='Change in Rules';
export function ProtectionTopUpLimit({scope,onRules}:{scope:SafeScope;onRules:()=>void}) {
 const [value,setValue]=useState<string|null>(null);
 useEffect(()=>{let alive=true;setValue(null);
  consoleCall<GasStatus>('get_gas_top_up',{chain:scope.chain,safe:scope.safe}).then(s=>{if(alive)setValue(topUpWords(s,'guardian'));},()=>{if(alive)setValue('Unavailable');});
  return()=>{alive=false;};
 },[scope.chain,scope.safe]);
 return <section className="op-card" aria-label="Fee top-ups to your protection wallet" data-console-panel="protection-top-up">
  <h3>To your protection wallet</h3>
  <p className="op-caption">Sent each time your protection wallet is topped up.</p>
  <p role="status">{value??'Reading…'}</p>
  <button type="button" className="v-link" onClick={onRules}>{CHANGE_IN_RULES}</button>
 </section>;
}
