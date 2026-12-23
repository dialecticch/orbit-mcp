import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupProtection,FINISHING_LONG_MS,PROTECTION_RECHECK_MS,START_FAILED_TITLE} from './SetupFunding';
import type {LiveSetupContext,GuardianFundingPlan,SetupProtectionTransport} from './setupIntegration';
import type {OnboardingStatus} from '../api';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
// Adding a network: once protection was turned on, "turned on, not reported yet" is the same bounded wait as setup's
// ("Finishing your setup.", re-checks every few seconds), even when the request itself came back unconfirmed. Only after
// that limit does the protection card with Check again show. A watchdog that didn't start is an error at once.
let view:ReactTestRenderer;
const data=new Map<string,string>();
beforeEach(()=>{data.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>data.get(k)??null,setItem:(k:string,v:string)=>void data.set(k,v),removeItem:(k:string)=>void data.delete(k)});
 vi.useFakeTimers({toFake:['setInterval','clearInterval','setTimeout','clearTimeout','Date']});});
afterEach(async()=>{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();vi.clearAllMocks();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const context={chain:'base',chainId:8453,destination:scope};
const funded={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
const live=(recheck=vi.fn())=>({status:{protection:{ready:false,status:'watchdog_unverified',chain:'base'}} as unknown as OnboardingStatus,recheck}) as unknown as LiveSetupContext;
const flush=async()=>{for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});};
const mount=async(protection:SetupProtectionTransport,recheck=vi.fn())=>{
 await act(async()=>{view=create(<SetupProtection context={context} live={live(recheck)} protection={protection} navigate={()=>{}}/>);});
 await flush();
};
const text=()=>JSON.stringify(view.toJSON());
const buttons=()=>view.root.findAllByType('button').map(b=>b.children.join(''));
const pastLimit=async()=>{await act(async()=>{vi.advanceTimersByTime(FINISHING_LONG_MS+1);});await flush();};

it('after protection was turned on, an unverified watchdog waits on Finishing, then shows the card with Check again',async()=>{
 const confirmed={...funded,available:false,lastEnable:'confirmed'} as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});const recheck=vi.fn();
 await mount({resend:vi.fn(),plan:vi.fn(async()=>confirmed),enable},recheck);
 expect(text()).toContain('Finishing your setup.');
 expect(text()).not.toContain('hasn’t reported yet');
 // It checks again by itself while it waits.
 const before=recheck.mock.calls.length;
 await act(async()=>{vi.advanceTimersByTime(PROTECTION_RECHECK_MS*2);});await flush();
 expect(recheck.mock.calls.length).toBeGreaterThan(before);
 await pastLimit();
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 expect(text()).not.toContain('That step did not complete');
 expect(enable).not.toHaveBeenCalled();
});

it('an unconfirmed answer to this page’s request is the same wait, not an error, until the limit',async()=>{
 const enable=vi.fn(async()=>{throw new Error('Protection request outcome is unverified.');});
 await mount({resend:vi.fn(),plan:vi.fn(async()=>funded),enable});
 expect(enable).toHaveBeenCalledOnce();
 expect(text()).toContain('Finishing your setup.');
 expect(text()).not.toContain('That step did not complete');
 await pastLimit();
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 expect(text()).not.toContain('That step did not complete');
 // Sent once only: the wait never asks again by itself.
 expect(enable).toHaveBeenCalledOnce();
});

it('a watchdog that didn’t start is an error right away, never the wait',async()=>{
 const failed={...funded,available:false,lastEnable:'confirmed',watchdog_start_failed:true} as GuardianFundingPlan;
 await mount({resend:vi.fn(),plan:vi.fn(async()=>failed),enable:vi.fn(async()=>{}),startAgain:vi.fn(async()=>{})} as SetupProtectionTransport);
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain(START_FAILED_TITLE);
 expect(buttons()).toContain('Try again');
});

it('a busy plan read during the wait keeps Finishing until the limit, then the card with Check again',async()=>{
 const confirmed={...funded,available:false,lastEnable:'confirmed'} as GuardianFundingPlan;
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return confirmed;});
 await mount({resend:vi.fn(),plan,enable:vi.fn(async()=>{})});
 expect(text()).toContain('Finishing your setup.');
 // Orbit answers "busy" while it waits on the watchdog: every re-read fails, the wait holds.
 busy=true;
 for(let i=0;i<10;i++){await act(async()=>{vi.advanceTimersByTime(PROTECTION_RECHECK_MS);});await flush();
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('hasn’t reported yet');}
 expect(plan.mock.calls.length).toBeGreaterThan(5);
 await pastLimit();
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 // A later failed read does not bring Finishing back.
 await act(async()=>{vi.advanceTimersByTime(60_000);});await flush();
 expect(text()).not.toContain('Finishing your setup.');
});
