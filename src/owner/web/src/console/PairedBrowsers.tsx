// Settings › Connections: browsers paired to see Orbit and pause it (the remote portal), each with its end date and a way to end it.
import {useState} from 'react';
import {endPortalPairing,type PortalPairing} from '../api';
import {Do,Row,RowGroup} from './ui';

const day=(unix:number)=>new Date(unix*1000).toLocaleDateString('en-GB',{day:'numeric',month:'short',year:'numeric'});
type RowProps=(id:string)=>{id:string;open:boolean;onToggle:(id:string)=>void};

function Pairing({p,rowProps,onEnded}:{p:PortalPairing;rowProps:RowProps;onEnded:()=>void}) {
 const [busy,setBusy]=useState(false),[failed,setFailed]=useState(false);
 const end=()=>{setBusy(true);setFailed(false);endPortalPairing(p.id).then(onEnded,(e:{status?:number})=>{if(e?.status===404){onEnded();return;}setBusy(false);setFailed(true);});};
 return <Row {...rowProps(`pb:${p.id}`)} label={`Paired ${day(p.created_unix)}`} value={p.expired?'Expired':`Until ${day(p.expires_unix)}`}>
  <p>{`${p.last_used_unix?`Last used ${day(p.last_used_unix)}.`:'Not used yet.'} Paired with your approval key ending ${p.owner.slice(-4)}. It shows your Orbit and can pause it.`}</p>
  {failed&&<p className="v-warnp">That didn’t work. Please try again.</p>}
  <Do><button type="button" className="v-btn" disabled={busy} onClick={end}>{busy?'Unpairing…':'Unpair this browser'}</button></Do>
 </Row>;
}

/** One row: none, one, or a group of paired browsers. A failed read says so and offers Try again. */
export function PairedBrowsers({pairings,failed,rowProps,onChanged}:{pairings:PortalPairing[]|null;failed:boolean;rowProps:RowProps;onChanged:()=>void}) {
 if(!pairings){
  if(!failed)return null;
  return <Row {...rowProps('pb-unread')} label="Paired browsers" value="Couldn’t check" mark="todo"><Do><button type="button" className="v-btn" onClick={onChanged}>Try again</button></Do></Row>;
 }
 if(!pairings.length)return <Row {...rowProps('pb-none')} label="Paired browsers" value="None"><p>No browser is paired.</p></Row>;
 return <RowGroup id="g-paired" label="Paired browsers" value={`${pairings.length} paired`}>{pairings.map(p=><Pairing key={p.id} p={p} rowProps={rowProps} onEnded={onChanged}/>)}</RowGroup>;
}
