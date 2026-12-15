import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {loadVenues,MarketPicker,SignerChoice,type Candidate,type MarketRef} from '../console/NativePerpMarkets';
import type {PerpStatus} from '../console/PerpPermissionsPanel';
import {editorTrouble} from './editorTrouble';
import {Trouble} from './Trouble';
/** The markets of a setup with Hyperliquid Perpetuals: without a saved list Orbit prepares nothing. Saving is the whole
 *  step; the owner approves the list with the setup. Leaving without a market means changing the packages. */
export function SetupMarkets({safe,onSaved}:{safe:string;onSaved:()=>void}) {
 const [status,setStatus]=useState<PerpStatus|null>(null),[candidates,setCandidates]=useState<Candidate[]>([]),[selected,setSelected]=useState<MarketRef[]>([]);
 const [keepSigner,setKeepSigner]=useState(true),[busy,setBusy]=useState(false),[unread,setUnread]=useState(false),[failed,setFailed]=useState<string|null>(null),[tries,setTries]=useState(0);
 useEffect(()=>{let alive=true;setUnread(false);
  void Promise.all([consoleCall<PerpStatus>('get_perp_permissions',{safe}),loadVenues(safe)]).then(([s,markets])=>{
   if(!alive)return;
   if(!s.active.root)throw new Error('The wallet could not be read.');
   setStatus(s);setKeepSigner(!s.signer_step?.without_signer);setCandidates(markets);
  }).catch(()=>{if(alive)setUnread(true);});
  return()=>{alive=false;};
 },[safe,tries]);
 const signer=status?.signer_step?.declared?status.signer_step:null;
 const save=async()=>{
  if(!status?.active.root||busy)return;
  setBusy(true);setFailed(null);
  try{await consoleCall('save_perp_markets',{safe,markets:selected,baseline_root:status.active.root,...(signer?{with_signer:keepSigner}:{})});onSaved();}
  catch(e){setFailed(editorTrouble(String(e)).sentence);setBusy(false);}
 };
 return <section className="wz-stop" data-stop="markets" aria-label="Choose markets">
  <h2 className="wz-h">Choose markets</h2>
  <p className="wz-lede">Hyperliquid · USDC margin</p>
  {unread?<Trouble sentence="Market details couldn’t be read." primary={{label:'Try again',onClick:()=>setTries(n=>n+1)}}/>:<>
   <MarketPicker candidates={candidates} selected={selected} onSelected={setSelected} loaded={!!status} disabled={busy}/>
   {signer&&<SignerChoice step={signer} keep={keepSigner} onKeep={setKeepSigner} disabled={busy}/>}
   {status?.leverage&&<p className="wz-small">{status.leverage}</p>}
   {failed&&<p className="wz-small" role="alert">{failed}</p>}
   <button className="wz-primary" disabled={!status||busy||!selected.length} onClick={()=>void save()}>{busy?'Saving…':'Continue'}</button>
  </>}
 </section>;
}
