import {checkoutArgs} from './PendingChangesPanel';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall} from '../api';
import {approvalRefusalSentence,SubscriptionApprovalPanel} from './SubscriptionApprovalPanel';
import type {CheckoutPaymentReference,CheckoutScope} from './PendingChangesPanel';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const scope:CheckoutScope={safe:'safe-a',expected_safe:address('1'),expected_chain_id:8453,module:address('2')};
const payment:CheckoutPaymentReference={payer:{safe:'safe-a',chain:'base',chain_id:8453,safe_address:scope.expected_safe,module_address:scope.module},quote_digest:'a'.repeat(64)};
const checkoutId=hash('b'),reviewId=hash('c'),operationId='subscription-approval:'+reviewId.slice(2);
const key=`orbit.subscription-approval.v1:8453:${scope.expected_safe}:${scope.module}:${payment.quote_digest}:${checkoutId}`;
function reply(status='review',canResume=false){return {
 review:{id:reviewId,scope:{...scope},checkout_id:checkoutId,plan:{payment:structuredClone(payment),tier:'basic',status:'ready',digest:hash('d'),expires_at:Math.floor(Date.now()/1000)+120,confirmed_quote:{terms:{amount_human:'5',token_symbol:'USDC',spender:address('3'),period_s:2592000}}}},
 execution:{review_id:reviewId,operation_id:operationId,status,can_resume:canResume,tx_hash:null as string|null,exact_receipt:false,allowance_raw:null as string|null,collection_performed:false,pending_policy:null as {id:string;status:string}|null},collection_performed:false,
};}
function deferred<T>(){let resolve!:(value:T)=>void,reject!:(reason:unknown)=>void;const promise=new Promise<T>((yes,no)=>{resolve=yes;reject=no;});return {promise,resolve,reject};}
let renderer:ReactTestRenderer|undefined,storage:Map<string,string>;
const changed=vi.fn(),fresh=vi.fn();
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let i=0;i<8;i++)await Promise.resolve();});}
async function mount(){await flush(()=>{renderer=create(<SubscriptionApprovalPanel scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});}
const text=()=>JSON.stringify(renderer!.toJSON());
const buttons=()=>renderer!.root.findAllByType('button');
const label=(node:{children:unknown[]})=>node.children.join('');
async function click(name:string){const button=buttons().find(b=>label(b)===name);expect(button,`Missing ${name}`).toBeDefined();expect(button!.props.disabled).not.toBe(true);await flush(()=>button!.props.onClick());}
const writes=()=>vi.mocked(consoleCall).mock.calls.filter(([name])=>name!=='get_subscription_approval');
const executionButtons=()=>buttons().filter(b=>['Approve 5 USDC','Resume approval'].includes(label(b))&&!b.props.disabled);
beforeEach(()=>{
 vi.clearAllMocks();storage=new Map();
 vi.stubGlobal('localStorage',{getItem:(k:string)=>storage.get(k)??null,setItem:(k:string,v:string)=>storage.set(k,v),removeItem:(k:string)=>storage.delete(k)});
 vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));
 vi.mocked(consoleCall).mockImplementation(async name=>{throw new Error('Unexpected '+name);});
});
afterEach(async()=>{await flush(()=>renderer?.unmount());renderer=undefined;vi.unstubAllGlobals();});

describe('real SubscriptionApprovalPanel approval boundaries',()=>{
 // Mounted from the checkout host with autoPrepare, the review is prepared on arrival (spends nothing) and the card names the spend.
 it('with autoPrepare the review is prepared on arrival and the primary names the amount',async()=>{
  vi.mocked(consoleCall).mockResolvedValue(reply());
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(consoleCall).toHaveBeenCalledExactlyOnceWith('prepare_subscription_approval',{...checkoutArgs(scope),checkout_id:checkoutId,payment,tier:'basic'});
  expect(text()).toContain('Approve one payment of 5 USDC.');expect(text()).toContain('You approve exactly this amount, once.');
  // With no readable terms the headline must not compose into "Approve one payment of one payment." and must not
  // offer an approval whose amount nobody can read.
  expect(text()).not.toContain('one payment of one payment');
  expect(text()).not.toContain('Approve null');
  expect(executionButtons().map(label)).toEqual(['Approve 5 USDC']);expect(text()).not.toContain('Approve one payment</');
  expect(writes().map(([name])=>name)).toEqual(['prepare_subscription_approval']);
 });
 it('U-T13-b: the plan address is the full, copyable Address',async()=>{
  vi.mocked(consoleCall).mockResolvedValue(reply());
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(renderer!.root.findAll(n=>n.props['data-address']===address('3')).length).toBe(1);
  expect(text()).not.toContain('"mono"');
 });
 it('U-T13-d: a refused approval names a stale price plainly',async()=>{
  // The shape consoleCall throws: the server's body, with the tool's typed data inside.
  const refused=Object.assign(new Error('Subscription approval simulation failed (price_feed_stale: ...); nothing was dispatched'),{status:400,body:{error:'...',code:-32602,data:{code:'approval_simulation_failed',cause:'price_feed_stale'}}});
  vi.mocked(consoleCall).mockRejectedValue(refused);
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(text()).toContain('a price it relies on is out of date');
  expect(text()).not.toContain('price_feed_stale');
  expect(approvalRefusalSentence({code:'approval_simulation_failed',cause:null})).toContain('would have failed');
  expect(approvalRefusalSentence(null)).toBe('The approval didn’t go through. Nothing was approved.');
  // Both typed refusals say what happened in plain words.
  expect(approvalRefusalSentence({code:'package_update_required'})).toContain('needs an update from its publisher');
  expect(approvalRefusalSentence({code:'permissions_update_required'})).toContain('next permissions update');
 });
 it('an allowance that already exists hands straight to collection without an approval',async()=>{
  vi.stubGlobal('sessionStorage',{setItem:vi.fn(),getItem:()=>null,removeItem:vi.fn()});
  vi.mocked(consoleCall).mockResolvedValue({plan:{...reply().review.plan,status:'already_approved'},review:null,collection_performed:false});
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(fresh).toHaveBeenCalledOnce();expect(executionButtons()).toEqual([]);expect(writes().map(([name])=>name)).toEqual(['prepare_subscription_approval']);
 });
 it('mounts without preparing or sending, and an explicit review still does not approve or collect',async()=>{
  await mount();expect(consoleCall).not.toHaveBeenCalled();
  vi.mocked(consoleCall).mockResolvedValue(reply());await click('Review the approval');
  expect(consoleCall).toHaveBeenCalledExactlyOnceWith('prepare_subscription_approval',{...checkoutArgs(scope),checkout_id:checkoutId,payment,tier:'basic'});
  expect(storage.get(key)).toBe(reviewId);expect(storage.has(key+':requested')).toBe(false);expect(changed).not.toHaveBeenCalled();
 });
 it('refuses mismatched payment, Safe, checkout, review and execution identities without replacing the saved original',async()=>{
  const invalid=[
   (r:ReturnType<typeof reply>)=>{r.review.plan.payment.quote_digest='e'.repeat(64);},
   (r:ReturnType<typeof reply>)=>{r.review.scope.expected_safe=address('4');},
   (r:ReturnType<typeof reply>)=>{r.review.checkout_id=hash('e');},
   (r:ReturnType<typeof reply>)=>{r.review.id=hash('e');r.execution.review_id=hash('e');r.execution.operation_id='subscription-approval:'+hash('e').slice(2);},
   (r:ReturnType<typeof reply>)=>{r.execution.review_id=hash('e');},
   (r:ReturnType<typeof reply>)=>{r.execution.operation_id='subscription-approval:'+hash('e').slice(2);},
   (r:ReturnType<typeof reply>)=>{r.execution.collection_performed=true;},
  ];
  for(const [index,mutate] of invalid.entries()){
   storage.set(key,reviewId);const bad=reply();mutate(bad);vi.mocked(consoleCall).mockResolvedValue(bad);
   await mount();expect.soft(renderer!.root.findAllByProps({role:'alert'}),`Mismatch case ${index}`).toHaveLength(1);expect.soft(executionButtons().map(label),`Mismatch case ${index} allows send`).toEqual([]);expect.soft(storage.get(key),`Mismatch case ${index} replaced original`).toBe(reviewId);expect(writes()).toEqual([]);
   await flush(()=>renderer!.unmount());renderer=undefined;vi.clearAllMocks();
  }
  storage.set(key,reviewId);vi.mocked(consoleCall).mockResolvedValue(reply());await mount();expect(executionButtons().map(label)).toEqual(['Approve 5 USDC']);
  const changedReply=reply();changedReply.review.id=hash('e');changedReply.execution.review_id=hash('e');changedReply.execution.operation_id='subscription-approval:'+hash('e').slice(2);
  vi.mocked(consoleCall).mockResolvedValue(changedReply);await click('Check approval');
  expect.soft(storage.get(key),'Refresh must retain original review').toBe(reviewId);expect.soft(executionButtons().map(label),'Invalid refresh must disable original execution').toEqual([]);expect(writes()).toEqual([]);
  vi.mocked(consoleCall).mockResolvedValue(reply());await click('Check approval');expect(consoleCall).toHaveBeenLastCalledWith('get_subscription_approval',{...checkoutArgs(scope),review_id:reviewId});expect(executionButtons().map(label)).toEqual(['Approve 5 USDC']);
 });
 it('persists requested before a lost execute response, then reloads and checks only the same unknown operation',async()=>{
  storage.set(key,reviewId);const lost=deferred<unknown>();
  vi.mocked(consoleCall).mockImplementation(async name=>name==='execute_subscription_approval'?lost.promise:reply());
  await mount();await click('Approve 5 USDC');expect(storage.get(key+':requested')).toBe('true');
  expect(consoleCall).toHaveBeenLastCalledWith('execute_subscription_approval',{...checkoutArgs(scope),review_id:reviewId});
  await flush(()=>lost.reject(new Error('Response lost')));await flush(()=>renderer!.unmount());
  vi.mocked(consoleCall).mockResolvedValue(reply('unknown'));await mount();expect(executionButtons()).toEqual([]);await click('Check approval');
  expect(writes().map(([name])=>name)).toEqual(['execute_subscription_approval']);expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='get_subscription_approval').every(([,args])=>JSON.stringify(args)===JSON.stringify({...checkoutArgs(scope),review_id:reviewId}))).toBe(true);
  expect(changed).not.toHaveBeenCalled();expect(storage.get(key+':requested')).toBe('true');
 });
 it('keeps pending policy observe-only because policy resolution dispatches the original operation',async()=>{
  storage.set(key,reviewId);storage.set(key+':requested','true');const value=reply('policy_review');value.execution.pending_policy={id:operationId,status:'waiting'};
  vi.mocked(consoleCall).mockResolvedValue(value);await mount();expect(text()).toContain('awaiting policy review');expect(executionButtons()).toEqual([]);await click('Check approval');
  expect(writes()).toEqual([]);expect(storage.get(key+':requested')).toBe('true');
 });
 it('resumes only on an explicit click after authoritative can_resume, using the original review and operation',async()=>{
  storage.set(key,reviewId);storage.set(key+':requested','true');vi.mocked(consoleCall).mockResolvedValue(reply('not_dispatched',true));
  await mount();expect(writes()).toEqual([]);expect(executionButtons().map(label)).toEqual(['Resume approval']);
  vi.mocked(consoleCall).mockResolvedValue(reply('unknown'));await click('Resume approval');
  expect(writes()).toEqual([['execute_subscription_approval',{...checkoutArgs(scope),review_id:reviewId}]]);expect(storage.get(key)).toBe(reviewId);expect(executionButtons()).toEqual([]);expect(changed).toHaveBeenCalledTimes(1);
 });
 it('does not infer resume from expired, unknown or otherwise non-resumable observations',async()=>{
  for(const status of ['not_dispatched','unknown','policy_review','reverted']){
   storage.set(key,reviewId);storage.set(key+':requested','true');const value=reply(status,false);value.review.plan.expires_at=Math.floor(Date.now()/1000)-1;
   vi.mocked(consoleCall).mockResolvedValue(value);await mount();expect(executionButtons()).toEqual([]);await click('Check approval');expect(writes()).toEqual([]);
   await flush(()=>renderer!.unmount());renderer=undefined;vi.clearAllMocks();
  }
 });
 it('requires exact approval evidence for confirmed copy and never collects even after allowance confirmation',async()=>{
  storage.set(key,reviewId);storage.set(key+':requested','true');const value=reply('approval_confirmed');value.execution.tx_hash=hash('f');value.execution.allowance_raw='5000000';
  vi.mocked(consoleCall).mockResolvedValue(value);await mount();expect(text()).not.toContain('Approval confirmed.');
  value.execution.exact_receipt=true;await click('Check approval');expect(text()).toContain('Approval confirmed.');expect(text()).toContain('You approved one payment.');expect(fresh).toHaveBeenCalledOnce();expect(executionButtons()).toEqual([]);
  expect(writes()).toEqual([]);expect(changed).not.toHaveBeenCalled();
 });
 it('fresh-terms navigation does not prepare, execute or collect implicitly',async()=>{
  await mount();await click('Not now');expect(fresh).toHaveBeenCalledTimes(1);expect(consoleCall).not.toHaveBeenCalled();
 });
});

// An installed subscription package older than its publisher's current version. Orbit's sentence, and a Reinstall
// that installs the package Orbit names and prepares again; never a "Try again" that can't help.
describe('a subscription package that needs reinstalling (#347)',()=>{
 const WORDS='The subscription package on this wallet is older than the version its publisher offers now. Nothing was charged. Reinstalling the package brings in the current version.';
 const stale=(data:Record<string,unknown>)=>Object.assign(new Error(WORDS),{status:400,body:{error:WORDS,data:{code:'package_reinstall_required',retry:false,message:WORDS,...data}}});
 it('shows Orbit’s sentence; Reinstall installs the named package, then prepares the approval again',async()=>{
  let n=0;
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{
   if(name==='prepare_subscription_approval'){if(++n===1)throw stale({package_id:'dialectic/basic-ops-subscribe'});return reply();}
   if(name==='install_package')return {installed:true};
   throw new Error('Unexpected '+name);
  });
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(text()).toContain(WORDS);expect(text()).not.toContain('didn’t go through');
  expect(buttons().some(b=>label(b)==='Try again')).toBe(false);
  await click('Reinstall');await flush();
  expect(vi.mocked(consoleCall).mock.calls.find(([name])=>name==='install_package')?.[1]).toEqual({safe:'safe-a',package_id:'dialectic/basic-ops-subscribe'});
  expect(n).toBe(2);
  expect(text()).not.toContain(WORDS);
 });
 it('without a package named, shows the sentence and no button that can’t help',async()=>{
  vi.mocked(consoleCall).mockRejectedValue(stale({}));
  await flush(()=>{renderer=create(<SubscriptionApprovalPanel autoPrepare scope={scope} checkoutId={checkoutId} payment={payment} tier="basic" onChanged={changed} onFreshTerms={fresh}/>);});
  expect(text()).toContain(WORDS);
  expect(buttons().some(b=>['Try again','Reinstall'].includes(label(b)))).toBe(false);
 });
});
