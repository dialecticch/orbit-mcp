// The guardian ran out of gas. Orbit's prepare_watchdog answers `needs_gas` with its own words
// and the protection plan. Settings › Protection shows those words, the plan's amount and fee (Orbit's plain figures,
// never a page guess) and one "Approve and turn on protection". The click is the consent: it sends exactly the plan's
// revision (enable_guardian_protection), then starts the watchdog again (prepare_watchdog). Nothing is sent before it,
// and never over a request still being confirmed. A payment that is still open can only be sent again, on Check again.
import {useEffect,useRef,useState} from 'react';
import {consoleCall,type WatchdogIdentity} from '../api';
import {openTransfer,transferWords,SEE_TRANSFER} from '../wizard/openTransfer';
import {txExplorerUrl} from '../wizard/timeline';

export interface TopUpPlan {revision:string;available:boolean;route?:string;lastEnable?:string;scope?:{chain:string};/** The open payment and what the network knows about it (see openTransfer.ts). */ transactionHash?:string;transfer_state?:string;expires_at?:number;plain?:{amount?:string|null;estimatedFee?:string|null;/** The most this approval can send. */ atMost?:string|null}|null}
const refusalWords=(e:unknown):string=>{
 const x=e as {status?:number;data?:{owner_words?:unknown};body?:{data?:{owner_words?:unknown}}}|null;
 const w=x?.body?.data?.owner_words??x?.data?.owner_words;
 return typeof w==='string'&&w.trim()?w.trim():'Protection wasn’t turned on. Check the amount again; nothing was sent twice.';
};

const planChanged=(e:unknown)=>{const x=e as {data?:{code?:unknown};body?:{data?:{code?:unknown}}}|null;return (x?.body?.data?.code??x?.data?.code)==='protection_plan_changed';};

export function ProtectionTopUp({identity,words,plan,note,onDone,onCheck,onPlanChanged}:{identity:WatchdogIdentity;words:string;plan:TopUpPlan|null;/** Why this plan replaced the one just refused. */ note?:string|null;onDone:()=>void;
 /** Orbit refused because the plan changed: read the new one, so the next approval is for the amount shown. Gets Orbit's words. */ onPlanChanged?:(words:string)=>void;
 /** Asks Orbit for the plan again (it rebuilds when the guardian's balance changes); nothing is kept. */ onCheck?:()=>void}){
 const [busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(note??null);
 const sending=useRef(false);
 const inFlight=plan?.lastEnable==='pending'||plan?.lastEnable==='unknown';
 const approve=async()=>{
  if(!plan||!plan.available||inFlight||sending.current)return;
  sending.current=true;setBusy(true);setLine(null);
  try{
   await consoleCall('enable_guardian_protection',{...identity,revision:plan.revision});
   await consoleCall('prepare_watchdog',identity);
   onDone();
  }catch(e){if(onPlanChanged&&planChanged(e))onPlanChanged(refusalWords(e));else setLine(refusalWords(e));}
  finally{sending.current=false;setBusy(false);}
 };
 // Check again on an open payment: read first, then one request for exactly that payment. When the read finds it settled or
 // replaced, nothing is sent and the new state shows.
 const reread=onCheck??onDone;
 const resend=async()=>{
  if(!plan||!openTransfer(plan)||sending.current)return;
  sending.current=true;setBusy(true);setLine(null);
  try{
   const fresh=await consoleCall<TopUpPlan>('get_protection_plan',identity);
   if(openTransfer(fresh)&&fresh.revision===plan.revision)await consoleCall('enable_guardian_protection',{...identity,revision:plan.revision});
   reread();
  }catch{setLine('That step did not complete. Nothing was sent twice.');}
  finally{sending.current=false;setBusy(false);}
 };
 const open=openTransfer(plan)?transferWords(plan):null,url=open?.link&&plan?.scope?.chain?txExplorerUrl(plan.scope.chain,plan.transactionHash!):null;
 const amount=plan?.plain?.amount,fee=plan?.plain?.estimatedFee,atMost=plan?.plain?.atMost;
 return <div className="protection-topup" data-protection-topup="">
  {open?<><p><strong>{open.title}</strong></p><p role="status">{open.line}</p></>:<p role="status">{words}</p>}
  {(amount||fee)&&<dl className="readable-details">{amount&&<div><dt>For your protection wallet</dt><dd>{amount}</dd></div>}{amount&&atMost&&<div><dt>At most with this approval</dt><dd>{atMost}</dd></div>}{fee&&<div><dt>Estimated network fee</dt><dd>{fee}</dd></div>}</dl>}
  {open?<>{url&&<p className="small"><a className="v-link" href={url} target="_blank" rel="noopener noreferrer">{SEE_TRANSFER}</a></p>}<div className="actions"><button type="button" className="primary" disabled={busy} onClick={()=>void resend()}>{busy?'Checking…':'Check again'}</button></div><p className="small muted">{open.hint}</p></>
   :inFlight?<p className="small muted">Your last request to turn on protection is still being confirmed. This usually takes under a minute.</p>
   :plan&&<div className="actions"><button type="button" className="primary" disabled={busy||!plan.available} onClick={()=>void approve()}>{busy?'Turning on protection…':plan.route==='already_funded'?'Turn on protection':'Approve and turn on protection'}</button></div>}
  {line&&<p className="small" role="status">{line}</p>}
  {onCheck&&!open&&<p className="small muted"><button type="button" className="v-link" disabled={busy} onClick={()=>{setLine(null);onCheck();}}>Check again</button></p>}
 </div>;
}

/** The words for a wallet whose protection is off, from the plan's own figure (Orbit's sentence shape for needs_gas). */
export function protectionOffWords(network:string,plan:TopUpPlan|null):string{
 const amount=plan?.plain?.amount;
 if(plan?.route==='already_funded')return `Protection is off on ${network}. Its protection wallet has enough; turn it on to keep watching your wallet.`;
 return amount?`Your protection wallet on ${network} needs network fees to keep protecting your wallet: ${amount}. Approve the top-up to turn protection back on.`
  :`Your protection wallet on ${network} needs network fees to keep protecting your wallet.`;
}

/** How often a plan that can go stale on its own (nothing to send, not sendable, or a request still confirming) is read again. */
export const PROTECTION_PLAN_RECHECK_MS=10_000;
/** How soon the plan is read again after a read that failed. */
export const PROTECTION_PLAN_FAILED_MS=15_000;
const planExpired=(p:TopUpPlan|null,nowMs=Date.now())=>!!p&&typeof p.expires_at==='number'&&p.expires_at*1000<=nowMs;

/** Settings › Protection for a wallet whose protection is off: Orbit's plan read here, its top-up approved here. A plan
 *  this page can't send (the spending plan pays it, or the agent wallet itself is short) goes to the setup step. */
export function ProtectionOffCard({identity,network,onSetup,onChanged}:{identity:WatchdogIdentity;network:string;onSetup:()=>void;onChanged:()=>void}){
 const [plan,setPlan]=useState<(TopUpPlan&{already_approved_by?:string|null})|null>(null),[state,setState]=useState<'reading'|'read'|'failed'>('reading'),[failures,setFailures]=useState(0),[tick,setTick]=useState(0),[note,setNote]=useState<string|null>(null);
 useEffect(()=>{let alive=true;const failed=()=>{setState('failed');setFailures(n=>n+1);};
  // After a failed read the card and its button stay while it is read again.
  setState(s=>s==='failed'?s:'reading');
  consoleCall<TopUpPlan&{already_approved_by?:string|null}>('get_protection_plan',identity).then(p=>{if(alive){const ok=!!p&&typeof p.revision==='string';setPlan(ok?p:null);if(ok)setState('read');else failed();}},()=>{if(alive){setPlan(p=>planExpired(p)?null:p);failed();}});
  return()=>{alive=false;};
 },[identity.safe,identity.expected_chain_id,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 // A plan is never shown past its expiry, and one that says "has enough" (or can't be sent) is read again while shown:
 // fees can rise above the protection wallet's balance at any time.
 useEffect(()=>{
  // Only once the failed read has ended, so never two at once.
  if(state==='failed'){const t=setTimeout(()=>setTick(n=>n+1),PROTECTION_PLAN_FAILED_MS);return()=>clearTimeout(t);}
  if(!plan)return;
  const left=typeof plan.expires_at==='number'?Math.max(0,plan.expires_at*1000-Date.now()):Infinity;
  const short=plan.route==='already_funded'||!plan.available||plan.lastEnable==='pending'||plan.lastEnable==='unknown';
  const wait=Math.max(1_000,Math.min(left,short?PROTECTION_PLAN_RECHECK_MS:Infinity));
  if(!Number.isFinite(wait))return;const t=setTimeout(()=>setTick(n=>n+1),wait);return()=>clearTimeout(t);
 },[plan,state,failures]);
 if((state==='reading'&&!plan)||planExpired(plan))return <p className="small muted" role="status">Checking protection…</p>;
 const viaSetup=state==='failed'||!plan||plan.already_approved_by==='spending_plan'||plan.route==='operator_recovery';
 if(viaSetup)return <div data-protection-setup-off=""><p role="status">{protectionOffWords(network,plan)}</p><div className="actions"><button type="button" className="primary" onClick={onSetup}>Turn on protection</button></div></div>;
 return <ProtectionTopUp key={plan.revision} identity={identity} words={protectionOffWords(network,plan)} plan={plan} note={note} onDone={()=>{setNote(null);setTick(n=>n+1);onChanged();}} onCheck={()=>{setNote(null);setPlan(null);setTick(n=>n+1);}}
  onPlanChanged={words=>{setNote(words);setPlan(null);setTick(n=>n+1);}}/>;
}
