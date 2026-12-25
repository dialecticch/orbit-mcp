// The one spending plan, approved once on this page. It lists,
// per network, every spend Orbit may make from your agent's gas while
// setting up, with where it goes and the most it may cost, and the reserve
// your agent keeps. The approval is bound to the plan the server showed (its
// digest) and goes to the owner route, never to the agent. After it, Orbit
// carries the plan out step by step; anything above what was approved stops
// it and a new plan is shown.
import {callOrbit,lostAnswer} from '../transport';
import {useEffect,useState,type ReactNode} from 'react';
import {consoleCall,refusalData,type SetupApprovalQuestion} from '../api';
import {NewPlanOffer,askNewPlan,lowerFeesWords} from './lowerFees';
import {SetupApprovalOne,askSetupApprovalQuestion,usableQuestion} from './SetupApprovalOne';

export const FUNDING_PLAN_APPROVE='/api/onboarding/funding-plan/approve';
/** How often an open page asks Orbit to carry out what is due. */
export const RUN_EVERY_MS=45000;

type LineState={state:'waiting'}|{state:'attempted';/** The transfer service said it failed, but it can still arrive or be refunded. */may_still_arrive?:boolean}|{state:'sent'}|{state:'not_needed'}|{state:'ended';/** An earlier transfer can still arrive or come back. */may_still_arrive?:boolean}|{state:'failed';fees_paid?:boolean;refund_check?:boolean;/** The transfer service could neither deliver nor refund it. */failed_for_good?:boolean};
/** `safe_top_up` is the Base Safe topping up your agent's Base gas first, in the same list. */
export interface FundingPlanLine {id:string;kind:'gas_route'|'guardian'|'package_access'|'safe_top_up';words:string;state?:LineState|null}
export interface FundingPlanNetwork {chain:string;name:string;lines:FundingPlanLine[];reserve?:string|null}
export interface FundingPlan {
 digest:string;status:'awaiting_approval'|'active'|'complete'|'unfinished'|'stopped'|'expired';approved:boolean;
 expires_at:number;networks:FundingPlanNetwork[];stopped?:string|null;note:string;
 /** An earlier approval that can't be checked any more; approve again. */
 approval_void?:boolean;
}

/** Whether this is a plan the page can show: a digest and its networks. */
function wellFormed(p:unknown):p is FundingPlan {
 const x=p as FundingPlan|null;
 return !!x&&typeof x.digest==='string'&&/^0x[0-9a-fA-F]{64}$/.test(x.digest)&&Array.isArray(x.networks)&&x.networks.every(n=>Array.isArray(n?.lines));
}
/** Whether there is anything for the owner to see. */
export function hasSpends(p:FundingPlan|null):p is FundingPlan {return wellFormed(p)&&p.networks.some(n=>n.lines.length>0);}
/** A network-fee transfer the transfer service (Relay) called failed. Orbit still follows it and sends no second one. */
export const TRANSFER_MAY_ARRIVE='Hasn’t arrived yet, but it may still arrive or come back to your agent’s wallet. Orbit keeps checking and sends no second one meanwhile; there’s nothing for you to do';
/** Orbit no longer waits for it, or (a plan saved by an earlier version) only knows that it failed: it can still arrive or come back. */
export const TRANSFER_NOT_SEEN='Not confirmed as arrived; it may still arrive or come back to your agent’s wallet. Ask your agent to check both networks before you approve a new plan';
export const TRANSFER_LOST='Didn’t arrive, and Relay, the service that moves it, couldn’t send it back. Ask your agent to help you contact Relay’s support';
/** Orbit stopped its own transfer because the owner sends these fees. */
export const PAID_BY_HAND='You’re sending these network fees yourself; Orbit sends none';
/** The plain word for where one line stands. */
export function lineStateWords(s:FundingPlanLine['state']):string|null {
 switch(s?.state){case 'sent':return 'Done';case 'not_needed':return 'Not needed';case 'ended':return s.may_still_arrive===true?TRANSFER_NOT_SEEN:PAID_BY_HAND;case 'failed':return s.failed_for_good===true?TRANSFER_LOST:s.refund_check?TRANSFER_NOT_SEEN:s.fees_paid?'Didn’t go through; only network fees were paid':'Didn’t go through, nothing was moved';case 'attempted':return s.may_still_arrive===true?TRANSFER_MAY_ARRIVE:'Being confirmed';default:return null;}
}

export async function postApproval(digest:string):Promise<FundingPlan> {
 const {TOKEN}=await import('../api');
 const res=await callOrbit(FUNDING_PLAN_APPROVE,{method:'POST',cache:'no-store',
  headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify({digest})});
 // An approval whose answer was cut off isn't one Orbit confirmed.
 const body=await res.json().catch(e=>{if(res.ok)throw e;return {};});
 if(!res.ok)throw Object.assign(new Error(typeof body?.error==='string'?body.error:''),{status:res.status,body});
 return body as FundingPlan;
}

/** No answer to the approval: it may be saved. Approve comes back once the plan was read again. */
export const APPROVAL_UNCONFIRMED='Orbit couldn’t confirm your approval, so it may be saved already. Check again before you approve it once more.';
export const APPROVAL_NOT_SAVED='Orbit hasn’t saved your approval. You can approve it again.';
export function approvalFailedLine(e:unknown):string{return lostAnswer(e)?APPROVAL_UNCONFIRMED:(e as Error).message||'Your approval couldn’t be saved. Nothing was sent; try again.';}
/** Reads the plan after an approval with no answer: the line to show, and the plan as Orbit has it now. */
export async function readAfterLost(digest:string):Promise<{plan:FundingPlan|null;line:string|null;/** Still the same plan, still to approve. */same:boolean}>{
 const plan=await consoleCall<FundingPlan>('get_funding_plan',{}).catch(()=>null);
 if(!plan)return {plan:null,line:APPROVAL_UNCONFIRMED,same:true};
 const same=plan.status==='awaiting_approval'&&plan.digest===digest;
 return {plan,line:same?APPROVAL_NOT_SAVED:null,same};
}

/** Orbit's plan if it is this very one and approved already (the answer to an approval got lost, or it was given in another tab),
 *  so the owner isn't asked to approve it once more; null otherwise, and when Orbit doesn't answer. */
export async function approvedAlready(digest:string):Promise<FundingPlan|null>{
 const now=await consoleCall<FundingPlan>('get_funding_plan',{}).catch(()=>null);
 return now?.status==='active'&&now.approved&&now.digest===digest?now:null;
}

/** What the owner can do when Orbit refuses a new plan with `retry:false`, by the refusal's code. */
export function noRetryStep(code:string|undefined):string {
 switch(code){
  case 'source_gas_short':return 'Your agent’s wallet needs more for network fees first. Send it some, then check again.';
  case 'source_reserve_short':return 'Your agent’s wallet is too low for this plan. Send it more, then check again.';
  case 'gas_price_unavailable':return 'Network fees couldn’t be read just now. Check again in a few minutes.';
  case 'gas_route_refused':return 'Moving network fees between networks isn’t available right now. Check again later.';
  default:return 'Do what Orbit asked above, then check again.';
 }
}

export function FundingPlanView({plan,busy,onApprove,onRefresh,line,note=plan.note,offer,canRetry=true,noRetryCode,onCheckAgain,onReadAgain}:{plan:FundingPlan;/** After an approval with no answer: only reads. */onReadAgain?:()=>void;busy:boolean;onApprove:()=>void;onRefresh:()=>void;line:string|null;
 /** Said instead of the plan's own note. */ note?:string;offer?:ReactNode;
 /** A refusal Orbit marks `retry:false` offers no "Review a new plan"; the next step says what to do instead. */ canRetry?:boolean;
 /** The refused code, for the next step. */ noRetryCode?:string;
 /** Once the owner has done it, read again without a reload. */ onCheckAgain?:()=>void}) {
 const awaiting=plan.status==='awaiting_approval';
 const ended=plan.status==='stopped'||plan.status==='expired'||plan.status==='unfinished';
 return <section className="setup-spending" data-spending={plan.status} aria-labelledby="setup-spending-title">
  <h3 id="setup-spending-title" className="wz-h3">{awaiting?'What your agent may spend':plan.status==='complete'?'Spending done':plan.status==='unfinished'?'Some spending didn’t go through':'What your agent may spend, approved'}</h3>
  {plan.networks.filter(n=>n.lines.length>0||n.reserve).map(n=><div key={n.chain} className="setup-spending-network" data-chain={n.chain}>
   <strong>{n.name}</strong>
   <ul>{n.lines.map(l=>{const st=lineStateWords(l.state);return <li key={l.id} data-line={l.id}>{l.words}{st&&<span className="wz-small wz-muted"> {st}.</span>}</li>;})}</ul>
   {n.reserve&&<p className="wz-small">{n.reserve}</p>}
  </div>)}
  <p className="wz-small">{note}</p>
  {offer}
  {plan.stopped&&<p className="wz-small" role="status">{plan.stopped}</p>}
  {awaiting&&line!==APPROVAL_UNCONFIRMED&&<button type="button" className="wz-primary" disabled={busy} onClick={onApprove}>{busy?'Approving…':'Approve spending'}</button>}
  {ended&&canRetry&&<button type="button" className="wz-ghost" disabled={busy} onClick={onRefresh}>Review a new plan</button>}
  {line&&<p className="wz-small" role="status">{line}{line===APPROVAL_UNCONFIRMED&&<> <button type="button" className="wz-text-link" disabled={busy} onClick={onReadAgain??onRefresh}>{busy?'Checking…':'Check again'}</button></>}</p>}
  {!canRetry&&<p className="wz-small" data-no-retry={noRetryCode??''}>{noRetryStep(noRetryCode)}{onCheckAgain&&<> <button type="button" className="wz-text-link" disabled={busy} onClick={onCheckAgain}>Check again</button></>}</p>}
 </section>;
}

/** While the page is open, Orbit is asked to carry out whatever an
 * approved plan has due (cheap when there is none or it is done). */
export function useFundingPlanRunner(enabled:boolean) {
 useEffect(()=>{
  if(!enabled)return;
  const t=setInterval(()=>{void consoleCall('run_funding_plan',{}).catch(()=>{});},RUN_EVERY_MS);
  return()=>clearInterval(t);
 },[enabled]);
}

export function FundingPlanCard() {
 const [plan,setPlan]=useState<FundingPlan|null>(null);
 const [busy,setBusy]=useState(false);
 const [line,setLine]=useState<string|null>(null);
 // get_funding_plan refusals carry error.data {code, retry}; "try again" only when retry is true.
 const [canRetry,setCanRetry]=useState(true);
 const [noRetryCode,setNoRetryCode]=useState<string|undefined>(undefined);
 // consoleCall puts the server body on e.body; refusalData reads it wherever the helper put it.
 const retryOf=(e:unknown)=>refusalData(e)?.retry!==false;
 // The first read with no plan shows nothing; a failed "Review a new
 // plan" keeps the plan on screen and says why.
 const read=(refresh:boolean)=>consoleCall<FundingPlan>('get_funding_plan',refresh?{refresh:true}:{}).then(p=>{setPlan(p);setCanRetry(true);setNoRetryCode(undefined);},(e:unknown)=>{
  const retry=retryOf(e);setCanRetry(retry);setNoRetryCode(retry?undefined:refusalData(e)?.code);
  if(refresh)setLine((e as Error)?.message||(retry?'Orbit couldn’t prepare a new plan just now. Try again in a moment.':'Orbit couldn’t prepare a new plan.'));
  else setPlan(p=>p);
 });
 useEffect(()=>{void read(false);},[]);
 // While approved, re-read where it stands; Home's one runner carries it out.
 useEffect(()=>{
  if(plan?.status!=='active')return;
  let alive=true;
  const t=setInterval(()=>{consoleCall<FundingPlan>('get_funding_plan',{}).then(p=>{if(alive)setPlan(p);},()=>{});},RUN_EVERY_MS);
  return()=>{alive=false;clearInterval(t);};
 },[plan?.status]);
 const [combined,setCombined]=useState<SetupApprovalQuestion|null>(null);
 if(!hasSpends(plan))return null;
 const carryOut=async()=>{const ran=await consoleCall<FundingPlan>('run_funding_plan',{}).catch(()=>null);if(ran)setPlan(ran);else void read(false);};
 const approve=async(twoSteps=false)=>{
  setBusy(true);setLine(null);
  if(twoSteps){const now=await approvedAlready(plan.digest);if(now){setPlan(now);setBusy(false);return;}}
  // When limits are owed too (first setup), Orbit is asked first for one signature for both.
  // Any refusal or no answer: the plan is approved on its own.
  if(!twoSteps&&plan.status==='awaiting_approval'){
   try{const r=await askSetupApprovalQuestion();if(r.ok&&usableQuestion(r.body)){setCombined(r.body);setBusy(false);return;}}catch{/* the plan on its own */}
  }
  try{
   const approved=await postApproval(plan.digest);
   setPlan(approved);
   const ran=await consoleCall<FundingPlan>('run_funding_plan',{}).catch(()=>null);
   if(ran)setPlan(ran);
  }catch(e){
   setLine(approvalFailedLine(e));
   if(lostAnswer(e))await afterLost();else void read(false);
  }finally{setBusy(false);}
 };
 const afterLost=async()=>{const r=await readAfterLost(plan.digest);if(r.plan)setPlan(r.plan);setLine(r.line);};
 const readAgain=()=>{setBusy(true);void afterLost().finally(()=>setBusy(false));};
 const refresh=async()=>{setBusy(true);setLine(null);try{await read(true);}finally{setBusy(false);}};
 const waits=lowerFeesWords(plan,'Home');
 const newPlan=async()=>{setBusy(true);setLine(null);try{const r=await askNewPlan(plan);if(r.kind==='approve')setPlan(r.plan);else if(r.kind==='line')setLine(r.line);else await read(false);}finally{setBusy(false);}};
 if(combined)return <SetupApprovalOne question={combined}
  onApproved={()=>{setCombined(null);void carryOut();}}
  onPartial={r=>{setCombined(null);setLine(r.owner_sentence);void read(false);}}
  fallback={<FundingPlanView plan={plan} busy={busy} onApprove={()=>{setCombined(null);void approve(true);}} onRefresh={()=>void refresh()} line={line} canRetry={canRetry} noRetryCode={noRetryCode} onCheckAgain={()=>void refresh()} onReadAgain={readAgain}/>}/>;
 return <FundingPlanView plan={plan} busy={busy} onApprove={()=>void approve()} onRefresh={()=>void refresh()} line={line} {...(waits?{note:waits,offer:<NewPlanOffer busy={busy} line={null} onPress={()=>void newPlan()}/>}:{})} canRetry={canRetry} noRetryCode={noRetryCode} onCheckAgain={()=>void refresh()} onReadAgain={readAgain}/>;
}
