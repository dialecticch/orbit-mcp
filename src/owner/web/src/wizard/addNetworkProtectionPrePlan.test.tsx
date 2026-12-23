import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupProtection,FINISHING_LONG_MS} from './SetupFunding';
import type {LiveSetupContext,GuardianFundingPlan,SetupProtectionTransport} from './setupIntegration';
import type {OnboardingStatus} from '../api';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
// Adding a network, protection only (the config-only screen): before Orbit answers the first plan read, the screen
// must not show the protection card. It holds "Finishing your setup." (no Enable is sent without a plan), still within
// the FINISHING_LONG_MS limit; once the read answers, the plan decides as before.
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
const deferred=()=>{let resolve!:(p:GuardianFundingPlan)=>void;const promise=new Promise<GuardianFundingPlan>(r=>{resolve=r;});return {promise,resolve};};
it('before the first plan read answers, the config-only screen holds Finishing instead of the card',async()=>{
 const first=deferred();const enable=vi.fn(async()=>{});
 const plan=vi.fn(()=>first.promise);
 await mount({resend:vi.fn(),plan,enable});
 expect(text()).toContain('Finishing your setup.');
 expect(text()).not.toContain('hasn’t reported yet');
 expect(enable).not.toHaveBeenCalled();
 // The read answers with a setup-funded guardian: still the same wait.
 await act(async()=>{first.resolve({...funded,available:false,already_approved_by:'setup_approval'} as GuardianFundingPlan);});await flush();
 expect(text()).toContain('Finishing your setup.');
 expect(enable).not.toHaveBeenCalled();
});
it('a first plan read that never answers still gives way to the card with Check again at the limit',async()=>{
 const enable=vi.fn(async()=>{});
 await mount({resend:vi.fn(),plan:vi.fn(()=>new Promise<GuardianFundingPlan>(()=>{})),enable});
 expect(text()).toContain('Finishing your setup.');
 await pastLimit();
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
 expect(enable).not.toHaveBeenCalled();
});
