// The one spending plan, approved once on this page. It lists,
// per network, every spend Orbit may make from your agent's gas while
// setting up, with where it goes and the most it may cost, and the reserve
// your agent keeps. The approval is bound to the plan the server showed (its
// digest) and goes to the owner route, never to the agent. After it, Orbit
// carries the plan out step by step; anything above what was approved stops
// it and a new plan is shown.
import {callOrbit} from '../transport';
import {useEffect,useState} from 'react';
import {consoleCall,refusalData,type SetupApprovalQuestion} from '../api';
import {SetupApprovalOne,askSetupApprovalQuestion,usableQuestion} from './SetupApprovalOne';

export const FUNDING_PLAN_APPROVE='/api/onboarding/funding-plan/approve';
/** How often an open page asks Orbit to carry out what is due. */
export const RUN_EVERY_MS=45000;

type LineState={state:'waiting'}|{state:'attempted'}|{state:'sent'}|{state:'not_needed'}|{state:'failed';fees_paid?:boolean;refund_check?:boolean};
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
/** The plain word for where one line stands. */
export function lineStateWords(s:FundingPlanLine['state']):string|null {
 switch(s?.state){case 'sent':return 'Done';case 'not_needed':return 'Not needed';case 'failed':return s.refund_check?'Didn’t arrive; check your agent’s wallet for a refund':s.fees_paid?'Didn’t go through; only network fees were paid':'Didn’t go through, nothing was moved';case 'attempted':return 'Being confirmed';default:return null;}
}

export async function postApproval(digest:string):Promise<FundingPlan> {
 const {TOKEN}=await import('../api');
 const res=await callOrbit(FUNDING_PLAN_APPROVE,{method:'POST',cache:'no-store',
  headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify({digest})});
 const body=await res.json().catch(()=>({}));
 if(!res.ok)throw new Error(typeof body?.error==='string'?body.error:'');
 return body as FundingPlan;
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

export function FundingPlanView({plan,busy,onApprove,onRefresh,line,canRetry=true,noRetryCode,onCheckAgain}:{plan:FundingPlan;busy:boolean;onApprove:()=>void;onRefresh:()=>void;line:string|null;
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
  <p className="wz-small">{plan.note}</p>
  {plan.stopped&&<p className="wz-small" role="status">{plan.stopped}</p>}
  {awaiting&&<button type="button" className="wz-primary" disabled={busy} onClick={onApprove}>{busy?'Approving…':'Approve spending'}</button>}
  {ended&&canRetry&&<button type="button" className="wz-ghost" disabled={busy} onClick={onRefresh}>Review a new plan</button>}
  {line&&<p className="wz-small" role="status">{line}</p>}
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
   const why=(e as Error).message;
   setLine(why||'Your approval couldn’t be saved. Nothing was sent; try again.');
   void read(false);
  }finally{setBusy(false);}
 };
 const refresh=async()=>{setBusy(true);setLine(null);try{await read(true);}finally{setBusy(false);}};
 if(combined)return <SetupApprovalOne question={combined}
  onApproved={()=>{setCombined(null);void carryOut();}}
  onPartial={r=>{setCombined(null);setLine(r.owner_sentence);void read(false);}}
  fallback={<FundingPlanView plan={plan} busy={busy} onApprove={()=>{setCombined(null);void approve(true);}} onRefresh={()=>void refresh()} line={line} canRetry={canRetry} noRetryCode={noRetryCode} onCheckAgain={()=>void refresh()}/>}/>;
 return <FundingPlanView plan={plan} busy={busy} onApprove={()=>void approve()} onRefresh={()=>void refresh()} line={line} canRetry={canRetry} noRetryCode={noRetryCode} onCheckAgain={()=>void refresh()}/>;
}
