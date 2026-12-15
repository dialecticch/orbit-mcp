import {chainName} from './ChainIcon';
import {SubscriptionApprovalPanel} from './SubscriptionApprovalPanel';
import {useEffect,useRef,useState} from 'react';
import {samePayment} from './subscriptionPayment';
import {consoleCall,refusalData} from '../api';
import {settingsRoute} from './bindingNavigation';
import {PERPS_PACKAGE} from '../components/MarketsChoice';
import {PendingChangesPanel,checkoutArgs,checkoutComplete,checkoutDraftMatches,checkoutReviewMatches,checkoutStateMatches,sameCheckoutScope,type CheckoutScope,type CheckoutDraft,type CheckoutReview,type CheckoutReviewState,type CheckoutIntent} from './PendingChangesPanel';
import type {SafeScope,OwnerRoute} from './ownerNavigation';
import type {Navigate} from './ownerNavigationHost';
import type {ControlCheckout,ControlCheckoutHandoff} from './OnchainControlsPanel';

interface ProposalStatus {scope:CheckoutScope;checkout_id:string;original_checkout_id:string|null;safe_tx_hash:string;registration:'registered'|'absent'|'unknown';proposal_status:'not_submitted'|'submitted'|'proposed'|'refused'|'unknown';safe_url:string|null;remote_status:'found'|'not_found'|'unknown';can_propose:boolean;can_retry:boolean;requires_fresh_validation:true;execution_confirmed:false;next:string}
/** The transport line in the owner's words, never Orbit's agent
 * `next` sentence. None while sending is simply available. */
export function ownerProposalReason(p:ProposalStatus|null):string|undefined{
 if(!p)return undefined;
 if(p.proposal_status==='unknown')return 'Orbit can’t confirm whether this was sent to your wallet. Check again before sending it again.';
 if(p.proposal_status==='submitted'||p.proposal_status==='proposed')return 'Sent to your wallet. You approve it in the Safe app.';
 if(!p.can_propose&&!p.can_retry)return 'You approve this one yourself. Download the batch and approve it in your Safe app.';
 return undefined;
}
export const checkoutScope=(scope:SafeScope,module:string):CheckoutScope=>({safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,module});
export const CHECKOUT_RECHECK_MS=15_000;
const keyFor=(scope:CheckoutScope)=>`orbit.checkout.v1:${scope.safe}:${scope.expected_chain_id}:${scope.expected_safe.toLowerCase()}:${scope.module.toLowerCase()}`;
export async function stageCheckoutIntent(scope:CheckoutScope,intent:CheckoutIntent,valid:()=>boolean=()=>true):Promise<CheckoutDraft>{
 const draft=await consoleCall<CheckoutDraft>('get_checkout_draft',checkoutArgs(scope));
 if(!valid())throw new Error('The selected wallet changed.');
 if(!checkoutDraftMatches(draft,scope))throw new Error('Pending changes belong to another wallet.');
 const candidates=draft.items.filter(item=>{
  if(intent.kind==='subscription')return item.intent.kind==='subscription';
  if(intent.kind!=='permission_root'||item.intent.kind!=='permission_root')return false;
  const old=item.intent;
  const overlap=intent.package_ids.some(id=>old.package_ids.includes(id));
  const featureless=(i:typeof old)=>!i.gas_top_up_revision&&!i.erc20_allowlist_revision;
  // A package-only item and a gas or token-transfer change for the
  // same package are one item for the owner, in either order.
  // A removal joins the Safe's permissions item, and an item carrying a removal takes the rest.
  return !!(intent.gas_top_up_revision&&old.gas_top_up_revision)||!!(intent.erc20_allowlist_revision&&old.erc20_allowlist_revision)||
   (overlap&&(featureless(intent)||featureless(old)))||removalsOf(intent).length>0||removalsOf(old).length>0;
 });
 // A saved draft can hold a package-only item and a feature item for the same package. Fold that pair into one item
 // rather than refusing.
 const packageOnly=(i:CheckoutIntent)=>i.kind==='permission_root'&&!i.gas_top_up_revision&&!i.erc20_allowlist_revision;
 const folded=candidates.length===2&&candidates.filter(c=>packageOnly(c.intent)).length===1?candidates.find(c=>packageOnly(c.intent))!:null;
 if(candidates.length>1&&!folded)throw new Error('These changes overlap multiple pending items. Edit them individually in Pending changes.');
 const previous=folded?candidates.find(c=>c!==folded)!:candidates[0];
 const extra=folded?.intent.kind==='permission_root'?folded.intent.package_ids:[];
 const merged=intent.kind==='permission_root'&&previous?.intent.kind==='permission_root'?foldPermissions(previous.intent,intent,extra):intent;
 const change=previous?{kind:'replace',item_id:previous.id,intent:merged}:{kind:'add',intent:merged};
 let next=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(scope),expected_revision:draft.revision,change});
 if(!checkoutDraftMatches(next,scope))throw new Error('The saved draft could not be verified. Refresh Pending changes.');
 if(folded&&next.items.some(item=>item.id===folded.id)){
  next=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(scope),expected_revision:next.revision,change:{kind:'remove',item_id:folded.id}});
  if(!checkoutDraftMatches(next,scope))throw new Error('The saved draft could not be verified. Refresh Pending changes.');
 }
 if(intent.kind==='subscription')localStorage.removeItem(`${keyFor(scope)}:subscription`);
 return next;
}
/** The packages a permissions intent removes (`remove_package_ids`), or none. */
export const removalsOf=(i:CheckoutIntent):string[]=>i.kind==='permission_root'?((i as {remove_package_ids?:unknown}).remove_package_ids as string[]|undefined)??[]:[];
type PermissionIntent=Extract<CheckoutIntent,{kind:'permission_root'}>;
/**
 * One permissions item per Safe carries the whole change. Adds and updates in `package_ids`,
 * removals in `remove_package_ids`; the newest choice for a package wins, so a package is never in both.
 * The pending item's confirm flags are dropped (what they confirmed changed, and Orbit asks again if it still
 * applies); the new intent's own flags are kept, since they are the owner's confirmation for this staging.
 */
export function foldPermissions(old:PermissionIntent,next:PermissionIntent,extra:string[]=[]):CheckoutIntent {
 const removing=new Set([...removalsOf(old),...removalsOf(next)]);
 for(const id of next.package_ids)removing.delete(id);
 const ids=[...new Set([...old.package_ids,...next.package_ids,...extra])].filter(id=>!removalsOf(next).includes(id)).sort();
 const update=((old as {update?:boolean}).update||(next as {update?:boolean}).update)&&ids.length>0;
 const {remove_package_ids:_c,update:_d,...base}=next as PermissionIntent&{remove_package_ids?:string[];update?:boolean};
 return {...base,
  gas_top_up_revision:next.gas_top_up_revision??old.gas_top_up_revision,
  erc20_allowlist_revision:next.erc20_allowlist_revision??old.erc20_allowlist_revision,
  package_ids:ids,
  // A chosen market list stays with its package until the package leaves the change.
  ...((next.perp_market_revision??old.perp_market_revision)&&ids.includes(PERPS_PACKAGE)?{perp_market_revision:next.perp_market_revision??old.perp_market_revision}:{}),
  ...(removing.size?{remove_package_ids:[...removing].sort()}:{}),
  ...(update?{update:true}:{}),
 } as CheckoutIntent;
}
/**
 * When a removal needs no signature, remove each package in the Safe's removal-only items with
 * `remove_package` (no signature, nothing on-chain), then take those items out of the draft. Other items stay
 * for their own approval. Returns the draft as it now stands.
 */
export async function removePackagesNow(scope:CheckoutScope,valid:()=>boolean=()=>true):Promise<CheckoutDraft> {
 let current=await consoleCall<CheckoutDraft>('get_checkout_draft',checkoutArgs(scope));
 if(!valid())throw new Error('The selected wallet changed.');
 if(!checkoutDraftMatches(current,scope))throw new Error('Pending changes could not be verified.');
 const only=current.items.filter(it=>it.intent.kind==='permission_root'&&removalsOf(it.intent).length>0&&!it.intent.package_ids.length&&!it.intent.gas_top_up_revision&&!it.intent.erc20_allowlist_revision);
 if(!only.length)throw new Error('There is nothing to remove here any more. Refresh.');
 for(const it of only){
  for(const pid of removalsOf(it.intent)){await consoleCall('remove_package',{safe:scope.safe,package_id:pid});if(!valid())throw new Error('The selected wallet changed.');}
  current=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(scope),expected_revision:current.revision,change:{kind:'remove',item_id:it.id}});
  if(!valid())throw new Error('The selected wallet changed.');
  if(!checkoutDraftMatches(current,scope))throw new Error('Saved changes could not be verified.');
 }
 return current;
}
/** The review without its serve-time `labels`: names are read when the review is served, so a failed read or a restart may change them; the frozen review never does. */
const frozenPart=({labels:_labels,...frozen}:CheckoutReview)=>frozen;
/** What the Changes-to-approve tray reads from a host it embeds, to draw the status lines around it. Read only. */
/** The parties a deliberately dropped setting waits on, in the owner's words. */
export function waitingParties(rows:{owned_by?:string}[]|undefined):string[]{
 const names=(rows??[]).map(r=>r.owned_by==='makina'?'Makina':r.owned_by==='curator'?'the curator':'someone else');
 return [...new Set(names)];
}
export interface CheckoutProgress {draft:CheckoutDraft|null;review:CheckoutReview|null;state:CheckoutReviewState|null;proposal:{registration:'registered'|'absent'|'unknown';proposal_status:'not_submitted'|'submitted'|'proposed'|'refused'|'unknown';safe_url:string|null}|null;prepareRefusal:{code:string|null;detail:string;data?:unknown}|null;complete:boolean}
export function CheckoutHost({scope,ownerScope,reference,navigate,returnTo,onProgress,embedded=false}:{scope:CheckoutScope;ownerScope:SafeScope;reference?:string;navigate:Navigate;returnTo?:OwnerRoute;onProgress?:(progress:CheckoutProgress)=>void;/** Inside the Changes-to-approve tray (PendingChangesPanel `embedded`). */embedded?:boolean}){
 const key=keyFor(scope),alive=useRef(true),running=useRef(false),original=useRef<CheckoutReview|null>(null);
 const [draft,setDraft]=useState<CheckoutDraft|null>(null),[review,setReview]=useState<CheckoutReview|null>(null),[state,setState]=useState<CheckoutReviewState|null>(null);
 const [id,setId]=useState<string|null>(reference??null),[recovery,setRecovery]=useState<'loading'|'empty'|'found'|'unavailable'>('loading'),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
 // Orbit answered Prepare with a refusal. Nothing was saved or sent.
 const [prepareRefusal,setPrepareRefusal]=useState<{code:string|null;detail:string}|null>(null);
 // Applied on the owner's side, with a setting that is these parties' to set.
 const [appliedWaitingOn,setAppliedWaitingOn]=useState<string[]|null>(null);
 // The refusal's typed data (positions), for the tray only; the panel keeps its own shape.
 const [refusalData_,setRefusalData]=useState<unknown>(null);
 useEffect(()=>{setPrepareRefusal(null);setRefusalData(null);},[draft?.revision,draft?.digest]);
 const [proposal,setProposal]=useState<ProposalStatus|null>(null),[subscriptionOnly,setSubscriptionOnly]=useState<{payment:import('./PendingChangesPanel').CheckoutPaymentReference;tier:string}|null>(null);
 const requireLive=()=>{if(!alive.current)throw new Error('The selected checkout changed.');};
 const remember=(value:string)=>{requireLive();localStorage.setItem(key,value);setId(value);};
 const accept=(value:CheckoutReview,expected?:string)=>{requireLive();if(!checkoutReviewMatches(value,scope,expected??value.id))throw new Error('The original checkout could not be verified.');if(original.current&&original.current.id===value.id&&JSON.stringify(frozenPart(original.current))!==JSON.stringify(frozenPart(value)))throw new Error('The original review changed.');remember(value.id);original.current=value;setReview(value);setRecovery('found');};
 const readProposal=async(value:CheckoutReview)=>{
  const next=await consoleCall<ProposalStatus>('get_checkout_proposal',{...checkoutArgs(scope),id:value.id});requireLive();
  if(!sameCheckoutScope(next.scope,scope)||next.checkout_id!==value.id||next.safe_tx_hash!==value.safe_tx_hash||next.execution_confirmed!==false)throw new Error('The proposal check belongs to another review.');
  setProposal(next);return next;
 };
 const readDraft=async()=>{const next=await consoleCall<CheckoutDraft>('get_checkout_draft',checkoutArgs(scope));requireLive();if(!checkoutDraftMatches(next,scope))throw new Error('Pending changes could not be verified.');setDraft(next);return next;};
 const check=async(value:string)=>{const next=await consoleCall<CheckoutReviewState>('get_checkout_status',{...checkoutArgs(scope),id:value});requireLive();if(!checkoutReviewMatches(next.review,scope,value))throw new Error('Execution check returned another review.');accept(next.review,value);setState(next);await readProposal(next.review);return next;};
 const recover=async(value:string|null)=>{
  const result=await consoleCall<{review:CheckoutReview|null;recovery:'found'|'empty'}>('get_checkout_review',{...checkoutArgs(scope),id:value});requireLive();
  if(result.review){accept(result.review,value??undefined);await check(result.review.id);}
  else if(!value&&result.recovery==='empty'){localStorage.removeItem(key);setId(null);setReview(null);setState(null);setRecovery('empty');}
  else throw new Error('The saved checkout is unavailable.');
 };
 const run=async(task:()=>Promise<unknown>)=>{if(running.current)return;running.current=true;setBusy(true);setError(null);try{await task();}catch(e){if(alive.current)setError(e instanceof Error?e.message:'Checkout unavailable.');}finally{running.current=false;if(alive.current)setBusy(false);}};
 const pendingReview=review&&!(state&&checkoutStateMatches(state,review)&&checkoutComplete(state,review))?review.id:null;
 // Owners sign in the Safe app; this page re-checks the same review by itself so the owner never has to poll.
 useEffect(()=>{if(!pendingReview||subscriptionOnly)return;const timer=setInterval(()=>{if(alive.current&&!running.current)void run(()=>check(pendingReview));},CHECKOUT_RECHECK_MS);return()=>clearInterval(timer);},[pendingReview,subscriptionOnly]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{alive.current=true;void run(async()=>{try{const saved=reference??localStorage.getItem(key);setId(saved&&saved!=='preparing'?saved:null);const current=await readDraft();await recover(saved==='preparing'?null:saved);const direct=localStorage.getItem(`${key}:subscription`);if(direct&&!original.current){const restored=JSON.parse(direct) as {payment:import('./PendingChangesPanel').CheckoutPaymentReference;tier:string};if(!current.items.some(item=>item.intent.kind==='subscription'&&item.intent.tier===restored.tier&&samePayment(item.intent.payment,restored.payment)))throw new Error('The original subscription reference no longer matches Pending changes.');setSubscriptionOnly(restored);}}catch(e){setRecovery('unavailable');throw e;}});return()=>{alive.current=false;};},[key,reference]);
 useEffect(()=>{onProgress?.({draft,review,state,proposal,prepareRefusal:prepareRefusal&&{...prepareRefusal,data:refusalData_},complete:!!review&&checkoutComplete(state,review)});},[draft,review,state,proposal,prepareRefusal,refusalData_]); // eslint-disable-line react-hooks/exhaustive-deps
 const activeSubscription=subscriptionOnly??(review as (CheckoutReview&{subscription?:{payment:import('./PendingChangesPanel').CheckoutPaymentReference;tier:string}})|null)?.subscription;
 const freshTerms=()=>void run(async()=>{
  if(review){
   if(!draft)throw new Error('Refresh Pending changes first.');
   const result=await consoleCall<{id:string;owner_changes_applied:boolean;subscription_complete:boolean;review_current_terms:boolean;draft:CheckoutDraft}>('rereview_checkout_subscription',{...checkoutArgs(scope),id:review.id,expected_revision:draft.revision});requireLive();
   if(result.id!==review.id||result.owner_changes_applied!==true||result.subscription_complete!==false||result.review_current_terms!==true||!checkoutDraftMatches(result.draft,scope))throw new Error('Payment review transition could not be verified.');
   localStorage.removeItem(key);setDraft(result.draft);original.current=null;setReview(null);setState(null);setId(null);setProposal(null);
  }
  // Billing (the plan and its payments; Change plan is one press from there), never the old subscription screen.
  navigate({page:'billing',scope:ownerScope});
 });
 // The two routes a blocked payment can need: setting the Safe up, and finding the package that authorises these
 // terms. The repair itself is a call the panel makes.
 const kitBehind=(action:'set-up'|'update-kit'|'finish-setup'|'open-packages')=>{
  if(action==='open-packages')navigate(settingsRoute('catalog',ownerScope,{packageQuery:'Subscription Payment Rail',returnTo:{page:'billing',scope:ownerScope}}));
  else navigate(settingsRoute('pending-changes',ownerScope));
 };
 const subscriptionSlot=activeSubscription?<SubscriptionApprovalPanel autoPrepare key={`${review?.id??'active'}:${activeSubscription.payment.quote_digest}`} scope={scope} checkoutId={subscriptionOnly?undefined:review?.id} payment={activeSubscription.payment} tier={activeSubscription.tier} onFreshTerms={freshTerms} onKitBehind={kitBehind} onChanged={()=>{if(review)void run(()=>check(review.id));}}/>:undefined;
 const submit=(value:CheckoutReview)=>void run(async()=>{
  const fresh=await readProposal(value);if(!fresh.can_propose&&!fresh.can_retry)throw new Error('This original proposal must be recovered before another submission.');
  localStorage.setItem(`${key}:proposal:${value.id}`,'unknown');setProposal({...fresh,proposal_status:'unknown',can_propose:false,can_retry:false});
  const next=await consoleCall<ProposalStatus>('propose_checkout',{...checkoutArgs(scope),id:value.id});requireLive();if(!sameCheckoutScope(next.scope,scope)||next.checkout_id!==value.id||next.safe_tx_hash!==value.safe_tx_hash)throw new Error('Proposal result could not be verified.');setProposal(next);localStorage.setItem(`${key}:proposal:${value.id}`,next.proposal_status);
 });
 const proposalProjection=review?{reviewId:review.id,safeTxHash:review.safe_tx_hash,availability:(!proposal?'checking':proposal.can_propose||proposal.can_retry?'available':'unavailable') as 'checking'|'available'|'unavailable',state:(!proposal?'unknown':proposal.proposal_status==='submitted'||proposal.proposal_status==='proposed'?'submitted':proposal.proposal_status==='unknown'?'unknown':proposal.proposal_status==='refused'&&!proposal.can_retry?'unknown':'idle') as 'idle'|'submitted'|'unknown',reason:ownerProposalReason(proposal),onSubmit:submit}:undefined;
 const prepareDraft=async(revision:number,digest:string,draft:CheckoutDraft|null)=>{
  setPrepareRefusal(null);setAppliedWaitingOn(null);
  localStorage.setItem(key,'preparing');setRecovery('unavailable');
  let result:{checkout_review:CheckoutReview|null;subscription_only?:{payment:import('./PendingChangesPanel').CheckoutPaymentReference;tier:string};
   /** Nothing to sign; Orbit applied the change and these items left Pending changes. */applied?:boolean;draft?:CheckoutDraft;
   /** Settings this change needs that another party sets. */waiting_on_others?:{package_id?:string|null;owned_by?:string}[]};
  try{result=await consoleCall('prepare_checkout',{...checkoutArgs(scope),revision,digest});}
  catch(e){
   // Orbit answered and refused. A refused Prepare saved no review, so this is not a saved review to reopen: say why, in
   // plain words, with one way forward. Anything without an answer (the request never came back) still recovers
   // whatever may have been saved.
   if(typeof (e as {status?:unknown}).status!=='number'||!alive.current)throw e;
   localStorage.removeItem(key);setRecovery('empty');
   setPrepareRefusal({code:refusalData(e)?.code??null,detail:e instanceof Error?e.message:'Preparation was refused.'});setRefusalData(refusalData(e));
   return;
  }
  requireLive();
  // Nothing needed the owner's approval, so the change is already applied. No review, no
  // error, no "Reopen review": back to where the change was started, with Pending changes as they now are.
  if(result.applied===true&&!result.checkout_review){if(!result.draft||!checkoutDraftMatches(result.draft,scope))throw new Error('Saved changes could not be verified.');localStorage.removeItem(key);setRecovery('empty');setDraft(result.draft);setReview(null);original.current=null;setState(null);setId(null);setProposal(null);
   // Part of the change waits on someone else, so the page stays and says so.
   const waiting=waitingParties(result.waiting_on_others);if(waiting.length){setAppliedWaitingOn(waiting);return;}
   navigate(returnTo??settingsRoute('catalog',ownerScope),true);return;}
  if(result.subscription_only&&!result.checkout_review){const direct=result.subscription_only;if(!draft?.items.some(item=>item.intent.kind==='subscription'&&item.intent.tier===direct.tier&&samePayment(item.intent.payment,direct.payment)))throw new Error('The subscription result does not match Pending changes.');localStorage.setItem(`${key}:subscription`,JSON.stringify(direct));localStorage.removeItem(key);setRecovery('empty');setSubscriptionOnly(direct);return;}if(!result.checkout_review)throw new Error('No reviewed batch was returned.');accept(result.checkout_review);await check(result.checkout_review.id);
  navigate(settingsRoute('pending-changes',ownerScope,{review:{kind:'checkout',id:result.checkout_review.id},returnTo:returnTo??settingsRoute('on-chain-limits',ownerScope)}));
 };
 return <>{subscriptionOnly?subscriptionSlot:<PendingChangesPanel embedded={embedded} scope={scope} draft={draft} prepareRefusal={prepareRefusal} appliedWaitingOn={appliedWaitingOn} mandateRequired={draft?.mandate_required===true||prepareRefusal?.code==='mandate_required'} reviewReference={id} review={review} reviewState={state} recovery={recovery} busy={busy} loading={recovery==='loading'} error={error} chainLabel={chainName(ownerScope.chain)} safeUrl={proposal?.safe_url} proposal={proposalProjection} subscriptionApproval={subscriptionSlot} actions={{
  refreshDraft:()=>void run(readDraft),
  // The one way forward when a paid package needs a mandate.
  setLimits:()=>navigate(settingsRoute('mandate',ownerScope,{returnTo:settingsRoute('pending-changes',ownerScope)})),
  // `removal_needs_no_signature`: nothing on the Safe changes, so the package is removed here and now
  // (`remove_package`, no signature), then the removal-only item leaves the draft. Only removal-only items: anything
  // else in the draft stays for its own approval.
  removeNow:()=>void run(async()=>{
   try{const next=await removePackagesNow(scope,()=>alive.current);requireLive();setDraft(next);setPrepareRefusal(null);setRefusalData(null);}
   catch(e){
    // `package_in_root`: positions on the Safe still belong to it, so removing needs an approval after all.
    if(refusalData(e)?.code==='package_in_root'&&alive.current){setPrepareRefusal({code:'package_in_root',detail:e instanceof Error?e.message:''});return;}
    // Anything else: back to the plain card, where the failure line shows.
    if(alive.current){setPrepareRefusal(null);setRefusalData(null);}
    throw e;
   }
  }),
  recover:(_scope,value)=>void run(()=>recover(value)),
  check:(_scope,value)=>void run(()=>check(value)),
  remove:request=>void run(async()=>{if(!sameCheckoutScope(scope,request.scope))throw new Error('Checkout changed.');const next=await consoleCall<CheckoutDraft>('update_checkout_draft',{...checkoutArgs(request.scope),expected_revision:request.expected_revision,change:request.change});requireLive();if(!checkoutDraftMatches(next,scope))throw new Error('Saved changes could not be verified.');setDraft(next);}),
  prepare:(_scope,revision,digest)=>void run(()=>prepareDraft(revision,digest,draft)),
  // The chosen markets join the package's change, so it stays one change and one approval.
  chooseMarkets:(requested,marketRevision,prepare)=>void run(async()=>{
   if(!sameCheckoutScope(scope,requested))throw new Error('Checkout changed.');
   const next=await stageCheckoutIntent(scope,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[PERPS_PACKAGE],perp_market_revision:marketRevision},()=>alive.current);
   requireLive();setDraft(next);setPrepareRefusal(null);setRefusalData(null);
   if(prepare)await prepareDraft(next.revision,next.digest,next);
  }),
  download:original=>void run(async()=>{
   const result=await consoleCall<{review:CheckoutReview}>('get_checkout_export',{...checkoutArgs(scope),id:original.id});requireLive();
   if(JSON.stringify(result.review)!==JSON.stringify(original))throw new Error('The original export changed. Recover the saved review.');
   const url=URL.createObjectURL(new Blob([original.json],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=`makina-checkout-${original.id.slice(0,14)}.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);
  }),
  finalize:(_scope,value)=>void run(async()=>{const result=await consoleCall<CheckoutReviewState>('finalize_checkout',{...checkoutArgs(scope),id:value});requireLive();if(!checkoutReviewMatches(result.review,scope,value))throw new Error('Finalization returned another review.');setState(result);}),
  close:(_scope,value)=>void run(async()=>{const result=await consoleCall<{closed:boolean;draft:CheckoutDraft}>('close_checkout',{...checkoutArgs(scope),id:value});requireLive();if(result.closed!==true||!checkoutDraftMatches(result.draft,scope))throw new Error('Checkout closure could not be verified.');localStorage.removeItem(key);navigate(settingsRoute('catalog',ownerScope),true);setDraft(result.draft);setReview(null);original.current=null;setState(null);setId(null);setProposal(null);setRecovery('empty');}),
  // One act, two calls. The review being replaced is dead (expired, superseded or reverted), so the panel asks for a
  // fresh one and this waits for the retirement before preparing, because the panel owns no async.
  prepareAgain:(_scope,value,revision)=>void run(async()=>{
   if(!draft)throw new Error('Refresh current changes first.');
   localStorage.setItem(key,value);
   const retired=await consoleCall<{replaced:boolean;draft:CheckoutDraft}>('replace_checkout_review',{...checkoutArgs(scope),id:value,expected_revision:revision,acknowledge_prior_transaction_remains_valid:true});requireLive();
   if(retired.replaced!==true||!checkoutDraftMatches(retired.draft,scope))throw new Error('The expired review could not be retired. Recover it before preparing again.');
   localStorage.removeItem(key);
   setDraft(retired.draft);setReview(null);original.current=null;setState(null);setId(null);setProposal(null);setRecovery('empty');
   // The draft the retirement returns is the one to prepare from: retiring
   // a review can move the revision, and the panel's copy is from before.
   const prepared=await consoleCall<{checkout_review:CheckoutReview|null}>('prepare_checkout',{...checkoutArgs(scope),revision:retired.draft.revision,digest:retired.draft.digest});requireLive();
   if(!prepared.checkout_review)throw new Error('No reviewed batch was returned.');
   accept(prepared.checkout_review);await check(prepared.checkout_review.id);
  }),
  replace:(_scope,value)=>void run(async()=>{if(!draft)throw new Error('Refresh current changes first.');localStorage.setItem(key,value);const result=await consoleCall<{replaced:boolean;draft:CheckoutDraft}>('replace_checkout_review',{...checkoutArgs(scope),id:value,expected_revision:draft.revision,acknowledge_prior_transaction_remains_valid:true});requireLive();if(result.replaced!==true||!checkoutDraftMatches(result.draft,scope))throw new Error('Replacement could not be verified. Recover the original review.');localStorage.removeItem(key);navigate(settingsRoute('pending-changes',ownerScope),true);setDraft(result.draft);setReview(null);original.current=null;setState(null);setId(null);setProposal(null);setRecovery('empty');}),
  configurePermission:(requested,packageId)=>{
   requireLive();if(!sameCheckoutScope(scope,requested))throw new Error('The selected wallet changed.');
   if(packageId!=='dialectic/gas-top-up'&&packageId!=='dialectic/erc20-transfers')throw new Error('Unknown permission package.');
   navigate(settingsRoute(packageId==='dialectic/gas-top-up'?'gas-top-ups':'token-transfers',ownerScope));
  },
  edit:(requested,item)=>{
   requireLive();if(!sameCheckoutScope(scope,requested))throw new Error('The selected wallet changed.');
   const intent=item.intent;
   if(intent.kind==='permission_root')navigate(settingsRoute((intent.gas_top_up_revision||intent.package_ids.includes('dialectic/gas-top-up'))?'gas-top-ups':(intent.erc20_allowlist_revision||intent.package_ids.includes('dialectic/erc20-transfers'))?'token-transfers':intent.package_ids.includes(PERPS_PACKAGE)?'perp-markets':'catalog',ownerScope));
   else navigate(intent.kind==='subscription'?settingsRoute('subscription',ownerScope):settingsRoute('on-chain-limits',ownerScope));
  },
  backToEditing:()=>navigate(returnTo??settingsRoute('on-chain-limits',ownerScope)),
 }}/> }</>
}
/** Staging is local only. The parent owns the verified module identity. */
export function useControlCheckout(scope:CheckoutScope|null,open:()=>void):ControlCheckout {
 const [pending,setPending]=useState<ControlCheckoutHandoff[]>([]);
 const generation=useRef({key:scope?keyFor(scope):'',value:0});const currentKey=scope?keyFor(scope):'';if(generation.current.key!==currentKey)generation.current={key:currentKey,value:generation.current.value+1};
 useEffect(()=>()=>{generation.current.value++;},[]);
 useEffect(()=>{setPending([]);},[scope?.safe,scope?.expected_chain_id,scope?.expected_safe,scope?.module]);
 return {pending,open,stage:async change=>{
  if(!scope||change.scope.safe!==scope.safe||change.scope.chainId!==scope.expected_chain_id||change.scope.address.toLowerCase()!==scope.expected_safe.toLowerCase()||change.review.before.module.toLowerCase()!==scope.module.toLowerCase())throw new Error('The selected wallet changed.');
  const token=generation.current.value;const valid=()=>generation.current.value===token;
  await stageCheckoutIntent(scope,{kind:'module_control',review_id:change.review.id},valid);if(!valid())return;setPending(old=>[...old.filter(p=>p.review.id!==change.review.id),change]);
 }};
}
