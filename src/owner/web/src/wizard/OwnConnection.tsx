import {useState} from 'react';
import {MaskedUrlInput} from './MaskedUrlInput';
import {Trouble} from './Trouble';

export const OWN_CONNECTION_COPY={
 link:'Use your own network connection',
 label:(network:string)=>`Your ${network} connection address`,
 note:'Optional. Your own connection makes setup and checks more reliable. Without one, Orbit uses a shared public connection that can be busy.',
 save:'Save connection',
 checking:'Checking…',
 publicChoice:'Use the public connection',
 saved:'Your connection is saved.',
 couldNotCheck:'Orbit couldn’t check this connection. Check the address and try again.',
} as const;

/** True when a message repeats the connection address or a secret-looking part of it (path, query or login: provider keys
 *  live there). Such a message is never shown; the host alone is not secret. */
export function repeatsAddress(message:string,url:string):boolean{
 const m=message.toLowerCase(),u=url.trim().toLowerCase();
 if(!u)return false;
 if(m.includes(u)||m.includes(u.replace(/^[a-z]+:\/\//,'')))return true;
 let parts:string[]=[];
 try{const p=new URL(u);parts=[p.username,p.password,...p.pathname.split('/'),...p.search.slice(1).split(/[&=]/),p.hash.slice(1)];}
 catch{parts=u.split(/[/?&=#@:]+/);}
 return parts.some(s=>s.length>=6&&m.includes(s));
}

/**
 * The first setup's one optional connection choice: a quiet link that opens a single field. Ignored, setup uses Orbit's
 * public connection exactly as before. Saved, Orbit checks the address at once (it refuses http:// unless the node is on this
 * computer) and its refusal is shown as it is, unless it repeats the address.
 */
export function OwnConnection({network,saved,onSave,onSaved}:{network:string;saved:boolean;onSave:(url:string)=>Promise<void>;onSaved:(url:string)=>void}){
 const [open,setOpen]=useState(false),[url,setUrl]=useState(''),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 if(saved)return <p className="wz-small" role="status" data-own-connection="saved">{OWN_CONNECTION_COPY.saved}</p>;
 if(!open)return <button type="button" className="wz-text-link" data-own-connection="offer" onClick={()=>setOpen(true)}>{OWN_CONNECTION_COPY.link}</button>;
 const save=async()=>{
  const address=url.trim();if(!address)return;
  setBusy(true);setError(null);
  try{await onSave(address);setUrl('');setOpen(false);onSaved(address);}
  catch(e){const said=e instanceof Error?e.message.trim():'';setError(said&&!repeatsAddress(said,address)?said:OWN_CONNECTION_COPY.couldNotCheck);}
  finally{setBusy(false);}
 };
 return <section className="wz-field" data-own-connection="open" aria-label="Network connection">
  <label className="field" htmlFor="own-connection"><span>{OWN_CONNECTION_COPY.label(network)}</span>
   <MaskedUrlInput id="own-connection" className="wz-input" toggleClassName="wz-text-link wz-reveal" value={url} disabled={busy} placeholder="https://…" onChange={e=>setUrl(e.target.value)}/></label>
  <p className="wz-small wz-muted">{OWN_CONNECTION_COPY.note}</p>
  {error&&<Trouble sentence={error}/>}
  <div className="wz-actions">
   <button type="button" className="wz-primary" disabled={busy||!url.trim()} onClick={()=>void save()}>{busy?OWN_CONNECTION_COPY.checking:OWN_CONNECTION_COPY.save}</button>
   <button type="button" className="wz-ghost" disabled={busy} onClick={()=>{setOpen(false);setUrl('');setError(null);}}>{OWN_CONNECTION_COPY.publicChoice}</button>
  </div>
 </section>;
}
