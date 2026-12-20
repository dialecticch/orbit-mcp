import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import {describe,it,expect,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {reviewedControlValue} from './OnchainControlsPanel';
import {
 PendingChangesPanel,SETTLING_FALLBACK,checkoutPresentation,configurePendingPermission,checkoutComplete,checkoutDraftMatches,checkoutExecutionConfirmed,checkoutReviewMatches,
 checkoutSafeUrl,safeAppQueueUrl,checkoutStateMatches,checkoutReviewExpired,dispatchPendingChanges,pendingChangesModel,sameCheckoutScope,settingsOnlyReview,
 type CheckoutDraft,type CheckoutReview,type CheckoutReviewState,type CheckoutScope,type CheckoutProposal,type PendingChangesActions,type PendingChangesPanelProps,
} from './PendingChangesPanel';
import {ownerProposalReason} from './checkoutHost';
import {UpdateInFlight} from './updateInFlight';
const hash=(digit:string)=>`0x${digit.repeat(64)}`;
/** No error drawer: the only "Technical details" is the signed steps'. */
const onlySignedSteps=(page:string)=>(page.match(/Technical details/g)??[]).length===(page.match(/class="signed-technical"/g)??[]).length;
const scope:CheckoutScope={safe:'treasury',expected_safe:`0x${'1'.repeat(40)}`,expected_chain_id:8453,module:`0x${'2'.repeat(40)}`};
const draft:CheckoutDraft={schema_version:1,scope,revision:7,digest:'a'.repeat(64),items:[
 {id:'control-1',intent:{kind:'module_control',review_id:'b'.repeat(64)}},
 {id:'root-1',intent:{kind:'permission_root',gas_top_up_revision:'gas:2',erc20_allowlist_revision:null,package_ids:['curator/alpha']}},
 {id:'subscription-1',intent:{kind:'subscription',tier:'basic',payment:{payer:{safe:scope.safe,chain:'base',chain_id:scope.expected_chain_id,safe_address:scope.expected_safe,module_address:scope.module},quote_digest:'c'.repeat(64)}}},
]};
// Deliberately preserve whitespace and a trailing newline in the original artifact.
const originalJson=`{\n  "chainId": "8453",\n  "meta": {"createdFromSafeAddress": "${scope.expected_safe}"},\n  "transactions": [{"to":"${scope.module}","value":"0","data":"0xabcd"}]\n}\n`;
const review:CheckoutReview={id:'review-7',scope,draft_revision:7,draft_digest:draft.digest,json:originalJson,preimage:{nonce:'12',operation:1,to:scope.module,data:'0xabcd'},safe_tx_hash:hash('d'),calls:['Set swap loss limit to 100 bps'],simulation:{verified:true},root:null,module_postconditions:{swap_loss_bps:100}};
function state(executed=false):CheckoutReviewState {return {review:structuredClone(review),execution_status:executed?'confirmed':'pending',...(executed?{execution:{transaction_hash:hash('e'),block_hash:hash('f'),block_number:123,safe_tx_hash:review.safe_tx_hash}}:{}),postconditions_met:executed,local_root_active:false,completion_confirmed:executed};}
function actions():PendingChangesActions {return {configurePermission:vi.fn(),refreshDraft:vi.fn(),remove:vi.fn(),prepare:vi.fn(),recover:vi.fn(),check:vi.fn(),download:vi.fn(),finalize:vi.fn(),edit:vi.fn(),backToEditing:vi.fn(),prepareAgain:vi.fn()};}
function props(overrides:Partial<PendingChangesPanelProps>={}):PendingChangesPanelProps {return {scope,draft:structuredClone(draft),review:null,reviewReference:null,reviewState:null,recovery:'empty',actions:actions(),...overrides};}
function reviewed(overrides:Partial<PendingChangesPanelProps>={}):PendingChangesPanelProps {return props({review:structuredClone(review),reviewReference:review.id,reviewState:state(),recovery:'found',...overrides});}
function html(p:PendingChangesPanelProps){return renderToStaticMarkup(<PendingChangesPanel {...p}/>);}

describe('durable checkout scope and frozen artifact',()=>{
 it('binds machine, Safe, chain and module, refusing imprecise revisions',()=>{
  expect(sameCheckoutScope(scope,{...scope,expected_safe:scope.expected_safe.toUpperCase().replace('0X','0x')})).toBe(true);
  for(const other of [{...scope,safe:'other'},{...scope,expected_chain_id:1},{...scope,expected_safe:`0x${'3'.repeat(40)}`},{...scope,module:`0x${'4'.repeat(40)}`}]){
   expect(sameCheckoutScope(scope,other)).toBe(false);expect(checkoutDraftMatches(draft,other)).toBe(false);
  }
  expect(checkoutDraftMatches({...draft,revision:Number.MAX_SAFE_INTEGER+1},scope)).toBe(false);
  expect(checkoutDraftMatches({...draft,items:[draft.items[0],draft.items[0]]},scope)).toBe(false);
 });
 it('requires a verified saved simulation, explicit root semantics, and exact export scope',()=>{
  expect(checkoutReviewMatches(review,scope,review.id)).toBe(true);
  for(const changed of [{...review,simulation:{verified:false}},{...review,root:undefined},{...review,preimage:null},{...review,calls:[]},{...review,safe_tx_hash:hash('z')},{...review,json:originalJson.replace('8453','1')},{...review,json:'{}'},{...review,json:originalJson.replace(scope.expected_safe,`0x${'5'.repeat(40)}`)}])expect(checkoutReviewMatches(changed,scope,review.id)).toBe(false);
  expect(checkoutReviewMatches(review,scope,'another-review')).toBe(false);
 });
 it('refuses status that changes the frozen bytes, preimage, calls, root or transaction identity',()=>{
  for(const changed of [
   {...review,json:JSON.stringify(JSON.parse(originalJson))}, {...review,preimage:{nonce:'13'}},
   {...review,root:{revision:'new'}},{...review,module_postconditions:{swap_loss_bps:200}},
   {...review,calls:['Different call']},{...review,safe_tx_hash:hash('a')},{...review,draft_revision:8},{...review,draft_digest:'f'.repeat(64)},
  ])expect(checkoutStateMatches({...state(),review:changed},review)).toBe(false);
  expect(checkoutStateMatches(state(),review)).toBe(true);
 });
 it('preserves the same reviewed transaction after the current draft changes',()=>{
  const p=reviewed({draft:{...draft,revision:8,digest:'e'.repeat(64)}}),m=pendingChangesModel(p);
  expect(m.frozen?.json).toBe(originalJson);expect(m.canPrepare).toBe(false);expect(m.editable).toBe(false);
  expect(m.canDownload).toBe(true);expect(html(p)).toContain('keeps the transaction you are reviewing');
 });
});

describe('explicit controlled actions and recovery',()=>{
 it('renders passively without API, preparation or recovery callbacks',()=>{
  for(const p of [props(),props({recovery:'loading'}),reviewed(),props({recovery:'unavailable'})]){
   html(p);for(const callback of Object.values(p.actions))expect(callback).not.toHaveBeenCalled();
  }
 });
 it('only composes the authoritative empty-recovery draft with exact revision and digest',()=>{
  const p=props();dispatchPendingChanges(p,'prepare');expect(p.actions.prepare).toHaveBeenCalledExactlyOnceWith(scope,7,draft.digest);
  for(const recovery of ['loading','unavailable','found'] as const){const blocked=props({recovery});expect(pendingChangesModel(blocked).canPrepare).toBe(false);expect(()=>dispatchPendingChanges(blocked,'prepare')).toThrow();expect(blocked.actions.prepare).not.toHaveBeenCalled();}
  for(const change of [{reviewReference:review.id},{review},{reviewState:state()},{draft:null},{draft:{...draft,items:[]}},{busy:true},{loading:true}])expect(()=>dispatchPendingChanges(props(change),'prepare')).toThrow();
 });
 it('removes only an existing item with the exact backend expected revision request',()=>{
  const p=props();dispatchPendingChanges(p,'remove','control-1');
  expect(p.actions.remove).toHaveBeenCalledExactlyOnceWith({scope,expected_revision:7,change:{kind:'remove',item_id:'control-1'}});
  expect(()=>dispatchPendingChanges(p,'remove','absent')).toThrow();
  expect(()=>dispatchPendingChanges(reviewed(),'remove','control-1')).toThrow();
 });
 it('leaves edits with the host, using the actual scoped item',()=>{
  const p=props();dispatchPendingChanges(p,'edit','root-1');expect(p.actions.edit).toHaveBeenCalledExactlyOnceWith(scope,p.draft!.items[1]);
  expect(()=>dispatchPendingChanges({...p,actions:{...p.actions,edit:undefined}},'edit','root-1')).toThrow();
 });
 it('recovers the original reference, including an explicit latest read when unavailable',()=>{
  const missing=props({reviewReference:review.id,recovery:'unavailable'});dispatchPendingChanges(missing,'recover');
  expect(missing.actions.recover).toHaveBeenCalledExactlyOnceWith(scope,review.id);expect(missing.actions.prepare).not.toHaveBeenCalled();
  const unknown=props({recovery:'unavailable'});dispatchPendingChanges(unknown,'recover');expect(unknown.actions.recover).toHaveBeenCalledExactlyOnceWith(scope,null);
  expect(html(missing)).not.toContain('Compose and simulate');expect(html(unknown)).not.toContain('Compose and simulate');
 });
 it('retains a cached review but blocks mutation when recovery is unavailable',()=>{
  const p=reviewed({recovery:'unavailable'}),m=pendingChangesModel(p);expect(m.frozen?.json).toBe(originalJson);expect(m.observed).toBeNull();expect(m.canDownload).toBe(false);expect(m.canFinalize).toBe(false);expect(m.canPrepare).toBe(false);expect(()=>dispatchPendingChanges(p,'download')).toThrow();
 });
 it('checks an existing reference even if export bytes are unavailable',()=>{
  const p=props({reviewReference:review.id,recovery:'unavailable'});dispatchPendingChanges(p,'check');expect(p.actions.check).toHaveBeenCalledExactlyOnceWith(scope,review.id);
  expect(()=>dispatchPendingChanges(props(),'check')).toThrow();
 });
 it('downloads the original review object and exact bytes only with a matching pending read',()=>{
  const p=reviewed();dispatchPendingChanges(p,'download');expect(p.actions.download).toHaveBeenCalledExactlyOnceWith(p.review);expect(vi.mocked(p.actions.download).mock.calls[0][0]).toBe(p.review);expect(vi.mocked(p.actions.download).mock.calls[0][0].json).toBe(originalJson);
  for(const reviewState of [null,{...state(),execution_status:'not_observed' as const},state(true),{...state(),completion_confirmed:true},{...state(),execution:state(true).execution},{...state(),review:{...review,json:originalJson+' '}}]){
   const blocked=reviewed({reviewState});expect(()=>dispatchPendingChanges(blocked,'download')).toThrow();expect(blocked.actions.download).not.toHaveBeenCalled();
  }
 });
 it('refuses all action dispatch for a different Safe, module or busy operation',()=>{
  for(const p of [reviewed({busy:true}),reviewed({loading:true}),reviewed({scope:{...scope,module:'invalid'}})])for(const action of ['refresh','prepare','remove','recover','check','download','finalize'] as const)expect(()=>dispatchPendingChanges(p,action,'control-1')).toThrow();
  const p=props({scope:{...scope,expected_chain_id:1}});expect(()=>dispatchPendingChanges(p,'prepare')).toThrow();
 });
});

describe('execution and continuation gates',()=>{
 it('requires the exact transaction receipt and block evidence, not signatures or matching current state',()=>{
  expect(checkoutExecutionConfirmed(state(true),review)).toBe(true);
  for(const changed of [
   {...state(),postconditions_met:true,local_root_active:true,completion_confirmed:true},
   {...state(true),execution:undefined},{...state(true),postconditions_met:false},
   ...[{safe_tx_hash:hash('a')},{transaction_hash:'unknown'},{block_hash:'unknown'},{block_number:-1},{block_number:Number.MAX_SAFE_INTEGER+1}].map(change=>({...state(true),execution:{...state(true).execution!,...change}})),
  ]){expect(checkoutExecutionConfirmed(changed,review)).toBe(false);expect(checkoutComplete(changed,review)).toBe(false);}
 });
 it('module-only completion does not require inventing a root activation',()=>{
  const s=state(true);expect(s.local_root_active).toBe(false);expect(checkoutComplete(s,review)).toBe(true);
  const p=reviewed({reviewState:s});expect(pendingChangesModel(p).canFinalize).toBe(false);expect(html(p)).toContain('Your changes are active.');expect(html(p)).not.toContain('>Finish<');
 });
 it('requires explicit root activation after exact execution, never from an HTTP flag alone',()=>{
  const rooted={...review,root:{revision:'root-7'}},s={...state(true),review:rooted},p=reviewed({review:rooted,reviewState:s});
  expect(checkoutComplete(s,rooted)).toBe(false);expect(pendingChangesModel(p).canFinalize).toBe(true);
  dispatchPendingChanges(p,'finalize');expect(p.actions.finalize).toHaveBeenCalledExactlyOnceWith(scope,rooted.id);
  expect(checkoutComplete({...s,local_root_active:true},rooted)).toBe(true);
  expect(()=>dispatchPendingChanges({...p,reviewState:{...s,execution:undefined}},'finalize')).toThrow();
  expect(()=>dispatchPendingChanges({...p,reviewState:{...s,local_root_active:true}},'finalize')).toThrow();
 });
 it('requires the host completion flag in addition to execution and current postconditions',()=>{
  const p=reviewed({reviewState:{...state(true),completion_confirmed:false}});expect(pendingChangesModel(p).complete).toBe(false);expect(html(p)).toContain('Approved. A few checks left.');expect(html(p)).not.toContain('Your changes are active.');
 });
 it('shows the host subscription approval slot only after exact execution and any required root activation',()=>{
  const slot=<div>Host signed module approval</div>,rooted={...review,root:{revision:'root-7'}},pending=reviewed({review:rooted,reviewState:{...state(),review:rooted},subscriptionApproval:slot});
  expect(html(pending)).not.toContain('Host signed module approval');
  const executed={...pending,reviewState:{...state(true),review:rooted,completion_confirmed:false}};
  expect(html(executed)).not.toContain('Host signed module approval');
  expect(html({...executed,reviewState:{...executed.reviewState,local_root_active:true}})).toContain('Host signed module approval');
  expect(html(reviewed({reviewState:state(true),subscriptionApproval:slot}))).not.toContain('Host signed module approval');
 });
});

describe('approved sparse presentation and truthful states',()=>{
 it('renders all intent rows and actual host before/requested details without fabricated values',()=>{
  const page=html(props({itemDetails:{'control-1':{label:'Swap loss limit',before:'200 bps',requested:'100 bps'}}}));
  expect(page).toContain('Swap loss limit');expect(page).toContain('200 bps');expect(page).toContain('100 bps');expect(page).toContain('Gas top-ups');expect(page).toContain('Alpha');expect(page).not.toContain('<li>curator/alpha</li>');expect(page).toContain('Subscription approval');expect(page).toContain('Basic tier');expect(page).toContain('collected separately');expect(page).toContain(scope.expected_safe);expect(page).not.toContain('$');expect(page).not.toContain('role="dialog"');expect(page).not.toContain('Sample');
 });
 it('keeps unknown draft distinct from an authoritative empty draft',()=>{
  expect(html(props({draft:null}))).toContain('couldn’t be read for this wallet');
  expect(html(props({draft:{...draft,items:[]}}))).toContain('Nothing to approve yet.');
  // The empty state names the sections that exist now.
  expect(html(props({draft:{...draft,items:[]}}))).not.toContain('Manage and Policy');
  expect(html(props({draft:{...draft,items:[]}}))).toContain('Packages, Permissions or Protection');
  expect(html(props({recovery:'loading'}))).toContain('Reading your saved changes.');
 });
 // The way out of this state is a button, not only the Safe app.
 it('does not offer re-export when the nonce advanced without the exact execution',()=>{
  const page=html(reviewed({reviewState:{...state(),execution_status:'not_observed'}}));
  expect(page).toContain('Your wallet changed since this review.');
  expect(page).toContain('Prepare again');
  expect(page).toContain('Superseded review');
  expect(page).not.toContain('>Download batch<');expect(page).toContain('Check again');expect(page).not.toContain('Your changes are active.');
 });
 it('keeps incomplete confirmation unverified and escapes raw error and artifact text',()=>{
  const p=reviewed({reviewState:{...state(true),execution:undefined},error:'<script>bad</script>'});
  const page=html(p);expect(page).toContain('Confirming the result…');expect(page).not.toContain('Your changes are active.');expect(page).not.toContain('<script>');expect(page).not.toContain('&lt;script&gt;');
 });
 it('uses only a supplied valid HTTPS Safe URL, without manufacturing a transaction link',()=>{
  expect(checkoutSafeUrl('https://app.safe.global/transactions/queue?safe=base:0x123')).toBe('https://app.safe.global/transactions/queue?safe=base:0x123');
  for(const url of ['javascript:alert(1)','data:text/html,hi','https://user:secret@example.com','http://example.com','/transactions/queue'])expect(checkoutSafeUrl(url)).toBeNull();
  // The panel derives the Safe app's own queue URL from the chain and the Safe's address; the table holds only chains
  // this build knows, and an unknown chain still returns nothing, which keeps the honest sentence reachable.
  expect(safeAppQueueUrl(8453,scope.expected_safe)).toBe(`https://app.safe.global/transactions/queue?safe=base:${scope.expected_safe}`);
  expect(safeAppQueueUrl(1,scope.expected_safe)).toBe(`https://app.safe.global/transactions/queue?safe=eth:${scope.expected_safe}`);
  // HyperEVM is linked on its own prefix, never Base's.
  expect(safeAppQueueUrl(999,scope.expected_safe)).toBe(`https://app.safe.global/transactions/queue?safe=hyper-evm:${scope.expected_safe}`);
  for(const unknown of [10,0,-1,42161])expect(safeAppQueueUrl(unknown,scope.expected_safe)).toBeNull();
  expect(safeAppQueueUrl(8453,'not-an-address')).toBeNull();
  // Base is the network this product ships on, so the sentence telling a user there is no link for it is unreachable there.
  expect(html(reviewed())).not.toContain('Open your Safe app directly and import');
  expect(html(reviewed({safeUrl:'https://app.safe.global/transactions/queue?safe=base:0x123'}))).toContain('Open your wallet');
 });
});

function proposal(overrides:Partial<CheckoutProposal>={}):CheckoutProposal {return {reviewId:review.id,safeTxHash:review.safe_tx_hash,availability:'available',state:'idle',onSubmit:vi.fn(),...overrides};}
describe('host-owned exact frozen proposal transport',()=>{
 it('defaults to verified proposal submission with an explicit export alternative',()=>{
  const p=reviewed({proposal:proposal()}),page=html(p);
  expect(page).toContain('Send to your wallet');expect(page).toContain('Download the batch instead');expect(page).not.toContain('>Download batch<');expect(page).toContain('Send to your wallet for approval.');
  expect(p.proposal!.onSubmit).not.toHaveBeenCalled();expect(p.actions.prepare).not.toHaveBeenCalled();
 });
 it('submits the existing original review object without generation, rewriting or download',()=>{
  const p=reviewed({proposal:proposal()});dispatchPendingChanges(p,'propose');
  expect(p.proposal!.onSubmit).toHaveBeenCalledExactlyOnceWith(p.review);expect(vi.mocked(p.proposal!.onSubmit).mock.calls[0][0]).toBe(p.review);expect(vi.mocked(p.proposal!.onSubmit).mock.calls[0][0].json).toBe(originalJson);
  expect(p.actions.prepare).not.toHaveBeenCalled();expect(p.actions.download).not.toHaveBeenCalled();
 });
 it('refuses stale review ID and transaction hash projections',()=>{
  for(const stale of [{reviewId:'another-review'},{safeTxHash:hash('a')}]){
   const p=reviewed({proposal:proposal(stale)});expect(pendingChangesModel(p).canPropose).toBe(false);expect(pendingChangesModel(p).canDownload).toBe(false);expect(()=>dispatchPendingChanges(p,'propose')).toThrow();expect(html(p)).toContain('Reopen your saved review.');
  }
 });
 it('never proposes while unavailable, checking, busy, recovering or missing exact pending status',()=>{
  for(const p of [reviewed({proposal:proposal({availability:'unavailable'})}),reviewed({proposal:proposal({availability:'checking'})}),reviewed({proposal:proposal(),busy:true}),reviewed({proposal:proposal(),recovery:'unavailable'}),reviewed({proposal:proposal(),reviewState:null}),reviewed({proposal:proposal(),reviewState:state(true)}),reviewed({proposal:proposal(),reviewState:{...state(),execution_status:'not_observed'}})]){
   expect(()=>dispatchPendingChanges(p,'propose')).toThrow();expect(p.proposal!.onSubmit).not.toHaveBeenCalled();
  }
 });
 // Under a superseded review the page shows no transport sentence at all (Orbit's agent sentence "Review the exact
 // checkout before submitting, or use its unchanged owner export" stays out); the page's own sentences are the owner's words.
 it('shows no agent sentence under a superseded review, and owner words otherwise',()=>{
  const agent='Review the exact checkout before submitting, or use its unchanged owner export';
  const dead=html(reviewed({reviewState:{...state(),execution_status:'not_observed'},proposal:proposal({availability:'unavailable',reason:agent})}));
  expect(dead).toContain('Your wallet changed since this review.');
  expect(dead).not.toContain(agent);
  expect(ownerProposalReason({proposal_status:'not_submitted',can_propose:false,can_retry:false,next:agent} as never)).toBe('You approve this one yourself. Download the batch and approve it in your Safe app.');
  expect(ownerProposalReason({proposal_status:'unknown',can_propose:false,can_retry:false,next:agent} as never)).toBe('Orbit can’t confirm whether this was sent to your wallet. Check again before sending it again.');
  expect(ownerProposalReason({proposal_status:'not_submitted',can_propose:true,can_retry:false,next:agent} as never)).toBeUndefined();
  const host=readFileSync(fileURLToPath(new URL('./checkoutHost.tsx',import.meta.url)),'utf8');
  expect(host).not.toMatch(/reason:proposal\?\.next/);
  expect(host).toMatch(/reason:ownerProposalReason\(proposal\)/);
 });
 it('makes unavailable transport an explicit owner export choice, without fake submission',()=>{
  const p=reviewed({proposal:proposal({availability:'unavailable',reason:'Safe service registration is unavailable.'})}),page=html(p);
  expect(page).toContain('Approve in your Safe app.');expect(page).toContain('>Download batch<');expect(page).toContain('Safe service registration is unavailable.');expect(page).not.toContain('Send to your wallet');expect(page).not.toContain('instead');expect(pendingChangesModel(p).canDownload).toBe(true);
 });
 it('preserves submitting, unknown and submitted attempts across restored props without repeat export or submit',()=>{
  for(const attempt of ['submitting','unknown','submitted'] as const){const p=reviewed({proposal:proposal({state:attempt})}),page=html(p);
   expect(()=>dispatchPendingChanges(p,'propose')).toThrow();expect(()=>dispatchPendingChanges(p,'download')).toThrow();expect(page).not.toContain('Send to your wallet');expect(page).not.toContain('Download the batch instead');expect(page).not.toContain('>Download batch<');expect(page).toContain('Check again');expect(page).not.toContain('Your changes are active.');expect(p.proposal!.onSubmit).not.toHaveBeenCalled();
  }
 });
 it('does not treat a submitted proposal as executed even with current state equality',()=>{
  const p=reviewed({proposal:proposal({state:'submitted'}),reviewState:{...state(),postconditions_met:true,local_root_active:true,completion_confirmed:true}});
  expect(pendingChangesModel(p).complete).toBe(false);expect(html(p)).toContain('Waiting for you.');expect(html(p)).not.toContain('Your changes are active.');
 });
});

describe('explicit close and pending replacement lifecycle',()=>{
 it('offers Start new changes only after all exact completion gates pass',()=>{
  const close=vi.fn(),p=reviewed({reviewState:state(true),actions:{...actions(),close}});
  expect(html(p)).toContain('Back to Manage');dispatchPendingChanges(p,'close');expect(close).toHaveBeenCalledExactlyOnceWith(scope,review.id);
  for(const reviewState of [null,state(),{...state(true),completion_confirmed:false},{...state(true),postconditions_met:false},{...state(true),execution:undefined}]){
   const blocked={...p,reviewState};expect(html(blocked)).not.toContain('Back to Manage');expect(()=>dispatchPendingChanges(blocked,'close')).toThrow();
  }
 });
 it('does not close a rooted review before local activation or invent a missing close callback',()=>{
  const rooted={...review,root:{revision:'root-7'}},p=reviewed({review:rooted,reviewState:{...state(true),review:rooted},actions:{...actions(),close:vi.fn()}});
  expect(()=>dispatchPendingChanges(p,'close')).toThrow();expect(()=>dispatchPendingChanges(reviewed({reviewState:state(true)}),'close')).toThrow();
 });
 it('requires explicit acknowledgment before invoking replacement for the original pending review',()=>{
  const replace=vi.fn(),p=reviewed({actions:{...actions(),replace}}),page=html(p);
  expect(page).toContain('Start over with the current changes');expect(page).toContain('Previously exported or signed transactions remain valid.');expect(page).toContain('does not cancel or revoke');expect(page).toContain('disabled=""');expect(replace).not.toHaveBeenCalled();
  expect(()=>dispatchPendingChanges(p,'replace')).toThrow();expect(()=>dispatchPendingChanges(p,'replace',undefined,false)).toThrow();dispatchPendingChanges(p,'replace',undefined,true);expect(replace).toHaveBeenCalledExactlyOnceWith(scope,review.id);expect(p.actions.prepare).not.toHaveBeenCalled();
 });
 it('blocks replacement without current scoped draft or exact pending state, even when acknowledged',()=>{
  for(const change of [{reviewState:null},{reviewState:state(true)},{reviewState:{...state(),execution_status:'not_observed' as const}},{reviewState:{...state(),review:{...review,json:originalJson+' '}}},{draft:null},{draft:{...draft,scope:{...scope,module:`0x${'3'.repeat(40)}`}}},{recovery:'unavailable' as const},{busy:true},{proposal:proposal({state:'submitting'})}]){
   const p=reviewed({...change,actions:{...actions(),replace:vi.fn()}});expect(()=>dispatchPendingChanges(p,'replace',undefined,true)).toThrow();expect(html(p)).not.toContain('Start over with the current changes');
  }
 });
 it('keeps replacement explicit for an already proposed pending batch and preserves newer draft identity',()=>{
  const p=reviewed({draft:{...draft,revision:8,digest:'e'.repeat(64)},proposal:proposal({state:'submitted'}),actions:{...actions(),replace:vi.fn()}});
  expect(pendingChangesModel(p).canPrepare).toBe(false);expect(pendingChangesModel(p).canReplace).toBe(true);expect(()=>dispatchPendingChanges(p,'replace')).toThrow();dispatchPendingChanges(p,'replace',undefined,true);expect(p.actions.replace).toHaveBeenCalledExactlyOnceWith(scope,review.id);expect(p.draft!.revision).toBe(8);expect(p.review!.draft_revision).toBe(7);
 });
});

describe('immutable typed calls and before/requested details',()=>{
 it('labels typed control changes with exact units while preserving the frozen review and raw details',()=>{
  const exact={...review,changes:[{field:'controls.values.swap_loss_bps',before:'100',requested:'125'}]};
  const frozen=JSON.stringify(exact),p=reviewed({review:exact,reviewState:{...state(),review:structuredClone(exact)}}),page=html(p);
  expect(page).toContain('<strong>Max loss on a swap</strong>');expect(page).toContain('1 %');expect(page).toContain('1.25 %');
  expect(page).not.toContain('Recorded field and values');
  expect(JSON.stringify(exact)).toBe(frozen);expect(p.review!.json).toBe(originalJson);for(const callback of Object.values(p.actions))expect(callback).not.toHaveBeenCalled();
 });
 it('reads a price route that never existed as not configured, not removed (U-RC4-3)',()=>{
  const token='0x'+'a'.repeat(40);
  const exact={...review,changes:[{field:`feeds.${token}.registered`,before:false,requested:true}]};
  const frozen=JSON.stringify(exact),page=html(reviewed({review:exact,reviewState:{...state(),review:structuredClone(exact)}}));
  expect(page).toContain('Not configured');expect(page).toContain('Registered');expect(page).not.toContain('Removed');
  expect(JSON.stringify(exact)).toBe(frozen);
 });
 it('uses the editor labels and units for every known control path without guessing unknown fields or values',()=>{
  for(const [key,label] of [['position_increase_loss_bps','Max loss when increasing a position'],['position_decrease_loss_bps','Max loss when decreasing a position'],['swap_loss_bps','Max loss on a swap']])expect(reviewedControlValue(`controls.values.${key}`,'1')).toEqual({label,value:'0.01 %'});
  for(const [key,label] of [['instruction_cooldown_seconds','Wait between repeated instructions'],['swap_cooldown_seconds','Wait between swaps'],['bridge_cooldown_seconds','Wait between bridge transfers']])expect(reviewedControlValue(`controls.values.${key}`,'0')).toEqual({label,value:'0 s · no wait'});
  const max=((1n<<256n)-1n).toString();expect(reviewedControlValue('controls.values.swap_cooldown_seconds',max)?.value).toBe(`${max} s`);
  expect(reviewedControlValue('controls.bridge_loss_bps.2','125')).toEqual({label:'Bridge 2 max loss',value:'1.25 %'});
  for(const value of [null,undefined,true,125,'-1','10001','1e2','01'])expect(reviewedControlValue('controls.values.swap_loss_bps',value)?.value).toBe('Unavailable');
  for(const path of ['swap_loss_bps','controls.values.unknown_bps','controls.bridge_loss_bps.65536','controls.bridge_loss_bps.02','controls.values.swap_loss_bps.extra'])expect(reviewedControlValue(path,'125')).toBeNull();
 });
 it('renders provided typed arguments and actual frozen change values in details',()=>{
  const exact={...review,typed_calls:[{to:scope.module,sig:'setSwapLossBps(uint256)',args:['100'],summary:'Set swap loss limit'}],changes:[{field:'Swap loss limit',before:200,requested:100},{field:'Selected package',before:null,requested:{id:'curator/alpha',version:'1.2.3',digest:'a'.repeat(64)}}]};
  const page=html(reviewed({review:exact,reviewState:{...state(),review:structuredClone(exact)}}));expect(page).toContain('What changes');expect(page).toContain('200');expect(page).toContain('100');expect(page).toContain('setSwapLossBps(uint256)');expect(page).toContain('Arguments');expect(page).toContain('1.2.3');expect(page).toContain('curator/alpha');expect(page).not.toContain('Latest');
 });
 // Each step reads as one plain line. Target, function, arguments and provenance are what the owners sign, so they
 // stay, collapsed under "Technical details".
 it('shows one plain line per step and keeps the signed details collapsed',()=>{
  const technical='setAllowedInstrRoot(0x240c…) — LAST, after the config it needs; locally transpiled at integrations ref MakinaHQ/makina-integrations@ff451e8 / transpiler rev 77c1318';
  const exact={...review,typed_calls:[{to:scope.module,sig:'setAllowedInstrRoot(bytes32)',args:['0x'+'24'.repeat(32)],summary:technical}]};
  const page=html(reviewed({review:exact,reviewState:{...state(),review:structuredClone(exact)}}));
  const [visible,rest]=page.split('<details');
  expect(visible).toContain('Turn on the new instructions for your agent');
  for(const hidden of ['LAST','transpiled','Target','Function','Arguments','setAllowedInstrRoot'])expect(visible).not.toContain(hidden);
  expect(rest).toMatch(/^[^>]*><summary>Technical details<\/summary>/);
  for(const kept of ['setAllowedInstrRoot(bytes32)','Target','Arguments','transpiled at integrations ref'])expect(rest).toContain(kept);
 });
 // With the configured wallets on the draft, addOperator reads "Authorize your agent’s wallet" here too, as on the setup page.
 it('says "your agent wallet" for the configured operator, and neutral words otherwise',()=>{
  const op='0x'+'4'.repeat(40),other='0x'+'9'.repeat(40);
  const exact={...review,typed_calls:[{to:scope.module,sig:'addOperator(address)',args:[op],summary:'x'},{to:scope.module,sig:'addOperator(address)',args:[other],summary:'x'}]};
  const page=html(reviewed({draft:{...draft,operator:op,guardian:null} as CheckoutDraft,review:exact,reviewState:{...state(),review:structuredClone(exact)}}));
  const visible=page.split('<details')[0];
  expect(visible).toContain('Authorize your agent’s wallet');
  expect(visible).toContain('Add an agent’s wallet');
 });
 it('rejects missing or changed typed calls and frozen change projections in subsequent reads',()=>{
  const exact={...review,typed_calls:[{to:scope.module,sig:'setSwapLossBps(uint256)',args:['100'],summary:'Set swap loss limit'}],changes:[{field:'Swap loss limit',before:200,requested:100}]};
  expect(checkoutStateMatches({...state(),review:structuredClone(exact)},exact)).toBe(true);
  for(const changed of [{...exact,typed_calls:undefined},{...exact,typed_calls:[{...exact.typed_calls[0],args:['200']}]},{...exact,changes:[{...exact.changes[0],requested:200}]},{...exact,changes:undefined}])expect(checkoutStateMatches({...state(),review:changed},exact)).toBe(false);
 });
});

describe('frozen package pins',()=>{
 it('shows only frozen package versions and handles an absent content hash explicitly',()=>{
  const exact={...review,packages:[{id:'curator/alpha',version:'1.2.3',content_hash:null,manifest_digest:'a'.repeat(64)}]};
  const page=html(reviewed({review:exact,reviewState:{...state(),review:structuredClone(exact)}}));expect(page).toContain('Package versions');expect(page).toContain('curator/alpha');expect(page).toContain('1.2.3');expect(page).not.toContain('Manifest digest');
 });
 it('refuses read results that replace, drop or change a package pin',()=>{
  const exact={...review,packages:[{id:'curator/alpha',version:'1.2.3',content_hash:null,manifest_digest:'a'.repeat(64)}]};
  expect(checkoutStateMatches({...state(),review:structuredClone(exact)},exact)).toBe(true);
  for(const packages of [undefined,[],[{...exact.packages[0],version:'2.0.0'}],[{...exact.packages[0],content_hash:'b'.repeat(64)}],[{...exact.packages[0],manifest_digest:'c'.repeat(64)}]])expect(checkoutStateMatches({...state(),review:{...exact,packages}},exact)).toBe(false);
 });
});

it('shows distinct gas and token items and removes only the selected token item with CAS',()=>{
 const components:CheckoutDraft={...draft,items:[{id:'package',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/starter-kit']}},{id:'gas',intent:{kind:'permission_root',gas_top_up_revision:'gas:1',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']}},{id:'erc',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:'erc:1',package_ids:['dialectic/erc20-transfers']}},draft.items[0]]};
 const p=props({draft:components}),rendered=html(p);expect(rendered).toContain('Pending changes<span class="small muted"> · 4</span>');expect(rendered).toContain('Remove pending Token transfers');expect(rendered).toContain('Edit pending Gas top-ups');expect(rendered).toContain('Remove pending Package permissions');
 dispatchPendingChanges(p,'remove','erc');expect(p.actions.remove).toHaveBeenCalledExactlyOnceWith({scope,expected_revision:7,change:{kind:'remove',item_id:'erc'}});expect(p.actions.prepare).not.toHaveBeenCalled();expect(components.items).toHaveLength(4);
});
it.each([['dialectic/gas-top-up','Set up fee top-ups','gas_top_up_revision'],['dialectic/erc20-transfers','Set up allowed transfers','erc20_allowlist_revision']] as const)('package-only %s needs confirmed recipients; removing only the permission restores that prerequisite',(id,label,key)=>{
 const item={id:'package-only',intent:{kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[id]}};
 const packageDraft={...draft,items:[item]},p=props({draft:packageDraft});
 expect(pendingChangesModel(p).canPrepare).toBe(false);expect(html(p)).toContain(label);expect(()=>dispatchPendingChanges(p,'prepare')).toThrow();
 const permission={id:'permission',intent:{...item.intent,[key]:'confirmed-revision'}};
 const combined=props({draft:{...packageDraft,items:[item,permission]}});expect(pendingChangesModel(combined).canPrepare).toBe(true);
 dispatchPendingChanges(combined,'remove','permission');expect(combined.actions.remove).toHaveBeenCalledExactlyOnceWith({scope,expected_revision:7,change:{kind:'remove',item_id:'permission'}});
 const removed=props({draft:{...packageDraft,revision:8}});expect(pendingChangesModel(removed).canPrepare).toBe(false);expect(html(removed)).toContain(label);
});

it('combined legacy package intent routes each Configure action by its own permission identity',()=>{
 const p=props({draft:{...draft,items:[{id:'combined',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up','dialectic/erc20-transfers']}}]}});
 for(const id of ['dialectic/gas-top-up','dialectic/erc20-transfers']) { configurePendingPermission(p,id);expect(p.actions.configurePermission).toHaveBeenLastCalledWith(scope,id); }
 expect(p.actions.edit).not.toHaveBeenCalled();expect(p.actions.remove).not.toHaveBeenCalled();expect(()=>configurePendingPermission({...p,busy:true},'dialectic/erc20-transfers')).toThrow();
});

describe('X1: one headline, one sentence, at most one primary per state',()=>{
 const primaries=(page:string)=>page.match(/<button class="primary"[^>]*>([^<]*)<\/button>/g)?.map(b=>b.replace(/<[^>]+>/g,''))??[];
 const rooted={...review,root:{revision:'root-7'}};
 const cases:[string,PendingChangesPanelProps,string,string|null][]=[
  ['empty draft',props({draft:{...draft,items:[]}}),'Nothing to approve yet.',null],
  ['draft with items',props(),'Review your changes.','Prepare for approval'],
  ['loading',props({recovery:'loading'}),'Loading…',null],
  ['recovery needed',props({reviewReference:review.id,recovery:'unavailable'}),'Reopen your saved review.','Reopen review'],
  ['checking availability',reviewed({proposal:proposal({availability:'checking'})}),'Checking how to send this…',null],
  ['available',reviewed({proposal:proposal()}),'Send to your wallet for approval.','Send to your wallet'],
  ['export',reviewed({proposal:proposal({availability:'unavailable'})}),'Approve in your Safe app.','Download batch'],
  ['submitting',reviewed({proposal:proposal({state:'submitting'})}),'Sending…',null],
  ['submitted',reviewed({proposal:proposal({state:'submitted'}),safeUrl:'https://app.safe.global/transactions/queue?safe=base:0x123'}),'Waiting for you.','Open your wallet'],
  ['submitted on a chain with a Safe app link',reviewed({proposal:proposal({state:'submitted'})}),'Waiting for you.','Open your wallet'],
  ['unknown proposal',reviewed({proposal:proposal({state:'unknown'})}),'Not sure the batch was sent.','Check again'],
  ['execution not observed',reviewed({reviewState:{...state(),execution_status:'not_observed'},safeUrl:'https://app.safe.global/transactions/history?safe=base:0x123'}),'Your wallet changed since this review.','Prepare again'],
  ['execution reverted',reviewed({reviewState:{...state(),execution_status:'reverted'}}),'Your change didn’t take effect.','Prepare again'],
  ['execution unreadable with a Safe link',reviewed({reviewState:{...state(),execution_status:'unknown',execution_unreadable:'the endpoint is behind'},safeUrl:'https://app.safe.global/transactions/queue?safe=base:0x123'}),'We can’t tell whether this ran.','Check your wallet’s queue'],
  ['review expired',reviewed({reviewState:{...state(),review_expires_at:1}}),'This review expired.','Prepare again'],
  ['verify evidence',reviewed({reviewState:{...state(true),execution:undefined}}),'Confirming the result…','Check again'],
  ['executed, root not active',reviewed({review:rooted,reviewState:{...state(true),review:rooted}}),'Approved. Finishing up.',null],
  ['executed, root not active, activation failed',reviewed({review:rooted,reviewState:{...state(true),review:rooted},error:'activation failed'}),'Approved. Finishing up.','Finish'],
  ['executed, checks pending',reviewed({reviewState:{...state(true),completion_confirmed:false}}),'Approved. A few checks left.','Check again'],
  ['complete',reviewed({reviewState:state(true),actions:{...actions(),close:vi.fn()}}),'Done.','Back to Manage'],
 ];
 it.each(cases)('%s',(_name,p,headline,primary)=>{
  const page=html(p);
  expect(page).toContain(`<h3>${headline}</h3>`);
  expect(primaries(page)).toEqual(primary?[primary]:[]);
  for(const word of ['frozen','postcondition','nonce','exact review','reviewed batch'])expect(page.split('<details')[0].toLowerCase()).not.toContain(word);
 });
 it('names items in plain words and routes errors through the shared card',()=>{
  const page=html(props());
  for(const label of ['On-chain controls','Gas top-ups','Subscription approval','The payment itself is collected separately.'])expect(page).toContain(label);
  const failed=html(reviewed({error:'HTTP 502 from get_checkout_status'}));
  expect(failed).toContain('That didn’t go through.');expect(onlySignedSteps(failed)).toBe(true);expect(failed).not.toContain('HTTP 502');expect(failed).not.toContain('class="warn"');
 });
 it('the presentation is a pure function of the props',()=>{
  expect(checkoutPresentation(props()).primary).toEqual({label:'Prepare for approval',action:'prepare'});
  expect(checkoutPresentation(reviewed({proposal:proposal({state:'submitted'})}),false,true).primary).toEqual({label:'Open your wallet',action:'safe'});
  expect(checkoutPresentation(reviewed({proposal:proposal()}),true).primary).toEqual({label:'Download batch',action:'download'});
 });
});

/** A review the user is looking at can be dead in four ways; each offers a way forward rather than only a description. */
describe('a review that can never run says so and offers the one way out',()=>{
 const primaries=(page:string)=>page.match(/<button class="primary"[^>]*>([^<]*)<\/button>/g)?.map(b=>b.replace(/<[^>]+>/g,''))??[];
 const dead=(over:Partial<CheckoutReviewState>)=>reviewed({reviewState:{...state(),...over}});
 const soon=Math.floor(Date.now()/1000)+3600,past=Math.floor(Date.now()/1000)-1;

 it('an expired review is a state with one enabled way out and no acknowledgement',()=>{
  const page=html(dead({review_expires_at:past}));
  expect(page).toContain('<h3>This review expired.</h3>');
  expect(page).toContain('Nothing was sent. Prepare again to get a fresh one');
  expect(primaries(page)).toEqual(['Prepare again']);
  expect(page).toContain('data-review="expired"');
  // The acknowledgement gate exists to pause someone replacing a LIVE review.
  expect(page).not.toContain('Start over with the current changes');
  expect(page).not.toContain('Previously exported or signed transactions remain valid.');
  // And the sentence "your changes have moved on" is answered by the button.
  expect(page).not.toContain('Your changes have moved on since this was prepared');
  // The rows stay, under their own heading.
  expect(page).toContain('Expired review');
 });

 it('a live review keeps the acknowledgement disclosure',()=>{
  const live=html(reviewed({reviewState:{...state(),review_expires_at:soon},actions:{...actions(),replace:vi.fn()}}));
  expect(live).not.toContain('This review expired.');
  expect(live).toContain('Start over with the current changes');
  expect(live).toContain('data-review="live"');
 });

 it('expiry is derived from the clock, so the card changes at the boundary rather than on a click',()=>{
  // The panel schedules one timeout at `review_expires_at` and re-derives;
  // this asserts the derivation the timeout feeds, at both sides of the edge.
  const at=1_700_000_000;
  const live=dead({review_expires_at:at});
  expect(checkoutPresentation(live,false,false,at-1).headline).not.toBe('This review expired.');
  expect(checkoutPresentation(live,false,false,at).headline).toBe('This review expired.');
  expect(pendingChangesModel(live,at).expired).toBe(true);
  expect(pendingChangesModel(live,at-1).expired).toBe(false);
  // A response's own `review_expired` was computed when it was written and is
  // already stale by the time it is read; the timestamp wins where both exist.
  expect(checkoutReviewExpired({...state(),review_expires_at:at,review_expired:false},at+60)).toBe(true);
  expect(checkoutReviewExpired({...state(),review_expires_at:at,review_expired:true},at-60)).toBe(false);
  // …and the flag is the fallback for a response that carries no timestamp.
  expect(checkoutReviewExpired({...state(),review_expired:true},at)).toBe(true);
 });

 it('a reverted execution says the fee was spent and never says the transaction was not sent',()=>{
  const page=html(dead({execution_status:'reverted'}));
  expect(page).toContain('<h3>Your change didn’t take effect.</h3>');
  expect(page).toContain('You ran this transaction and it failed on chain, so nothing changed.');
  expect(page).toContain('The network fee was spent.');
  expect(page).toContain('Failed review');
  expect(primaries(page)).toEqual(['Prepare again']);
  // The two false statements this card exists to prevent.
  expect(page).not.toContain('was not sent');
  expect(page).not.toContain('charged');
 });

 it('an unreadable execution never claims the transaction was not sent and never offers a replacement',()=>{
  const withLink=html(reviewed({reviewState:{...state(),execution_status:'unknown',execution_unreadable:'the endpoint is behind the review'},safeUrl:'https://app.safe.global/transactions/queue?safe=base:0x123'}));
  expect(withLink).toContain('<h3>We can’t tell whether this ran.</h3>');
  expect(primaries(withLink)).toEqual(['Check your wallet’s queue']);
  expect(withLink).not.toContain('Prepare again');
  expect(withLink).not.toContain('was not sent');
  // Orbit's own words are kept, behind the disclosure.
  expect(withLink).not.toContain('the endpoint is behind the review');
  expect(onlySignedSteps(withLink)).toBe(true);
  // With no link for the chain, the same state says the other sentence and
  // offers the only control that means anything there.
  const noLink=checkoutPresentation(dead({execution_status:'unknown',execution_unreadable:'timed out'}),false,false);
  expect(noLink.sentence).toBe('Open your Safe app and check its queue before sending again.');
  expect(noLink.primary).toEqual({label:'Check again',action:'check'});
 });

 it('none of the three dead states offers a download or a send',()=>{
  for(const page of [html(dead({review_expires_at:past})),html(dead({execution_status:'reverted'})),html(dead({execution_status:'not_observed'})),html(dead({execution_status:'unknown'}))]){
   // Non-vacuity: a panel that rendered nothing offers no download either, so the state must be on screen before its absent buttons mean anything.
   expect(page.length).toBeGreaterThan(200);
   expect(page).toContain('<button');
   expect(page).not.toContain('>Download batch<');
   expect(page).not.toContain('>Send to your Safe<');
  }
 });

 it('preparing again retires this exact review and prepares in one act',()=>{
  const prepareAgain=vi.fn();
  const p=reviewed({reviewState:{...state(),execution_status:'not_observed'},actions:{...actions(),prepareAgain}});
  dispatchPendingChanges(p,'prepare-again');
  expect(prepareAgain).toHaveBeenCalledWith(scope,review.id,draft.revision);
  // An execution Orbit cannot read is never replaceable: the one thing it
  // does not know is whether a transaction exists.
  const unknown=reviewed({reviewState:{...state(),execution_status:'unknown'},actions:{...actions(),prepareAgain}});
  expect(()=>dispatchPendingChanges(unknown,'prepare-again')).toThrow();
  expect(prepareAgain).toHaveBeenCalledTimes(1);
 });
});

describe('settings-only reviews',()=>{
 it('labels a package review only when every change is on the settings allowlist',()=>{
  const settings={...review,root:null,authority_changes:[]};
  expect(settingsOnlyReview(settings,draft)).toBe(true);
  expect(settingsOnlyReview({...settings,root:{root:'0x01'}},draft)).toBe(false);
  const moduleOnly={...draft,items:[draft.items[0]]};
  expect(settingsOnlyReview(settings,moduleOnly)).toBe(false);
  expect(html(reviewed({review:settings}))).toContain('Settings only. Your permissions stay the same.');
 });
 it('fails closed when the review does not say what changes',()=>{
  const unknown={...review,root:null};
  delete (unknown as {authority_changes?:string[]}).authority_changes;
  expect(settingsOnlyReview(unknown,draft)).toBe(false);
  expect(html(reviewed({review:unknown}))).not.toContain('Your permissions stay the same');
 });
});

describe('what an approval covers',()=>{
 it('renders one plain sentence per package',()=>{
  const covered={...review,approval_scope:[{package_id:'a/b',name:'Tokenized Stocks',positions:['Apple','Tesla'],sentence:'Approving Tokenized Stocks allows all 2 of its positions: Apple, Tesla.'}]};
  const page=html(reviewed({review:covered}));
  expect(page).toContain('What this approval covers');
  expect(page).toContain('allows all 2 of its positions: Apple, Tesla.');
 });
});

describe('a settings review that changes more than prices',()=>{
 for(const sentence of ['Adds a helper role on this Safe.','Adds an address your agent may send funds to.','Changes a risk limit for your agent.','Changes another setting on your Safe. Review the details before you approve.']){
  it(`drops the settings-only label and says: ${sentence}`,()=>{
   const page=html(reviewed({review:{...review,root:null,authority_changes:[sentence]}}));
   expect(page).not.toContain('Your permissions stay the same');
   expect(page).toContain(sentence);
  });
 }
});

describe('an approval scope that could not be summarised',()=>{
 it('says so under the approval heading',()=>{
  const note="What this approval covers couldn't be summarised. Review the details below before you approve.";
  const page=html(reviewed({review:{...review,approval_scope:[],approval_scope_note:note}}));
  expect(page).toContain('What this approval covers');
  expect(page).toContain('be summarised');
 });
});
describe('0.1.5 embedded in the Changes-to-approve tray',()=>{
 it('hides only its own heading row when embedded, and keeps it standalone',()=>{
  const standalone=html(props());
  expect(standalone).toContain('<h2>Pending changes');
  expect(standalone).toContain('Back to editing');
  const embedded=html(props({embedded:true}));
  expect(embedded).not.toContain('<h2>Pending changes');
  expect(embedded).not.toContain('Back to editing');
  // Everything else the panel says is the same.
  expect(embedded.replace(/<div class="pr-head">.*?<\/div>/,'')).toBe(standalone.replace(/<div class="pr-head">.*?<\/div>/,''));
 });
});

describe('settling (0.1.6): the change ran and the network is settling it',()=>{
 const note='Your change ran; Orbit is waiting a minute or two for the network to settle it.';
 const settling=(extra:Partial<CheckoutReviewState>={})=>reviewed({proposal:proposal({state:'submitted'}),reviewState:{...state(),run_state:'settling',settling_note:note,...extra}});
 it('shows Orbit’s sentence as is, never as waiting for approval, and offers nothing to send',()=>{
  const p=settling(),m=pendingChangesModel(p),view=checkoutPresentation(p,false,true);
  expect(m.settling).toBe(true);
  expect(view).toEqual({headline:'Almost done.',sentence:note});
  expect(m.canPropose||m.canDownload||m.canReplace||m.canFinalize||m.canPrepareAgain).toBe(false);
  expect(m.canCheck).toBe(true);
  const page=html(p);
  expect(page).toContain(note);expect(page).toContain('data-review="settling"');
  expect(page).not.toMatch(/Waiting for you|Send to your Safe|Download batch|Open your Safe/);
 });
 it('0.1.8: Orbit’s reason (the network connections) is the line under the sentence, as is; none when it gives none',()=>{
  const why='Your network connections disagree about the settled part of the chain, so Orbit is waiting until they agree. If this lasts, check your connections: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page.';
  expect(checkoutPresentation(settling({settling_reason:why}))).toEqual({headline:'Almost done.',sentence:note,consequence:why});
  expect(html(settling({settling_reason:why}))).toContain(why.replace(/'/g,'&#x27;').slice(0,40));
  expect(checkoutPresentation(settling({settling_reason:null}))).toEqual({headline:'Almost done.',sentence:note});
  expect(checkoutPresentation(settling({settling_reason:''}))).toEqual({headline:'Almost done.',sentence:note});
 });
 it('0.1.8: in the tray the card does not repeat the settling sentence or its reason (the step list says them), and never says it waits in the Safe app',()=>{
  const why='Your network connections disagree about the settled part of the chain, so Orbit is waiting until they agree. If this lasts, check your connections: ask your agent, or use Settings, Wallet, Connection endpoints on the owner page.';
  const sent=(extra:Partial<PendingChangesPanelProps>={})=>({...settling({settling_reason:why}),proposal:proposal({state:'submitted',reason:'Sent to your wallet. You approve it in the Safe app.'}),...extra});
  const tray=html(sent({embedded:true}));
  expect(tray).toContain('Almost done.');
  expect(tray).not.toContain('Orbit is waiting a minute or two');
  expect(tray).not.toContain('disagree about the settled part');
  expect(tray).not.toContain('Sent to your wallet');
  const page=html(sent());
  expect(page).toContain('Orbit is waiting a minute or two');
  expect(page).toContain('disagree about the settled part');
  expect(page).not.toContain('Sent to your wallet');
  // Before it ran, the Safe-app line still shows.
  expect(html({...reviewed({proposal:proposal({state:'submitted',reason:'Sent to your wallet. You approve it in the Safe app.'})})})).toContain('Sent to your wallet');
 });
 it('is not shown as expired while it settles, and a missing sentence falls back to Orbit’s own',()=>{
  const past=Math.floor(Date.now()/1000)-60;
  expect(checkoutPresentation(settling({review_expires_at:past})).headline).toBe('Almost done.');
  expect(checkoutPresentation(settling({settling_note:null})).sentence).toBe(SETTLING_FALLBACK);
  expect(checkoutPresentation(settling({settling_note:'  '})).sentence).toBe(SETTLING_FALLBACK);
 });
 it('a run that changes permissions is not finished by the page while it settles; Orbit does that itself',()=>{
  const rooted={...structuredClone(review),root:{revision:'root-2'}},ran={...state(true),review:structuredClone(rooted),local_root_active:false};
  const f=vi.fn(),acts={...actions(),finalize:f};
  expect(pendingChangesModel(reviewed({review:rooted,reviewState:ran,actions:acts})).canFinalize).toBe(true);
  const p=reviewed({review:rooted,reviewState:{...ran,run_state:'settling',settling_note:note},actions:acts});
  expect(pendingChangesModel(p).canFinalize).toBe(false);
  expect(checkoutPresentation(p).headline).toBe('Almost done.');
  expect(()=>dispatchPendingChanges(p,'finalize')).toThrow();expect(f).not.toHaveBeenCalled();
 });
 it('with an idle proposal and no Safe link: no "instead" button, no import hint, no subscription approval (#310 review 1-3)',()=>{
  const live=reviewed({proposal:proposal(),subscriptionApproval:<p>SUBSCRIPTION-SLOT</p>});
  const before=html(live);
  expect(before).toContain('Download the batch instead');
  const p=reviewed({proposal:proposal(),subscriptionApproval:<p>SUBSCRIPTION-SLOT</p>,reviewState:{...state(),run_state:'settling',settling_note:note}});
  const page=html(p);
  expect(page).toContain(note);
  expect(page).not.toMatch(/the batch instead|to your Safe instead|import the downloaded batch|SUBSCRIPTION-SLOT/);
  // Ran, root active, payment still to collect: the subscription slot shows today and stays hidden while settling.
  const paying={...state(true),completion_confirmed:false};
  expect(pendingChangesModel(reviewed({reviewState:paying})).showSubscription).toBe(true);
  expect(pendingChangesModel(reviewed({reviewState:{...paying,run_state:'settling',settling_note:note}})).showSubscription).toBe(false);
 });
 it('any other run_state, or none, keeps today’s cards',()=>{
  expect(pendingChangesModel(settling({run_state:'ran'})).settling).toBe(false);
  expect(pendingChangesModel(reviewed()).settling).toBe(false);
 });
});

describe('B10 refusals at Prepare read plainly',()=>{
 it('each new code has its own sentence, says nothing was sent, and never shows the code',()=>{
  for(const [code,headline] of [['removal_needs_no_signature','This removal needs no approval.'],['package_in_both_lists','One package is both added and removed.'],['package_not_installed','A package here isn’t installed any more.'],['removal_needs_root_record','This package can’t be removed from here yet.']] as const){
   const view=checkoutPresentation(props({prepareRefusal:{code,detail:code}}));
   expect(view.headline).toBe(headline);
   expect(view.sentence).toContain('Nothing was sent.');
   expect(view.sentence).not.toContain(code);
  }
 });
});

describe('Remove now after removal_needs_no_signature',()=>{
 it('offers Remove now when the host can, and dispatches it only for that refusal',()=>{
  const removeNow=vi.fn();
  const p=props({prepareRefusal:{code:'removal_needs_no_signature',detail:'x'},actions:{...actions(),removeNow}});
  expect(checkoutPresentation(p)).toMatchObject({headline:'This removal needs no approval.',primary:{label:'Remove now',action:'remove-now'}});
  dispatchPendingChanges(p,'remove-now');
  expect(removeNow).toHaveBeenCalledWith(scope);
  expect(()=>dispatchPendingChanges(props({prepareRefusal:{code:'package_not_installed',detail:'x'},actions:{...actions(),removeNow}}),'remove-now')).toThrow();
  // Without the host action it still says what to do, with no dead button.
  expect(checkoutPresentation(props({prepareRefusal:{code:'removal_needs_no_signature',detail:'x'}})).primary).toEqual({label:'Copy details for your agent',action:'copy-details'});
 });
});

describe('package_in_root and root_changed',()=>{
 it('each says what happened and offers Prepare again, never the code',()=>{
  for(const [code,headline] of [['package_in_root','This package still has positions on your wallet.'],['root_changed','Your wallet changed since these were saved.']] as const){
   const v=checkoutPresentation(props({prepareRefusal:{code,detail:code}}));
   expect(v.headline).toBe(headline);
   expect(v.primary).toEqual({label:'Prepare again',action:'prepare'});
   expect(v.sentence).not.toContain(code);
  }
 });
});

// #367: while a permission update the agent prepared waits (or is executed and being finished), the page's earlier
// checkout is kept out of view only when it is finished; an unfinished checkout always stays.
describe('#367: a finished checkout beside an agent-prepared update',()=>{
 const inFlight=(p:PendingChangesPanelProps,on:boolean)=>renderToStaticMarkup(<UpdateInFlight.Provider value={on}><PendingChangesPanel {...p}/></UpdateInFlight.Provider>);
 it('a finished checkout is not shown while the update is in flight, and shows exactly as before once it is not',()=>{
  const done=reviewed({reviewState:state(true)});
  expect(pendingChangesModel(done).complete).toBe(true);
  expect(inFlight(done,true)).toBe('');
  expect(inFlight(done,false)).toBe(html(done));
  expect(inFlight(done,false)).toContain('Your changes are active.');
 });
 it('an unfinished checkout is never hidden by an update in flight',()=>{
  for(const p of [reviewed(),reviewed({reviewState:{...state(true),completion_confirmed:false}}),props()]){
   expect(pendingChangesModel(p).complete).toBe(false);
   expect(inFlight(p,true)).toBe(html(p));
   expect(inFlight(p,true)).not.toBe('');
  }
 });
});
