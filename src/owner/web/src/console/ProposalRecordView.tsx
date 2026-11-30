import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import {useCallback,useState} from 'react';
import {approve,type Proposal} from '../api';
import {SignCeremony} from '../components/SignCeremony';
import {MandateView} from '../components/MandateView';
import {ReadableDetails} from './ReadableDetails';
import type {SafeScope} from './ownerNavigation';

export function proposalBelongsToScope(proposal:Proposal,scope:SafeScope):boolean {
 return Array.isArray(proposal.scope)&&proposal.scope.some(s=>s.safe===scope.safe&&s.chain===scope.chain&&s.chain_id===scope.chainId&&typeof s.safe_address==='string'&&s.safe_address.toLowerCase()===scope.address.toLowerCase());
}
/** The header follows a signature made here at once, not only after a refresh. */
export function headlineFor(status:string,activatedHere:boolean):string{
 if(activatedHere)return 'Active';
 return ({pending:'Awaiting your signature',activated:'Active',expired:'Expired',superseded:'Replaced'} as Record<string,string>)[status]??status.replace(/_/g,' ');
}
/** Exact durable record. Terminal status never comes from absence in Pending. */
export function ProposalRecordView({proposal,wcConfigured,onBusy,onRefresh}:{proposal:Proposal;wcConfigured:boolean;onBusy:(busy:boolean)=>void;onRefresh:()=>void}) {
 const [busy,setBusy]=useState(false),[childBusy,setChildBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const [activatedHere,setActivatedHere]=useState(false);
 const trackChild=useCallback((value:boolean)=>{setChildBusy(value);onBusy(value);},[onBusy]);
 const retry=async()=>{if(busy||childBusy)return;setBusy(true);onBusy(true);setError(null);try{const result=await approve(proposal.id,'');if(result.error)setError(result.explanation??result.error);onRefresh();}catch(e){setError((e as Error).message);}finally{setBusy(false);onBusy(false);}};
 const pending=proposal.status==='pending';
 return <section data-proposal-record={proposal.id}><div className="pr-head"><h2>Mandate review</h2><button disabled={busy||childBusy} onClick={onRefresh}>Refresh status</button></div>
  <p role="status">{headlineFor(proposal.status,activatedHere)} · {proposal.origin==='owner_console'?'Proposed here':proposal.origin==='agent_mcp'?'Proposed by your agent':'Origin unknown'}</p>
  {proposal.scope_matches===false&&<Trouble sentence="The configured scope changed. Review a new proposal before signing." primary={{label:"Refresh",onClick:onRefresh}}/>}
  {pending&&proposal.scope_matches!==false?<SignCeremony key={proposal.id} proposal={proposal} wcConfigured={wcConfigured} onBusy={trackChild} onActivated={()=>{setActivatedHere(true);onRefresh();}}/>:<details><summary>Reviewed mandate</summary><MandateView proposal={proposal}/></details>}
  {proposal.activation?.retry_required&&<div><p>Activation needs reconciliation: {proposal.activation.state.replace(/_/g,' ')}.</p><button disabled={busy||childBusy||proposal.scope_matches!==true} onClick={()=>void retry()}>Recheck saved activation</button></div>}
  {error&&<Trouble sentence="That didn’t go through." primary={{label:"Refresh",onClick:onRefresh}}/>}
  <details><summary>Scope and recorded changes</summary><p>{proposal.scope?.map(s=>`${s.safe} · ${chainName(s.chain)}`).join(', ')??'Captured scope unavailable'}</p>{proposal.change_review?<ReadableDetails value={proposal.change_review}/>:<p>Original change details are unavailable for this record.</p>}</details>
 </section>;
}
