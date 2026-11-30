import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {Trouble} from '../wizard/Trouble';

/**
 * Settings > Safe > Orbit configuration: repairs an Orbit whose copy of the permissions is older than the root the Safe runs.
 * It signs nothing and sends nothing; it points Orbit at instructions the owners already approved, so the consent is one sentence.
 */
export type RootState='matched'|'stale_local_pin'|'unknown_root'|'not_configured'|'unreadable';
export interface KitConfigurationFacts {
 root_state:RootState;
 /** What the Safe is running. */
 onchain_root?:string|null;
 /** What Orbit is using. */
 library_root?:string|null;
 rootfile?:string|null;
}
export interface KitConfigurationFace {
 headline:string;
 sentence:string;
 /** Absent where no repair would help, which is not the same as no card. */
 primary:{label:string}|null;
 consent?:string;
}

/** The face for an Orbit whose copy is not the Safe's, or null when it matches. */
export function kitConfigurationFace(facts:KitConfigurationFacts|null|undefined):KitConfigurationFace|null {
 if(!facts||facts.root_state==='matched')return null;
 if(facts.root_state==='stale_local_pin')return {
  headline:'Your wallet is up to date; Orbit isn’t.',
  sentence:'Your change is active on the wallet. Orbit is still using its older copy of the instructions, so it reads your permissions as unknown.',
  primary:{label:'Refresh from your wallet'},
  consent:'This updates Orbit’s configuration file to the instructions you already approved. It signs nothing and sends nothing.',
 };
 // An unrecognised live root is not an Orbit that is behind. Offering the repair
 // here would point someone at a change Orbit cannot justify making.
 if(facts.root_state==='unknown_root')return {
  headline:'The wallet’s instructions don’t match anything Orbit prepared.',
  sentence:'Check your wallet before acting. Nothing here changes your wallet.',
  primary:null,
 };
 if(facts.root_state==='not_configured')return {
  headline:'This wallet authorizes no instructions yet.',
  sentence:'Nothing is configured on the wallet or in Orbit, which is not the same as the two agreeing. Finish setup first.',
  primary:null,
 };
 return {
  headline:'The wallet’s instructions couldn’t be read.',
  sentence:'Check the network connection, then read again. Nothing about your wallet has changed.',
  primary:{label:'Read again'},
 };
}

/** The two instruction fingerprints are technical detail: collapsed under "Other options", like BatchPanel, never in the main view. */
export function KitRootDetails({facts}:{facts:KitConfigurationFacts}) {
 return <details className="advanced"><summary>Other options</summary><dl className="readable-details">
  <div><dt>Active on your wallet</dt><dd><code>{facts.onchain_root??'Unavailable'}</code></dd></div>
  <div><dt>Orbit is using</dt><dd><code>{facts.library_root??'Unavailable'}</code></dd></div>
 </dl></details>;
}

export function KitConfigurationPanel({safe}:{safe:string|null}) {
 const [facts,setFacts]=useState<KitConfigurationFacts|null>(null);
 const [error,setError]=useState<string|null>(null);
 const [busy,setBusy]=useState(false);
 const [done,setDone]=useState(false);
 const [refresh,setRefresh]=useState(0);
 useEffect(()=>{
  if(!safe)return;
  let alive=true;
  setError(null);
  consoleCall<{machines?:(KitConfigurationFacts&{name:string})[]}>('health_check',{})
   .then(reply=>{if(alive)setFacts(reply.machines?.find(m=>m.name===safe)??null);})
   .catch(e=>{if(alive)setError(e instanceof Error?e.message:'Health could not be read.');});
  return()=>{alive=false;};
 },[safe,refresh]);
 const face=kitConfigurationFace(facts);
 const update=async()=>{
  if(!safe)return;
  setBusy(true);setError(null);
  try{
   await consoleCall('finalize_root_update',{safe});
   setDone(true);
   setRefresh(n=>n+1);
  }catch(e){setError(e instanceof Error?e.message:'The update did not go through.');}
  finally{setBusy(false);}
 };
 if(!safe)return <p role="status">Choose a wallet above to see its Orbit configuration.</p>;
 if(done&&facts?.root_state==='matched')return <section data-stop="kit-configuration" data-kit-state="matched">
  <h3>Orbit is up to date.</h3><p role="status">Your permissions read from the wallet again.</p>
 </section>;
 if(!face&&!error)return <section data-stop="kit-configuration" data-kit-state="matched">
  <h3>Orbit is up to date.</h3><p role="status">Its copy of your permissions is the one your wallet is running.</p>
 </section>;
 return <section data-stop="kit-configuration" data-kit-state={facts?.root_state??'unreadable'}>
  <h3>{face?.headline??'The wallet’s instructions couldn’t be read.'}</h3>
  <p role="status">{face?.sentence??'Check the network connection, then read again.'}</p>
  {facts&&<KitRootDetails facts={facts}/>}
  {face?.consent&&<p className="small">{face.consent}</p>}
  {error&&<Trouble sentence="The update didn’t go through. Nothing was signed and nothing was sent." primary={{label:'Try again',onClick:()=>{setError(null);void update();}}}/>}
  <div className="actions">
   {face?.primary&&<button className="primary" disabled={busy} onClick={()=>{if(face.primary!.label==='Read again')setRefresh(n=>n+1);else void update();}}>{busy?'Updating…':face.primary.label}</button>}
   {!face?.primary&&error&&<button onClick={()=>{void navigator.clipboard?.writeText(error);}}>Copy details for your agent</button>}
   <button disabled={busy} onClick={()=>setRefresh(n=>n+1)}>Not now</button>
  </div>

 </section>;
}
