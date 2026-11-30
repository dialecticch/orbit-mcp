import {Address} from '../wizard/Address';
import {SignedSteps} from './SignedSteps';
import {useEffect,useRef,useState} from 'react';
import {consoleCall} from '../api';
import {validGasDecimal} from '../wizard/GasTopUp';

export interface CoreHypeBatch {safe_tx_hash:string;nonce:number;amount_hype:string;unwrap_hype:string;before_core_hype_units:string|null;steps:string;calls:string[];tx_builder_json:string;simulation:string;created_at_ms:number}
export interface CoreHypeStatus {
 route:string;safe:string;safe_address:string;chain:string;route_available:boolean;
 status:'none'|'awaiting_owner_execution'|'executed'|'superseded';message:string;used_for:string;
 core_hype?:{units:string;observed_at_ms:number}|null;batch?:CoreHypeBatch|null;execution?:unknown;
 safe_url:string|null;import_hint:string;prepared?:boolean;
}
const SCALE=10n**18n;
const toUnits=(value:string):bigint|null=>{if(!/^\d+(\.\d{1,18})?$/.test(value))return null;const [whole,fraction='']=value.split('.');return BigInt(whole)*SCALE+BigInt(fraction.padEnd(18,'0'));};
const fromUnits=(units:bigint)=>{const whole=units/SCALE,fraction=(units%SCALE).toString().padStart(18,'0').replace(/0+$/,'');return fraction?`${whole}.${fraction}`:`${whole}`;};
/** Current Core HYPE plus the amount, as decimal strings; null when either is unreadable. */
export function expectedAfter(current:string|null|undefined,amount:string):string|null {
 const a=current==null?null:toUnits(current),b=toUnits(amount);
 return a===null||b===null?null:fromUnits(a+b);
}
const GENERIC_STEPS='One owner batch: unwrap WHYPE to your wallet when needed, then send HYPE from your wallet to HyperCore.';
/** The prepared batch's own sentence while it is pending; the generic one before and after. */
export function coreHypeSteps(status:CoreHypeStatus):string {return status.status==='awaiting_owner_execution'&&status.batch?.steps?status.batch.steps:GENERIC_STEPS;}
/** A rendered call line as a step label: the unwrap or the send, with the technical line kept beneath. */
export function stepLabel(call:string,batch:CoreHypeBatch):string {return /native value/.test(call)?`Send ${batch.amount_hype} HYPE to HyperCore`:`Unwrap ${batch.unwrap_hype} WHYPE to your wallet`;}

export function CoreHypeTopUp({safe,safeAddress,chainId}:{safe:string;safeAddress:string;chainId:number}) {
 const [status,setStatus]=useState<CoreHypeStatus|null>(null);
 const [amount,setAmount]=useState('');
 const [busy,setBusy]=useState(false);
 const [error,setError]=useState<string|null>(null);
 const alive=useRef(true);
 const identity={safe,expected_safe:safeAddress,expected_chain_id:chainId};
 const accept=(next:CoreHypeStatus)=>{if(next.safe!==safe||next.safe_address.toLowerCase()!==safeAddress.toLowerCase())throw new Error('The status belongs to another wallet.');setStatus(next);};
 const read=async()=>{setBusy(true);setError(null);try{const next=await consoleCall<CoreHypeStatus>('get_core_hype_top_up_status',identity);if(alive.current)accept(next);}catch(e){if(alive.current)setError(e instanceof Error?e.message:String(e));}finally{if(alive.current)setBusy(false);}};
 const prepare=async()=>{setBusy(true);setError(null);try{const next=await consoleCall<CoreHypeStatus>('prepare_core_hype_top_up',{...identity,amount_hype:amount});if(alive.current)accept(next);}catch(e){if(alive.current)setError(e instanceof Error?e.message:String(e));}finally{if(alive.current)setBusy(false);}};
 useEffect(()=>{alive.current=true;void read();return()=>{alive.current=false;};},[safe,safeAddress,chainId]);
 function download(batch:CoreHypeBatch) {
  const url=URL.createObjectURL(new Blob([batch.tx_builder_json],{type:'application/json'}));
  const a=document.createElement('a');a.href=url;a.download=`${safe}-core-hype-top-up.json`;a.click();URL.revokeObjectURL(url);
 }
 const current=status?.core_hype?.units??null;
 const validAmount=validGasDecimal(amount);
 const after=validAmount?expectedAfter(current,amount):null;
 const pending=status?.status==='awaiting_owner_execution';
 return <section className="op-card" aria-label="Top up Core HYPE" data-console-panel="core-hype-top-up">
  <div className="op-section-head"><h3>Top up Core HYPE</h3></div>
  {!status&&!error&&<p className="op-caption" role="status">Reading the wallet's Core HYPE…</p>}
  {status&&status.route_available&&<>
   <p>Your wallet sends HYPE to HyperCore itself, so the credit lands on your wallet's Core account. Orbit prepares one batch for you to review and execute. {coreHypeSteps(status)} Orbit does not execute this; you do.</p>
   <dl className="readable-details">
    <div><dt>Wallet</dt><dd><Address value={status.safe_address} label="Wallet" chain="hyperevm"/></dd></div>
    <div><dt>Amount</dt><dd>{pending&&status.batch?`${status.batch.amount_hype} HYPE`:<input className="wz-input" inputMode="decimal" aria-label="Amount of HYPE" value={amount} disabled={busy} onChange={e=>setAmount(e.target.value)} placeholder="0.05"/>}</dd></div>
    <div><dt>Current Core HYPE</dt><dd>{current===null?'Unavailable':`${current} HYPE`}</dd></div>
    <div><dt>Expected Core HYPE after execution</dt><dd>{pending&&status.batch?(expectedAfter(status.batch.before_core_hype_units,status.batch.amount_hype)===null?'Unavailable':`${expectedAfter(status.batch.before_core_hype_units,status.batch.amount_hype)} HYPE`):after===null?'Enter an amount':`${after} HYPE`}</dd></div>
    <div><dt>Used for</dt><dd>{status.used_for}</dd></div>
   </dl>
   {status.status==='executed'&&<p role="status">{status.message}</p>}
   {status.status==='superseded'&&<p role="status">{status.message}</p>}
   {pending&&status.batch&&<>
    <p role="status">A Core HYPE top-up is waiting for you. Execute or discard it in your Safe app before preparing another.</p>
    <p className="op-caption">{status.message} · Batch reference <code>{status.batch.safe_tx_hash}</code> · {status.batch.simulation}</p>
    <SignedSteps steps={status.batch.calls.map(call=>({label:stepLabel(call,status.batch!),technical:[{label:'Step',value:call}]}))}/>
    <p className="op-caption">On HyperEVM: {status.import_hint}</p>
    <button className="wz-primary" disabled={busy} onClick={()=>download(status.batch!)}>Download owner batch</button>
    {status.safe_url&&<a href={status.safe_url} target="_blank" rel="noopener noreferrer">Open your wallet</a>}
    <button className="wz-ghost" disabled={busy} onClick={()=>void read()}>Check execution</button>
   </>}
   {!pending&&<button className="wz-primary" disabled={busy||!validAmount} onClick={()=>void prepare()}>{busy?'Preparing…':'Review wallet batch'}</button>}
   {amount&&!validAmount&&<p role="alert">Enter a positive amount of HYPE with at most 18 decimal places.</p>}
  </>}
  {status&&!status.route_available&&<p className="op-caption">{status.message}</p>}
  {error&&<p role="alert">{error}</p>}
 </section>;
}
