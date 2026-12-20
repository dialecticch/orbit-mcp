import {UpdateInFlight} from './updateInFlight';
import {WaitChoice,WAIT_CHOICE_NEEDED} from '../components/WaitChoice';
import {MarketsChoice,MARKET_LIST_NEEDED,PERPS_PACKAGE} from '../components/MarketsChoice';
import {Address} from '../wizard/Address';
import {setupPackageName} from '../wizard/PackageSelection';
import {SignedSteps,textStep,typedStep} from './SignedSteps';
import {chainName} from './ChainIcon';
import {useContext,useEffect,useRef,useState,type ReactNode} from 'react';
import {Trouble} from '../wizard/Trouble';
import {chainKeyForId,safeQueueUrl} from '../wizard/safeApp';
import {reviewedControlValue} from './OnchainControlsPanel';
import {PermissionChanges,type PermissionReview} from './PermissionChanges';
import {SettingsApproval,settingsBlocked} from '../components/SettingsApproval';

import {withGlyphs} from '../components/Glyph';
/** Backend checkout scope and durable draft, not transaction authority. */
export interface CheckoutScope {safe:string;expected_safe:string;expected_chain_id:number;module:string}
/** A checkout scope as the console tools take it — flat, the module an optional check. */
export const checkoutArgs=(s:CheckoutScope)=>({safe:s.safe,expected_safe:s.expected_safe,expected_chain_id:s.expected_chain_id,expected_module:s.module});
export interface CheckoutPaymentReference {
 payer:{safe:string;chain:string;chain_id:number;safe_address:string;module_address:string};quote_digest:string;
}
export type CheckoutIntent =
 | {kind:'module_control';review_id:string}
 | {kind:'permission_root';gas_top_up_revision:string|null;erc20_allowlist_revision:string|null;package_ids:string[];/** The saved market list this change carries. */perp_market_revision?:string|null}
 | {kind:'subscription';tier:string;payment:CheckoutPaymentReference};
export interface CheckoutItem {id:string;intent:CheckoutIntent}
export interface CheckoutDraft {schema_version:1;scope:CheckoutScope;revision:number;items:CheckoutItem[];digest:string;/** A paid package here needs a mandate before Prepare can succeed. */mandate_required?:boolean;/** Limits are drafted but not signed yet. */mandate_pending_signature?:boolean;/** The configured agent wallet and guardian. */operator?:string|null;guardian?:string|null}
export interface CheckoutTypedCall {to:string;sig:string;args:string[];summary:string}
export interface CheckoutPackagePin {id:string;version:string;content_hash:string|null;manifest_digest:string}
export interface CheckoutChange {field:string;before:unknown;requested:unknown}
/** Host projection of the frozen artifact. json is the original export string. */
export interface CheckoutReview {
 id:string;scope:CheckoutScope;draft_revision:number;draft_digest:string;json:string;preimage:unknown;
 safe_tx_hash:string;calls:string[];simulation:{verified:boolean};module_postconditions?:unknown;root:unknown|null;
 typed_calls?:CheckoutTypedCall[];changes?:CheckoutChange[];packages?:CheckoutPackagePin[];permission_review?:PermissionReview|null;authority_changes?:string[];approval_scope?:{package_id:string;name:string;positions:string[];sentence:string}[];approval_scope_note?:string;labels?:Record<string,string>;
 /** The settings this approval also approves (from the frozen root binding). */
 settings_review?:unknown;
}
export interface CheckoutExecution {transaction_hash:string;block_number:number;block_hash:string;safe_tx_hash:string}
export interface CheckoutReviewState {
 review:CheckoutReview;
 /**
  * Four outcomes: `reverted` ran and failed, `not_observed` never ran and both event reads answered, and `unknown` is a
  * read that did not answer at all. Only the first two may be told to a person as something that will not run again.
  */
 execution_status:'pending'|'not_observed'|'confirmed'|'reverted'|'unknown';
 execution?:CheckoutExecution|null;
 /** Why Orbit could not tell, in its own words. Shown, never paraphrased. */
 execution_unreadable?:string|null;
 /** Unix seconds, so the card can flip itself at the boundary. */
 review_expires_at?:number;
 review_expired?:boolean;
 postconditions_met:boolean;local_root_active:boolean;subscription_approval?:unknown;completion_confirmed:boolean;
 /** "settling" once the change ran and Orbit waits for the network to settle it; Orbit then finishes by itself. */
 run_state?:string|null;
 /** Orbit's sentence while settling. Shown as is. */
 settling_note?:string|null;
 /** Why it is still settling, when the network connections are the reason. Orbit's owner sentence, shown as is. */
 settling_reason?:string|null;
}
/** Orbit's own sentence, for an answer that says settling without one. */
export const SETTLING_FALLBACK='Your change ran; Orbit is waiting a minute or two for the network to settle it.';
/** Orbit's settling sentence while `run_state` is "settling", else null. Never shown as waiting for approval. */
/** Why the change is still settling (the network connections), or null. Only while settling. */
export function settlingReason(s:Pick<CheckoutReviewState,'run_state'|'settling_reason'>|null|undefined):string|null {
 if(s?.run_state!=='settling')return null;
 return typeof s.settling_reason==='string'&&s.settling_reason.trim()?s.settling_reason.trim():null;
}
export function settlingNote(s:Pick<CheckoutReviewState,'run_state'|'settling_note'>|null|undefined):string|null {
 if(s?.run_state!=='settling')return null;
 return typeof s.settling_note==='string'&&s.settling_note.trim()?s.settling_note:SETTLING_FALLBACK;
}
export interface CheckoutRemoveRequest {scope:CheckoutScope;expected_revision:number;change:{kind:'remove';item_id:string}}
/** Presentation projection only. Host retains exact producer DTO and durable attempts. */
export interface CheckoutProposal {
 reviewId:string;safeTxHash:string;availability:'checking'|'available'|'unavailable';
 state:'idle'|'submitting'|'submitted'|'unknown';reason?:string;onSubmit:(review:CheckoutReview)=>void;
}
export interface PendingChangesActions {
 /**
  * Replace the dead review by its own id and prepare from the current draft, as one action: the review the user is
  * looking at can never run, so there is nothing to weigh or acknowledge. Two calls in the host, one act here.
  */
 prepareAgain?:(scope:CheckoutScope,id:string,revision:number)=>void;
 configurePermission?:(scope:CheckoutScope,packageId:'dialectic/gas-top-up'|'dialectic/erc20-transfers')=>void;
 // Host owns async errors, fresh preflight, scope invalidation and durable recovery.
 refreshDraft:(scope:CheckoutScope)=>void;
 /** To the mandate interview, returning here when it is done. */
 setLimits?:()=>void;
 /** After `removal_needs_no_signature`, remove the package straight away (`remove_package`, no signature). */
 removeNow?:(scope:CheckoutScope)=>void;
 remove:(request:CheckoutRemoveRequest)=>void;
 prepare:(scope:CheckoutScope,revision:number,digest:string)=>void;
 recover:(scope:CheckoutScope,id:string|null)=>void;
 check:(scope:CheckoutScope,id:string)=>void;
 download:(review:CheckoutReview)=>void;
 finalize:(scope:CheckoutScope,id:string)=>void;
 edit?:(scope:CheckoutScope,item:CheckoutItem)=>void;
 /** The markets a pending Hyperliquid package was missing, just saved: they join its change. `prepare` goes straight on. */
 chooseMarkets?:(scope:CheckoutScope,revision:string,prepare:boolean)=>void;
 backToEditing?:()=>void;
 close?:(scope:CheckoutScope,id:string)=>void;
 replace?:(scope:CheckoutScope,id:string)=>void;
}
export interface PendingChangesPanelProps {
 /**
  * Does this draft need a signed mandate before owners can approve it, and is one already waiting for signature?
  * Paid packages do; knowing it beforehand avoids a Prepare that could never succeed.
  */
 mandateRequired?:boolean;
 scope:CheckoutScope;draft:CheckoutDraft|null;reviewReference:string|null;review:CheckoutReview|null;
 reviewState:CheckoutReviewState|null;
 /** 'empty' must be an authoritative host recovery read, not a default on mount. */
 recovery:'loading'|'empty'|'found'|'unavailable';
 actions:PendingChangesActions;loading?:boolean;busy?:boolean;error?:string|null;safeUrl?:string|null;chainLabel?:string;
 itemDetails?:Record<string,{label?:string;before?:string;requested?:string}>;
 /** Host-owned signed module approval continuation. Payment collection stays separate. */
 subscriptionApproval?:ReactNode;
 proposal?:CheckoutProposal;
 /** Orbit refused Prepare. Its typed code (if any) picks the words; the exact reason is only copied for the agent. */
 prepareRefusal?:{code:string|null;detail:string}|null;
 /** The change was applied on the owner's side; a setting it needs is these parties' to set. */
 appliedWaitingOn?:string[]|null;
 /** Shown inside the Changes-to-approve tray, which has its own heading and way back. Hides the panel's own heading row; nothing else changes. */
 embedded?:boolean;
}
const address=(v:unknown):v is string=>typeof v==='string'&&/^0x[0-9a-f]{40}$/i.test(v)&&!/^0x0{40}$/i.test(v);
const digest=(v:unknown):v is string=>typeof v==='string'&&/^(0x)?[0-9a-f]{64}$/i.test(v);
const txHash=(v:unknown):v is string=>typeof v==='string'&&/^0x[0-9a-f]{64}$/i.test(v);
const revision=(v:unknown):v is number=>typeof v==='number'&&Number.isSafeInteger(v)&&v>=0;
export function validCheckoutScope(s:CheckoutScope):boolean {
 return !!s&&typeof s.safe==='string'&&!!s.safe.trim()&&address(s.expected_safe)&&address(s.module)&&Number.isSafeInteger(s.expected_chain_id)&&s.expected_chain_id>0;
}
export function sameCheckoutScope(a:CheckoutScope,b:CheckoutScope):boolean {
 return validCheckoutScope(a)&&validCheckoutScope(b)&&a.safe===b.safe&&a.expected_chain_id===b.expected_chain_id&&a.expected_safe.toLowerCase()===b.expected_safe.toLowerCase()&&a.module.toLowerCase()===b.module.toLowerCase();
}
export function checkoutDraftMatches(d:CheckoutDraft|null,scope:CheckoutScope):d is CheckoutDraft {
 return !!d&&d.schema_version===1&&sameCheckoutScope(d.scope,scope)&&revision(d.revision)&&digest(d.digest)&&Array.isArray(d.items)&&d.items.every(item=>typeof item.id==='string'&&!!item.id&&!!item.intent&&['module_control','permission_root','subscription'].includes(item.intent.kind))&&new Set(d.items.map(i=>i.id)).size===d.items.length;
}
export function checkoutReviewMatches(r:CheckoutReview|null,scope:CheckoutScope,id:string|null):r is CheckoutReview {
 if(!r||!id||r.id!==id||!sameCheckoutScope(r.scope,scope)||!revision(r.draft_revision)||!digest(r.draft_digest)||!txHash(r.safe_tx_hash)||r.simulation?.verified!==true||!Array.isArray(r.calls)||!r.calls.length||r.calls.some(c=>typeof c!=='string'||!c.trim())||r.preimage===null||r.preimage===undefined||r.root===undefined||typeof r.json!=='string')return false;
 // Parse for scope/shape validation only. Never stringify this parsed export for download.
 try{const body=JSON.parse(r.json);return String(body.chainId)===String(scope.expected_chain_id)&&typeof body.meta?.createdFromSafeAddress==='string'&&body.meta.createdFromSafeAddress.toLowerCase()===scope.expected_safe.toLowerCase()&&Array.isArray(body.transactions)&&body.transactions.length>0;}catch{return false;}
}
function sameOpaque(a:unknown,b:unknown):boolean {try{return JSON.stringify(a)===JSON.stringify(b);}catch{return false;}}
export function checkoutStateMatches(s:CheckoutReviewState|null,r:CheckoutReview):s is CheckoutReviewState {
 if(!s||!checkoutReviewMatches(s.review,r.scope,r.id)||!['pending','not_observed','confirmed','reverted','unknown'].includes(s.execution_status))return false;
 const observed=s.review;
 return observed.json===r.json&&observed.safe_tx_hash.toLowerCase()===r.safe_tx_hash.toLowerCase()&&observed.draft_revision===r.draft_revision&&observed.draft_digest===r.draft_digest&&sameOpaque(observed.preimage,r.preimage)&&sameOpaque(observed.root,r.root)&&sameOpaque(observed.module_postconditions,r.module_postconditions)&&sameOpaque(observed.calls,r.calls)&&sameOpaque(observed.typed_calls,r.typed_calls)&&sameOpaque(observed.changes,r.changes)&&sameOpaque(observed.packages,r.packages);
}
export function checkoutExecutionConfirmed(s:CheckoutReviewState|null,r:CheckoutReview):boolean {
 if(!checkoutStateMatches(s,r)||s.execution_status!=='confirmed'||s.postconditions_met!==true||!s.execution)return false;
 const e=s.execution;
 return txHash(e.transaction_hash)&&txHash(e.block_hash)&&revision(e.block_number)&&txHash(e.safe_tx_hash)&&e.safe_tx_hash.toLowerCase()===r.safe_tx_hash.toLowerCase();
}
export function checkoutComplete(s:CheckoutReviewState|null,r:CheckoutReview):boolean {
 return checkoutExecutionConfirmed(s,r)&&s!.completion_confirmed===true&&(r.root===null||s!.local_root_active===true);
}
/**
 * The Safe app's own queue link for a chain this build knows. A chain absent from this table still gets the honest
 * "no link" line, because inventing a URL for an unknown chain is worse than saying so.
 */
export function safeAppQueueUrl(chainId:number,address:string):string|null {
 // One prefix table for every Safe app link the page builds.
 return safeQueueUrl(chainKeyForId(chainId),address);
}
export function checkoutSafeUrl(value:string|null|undefined):string|null {
 if(!value)return null;try{const u=new URL(value);return u.protocol==='https:'&&!u.username&&!u.password?u.href:null;}catch{return null;}
}
/**
 * Has the shown review lapsed, at this instant? The expiry is a wall-clock boundary, so it is derived from
 * `review_expires_at` rather than from a `review_expired` flag computed when the response was written (stale by the
 * time it is read). The flag is the fallback for a response that carries no timestamp.
 */
export function checkoutReviewExpired(s:CheckoutReviewState|null,nowSeconds:number):boolean {
 if(!s)return false;
 return typeof s.review_expires_at==='number'&&Number.isFinite(s.review_expires_at)?s.review_expires_at<=nowSeconds:s.review_expired===true;
}
export function pendingChangesModel(p:PendingChangesPanelProps,nowSeconds:number=Math.floor(Date.now()/1000)) {
 const scopeValid=validCheckoutScope(p.scope),draftValid=checkoutDraftMatches(p.draft,p.scope);
 const frozen=checkoutReviewMatches(p.review,p.scope,p.reviewReference)?p.review:null;
 const observed=p.recovery==='found'&&frozen&&checkoutStateMatches(p.reviewState,frozen)?p.reviewState:null;
 const locked=!!p.busy||!!p.loading||p.recovery==='loading';
 const hasReference=!!p.reviewReference||!!p.review||!!p.reviewState||p.recovery==='found';
 const editable=scopeValid&&draftValid&&!locked&&!hasReference&&p.recovery==='empty';
 const executed=!!frozen&&checkoutExecutionConfirmed(observed,frozen),complete=!!frozen&&checkoutComplete(observed,frozen);
 // It ran and the network is settling it. Not waiting for approval: nothing to send, download, replace or finish.
 const settling=!!frozen&&!complete&&settlingNote(observed)!==null;
 const waiting=!settling&&observed?.execution_status==='pending'&&!observed.execution&&!observed.completion_confirmed;
 const proposal=frozen&&p.proposal?.reviewId===frozen.id&&txHash(p.proposal.safeTxHash)&&p.proposal.safeTxHash.toLowerCase()===frozen.safe_tx_hash.toLowerCase()?p.proposal:null;
 const permissionItems=draftValid?p.draft!.items.filter(item=>item.intent.kind==='permission_root'):[];
 const selected=new Set(permissionItems.flatMap(item=>item.intent.kind==='permission_root'?item.intent.package_ids:[]));
 const needsGas=selected.has('dialectic/gas-top-up')&&!permissionItems.some(item=>item.intent.kind==='permission_root'&&!!item.intent.gas_top_up_revision);
 const needsErc=selected.has('dialectic/erc20-transfers')&&!permissionItems.some(item=>item.intent.kind==='permission_root'&&!!item.intent.erc20_allowlist_revision);
 // Plain words for each step still needed before Prepare.
 const permissionPrerequisites=[...(needsGas?[{id:'dialectic/gas-top-up',need:'Choose who gets fee top-ups before preparing.',action:'Set up fee top-ups'}]:[]),...(needsErc?[{id:'dialectic/erc20-transfers',need:'Choose which token can be sent to which address before preparing.',action:'Set up allowed transfers'}]:[])];
 const idleProposal=!p.proposal||proposal?.state==='idle';
 const exportReady=idleProposal&&(!p.proposal||proposal?.availability!=='checking');
 // Three ways a review can be dead while the nonce says the Safe moved on, and one by time alone. None of them is
 // `unknown`: there Orbit does not know whether a transaction exists, so it may never be offered a replacement.
 const reverted=!!observed&&observed.execution_status==='reverted';
 const superseded=!!observed&&observed.execution_status==='not_observed';
 const unreadable=!!observed&&observed.execution_status==='unknown';
 const expired=!executed&&!settling&&!reverted&&!superseded&&!unreadable&&checkoutReviewExpired(observed,nowSeconds);
 const dead=!executed&&(reverted||superseded||expired);
 return {scopeValid,draftValid,frozen,observed,locked,hasReference,editable,executed,complete,settling,proposal,permissionPrerequisites,
  reverted,superseded,unreadable,expired,dead,
  // No acknowledgement gate: acknowledging exists to pause someone replacing
  // a LIVE review their owners may be signing. A dead one deserves no pause.
  canPrepareAgain:!!frozen&&!locked&&draftValid&&dead&&!!p.actions.prepareAgain,
  // A mandate that is required and unsigned makes Prepare unreachable rather
  // than merely refused, so the click that cannot succeed is not offered.
  canPrepare:editable&&p.draft!.items.length>0&&permissionPrerequisites.length===0&&!p.mandateRequired,
  canRecover:scopeValid&&!locked,
  canCheck:scopeValid&&!locked&&!!p.reviewReference,
  canDownload:!!frozen&&!locked&&!!waiting&&exportReady,
  canPropose:!!frozen&&!locked&&!!waiting&&proposal?.state==='idle'&&proposal.availability==='available',
  canClose:!!frozen&&!locked&&complete&&!!p.actions.close,
  canReplace:!!frozen&&!locked&&!!waiting&&draftValid&&!!p.actions.replace&&!expired&&(!p.proposal||!!proposal&&proposal.state!=='submitting'),
  canFinalize:!!frozen&&!locked&&executed&&!settling&&frozen.root!==null&&observed?.local_root_active===false,
  showSubscription:!!frozen&&executed&&!settling&&(frozen.root===null||observed?.local_root_active===true)&&!complete,
 };
}
export function configurePendingPermission(p:PendingChangesPanelProps,packageId:string):void {
 const m=pendingChangesModel(p);
 if(!m.editable||!p.actions.configurePermission||!m.permissionPrerequisites.some(item=>item.id===packageId)||(packageId!=='dialectic/gas-top-up'&&packageId!=='dialectic/erc20-transfers'))throw new Error('Refresh the pending permission requirements.');
 p.actions.configurePermission(p.scope,packageId);
}
export type PendingChangesAction='refresh'|'remove'|'prepare'|'recover'|'check'|'download'|'finalize'|'edit'|'propose'|'close'|'replace'|'prepare-again'|'set-limits'|'remove-now';
/** Recheck view gates on every explicit event; host must still preflight current authority. */
export function dispatchPendingChanges(p:PendingChangesPanelProps,action:PendingChangesAction,itemId?:string,replacementAcknowledged=false):void {
 const m=pendingChangesModel(p);
 if(!m.scopeValid||m.locked)throw new Error('Wait for the selected wallet to finish loading.');
 if(action==='refresh'){p.actions.refreshDraft(p.scope);return;}
 if(action==='recover'&&m.canRecover){p.actions.recover(p.scope,p.reviewReference);return;}
 if(action==='check'&&m.canCheck){p.actions.check(p.scope,p.reviewReference!);return;}
 if(action==='prepare'&&m.canPrepare){p.actions.prepare(p.scope,p.draft!.revision,p.draft!.digest);return;}
 if(action==='set-limits'&&p.actions.setLimits){p.actions.setLimits();return;}
 if(action==='remove-now'&&p.actions.removeNow&&p.prepareRefusal?.code==='removal_needs_no_signature'){p.actions.removeNow(p.scope);return;}
 if(action==='download'&&m.canDownload){p.actions.download(m.frozen!);return;}
 if(action==='propose'&&m.canPropose){m.proposal!.onSubmit(m.frozen!);return;}
 if(action==='close'&&m.canClose){p.actions.close!(p.scope,m.frozen!.id);return;}
 if(action==='replace'&&m.canReplace&&replacementAcknowledged===true){p.actions.replace!(p.scope,m.frozen!.id);return;}
 if(action==='prepare-again'&&m.canPrepareAgain){p.actions.prepareAgain!(p.scope,m.frozen!.id,p.draft!.revision);return;}
 if(action==='finalize'&&m.canFinalize){p.actions.finalize(p.scope,m.frozen!.id);return;}
 if((action==='remove'||action==='edit')&&m.editable){const item=p.draft!.items.find(i=>i.id===itemId);if(item){if(action==='remove'){p.actions.remove({scope:p.scope,expected_revision:p.draft!.revision,change:{kind:'remove',item_id:item.id}});return;}if(p.actions.edit){p.actions.edit(p.scope,item);return;}}}
 throw new Error('Recover the exact review or refresh this draft before continuing.');
}
/** A package review whose permissions do not change is settings only. Fails closed: only when the
 * review says, call by call, that nothing beyond price routes changes (`authority_changes` empty). */
export function settingsOnlyReview(review:CheckoutReview,draft:CheckoutDraft|null):boolean {
 return review.root===null&&Array.isArray(review.authority_changes)&&review.authority_changes.length===0&&!!draft?.items.some(i=>i.intent.kind==='permission_root');
}
/** A change that adds Hyperliquid Perpetuals for the first time: an update keeps the markets the wallet has. */
const firstMarkets=(item:CheckoutItem)=>item.intent.kind==='permission_root'&&item.intent.package_ids.includes(PERPS_PACKAGE)&&(item.intent as {update?:boolean}).update!==true;
function itemLabel(item:CheckoutItem):string {
 switch(item.intent.kind){case 'module_control':return 'On-chain controls';case 'permission_root':return item.intent.gas_top_up_revision&&item.intent.erc20_allowlist_revision?'Gas and token permissions':item.intent.gas_top_up_revision?'Gas top-ups':item.intent.erc20_allowlist_revision?'Token transfers':'Package permissions';case 'subscription':return 'Subscription approval';}
}
function IntentDetails({item}:{item:CheckoutItem}) {
 const i=item.intent;
 if(i.kind==='module_control')return <p className="small muted">Safety limits you approve.</p>;
 if(i.kind==='subscription')return <p className="small muted">{i.tier==='basic'?'Basic':i.tier==='pro'?'Pro':i.tier} tier · The payment itself is collected separately.</p>;
 return <><p className="small muted">{[i.gas_top_up_revision?'Fee top-ups':null,i.erc20_allowlist_revision?'Token transfers':null,i.package_ids.length?`${i.package_ids.length} package${i.package_ids.length===1?'':'s'}`:null].filter(Boolean).join(' · ')}</p>{i.package_ids.length>0&&<ul>{i.package_ids.map(id=><li key={id}>{setupPackageName(id)}</li>)}</ul>}</>;
}
function opaqueText(value:unknown):string {if(typeof value==='string')return value;try{return JSON.stringify(value,null,2)??'Unavailable';}catch{return 'Details unavailable';}}
function ReviewDetails({review,draft}:{review:CheckoutReview;draft:CheckoutDraft|null}) {
 // The configured wallets from the draft read, so addOperator reads as on the setup page.
 const stepScope={safe:review.scope.expected_safe,module:review.scope.module,operator:draft?.operator??null,guardian:draft?.guardian??null};
 return <section aria-label="Review changes">
  {settingsOnlyReview(review,draft)&&<p className="small">Settings only. Your permissions stay the same.</p>}
  {!!review.changes?.length&&<><h4>What changes</h4>{review.changes.filter(change=>change.field!=='root'||!review.permission_review).map((change,i)=>{const before=reviewedControlValue(change.field,change.before,review.labels,'before'),requested=reviewedControlValue(change.field,change.requested,review.labels,'requested');return <section className="pending-preview-item" key={i}><div><strong>{before?.label??change.field}</strong><dl className="readable-details"><div><dt>Active / before</dt><dd>{before?.value??opaqueText(change.before)}</dd></div><div><dt>Requested</dt><dd>{requested?.value??opaqueText(change.requested)}</dd></div></dl></div></section>;})}</>}
  {review.root===null&&review.authority_changes?.map((t,i)=><p className="small" key={i}>{t}</p>)}
  {(!!review.approval_scope?.length||!!review.approval_scope_note)&&<><h4>What this approval covers</h4>{review.approval_scope?.map(s=><p className="small" key={s.package_id}>{s.sentence}</p>)}{review.approval_scope_note&&<p className="small">{review.approval_scope_note}</p>}</>}
  <SettingsApproval value={review.settings_review} chain={review.scope.expected_chain_id}/>
  {review.permission_review?<PermissionChanges review={review.permission_review}/>:review.root!==null&&<p className="small muted">Permission details were not recorded for this older transaction.</p>}
  {!!review.packages?.length&&<><h4>Package versions</h4>{review.packages.map((pkg,i)=><section className="pending-preview-item" key={i}><div><strong>{pkg.id}</strong><dl className="readable-details"><div><dt>Version</dt><dd>{pkg.version}</dd></div></dl></div></section>)}</>}
  <h4>Steps you approve</h4><SignedSteps steps={review.typed_calls?.length?review.typed_calls.map(c=>typedStep(c,stepScope)):review.calls.map(c=>textStep(c,stepScope))}/><p className="small muted">Simulated successfully before it was saved.</p>
 </section>;
}
export type CheckoutPrimary='copy-details'|'prepare'|'recover'|'check'|'download'|'propose'|'finalize'|'close'|'safe'|'prepare-again'|'set-limits'|'remove-now';
export interface CheckoutPresentation {
 headline:string;sentence:string;primary?:{label:string;action:CheckoutPrimary};
 /** A quiet second way forward, when one exists. */
 secondary?:{label:string;action:'prepare'};
 /** One line under the sentence, for a consequence the user must not miss. */
 consequence?:string;
 /** The heading the review's own rows keep, when the review is no longer live. */
 rowsLabel?:string;
}
const SAFE_APP_SENTENCE='Download the batch, import it under New transaction → Transaction Builder, then sign and execute.';
/** One headline, one sentence and at most one primary per state. The state machine itself is unchanged. */
export function checkoutPresentation(p:PendingChangesPanelProps,exportMode=false,hasSafeUrl=false,nowSeconds:number=Math.floor(Date.now()/1000)):CheckoutPresentation {
 const m=pendingChangesModel(p,nowSeconds),review=m.frozen,status=m.observed;
 const safe=(fallback:CheckoutPrimary='check')=>({label:hasSafeUrl?'Open your wallet':'Check again',action:hasSafeUrl?'safe' as const:fallback});
 if(p.recovery==='loading'||p.loading)return {headline:'Loading…',sentence:'Reading your saved changes.'};
 if(p.recovery==='unavailable'||m.hasReference&&!review)return {headline:'Reopen your saved review.',sentence:'The saved review couldn’t be loaded. Reopen it before doing anything else.',primary:{label:'Reopen review',action:'recover'}};
 if(!review){
  // Never a bare "Done" when part of the change waits on someone else.
  if(p.appliedWaitingOn?.length&&(!m.draftValid||p.draft!.items.length===0))return {headline:'Done on your side.',sentence:`A setting this change needs is set by ${p.appliedWaitingOn.join(' and ')}, so it waits on them. There’s nothing for you to approve.`};
  if(!m.draftValid||p.draft!.items.length===0)return {headline:'Nothing to approve yet.',sentence:'Changes you make in Packages, Permissions or Protection collect here for one approval.'};
  // The mandate comes first, so the page says so before the click rather than refusing after it. Prepare is not
  // rendered in either state, which makes the refusal unreachable from this page. Prepare needs limits drafted, not
  // signed: once drafted the host stops reporting mandateRequired, so there is no "waiting to sign" state here.
  if(p.mandateRequired)return {headline:'Set your agent’s limits first.',sentence:'This change needs limits for your agent first. It takes five questions.',primary:{label:'Set limits',action:'set-limits'}};
  // A refused Prepare says why, and nothing was sent or saved.
  // Two instruction sources disagree; only the curator's update helps.
  // One question, answered here; Prepare runs again after it.
  if(p.prepareRefusal?.code===WAIT_CHOICE_NEEDED)return {headline:'One choice before you approve.',sentence:'Choose how long your agent waits between actions of the same kind. It goes into this approval.'};
  if(p.prepareRefusal?.code===MARKET_LIST_NEEDED&&p.actions.chooseMarkets)return {headline:'Choose markets',sentence:'Hyperliquid · USDC margin'};
  if(p.prepareRefusal?.code==='instruction_key_collision')return {headline:'This package can’t be prepared with your current setup.',sentence:'Your curator needs to publish an update. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  // Preparing again cannot help: the Safe's setup hasn't finished on chain.
  if(p.prepareRefusal?.code==='first_selection_through_setup')return {headline:'Finish setting up this wallet first.',sentence:'This wallet has no package permissions yet. Once its setup is done you can add them here; you’ll approve the permissions once. Nothing was sent.'};
  // The installed package is fine; the Safe's permissions predate it.
  // The three refusals a removal or update can meet at Prepare. Nothing was sent.
  if(p.prepareRefusal?.code==='removal_needs_no_signature')return p.actions.removeNow
   ?{headline:'This removal needs no approval.',sentence:'Nothing on your wallet changes, so there’s nothing to sign. Remove it now and your agent stops using it straight away.',primary:{label:'Remove now',action:'remove-now'}}
   :{headline:'This removal needs no approval.',sentence:'Nothing on your wallet changes, so there’s nothing to sign. Ask your agent to remove the package; it can do it straight away. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  if(p.prepareRefusal?.code==='package_in_both_lists')return {headline:'One package is both added and removed.',sentence:'Edit or remove one of these changes, then prepare again. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  if(p.prepareRefusal?.code==='package_in_root')return {headline:'This package still has positions on your wallet.',sentence:'So removing it needs your approval after all. Prepare again to approve it in your Safe app. Nothing changed.',primary:{label:'Prepare again',action:'prepare'}};
  if(p.prepareRefusal?.code==='root_changed')return {headline:'Your wallet changed since these were saved.',sentence:'Prepare again to build the transaction from your wallet as it is now. Nothing was sent.',primary:{label:'Prepare again',action:'prepare'}};
  if(p.prepareRefusal?.code==='removal_needs_root_record')return {headline:'This package can’t be removed from here yet.',sentence:'Orbit can’t find the record of your wallet’s current permissions, which it needs to work out what to remove. Your agent can check why. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  if(p.prepareRefusal?.code==='package_not_installed')return {headline:'A package here isn’t installed any more.',sentence:'Remove that change, then prepare again. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  if(p.prepareRefusal?.code==='permissions_update_required')return {headline:'Your permissions need an update first.',sentence:'Your wallet’s permissions predate the updated subscription package. Your next permissions update brings it in. Nothing was sent.',primary:{label:'Copy details for your agent',action:'copy-details'}};
  if(p.prepareRefusal)return p.prepareRefusal.code==='package_update_required'
   ?{headline:'This payment can’t be prepared yet.',sentence:'The subscription package needs an update from its publisher before it can take payments. Nothing was sent. Your agent can check for the update.',primary:{label:'Copy details for your agent',action:'copy-details'}}
   :{headline:'Your changes couldn’t be prepared.',sentence:'Orbit checked them and stopped before building the transaction, so nothing was sent. Your agent can see why.',primary:{label:'Copy details for your agent',action:'copy-details'},secondary:{label:'Try again',action:'prepare'}};
  return {headline:'Review your changes.',sentence:'These changes go to you as one transaction.',primary:{label:'Prepare for approval',action:'prepare'}};
 }
 if(m.complete)return {headline:'Done.',sentence:'Your changes are active.',primary:{label:'Back to Manage',action:'close'}};
 // Orbit finishes by itself once the network settles it; this page keeps checking.
 if(m.settling){const why=settlingReason(status);return {headline:'Almost done.',sentence:settlingNote(status)!,...(why?{consequence:why}:{})};}
 if(m.executed&&review.root!==null&&!status?.local_root_active)return {headline:'Approved. Finishing up.',sentence:'You approved it; Orbit is activating the change.',primary:{label:'Finish',action:'finalize'}};
 if(m.executed)return {headline:'Approved. A few checks left.',sentence:'Confirming that everything is in place.',primary:{label:'Check again',action:'check'}};
 // It ran and failed: never "not sent" and never "nothing was charged" (the network fee was spent). The Safe's
 // failure event carries no reason, so the card never invents one or guesses which call failed.
 if(m.reverted)return {headline:'Your change didn’t take effect.',sentence:'You ran this transaction and it failed on chain, so nothing changed.',
  consequence:'The network fee was spent. This exact transaction can never run again, so preparing a fresh one is safe.',
  rowsLabel:'Failed review',primary:{label:'Prepare again',action:'prepare-again'}};
 // The nonce moved, both event reads answered, and neither event is this transaction's: it never ran and never can,
 // so the card offers a way out.
 if(m.superseded)return {headline:'Your wallet changed since this review.',sentence:'The reviewed transaction was not sent, and it can’t run now. Prepare again to get a fresh one.',
  rowsLabel:'Superseded review',primary:{label:'Prepare again',action:'prepare-again'}};
 // A read did not answer: Orbit does not know whether a transaction exists, so this never says "was not sent" and
 // never offers to prepare another one.
 if(m.unreadable)return hasSafeUrl
  ?{headline:'We can’t tell whether this ran.',sentence:'Check your wallet’s queue and history before sending anything again; nothing is sent twice from here.',rowsLabel:'Review',primary:{label:'Check your wallet’s queue',action:'safe'}}
  :{headline:'We can’t tell whether this ran.',sentence:'Open your Safe app and check its queue before sending again.',rowsLabel:'Review',primary:{label:'Check again',action:'check'}};
 // The 15-minute window lapsed while nobody sent it. Nothing was sent, so there is exactly one way forward, a button.
 if(m.expired)return {headline:'This review expired.',sentence:'Nothing was sent. Prepare again to get a fresh one; the earlier transaction stays valid if it is already in your Safe app.',
  rowsLabel:'Expired review',primary:{label:'Prepare again',action:'prepare-again'}};
 if(status?.execution_status==='confirmed')return {headline:'Confirming the result…',sentence:'Checking that the change is active.',primary:{label:'Check again',action:'check'}};
 if(p.proposal&&!m.proposal)return {headline:'Reopen your saved review.',sentence:'The sending status doesn’t match this review. Reopen it before doing anything else.',primary:{label:'Reopen review',action:'recover'}};
 if(m.proposal?.state==='submitting')return {headline:'Sending…',sentence:'Keep this page open.'};
 if(m.proposal?.state==='unknown')return {headline:'Not sure the batch was sent.',sentence:'Check your wallet’s queue before sending again; nothing is sent twice from here.',primary:{label:'Check again',action:'check'}};
 if(m.proposal?.state==='submitted')return {headline:'Waiting for you.',sentence:'They sign and execute in the Safe app. This page updates by itself.',primary:safe()};
 if(exportMode)return {headline:'Approve in your Safe app.',sentence:SAFE_APP_SENTENCE,primary:{label:'Download batch',action:'download'}};
 if(m.proposal?.availability==='checking')return {headline:'Checking how to send this…',sentence:''};
 if(m.proposal?.availability==='available')return {headline:'Send to your wallet for approval.',sentence:'You sign and execute it in the Safe app.',primary:{label:'Send to your wallet',action:'propose'}};
 return {headline:'Approve in your Safe app.',sentence:SAFE_APP_SENTENCE,primary:{label:'Download batch',action:'download'}};
}
export function PendingChangesPanel(p:PendingChangesPanelProps) {
 const key=JSON.stringify([p.scope.safe,p.scope.expected_chain_id,p.scope.expected_safe.toLowerCase(),p.scope.module.toLowerCase(),p.reviewReference,p.review?.safe_tx_hash]);
 return <PendingChangesSession key={key} {...p}/>;
}
function PendingChangesSession(p:PendingChangesPanelProps) {
 const updateInFlight=useContext(UpdateInFlight);
 const [exportMode,setExportMode]=useState(false),[editingMarkets,setEditingMarkets]=useState(false),[acknowledgedRevision,setAcknowledgedRevision]=useState<string|null>(null);
 const acknowledgmentKey=JSON.stringify([p.reviewReference,p.review?.safe_tx_hash,p.draft?.revision,p.draft?.digest]);
 const replacementAcknowledged=acknowledgedRevision===acknowledgmentKey;
 // The card changes by itself at the boundary: one timeout, set to the expiry itself, not a poll.
 const expiresAt=p.reviewState?.review_expires_at;
 const [now,setNow]=useState(()=>Math.floor(Date.now()/1000));
 useEffect(()=>{
  if(typeof expiresAt!=='number'||!Number.isFinite(expiresAt))return;
  setNow(Math.floor(Date.now()/1000));
  const remaining=expiresAt*1000-Date.now()+50;
  if(remaining<=0)return;
  const timer=setTimeout(()=>setNow(Math.floor(Date.now()/1000)),Math.min(remaining,2147483647));
  return()=>clearTimeout(timer);
 },[expiresAt]);
 const m=pendingChangesModel(p,now),review=m.frozen,status=m.observed;
 // The host's link wins; the table is the fallback, not an override.
 const url=checkoutSafeUrl(p.safeUrl)??safeAppQueueUrl(p.scope.expected_chain_id,p.scope.expected_safe);
 const act=(action:PendingChangesAction,itemId?:string)=>dispatchPendingChanges(p,action,itemId,replacementAcknowledged);
 const view=checkoutPresentation(p,exportMode,!!url,now);
 // Settings carried but not shown block sending and downloading (fail closed).
 const settingsHidden=settingsBlocked(review?.settings_review);
 const enabled:Record<CheckoutPrimary,boolean>={'copy-details':!!p.prepareRefusal,prepare:m.canPrepare,recover:m.canRecover,check:m.canCheck,download:m.canDownload&&!settingsHidden,propose:m.canPropose&&!settingsHidden,finalize:m.canFinalize,close:m.canClose,safe:!!url,'prepare-again':m.canPrepareAgain,'set-limits':!m.locked&&!!p.actions.setLimits,'remove-now':!m.locked&&!!p.actions.removeNow};
 // Activation after owner execution is automatic; the Finish button only appears when that attempt failed.
 const finalized=useRef<string|null>(null);
 useEffect(()=>{if(m.canFinalize&&!p.error&&review&&finalized.current!==review.id){finalized.current=review.id;act('finalize');}},[m.canFinalize,p.error,review?.id]); // eslint-disable-line react-hooks/exhaustive-deps
 // A first Hyperliquid package is edited by its markets, right here.
 const marketsAsked=p.prepareRefusal?.code===MARKET_LIST_NEEDED,marketsEdited=!marketsAsked&&editingMarkets&&!!p.draft?.items.some(firstMarkets);
 const marketsForm=p.actions.chooseMarkets&&m.draftValid&&<section data-stop="markets" aria-label="Choose markets">{!marketsAsked&&<><h3>Choose markets</h3><p className="small muted">Hyperliquid · USDC margin</p></>}<MarketsChoice safe={p.scope.safe} busy={m.locked} onSaved={revision=>{setEditingMarkets(false);p.actions.chooseMarkets!(p.scope,revision,marketsAsked);}}/></section>;
 const primary=view.primary&&!(view.primary.action==='finalize'&&!p.error)?view.primary:null;
 const copyDetails=()=>{try{void navigator.clipboard?.writeText(`Pending changes for wallet ${p.scope.safe} could not be prepared: ${p.prepareRefusal?.detail??''}`);}catch{/* the agent can read the refusal itself */}};
 const primaryButton=primary&&<button className="primary" disabled={!enabled[primary.action]} onClick={()=>primary.action==='safe'?window.open(url!,'_blank','noopener'):primary.action==='copy-details'?copyDetails():act(primary.action)}>{primary.label}</button>;
 const secondaryView=view.secondary&&<button disabled={!enabled[view.secondary.action]} onClick={()=>act(view.secondary!.action)}>{view.secondary.label}</button>;
 const secondaryCheck=review&&!m.complete&&primary?.action!=='check'&&<button disabled={!m.canCheck} onClick={()=>act('check')}>Check again</button>;
 const secondarySafe=review&&url&&primary?.action!=='safe'&&!m.complete&&!m.settling&&<button onClick={()=>window.open(url,'_blank','noopener')}>Open your wallet</button>;
 // The stop and the state it is in, so Acceptance can address this card.
 const reviewState=m.settling?'settling':m.reverted?'reverted':m.superseded?'superseded':m.unreadable?'unknown':m.expired?'expired':m.executed?'executed':review?'live':undefined;
 // #367: while an agent-prepared update waits or is being finished, a FINISHED earlier checkout is not shown:
 // its "Done." and what it covered describe that earlier change. An unfinished checkout always stays.
 if(updateInFlight&&m.complete)return null;
 return <section className="pending-preview-review module-settings" style={{maxHeight:'none',overflow:'visible'}} aria-label="Pending changes" data-stop="pending-changes" data-review={reviewState}>
  {!p.embedded&&<div className="pr-head"><h2>Pending changes{m.draftValid&&!m.hasReference&&<span className="small muted"> · {p.draft!.items.length}</span>}</h2>{p.actions.backToEditing&&<button disabled={m.locked} onClick={p.actions.backToEditing}>Back to editing</button>}</div>}
  <p className="small muted">{p.scope.safe} · {p.chainLabel??chainName(p.scope.expected_chain_id)}</p><Address value={p.scope.expected_safe} label="Wallet" chain={p.scope.expected_chain_id}/>
  {p.error&&!p.prepareRefusal&&<Trouble sentence="That didn’t go through. Check again, then try once more."/>}
  {!m.scopeValid?<Trouble sentence="This wallet couldn’t be verified. Reload." primary={{label:'Reload settings',onClick:()=>window.location.reload()}}/>:<>
   {/* In the tray the step list already says why it is settling; the card does not say it twice. */}
   <h3>{view.headline}</h3>{view.sentence&&!(p.embedded&&m.settling)&&<p role="status">{withGlyphs(view.sentence)}</p>}
   {view.consequence&&!(p.embedded&&m.settling)&&<p className="small">{view.consequence}</p>}
   {p.draft?.mandate_pending_signature===true&&!p.mandateRequired&&<p className="small muted">You also sign the new limits, separately, under Approvals.</p>}
   {p.recovery==='empty'&&!m.hasReference&&!p.loading&&<>
    {/* Orbit's question comes right under its headline, before the changes it belongs to. */}
    {marketsAsked&&marketsForm}
    {!m.draftValid?<Trouble sentence="Your saved changes couldn’t be read for this wallet." primary={{label:'Refresh',onClick:()=>act('refresh')}}/>:p.draft!.items.length>0&&<div>{p.draft!.items.map(item=>{const detail=p.itemDetails?.[item.id],label=detail?.label??itemLabel(item);return <div className="pending-preview-item" key={item.id}><div><strong>{label}</strong><IntentDetails item={item}/>{(detail?.before!==undefined||detail?.requested!==undefined)&&<dl className="readable-details">{detail.before!==undefined&&<div><dt>Now</dt><dd>{detail.before}</dd></div>}{detail.requested!==undefined&&<div><dt>After approval</dt><dd>{detail.requested}</dd></div>}</dl>}</div><div className="pending-item-actions">{p.actions.edit&&<button disabled={!m.editable} aria-label={`Edit pending ${label}`} onClick={()=>p.actions.chooseMarkets&&firstMarkets(item)?setEditingMarkets(open=>!open):act('edit',item.id)}>Edit</button>}<button disabled={!m.editable} aria-label={`Remove pending ${label}`} onClick={()=>act('remove',item.id)}>Remove</button></div></div>;})}</div>}
    {m.draftValid&&m.permissionPrerequisites.map(required=>{const item=p.draft!.items.find(item=>item.intent.kind==='permission_root'&&item.intent.package_ids.includes(required.id));return <div key={required.id} role="status"><p>{required.need}</p>{item&&p.actions.configurePermission&&<button disabled={!m.editable} onClick={()=>configurePendingPermission(p,required.id)}>{required.action}</button>}</div>;})}
    {m.draftValid&&p.draft!.items.length>0&&<p className="small muted">Nothing changes until you approve.</p>}
    {p.prepareRefusal?.code===WAIT_CHOICE_NEEDED&&m.draftValid&&<WaitChoice chainId={p.scope.expected_chain_id} busy={m.locked} onSaved={()=>act('prepare')}/>}
    {marketsEdited&&marketsForm}
    <div className="actions">{!marketsEdited&&primaryButton}{secondaryView}{m.draftValid&&<button disabled={m.locked} onClick={()=>act('refresh')}>Refresh</button>}</div>
   </>}
   {review&&<>
    <div className="actions">
     {primaryButton}
     {!m.executed&&!m.settling&&status?.execution_status!=='not_observed'&&status?.execution_status!=='confirmed'&&(!p.proposal||m.proposal?.state==='idle')&&(exportMode
      ?m.proposal?.availability==='available'&&<button disabled={!m.canPropose} onClick={()=>setExportMode(false)}>Send to your wallet instead</button>
      :m.proposal?.availability==='available'&&<button disabled={!m.canDownload} onClick={()=>setExportMode(true)}>Download the batch instead</button>)}
     {m.dead&&p.actions.backToEditing&&<button disabled={m.locked} onClick={p.actions.backToEditing}>Back to editing</button>}
     {secondarySafe}
     {secondaryCheck}
    </div>
    {!status&&<p className="small muted">The current status couldn’t be read. Check again before sending.</p>}
    {m.proposal?.reason&&!m.executed&&!m.settling&&!m.dead&&<p className="small muted">{m.proposal.reason}</p>}
    {!url&&!m.executed&&!m.settling&&<p className="small muted">Open your Safe app directly and import the downloaded batch.</p>}

    {view.rowsLabel&&<h4>{view.rowsLabel}</h4>}

    {m.showSubscription&&p.subscriptionApproval}
    <ReviewDetails review={review} draft={p.draft}/>
    {m.canReplace&&<details><summary>Start over with the current changes</summary><p>Prepare a new transaction from the changes collected now. This does not cancel or revoke the earlier transaction.</p><label className="field" style={{display:'flex',alignItems:'start',gap:10}}><input type="checkbox" style={{width:'auto',flex:'0 0 auto'}} checked={replacementAcknowledged} onChange={e=>setAcknowledgedRevision(e.target.checked?acknowledgmentKey:null)}/><span>Previously exported or signed transactions remain valid.</span></label><button disabled={!replacementAcknowledged} onClick={()=>act('replace')}>Start over</button></details>}
    {/* "your changes moved on" is an answer to a question a
        dead review no longer raises. Prepare again IS the answer there. */}
    {!m.dead&&m.draftValid&&(p.draft!.revision!==review.draft_revision||p.draft!.digest!==review.draft_digest)&&<p className="small muted">Your changes have moved on since this was prepared. This page keeps the transaction you are reviewing.</p>}
   </>}
   {(m.hasReference||p.recovery==='unavailable')&&!review&&<div className="actions">{primaryButton}{p.reviewReference&&<button disabled={!m.canCheck} onClick={()=>act('check')}>Check again</button>}</div>}
  </>}
 </section>;
}
