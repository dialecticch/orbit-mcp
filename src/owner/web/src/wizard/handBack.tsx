// Who sends the network fees to the agent's wallet outside Base: the owner, once Orbit has stopped its own transfer, or
// Orbit again, once the owner approved the plan that hands them back.
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {consoleCall,refusalData} from '../api';
import {paymentOnItsWay} from './FundFromWallet';
import {Trouble} from './Trouble';
import {statusArgs} from './statusSource';
import {APPROVAL_UNCONFIRMED,FundingPlanView,approvalFailedLine,hasSpends,postApproval,readAfterLost,type FundingPlan} from './FundingPlanCard';
import {NewPlanOffer,askNewPlan,lowerFeesOn,lowerFeesWords,newPlanToApprove,noteLowerFees} from './lowerFees';
import {FEES_CHECKING,PLAN_FUND_MAY_ARRIVE,PLAN_PRICE_WAIT,PLAN_RUN_EVERY_MS,PLAN_RUN_MAX,PLAN_TOP_UP_PATIENCE_MS,gasByHand,gasMayStillArrive,gasMoveState,gasStepDigest,handBackWaits,openBesides,planPriceWait,planReadFailure,planRunOutcome,planTopUpOpen,planUnworked} from './SetupFunding';

export const PRICE_SECOND_WAY="You can also send your agent’s network fees yourself. Orbit then waits for them instead of sending its own.";
export const PRICE_SECOND_WAY_FAILED="Orbit couldn’t stop its own transfer just now. Please don’t send anything yet.";
/** The way back, below the address: Orbit sends the fees after all, once the owner approved a new plan. */
export const HAND_BACK="Let Orbit send them instead";
export const HAND_BACK_ONLY_IF="Only if you haven’t sent anything yet.";
/** Said before the press, only when a running plan has other steps left. */
export const handBackStops=(protection:boolean)=>`Your current spending plan then stops. Its other steps${protection?", including the network fees for protection,":""} wait until you approve the new plan.`;
/** This browser sent the fees already and they haven’t arrived yet: handing back now would pay twice. */
export const HAND_BACK_SENT="You’ve already sent the network fees from this browser. Wait until they arrive.";
export const HAND_BACK_FAILED="That didn’t work just now. Try again in a moment.";
export const HAND_BACK_UNREAD="Orbit couldn’t check your agent’s wallet just now, so nothing has changed. Try again in a moment.";
export const HAND_BACK_OPEN="An earlier transfer may still arrive, so Orbit can’t send again yet. Try again later.";
/** Approved, but Orbit hasn't taken it over yet: one more press finishes it, with no second approval. */
export const HAND_BACK_AGAIN="Your approval is saved, but Orbit isn’t sending yet. Press “Let Orbit send them instead” once more.";
export const HAND_BACK_APPROVE="Orbit sends the network fees after you approve this plan, and nothing before that.";
export const HAND_BACK_APPROVE_LATE="An earlier transfer may still arrive or come back to your agent’s wallet. Ask your agent to check both networks before you approve.";

/** The plan that hands the fees back, as the page can show it for the owner's approval. */
export const handBackToApprove=(plan:unknown,chain:string):boolean=>handBackWaits(plan,chain)&&hasSpends(plan as FundingPlan);
export type HandBackAnswer={kind:'enough'}|{kind:'line';line:string}|{kind:'approve';plan:unknown}|{kind:'read'};
/** The owner's press on the way back: one request. Orbit looks at the wallet again and prepares a plan for what is missing;
 *  nothing is sent before that plan is approved. */
export async function askHandBack(chain:string,to:string|null|undefined):Promise<HandBackAnswer>{
 if(to&&paymentOnItsWay(chain,to))return {kind:'line',line:HAND_BACK_SENT};
 try{
  const r=await consoleCall<{hand_back?:string}|null>('get_funding_plan',{hand_back:chain});
  switch(r?.hand_back){
   case 'enough_there':return {kind:'enough'};
   case 'wallet_unread':return {kind:'line',line:HAND_BACK_UNREAD};
   case 'transfer_open':return {kind:'line',line:HAND_BACK_OPEN};
   case 'plan':return handBackToApprove(r,chain)?{kind:'approve',plan:r}:gasByHand(r,chain)?{kind:'line',line:HAND_BACK_AGAIN}:{kind:'read'};
   default:return {kind:'line',line:HAND_BACK_FAILED};
  }
 }catch(e){
  // Orbit's own refusal changed nothing. No answer at all: the plan says what happened.
  return refusalData(e)?.code?{kind:'line',line:HAND_BACK_FAILED}:{kind:'read'};
 }
}
/** The way back below the address. One press asks for a new plan; nothing is sent before the owner approves it. */
export function HandBack({besides,busy,line,onPress}:{besides:{any:boolean;protection:boolean};busy:boolean;line:string|null;onPress:()=>void}) {
  return <div data-hand-back="">
    <p className="wz-small wz-muted">{HAND_BACK_ONLY_IF}{besides.any?` ${handBackStops(besides.protection)}`:""} <button type="button" className="wz-text-link" disabled={busy} onClick={onPress}>{busy?"Asking Orbit…":HAND_BACK}</button></p>
    {line&&<p className="wz-small" role="alert">{line}</p>}
  </div>;
}
export type Ending='idle'|'busy'|'failed';
/** The owner's press to pay after all; Orbit stops its own transfer first. */
export function SendMyself({ending,busy=false,onPress}:{ending:Ending;busy?:boolean;onPress:()=>void}){
 return <><button type="button" className="wz-text-link" disabled={busy||ending==='busy'} onClick={onPress}>{ending==='busy'?'Stopping Orbit’s transfer…':'Send them myself'}</button></>;
}
/** The plan that hands the fees back, before its approval. */
export function HandBackApproval({plan,chain,busy,line,onApprove,onRefresh,onReadAgain,ending,onSendMyself}:{onReadAgain:()=>void;plan:FundingPlan;chain:string;busy:boolean;line:string|null;onApprove:()=>void;onRefresh:()=>void;ending:Ending;onSendMyself:()=>void}){
 return <>
  {gasMayStillArrive(plan,chain)&&<p className="wz-small" role="status">{HAND_BACK_APPROVE_LATE}</p>}
  <p className="wz-small">{HAND_BACK_APPROVE}</p>
  <FundingPlanView plan={plan} busy={busy} onApprove={onApprove} onRefresh={onRefresh} onReadAgain={onReadAgain} line={line}/>
  <p className="wz-small wz-muted"><SendMyself ending={ending} busy={busy} onPress={onSendMyself}/></p>
  {ending==='failed'&&<p className="wz-small" role="alert">{PRICE_SECOND_WAY_FAILED}</p>}
 </>;
}
/** An approved plan in force that still has its transfer to `chain` open: Orbit pays, so nothing here stops it without a press. */
export function orbitStillPays(plan:unknown,chain:string):boolean{
 const p=plan as {status?:string;approved?:boolean}|null,move=gasMoveState(plan,chain);
 if(p?.status!=='active'||p.approved!==true||gasByHand(plan,chain)||!gasStepDigest(plan,chain))return false;
 const state=(plan as FundingPlan).networks.find(n=>n.chain===chain)?.lines.find(l=>l.kind==='gas_route')?.state?.state;
 return move==='on_its_way'||state===undefined||state==='waiting';
}
/** After a run that sent nothing: does the transfer only wait for its price? Orbit says so only when the read names the network,
 *  and the setup's regular status doesn't once the wallet is known. A read that fails says no. */
export async function askPriceWait(chain:string,safe?:string):Promise<boolean>{
 return planPriceWait(await consoleCall<unknown>('get_onboarding_status',statusArgs(chain,undefined,safe),{fresh:true}).catch(()=>null),chain);
}
/** Another tab handed the fees back: the approved plan pays there again, or waits for its approval. */
export const handedBack=(plan:unknown,chain:string):boolean=>orbitStillPays(plan,chain)||handBackToApprove(plan,chain);
/** How long a wait on Orbit's own transfer, or on its price, stands before the page says that it takes longer. */
export const PLAN_WAIT_LONG_MS=10*60*1000;
export const PRICE_WAIT_LONG_MS=6*60*1000;
export const PLAN_WAIT_LONG="This is taking longer than usual. Orbit keeps checking; you can check again now, or ask your agent.";
/** While the approved plan pays: true whether its transfer waits, is being sent or is on its way. */
export const ORBIT_PAYS='Orbit is sending these network fees with the spending plan you approved. You don’t need to send anything; just keep this page open.';
type Show='checking'|'orbit'|'address'|'approve';
/** Shows `children`, an address of the agent's wallet to pay network fees to, only once Orbit has stopped its own transfer there
 *  (or never sends any there): otherwise both could pay. While an approved plan still pays there, the page runs it as setup does,
 *  and only the owner's press stops it. */
export function OrbitStopsFirst({chain,safe,to,onEnough,children}:{chain:string;safe:string;to:string;onEnough:()=>void;children:ReactNode}){
 const [show,setShow]=useState<Show>(chain==='base'?'address':'checking'),[held,setHeld]=useState(false),[late,setLate]=useState(false);
 const [plan,setPlan]=useState<unknown>(null),[tick,setTick]=useState(0);
 const [ending,setEnding]=useState<Ending>('idle'),[busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(null);
 const unread=useRef(0),live=useRef(true),stopping=useRef(false);
 // The runs of the approved plan, as in setup: how many, since when, and what the last one waits for.
 const tries=useRef(0),since=useRef<number|null>(null),sentHere=useRef(0),topUpSince=useRef<number|null>(null);
 const [price,setPrice]=useState(false),[long,setLong]=useState(false),[waits,setWaits]=useState<unknown>(null);
 useEffect(()=>{live.current=true;return()=>{live.current=false;};},[]);
 const address=(l:boolean,h=true)=>{setLate(l);setHeld(h);setEnding('idle');setShow('address');};
 const again=()=>{tries.current=0;since.current=null;topUpSince.current=null;setPrice(false);setLong(false);setWaits(null);};
 const readAgain=()=>{again();setLine(null);setEnding('idle');setShow('checking');setTick(n=>n+1);};
 /** Orbit's fresh `ended` alone opens the address. */
 const stop=async():Promise<boolean>=>{
  const r=await consoleCall<{state?:string;may_still_arrive?:unknown}|null>('end_plan_gas_transfer',{chain});
  if(!live.current)return true;
  if(r?.state!=='ended')return false;
  address(r.may_still_arrive===true);return true;
 };
 useEffect(()=>{
  if(chain==='base'){address(false,false);return;}
  let alive=true,timer:ReturnType<typeof setTimeout>|undefined;
  const later=()=>{if(alive)timer=setTimeout(()=>alive&&setTick(n=>n+1),PLAN_RUN_EVERY_MS);};
  void (async()=>{
   let read:unknown=null;
   try{read=await consoleCall<unknown>('get_funding_plan',{});unread.current=0;}
   catch(e){
    // While the plan can't be read it may still pay. Refused for good, or not worked out again and again: there is none in force.
    const why=planReadFailure(e,unread.current);if(planUnworked(e))unread.current+=1;
    if(why!=='refused'&&why!=='unreadable'){later();return;}
   }
   if(!alive)return;
   setPlan(read);
   if(handBackToApprove(read,chain)||newPlanToApprove(read,chain)){setShow('approve');return;}
   if(gasByHand(read,chain)){address(gasMayStillArrive(read,chain));later();return;}
   if(orbitStillPays(read,chain)){
    setShow('orbit');since.current??=Date.now();
    const waited=()=>Date.now()-since.current!;
    // On its way: only read again, never run again for it.
    if(gasMoveState(read,chain)==='on_its_way'){setPrice(false);setWaits(null);setLong(waited()>=PLAN_WAIT_LONG_MS);later();return;}
    if(stopping.current){later();return;}
    if(tries.current>=PLAN_RUN_MAX){setLong(true);later();return;}
    tries.current+=1;
    let reply:unknown=null;
    try{reply=await consoleCall<unknown>('run_funding_plan',{});}catch{/* the next read says what happened */}
    if(!alive)return;
    const outcome=planRunOutcome(reply,chain,'gas_route');
    // A check while costs are above the plan is not a try, and nobody is asked to pay instead.
    const lower=outcome==='continue'&&lowerFeesOn(reply,chain);
    if(reply)noteLowerFees(reply,chain);
    setWaits(lower?reply:null);
    if(lower){tries.current-=1;setPrice(false);setLong(false);since.current=Date.now();}
    else if(outcome==='sent'){sentHere.current=2;onEnough();}
    else if(outcome==='continue'&&reply&&planTopUpOpen(reply)){topUpSince.current??=Date.now();if(Date.now()-topUpSince.current<PLAN_TOP_UP_PATIENCE_MS)tries.current-=1;}
    else if(outcome==='continue'){
     // A run that only found no price is not a try.
     const missing=await askPriceWait(chain,safe);
     if(!alive)return;
     setPrice(missing);
     if(missing){tries.current-=1;setLong(waited()>=PRICE_WAIT_LONG_MS);}
    }
    later();return;
   }
   // What this page just had sent needs a moment to show in the wallet; the setup is read again meanwhile.
   if(sentHere.current>0&&gasMoveState(read,chain)==='sent'){sentHere.current-=1;setShow('orbit');onEnough();later();return;}
   // The address is open already, and nothing pays there: it stays.
   if(show==='address'){later();return;}
   // The owner's press for a new plan is being answered: nothing is stopped meanwhile.
   if(stopping.current){later();return;}
   try{if(await stop())return;}catch(e){if(alive&&refusalData(e)?.code==='unknown_network'){address(false,false);return;}}
   if(alive)setShow('checking');
   later();
  })();
  return()=>{alive=false;clearTimeout(timer);};
 },[chain,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 // An address opened by Orbit's `ended` is looked at again too: another tab may have handed the fees back.
 useEffect(()=>{if(show!=='address'||!held)return;const t=setTimeout(()=>setTick(n=>n+1),PLAN_RUN_EVERY_MS);return()=>clearTimeout(t);},[show,held,chain]);
 const sendMyself=async()=>{
  if(stopping.current)return;
  stopping.current=true;setEnding('busy');setLine(null);
  try{if(!await stop())setEnding('failed');}catch{if(live.current)setEnding('failed');}
  finally{stopping.current=false;}
 };
 const handBack=async()=>{
  if(busy)return;
  setBusy(true);setLine(null);
  const r=await askHandBack(chain,to);
  if(!live.current)return;
  setBusy(false);
  if(r.kind==='line')setLine(r.line);
  else if(r.kind==='approve'){setPlan(r.plan);setShow('approve');}
  else{if(r.kind==='enough')onEnough();readAgain();}
 };
 const newPlan=async()=>{
  if(busy||stopping.current)return;
  stopping.current=true;setBusy(true);setLine(null);
  try{
   const r=await askNewPlan(waits);
   if(!live.current)return;
   if(r.kind==='line')setLine(r.line);
   else if(r.kind==='approve'){setPlan(r.plan);setShow('approve');}
   else readAgain();
  }finally{stopping.current=false;if(live.current)setBusy(false);}
 };
 const checked=async()=>{const r=await readAfterLost((plan as FundingPlan).digest);if(!live.current)return;if(r.same)setLine(r.line);else readAgain();};
 const checkApproval=async()=>{if(busy)return;setBusy(true);try{await checked();}finally{if(live.current)setBusy(false);}};
 const approve=async()=>{
  if(busy)return;
  setBusy(true);setLine(null);
  try{await postApproval((plan as FundingPlan).digest);if(live.current)readAgain();}
  catch(e){if(live.current){setLine(approvalFailedLine(e));if(approvalFailedLine(e)===APPROVAL_UNCONFIRMED)await checked();}}
  finally{if(live.current)setBusy(false);}
 };
 if(show==='approve')return <section className="wz-stop" data-stop="hand-back"><HandBackApproval plan={plan as FundingPlan} chain={chain} busy={busy} line={line} onApprove={()=>void approve()} onRefresh={readAgain} onReadAgain={()=>void checkApproval()} ending={ending} onSendMyself={()=>void sendMyself()}/></section>;
 if(show==='orbit'){
  const second=<><p className="wz-small wz-muted">{PRICE_SECOND_WAY} <SendMyself ending={ending} onPress={()=>void sendMyself()}/></p>
   {ending==='failed'&&<p className="wz-small" role="alert">{PRICE_SECOND_WAY_FAILED}</p>}</>;
  if(long)return <Trouble sentence={PLAN_WAIT_LONG} primary={{label:'Check again',onClick:()=>{again();setTick(n=>n+1);}}}>{second}</Trouble>;
  return <section className="wz-stop" data-stop="fees-orbit"><p className="wz-lede" role="status">{lowerFeesWords(waits)??(price?PLAN_PRICE_WAIT:ORBIT_PAYS)}</p>{waits?<NewPlanOffer busy={busy||ending==='busy'} line={line} onPress={()=>void newPlan()}/>:null}{second}</section>;
 }
 if(show!=='address')return <section className="wz-stop" data-stop="fees-checking"><p className="wz-lede" role="status" data-fees-checking="">{FEES_CHECKING}</p></section>;
 return <>{late&&<p className="wz-small" role="status">{PLAN_FUND_MAY_ARRIVE}</p>}{children}{held&&<HandBack besides={openBesides(plan,chain)} busy={busy} line={line} onPress={()=>void handBack()}/>}</>;
}
