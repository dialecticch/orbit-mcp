import {Trouble} from '../wizard/Trouble';
import {Address} from '../wizard/Address';
import {useEffect,useRef,useState} from 'react';
import {consoleCall,refusalData} from '../api';
import type {CheckoutScope,CheckoutPaymentReference} from './PendingChangesPanel';
import {checkoutArgs,sameCheckoutScope} from './PendingChangesPanel';
import {lostAnswer} from '../transport';
import {samePayment} from './subscriptionPayment';
import {subscriptionRootFace,operatorNotAuthorizedFace,type KitBehindAction} from './kitBehind';
interface Plan {payment:CheckoutPaymentReference;tier:string;status:string;digest:string;confirmed_quote:{terms:{amount_human:string;token_symbol:string;spender:string;period_s:number}};
 /** The three facts that tell the needs-root sub-cases apart. */
 module_enabled?:boolean;installed_root?:string|null;required_root?:string|null}
interface Review {id:string;scope:CheckoutScope;checkout_id:string|null;plan:Plan}
interface Execution {review_id:string;operation_id:string;status:string;tx_hash:string|null;exact_receipt:boolean;allowance_raw:string|null;collection_performed:false;pending_policy?:{id:string;status:string}|null;can_resume?:boolean}
interface Reply {plan?:Plan;review:Review|null;execution?:Execution;collection_performed?:false}
/** Why an approval did not go through, in plain words, from its typed cause. */
/** Orbit's words for a stale installed subscription package (shown when the refusal carries none). */
export const PACKAGE_REINSTALL_WORDS='The subscription package on this wallet is older than the version its publisher offers now. Nothing was charged. Reinstalling the package brings in the current version.';
type ApprovalRefusal={code?:string;cause?:string|null;message?:string;package_id?:string};
/** The approval was asked for and got no answer: only Orbit's record of it says what happened. */
export const APPROVAL_LOST='Orbit couldn’t confirm the approval, so it may have gone through. Check again before you approve anything.';
export function approvalRefusalSentence(refusal:ApprovalRefusal|null):string {
 // Orbit's own sentence for a package that needs reinstalling.
 if(refusal?.code==='package_reinstall_required')return typeof refusal.message==='string'&&refusal.message?refusal.message:PACKAGE_REINSTALL_WORDS;
 // The two refusals trying again can't fix, by their typed codes.
 if(refusal?.code==='package_update_required')return 'The subscription package needs an update from its publisher. Nothing was charged, and there is nothing for you to do.';
 if(refusal?.code==='permissions_update_required')return 'Your wallet’s permissions predate the updated subscription package. Your next permissions update brings it in. Nothing was charged.';
 if(refusal?.code!=='approval_simulation_failed')return 'The approval didn’t go through. Nothing was approved.';
 if(refusal.cause==='price_feed_stale')return 'The approval didn’t go through because a price it relies on is out of date. Nothing was approved. Try again in a few minutes.';
 return 'The approval was tested before sending and would have failed, so nothing was sent. Nothing was approved.';
}
export function SubscriptionApprovalPanel({scope,checkoutId,payment,tier,onChanged,onFreshTerms,autoPrepare=false,onKitBehind}:{scope:CheckoutScope;checkoutId?:string;payment:CheckoutPaymentReference;tier:string;onChanged?:()=>void;onFreshTerms?:()=>void;
 /** The subscription page's Continue already confirmed the terms; prepare the review on arrival so the card shows it. Off by default: mounting elsewhere never prepares. */
 autoPrepare?:boolean;
 /**
  * Where the routes for a root mismatch go: setting this Safe up, or finishing the agent's setup. The repair itself is a
  * call rather than a route, so this panel makes it and re-prepares by itself; only the two navigations belong to the host.
  */
 onKitBehind?:(action:KitBehindAction)=>void}){
 const key=`orbit.subscription-approval.v1:${scope.expected_chain_id}:${scope.expected_safe.toLowerCase()}:${scope.module.toLowerCase()}:${payment.quote_digest}:${checkoutId??'active-root'}`;
 const [review,setReview]=useState<Review|null>(null),[plan,setPlan]=useState<Plan|null>(null),[execution,setExecution]=useState<Execution|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[recovered,setRecovered]=useState(false);
 const alive=useRef(true),running=useRef(false),ambiguous=useRef(false),activeKey=useRef(key);
 activeKey.current=key;
 const [reference,setReference]=useState<string|null>(null),[verified,setVerified]=useState(false),[executing,setExecuting]=useState(false);
 // The typed cause of a refused approval (never read from the message).
 const [lost,setLost]=useState(false);
 const [refusal,setRefusal]=useState<ApprovalRefusal|null>(null);
 const accept=(reply:Reply,expectedId?:string)=>{
  if(!alive.current||activeKey.current!==key)return;
  const p=reply.review?.plan??reply.plan,r=reply.review,e=reply.execution;
  if(!p||p.tier!==tier||!samePayment(p.payment,payment))throw new Error('The subscription review belongs to other payment terms.');
  // An allowance for exactly this amount already exists, so there is nothing to approve; hand straight to collection.
  if(!r&&p.status==='already_approved'&&onFreshTerms){setPlan(p);setRecovered(true);onFreshTerms();return;}
  if(expectedId&&(!r||r.id!==expectedId))throw new Error('The approval reference changed.');
  if(r&&(!sameCheckoutScope(r.scope,scope)||r.checkout_id!==(checkoutId??null)||!/^0x[0-9a-f]{64}$/i.test(r.id)))throw new Error('The approval reference changed.');
  if(e&&(!r||e.review_id!==r.id||e.operation_id!==`subscription-approval:${r.id.slice(2).toLowerCase()}`||e.collection_performed!==false))throw new Error('The approval observation could not be verified.');
  if(reply.collection_performed!==undefined&&reply.collection_performed!==false)throw new Error('The approval observation could not be verified.');
  // Validate the entire observation before changing the durable original reference.
  if(r){localStorage.setItem(key,r.id);setReference(r.id);setReview(r);}
  setExecution(e??null);setPlan(p);setRecovered(true);setVerified(true);
 };
 const run=async(task:()=>Promise<void>)=>{if(running.current)return;running.current=true;setBusy(true);setError(null);setRefusal(null);try{await task();}catch(e){if(alive.current&&activeKey.current===key){setVerified(false);setLost(ambiguous.current&&lostAnswer(e));setError(e instanceof Error?e.message:'Subscription approval unavailable.');setRefusal(refusalData(e) as ApprovalRefusal|null);}}finally{running.current=false;if(alive.current&&activeKey.current===key)setBusy(false);}};
 const read=async(id:string)=>{const reply=await consoleCall<Reply>('get_subscription_approval',{...checkoutArgs(scope),review_id:id});if(!reply.execution)throw new Error('The approval observation could not be verified.');accept(reply,id);};
 const prepareNow=async()=>{const reply=await consoleCall<Reply>('prepare_subscription_approval',{...checkoutArgs(scope),checkout_id:checkoutId??null,payment,tier});accept(reply,reference??undefined);};
 useEffect(()=>{alive.current=true;setVerified(false);setReview(null);setPlan(null);setExecution(null);setRecovered(false);setExecuting(false);void run(async()=>{const id=localStorage.getItem(key);setReference(id);ambiguous.current=localStorage.getItem(`${key}:requested`)==='true';if(id)await read(id);else if(autoPrepare)await prepareNow();else setRecovered(true);});return()=>{alive.current=false;};},[key]); // eslint-disable-line react-hooks/exhaustive-deps
 const prepare=()=>void run(prepareNow);
 // Update Orbit, then prepare again, as one act. It signs
 // nothing and sends nothing — it points Orbit at the instructions the
 // owners already approved — so there is no consent gate beyond the button.
 const updateThisKit=()=>void run(async()=>{
  await consoleCall('finalize_root_update',{safe:scope.safe});
  await prepareNow();
 });
 const canResume=verified&&execution?.can_resume===true&&execution.status==='not_dispatched'&&!execution.pending_policy;
 const canApprove=verified&&!ambiguous.current&&(!execution||execution.status==='review');
 const execute=()=>void run(async()=>{if(!review||!verified||(!canResume&&!canApprove))return;const id=review.id;localStorage.setItem(`${key}:requested`,'true');ambiguous.current=true;setVerified(false);setExecuting(true);try{const reply=await consoleCall<Reply>('execute_subscription_approval',{...checkoutArgs(scope),review_id:id});if(!reply.execution)throw new Error('The approval observation could not be verified.');accept(reply,id);if(alive.current&&activeKey.current===key)onChanged?.();}finally{if(alive.current&&activeKey.current===key)setExecuting(false);}});
 const confirmed=verified&&execution?.status==='approval_confirmed'&&execution.exact_receipt&&!!execution.tx_hash;
 // Once the owners' approval is observed, hand back to the subscription page by itself (once per review); it collects once on arrival.
 const handedBack=useRef<string|null>(null);
 useEffect(()=>{const id=review?.id??reference;if(!confirmed||!onFreshTerms||!id||handedBack.current===id)return;handedBack.current=id;onFreshTerms();},[confirmed,onFreshTerms,review?.id,reference]); // eslint-disable-line react-hooks/exhaustive-deps
 // No amount is a state of its own, not a wording problem: a fallback string would compose into "Approve one payment
 // of one payment." and offer an approval whose amount nobody can read.
 const terms=plan?.confirmed_quote.terms,amount=terms?`${terms.amount_human} ${terms.token_symbol}`:null,tierName=tier==='pro'?'Pro':'Basic';
 const period=(s:number)=>s>=86400?`${s/86400} days`:`${Math.max(1,Math.round(s/60))} minutes`;
 // One headline per state, the rows of the prepared review, one sentence, and the one consent whose label names the spend.
 // The blocked face outranks everything else on this step: with nothing to approve, an "Approve 20 USDC" headline over a
 // card explaining why it cannot be approved is two states at once. The operator refusal arrives as an error rather
 // than a plan status, so both sources are considered.
 const blocked=review?null:(operatorNotAuthorizedFace(error)??subscriptionRootFace(plan));
 // Nothing asked for yet is not the same state as asked and could not be read; only the second is the plan's fault.
 // Before anything is prepared there is no amount to be missing.
 const attempted=!!review||!!reference;
 const headline=blocked?blocked.headline:confirmed?'Approval confirmed.':executing?'Sending the approval…':amount?`Approve one payment of ${amount}.`:attempted?'The amount for this plan could not be read.':'Approve one payment.';
 return <section aria-label="Subscription spending permission" data-stop="subscription-approval" data-approval={confirmed?'confirmed':executing?'sending':review?'review':'preparing'}><h3>{headline}</h3>
  {blocked?<p role="status">{blocked.sentence}</p>
   :confirmed?<p>You approved one payment. Collecting it happens on your subscription page.</p>
   :executing?<p role="status">Your approval is being sent. Nothing is collected by this step.</p>
   :amount?<p>You approve exactly this amount, once. Nothing is collected until the plan’s curator pulls it, and it can pull only this amount.</p>
   :attempted?<p role="status">Nothing can be approved until Orbit can read the plan’s price, and nothing has been sent. Try again; if it keeps failing, the plan’s curator is not answering with terms Orbit can use.</p>
   :<p>You approve exactly one payment, once. Nothing is collected until the plan’s curator pulls it, and it can pull only the amount they approved.</p>}
  {confirmed&&onFreshTerms&&<p className="small muted" role="status">Collecting the payment…</p>}
  {error&&!blocked&&<Trouble sentence={lost?APPROVAL_LOST:approvalRefusalSentence(refusal)} primary={refusal?.code==='package_reinstall_required'
   // Trying again can't help; reinstalling the package Orbit names brings in its current version, then the approval is prepared again.
   ?(typeof refusal.package_id==='string'&&refusal.package_id?{label:"Reinstall",onClick:()=>{const id=refusal.package_id!;void run(async()=>{await consoleCall('install_package',{safe:scope.safe,package_id:id});await prepareNow();});}}:undefined)
   :{label:lost?"Check again":"Try again",onClick:()=>{if(reference)void run(()=>read(reference));else prepare();}}}/>}

  {terms&&!blocked&&<dl className="readable-details">
   <div><dt>Amount</dt><dd>{amount}, exactly one period</dd></div>
   <div><dt>To</dt><dd>the {tierName} plan<Address value={terms.spender} label="Plan address" chain="base"/></dd></div>
   <div><dt>Period</dt><dd>{period(terms.period_s)} from collection</dd></div>
   <div><dt>From</dt><dd>your wallet on Base</dd></div>
  </dl>}
  {!review&&!reference&&!busy&&recovered&&!blocked&&<button disabled={busy} onClick={prepare}>Review the approval</button>}
  {/* The consent names the spend, so there is no button when the spend cannot be read. Resuming continues an approval
      already prepared and names no new amount. */}
  {review&&!confirmed&&!executing&&(canApprove||canResume)&&(canResume||!!amount)&&<button className="primary" disabled={busy} onClick={execute}>{canResume?'Resume approval':`Approve ${amount}`}</button>}
  {!confirmed&&!executing&&!blocked&&onFreshTerms&&<button disabled={busy} onClick={onFreshTerms}>Not now</button>}
  {reference&&!confirmed&&<button disabled={busy} onClick={()=>void run(()=>read(reference))}>Check approval</button>}
  {execution&&!confirmed&&!executing&&<p role="status">{execution.status==='policy_review'?'The original approval is awaiting policy review.':execution.status==='unknown'?'Approval outcome is unknown. Check this same operation.':execution.status==='review'?'':execution.status.replace(/_/g,' ')}</p>}
  {/* A root mismatch never renders as a plan object, a blank step or a sentence about roots and libraries: one
      sentence about Orbit being behind, with the one control that fixes it, and never a suggestion that the Safe is wrong. */}
  {blocked&&<div data-kit-behind={blocked.primary.action}>
   {blocked.detail&&<p className="small">{blocked.detail}</p>}
   <div className="actions">
    {blocked.primary.action==='update-kit'
     ?<button className="primary" disabled={busy} onClick={updateThisKit}>{busy?'Updating…':blocked.primary.label}</button>
     :onKitBehind&&<button className="primary" disabled={busy} onClick={()=>onKitBehind(blocked.primary.action)}>{blocked.primary.label}</button>}
    {blocked.copyDetailsOnFailure&&error&&<button disabled={busy} onClick={()=>{void navigator.clipboard?.writeText(`${blocked.headline}\n${error}`);}}>Copy details for your agent</button>}
    {onFreshTerms&&<button disabled={busy} onClick={onFreshTerms}>Not now</button>}
   </div>
  </div>}
  {plan&&plan.status!=='ready'&&!review&&!blocked&&<p role="status">{plan.status.replace(/_/g,' ')}</p>}

 </section>
}
