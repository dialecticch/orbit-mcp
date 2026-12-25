// The guardian ran out of gas. Orbit's prepare_watchdog answers `needs_gas` with its own words
// and the protection plan. Settings › Protection shows those words, the plan's amount and fee (Orbit's plain figures,
// never a page guess) and one "Approve and turn on protection". The click is the consent: it sends exactly the plan's
// revision (enable_guardian_protection), then starts the watchdog again (prepare_watchdog). Nothing is sent before it,
// and never over a request still being confirmed. A payment that is still open can only be sent again, on Check again.
import {OrbitSilent,STEP_MAYBE,STEP_UNCONFIRMED,lostAnswer,noAnswer} from '../transport';
import {useEffect,useRef,useState} from 'react';
import {consoleCall,type WatchdogIdentity} from '../api';
import {checksEnded,earlierTopUpWords,isReplacement,openTransfer,requestOpen,shownPlan,topUpWaitWords,transferWords,type ClosePayment,type EarlierTopUp,type WaitingForTopUp,NOT_ON_YET_TITLE,SEE_TRANSFER,PLAN_SLOW,TOP_UP_WAIT_RECHECK_MS} from '../wizard/openTransfer';
import {TopUpWaitWords} from '../wizard/TopUpWaitWords';
import {txExplorerUrl} from '../wizard/timeline';

export interface TopUpPlan {revision:string;available:boolean;/** An earlier top-up that can still arrive, on a plan that pays again. */earlier_top_up?:EarlierTopUp|null;/** Orbit goes on by itself once an earlier top-up has settled. */waiting_for_top_up?:WaitingForTopUp|null;route?:string;lastEnable?:string;scope?:{chain:string;safe?:string;chainId?:number;address?:string};/** The open payment and what the network knows about it (see openTransfer.ts). */ transactionHash?:string;transfer_state?:string;/** Orbit no longer checks the open payment by itself; `reason` says so. */ start_checks_ended?:boolean;/** Another action went ahead of the payment; Orbit waits for the network and never sends this one again. */ payment_waits?:boolean;/** A network connection doesn't answer, so the open payment can't end; `reason` has the words where protection is off. */ connections_silent?:{names?:string[];words:string}|null;/** Orbit's offer of a new payment in place of the open one (see `shownPlan`). */ offer?:TopUpPlan|null;offered?:boolean;replaces?:{revision?:string;words?:string}|null;close_payment?:ClosePayment|null;payment_open?:boolean;closing?:string;watchdog_start_failed?:boolean;reason?:string;expires_at?:number;plain?:{amount?:string|null;estimatedFee?:string|null;/** The most this approval can send. */ atMost?:string|null}|null}
/** The plan is for exactly the wallet on screen: its name, address and network. One that doesn't say so counts as another
 *  wallet's: it isn't shown, nothing is sent for it, and it is read again. */
export const planIsFor=(plan:TopUpPlan|null|undefined,identity:WatchdogIdentity):boolean=>!!plan?.scope&&plan.scope.safe===identity.safe&&plan.scope.chainId===identity.expected_chain_id&&plan.scope.address?.toLowerCase()===identity.expected_safe.toLowerCase();
/** The most one approval can send, said before the button; nothing when it is the amount itself. */
export const atMostLine=(amount?:string|null,atMost?:string|null):string|null=>atMost&&atMost!==amount?`At most ${atMost}, if the network fee rises or your agent wallet has more gas.`:null;
const refusalWords=(e:unknown,on=false):string=>{
 const x=e as {status?:number;data?:{owner_words?:unknown};body?:{data?:{owner_words?:unknown}}}|null;
 const w=x?.body?.data?.owner_words??x?.data?.owner_words;
 if(lostAnswer(e))return STEP_UNCONFIRMED;
 return typeof w==='string'&&w.trim()?w.trim():on?'That step did not complete. Nothing was sent twice.':'Protection wasn’t turned on. Check the amount again; nothing was sent twice.';
};

const planChanged=(e:unknown)=>{const x=e as {data?:{code?:unknown};body?:{data?:{code?:unknown}}}|null;return (x?.body?.data?.code??x?.data?.code)==='protection_plan_changed';};

export function ProtectionTopUp({identity,words,plan,note,on=false,onDone,onCheck,onPlanChanged}:{identity:WatchdogIdentity;words:string;plan:TopUpPlan|null;/** Protection was seen on: nothing here says that it's off or that this turns it on; the button only pays the network fees. */ on?:boolean;/** Why this plan replaced the one just refused. */ note?:string|null;onDone:()=>void;
 /** Orbit refused because the plan changed: read the new one, so the next approval is for the amount shown. Gets Orbit's words. */ onPlanChanged?:(words:string)=>void;
 /** Asks Orbit for the plan again (it rebuilds when the guardian's balance changes); nothing is kept. */ onCheck?:()=>void}){
 const [busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(note??null);
 const sending=useRef(false);
 const inFlight=requestOpen(plan),reread=onCheck??onDone;
 const approve=async()=>{
  if(!plan||!plan.available||inFlight||sending.current)return;
  if(!planIsFor(plan,identity)){reread();return;}
  sending.current=true;setBusy(true);setLine(null);
  try{
   await consoleCall('enable_guardian_protection',{...identity,revision:plan.revision,...(isReplacement(plan)?{replaces:plan.replaces!.revision}:{})});
   // Running protection needs no start. If a person turned it off meanwhile, this press must not turn it on again.
   if(!on)await consoleCall('prepare_watchdog',identity);
   onDone();
  }catch(e){if(onPlanChanged&&(planChanged(e)||lostAnswer(e)))onPlanChanged(refusalWords(e,on));else setLine(refusalWords(e,on));}
  finally{sending.current=false;setBusy(false);}
 };
 // Check again on an open payment: read first, then one request for exactly that payment. When the read finds it settled or
 // replaced, nothing is sent and the new state shows.
 const resend=async()=>{
  if(!plan||!openTransfer(plan)||sending.current)return;
  if(!planIsFor(plan,identity)){reread();return;}
  sending.current=true;setBusy(true);setLine(null);
  try{
   const fresh=shownPlan(await consoleCall<TopUpPlan>('get_protection_plan',identity));
   if(planIsFor(fresh,identity)&&openTransfer(fresh)&&fresh.revision===plan.revision)await consoleCall('enable_guardian_protection',{...identity,revision:plan.revision});
   reread();
  // Only the read has a limit, so nothing was asked for yet.
  }catch(e){setLine(e instanceof OrbitSilent?PLAN_SLOW:lostAnswer(e)?STEP_MAYBE:'That step did not complete. Nothing was sent twice.');}
  finally{sending.current=false;setBusy(false);}
 };
 const open=openTransfer(plan)?transferWords(plan):null,url=open?.link&&plan?.scope?.chain?txExplorerUrl(plan.scope.chain,plan.transactionHash!):null;
 const ended=!on&&checksEnded(plan)?plan?.reason??null:null;
 // It gave way to another action and isn't sent any more: nothing to confirm or approve until that one is settled.
 const waits=on&&plan?.payment_waits===true;
 const amount=waits?null:plan?.plain?.amount,fee=waits?null:plan?.plain?.estimatedFee;
 return <div className="protection-topup" data-protection-topup="">
  {ended?<><p><strong>{NOT_ON_YET_TITLE}</strong></p><p role="status">{ended}</p></>:open?<>{!on&&<p><strong>{open.title}</strong></p>}<p role="status">{open.line}</p></>:<p role="status">{words}</p>}
  {!open&&!ended&&!inFlight&&earlierTopUpWords(plan)&&<p role="status" data-earlier-top-up="">{earlierTopUpWords(plan)}</p>}
  {isReplacement(plan)&&<p data-replaces="">{plan?.replaces?.words}</p>}
  {(amount||fee)&&<dl className="readable-details">{amount&&<div><dt>For your protection wallet</dt><dd>{amount}</dd></div>}{fee&&<div><dt>Estimated network fee</dt><dd>{fee}</dd></div>}</dl>}
  {!waits&&atMostLine(amount,plan?.plain?.atMost)&&<p className="small">{atMostLine(amount,plan?.plain?.atMost)}</p>}
  {!open&&!inFlight&&plan?.closing&&plan.route!=='already_funded'&&<p className="small muted" data-closing="">{plan.closing}</p>}
  {open?<>{url&&<p className="small"><a className="v-link" href={url} target="_blank" rel="noopener noreferrer">{SEE_TRANSFER}</a></p>}<div className="actions"><button type="button" className="primary" disabled={busy} onClick={()=>void resend()}>{busy?'Checking…':'Check again'}</button></div><p className="small muted">{open.hint}</p></>
   :ended||waits?null:inFlight?<p className="small muted">Your last request {on?'':'to turn on protection '}is still being confirmed. This usually takes under a minute.</p>
   :plan&&<div className="actions"><button type="button" className="primary" disabled={busy||!plan.available} onClick={()=>void approve()}>{on?busy?'Sending network fees…':'Approve and send':busy?'Turning on protection…':plan.route==='already_funded'?'Turn on protection':'Approve and turn on protection'}</button></div>}
  {line&&<p className="small" role="status">{line}</p>}
  {onCheck&&!open&&<p className="small muted"><button type="button" className="v-link" disabled={busy} onClick={()=>{setLine(null);onCheck();}}>Check again</button></p>}
 </div>;
}

/** The words for a wallet whose protection is off, from the plan's own figure (Orbit's sentence shape for needs_gas). */
export function protectionOffWords(network:string,plan:TopUpPlan|null,/** Protection was seen running. */ on=false):string{
 const amount=plan?.plain?.amount;
 if(on)return `Your protection wallet on ${network} needs network fees${amount?`: ${amount}`:''}. Without them it may not be able to pause your wallet.${plan?.route==='operator_native'&&plan.available?' They come from your agent’s wallet.':''}`;
 // The plan couldn't be read: whether its wallet is short isn't known, only that protection is off.
 if(!plan)return `Protection is off on ${network}.`;
 if(plan.route==='already_funded')return `Protection is off on ${network}. Its protection wallet has enough; turn it on to keep watching your wallet.`;
 // "Keep" and "back on" only where an earlier request to turn it on was confirmed.
 if(plan.lastEnable!=='confirmed')return `Protection isn’t on yet on ${network}. Your protection wallet needs network fees${amount?`: ${amount}. Approve the top-up to turn it on.`:'.'}`;
 return amount?`Your protection wallet on ${network} needs network fees to keep protecting your wallet: ${amount}. Approve the top-up to turn protection back on.`
  :`Your protection wallet on ${network} needs network fees to keep protecting your wallet.`;
}

/** How often a plan that can go stale on its own (nothing to send, not sendable, or a request still confirming) is read again. */
export const PROTECTION_PLAN_RECHECK_MS=10_000;
export {PLAN_SLOW};
/** How soon the plan is read again after a read that failed. */
export const PROTECTION_PLAN_FAILED_MS=15_000;
const planExpired=(p:TopUpPlan|null,nowMs=Date.now())=>!!p&&typeof p.expires_at==='number'&&p.expires_at*1000<=nowMs;

/** Settings › Protection for a wallet whose protection is off: Orbit's plan read here, its top-up approved here. A plan
 *  this page can't send (the spending plan pays it, or the agent wallet itself is short) goes to the setup step. */
export function ProtectionOffCard({identity,network,on=false,onSetup,onChanged}:{identity:WatchdogIdentity;network:string;/** Protection was seen running; only its wallet's network fees are missing. */ on?:boolean;onSetup:()=>void;onChanged:()=>void}){
 const [read,setPlan]=useState<(TopUpPlan&{already_approved_by?:string|null})|null>(null),plan=planIsFor(read,identity)?read:null,[state,setState]=useState<'reading'|'read'|'failed'>('reading'),[failures,setFailures]=useState(0),[slow,setSlow]=useState(false),[tick,setTick]=useState(0),[note,setNote]=useState<string|null>(null),[closeNote,setCloseNote]=useState<string|null>(null);
 useEffect(()=>{let alive=true;const failed=(e?:unknown)=>{setSlow(noAnswer(e));setState('failed');setFailures(n=>n+1);};
  // After a failed read the card and its button stay while it is read again.
  setState(s=>s==='failed'?s:'reading');
  consoleCall<TopUpPlan&{already_approved_by?:string|null}>('get_protection_plan',identity).then(p=>{if(alive){const ok=!!p&&typeof p.revision==='string';setPlan(ok?shownPlan(p):null);if(ok)setState('read');else failed();}},e=>{if(alive){setPlan(p=>planExpired(p)&&(on||!topUpWaitWords(p))?null:p);failed(e);}});
  return()=>{alive=false;};
 },[identity.safe,identity.expected_chain_id,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 // A plan is never shown past its expiry, and one that says "has enough" (or can't be sent) is read again while shown:
 // fees can rise above the protection wallet's balance at any time.
 useEffect(()=>{
  // Only once the failed read has ended, so never two at once.
  if(state==='failed'){const t=setTimeout(()=>setTick(n=>n+1),PROTECTION_PLAN_FAILED_MS);return()=>clearTimeout(t);}
  if(read&&!plan){const t=setTimeout(()=>setTick(n=>n+1),PROTECTION_PLAN_RECHECK_MS);return()=>clearTimeout(t);}
  if(!plan)return;
  if(!on&&topUpWaitWords(plan)){const t=setTimeout(()=>setTick(n=>n+1),TOP_UP_WAIT_RECHECK_MS);return()=>clearTimeout(t);}
  const left=typeof plan.expires_at==='number'?Math.max(0,plan.expires_at*1000-Date.now()):Infinity;
  const short=plan.route==='already_funded'||!plan.available||plan.lastEnable==='pending'||plan.lastEnable==='unknown';
  const wait=Math.max(1_000,Math.min(left,short?PROTECTION_PLAN_RECHECK_MS:Infinity));
  if(!Number.isFinite(wait))return;const t=setTimeout(()=>setTick(n=>n+1),wait);return()=>clearTimeout(t);
 },[plan,state,failures,on]);
 // Orbit goes on by itself: its words and nothing to press, also while a read of the plan fails.
 const topUpWait=on?null:topUpWaitWords(plan);
 if(topUpWait)return <div data-top-up-wait=""><TopUpWaitWords plan={plan} words={topUpWait}>{(line,old)=><><p role="status">{line}</p>{!old&&<p className="small muted">This page checks again by itself.</p>}</>}</TopUpWaitWords></div>;
 if((state==='reading'&&!plan)||planExpired(plan)||(on&&plan?.route==='already_funded'))return <p className="small muted" role="status">Checking protection…</p>;
 const viaSetup=state==='failed'||!plan||plan.already_approved_by==='spending_plan'||plan.route==='operator_recovery';
 if(viaSetup)return <div data-protection-setup-off=""><p role="status">{protectionOffWords(network,plan,on)}</p>{state==='failed'&&slow&&<p className="small muted" role="status">{PLAN_SLOW}</p>}<div className="actions"><button type="button" className="primary" onClick={onSetup}>{on?'Continue setup':'Turn on protection'}</button></div></div>;
 return <>{(plan.close_payment||closeNote)&&<CloseEarlierPayment identity={identity} plan={plan} note={closeNote} onChanged={why=>{setCloseNote(why);setTick(n=>n+1);}}/>}<ProtectionTopUp key={plan.revision} on={on} identity={identity} words={protectionOffWords(network,plan,on)} plan={plan} note={note} onDone={()=>{setNote(null);setTick(n=>n+1);onChanged();}} onCheck={()=>{setNote(null);setPlan(null);setTick(n=>n+1);}}
  onPlanChanged={words=>{setNote(words);setPlan(null);setTick(n=>n+1);}}/></>;
}

/** Orbit was asked to close a payment and its answer didn't come back: never "nothing was sent". */
export const CLOSE_UNKNOWN='Orbit couldn’t confirm yet whether the earlier payment is being closed. Check again in a minute.';
/** How often the page looks again while a payment is being closed; Orbit calls it closed only once that is final. */
export const CLOSING_RECHECK_MS=30_000;
/** An open payment that isn't needed any more: Orbit's words, and one button that agrees to at most the fee they name. Only
 *  that press sends anything; there is no wallet signature. */
export function CloseEarlierPayment({identity,plan,note,onChanged}:{identity:WatchdogIdentity;plan:TopUpPlan;/** Why the last press closed nothing. The caller keeps it, so it stays when the next read has no payment to close any more. */ note:string|null;onChanged:(note:string|null)=>void}){
 const [busy,setBusy]=useState(false);
 const sending=useRef(false),close=plan.close_payment;
 const fee=close?.status==='not_needed'&&/^\d+$/.test(close.feeMaxBaseUnits??'')?close.feeMaxBaseUnits!:null;
 const press=async()=>{
  if(fee===null||sending.current)return;
  if(!planIsFor(plan,identity)){onChanged(null);return;}
  sending.current=true;setBusy(true);let why:string|null=null;
  try{
   const said=(await consoleCall<TopUpPlan>('enable_guardian_protection',{...identity,revision:plan.revision,close_fee_max:fee}))?.close_payment;
   if(said?.status==='not_closed')why=said.words;
  }catch(e){const x=e as {body?:{data?:{owner_words?:unknown}}}|null,w=x?.body?.data?.owner_words;why=typeof w==='string'&&w.trim()?w.trim():CLOSE_UNKNOWN;}
  finally{sending.current=false;setBusy(false);onChanged(why);}
 };
 if(!close?.words&&!note)return null;
 return <div data-close-payment={close?.status??'none'}>{close?.words&&<p role="status">{close.words}</p>}
  {fee!==null&&<div className="actions"><button type="button" className="secondary" disabled={busy} onClick={()=>void press()}>{busy?'Closing…':'Close the earlier payment'}</button></div>}
  {note&&<p className="small" role="status">{note}</p>}</div>;
}
/** Settings › Protection for a wallet whose protection is on: what is left of an earlier payment, else nothing. */
export function EarlierPayment({identity,on=false}:{identity:WatchdogIdentity;/** Protection was seen on. A payment that is still open holds up the agent's other sends, so it stays here until it's settled. */ on?:boolean}){
 const [note,setNote]=useState<string|null>(null);
 const [read,setPlan]=useState<TopUpPlan|null>(null),[missed,setMissed]=useState(false),[tick,setTick]=useState(0),plan=planIsFor(read,identity)?read:null;
 useEffect(()=>{let alive=true;
  consoleCall<TopUpPlan>('get_protection_plan',identity).then(p=>{if(alive){setMissed(false);setPlan(p&&typeof p.revision==='string'?p:null);}},()=>{/* the last answer stays */if(alive)setMissed(true);});
  return()=>{alive=false;};
 },[identity.safe,identity.expected_chain_id,tick,on]); // eslint-disable-line react-hooks/exhaustive-deps
 const again=()=>setTick(n=>n+1);
 // Read again while it's open: the fee and whether it is still needed can change.
 const close=plan?.close_payment?.status,unsettled=on&&requestOpen(plan)&&plan?.payment_waits!==true&&!plan?.close_payment,open=missed||unsettled||(read&&!plan)?true:close?close==='closing'||close==='not_needed':!!plan?.payment_open;
 useEffect(()=>{if(!open)return;const t=setTimeout(again,CLOSING_RECHECK_MS);return()=>clearTimeout(t);},[open,tick]); // each look sets the next one, also after a read that failed
 if(!plan)return null;
 const silent=plan.payment_open&&plan.connections_silent?.words?<p className="small" role="status" data-connections-silent="">{plan.connections_silent.words}</p>:null;
 if(plan.close_payment||note)return <><CloseEarlierPayment identity={identity} plan={plan} note={note} onChanged={why=>{setNote(why);again();}}/>{silent}</>;
 const offer=shownPlan(plan,true);
 if(silent&&!isReplacement(offer))return <><p role="status">{plan.reason}</p>{silent}</>;
 return plan.payment_open&&isReplacement(offer)?<ProtectionTopUp key={offer.revision} identity={identity} words={plan.reason??''} plan={offer} onDone={again} onCheck={again} onPlanChanged={again}/>
  :!unsettled?null:openTransfer(plan)?<ProtectionTopUp key={plan.revision} on identity={identity} words="" plan={plan} onDone={again} onCheck={again}/>
  :null; // no payment is known: there may be none, so nothing is said, and it's read again
}
