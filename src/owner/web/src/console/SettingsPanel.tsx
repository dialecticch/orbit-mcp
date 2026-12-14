import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import type {SafeScope} from './ownerNavigation';
export type SettingsSection='safe'|'networks'|'recovery'|'risk'|'feeds'|'swappers'|'safe-api-key';
import { useEffect, useRef, useState } from 'react';
import { MaskedUrlInput } from '../wizard/MaskedUrlInput';
import { SafeServiceKeyPanel } from './SafeServiceKeyPanel';
import { getRpcSettings, saveRpcSettings, getGlobalMandate, type GlobalMandateInfo, type RpcSettingsOverview, type RpcSettingsRow } from '../api';
import { RecoveryBackup } from '../wizard/RecoveryBackup';
import type {ModuleReview} from '../api';
import { ModuleSettingsPanel } from './ModuleSettingsPanel';
import { SafeSettingsPanel } from './SafeSettingsPanel';
import { MandatePanel } from './MandatePanel';

/** The endpoint line from the last health read: never "Connected" while the last read failed. */
export function endpointStatus(row:{active_endpoints:string[];reachable:boolean|null}):string {
 const n=row.active_endpoints.length;
 if(!n)return 'Not connected · no endpoints';
 if(row.reachable===false)return 'Not reachable right now';
 const count=`${n} endpoint${n===1?'':'s'}`;
 return row.reachable===true?`Connected · ${count}`:`Not checked yet · ${count}`;
}
const SAVE_FAILED='Couldn’t save these endpoints.';
/** A signature Orbit refused: for these its answer's text is one of Orbit's own owner sentences. */
const REFUSED_SIGNATURE=new Set(['owner_signature_invalid','owner_signature_unreadable','confirmation_expired','confirmation_unknown','confirmation_changed','no_common_owner']);
const text=(v:unknown):string|null=>typeof v==='string'&&v.trim()?v:null;
/** Orbit's own sentence for a refused save, when its answer carries one; every other failure keeps the page's line. */
function refusalSentence(e:unknown):string|null {
 const {status,body}=(e??{}) as {status?:number;body?:{sentence?:unknown;code?:unknown;error?:unknown}};
 if(status===422)return text(body?.sentence);
 if(status===403&&typeof body?.code==='string'&&REFUSED_SIGNATURE.has(body.code))return text(body.error);
 return null;
}
export function RpcEditor({row,revision,onSaved,notice,changedOutside}: {row:RpcSettingsRow;revision:string;onSaved:(notice?:string)=>void;notice?:string;changedOutside?:string}) {
 const [editing,setEditing]=useState(false),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 const [values,setValues]=useState<(string|{retain_index:number})[]>([]);
 const begin=()=>{setValues(row.saved_endpoints.map((_,retain_index)=>({retain_index})));setError(null);setEditing(true);};
 const save=async()=>{setBusy(true);setError(null);try{const saved=await saveRpcSettings(row.chain,values,revision);setEditing(false);setValues([]);onSaved(saved.notice);}catch(e){setError(refusalSentence(e)??SAVE_FAILED);}finally{setBusy(false);}};
 return <div className="card"><div className="pr-head"><strong>{chainName(row.chain)}</strong>{!editing&&<button disabled={!row.editable} onClick={begin}>Edit</button>}</div>
  {!editing&&<><p className="muted small" role="status">{endpointStatus(row)}</p>{(row.not_approved||row.awaiting_owner)&&changedOutside?<p className="muted small" role="status">{changedOutside}</p>:row.activation_pending&&<p role="status">Saved. Restart Orbit to use the new endpoints.</p>}{notice&&<p className="small" role="status">{notice}</p>}</>}
  {editing&&<><p className="small">Each endpoint must answer for {chainName(row.chain)}. Unchanged endpoints stay private.</p>
    {values.map((v,i)=><div className="field" key={i}><label htmlFor={`rpc-${row.chain}-${i}`}>Endpoint {i+1}</label><div className="actions">{typeof v==='string'?<MaskedUrlInput id={`rpc-${row.chain}-${i}`} disabled={busy} value={v} aria-label={`Full connection address ${i+1}`} toggleClassName="" onChange={e=>setValues(old=>old.map((v,j)=>j===i?e.target.value:v))}/>:<span id={`rpc-${row.chain}-${i}`}>{row.saved_endpoints[v.retain_index]} · unchanged <button disabled={busy} onClick={()=>setValues(old=>old.map((v,j)=>j===i?'':v))}>Replace</button></span>}<button disabled={busy||values.length===1} onClick={()=>setValues(old=>old.filter((_,j)=>j!==i))}>Remove</button></div></div>)}
    <button disabled={busy||values.length>=8} onClick={()=>setValues(v=>[...v,''])}>Add fallback endpoint</button>
    <p className="small">Every endpoint is checked before saving. Restart Orbit to use the new endpoints.</p>
    <div className="actions"><button className="primary" disabled={busy||!values.length||values.some(v=>typeof v==='string'&&!v.trim())} onClick={save}>{busy?'Checking…':'Save'}</button><button disabled={busy} onClick={()=>{setEditing(false);setValues([]);setError(null);}}>Cancel</button></div>
  </>}{error&&<Trouble sentence={error} primary={{label:"Try again",onClick:()=>void save()}}/>}
 </div>;
}
/** `bare`: render one section only, without the panel's own heading and sub-nav (Settings items own the navigation). */
export function SettingsPanel({safe,onApprovals,navigation,onStage,bare=false}: {onStage?:(review:ModuleReview)=>Promise<void>;safe:string|null;onApprovals:()=>void;navigation?:{section:SettingsSection;onChange:(section:SettingsSection)=>void};bare?:boolean}) {
 const [localSection,setLocalSection]=useState('safe'),[rpc,setRpc]=useState<RpcSettingsOverview|null>(null),[error,setError]=useState<string|null>(null),[refresh,setRefresh]=useState(0),[notices,setNotices]=useState<Record<string,string>>({});
 const section=navigation?.section??localSection;
 const setSection=(value:SettingsSection)=>navigation?navigation.onChange(value):setLocalSection(value);
 useEffect(()=>{let live=true;setRpc(null);getRpcSettings().then(v=>{if(live){setRpc(v);setError(null);}}).catch(()=>live&&setError('Network connection settings are unavailable. Refresh to try again.'));return()=>{live=false;};},[refresh]);
 return <section data-console-panel="settings">{!bare&&<h2>Settings</h2>}{!bare&&<nav className="console-nav" aria-label="Settings sections">{[['safe','Wallet'],['networks','Networks'],['recovery','Recovery'],['swappers','Swappers'],['safe-api-key','Safe API key']].map(([id,label])=><button key={id} className={section===id?"selected":""} aria-pressed={section===id} onClick={()=>setSection(id as SettingsSection)}>{label}</button>)}</nav>}
  {section==='safe-api-key'&&<SafeServiceKeyPanel/>}
  {section==='safe'&&<SafeSettingsPanel key={safe??'none'} safe={safe}/>}
  {section==='networks'&&<><button onClick={()=>setRefresh(v=>v+1)}>Refresh settings</button>{error&&<Trouble sentence="Couldn’t read network settings." primary={{label:"Refresh",onClick:()=>setRefresh(v=>v+1)}}/>}{!rpc&&!error&&<p role="status">Reading network settings…</p>}{rpc?.environment_managed&&<p>Network connections are managed by the host environment.</p>}{rpc?.rows.map(row=><RpcEditor key={`${row.chain}:${rpc.revision}`} row={row} revision={rpc.revision} notice={notices[row.chain]} changedOutside={row.not_approved||row.awaiting_owner?rpc.notice:undefined} onSaved={notice=>{setNotices(old=>{const next={...old};if(notice)next[row.chain]=notice;else delete next[row.chain];return next;});setRefresh(v=>v+1);}}/>)}{rpc&&!rpc.rows.length&&<p>No network connections are configured.</p>}</>}
  {section==='recovery'&&<RecoveryBackup settings/>}
  {(section==='feeds'||section==='swappers')&&<ModuleSettingsPanel key={`${safe}:${section}`} safe={safe} kind={section} onStage={onStage}/>}
  {section==='risk'&&<MandateSettings onApprovals={onApprovals}/>}
 </section>;
}

export function MandateCoverage({active,scope}:{active:GlobalMandateInfo;scope?:SafeScope}) {
 const coverage=active.coverage;
 const row=scope?coverage?.safes.find(row=>row.safe===scope.safe&&row.chain_id===scope.chainId&&row.address.toLowerCase()===scope.address.toLowerCase()):undefined;
 const status=coverage?.verification==='active_signed_scope'?row?.status:'unknown';
 return <>
  {/* The same five facts without "fleet", "scope" or "coverage".
      They are our words for our data model; the reader's question is only
      ever "do these limits apply to this Safe?". "Mandate" stays -- it is the
      product's own idea and the thing they signed. */}
  {scope&&<p role="status" className="small">{status==='uncovered'?`These limits do not apply to this wallet. Mandate v${active.version} was signed for your other wallets.`:status==='covered'?'These limits apply to this wallet.':'Whether these limits apply to this wallet could not be verified, so do not assume they do.'}</p>}
  {coverage?.status==='partial'&&<Trouble sentence={`These limits do not apply to every wallet. Not covered: ${coverage.uncovered_safes.join(', ')}.`}/>}
  {(!coverage||coverage.status==='unknown')&&<Trouble sentence="Which wallets these limits apply to could not be verified. Refresh before relying on them."/>}
 </>;
}

export function MandateSettings({onApprovals:_onApprovals,onProposed,scope}:{onApprovals:()=>void;onProposed?:(id:string)=>void;scope?:SafeScope}) {
 const [active,setActive]=useState<GlobalMandateInfo|null>(null),[error,setError]=useState(false),[revision,setRevision]=useState(0);
 const fieldsRef=useRef<HTMLDivElement>(null);
 // Said only when the server confirms no Safe has limits of its own.
 const unlimited=!!active&&!active.active&&active.schema==='per_chain'&&active.per_safe_limits===false;
 const setLimits=()=>{const el=fieldsRef.current;el?.scrollIntoView?.({behavior:'smooth',block:'start'});(el?.querySelector('input,select,textarea') as HTMLElement|null)?.focus();};
 useEffect(()=>{let live=true;setActive(null);setError(false);getGlobalMandate().then(value=>live&&setActive(value)).catch(()=>live&&setError(true));return()=>{live=false;};},[revision]);
 // One surface, rows editable in place with no separate edit step; the owners' signature is the only consent.
 return <div data-mandate-surface="editing"><div className="pr-head"><h3>Agent mandate</h3><button onClick={()=>setRevision(v=>v+1)}>Refresh</button></div>
 {!active&&!error&&<p role="status">Reading active limits…</p>}{error&&<Trouble sentence="Active limits couldn’t be read." primary={{label:"Refresh",onClick:()=>setRevision(v=>v+1)}}/>}
 {active?.active&&<><MandateCoverage active={active} scope={scope}/><p className="small muted">Global mandate v{active.version} · {(active.safes??[]).join(', ')}{active.activated_at?` · Signed ${new Date(active.activated_at).toLocaleDateString()}`:''}</p></>}
 {unlimited&&<div role="status"><p>No limits are set yet, so your agent’s transfers and swaps have no amount limit.</p><div className="actions"><button className="primary" onClick={setLimits}>Set limits</button></div></div>}
 {active&&!active.active&&!unlimited&&<p>{active.schema==='per_chain'?'Global limits are not configured.':active.explanation}</p>}
 {active&&<div ref={fieldsRef}><MandatePanel key={revision} settingsView onProposed={onProposed}/></div>}
 </div>;
}
