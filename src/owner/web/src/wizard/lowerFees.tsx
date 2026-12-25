// An approved spending plan whose next step costs more than was approved right now waits: Orbit sends nothing above the plan and
// goes on at a later check. While it waits the owner is never asked to pay instead, and these checks don't use up the page's tries.
import {useEffect,useRef,useState} from 'react';
import {consoleCall,refusalData} from '../api';
import {APPROVAL_UNCONFIRMED,FundingPlanView,approvalFailedLine,hasSpends,postApproval,readAfterLost,type FundingPlan} from './FundingPlanCard';

type Waiting={chains?:unknown;above_plan?:unknown;valid_until?:unknown};
type Line={kind?:string;state?:{state?:string}|null};
type Read={status?:string;digest?:unknown;waiting_for_lower_fees?:Waiting|null;networks?:{chain?:string;name?:string;lines?:Line[];by_hand?:unknown;by_hand_unread?:unknown}[]};
const names=(v:unknown):string[]=>Array.isArray(v)?v.filter((c):c is string=>typeof c==='string'&&!!c):[];
const waiting=(plan:unknown):Waiting|null=>{const p=plan as Read|null;return p&&typeof p==='object'&&p.status==='active'&&names(p.waiting_for_lower_fees?.chains).length>0?p.waiting_for_lower_fees!:null;};
const open=(l:Line)=>!l.state?.state||l.state.state==='waiting'||l.state.state==='attempted';

/** Orbit's word that the approved plan waits for lower costs on any network. */
export const lowerFees=(plan:unknown):boolean=>waiting(plan)!==null;
/** The same for `chain`. A move of fees there also waits while the plan's top-up on Base, which comes first, does. */
export function lowerFeesOn(plan:unknown,chain:string):boolean{
 const chains=names(waiting(plan)?.chains);
 return chains.includes(chain)||chains.includes('base')&&!!(plan as Read).networks?.find(n=>n.chain==='base')?.lines?.some(l=>l.kind==='safe_top_up'&&open(l));
}
const localTime=(s:number)=>new Date(s*1000).toLocaleString([],{day:'numeric',month:'short',hour:'2-digit',minute:'2-digit'});
/** What the wait means, with the time in the owner's own clock (Orbit's sentence for the agent says it in UTC). */
export function lowerFeesWords(plan:unknown,page='this page'):string|null{
 const w=waiting(plan);if(!w)return null;
 const p=plan as Read,chains=names(w.chains),above=names(w.above_plan);
 const on=(above.length?above:chains).map(c=>p.networks?.find(n=>n.chain===c)?.name??c).join(' and ');
 const until=typeof w.valid_until==='number'&&w.valid_until>0?` Your approval is valid until ${localTime(w.valid_until)}; after that, Orbit sends nothing with it.`:'';
 const unprotected=p.networks?.some(n=>chains.includes(n.chain??'')&&n.lines?.some(l=>l.kind==='guardian'&&open(l)));
 return `Network fees on ${on} are above what you approved right now, so Orbit is waiting for them to come down. Keep ${page} open, or ask your agent to check again later. It goes on once costs are lower. Nothing is sent above what you approved.${until}${unprotected?' Protection there isn’t on yet.':''}`;
}
/** Said before the press: the approval in force ends with it, before the new plan is approved. */
export const NEW_PLAN_LINE='You can also approve a new plan with today’s costs. Your current approval ends as soon as you ask for it.';
export const NEW_PLAN='Ask for a new plan';
export const NEW_PLAN_FAILED='Orbit couldn’t prepare a new plan just now. Try again in a moment.';

/** The new plan, still to be approved; or Orbit's plan has to be read again (it went on meanwhile, or no answer came). */
export type NewPlan={kind:'approve';plan:FundingPlan}|{kind:'line';line:string}|{kind:'read'};
/** The owner's press: one request that names exactly the plan it ends. */
export async function askNewPlan(plan:unknown):Promise<NewPlan>{
 const digest=(plan as Read|null)?.digest;
 if(typeof digest!=='string')return {kind:'read'};
 try{
  const r=await consoleCall<FundingPlan>('get_funding_plan',{replace_waiting:digest});
  // The old digest back means that nothing was replaced (it went on meanwhile, or Orbit restarted).
  return r?.status==='awaiting_approval'&&r.digest!==digest&&hasSpends(r)?{kind:'approve',plan:r}:{kind:'read'};
 }catch(e){
  if(refusalData(e)?.code)return {kind:'line',line:NEW_PLAN_FAILED};
  // No answer: the approval may have ended all the same. A new plan that waits is shown; anything else is read again.
  const now=await consoleCall<FundingPlan>('get_funding_plan',{}).catch(()=>null);
  return now?.status==='awaiting_approval'&&now.digest!==digest&&hasSpends(now)?{kind:'approve',plan:now}:{kind:'read'};
 }
}

/** This tab saw the plan for `chain` wait for lower costs. A plan there that needs approval afterwards took its place (asked for
 *  here or by the agent), so it is shown for approval instead of the address for paying the fees by hand. */
const seenKey=(chain:string)=>`orbit:lower-fees:${chain}`;
/** Kept here as well: without the browser's storage the page must still know it, or it would stop Orbit's transfer and ask for payment. */
const seenHere=new Set<string>();
export function noteLowerFees(plan:unknown,chain:string):void{
 const waits=lowerFeesOn(plan,chain);
 if(!waits&&(plan as Read|null)?.status!=='active')return;
 if(waits)seenHere.add(chain);else seenHere.delete(chain);
 try{if(waits)sessionStorage.setItem(seenKey(chain),'yes');else sessionStorage.removeItem(seenKey(chain));}catch{/* this visit only */}
}
export function newPlanToApprove(plan:unknown,chain:string):plan is FundingPlan{
 const p=plan as Read|null;
 if(p?.status!=='awaiting_approval'||!hasSpends(p as unknown as FundingPlan))return false;
 let seen=seenHere.has(chain);try{seen||=sessionStorage.getItem(seenKey(chain))==='yes';}catch{/* not known */}
 const n=p.networks?.find(x=>x.chain===chain);
 return seen&&!!n&&n.by_hand!==true&&n.by_hand_unread!==true&&!!n.lines?.some(l=>l.kind==='gas_route'&&(!l.state?.state||l.state.state==='waiting'));
}

/** The way to a new plan, below the words about the wait. */
export function NewPlanOffer({busy,line,onPress}:{busy:boolean;line:string|null;onPress:()=>void}){
 return <div data-new-plan="">
  <p className="wz-small wz-muted">{NEW_PLAN_LINE} <button type="button" className="wz-text-link" disabled={busy} onClick={onPress}>{busy?'Asking Orbit…':NEW_PLAN}</button></p>
  {line&&<p className="wz-small" role="alert">{line}</p>}
 </div>;
}
/** The press and the approval in one place, for screens that keep no plan of their own. `onDone`: read everything again. */
export function useNewPlan(key:string,onDone:()=>void){
 const [plan,setPlan]=useState<FundingPlan|null>(null),[busy,setBusy]=useState(false),[line,setLine]=useState<string|null>(null);
 // From the press on, an answer about the plan it ends counts for nothing.
 const active=useRef(false),round=useRef(0);
 // From the press until the caller has read everything again after it (`release`): nothing that sends starts by itself.
 const [hold,setHold]=useState<'no'|'asked'|'done'>('no');
 useEffect(()=>{round.current+=1;active.current=false;setHold('no');setPlan(null);setBusy(false);setLine(null);return()=>{round.current+=1;};},[key]);
 const finish=()=>{active.current=false;setHold('done');setPlan(null);setLine(null);onDone();};
 const act=async(work:(current:()=>boolean)=>Promise<void>)=>{
  if(busy)return;
  const n=round.current,current=()=>round.current===n;
  active.current=true;setBusy(true);setLine(null);
  try{await work(current);}finally{if(current())setBusy(false);}
 };
 const ask=(waits:unknown)=>act(async current=>{
  setHold('asked');
  const r=await askNewPlan(waits);if(!current())return;
  if(r.kind==='approve')setPlan(r.plan);else if(r.kind==='line'){active.current=false;setHold('no');setLine(r.line);}else finish();
 });
 const approve=()=>act(async current=>{
  try{await postApproval(plan!.digest);if(current())finish();}
  catch(e){
   if(!current())return;
   setLine(approvalFailedLine(e));
   if(approvalFailedLine(e)===APPROVAL_UNCONFIRMED)return checked(current);
   // Approved from another tab, changed or run out: what Orbit says now counts.
   const now=await consoleCall<FundingPlan>('get_funding_plan',{}).catch(()=>null);
   if(current()&&now&&(now.status!=='awaiting_approval'||now.digest!==plan!.digest))finish();
  }
 });
 const checked=async(current:()=>boolean)=>{const r=await readAfterLost(plan!.digest);if(!current())return;if(r.same)setLine(r.line);else finish();};
 const readAgain=()=>act(async current=>{setLine(APPROVAL_UNCONFIRMED);await checked(current);});
 const release=()=>setHold('no');
 return {plan,busy,line,active,hold,release,ask,approve,readAgain,finish};
}
/** The wait, or the new plan to approve, where the plan pays protection's fees. */
export function LowerFeesStop({waits,next}:{waits:unknown;next:ReturnType<typeof useNewPlan>}){
 if(next.plan)return <section className="wz-stop" data-stop="new-plan"><FundingPlanView plan={next.plan} busy={next.busy} onApprove={()=>void next.approve()} onRefresh={next.finish} onReadAgain={()=>void next.readAgain()} line={next.line}/></section>;
 return <section className="wz-stop wz-working" data-stop="lower-fees"><p className="wz-lede" role="status">{lowerFeesWords(waits)}</p><NewPlanOffer busy={next.busy} line={next.line} onPress={()=>void next.ask(waits)}/></section>;
}
