import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall,type NetworkCapability} from '../api';
import {CHECKOUT_RECHECK_MS,CheckoutHost,checkoutScope,stageCheckoutIntent,useControlCheckout} from './checkoutHost';
import {pendingChangesModel,checkoutPresentation} from './PendingChangesPanel';
import type {PendingChangesPanelProps,CheckoutDraft,CheckoutReview,CheckoutScope} from './PendingChangesPanel';
import type {ControlCheckout,ControlCheckoutHandoff} from './OnchainControlsPanel';
import type {OwnerConsoleProps} from './Console';
import type {SafeScope,OwnerRoute} from './ownerNavigation';
import {serializeOwnerNavigation} from './ownerNavigation';
import {App} from '../App';
import {checkoutArgs} from './PendingChangesPanel';
/** The checkout scope a flat console call names. */
const scopeOf=(args:any):CheckoutScope=>({safe:args.safe,expected_safe:args.expected_safe,expected_chain_id:args.expected_chain_id,module:args.expected_module});

const probe=vi.hoisted(()=>({panel:null as PendingChangesPanelProps|null,console:null as OwnerConsoleProps|null}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
vi.mock('./PendingChangesPanel',async original=>({...await original<typeof import('./PendingChangesPanel')>(),PendingChangesPanel:(props:PendingChangesPanelProps)=>{probe.panel=props;return props.subscriptionApproval??null;}}));
vi.mock('./Console',()=>({Console:(props:OwnerConsoleProps)=>{probe.console=props;return null;},OwnerShellHeader:()=>null}));
const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const a:SafeScope={safe:'safe-a',chain:'base',chainId:8453,address:address('1')};
const b:SafeScope={safe:'safe-b',chain:'base',chainId:8453,address:address('2')};
const sa=checkoutScope(a,address('3')),sb=checkoutScope(b,address('4'));
const draft=(scope:CheckoutScope,revision=0):CheckoutDraft=>({schema_version:1,scope,revision,digest:hash('a'),items:revision?[{id:'item-a',intent:{kind:'module_control',review_id:'module-review-a'}}]:[]});
const frozen=(scope=sa):CheckoutReview=>({id:hash('b'),scope,draft_revision:1,draft_digest:hash('a'),safe_tx_hash:hash('c'),json:JSON.stringify({chainId:String(scope.expected_chain_id),meta:{createdFromSafeAddress:scope.expected_safe},transactions:[{to:scope.module,value:'0',data:'0x1234'}]},null,2),calls:['Exact module change'],preimage:{version:1},simulation:{verified:true},root:null});
const status=(review:CheckoutReview)=>({review,execution_status:'pending',postconditions_met:false,local_root_active:false,completion_confirmed:false});
const proposal=(review:CheckoutReview)=>({scope:review.scope,checkout_id:review.id,safe_tx_hash:review.safe_tx_hash,registration:'unknown',proposal_status:'unknown',can_propose:false,can_retry:false,execution_confirmed:false,next:'Read-only recovery'});
const storageKey=(s:CheckoutScope)=>`orbit.checkout.v1:${s.safe}:${s.expected_chain_id}:${s.expected_safe.toLowerCase()}:${s.module.toLowerCase()}`;
function deferred<T>(){let resolve!:(value:T)=>void,reject!:(reason:unknown)=>void;const promise=new Promise<T>((yes,no)=>{resolve=yes;reject=no;});return {promise,resolve,reject};}
let renderer:ReactTestRenderer|undefined,storage:Map<string,string>;
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<12;n++)await Promise.resolve();});}
async function mount(node:React.ReactElement){await flush(()=>{renderer=create(node);});}
const panel=()=>{if(!probe.panel)throw new Error('Host did not render');return probe.panel;};
const consoleProps=()=>{if(!probe.console)throw new Error('App did not render Console');return probe.console;};
beforeEach(()=>{
 vi.clearAllMocks();probe.panel=null;probe.console=null;storage=new Map();
 vi.stubGlobal('localStorage',{getItem:(key:string)=>storage.get(key)??null,setItem:(key:string,value:string)=>storage.set(key,value),removeItem:(key:string)=>storage.delete(key)});
 vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));
});
afterEach(async()=>{await flush(()=>renderer?.unmount());renderer=undefined;vi.unstubAllGlobals();});
function hookChange(scope:SafeScope,module:string):ControlCheckoutHandoff{return {scope,review:{id:'module-review-'+scope.safe,before:{module}}} as ControlCheckoutHandoff;}
function Host({owner,reference}:{owner:SafeScope;reference?:string}){const s=owner.safe===a.safe?sa:sb;return <CheckoutHost key={owner.safe} scope={s} ownerScope={owner} reference={reference} navigate={vi.fn()}/>;}
describe('real checkout hook deferred transport boundaries',()=>{
 it('does not dispatch a write after context changes while the draft read is pending',async()=>{const get=deferred<CheckoutDraft>();vi.mocked(consoleCall).mockReturnValue(get.promise);let current=true;const result=stageCheckoutIntent(sa,{kind:'module_control',review_id:'review-a'},()=>current);current=false;get.resolve(draft(sa));await expect(result).rejects.toThrow('selected wallet changed');expect(consoleCall).toHaveBeenCalledTimes(1);});
 it('preserves the captured A write without adding its completion into B pending rows',async()=>{
  const save=deferred<CheckoutDraft>(),saved=new Map<string,CheckoutDraft>();
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args));if(name==='update_checkout_draft'){const result=await save.promise;saved.set(scopeOf(args).safe,result);return result;}throw new Error(name);});
  let current!:ControlCheckout;function Harness({scope}:{scope:CheckoutScope}){current=useControlCheckout(scope,vi.fn());return null;}
  await mount(<Harness scope={sa}/>);let staging!:Promise<void>;await flush(()=>{staging=current.stage(hookChange(a,sa.module));});
  expect(consoleCall).toHaveBeenLastCalledWith('update_checkout_draft',expect.objectContaining(checkoutArgs(sa)));
  await flush(()=>renderer!.update(<Harness scope={sb}/>));expect(current.pending).toEqual([]);
  await flush(()=>save.resolve(draft(sa,1)));await staging;
  expect(saved.get(a.safe)?.scope).toEqual(sa);expect(saved.has(b.safe)).toBe(false);expect(current.pending).toEqual([]);
 });
});
describe('actual App staging callbacks',()=>{
 it.each(['stageChange','onApprovalRequired'] as const)('%s cannot navigate B back to A after A save resolves',async callback=>{
  const saved=deferred<CheckoutDraft>(),writes:unknown[]=[];const initial:OwnerRoute={page:'settings',group:'protection',item:'on-chain-limits',scope:a};
  const loc={pathname:'/owner',search:serializeOwnerNavigation(initial),hash:''};vi.stubGlobal('location',loc);vi.stubGlobal('window',new EventTarget());
  const changeUrl=vi.fn((_state:unknown,_title:string,url:string)=>{const parsed=new URL(url,'http://localhost');loc.search=parsed.search;});vi.stubGlobal('history',{pushState:changeUrl,replaceState:changeUrl});
  const safes=[{name:a.safe,chain:a.chain,safe:a.address,module:sa.module,default_context:true},{name:b.safe,chain:b.chain,safe:b.address,module:sb.module,default_context:false}];
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='list_safes')return safes;if(name==='get_checkout_draft')return draft(scopeOf(args));if(name==='update_checkout_draft'){writes.push(args);return saved.promise;}throw new Error('Unexpected '+name);});
  await mount(<App pending={null} pollErr={null} wcConfigured={false} onBusy={vi.fn()} initialTab="console" onboardingChain={null} presets={{unavailable:'test'}} networks={[{chain:'base',chain_id:8453} as NetworkCapability]}/>);
  const current=consoleProps(),adapters=current.adapters!;let sending!:Promise<unknown>;
  await flush(()=>{sending=callback==='stageChange'?adapters.stageChange!(a,{kind:'module_control',review_id:'review-a'}):Promise.resolve(adapters.onApprovalRequired!({scope:a,tier:'basic',quote:{safe:a.safe,packages:[]},payment:{payer:{safe:a.safe,chain:a.chain,chain_id:a.chainId,safe_address:a.address,module_address:sa.module},quote_digest:hash('d')}}));});
  expect(writes).toHaveLength(1);expect(writes[0]).toMatchObject(checkoutArgs(sa));
  await flush(()=>consoleProps().navigate({page:'settings',group:'protection',item:'on-chain-limits',scope:b}));expect(consoleProps().route.scope).toEqual(b);const navigationCount=changeUrl.mock.calls.length;
  await flush(()=>saved.resolve(draft(sa,1)));await sending;
  expect(consoleProps().route.scope).toEqual(b);expect(changeUrl).toHaveBeenCalledTimes(navigationCount);expect(loc.search).not.toContain('changes');
 });
});
describe('real CheckoutHost frozen recovery',()=>{
 // `labels` are read at serve time (a name read can fail, or a
 // restart clears the cache), so they are not part of the frozen review.
 it('accepts reviews that differ only in serve-time labels, and still refuses a frozen-field change',async()=>{
  const named={...frozen(),labels:{[address('7')]:'Apple Inc.'}},unnamed={...frozen(),labels:{}};storage.set(storageKey(sa),named.id);
  const reply=(changed:CheckoutReview)=>async(name:string,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review:named,recovery:'found'};if(name==='get_checkout_status')return status(changed);if(name==='get_checkout_proposal')return proposal(changed);throw new Error('Mutation during recovery '+name);};
  vi.mocked(consoleCall).mockImplementation(reply(unnamed) as any);
  await mount(<Host owner={a}/>);expect(panel().error).toBeNull();expect(panel().recovery).toBe('found');
  await flush(()=>renderer?.unmount());renderer=undefined;probe.panel=null;
  vi.mocked(consoleCall).mockImplementation(reply({...unnamed,calls:['Another module change']}) as any);
  await mount(<Host owner={a}/>);expect(panel().error).toBe('The original review changed.');
 });
 it('reloads the original frozen review through reads only, preserving its exact bytes',async()=>{
  const review=frozen();storage.set(storageKey(sa),review.id);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return status(review);if(name==='get_checkout_proposal')return proposal(review);throw new Error('Mutation during recovery '+name);});
  await mount(<Host owner={a}/>);expect(panel().review?.json).toBe(review.json);expect(panel().reviewReference).toBe(review.id);expect(panel().recovery).toBe('found');
  expect(vi.mocked(consoleCall).mock.calls.map(([name])=>name)).toEqual(['get_checkout_draft','get_checkout_review','get_checkout_status','get_checkout_proposal']);expect(storage.get(storageKey(sa))).toBe(review.id);
 });
 it('unknown prepare response reloads its durable sentinel using recovery, never a second prepare',async()=>{
  const lost=deferred<unknown>(),review=frozen();let prepared=false;
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return prepared?{review,recovery:'found'}:{review:null,recovery:'empty'};if(name==='get_checkout_status')return status(review);if(name==='get_checkout_proposal')return proposal(review);if(name==='prepare_checkout'){prepared=true;return lost.promise;}throw new Error('Unexpected '+name);});
  await mount(<Host owner={a}/>);await flush(()=>panel().actions.prepare(sa,1,hash('a')));expect(storage.get(storageKey(sa))).toBe('preparing');
  await flush(()=>lost.reject(new Error('Response lost')));expect(panel().recovery).toBe('unavailable');expect(panel().error).toContain('Response lost');
  await flush(()=>renderer!.unmount());await mount(<Host owner={a}/>);
  expect(panel().review?.json).toBe(review.json);expect(storage.get(storageKey(sa))).toBe(review.id);
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='prepare_checkout')).toHaveLength(1);
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>['finalize_checkout','update_checkout_draft'].includes(name))).toEqual([]);
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!['get_checkout_draft','get_checkout_review','get_checkout_status','get_checkout_proposal','prepare_checkout'].includes(name))).toEqual([]);
  expect(consoleCall).toHaveBeenCalledWith('get_checkout_review',{...checkoutArgs(sa),id:null});
 });
 it('late A recovery cannot replace the keyed B host or overwrite B review storage',async()=>{
  const slow=deferred<unknown>(),reviewA=frozen(),reviewB={...frozen(sb),id:hash('e')};storage.set(storageKey(sa),reviewA.id);storage.set(storageKey(sb),reviewB.id);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return scopeOf(args).safe===a.safe?slow.promise:{review:reviewB,recovery:'found'};if(name==='get_checkout_status')return status(reviewB);if(name==='get_checkout_proposal')return proposal(reviewB);throw new Error(name);});
  await mount(<Host owner={a}/>);await flush(()=>renderer!.update(<Host owner={b}/>));expect(panel().scope).toEqual(sb);
  await flush(()=>slow.resolve({review:reviewA,recovery:'found'}));expect(panel().scope).toEqual(sb);expect(panel().review?.id).toBe(reviewB.id);expect(storage.get(storageKey(sa))).toBe(reviewA.id);expect(storage.get(storageKey(sb))).toBe(reviewB.id);
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!['get_checkout_draft','get_checkout_review','get_checkout_status','get_checkout_proposal'].includes(name))).toEqual([]);
 });
});

const subscription=(owner=a,s=sa)=>({tier:'basic',payment:{payer:{safe:owner.safe,chain:owner.chain,chain_id:owner.chainId,safe_address:owner.address,module_address:s.module},quote_digest:'d'.repeat(64)}});
const subscriptionDraft=(owner=a,s=sa,revision=4):CheckoutDraft=>({schema_version:1,scope:s,revision,digest:hash('a'),items:[{id:'original-subscription',intent:{kind:'subscription',...subscription(owner,s)}}]});
const allowanceId=hash('f');
const allowanceKey=(s=sa,checkout='active-root')=>`orbit.subscription-approval.v1:${s.expected_chain_id}:${s.expected_safe.toLowerCase()}:${s.module.toLowerCase()}:${'d'.repeat(64)}:${checkout}`;
function allowance(checkout:string|null=null){return {review:{id:allowanceId,scope:sa,checkout_id:checkout,plan:{...subscription(),status:'ready',digest:hash('a'),confirmed_quote:{terms:{amount_human:'5',token_symbol:'USDC',spender:sa.module,period_s:2592000}}}},execution:{review_id:allowanceId,operation_id:'subscription-approval:'+allowanceId.slice(2),status:'unknown',can_resume:false,tx_hash:null,exact_receipt:false,allowance_raw:null,collection_performed:false},collection_performed:false};}
async function clickHostButton(name:string){const button=renderer!.root.findAllByType('button').find(b=>b.children.join('')===name);expect(button,`Missing ${name}`).toBeDefined();expect(button!.props.disabled).not.toBe(true);await flush(()=>button!.props.onClick());}
function frozenSubscription(){return {...frozen(),subscription:subscription()};}
function mockFrozenSubscriptionRead(review=frozenSubscription()){
 return async(name:string,_args:any):Promise<any>=>{if(name==='get_checkout_draft')return subscriptionDraft();if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return status(review);if(name==='get_checkout_proposal')return proposal(review);if(name==='get_subscription_approval')return allowance(review.id);throw new Error('Unexpected '+name);};
}
describe('actual CheckoutHost subscription continuation',()=>{
 it('reloads a scoped subscription-only marker and mounts real original-approval recovery with reads only',async()=>{
  const marker=JSON.stringify(subscription());storage.set(storageKey(sa)+':subscription',marker);storage.set(allowanceKey(),allowanceId);storage.set(allowanceKey()+':requested','true');
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='get_checkout_draft')return subscriptionDraft();if(name==='get_checkout_review')return {review:null,recovery:'empty'};if(name==='get_subscription_approval')return allowance();throw new Error('Unexpected mutation '+name);});
  await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={vi.fn()}/>);
  expect(vi.mocked(consoleCall).mock.calls).toEqual([['get_checkout_draft',checkoutArgs(sa)],['get_checkout_review',{...checkoutArgs(sa),id:null}],['get_subscription_approval',{...checkoutArgs(sa),review_id:allowanceId}]]);
  expect(JSON.stringify(renderer!.toJSON())).toContain('Approval outcome is unknown');expect(storage.get(storageKey(sa)+':subscription')).toBe(marker);expect(storage.get(allowanceKey())).toBe(allowanceId);
  await clickHostButton('Check approval');expect(consoleCall).toHaveBeenLastCalledWith('get_subscription_approval',{...checkoutArgs(sa),review_id:allowanceId});expect(vi.mocked(consoleCall).mock.calls.every(([name])=>name.startsWith('get_'))).toBe(true);
 });
 it('refuses a subscription-only marker not present in the current scoped draft instead of preparing a replacement',async()=>{
  const marker=JSON.stringify(subscription());storage.set(storageKey(sa)+':subscription',marker);
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='get_checkout_draft')return draft(sa);if(name==='get_checkout_review')return {review:null,recovery:'empty'};throw new Error(name);});
  await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={vi.fn()}/>);expect(panel().recovery).toBe('unavailable');expect(panel().error).toContain('no longer matches');expect(storage.get(storageKey(sa)+':subscription')).toBe(marker);
  expect(vi.mocked(consoleCall).mock.calls.map(([name])=>name)).toEqual(['get_checkout_draft','get_checkout_review']);expect(renderer!.root.findAllByProps({'aria-label':'Subscription allowance'})).toHaveLength(0);
 });
 it('fresh terms explicitly CAS-transition the original frozen checkout before navigating to billing',async()=>{
  const review=frozenSubscription(),navigate=vi.fn();storage.set(storageKey(sa),review.id);storage.set(allowanceKey(sa,review.id),allowanceId);const reads=mockFrozenSubscriptionRead(review);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>name==='rereview_checkout_subscription'?{id:review.id,owner_changes_applied:true,subscription_complete:false,review_current_terms:true,draft:subscriptionDraft(a,sa,5)}:reads(name,args));
  await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);expect(navigate).not.toHaveBeenCalled();await clickHostButton('Not now');
  expect(consoleCall).toHaveBeenLastCalledWith('rereview_checkout_subscription',{...checkoutArgs(sa),id:review.id,expected_revision:4});expect(navigate).toHaveBeenCalledExactlyOnceWith({page:'billing',scope:a});expect(storage.has(storageKey(sa))).toBe(false);expect(storage.get(allowanceKey(sa,review.id))).toBe(allowanceId);expect(panel().draft?.revision).toBe(5);expect(panel().review).toBeNull();
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!name.startsWith('get_')).map(([name])=>name)).toEqual(['rereview_checkout_subscription']);
 });
 it('a rejected CAS leaves the original frozen review recoverable and does not navigate or silently retry',async()=>{
  const review=frozenSubscription(),navigate=vi.fn();storage.set(storageKey(sa),review.id);storage.set(allowanceKey(sa,review.id),allowanceId);const reads=mockFrozenSubscriptionRead(review);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='rereview_checkout_subscription')throw new Error('Draft revision changed');return reads(name,args);});
  await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);await clickHostButton('Not now');expect(navigate).not.toHaveBeenCalled();expect(storage.get(storageKey(sa))).toBe(review.id);expect(panel().review?.json).toBe(review.json);expect(panel().error).toContain('Draft revision changed');
  await flush(()=>renderer!.unmount());await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);expect(panel().review?.id).toBe(review.id);expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!name.startsWith('get_')).map(([name])=>name)).toEqual(['rereview_checkout_subscription']);
 });
 it('a late fresh-terms transition for A cannot clear either reference or navigate the current B host',async()=>{
  const review=frozenSubscription(),reviewB={...frozen(sb),id:hash('e')},transition=deferred<unknown>(),navigate=vi.fn();storage.set(storageKey(sa),review.id);storage.set(storageKey(sb),reviewB.id);storage.set(allowanceKey(sa,review.id),allowanceId);const reads=mockFrozenSubscriptionRead(review);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='rereview_checkout_subscription')return transition.promise;if(scopeOf(args).safe===b.safe){if(name==='get_checkout_review')return {review:reviewB,recovery:'found'};if(name==='get_checkout_status')return status(reviewB);if(name==='get_checkout_proposal')return proposal(reviewB);}if(name==='get_checkout_draft'&&args.safe===b.safe)return draft(sb,1);return reads(name,args);});
  await mount(<CheckoutHost key="A" scope={sa} ownerScope={a} navigate={navigate}/>);await clickHostButton('Not now');await flush(()=>renderer!.update(<CheckoutHost key="B" scope={sb} ownerScope={b} navigate={navigate}/>));
  await flush(()=>transition.resolve({id:review.id,owner_changes_applied:true,subscription_complete:false,review_current_terms:true,draft:subscriptionDraft(a,sa,5)}));expect(navigate).not.toHaveBeenCalled();expect(panel().scope).toEqual(sb);expect(panel().review?.id).toBe(reviewB.id);expect(storage.get(storageKey(sa))).toBe(review.id);expect(storage.get(storageKey(sb))).toBe(reviewB.id);
 });
 it('new explicitly staged subscription terms replace the exact original intent with CAS and clear only its captured marker',async()=>{
  const next=subscription();next.payment.quote_digest='e'.repeat(64);const oldMarker=JSON.stringify(subscription()),bMarker=JSON.stringify(subscription(b,sb));storage.set(storageKey(sa)+':subscription',oldMarker);storage.set(storageKey(sb)+':subscription',bMarker);const save=deferred<CheckoutDraft>();
  vi.mocked(consoleCall).mockImplementation(async name=>name==='get_checkout_draft'?subscriptionDraft():save.promise);
  const staging=stageCheckoutIntent(sa,{kind:'subscription',...next});await flush();expect(consoleCall).toHaveBeenLastCalledWith('update_checkout_draft',{...checkoutArgs(sa),expected_revision:4,change:{kind:'replace',item_id:'original-subscription',intent:{kind:'subscription',...next}}});expect(storage.get(storageKey(sa)+':subscription')).toBe(oldMarker);
  const updated=subscriptionDraft(a,sa,5);updated.items[0].intent={kind:'subscription',...next};save.resolve(updated);await staging;expect(storage.has(storageKey(sa)+':subscription')).toBe(false);expect(storage.get(storageKey(sb)+':subscription')).toBe(bMarker);
 });
});

describe('completed proposal capability observation',()=>{
 it.each(['not_submitted','unknown'])('settles unavailable registration without hiding attempt state %s',async attempt=>{
  const review=frozen();storage.set(storageKey(sa),review.id);
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return status(review);if(name==='get_checkout_proposal')return {...proposal(review),proposal_status:attempt};throw new Error('Unexpected mutation '+name);});
  await mount(<Host owner={a}/>);
  expect(panel().proposal?.availability).toBe('unavailable');
  expect(pendingChangesModel(panel()).canDownload).toBe(attempt==='not_submitted');
  expect(panel().review?.json).toBe(review.json);
 });
});

describe('independent pending permission components',()=>{
 it('stages package, gas, ERC and feed; editing gas preserves the others and uses the latest revision',async()=>{
  let current=draft(sa),writes:any[]=[];
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{
   if(name==='get_checkout_draft')return structuredClone(current);
   if(name==='update_checkout_draft'){
    expect(scopeOf(args)).toEqual(sa);expect(args.expected_revision).toBe(current.revision);writes.push(args);
    const items=current.items.filter(item=>args.change.kind!=='replace'||item.id!==args.change.item_id);
    items.push({id:`item-${current.revision+1}`,intent:args.change.intent});
    current={...current,revision:current.revision+1,items};return structuredClone(current);
   }
   throw new Error(name);
  });
  const packageIntent={kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/starter-kit']};
  const gas={kind:'permission_root' as const,gas_top_up_revision:'gas-1',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']};
  const erc={kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:'erc-1',package_ids:['dialectic/erc20-transfers']};
  const feed={kind:'module_control' as const,review_id:'f'.repeat(64)};
  for(const [index,intent] of [packageIntent,gas,erc,feed].entries())expect((await stageCheckoutIntent(sa,intent)).items).toHaveLength(index+1);
  const before=structuredClone(current),newGas={...gas,gas_top_up_revision:'gas-2'};
  await stageCheckoutIntent(sa,newGas);
  expect(writes[writes.length-1].change).toEqual({kind:'replace',item_id:before.items[1].id,intent:newGas});
  expect(current.items).toHaveLength(4);
  for(const item of [before.items[0],before.items[2],before.items[3]])expect(current.items).toContainEqual(item);
  expect(vi.mocked(consoleCall).mock.calls.every(([name])=>name==='get_checkout_draft'||name==='update_checkout_draft')).toBe(true);
 });
 // Installing the gas package adds a package-only item, and confirming its amounts must not add a second,
 // gas-revision item for the same package: they are one item.
 it('merges a gas or token-transfer change into the item for the same package, in either order',async()=>{
  for(const order of ['package-first','feature-first'] as const){
   let current:CheckoutDraft=draft(sa,0);
   vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
    if(name==='get_checkout_draft')return structuredClone(current);
    if(name==='update_checkout_draft'){const items=current.items.filter(item=>args.change.kind!=='replace'||item.id!==args.change.item_id);items.push({id:`item-${current.revision+1}`,intent:args.change.intent});current={...current,revision:current.revision+1,items};return structuredClone(current);}
    throw new Error(name);
   });
   // The token-transfer package folds the same way.
   for(const [pkg,feature] of [['dialectic/gas-top-up',{gas_top_up_revision:'gas-1',erc20_allowlist_revision:null}],['dialectic/erc20-transfers',{gas_top_up_revision:null,erc20_allowlist_revision:'erc-1'}]] as const){
    current=draft(sa,0);
    const installed={kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[pkg]};
    const amounts={kind:'permission_root' as const,...feature,package_ids:[pkg]};
    for(const intent of order==='package-first'?[installed,amounts]:[amounts,installed])await stageCheckoutIntent(sa,intent);
    expect(current.items,`${order} ${pkg}`).toHaveLength(1);
    expect(current.items[0].intent,`${order} ${pkg}`).toEqual(amounts);
   }
  }
 });
 // One permissions item per Safe carries adds, updates and removals.
 it('B10: a removal joins the Safe’s permissions item, a package is never in both lists, and old confirmations go',async()=>{
  let current:CheckoutDraft=draft(sa,0);
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return structuredClone(current);
   if(name==='update_checkout_draft'){const items=current.items.filter(item=>args.change.kind!=='replace'||item.id!==args.change.item_id);items.push({id:`item-${current.revision+1}`,intent:args.change.intent});current={...current,revision:current.revision+1,items};return structuredClone(current);}
   throw new Error(name);
  });
  const P=(o:Record<string,unknown>)=>({kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],...o}) as never;
  // A removal on its own is a removal-only item.
  await stageCheckoutIntent(sa,P({remove_package_ids:['dialectic/old']}));
  expect(current.items.map(i=>i.intent)).toEqual([P({remove_package_ids:['dialectic/old']})]);
  // An add joins it: one item, both lists.
  await stageCheckoutIntent(sa,P({package_ids:['dialectic/new']}));
  expect(current.items.map(i=>i.intent)).toEqual([P({package_ids:['dialectic/new'],remove_package_ids:['dialectic/old']})]);
  // An update keeps its flag in the same item.
  await stageCheckoutIntent(sa,P({package_ids:['dialectic/kept'],update:true}));
  expect(current.items.map(i=>i.intent)).toEqual([P({package_ids:['dialectic/kept','dialectic/new'],remove_package_ids:['dialectic/old'],update:true})]);
  // Removing a package that was being added takes it out of package_ids; adding a removed one back undoes the removal.
  await stageCheckoutIntent(sa,P({remove_package_ids:['dialectic/new'],confirm_positions_with_value:['pos-a']}));
  expect(current.items.map(i=>i.intent)).toEqual([P({package_ids:['dialectic/kept'],remove_package_ids:['dialectic/new','dialectic/old'],update:true,confirm_positions_with_value:['pos-a']})]);
  await stageCheckoutIntent(sa,P({package_ids:['dialectic/old']}));
  // The new choice drops the earlier confirmation: what it confirmed changed, and Orbit asks again if it still applies.
  expect(current.items.map(i=>i.intent)).toEqual([P({package_ids:['dialectic/kept','dialectic/old'],remove_package_ids:['dialectic/new'],update:true})]);
  const only=current.items[0].intent as unknown as {package_ids:string[];remove_package_ids:string[]};
  expect(only.package_ids.filter(id=>only.remove_package_ids.includes(id))).toEqual([]);
 });
 // A saved draft can already hold a package-only item and a gas item for the same package; a gas edit folds the pair
 // into one item rather than throwing "overlap multiple pending items".
 it('folds an rc.1 duplicate into one item on the next gas edit',async()=>{
  const pkgOnly={kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']};
  const gasOld={kind:'permission_root' as const,gas_top_up_revision:'gas-1',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']};
  let current:CheckoutDraft={...draft(sa,2),items:[{id:'pkg',intent:pkgOnly},{id:'gas',intent:gasOld}]};
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return structuredClone(current);
   if(name==='update_checkout_draft'){
    expect(args.expected_revision).toBe(current.revision);
    let items=current.items.filter(item=>!(['replace','remove'].includes(args.change.kind)&&item.id===args.change.item_id));
    if(args.change.kind!=='remove')items=[...items,{id:`item-${current.revision+1}`,intent:args.change.intent}];
    current={...current,revision:current.revision+1,items};return structuredClone(current);
   }
   throw new Error(name);
  });
  const gasNew={...gasOld,gas_top_up_revision:'gas-2'};
  const result=await stageCheckoutIntent(sa,gasNew);
  expect(result.items).toHaveLength(1);
  expect(result.items[0].intent).toEqual(gasNew);
 });
 it('a CAS rejection preserves all saved components without a retry',async()=>{
  const original={...draft(sa,5),items:[{id:'gas-old',intent:{kind:'permission_root' as const,gas_top_up_revision:'old',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']}}]};
  vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='get_checkout_draft')return structuredClone(original);throw new Error('Checkout revision changed');});
  await expect(stageCheckoutIntent(sa,{...original.items[0].intent,gas_top_up_revision:'new'})).rejects.toThrow('revision changed');
  expect(consoleCall).toHaveBeenCalledTimes(2);expect(original.items[0].intent.gas_top_up_revision).toBe('old');
 });
});
it('Remove now: remove_package for each package in the removal-only item, then that item leaves the draft; other items stay',async()=>{
 const removal={id:'rm',intent:{kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[] as string[],remove_package_ids:['dialectic/old-a','dialectic/old-b']} as never};
 const control={id:'ctl',intent:{kind:'module_control' as const,review_id:'r'}};
 let current={...draft(sa,1),items:[removal,control]};
 vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
  if(name==='get_checkout_draft')return structuredClone(current);
  if(name==='get_checkout_review')return {review:null,recovery:'empty'};
  if(name==='remove_package')return {removed:true,package_id:args.package_id};
  if(name==='update_checkout_draft'){current={...current,revision:current.revision+1,items:current.items.filter(i=>i.id!==args.change.item_id)};return structuredClone(current);}
  throw new Error(name);
 });
 await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={vi.fn()}/>);
 await flush(()=>panel().actions.removeNow!(sa));
 const calls=vi.mocked(consoleCall).mock.calls;
 expect(calls.filter(([n])=>n==='remove_package').map(([,x])=>x)).toEqual([{safe:sa.safe,package_id:'dialectic/old-a'},{safe:sa.safe,package_id:'dialectic/old-b'}]);
 expect(calls.filter(([n])=>n==='update_checkout_draft').map(([,x])=>(x as {change:unknown}).change)).toEqual([{kind:'remove',item_id:'rm'}]);
 expect(current.items.map(i=>i.id)).toEqual(['ctl']);
});
it('Remove now refused with package_in_root: the card says the removal needs an approval after all; nothing leaves the draft',async()=>{
 const removal={id:'rm',intent:{kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[] as string[],remove_package_ids:['dialectic/old-a']} as never};
 const current={...draft(sa,1),items:[removal]};
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
  if(name==='get_checkout_draft')return structuredClone(current);
  if(name==='get_checkout_review')return {review:null,recovery:'empty'};
  if(name==='remove_package')throw Object.assign(new Error('package still in root'),{status:400,body:{error:'x',code:-32602,data:{code:'package_in_root'}}});
  throw new Error(name);
 });
 await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={vi.fn()}/>);
 await flush(()=>panel().actions.removeNow!(sa));
 expect(panel().prepareRefusal?.code).toBe('package_in_root');
 expect(checkoutPresentation(panel()).headline).toBe('This package still has positions on your wallet.');
 expect(vi.mocked(consoleCall).mock.calls.some(([n])=>n==='update_checkout_draft')).toBe(false);
});
it('the real checkout host sends gas editing back to the same scoped permission panel without a mutation',async()=>{
 const gas={id:'gas-pending',intent:{kind:'permission_root' as const,gas_top_up_revision:'gas-current',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']}},current={...draft(sa,1),items:[gas]},navigate=vi.fn();
 vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='get_checkout_draft')return current;if(name==='get_checkout_review')return {review:null,recovery:'empty'};throw new Error(name);});
 await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);await flush(()=>panel().actions.edit!(sa,gas));expect(navigate).toHaveBeenCalledExactlyOnceWith({page:'settings',group:'permissions',item:'gas-top-ups',scope:a});expect(vi.mocked(consoleCall).mock.calls.every(([name])=>name.startsWith('get_'))).toBe(true);
});

it('configuration from a combined pending package item preserves the requested ERC or gas route and Safe',async()=>{
 const current={...draft(sa,1),items:[{id:'combined',intent:{kind:'permission_root' as const,gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up','dialectic/erc20-transfers']}}]},navigate=vi.fn();
 vi.mocked(consoleCall).mockImplementation(async name=>{if(name==='get_checkout_draft')return current;if(name==='get_checkout_review')return {review:null,recovery:'empty'};throw new Error(name);});
 await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);
 await flush(()=>panel().actions.configurePermission!(sa,'dialectic/erc20-transfers'));expect(navigate).toHaveBeenLastCalledWith({page:'settings',group:'permissions',item:'token-transfers',scope:a});
 await flush(()=>panel().actions.configurePermission!(sa,'dialectic/gas-top-up'));expect(navigate).toHaveBeenLastCalledWith({page:'settings',group:'permissions',item:'gas-top-ups',scope:a});
 expect(vi.mocked(consoleCall).mock.calls.every(([name])=>name.startsWith('get_'))).toBe(true);
});

describe('the page updates by itself while owners are signing',()=>{
 it('re-checks the same pending review on a timer, then stops once the change is complete',async()=>{
  vi.useFakeTimers({toFake:['setInterval','clearInterval']});
  try{
   const review=frozen();storage.set(storageKey(sa),review.id);let complete=false;
   vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return complete?{review,execution_status:'confirmed',execution:{transaction_hash:hash('e'),block_hash:hash('f'),block_number:12,safe_tx_hash:review.safe_tx_hash},postconditions_met:true,local_root_active:false,completion_confirmed:true}:status(review);if(name==='get_checkout_proposal')return proposal(review);throw new Error('Unexpected mutation '+name);});
   await mount(<Host owner={a}/>);
   const checks=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='get_checkout_status').length;
   expect(checks()).toBe(1);
   await flush(()=>{vi.advanceTimersByTime(CHECKOUT_RECHECK_MS);});expect(checks()).toBe(2);
   complete=true;await flush(()=>{vi.advanceTimersByTime(CHECKOUT_RECHECK_MS);});expect(checks()).toBe(3);
   expect(pendingChangesModel(panel()).complete).toBe(true);
   await flush(()=>{vi.advanceTimersByTime(CHECKOUT_RECHECK_MS*3);});expect(checks()).toBe(3);
   expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!['get_checkout_draft','get_checkout_review','get_checkout_status','get_checkout_proposal'].includes(name))).toEqual([]);
  }finally{vi.useRealTimers();}
 });
 it('settling (0.1.6): keeps checking by itself, finishes nothing itself, then shows Done once Orbit finished',async()=>{
  vi.useFakeTimers({toFake:['setInterval','clearInterval']});
  try{
   const review=frozen();storage.set(storageKey(sa),review.id);let finished=false;
   const ran={transaction_hash:hash('e'),block_hash:hash('f'),block_number:12,safe_tx_hash:review.safe_tx_hash};
   vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return finished?{review,execution_status:'confirmed',execution:ran,postconditions_met:true,local_root_active:false,completion_confirmed:true,run_state:'ran',settling_note:null}:{...status(review),run_state:'settling',settling_note:'Your change ran; Orbit is waiting a minute or two for the network to settle it.'};if(name==='get_checkout_proposal')return proposal(review);throw new Error('Unexpected mutation '+name);});
   await mount(<Host owner={a}/>);
   const checks=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='get_checkout_status').length;
   expect(pendingChangesModel(panel()).settling).toBe(true);
   await flush(()=>{vi.advanceTimersByTime(CHECKOUT_RECHECK_MS);});expect(checks()).toBe(2);
   finished=true;await flush(()=>{vi.advanceTimersByTime(CHECKOUT_RECHECK_MS);});
   expect(pendingChangesModel(panel()).complete).toBe(true);
   expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>!['get_checkout_draft','get_checkout_review','get_checkout_status','get_checkout_proposal'].includes(name))).toEqual([]);
  }finally{vi.useRealTimers();}
 });
 it('Back to Manage closes the completed review and lands on Manage',async()=>{
  const review=frozen();storage.set(storageKey(sa),review.id);const navigate=vi.fn();
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{if(name==='get_checkout_draft')return draft(scopeOf(args),1);if(name==='get_checkout_review')return {review,recovery:'found'};if(name==='get_checkout_status')return {review,execution_status:'confirmed',execution:{transaction_hash:hash('e'),block_hash:hash('f'),block_number:12,safe_tx_hash:review.safe_tx_hash},postconditions_met:true,local_root_active:false,completion_confirmed:true};if(name==='get_checkout_proposal')return proposal(review);if(name==='close_checkout')return {closed:true,draft:draft(scopeOf(args),0)};throw new Error('Unexpected '+name);});
  await flush(()=>{renderer=create(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);});
  expect(pendingChangesModel(panel()).canClose).toBe(true);
  await flush(()=>panel().actions.close!(sa,review.id));
  expect(navigate).toHaveBeenCalledWith({page:'settings',group:'packages',item:'catalog',scope:a},true);expect(storage.has(storageKey(sa))).toBe(false);
 });
});

// A refused Prepare is not a saved review to reopen. The host keeps
// recovery as it was, clears its "preparing" marker and hands the panel the
// typed refusal; the panel says why in plain words with one way forward.
// Token Transfers with an empty list needs no transaction. Prepare answers "applied":
// the page takes the draft it returns and goes back, with no error and no review to reopen.
describe('a change with nothing to sign',()=>{
 it('is applied: no error, no review, the draft as Orbit returned it',async()=>{
  const navigate=vi.fn(),empty=draft(sa,2);
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return draft(scopeOf(args),1);
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='prepare_checkout')return {root_unchanged:true,settings_only:false,applied:true,checkout_review:null,draft:{...empty,items:[]},message:'Done.'};
   throw new Error('Unexpected '+name);
  });
  await flush(()=>{renderer=create(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);});
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(panel().error).toBeNull();expect(panel().prepareRefusal).toBeNull();expect(panel().review).toBeNull();
  expect(panel().draft?.items).toEqual([]);expect(panel().recovery).toBe('empty');
  expect(storage.get(storageKey(sa))).toBeUndefined();
  expect(navigate).toHaveBeenCalledWith({page:'settings',group:'packages',item:'catalog',scope:a},true);
  expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='prepare_checkout')).toHaveLength(1);
 });
});

// Applied, with a setting that is someone else's to set. The owner reads "Done on your side" and
// who it waits on, so the page stays and says so; never a bare "Done".
describe('a change applied with a setting that belongs to someone else',()=>{
 it('stays and says it is done on your side and waits on them',async()=>{
  const navigate=vi.fn(),empty=draft(sa,2);
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return draft(scopeOf(args),1);
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='prepare_checkout')return {root_unchanged:true,settings_only:false,applied:true,checkout_review:null,draft:{...empty,items:[]},message:'Done on your side.',waiting_on_others:[{package_id:'dialectic/usd-yield',owned_by:'makina'}]};
   throw new Error('Unexpected '+name);
  });
  await flush(()=>{renderer=create(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);});
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(panel().error).toBeNull();expect(panel().draft?.items).toEqual([]);
  expect(panel().appliedWaitingOn).toEqual(['Makina']);
  expect(navigate).not.toHaveBeenCalled();
  const shown=checkoutPresentation(panel());
  expect(shown.headline).toBe('Done on your side.');
  expect(shown.sentence).toContain('Makina');
  expect(shown.headline).not.toBe('Done.');
 });
});

describe('a refused Prepare',()=>{
 it('reports the refusal instead of a saved review that could not be loaded',async()=>{
  const refused=Object.assign(new Error('Signed subscription accounting is empty or not fixed'),{status:400,body:{error:'x',data:{code:'package_update_required'}}});
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return draft(scopeOf(args),1);
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='prepare_checkout')throw refused;
   throw new Error('Unexpected '+name);
  });
  await mount(<Host owner={a}/>);
  expect(panel().recovery).toBe('empty');
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(panel().recovery).toBe('empty');
  expect(panel().error).toBeNull();
  expect(panel().prepareRefusal).toEqual({code:'package_update_required',detail:'Signed subscription accounting is empty or not fixed'});
  expect(storage.get(storageKey(sa))).toBeUndefined();
 });
 it('says why in plain words, with one way forward',async()=>{
  const {checkoutPresentation}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const base={scope:sa,draft:draft(sa,1),reviewReference:null,review:null,reviewState:null,recovery:'empty',actions:{} as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  const pkg=checkoutPresentation({...base,prepareRefusal:{code:'package_update_required',detail:'raw'}});
  expect(pkg.headline).toBe('This payment can’t be prepared yet.');expect(pkg.sentence).toContain('needs an update from its publisher');expect(pkg.primary?.label).toBe('Copy details for your agent');
  // The installed package is fine; the Safe's permissions predate it.
  const perms=checkoutPresentation({...base,prepareRefusal:{code:'permissions_update_required',detail:'raw'}});
  expect(perms.headline).toBe('Your permissions need an update first.');expect(perms.sentence).toContain('next permissions update');expect(perms.sentence).not.toContain('publisher');expect(perms.secondary).toBeUndefined();
  const other=checkoutPresentation({...base,prepareRefusal:{code:null,detail:'raw'}});
  expect(other.headline).toBe('Your changes couldn’t be prepared.');expect(other.primary?.action).toBe('copy-details');
  for(const v of [pkg,perms,other]){expect(v.sentence).not.toContain('raw');expect(v.headline).not.toContain('Reopen');}
 });
 // Most refusals are passing (the fork, the simulation
 // RPC, a draft that changed). They get a plain Try again beside the copy;
 // a package that needs its publisher's update does not.
 it('offers Try again for a passing refusal, never for a package that needs an update',async()=>{
  const {checkoutPresentation}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const base={scope:sa,draft:draft(sa,1),reviewReference:null,review:null,reviewState:null,recovery:'empty',actions:{} as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  expect(checkoutPresentation({...base,prepareRefusal:{code:null,detail:'fork unavailable'}}).secondary).toEqual({label:'Try again',action:'prepare'});
  expect(checkoutPresentation({...base,prepareRefusal:{code:'package_update_required',detail:'raw'}}).secondary).toBeUndefined();
 });
 it('shows Try again beside the copy only for a passing refusal',async()=>{
  const {PendingChangesPanel}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const {renderToStaticMarkup}=await import('react-dom/server');
  const base={scope:sa,draft:draft(sa,1),reviewReference:null,review:null,reviewState:null,recovery:'empty',busy:false,error:null,actions:{prepare:vi.fn()} as unknown as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  const passing=renderToStaticMarkup(<PendingChangesPanel {...base} prepareRefusal={{code:null,detail:'Fork unavailable'}}/>);
  expect(passing).toContain('Copy details for your agent');expect(passing).toMatch(/<button[^>]*>Try again<\/button>/);
  expect(passing).not.toContain('Fork unavailable');
  const pkg=renderToStaticMarkup(<PendingChangesPanel {...base} prepareRefusal={{code:'package_update_required',detail:'raw'}}/>);
  expect(pkg).toContain('Copy details for your agent');expect(pkg).not.toContain('Try again');
 });
 // On a swap-only Safe, first packages go through setup.
 // Preparing again cannot help, so the card is plain: no Try again.
 it('sends a swap-only Safe’s first packages through setup, with no Try again',async()=>{
  const {checkoutPresentation}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const base={scope:sa,draft:draft(sa,1),reviewReference:null,review:null,reviewState:null,recovery:'empty',actions:{} as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  const v=checkoutPresentation({...base,prepareRefusal:{code:'first_selection_through_setup',detail:'raw'}});
  expect(v.headline).toBe('Finish setting up this wallet first.');
  expect(v.sentence).not.toContain('agent');expect(v.sentence).toContain('you’ll approve the permissions once');
  expect(v.sentence).not.toContain('owners');expect(v.sentence).not.toContain('raw');
  expect(v.secondary).toBeUndefined();expect(v.primary).toBeUndefined();
 });
 // A compose collision reaches Pending changes too. It
 // gets its own words and no retry, because only the curator's update helps.
 it('says a collision needs the curator’s update, with no Try again',async()=>{
  const {checkoutPresentation}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const base={scope:sa,draft:draft(sa,1),reviewReference:null,review:null,reviewState:null,recovery:'empty',actions:{} as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  const v=checkoutPresentation({...base,prepareRefusal:{code:'instruction_key_collision',detail:'compose unavailable: instruction key collision: `instructions/x.yaml` …'}});
  expect(v.headline).toBe('This package can’t be prepared with your current setup.');
  expect(v.sentence).toContain('Your curator needs to publish an update.');
  expect(v.primary).toEqual({label:'Copy details for your agent',action:'copy-details'});
  expect(v.secondary).toBeUndefined();
  expect(`${v.headline} ${v.sentence}`).not.toMatch(/collision|instructions\//);
 });
 it('Try again prepares the same draft again',async()=>{
  let attempts=0;
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return draft(scopeOf(args),1);
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='prepare_checkout'){attempts++;throw Object.assign(new Error('Fork unavailable'),{status:400,body:{error:'x'}});}
   throw new Error('Unexpected '+name);
  });
  await mount(<Host owner={a}/>);
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(panel().prepareRefusal).toEqual({code:null,detail:'Fork unavailable'});
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(attempts).toBe(2);
 });
});

// A paid package in Pending changes needs a mandate first. The
// owner is told so before Prepare, with one button that goes to set limits.
describe('a paid package without a mandate',()=>{
 const paid=(scope:CheckoutScope):CheckoutDraft=>({...draft(scope,1),items:[{id:'item-p',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:['dialectic/usd-yield']}}],mandate_required:true} as CheckoutDraft);
 it('says to set limits first and goes straight there, with no Prepare',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return paid(scopeOf(args));
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   throw new Error('Unexpected '+name);
  });
  const navigate=vi.fn();
  await mount(<CheckoutHost scope={sa} ownerScope={a} navigate={navigate}/>);
  expect(panel().mandateRequired).toBe(true);
  const {checkoutPresentation}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const view=checkoutPresentation(panel());
  expect(view.headline).toBe('Set your agent’s limits first.');
  // Prepare needs limits drafted, not signed; the words say so, without "mandate".
  expect(view.sentence).toBe('This change needs limits for your agent first. It takes five questions.');
  expect(view.sentence).not.toMatch(/signed|mandate/i);
  expect(view.primary).toEqual({label:'Set limits',action:'set-limits'});
  expect(pendingChangesModel(panel()).canPrepare).toBe(false);
  panel().actions.setLimits!();
  expect(navigate).toHaveBeenCalledWith(expect.objectContaining({page:'settings',item:'mandate'}));
 });
 it('treats a typed mandate refusal from Prepare the same way',async()=>{
  vi.mocked(consoleCall).mockImplementation(async(name:string,args:any)=>{
   if(name==='get_checkout_draft')return draft(scopeOf(args),1);
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='prepare_checkout')throw Object.assign(new Error('mandate'),{status:400,body:{error:'x',data:{code:'mandate_required'}}});
   throw new Error('Unexpected '+name);
  });
  await mount(<Host owner={a}/>);
  await flush(()=>panel().actions.prepare(sa,1,hash('a')));
  expect(panel().mandateRequired).toBe(true);
 });
});

// Back from "Set limits", the owner can prepare; one
// quiet line says the limits are still signed separately, under Approvals.
describe('limits drafted but not yet signed',()=>{
 it('adds one quiet line about signing the limits, and still allows Prepare',async()=>{
  const {PendingChangesPanel,pendingChangesModel:model}=await vi.importActual<typeof import('./PendingChangesPanel')>('./PendingChangesPanel');
  const {renderToStaticMarkup}=await import('react-dom/server');
  const base={scope:sa,draft:{...draft(sa,1),mandate_pending_signature:true} as CheckoutDraft,reviewReference:null,review:null,reviewState:null,recovery:'empty',busy:false,error:null,actions:{prepare:vi.fn()} as unknown as PendingChangesPanelProps['actions']} as PendingChangesPanelProps;
  const html=renderToStaticMarkup(<PendingChangesPanel {...base}/>);
  expect(html).toContain('You also sign the new limits, separately, under Approvals.');
  expect(model(base).canPrepare).toBe(true);
  const plain=renderToStaticMarkup(<PendingChangesPanel {...base} draft={draft(sa,1)}/>);
  expect(plain).not.toContain('sign the new limits');
 });
});

describe('a first Hyperliquid package without its markets',()=>{
 const PERPS='dialectic/hyperliquid-perps';
 const item=(intent:object,id='perps-item')=>({id,intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,...intent}});
 const holding=(items:unknown[],revision=1):CheckoutDraft=>({...draft(sa,revision),items:items as CheckoutDraft['items']});
 function server(start:CheckoutDraft,prepare:()=>unknown){
  let current=start;const writes:any[]=[];
  vi.mocked(consoleCall).mockImplementation(async(name,args:any)=>{
   if(name==='get_checkout_draft')return current;
   if(name==='get_checkout_review')return {review:null,recovery:'empty'};
   if(name==='update_checkout_draft'){writes.push(args.change);current=holding([{id:`item-${current.revision+1}`,intent:args.change.intent}],current.revision+1);return current;}
   if(name==='prepare_checkout')return prepare();
   throw new Error('Unexpected '+name);
  });
  return writes;
 }
 it('the chosen markets join the package’s own change, and Prepare goes straight on with it',async()=>{
  const prepared=vi.fn(()=>{throw Object.assign(new Error('x'),{status:400,data:{code:'perp_market_list_needed'}});});
  const writes=server(holding([item({package_ids:[PERPS]})]),prepared);
  await mount(<Host owner={a}/>);const p=panel();
  await flush(()=>p.actions.prepare(sa,1,hash('a')));
  expect(panel().prepareRefusal?.code).toBe('perp_market_list_needed');
  expect(checkoutPresentation(panel())).toEqual({headline:'Choose markets',sentence:'Hyperliquid · USDC margin'});
  await flush(()=>panel().actions.chooseMarkets!(sa,'market-rev',true));await flush();
  expect(writes).toEqual([{kind:'replace',item_id:'perps-item',intent:{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[PERPS],perp_market_revision:'market-rev'}}]);
  expect(prepared).toHaveBeenCalledTimes(2);
  expect(vi.mocked(consoleCall).mock.calls.filter(([n])=>n==='prepare_checkout')[1][1]).toMatchObject({revision:2});
 });
 it('markets chosen from Edit are saved with the change, and nothing is prepared by itself',async()=>{
  const prepared=vi.fn();const writes=server(holding([item({package_ids:[PERPS],perp_market_revision:'old'})]),prepared);
  await mount(<Host owner={a}/>);await flush(()=>panel().actions.chooseMarkets!(sa,'new',false));
  expect(writes[0].intent.perp_market_revision).toBe('new');expect(prepared).not.toHaveBeenCalled();
 });
 it('a later change to the same item keeps the chosen markets, and removing the package drops them',async()=>{
  const writes=server(holding([item({package_ids:[PERPS,'dialectic/gas-top-up'],perp_market_revision:'kept'})]),()=>null);
  await stageCheckoutIntent(sa,{kind:'permission_root',gas_top_up_revision:'g',erc20_allowlist_revision:null,package_ids:['dialectic/gas-top-up']});
  expect(writes[0].intent).toMatchObject({gas_top_up_revision:'g',perp_market_revision:'kept'});
  await stageCheckoutIntent(sa,{kind:'permission_root',gas_top_up_revision:null,erc20_allowlist_revision:null,package_ids:[],remove_package_ids:[PERPS]} as never);
  expect(writes[1].intent.perp_market_revision).toBeUndefined();
 });
});
