import {Trouble} from '../wizard/Trouble';
import {useEffect, useRef, useState} from 'react';
import {getSafeServiceSettings, saveSafeServiceSettings, type SafeServiceSettings, type SafeServiceEdit} from '../api';
import {SafeKeyLink} from '../wizard/SafeKeyRecovery';

export function serviceKeyStatus(status: SafeServiceSettings): string {
  return status.source === 'environment' ? 'Set by your host' : status.configured ? 'Set' : 'Not set';
}

export function SafeServiceKeyPanel() {
  const [status,setStatus]=useState<SafeServiceSettings|null>(null), [editing,setEditing]=useState(false);
  const [origin,setOrigin]=useState(''), [value,setValue]=useState(''), [busy,setBusy]=useState(false);
  const [error,setError]=useState<string|null>(null), [refresh,setRefresh]=useState(0);
  const generation=useRef(0);
  useEffect(()=>{
    const ticket=++generation.current;
    setStatus(null);setError(null);setValue('');setEditing(false);
    getSafeServiceSettings().then(next=>{if(generation.current===ticket)setStatus(next);})
      .catch(()=>{if(generation.current===ticket)setError('Safe API-key settings are unavailable. Refresh to try again.');});
    return()=>{generation.current++;};
  },[refresh]);
  const save=async(edit:SafeServiceEdit)=>{
    if(busy)return;
    const ticket=generation.current;
    setBusy(true);setError(null);setValue('');
    try {
      const next=await saveSafeServiceSettings(edit);
      if(generation.current!==ticket)return;
      setStatus(next);setEditing(false);
    } catch {
      if(generation.current===ticket)setError('The setting could not be saved. Check the origin, then refresh before retrying.');
    } finally {if(generation.current===ticket)setBusy(false);}
  };
  return <section className="network-settings"><h3>Safe API key</h3>
    <p className="small muted">Instance-wide · Shared across wallets and chains</p>
    <p>Authenticates requests to Safe’s transaction service. This is not a wallet key.</p>
    <p>A key raises Safe’s service limits for the agent’s proposer checks and proposals. Get a free key at <SafeKeyLink/>.</p>
    <p className="small muted">Your account’s rate limits still apply.</p>
    <p role="status">{status?serviceKeyStatus(status):error?'Status unavailable':'Reading settings…'}</p>
    {status&&!status.editable?<p>Change it in your host configuration.</p>
      :status&&editing?<>
        <label className="field"><span>Safe API key</span><input type="password" disabled={busy} autoComplete="off" spellCheck={false} value={value} onChange={e=>setValue(e.target.value)} placeholder="Enter your Safe API key"/></label>
        <details className="advanced"><summary>Advanced</summary><label className="field"><span>Service origin</span><input type="url" disabled={busy} value={origin} onChange={e=>setOrigin(e.target.value)}/></label></details>
        <div className="actions"><button className="primary" disabled={busy||!value.trim()||!origin.trim()} onClick={()=>void save({action:'set',revision:status.revision,origin,api_key:value})}>{busy?'Saving…':'Save key'}</button>
          <button disabled={busy} onClick={()=>{setEditing(false);setValue('');setError(null);}}>Cancel</button></div>
      </>:status&&<div className="actions">
        <button disabled={busy} onClick={()=>{setOrigin(status.origin??'https://api.safe.global');setValue('');setEditing(true);setError(null);}}>{status.configured?'Replace key':'Add key'}</button>
        {status.configured&&<button disabled={busy} onClick={()=>void save({action:'remove',revision:status.revision})}>{busy?'Removing…':'Remove key'}</button>}
      </div>}
    {error&&<Trouble sentence="Couldn’t save the key." primary={{label:"Refresh",onClick:()=>setRefresh(n=>n+1)}}/>}
  </section>;
}
