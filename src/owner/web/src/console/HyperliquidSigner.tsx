import {Address} from '../wizard/Address';
import {chainName} from './ChainIcon';
import {useEffect,useRef,useState} from 'react';
import {consoleCall,hyperliquidNoticeSeen,hyperliquidResume,hyperliquidSelfTrading} from '../api';
import {Trouble} from '../wizard/Trouble';

/** Who signs Hyperliquid account actions for this Safe. State comes from the backend, which reads it only from Hyperliquid's extraAgents list. */
export type SignerState='unavailable'|'not_registered'|'registering'|'approved_waiting'|'registered'|'expired'|'stopped'|'read_failed';
export interface SignerBatch {safe_tx_hash:string;nonce:number;signers:{address:string;name:string}[];items:string[];calls:string[];tx_builder_json:string;simulation:string;created_at_ms:number}
export interface SignerStatus {
 route:string;safe:string;safe_address:string;chain:string;chain_id:number|null;route_available:boolean;safe_url:string|null;import_hint?:string;default_name:string;consent_second_line:string;
 owners?:string[];threshold?:number;
 hyperliquid?:{source:'fresh'|'unavailable';observed_at_ms?:number;reason?:string;agents:{address:string;name:string;valid_until_ms?:number|null}[]};
 deregistered?:string[];batch?:SignerBatch|null;batch_status?:string;execution?:unknown;
 state:SignerState;signers:{address:string;name:string;owner:boolean;state:string}[];summary:string;
 prepared?:boolean;message?:string;consent_line?:string[];
 order_check?:OrderCheck;
 /** DIA-3417 (Q6): Orbit's main key is still the wallet's Hyperliquid signer; one approval switches it. */
 orbit_signer?:string|null;switch?:{line:string;note?:string};switch_prepared?:string;switch_partial?:string;
 /** Where Orbit's key for this wallet stands on Hyperliquid, and what to say about it (words from Orbit). No notice: nothing to say. */
 key_life?:{state:'never_registered'|'working'|'expiring_soon'|'expired'|'expiry_unreadable'|'no_longer_listed';notice:{title?:string;text:string;replace:boolean}|null}|null;
 /** A key replacement under way or just done (words from Orbit); shown in place of the notice. */
 key_replacement?:{state:'prepared'|'waiting'|'done';text:string}|null;
}
/** DIA-3417: orders on the wallet's Hyperliquid account that Orbit didn't send (words from Orbit). */
export interface OrderCheck {
 alert?:{title:string;detail:string;count:number;orders?:string[]}|null;
 notice?:{title:string;detail:string;count:number}|null;
 cant_check?:string|null;stopped:boolean;self_trading:boolean;self_trading_words:string;
}
/** The order check's part of the panel: the alert with "I placed these", a stopped key with "Let Orbit use it again", the notice with "Got it", and "I also trade this account myself". */
export function OrderCheckPart({safe,check,onDone}:{safe:string;check:OrderCheck;onDone:()=>void}) {
 const [busy,setBusy]=useState(false);
 const [said,setSaid]=useState<string|null>(null);
 const [error,setError]=useState<string|null>(null);
 const run=async(call:()=>Promise<{sentence:string}>)=>{setBusy(true);setError(null);try{const r=await call();setSaid(r.sentence);onDone();}catch(e){setError(e instanceof Error?e.message:String(e));}finally{setBusy(false);}};
 return <div data-order-check>
  {check.alert&&<div className="wz-stop" role="alert" data-order-alert>
   <h4>{check.alert.title}</h4><p>{check.alert.detail}</p>
   {check.alert.orders&&check.alert.orders.length>0&&<ul data-order-list>{check.alert.orders.map((line,i)=><li key={i}>{line}</li>)}</ul>}
   <button type="button" className="wz-primary" disabled={busy} onClick={()=>void run(()=>hyperliquidResume(safe))}>I placed these</button>
  </div>}
  {!check.alert&&check.stopped&&<button type="button" className="wz-ghost" disabled={busy} onClick={()=>void run(()=>hyperliquidResume(safe))}>Let Orbit use it again</button>}
  {check.notice&&<div data-order-notice>
   <h4>{check.notice.title}</h4><p>{check.notice.detail}</p>
   <button type="button" className="wz-ghost" disabled={busy} onClick={()=>void run(()=>hyperliquidNoticeSeen(safe))}>Got it</button>
  </div>}
  {check.cant_check&&<p className="op-caption">{check.cant_check}</p>}
  <label className="console-context" data-self-trading><input type="checkbox" checked={check.self_trading} disabled={busy} onChange={e=>{const on=e.target.checked;void run(()=>hyperliquidSelfTrading(safe,on));}}/> I also trade this account myself</label>
  <p className="op-caption">{check.self_trading_words}</p>
  {said&&<p role="status">{said}</p>}
  {error&&<p role="alert">{error}</p>}
 </div>;
}
// Must equal DEFAULT_NAME in src/owner/hyperliquid_signer.rs. It is 14 characters so the `-2`, `-3` suffixes still fit inside HyperCore's 16.
export const DEFAULT_SIGNER_NAME='dialectic-safe';
export const POLL_MS=15_000;
/** Addresses in full. */
export const short=(a:string)=>a;
// 16 is HyperCore's limit ("Extra agent name must be between 1 and 16 characters long"). CoreWriter is fire-and-forget,
// so a longer name would succeed on the Safe and do nothing on Hyperliquid. Keep equal to MAX_NAME_LEN in owner/hyperliquid_signer.rs.
export const MAX_SIGNER_NAME=16;
export const validSignerName=(name:string)=>/^[A-Za-z0-9](?:[A-Za-z0-9-]{0,14}[A-Za-z0-9])?$/.test(name)&&name.length<=MAX_SIGNER_NAME;
/** One name per wallet: the base, then -2, -3 (mirrors Orbit). */
export function signerNames(base:string,count:number):string[] {return Array.from({length:count},(_,i)=>i===0?base:`${base}-${i+1}`);}
/** The consent sentence, verbatim, the same words Orbit returns as consent_line. */
// The owner picker lists owners' own wallets: Orbit does not use them, so
// the line makes no promise about Orbit's use (the tool's line for Orbit's
// own wallet adds it).
export function consentLine(wallet:string):string {return `Once you approve, ${wallet.toLowerCase()} can place and close trades and change settings on this wallet's Hyperliquid account directly, without the agent's mandate limits. Anything it does is on you.`;}
export interface PickerRow {address:string;you:boolean;registered:boolean;removed:boolean;checked:boolean;disabled:boolean}
/** The picker rows: every current owner, tagged; a listed or removed wallet cannot be chosen. A 1-of-1 Safe pre-selects its owner. */
export function pickerModel(status:SignerStatus,selected:string[],connected?:string|null):{rows:PickerRow[];sole:boolean;chosen:string[];canContinue:boolean} {
 const owners=status.owners??[];
 const listed=new Set((status.hyperliquid?.agents??[]).map(a=>a.address.toLowerCase()));
 const removed=new Set((status.deregistered??[]).map(a=>a.toLowerCase()));
 const sole=owners.length===1;
 const rows:PickerRow[]=owners.map(address=>{const key=address.toLowerCase();const registered=listed.has(key),gone=removed.has(key);const checked=!registered&&!gone&&(sole||selected.some(s=>s.toLowerCase()===key));return {address,you:!!connected&&connected.toLowerCase()===key,registered,removed:gone,checked,disabled:registered||gone};});
 const chosen=rows.filter(r=>r.checked).map(r=>r.address);
 return {rows,sole,chosen,canContinue:chosen.length>0};
}
/** Refusals Orbit already words for the owner, by their code: the page shows Orbit's sentence as it is, not
 *  the generic line (a waiting removal of Orbit's signer, or one Orbit couldn't read). */
export const SIGNER_REFUSALS_IN_WORDS=new Set(['signer_removal_pending','signer_removal_unreadable']);
/** The refusal's code, from the console route's answer (`data.code`). */
export function refusalCode(e:unknown):string|null {const c=(e as {body?:{data?:{code?:unknown}}})?.body?.data?.code;return typeof c==='string'?c:null;}
/** The sentence and its primary from a backend refusal; the parenthetical technical suffix goes behind the disclosure. */
export function troubleFor(message:string,code:string|null=null):{sentence:string;primary:'picker'|'retry'|'check'|'back';raw:string|null} {
 if(code&&SIGNER_REFUSALS_IN_WORDS.has(code))return {sentence:message,primary:'retry',raw:null};
 const m=message.match(/^(.*?\.)\s*(\(.*\))?\s*$/s);
 const sentence=m?m[1]:message;const raw=m?.[2]?.slice(1,-1)??null;
 if(/isn't an owner of this Safe any more/.test(sentence))return {sentence,primary:'picker',raw};
 if(/couldn't be prepared/.test(sentence))return {sentence:"The registration couldn't be prepared. Nothing was sent.",primary:'retry',raw:raw??message};
 if(/hasn't listed the signer yet/.test(sentence))return {sentence,primary:'check',raw};
 if(/already exists|was a signer before/.test(sentence))return {sentence,primary:'back',raw};
 return {sentence:"The registration couldn't be prepared. Nothing was sent.",primary:'retry',raw:message};
}

export function HyperliquidSigner({safe,safeAddress,chainId,chainLabel,connected}:{safe:string;safeAddress:string;chainId:number;chainLabel?:string;connected?:string|null}) {
 const [status,setStatus]=useState<SignerStatus|null>(null);
 const [phase,setPhase]=useState<'status'|'pick'|'consent'>('status');
 const [selected,setSelected]=useState<string[]>([]);
 const [name,setName]=useState(DEFAULT_SIGNER_NAME);
 const [busy,setBusy]=useState(false);
 const [downloaded,setDownloaded]=useState<string|null>(null);
 const [error,setError]=useState<string|null>(null),[errorCode,setErrorCode]=useState<string|null>(null);
 const alive=useRef(true);
 const identity={safe,expected_safe:safeAddress,expected_chain_id:chainId};
 const accept=(next:SignerStatus)=>{if(next.safe!==safe||next.safe_address.toLowerCase()!==safeAddress.toLowerCase())throw new Error('The status belongs to another wallet.');setStatus(next);};
 const read=async()=>{setBusy(true);try{const next=await consoleCall<SignerStatus>('get_hyperliquid_signer_status',identity);if(alive.current){accept(next);setError(null);}}catch(e){if(alive.current){setError(e instanceof Error?e.message:String(e));setErrorCode(null);}}finally{if(alive.current)setBusy(false);}};
 useEffect(()=>{alive.current=true;void read();return()=>{alive.current=false;};},[safe,safeAddress,chainId]);
 useEffect(()=>{if(!status||!(status.state==='registering'||status.state==='approved_waiting'))return;const t=setInterval(()=>{void read();},POLL_MS);return()=>clearInterval(t);},[status?.state,safe]);
 const prepare=async(wallets:string[],replace=false)=>{setBusy(true);setError(null);setErrorCode(null);try{const next=await consoleCall<SignerStatus>('prepare_hyperliquid_signer',replace?{...identity,wallets,replace:true}:{...identity,wallets,name});if(alive.current){accept(next);setPhase('status');}}catch(e){if(alive.current){setError(e instanceof Error?e.message:String(e));setErrorCode(refusalCode(e));}}finally{if(alive.current)setBusy(false);}};
 function download(batch:SignerBatch){const url=URL.createObjectURL(new Blob([batch.tx_builder_json],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=`${safe}-hyperliquid-signer.json`;a.click();URL.revokeObjectURL(url);setDownloaded(batch.safe_tx_hash);}
 if(!status&&!error)return <section className="op-card" aria-label="Hyperliquid signer" data-console-panel="hl-signer"><h3>Hyperliquid signer</h3><p className="op-caption" role="status">Checking who can sign for this wallet on Hyperliquid…</p></section>;
 if(status&&!status.route_available)return null;
 const picker=status?pickerModel(status,selected,connected):null;
 const names=picker?signerNames(name,picker.chosen.length):[];
 const trouble=error?troubleFor(error,errorCode):null;
 const retry=()=>{setError(null);setErrorCode(null);};
 // The key's standing: a replacement under way speaks in place of the notice. With Replace key on offer it is the one
 // action, so the switch and the expired state's Register a signer step aside.
 const replacement=status?.key_replacement??null;
 const notice=replacement?null:status?.key_life?.notice??null;
 const replaceKey=!!notice?.replace&&!!status?.orbit_signer;
 // The summary speaks of registering a signer; beside a notice that offers a replacement, or a replacement that
 // waits, it would say something else about the same key.
 const quietSummary=(!!notice?.replace&&status?.state!=='registered')||replacement?.state==='waiting';
 return <section className="op-card" aria-label="Hyperliquid signer" data-console-panel="hl-signer" data-signer-state={status?.state}>
  <div className="op-section-head"><h3>Hyperliquid signer</h3>{status?.state==='registered'&&<span className="op-pill" data-pill="registered">Registered</span>}</div>
  {trouble&&<Trouble sentence={trouble.sentence} primary={trouble.primary==='picker'?{label:'Back to picker',onClick:()=>{retry();setPhase('pick');}}:trouble.primary==='retry'?{label:'Try again',onClick:retry}:trouble.primary==='check'?{label:'Check again',onClick:()=>{retry();void read();}}:{label:'Back',onClick:()=>{retry();setPhase('pick');}}}/>}
  {status&&phase==='status'&&!trouble&&<>
   {!quietSummary&&<p role="status" data-signer-summary>{status.summary}</p>}
   {status.order_check&&<OrderCheckPart safe={safe} check={status.order_check} onDone={()=>void read()}/>}
   {notice&&<div data-key-notice={status.key_life?.state}>
    {notice.title&&<h4>{notice.title}</h4>}<p>{notice.text}</p>
    {replaceKey&&<button type="button" className="wz-primary" disabled={busy} onClick={()=>void prepare([status.orbit_signer!],true)}>Replace key</button>}
   </div>}
   {replacement&&!(replacement.state==='prepared'&&status.switch_partial)&&<p role="status" data-key-replacement={replacement.state}>{replacement.text}</p>}
   {(status.state==='not_registered'||status.state==='expired')&&!replaceKey&&<button type="button" className="wz-primary" disabled={busy} onClick={()=>{setSelected([]);setPhase('pick');}}>Register a signer</button>}
   {status.switch&&status.orbit_signer&&status.state!=='registering'&&!replaceKey&&<div data-signer-switch>
    <p>{status.switch.line}</p>
    <button type="button" className="wz-ghost" disabled={busy} onClick={()=>void prepare([status.orbit_signer!])}>Switch to a separate key</button>
   </div>}
   {status.state==='registering'&&status.batch&&<>
    {status.switch_prepared&&<p data-switch-prepared>{status.switch_prepared}</p>}
    {status.switch_partial&&<p role="alert" data-switch-partial>{status.switch_partial}</p>}
    <ol className="op-caption">{status.batch.items.map(item=><li key={item}>{item}</li>)}</ol>
    <p className="op-caption">{status.import_hint} Batch reference <code>{status.batch.safe_tx_hash}</code> · {status.batch.simulation}</p>
    <button type="button" className={downloaded===status.batch.safe_tx_hash?'wz-ghost':'wz-primary'} disabled={busy} onClick={()=>download(status.batch!)}>{downloaded===status.batch.safe_tx_hash?'Download batch again':'Download batch'}</button>
    {status.safe_url&&<a className="wz-ghost" href={status.safe_url} target="_blank" rel="noopener noreferrer">Open your wallet</a>}
    <button type="button" className="wz-ghost" disabled={busy} onClick={()=>void read()}>Check again</button>
   </>}
   {(status.state==='approved_waiting'||status.state==='read_failed')&&<button type="button" className="wz-ghost" disabled={busy} onClick={()=>void read()}>Check again</button>}
   {status.state==='registered'&&<>
    <ul className="op-caption" data-signer-list>{status.signers.map(s=><li key={s.address}>{s.name||'unnamed'} · {short(s.address)} ({s.owner?'approval key':'not an approval key'}){s.state!=='registered'?` · ${s.state==='approved_waiting'?'waiting for Hyperliquid':'registering'}`:''}</li>)}</ul>
    <button type="button" className="wz-ghost" disabled={busy} onClick={()=>{setSelected([]);setPhase('pick');}}>Add another signer</button>
   </>}
  </>}
  {status&&picker&&phase==='pick'&&!trouble&&<div className="wz-stop" data-stop="hl-signer-pick">
   <h2 className="wz-h">Who signs for this wallet on Hyperliquid?</h2>
   <p className="wz-lede">Pick the approval key that will adjust leverage and margin for this wallet. It signs those changes itself, so pick the one you trade with.</p>
   <div className="permission-list">{picker.rows.map(row=><label className="console-context" key={row.address}>
    <input type={picker.sole?'radio':'checkbox'} name="hl-signer-wallet" checked={row.checked} disabled={row.disabled||picker.sole} onChange={e=>setSelected(list=>e.target.checked?[...list,row.address]:list.filter(a=>a.toLowerCase()!==row.address.toLowerCase()))}/>
    <Address value={row.address} label="Signer"/>{row.you&&<span className="op-pill">you</span>}{row.registered&&<span className="op-pill" data-pill="already">Already registered</span>}{row.removed&&<span className="op-pill" data-pill="removed">Removed before</span>}
   </label>)}</div>
   <label className="wz-field">Signer name<input className="wz-input" value={name} onChange={e=>setName(e.target.value)} aria-label="Signer name"/></label>
   <p className="wz-small">Hyperliquid shows this name next to the signer. Unnamed signers replace each other, so keep a name.{names.length>1&&<> Names: {names.join(', ')}.</>}</p>
   {!names.every(validSignerName)&&<p role="alert">Use letters, digits and dashes, up to {MAX_SIGNER_NAME} characters — Hyperliquid's limit. {picker.chosen.length>1?'Each further approval key adds -2, -3 to this name, so leave room for it.':''}</p>}
   <button type="button" className="wz-primary" disabled={!picker.canContinue||!names.every(validSignerName)} onClick={()=>setPhase('consent')}>Continue</button>
   <button type="button" className="wz-ghost" onClick={()=>setPhase('status')}>Not now</button>
  </div>}
  {status&&picker&&phase==='consent'&&!trouble&&<div className="wz-stop" data-stop="hl-signer-consent">
   <h2 className="wz-h">Let this approval key trade your wallet's Hyperliquid account.</h2>
   <dl className="readable-details">
    <div><dt>Wallet</dt><dd>{safe} · {chainLabel??chainName(status.chain)}</dd></div>
    <div><dt>{picker.chosen.length>1?'Approval keys':'Approval key'}</dt><dd>{picker.chosen.map(a=><code key={a}>{a}<br/></code>)}</dd></div>
    <div><dt>Name</dt><dd>{names.join(', ')}</dd></div>
   </dl>
   {picker.chosen.map(a=><p key={a} data-consent-line>{consentLine(a)}</p>)}
   <p className="wz-small">{status.consent_second_line}</p>
   <button type="button" className="wz-primary" disabled={busy} onClick={()=>void prepare(picker.chosen)}>{busy?'Preparing…':'Prepare owner approval'}</button>
   <button type="button" className="wz-ghost" disabled={busy} onClick={()=>setPhase('pick')}>Back</button>
  </div>}
 </section>;
}
