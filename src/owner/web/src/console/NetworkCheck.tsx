// A network whose live actions Orbit paused because the owner's network
// connection disagreed with Orbit's own (`health_check.blocking`, what
// "network_check"). Overview shows it with "Check again": the console action
// `recheck_network_pause` re-reads what the pause is about and lifts it when
// both sides agree. No signature, nothing is sent.
import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {chainName} from './ChainIcon';
import {PAGE_EXPIRED} from './OnchainPause';
import {Card,CardHead,Notice} from './ui';
import {transfersOf,type Transfer} from './TransfersCard';

export interface NetworkPause {chain:string;sentence:string}
export interface RecheckAnswer {rechecked?:{chain?:string;lifted?:boolean}[];still_paused?:boolean}
export type CheckState={state:'checking'}|{state:'clear'}|{state:'still'}|{state:'failed';sentence:string};

export const ALL_CLEAR='All clear. Actions on this network can run again.';
export const STILL_PAUSED='Still checking this network. Orbit will try again; you can also add a trusted connection.';
export const CHECK_FAILED='Orbit couldn’t check just now. Nothing changed; try again.';

/** The paused networks in a `health_check` answer, one per chain, with Orbit's plain sentence. */
export function networkPauses(health:unknown):NetworkPause[] {
 const blocking=(health as {blocking?:unknown}|null)?.blocking;
 if(!Array.isArray(blocking))return [];
 const seen=new Set<string>();
 return blocking.flatMap(b=>{
  const e=b as {what?:unknown;chain?:unknown;consequence?:unknown};
  if(e?.what!=='network_check'||typeof e.chain!=='string'||seen.has(e.chain))return [];
  seen.add(e.chain);
  return [{chain:e.chain,sentence:typeof e.consequence==='string'&&e.consequence.trim()?e.consequence:'Actions on this network are paused.'}];
 });
}
/**
 * What one "Check again" found for this chain. Only rows for this network that all say `lifted: true` are
 * all clear. With no row for it (Orbit skipped it: an unreadable record, a connection it couldn't set up)
 * the answer proves nothing, whatever `still_paused` says; the caller reads health again.
 */
export function recheckOutcome(answer:RecheckAnswer,chain:string):'clear'|'still'|'no_row' {
 const rows=(answer.rechecked??[]).filter(r=>r.chain===chain);
 if(!rows.length)return 'no_row';
 return rows.every(r=>r.lifted===true)?'clear':'still';
}
/** A failed check never shows the tool's own text (it is written for the agent). */
export function recheckFailure(e:unknown):string {
 const err=e as {status?:number;message?:string}|null;
 return err?.status===401||err?.status===403||err?.message==='unauthorized'?PAGE_EXPIRED:CHECK_FAILED;
}

/** One line per paused network, each with its own "Check again". Nothing when no network is paused. */
export function NetworkCheckSection({pauses,checks,onCheck,onConnections}:{pauses:NetworkPause[]|null;checks:Record<string,CheckState>;onCheck:(chain:string)=>void;onConnections?:()=>void}) {
 if(!pauses?.length)return null;
 const anyStill=pauses.some(p=>checks[p.chain]?.state==='still'),allClear=pauses.every(p=>checks[p.chain]?.state==='clear');
 const one=pauses.length===1?chainName(pauses[0].chain):null;
 const title=allClear?(one?`${one} can run again`:'Your networks can run again'):(one?`${one} is paused`:'Some networks are paused');
 return <Card as="section" className="v-span-3 v-netcheck" aria-labelledby="netcheck-title" data-network-check="">
  <CardHead id="netcheck-title" title={title} sub={allClear?undefined:'Checking again needs no signature, and nothing is sent.'}
   actions={anyStill&&onConnections?<button type="button" className="v-btn v-btn-quiet" onClick={onConnections}>Open connections</button>:undefined}/>
  <div className="v-card-body">
   <ul className="op-onchain-lines">{pauses.map(p=>{
    const c=checks[p.chain],clear=c?.state==='clear';
    return <li key={p.chain} data-onchain={clear?'running':'paused'} data-chain={p.chain}>
     <span>{pauses.length>1&&<strong>{chainName(p.chain)}: </strong>}{clear?ALL_CLEAR:c?.state==='still'?STILL_PAUSED:p.sentence}</span>
     {!clear&&<> <button type="button" className="v-btn" disabled={c?.state==='checking'} onClick={()=>onCheck(p.chain)}>{c?.state==='checking'?'Checking…':'Check again'}</button></>}
     {c?.state==='failed'&&<Notice tone="error">{c.sentence}</Notice>}
    </li>;})}</ul>
  </div>
 </Card>;
}

/** Reads the paused networks (again whenever the agent's state changes) and runs a check for one of them. */
export function useNetworkCheck(agentState:string|null,onLifted:()=>void,
 read=()=>consoleCall<unknown>('health_check',{}),
 recheck=(chain:string)=>consoleCall<RecheckAnswer>('recheck_network_pause',{chain})) {
 const [pauses,setPauses]=useState<NetworkPause[]|null>(null),[checks,setChecks]=useState<Record<string,CheckState>>({});
 // The transfers between networks come from the same health read (no second call).
 const [transfers,setTransfers]=useState<Transfer[]|null>(null);
 // A failed health read shows nothing on purpose: health_check is broad, and when every
 // Overview read fails the lead sentence already says so with Try again. A pause also refuses each send in chat.
 useEffect(()=>{let alive=true;Promise.resolve().then(read).then(h=>{if(alive){setPauses(networkPauses(h));setTransfers(transfersOf(h));setChecks({});}},()=>{});return()=>{alive=false;};},[agentState]); // eslint-disable-line react-hooks/exhaustive-deps
 const set=(chain:string,s:CheckState)=>setChecks(c=>({...c,[chain]:s}));
 const onCheck=(chain:string)=>{
  set(chain,{state:'checking'});
  Promise.resolve().then(()=>recheck(chain))
   // No row for this network: clear only if a fresh health read no longer lists it; a failed read stays paused.
   .then(async a=>{const o=recheckOutcome(a,chain);return o!=='no_row'?o:await Promise.resolve().then(read).then(h=>networkPauses(h).some(p=>p.chain===chain)?'still':'clear',()=>'still' as const);})
   .then(o=>{set(chain,{state:o});if(o==='clear')onLifted();},e=>set(chain,{state:'failed',sentence:recheckFailure(e)}));
 };
 return {pauses,checks,onCheck,transfers};
}
