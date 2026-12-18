// Settings › Connections: browsers paired with this Orbit, each with a way to end it.
// Nothing in this version creates a pairing, so the section shows only when one exists
// (a failed read or an empty list shows nothing rather than a promise or a to-do).
import {useState} from 'react';
import {endPortalPairing,type PortalPairing} from '../api';
import {Do,Row,RowGroup} from './ui';

const day=(unix:number)=>new Date(unix*1000).toLocaleDateString('en-GB',{day:'numeric',month:'short',year:'numeric'});
type RowProps=(id:string)=>{id:string;open:boolean;onToggle:(id:string)=>void};

function Pairing({p,rowProps,onEnded}:{p:PortalPairing;rowProps:RowProps;onEnded:()=>void}) {
 const [busy,setBusy]=useState(false),[failed,setFailed]=useState(false);
 const end=()=>{setBusy(true);setFailed(false);endPortalPairing(p.id).then(onEnded,(e:{status?:number})=>{if(e?.status===404){onEnded();return;}setBusy(false);setFailed(true);});};
 return <Row {...rowProps(`pb:${p.id}`)} label={`Paired ${day(p.created_unix)}`} value={p.expired?'Expired':`Until ${day(p.expires_unix)}`}>
  <p>{`${p.last_used_unix?`Last used ${day(p.last_used_unix)}.`:'Not used yet.'} Signs with your approval key ending ${p.owner.slice(-4)}.`}</p>
  {failed&&<p className="v-warnp">That didn’t work. Please try again.</p>}
  <Do><button type="button" className="v-btn" disabled={busy} onClick={end}>{busy?'Unpairing…':'Unpair this browser'}</button></Do>
 </Row>;
}

/** One row or a group of paired browsers; nothing when there are none or they couldn't be read. */
export function PairedBrowsers({pairings,rowProps,onChanged}:{pairings:PortalPairing[]|null;failed:boolean;rowProps:RowProps;onChanged:()=>void}) {
 if(!pairings?.length)return null;
 return <RowGroup id="g-paired" label="Paired browsers" value={`${pairings.length} paired`}>{pairings.map(p=><Pairing key={p.id} p={p} rowProps={rowProps} onEnded={onChanged}/>)}</RowGroup>;
}
