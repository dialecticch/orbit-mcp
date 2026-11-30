import {useEffect,useRef,useState} from 'react';
import {MaskedUrlInput} from './MaskedUrlInput';
import { Trouble } from "./Trouble";
import {ScopedOperation} from '../console/scopedOperation';
export type RpcProfile={kind:'private'|'public';url?:string};
/** Endpoint changes validate through the existing scoped backend; never rerun setup. */
export function RpcRecovery({scopeKey,onSave}:{scopeKey:string;onSave:(profile:RpcProfile)=>Promise<void>}) {
 const operation=useRef(new ScopedOperation()).current;operation.select(scopeKey);
 const [open,setOpen]=useState(false),[url,setUrl]=useState(''),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 useEffect(()=>{setOpen(false);setUrl('');setBusy(false);setError(null);return()=>operation.invalidate();},[scopeKey,operation]);
 const save=async(profile:RpcProfile)=>{const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);
  try{await onSave(profile);if(operation.valid(ticket)){setUrl('');setOpen(false);}}
  catch(e){if(operation.valid(ticket)){
   // Only the backend's successful eth_chainId mismatch proves wrong-chain.
   // Do not render raw provider errors: they may contain the private URL/key.
   const mismatch=e instanceof Error&&/^RPC answered chain \d+, expected \d+; config was not changed$/.test(e.message);
   setError(mismatch?'This connection is for a different network. Use one for this network.':'Could not verify this connection. Check the endpoint and try again.');
  }}
  finally{if(operation.finish(ticket))setBusy(false);}
 };
 if(!open)return <button className="wz-ghost" data-rpc-recovery onClick={()=>setOpen(true)}>Change connection</button>;
 return <section className="wz-field" aria-label="Network connection">
  <label htmlFor="setup-recovery-rpc">Connection address</label>
  <MaskedUrlInput id="setup-recovery-rpc" className="wz-input" value={url} disabled={busy} onChange={e=>setUrl(e.target.value)}/>
  {error&&<Trouble sentence={error}/>}
  <button className="wz-primary" disabled={busy||!/^https?:\/\//i.test(url.trim())} onClick={()=>void save({kind:'private',url:url.trim()})}>{busy?'Checking…':'Save connection'}</button>
  <button className="wz-ghost" disabled={busy} onClick={()=>void save({kind:'public'})}>Use a public connection</button>
  <button className="wz-ghost" disabled={busy} onClick={()=>setOpen(false)}>Cancel</button>
  <p className="wz-small wz-muted">Used for reading the network. Safe’s service is separate.</p>
 </section>;
}
