// Setup keeps going through a passing connection fault: a limits signature Orbit couldn't check just now is sent again
// (never asked of the wallet again), and preparation that lost its connection runs again by itself, then says so plainly.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,onTestFinished,vi} from 'vitest';
import {SetupReview,LIMITS_RESEND_MS,LIMITS_RESEND_TRIES,PREP_RETRY_MS,PREP_TRIES} from './SetupReview';
import {PREPARATION_COPY,PREPARATION_NETWORK,preparationRetryable,type SetupReport} from './envelope';
import {approve,consoleCallRaw,getPending,getProposal,type Proposal} from '../api';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';
const wallet=vi.hoisted(()=>({sign:vi.fn()}));
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:wallet.sign}),useAccount:()=>({isConnected:true}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSwitchChain:()=>({switchChainAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({ConnectButton:()=>null,useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(),consoleCallRaw:vi.fn(),getPending:vi.fn(),getProposal:vi.fn(),approve:vi.fn()}));

const address='0x'+'2'.repeat(40);
let view:ReactTestRenderer|undefined;
beforeEach(()=>{
 const m=new Map<string,string>();
 const store={getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>{m.set(k,v);},removeItem:(k:string)=>{m.delete(k);}};
 vi.stubGlobal('sessionStorage',store);vi.stubGlobal('localStorage',store);
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.resetAllMocks();vi.useRealTimers();});
const flush=()=>act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
const words=():string=>{const walk=(n:unknown):string=>typeof n==='string'?n:Array.isArray(n)?n.map(walk).join(''):n&&typeof n==='object'?walk((n as {children?:unknown}).children??[]):'';return walk(view!.toJSON());};
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);

describe('a limits signature Orbit could not check just now',()=>{
 const pending={proposals:[{id:'p1',machine:'*global*',status:'pending',origin:'owner_console'}]};
 const proposal={id:'p1',rows:[{label:'Per-action cap',value:'$500.00'}],scope_matches:true,message_to_sign:'m'} as unknown as Proposal;
 const unreadable={approved:false,error:'owners_unreadable',retryable:true,explanation:'Orbit could not read who controls it right now.'};
 const activated={approved:true,outcome:'activated'};
 async function limitsFirst(){
  vi.mocked(consoleCallRaw).mockRejectedValue(Object.assign(new Error('Sign the limits first.'),{body:{data:{code:'limits_cover_new_safe_first',retry:false}}}));
  vi.mocked(getPending).mockResolvedValue(pending as never);
  vi.mocked(getProposal).mockResolvedValue({proposal} as never);
  wallet.sign.mockResolvedValue('0xsig');
  const live={readiness:{chain:'hyperevm',machine:'hyper-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,owner_batch_ready:false,
   mandate:{required:true,drafted:true,pending_proposal:true,answers_needed:false,uncovered:true},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
   canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()} as unknown as LiveSetupContext;
  const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
  const dest={safe:'hyper-safe',chain:'hyperevm',chainId:999,address};
  await act(async()=>{view=create(<SetupReview context={{chain:'hyperevm',chainId:999,destination:dest,source:{safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)}}} identity={null} live={live} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>);});
  for(let i=0;i<4;i++)await flush();
  expect(words()).toContain('Sign your limits first.');
 }
 const sign=async()=>{await act(async()=>{void button('Approve with your wallet')!.props.onClick();});await flush();};
 const wait=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await flush();};

 it('is sent again by itself, without asking the wallet again, and the setup goes on',async()=>{
  vi.useFakeTimers({shouldAdvanceTime:false});
  await limitsFirst();
  vi.mocked(approve).mockResolvedValueOnce(unreadable as never).mockResolvedValueOnce(activated as never);
  const before=vi.mocked(consoleCallRaw).mock.calls.length;
  await sign();
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(1);
  await wait(LIMITS_RESEND_MS);
  expect(wallet.sign).toHaveBeenCalledTimes(1);
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(2);
  expect(vi.mocked(approve).mock.calls.map(c=>c[1])).toEqual(['0xsig','0xsig']);
  // Accepted: Orbit prepares the setup.
  expect(vi.mocked(consoleCallRaw).mock.calls.length).toBeGreaterThan(before);
 });

 it('after a few tries the same signature is kept, and Sign sends it again without the wallet',async()=>{
  vi.useFakeTimers({shouldAdvanceTime:false});
  await limitsFirst();
  vi.mocked(approve).mockResolvedValue(unreadable as never);
  await sign();
  for(let i=0;i<LIMITS_RESEND_TRIES+2;i++)await wait(LIMITS_RESEND_MS);
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(1+LIMITS_RESEND_TRIES);
  expect(words()).toContain('Sign your limits first.');
  vi.mocked(approve).mockReset().mockResolvedValue(activated as never);
  await sign();
  expect(wallet.sign).toHaveBeenCalledTimes(1);
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(1);
  expect(vi.mocked(approve).mock.calls[0][1]).toBe('0xsig');
 });

 it('a refusal that retrying can’t help keeps today’s behaviour: no resend, a fresh signature next time',async()=>{
  vi.useFakeTimers({shouldAdvanceTime:false});
  await limitsFirst();
  vi.mocked(approve).mockResolvedValue({approved:false,error:'owner_signature_invalid'} as never);
  const before=vi.mocked(consoleCallRaw).mock.calls.length;
  await sign();
  for(let i=0;i<3;i++)await wait(LIMITS_RESEND_MS);
  expect(vi.mocked(approve)).toHaveBeenCalledTimes(1);
  expect(words()).toContain('This wallet doesn’t own your Orbit wallet. Switch to the wallet that does, then approve again.');
  expect(vi.mocked(consoleCallRaw).mock.calls.length).toBe(before);
  await sign();
  expect(wallet.sign).toHaveBeenCalledTimes(2);
 });
});

describe('preparation that lost its connection',()=>{
 const base={readiness:{chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:false,packages_ready:false,owner_batch_ready:false,module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}},
  canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()};
 const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
 const destination={safe:'base-safe',chain:'base',chainId:8453,address};
 let live:Record<string,unknown>;
 const render=async(extra:Record<string,unknown>)=>{live={...live,...extra};await act(async()=>{const el=<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>;if(view)view.update(el);else view=create(el);});await flush();};
 const wait=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await flush();};
 const failed={preparationError:PREPARATION_COPY.instructions,preparationRetry:true,running:false};
 // One automatic run: it starts (running, the error cleared), then answers with the fault again.
 const runFails=async()=>{await render({running:true,preparationError:null,preparationRetry:false});await render(failed);};
 const start=async(extra:Record<string,unknown>)=>{
  vi.useFakeTimers({shouldAdvanceTime:false});
  live={...base,run:vi.fn(),runAuto:vi.fn(),...extra};
  await render({});
  onTestFinished(()=>{live={};});
 };

 it('Orbit marks it, and only it, as one to run again',()=>{
  const report=(composed:object,packages:object[]=[])=>({corridor:{composed,packages}}) as unknown as SetupReport;
  expect(preparationRetryable(report({ok:false,retry:true,error:'rpc: error sending request'}))).toBe(true);
  expect(preparationRetryable(report({ok:false,error:'compose unavailable'}))).toBe(false);
  expect(preparationRetryable(report({ok:false,code:'mandate_required',retry:true}))).toBe(false);
  expect(preparationRetryable(report({ok:false,code:'package_source_unreachable',retry:true}))).toBe(false);
  // Bridge settings Orbit couldn't check just now (#64): temporary, so run again; the permanent counterpart is not.
  expect(preparationRetryable(report({ok:false,code:'bridge_lanes_unverified',retry:true}))).toBe(true);
  expect(preparationRetryable(report({ok:false,code:'bridge_lanes_unverified'}))).toBe(false);
  expect(preparationRetryable(report({ok:false,code:'bridge_lanes_not_covered'}))).toBe(false);
  expect(preparationRetryable(report({ok:false,retry:true},[{package_id:'p',ok:false}]))).toBe(false);
  // A run that waited because a step couldn't be read just now (Orbit marks the run retry, with no code).
  const waited=(extra:object)=>({corridor:{packages:[{skipped:true}],composed:{skipped:true}},...extra}) as unknown as SetupReport;
  expect(preparationRetryable(waited({retry:true,stopped_code:null}))).toBe(true);
  expect(preparationRetryable(waited({retry:null,stopped_code:null}))).toBe(false);
  expect(preparationRetryable(waited({retry:true,stopped_code:'setup_stopped'}))).toBe(false);
 });

 it('a run that waited on its connection is run again too, and says so plainly once the tries are used',async()=>{
  const waited={preparationError:null,preparationRetry:true,running:false};
  await start(waited);
  // Mounted with no error, the page's own first install run starts at once; the retries come after it.
  const first=vi.mocked(live.runAuto as ()=>void).mock.calls.length;
  for(let i=0;i<PREP_TRIES;i++){await wait(PREP_RETRY_MS);expect(live.runAuto).toHaveBeenCalledTimes(first+i+1);await render({running:true,preparationRetry:false});await render(waited);}
  await wait(PREP_RETRY_MS*3);
  expect(live.runAuto).toHaveBeenCalledTimes(first+PREP_TRIES);
  expect(words()).toContain(PREPARATION_NETWORK);
  expect(button('Try again')).toBeTruthy();
 });

 it('runs again by itself and goes on once it works',async()=>{
  await start(failed);
  expect(words()).toContain('Preparing your packages…');
  expect(words()).not.toContain('Preparation needs attention');
  await wait(PREP_RETRY_MS);
  expect(live.runAuto).toHaveBeenCalledTimes(1);
  await render({running:true,preparationError:null,preparationRetry:false});
  // It worked: a reviewed setup now waits, and nothing runs again.
  await render({running:false,readiness:{...base.readiness,owner_batch_ready:true}});
  await wait(PREP_RETRY_MS*3);
  expect(live.runAuto).toHaveBeenCalledTimes(1);
  expect(words()).not.toContain(PREPARATION_NETWORK);
 });

 it('after a few tries says so plainly, and Try again runs it again',async()=>{
  await start(failed);
  for(let i=0;i<PREP_TRIES;i++){await wait(PREP_RETRY_MS);expect(live.runAuto).toHaveBeenCalledTimes(i+1);await runFails();}
  await wait(PREP_RETRY_MS*3);
  expect(live.runAuto).toHaveBeenCalledTimes(PREP_TRIES);
  expect(words()).toContain(PREPARATION_NETWORK);
  expect(PREPARATION_NETWORK).toBe('Orbit couldn’t reach the network just now. Nothing was sent.');
  expect(words()).not.toContain('ask your agent');
  const again=button('Try again')!;
  expect(again.props.disabled).toBe(false);
  await act(async()=>{again.props.onClick();});
  expect(live.run).toHaveBeenCalledTimes(1);
  // A fresh set of tries follows a fault after Try again.
  await runFails();
  await wait(PREP_RETRY_MS);
  expect(live.runAuto).toHaveBeenCalledTimes(PREP_TRIES+1);
 });

 it('a stop retrying can’t help keeps today’s words and never runs by itself',async()=>{
  await start({preparationError:PREPARATION_COPY.instructions,preparationRetry:false});
  await wait(PREP_RETRY_MS*3);
  expect(live.runAuto).not.toHaveBeenCalled();
  expect(words()).toContain('Preparation needs attention. Check status or ask your agent for help.');
  expect(button('Prepare')).toBeTruthy();
 });
});
