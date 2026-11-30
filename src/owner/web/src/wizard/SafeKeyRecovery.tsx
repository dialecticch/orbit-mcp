import {useEffect,useRef,useState} from 'react';
import {Trouble} from './Trouble';
import {ScopedOperation} from '../console/scopedOperation';
import {getSafeServiceSettings,saveSafeServiceSettings,type SafeServiceSettings} from '../api';
export const SAFE_API_KEYS_URL='https://developer.safe.global/api-keys';
/** The link every key offer carries: the free account page, opened in a new tab. */
export function SafeKeyLink(){return <a href={SAFE_API_KEYS_URL} target="_blank" rel="noreferrer">developer.safe.global</a>;}
/**
 * The inline Safe API key field, in the RpcRecovery shape. Closed it
 * is one ghost; open it is one password field, Save key and Cancel. Saving goes
 * through the existing Safe-service settings API (origin never shown here) and
 * then `onSaved`, so the caller re-runs the proposer check with the key. The
 * key is never echoed, never kept after the save, never put in a disclosure.
 * Hidden entirely when the host manages the key.
 */
export function SafeKeyRecovery({scopeKey,onSaved,variant='card'}:{scopeKey:string;onSaved:()=>void|Promise<void>;variant?:'card'|'bar'}) {
 const operation=useRef(new ScopedOperation()).current;operation.select(scopeKey);
 const [status,setStatus]=useState<SafeServiceSettings|null>(null),[open,setOpen]=useState(false),[value,setValue]=useState(''),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[saved,setSaved]=useState(false);
 useEffect(()=>{
  setOpen(false);setValue('');setBusy(false);setError(null);setStatus(null);setSaved(false);
  let live=true;
  getSafeServiceSettings().then(next=>{if(live)setStatus(next);}).catch(()=>{/* unknown status: the offer stays; a save reports its own failure */});
  return()=>{live=false;operation.invalidate();};
 },[scopeKey,operation]);
 if(status&&!status.editable)return variant==='card'?<p className="wz-small">Your host manages the Safe API key.</p>:null;
 const save=async()=>{
  const key=value.trim();if(!key)return;
  const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);
  try{
   const current=status??await getSafeServiceSettings();
   const next=await saveSafeServiceSettings({action:'set',revision:current.revision,origin:current.origin??'https://api.safe.global',api_key:key});
   if(!operation.valid(ticket))return;
   setStatus(next);setValue('');setOpen(false);setSaved(true);
   await onSaved();
  }
  catch{if(operation.valid(ticket))setError('The key could not be saved. Check it and try again.');}
  finally{if(operation.finish(ticket))setBusy(false);}
 };
 const label=variant==='card'?(status?.configured?'Replace Safe API key':'Add a Safe API key'):status?.configured?'Replace Safe API key':'Add Safe API key';
 if(!open)return <>{saved&&variant==='card'&&<p className="wz-small" role="status">The key is saved. Safe’s service is still busy; owner export continues without it.</p>}<button className="wz-ghost" disabled={busy} onClick={()=>setOpen(true)}>{label}</button></>;
 return <section className="wz-field" aria-label="Safe API key">
  <label htmlFor={`safe-api-key-${variant}`}>Safe API key</label>
  <input id={`safe-api-key-${variant}`} className="wz-input" type="password" autoComplete="off" spellCheck={false} placeholder="Paste your Safe API key" value={value} disabled={busy} onChange={e=>setValue(e.target.value)}/>
  <p className="wz-small">Free account at <SafeKeyLink/>. Stored in Orbit only; it is not a wallet key.</p>
  {error&&<Trouble sentence={error}/>}
  <button className="wz-primary" disabled={busy||!value.trim()} onClick={()=>void save()}>{busy?'Saving…':'Save key'}</button>
  <button className="wz-ghost" disabled={busy} onClick={()=>{setOpen(false);setValue('');setError(null);}}>Cancel</button>
  {variant==='bar'&&<p className="wz-small wz-muted">Used for Safe’s transaction service. The network connection is separate.</p>}
 </section>;
}
