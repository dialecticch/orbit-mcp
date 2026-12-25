import {act,create,type ReactTestInstance,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupReview,UNCHECKED_AGAIN,UNCHECKED_TITLE,UNCHECKED_AGAIN_MS,UNCHECKED_OVER,WAITS_APPROVAL,WAITS_PACKAGES} from './SetupReview';
import {NAMED_WAIT_MS} from './QuietChecking';
import type {LiveSetupContext,ScopedSetupTransport} from './setupIntegration';
import {consoleCallRaw} from '../api';
// Orbit couldn't check the setup before asking for approval: the page tries again by itself a few times, and Check again
// works at once.
vi.mock('wagmi',()=>({useSignMessage:()=>({signMessageAsync:vi.fn()}),useAccount:()=>({isConnected:true,address:undefined}),useConfig:()=>({}),useSwitchChain:()=>({switchChainAsync:vi.fn()}),useSignTypedData:()=>({signTypedDataAsync:vi.fn()}),useSendTransaction:()=>({sendTransactionAsync:vi.fn()})}));
vi.mock('@rainbow-me/rainbowkit',()=>({useConnectModal:()=>({openConnectModal:vi.fn()})}));
vi.mock('../api',async original=>({...(await original<object>()),consoleCallRaw:vi.fn()}));
const address='0x'+'1'.repeat(40),destination={safe:'base-safe',chain:'base',chainId:8453,address};
const transport={recoverBatch:vi.fn(async()=>null)} as unknown as ScopedSetupTransport;
const readiness={chain:'base',machine:'base-safe',safe_address:address,credential_saved:true,can_generate:true,packages_ready:true,mandate:{required:false},module_wait:{chosen_seconds:120,question:'q',options_seconds:[120]}};
let view:ReactTestRenderer|undefined,live:Record<string,unknown>,answer:{code:string;retry?:boolean;simulation?:object;reason?:string};
const draw=async(extra:Record<string,unknown>={})=>{live={...live,...extra};await act(async()=>{const el=<SetupReview context={{chain:'base',chainId:8453,destination}} identity={null} live={live as unknown as LiveSetupContext} transport={transport} onIdentity={vi.fn()} onVerified={vi.fn()}/>;if(view)view.update(el);else view=create(el);});await flush();};
const flush=async()=>{for(let i=0;i<12;i++)await act(async()=>{await Promise.resolve();});};
const wait=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await flush();};
const words=()=>JSON.stringify(view!.toJSON());
const button=(l:string):ReactTestInstance|undefined=>view!.root.findAllByType('button').find(b=>b.children.join('')===l);
const auto=()=>vi.mocked(live.runAuto as ()=>void).mock.calls.length;
const pressed=()=>vi.mocked(live.run as ()=>void).mock.calls.length;
const asked=()=>vi.mocked(consoleCallRaw).mock.calls.filter(c=>c[0]==='generate_onboarding_batch').length;
beforeEach(()=>{vi.useFakeTimers();vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});answer={code:'module_creation_unverified',retry:true};
 vi.mocked(consoleCallRaw).mockReset().mockImplementation((async()=>{throw Object.assign(new Error('x'),{status:400,data:answer});}) as never);
 live={readiness,canRun:true,running:false,awaitingConfirmation:false,runError:null,registrationUnknown:false,run:vi.fn(),runAuto:vi.fn(),recheck:vi.fn(),checkRequestStatus:vi.fn(),backToPackages:vi.fn()};});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});

it('goes on by itself with longer waits up to a fixed number, and Check again is there from the start',async()=>{
 await draw();expect(asked()).toBe(1);
 for(let i=0;i<UNCHECKED_AGAIN_MS.length;i++){
  expect(words()).toContain(UNCHECKED_AGAIN);expect(button('Check again')).toBeTruthy();expect(words()).toContain(UNCHECKED_TITLE);expect(words()).not.toContain('Preparing your setup');
  await wait(UNCHECKED_AGAIN_MS[i]-1_000);expect(asked()).toBe(i+1);
  await wait(1_000);expect(asked()).toBe(i+2);
 }
 expect(words()).toContain(UNCHECKED_OVER);expect(words()).not.toContain('is trying again');expect(words()).not.toContain('few minutes');
 const most=1+UNCHECKED_AGAIN_MS.length;await wait(600_000);expect(asked()).toBe(most);
 // The press works at once and brings a fresh set of tries.
 await act(async()=>{button('Check again')!.props.onClick();});await flush();
 expect(asked()).toBe(most+1);expect(words()).toContain(UNCHECKED_AGAIN);
 await wait(UNCHECKED_AGAIN_MS[0]);expect(asked()).toBe(most+2);
 // Only preparing was repeated: no setup run was started.
 expect(auto()).toBe(0);expect(pressed()).toBe(0);
});
it('a check that works on the next try moves on without a press',async()=>{
 await draw();expect(words()).toContain(UNCHECKED_AGAIN);
 answer={code:'packages_installing'};await wait(UNCHECKED_AGAIN_MS[0]);
 expect(words()).not.toContain('couldn’t check');expect(words()).toContain('Preparing your setup.');
});
it('without Orbit’s hint it asks for the press, and never says that it is trying',async()=>{
 answer={code:'module_creation_unverified'};await draw();
 expect(words()).toContain(UNCHECKED_OVER);expect(words()).not.toContain('is trying again');
 await wait(600_000);expect(asked()).toBe(1);
 await act(async()=>{button('Check again')!.props.onClick();});await flush();expect(asked()).toBe(2);
});
it('bridge lanes Orbit couldn’t check are handled the same way, with and without the hint',async()=>{
 answer={code:'bridge_lanes_unverified',retry:true};await draw();expect(words()).toContain(UNCHECKED_AGAIN);
 await wait(UNCHECKED_AGAIN_MS[0]);expect(asked()).toBe(2);
 answer={code:'bridge_lanes_unverified'};await wait(UNCHECKED_AGAIN_MS[1]);expect(asked()).toBe(3);
 expect(words()).toContain(UNCHECKED_OVER);await wait(600_000);expect(asked()).toBe(3);
});
it.each([{simulation:{ok:false}},{reason:'simulation_behind_network'}])('a simulation that doesn’t start uses up only its own tries (%o)',async why=>{
 const slow={code:'module_creation_unverified',retry:true,...why},cut={code:'module_creation_unverified',retry:true};
 answer=slow;await draw();for(const ms of UNCHECKED_AGAIN_MS.slice(0,-1))await wait(ms);
 // Its last try meets a cut read: that starts with its own first wait and its own full set.
 answer=cut;await wait(UNCHECKED_AGAIN_MS[UNCHECKED_AGAIN_MS.length-1]);let n=1+UNCHECKED_AGAIN_MS.length;expect(asked()).toBe(n);
 for(const ms of UNCHECKED_AGAIN_MS){expect(words()).toContain(UNCHECKED_AGAIN);await wait(ms);expect(asked()).toBe(++n);}
 expect(words()).toContain(UNCHECKED_OVER);
 // Both sets are used: taking turns never goes on for ever.
 await wait(600_000);expect(asked()).toBe(n);
 answer=slow;await draw({stopped:false});expect(asked()).toBe(n);
});
it('a stopped setup is not tried again',async()=>{
 await draw();await draw({stopped:true});const n=asked();await wait(600_000);
 expect(asked()).toBe(n);expect(words()).not.toContain(UNCHECKED_AGAIN);
});
it('the preparing list names what it waits for after a minute',async()=>{
 vi.mocked(consoleCallRaw).mockReset().mockImplementation((()=>new Promise(()=>{})) as never);
 await draw();await wait(NAMED_WAIT_MS-1);expect(words()).not.toContain(WAITS_APPROVAL);
 await wait(1);expect(words()).toContain(WAITS_APPROVAL);
 await draw({readiness:{...readiness,can_generate:false,packages_ready:false},running:true});expect(words()).not.toContain(WAITS_APPROVAL);
 await wait(NAMED_WAIT_MS);expect(words()).toContain(WAITS_PACKAGES);
});
