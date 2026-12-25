import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {ProtectionOffCard,PROTECTION_PLAN_FAILED_MS,PROTECTION_PLAN_RECHECK_MS} from './ProtectionTopUp';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
// rc.2 E2E finding 2: a "has enough" plan stayed on screen after fees rose above the protection wallet's balance.
// Settings › Protection never shows a plan past its expiry, reads a "has enough" or unsendable plan again by itself,
// and a plan only the agent wallet can pay goes to setup (PR 194's funding card), never a disabled Approve.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.useRealTimers();vi.clearAllMocks();});
const identity={safe:'base-safe',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:8453};
const now=()=>Math.floor(Date.now()/1000);
const funded=()=>({scope:{chain:'base',safe:identity.safe,chainId:identity.expected_chain_id,address:identity.expected_safe},revision:'r1',available:true,route:'already_funded',already_approved_by:'nothing_to_send',lastEnable:'none',expires_at:now()+300,plain:{amount:'0 ETH',estimatedFee:'0 ETH'}});
const short=()=>({scope:{chain:'base',safe:identity.safe,chainId:identity.expected_chain_id,address:identity.expected_safe},revision:'r2',available:false,route:'operator_recovery',lastEnable:'none',expires_at:now()+300,operatorFunding:{},plain:{amount:'0.00713 ETH',estimatedFee:'0.00001 ETH'}});
const text=()=>JSON.stringify(view.toJSON());
const button=(l:string)=>view.root.findAllByType('button').find(b=>[b.props.children].flat().join('')===l);
const flush=async()=>{await act(async()=>{await Promise.resolve();await Promise.resolve();});};
it('reads a “has enough” plan again by itself and shows the fees it needs now',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall).mockResolvedValueOnce(funded()).mockResolvedValue(short());
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});
 await flush();
 expect(text()).toContain('has enough');
 await act(async()=>{vi.advanceTimersByTime(PROTECTION_PLAN_RECHECK_MS);});
 await flush();
 expect(vi.mocked(consoleCall).mock.calls.map(c=>c[0])).toEqual(['get_protection_plan','get_protection_plan']);
 expect(text()).not.toContain('has enough');
 expect(text()).toContain('0.00713 ETH');
});
it('never shows a plan past its expiry, and reads it again',async()=>{
 vi.useFakeTimers();
 vi.mocked(consoleCall).mockResolvedValueOnce({...funded(),expires_at:now()-1}).mockReturnValue(new Promise(()=>{}));
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});
 await flush();
 expect(text()).not.toContain('has enough');
 expect(text()).toContain('Checking protection');
 await act(async()=>{vi.advanceTimersByTime(1_000);});
 expect(vi.mocked(consoleCall).mock.calls.length).toBe(2);
});
it('a plan the agent wallet must pay goes to setup, never to a disabled Approve',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(short());
 const onSetup=vi.fn();
 await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={onSetup} onChanged={()=>{}}/>);});
 await flush();
 expect(button('Approve and turn on protection')).toBeUndefined();
 await act(async()=>{button('Turn on protection')!.props.onClick();});
 expect(onSetup).toHaveBeenCalled();
});
const card=async()=>{await act(async()=>{view=create(<ProtectionOffCard identity={identity} network="Base" onSetup={()=>{}} onChanged={()=>{}}/>);});await flush();};
const after=async(ms:number)=>{await act(async()=>{vi.advanceTimersByTime(ms);});await flush();};
const names=()=>vi.mocked(consoleCall).mock.calls.map(c=>c[0]);
it.each([['refused',()=>Promise.reject(new Error('x'))],['unreadable',()=>Promise.resolve({})]] as const)('a %s read is read again by itself until the plan is there, and only read',async(_w,bad)=>{
 vi.useFakeTimers();vi.mocked(consoleCall).mockImplementation(bad as never);await card();
 for(let i=2;i<=4;i++){
  expect(button('Turn on protection')).toBeTruthy();await after(PROTECTION_PLAN_FAILED_MS-1);expect(names()).toHaveLength(i-1);await after(1);expect(names()).toHaveLength(i);
 }
 vi.mocked(consoleCall).mockImplementation((async()=>funded()) as never);await after(PROTECTION_PLAN_FAILED_MS);
 expect(text()).toContain('has enough');await after(60_000);
 // No top-up and no start, however often it is read.
 expect(new Set(names())).toEqual(new Set(['get_protection_plan']));
});
it('keeps the button while it reads again, and never reads twice at once',async()=>{
 vi.useFakeTimers();vi.mocked(consoleCall).mockRejectedValueOnce(new Error('x')).mockReturnValue(new Promise(()=>{}));await card();
 await after(PROTECTION_PLAN_FAILED_MS);expect(names()).toHaveLength(2);expect(button('Turn on protection')).toBeTruthy();
 await after(PROTECTION_PLAN_FAILED_MS*10);expect(names()).toHaveLength(2);
});
it('an approval in progress after such a read isn’t disturbed: nothing is read again and nothing is sent twice',async()=>{
 vi.useFakeTimers();const plan={scope:funded().scope,revision:'r3',available:true,route:'operator_native',lastEnable:'none',expires_at:now()+300,plain:{amount:'0.001 ETH',estimatedFee:'0.00001 ETH'}};
 let plans=0;vi.mocked(consoleCall).mockImplementation(((name:string)=>name==='get_protection_plan'?(plans++?Promise.resolve(plan):Promise.reject(new Error('x'))):new Promise(()=>{})) as never);
 await card();await after(PROTECTION_PLAN_FAILED_MS);const approve=button('Approve and turn on protection')!;expect(approve).toBeTruthy();
 await act(async()=>{approve.props.onClick();});await flush();const before=names();await after(60_000);
 expect(names()).toEqual(before);expect(names().filter(n=>n==='enable_guardian_protection')).toHaveLength(1);expect(button('Turning on protection…')).toBeTruthy();
});
