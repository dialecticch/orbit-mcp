import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {loadVenues,MarketPicker,offersSignerChoice,SignerChoice,type Candidate,type MarketRef} from '../console/NativePerpMarkets';
import type {PerpStatus} from '../console/PerpPermissionsPanel';
import {editorTrouble} from '../wizard/editorTrouble';
import {Trouble} from '../wizard/Trouble';
export const PERPS_PACKAGE='dialectic/hyperliquid-perps';
/** Orbit's code for an approval that waits on the first market list. */
export const MARKET_LIST_NEEDED='perp_market_list_needed';
/** The first markets of a wallet with Hyperliquid Perpetuals, in setup and in pending changes: without a saved list Orbit
 *  prepares nothing. Saving is the whole step; the owner approves the list with the rest. */
export function MarketsChoice({safe,busy=false,onSaved}:{safe:string;busy?:boolean;onSaved:(revision:string)=>void}) {
 const [status,setStatus]=useState<PerpStatus|null>(null),[candidates,setCandidates]=useState<Candidate[]>([]),[selected,setSelected]=useState<MarketRef[]>([]);
 const [keepSigner,setKeepSigner]=useState(true),[saving,setSaving]=useState(false),[unread,setUnread]=useState(false),[failed,setFailed]=useState<string|null>(null),[tries,setTries]=useState(0);
 useEffect(()=>{let alive=true;setUnread(false);
  void Promise.all([consoleCall<PerpStatus>('get_perp_permissions',{safe}),loadVenues(safe)]).then(([s,markets])=>{
   if(!alive)return;
   if(!s.active.root)throw new Error('The wallet could not be read.');
   setStatus(s);setKeepSigner(!s.signer_step?.without_signer);setCandidates(markets);
   // A list saved before is where the owner left off; a market that is gone since is left out.
   const saved=s.draft&&!s.draft.skipped?s.draft.markets??[]:[];
   setSelected(saved.flatMap(m=>markets.find(c=>c.market.asset_id===m.market.asset_id)?.market??[]));
  }).catch(()=>{if(alive)setUnread(true);});
  return()=>{alive=false;};
 },[safe,tries]);
 const signer=status&&offersSignerChoice(status.signer_step,status.active.actions.length===0)?status.signer_step!:null;
 const off=busy||saving;
 const save=async()=>{
  if(!status?.active.root||off)return;
  setSaving(true);setFailed(null);
  try{
   const {draft}=await consoleCall<{draft:{revision:string}}>('save_perp_markets',{safe,markets:selected,baseline_root:status.active.root,...(signer?{with_signer:keepSigner}:{})});
   onSaved(draft.revision);
  }catch(e){setFailed(editorTrouble(String(e)).sentence);}finally{setSaving(false);}
 };
 if(unread)return <Trouble sentence="Market details couldn’t be read." primary={{label:'Try again',onClick:()=>setTries(n=>n+1)}}/>;
 return <>
  <MarketPicker candidates={candidates} selected={selected} onSelected={setSelected} loaded={!!status} disabled={off}/>
  {signer&&<SignerChoice step={signer} keep={keepSigner} onKeep={setKeepSigner} disabled={off}/>}
  {status?.leverage&&<p className="wz-small">{status.leverage}</p>}
  {failed&&<p className="wz-small" role="alert">{failed}</p>}
  <button className="wz-primary" disabled={!status||off||!selected.length} onClick={()=>void save()}>{off?'Saving…':'Continue'}</button>
 </>;
}
