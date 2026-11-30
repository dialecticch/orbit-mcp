import {Trouble} from '../wizard/Trouble';
import {useEffect, useState} from 'react';
import {changeOrbitVersion, getOrbitVersion, type OrbitVersionChange} from '../api';

/** The release names Orbit publishes: a version tag with an optional prerelease suffix (the server checks again). */
export function validVersionName(name:string):boolean {
  return /^v[0-9]{1,9}\.[0-9]{1,9}\.[0-9]{1,9}(-rc\.[0-9]{1,9})?$/.test(name);
}

/** What the owner is asked before Orbit installs or goes back. */
export function confirmSentence(change:OrbitVersionChange):string {
  const what='tag' in change?`Install Orbit ${change.tag}?`:'Go back to the version you had before?';
  return `${what} Orbit restarts, so this page may stop answering for a minute.`;
}

export const RESTARTING='Orbit is restarting. Refresh this page in a minute to see the version.';

/**
 * When the request got no answer, nothing is known yet: it may have reached Orbit and restarted it, or never
 * arrived. Orbit's version, read again, says which.
 */
export function afterNoAnswer(before:string|null,after:string|null):string {
  if(after===null)return 'Orbit hasn’t answered yet. Refresh this page in a minute to see which version runs.';
  if(before!==null&&after!==before)return `Orbit now runs ${after}.`;
  return `Orbit is still on ${after}. The request may not have reached Orbit, so try again.`;
}
const sleep=(ms:number)=>new Promise(r=>setTimeout(r,ms));

/** Installing a chosen version, or going back, is the owner's step; the agent only updates to the newest release. */
export function OrbitVersionPanel() {
  const [version,setVersion]=useState<string|null>(null),[readError,setReadError]=useState(false);
  const [tag,setTag]=useState(''),[pending,setPending]=useState<OrbitVersionChange|null>(null);
  const [busy,setBusy]=useState(false),[done,setDone]=useState<string|null>(null),[error,setError]=useState<string|null>(null);
  useEffect(()=>{let live=true;getOrbitVersion().then(v=>live&&setVersion(v.version)).catch(()=>live&&setReadError(true));return()=>{live=false;};},[]);
  const name=tag.trim(),valid=validVersionName(name);
  const run=async(change:OrbitVersionChange)=>{
    if(busy)return;
    setBusy(true);setError(null);
    try {await changeOrbitVersion(change);setDone(RESTARTING);}
    catch(e) {
      if((e as {status?:number}).status!==undefined){setError((e as Error).message);}
      else {
        // No answer: read the version again for up to two minutes.
        setDone('Checking which version Orbit runs…');
        let after:string|null=null;
        for(let i=0;i<24&&after===null;i++){await sleep(5000);try{after=(await getOrbitVersion()).version;}catch{/* still restarting */}}
        if(after!==null&&after!==version)setVersion(after);
        setDone(afterNoAnswer(version,after));
      }
    } finally {setBusy(false);setPending(null);}
  };
  return <section className="network-settings" data-console-panel="orbit-version"><h3>Orbit version</h3>
    <p role="status">{version?`You’re on Orbit ${version}.`:readError?'The version couldn’t be read just now.':'Reading the version…'}</p>
    <p>Your agent keeps Orbit up to date with the newest release. Installing a specific version, or going back to the one you had before, is up to you.</p>
    {done?<p role="status">{done}</p>:pending?<div role="group" aria-label="Confirm">
      <p>{confirmSentence(pending)}</p>
      <div className="actions"><button className="primary" disabled={busy} onClick={()=>void run(pending)}>{busy?'Working…':'tag' in pending?'Install':'Go back'}</button>
        <button disabled={busy} onClick={()=>setPending(null)}>Cancel</button></div>
    </div>:<>
      <label className="field"><span>Version to install</span><input value={tag} disabled={busy} autoComplete="off" spellCheck={false} placeholder="v0.1.3" onChange={e=>setTag(e.target.value)}/></label>
      {name&&!valid&&<p role="alert">Version names look like v0.1.3 or v0.1.3-rc.2.</p>}
      <div className="actions"><button className="primary" disabled={busy||!valid} onClick={()=>{setError(null);setPending({tag:name});}}>Install this version</button>
        <button disabled={busy} onClick={()=>{setError(null);setPending({rollback:true});}}>Go back to the previous version</button></div>
    </>}
    {error&&<Trouble sentence={error}/>}
  </section>;
}
