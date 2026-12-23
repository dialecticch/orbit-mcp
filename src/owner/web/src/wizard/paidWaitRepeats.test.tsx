import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupReview} from './SetupReview';
import {PAID_WAIT_RETRY_MS,PAID_WAIT_WORDS} from './envelope';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';
import {consoleCallRaw} from '../api';
import actual from '../console/fixtures/setup-review18.json';
// The page says that Orbit checks again by itself while paid access is being confirmed. It asked once more and then never again:
// the second answer had the same words, so nothing started the next wait.
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:true,address:undefined}),useConfig:()=>({}),useSwitchChain:()=>({switchChainAsync:vi.fn()}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSendTransaction:()=>({sendTransactionAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...(await original<object>()),consoleCallRaw:vi.fn(),getReviewedBatchStatus:vi.fn(async()=>{throw new Error('later');})}));
const id=actual.body.reviewed_batch;
const destination={safe:id.safe,chain:'base',chainId:id.expected_chain_id,address:id.expected_safe};
const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
const readiness={chain:'base',machine:id.safe,safe_address:id.expected_safe,credential_saved:true,can_generate:true,packages_ready:true,mandate:{required:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}};
const refused=(code:string)=>Object.assign(new Error('x'),{status:400,data:{code,package_id:'dialectic/orbit-basic'}});
let view:ReactTestRenderer|undefined,live:Record<string,unknown>,answer:()=>Promise<unknown>,open=0,most=0;
const onIdentity=vi.fn();
const flush=async()=>{for(let i=0;i<12;i++)await act(async()=>{await Promise.resolve();});};
const wait=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await flush();};
const words=()=>JSON.stringify(view!.toJSON());
const asked=()=>vi.mocked(consoleCallRaw).mock.calls.length;
const draw=async()=>{await act(async()=>{view=create(<SetupReview context={{chain:'base',chainId:id.expected_chain_id,destination}} identity={null} live={live as unknown as LiveSetupContext} transport={transport} onIdentity={onIdentity} onVerified={vi.fn()}/>);});await flush();};
beforeEach(()=>{vi.useFakeTimers();vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});open=0;most=0;onIdentity.mockReset();
 answer=async()=>{throw refused('paid_access_pending');};
 vi.mocked(consoleCallRaw).mockReset().mockImplementation((async()=>{open++;most=Math.max(most,open);try{return await answer();}finally{open--;}}) as never);
 live={readiness,canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()};});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});

it('asks again after every answer; once granted, the setup is prepared exactly once and it is over',async()=>{
 await draw();expect(asked()).toBe(1);expect(words()).toContain(PAID_WAIT_WORDS('Basic'));
 for(let i=2;i<=3;i++){await wait(PAID_WAIT_RETRY_MS-1);expect(asked()).toBe(i-1);await wait(1);expect(asked()).toBe(i);expect(words()).toContain(PAID_WAIT_WORDS('Basic'));}
 answer=async()=>({text:JSON.stringify(actual.body),body:actual.body});await wait(PAID_WAIT_RETRY_MS);
 expect(asked()).toBe(4);expect(onIdentity).toHaveBeenCalledTimes(1);expect(words()).not.toContain('still being confirmed. Orbit checks again');
 await wait(PAID_WAIT_RETRY_MS*5);expect(asked()).toBe(4);expect(onIdentity).toHaveBeenCalledTimes(1);
 expect(live.run).not.toHaveBeenCalled();expect(live.runAuto).not.toHaveBeenCalled();
});
it('never asks twice at once, however slow the answer is',async()=>{
 await draw();let done=(_:unknown)=>{};answer=()=>new Promise((_ok,no)=>{done=no;});
 await wait(PAID_WAIT_RETRY_MS);expect(asked()).toBe(2);await wait(PAID_WAIT_RETRY_MS*5);expect(asked()).toBe(2);
 await act(async()=>{done(refused('paid_access_pending'));});await flush();await wait(PAID_WAIT_RETRY_MS);expect(asked()).toBe(3);expect(most).toBe(1);
});
it('ends when the person leaves it to choose again',async()=>{
 await draw();const again=view!.root.findAllByType('button').find(b=>b.children.join('')==='Choose again without it')!;
 // Choosing again takes this screen away.
 vi.mocked(live.backToPackages as ()=>void).mockImplementation(()=>{view!.unmount();});
 await act(async()=>{again.props.onClick();});view=undefined;const before=asked();await vi.advanceTimersByTimeAsync(PAID_WAIT_RETRY_MS*5);expect(asked()).toBe(before);
});
it('granted, but the packages are still to install: that is what the page says and does next',async()=>{
 await draw();answer=async()=>{throw refused('packages_not_installed');};await wait(PAID_WAIT_RETRY_MS);
 expect(words()).not.toContain('still being confirmed. Orbit checks again');expect(live.runAuto).toHaveBeenCalledTimes(1);
});
