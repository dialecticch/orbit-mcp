import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {SetupProtection} from './SetupFunding';
import type {LiveSetupContext,GuardianFundingPlan,SetupProtectionTransport} from './setupIntegration';
import type {OnboardingStatus} from '../api';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
import {consoleCall} from '../api';
let view:ReactTestRenderer;
const data=new Map<string,string>();
beforeEach(()=>{data.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>data.get(k)??null,setItem:(k:string,v:string)=>data.set(k,v),removeItem:(k:string)=>data.delete(k)});});
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.clearAllMocks();});
const scope={safe:'eth-safe',chain:'mainnet',chainId:1,address:'0x'+'1'.repeat(40)};
const context={chain:'mainnet',chainId:1,destination:scope};
const plan={scope,revision:'r1',available:true,lastEnable:'none',route:'operator_native',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'1000000000000000',operatorBalanceBaseUnits:'5000000000000000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
function live(status:string,recheck=vi.fn()){return {status:{protection:{ready:false,status,chain:'mainnet'}} as unknown as OnboardingStatus,recheck} as unknown as LiveSetupContext;}
const buttons=()=>view.root.findAllByType('button').map(b=>b.children.join(''));
const text=()=>JSON.stringify(view.toJSON());

// An added network whose guardian is unfunded gets the same plan and one click as onboarding's protection step. The click
// funds the guardian from the agent wallet and extends the running watchdog (enable_guardian_protection
// → prepare_watchdog); nothing is started twice.
it('an unfunded guardian on an added network is one Enable click away',async()=>{
 const enable=vi.fn(async()=>{});const recheck=vi.fn();
 const transport:SetupProtectionTransport={plan:vi.fn(async()=>plan),enable,resend:vi.fn()};
 await act(async()=>{view=create(<SetupProtection context={context} live={live('needs_funding',recheck)} protection={transport} navigate={()=>{}}/>);});
 expect(text()).toContain('will be sent from your agent’s wallet.');
 expect(text()).not.toContain('Give it a minute');
 expect(buttons()).toContain('Approve and turn on protection');
 await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.includes('Approve and turn on protection'))!.props.onClick();});
 expect(enable).toHaveBeenCalledWith(context,plan);
 expect(recheck).toHaveBeenCalled();
});
it('a funded guardian whose watchdog does not watch this network yet is extended with one click',async()=>{
 const enable=vi.fn(async()=>{});
 const funded={...plan,route:'already_funded' as const,amountBaseUnits:'0'};
 await act(async()=>{view=create(<SetupProtection context={context} live={live('needs_watchdog')} protection={{resend:vi.fn(),plan:async()=>funded,enable}} navigate={()=>{}}/>);});
 expect(text()).toContain('It already has enough.');
 await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.includes('Turn on protection'))!.props.onClick();});
 expect(enable).toHaveBeenCalledOnce();
});
it('a failed Enable never shows the technical reason and reconciles before offering it again',async()=>{
 const refused={...plan,lastEnable:'refused' as const};
 const enable=vi.fn(async()=>{throw new Error('RPC -32000 insufficient funds for gas * price + value');});
 await act(async()=>{view=create(<SetupProtection context={context} live={live('needs_funding')} protection={{resend:vi.fn(),plan:async()=>refused,enable}} navigate={()=>{}}/>);});
 // A lost or refused request is reconciled first: the plan says refused.
 await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.includes('Approve and turn on protection'))!.props.onClick();});
 expect(text()).not.toContain('-32000');
 expect(text()).toContain('still being confirmed');
});

// One shared double-Enable guard. Without a durable pending marker a lost response could not be reconciled after a reload,
// so neither protection step sends when the marker cannot be saved.
it('never sends an Enable whose pending marker cannot be saved',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{throw new Error('storage blocked');},removeItem:()=>{}});
 const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupProtection context={context} live={live('needs_funding')} protection={{resend:vi.fn(),plan:async()=>plan,enable}} navigate={()=>{}}/>);});
 await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.includes('Approve and turn on protection'))!.props.onClick();});
 expect(enable).not.toHaveBeenCalled();
 expect(text()).toContain('That step did not complete. Nothing was sent twice.');
 expect(text()).not.toContain('storage blocked');
});

// The settings-only add-network page runs the plan that pays the guardian and turns protection on
// by itself, like the setup page, instead of waiting for a click Orbit would refuse.
it('runs the spending plan that pays the guardian, then turns protection on by itself',async()=>{
 let n=0;
 const read=vi.fn(async()=>++n===1?{...plan,already_approved_by:'spending_plan'} as GuardianFundingPlan:{...plan,revision:'r2',route:'already_funded',already_approved_by:'nothing_to_send'} as GuardianFundingPlan);
 const enable=vi.fn(async()=>({}));
 await act(async()=>{view=create(<SetupProtection context={context} live={live('needs_funding')} protection={{plan:read,enable} as unknown as SetupProtectionTransport} navigate={()=>{}}/>);});
 for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});
 expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='run_funding_plan')).toHaveLength(1);
 expect(enable).toHaveBeenCalledOnce();
 expect(buttons()).not.toContain('Approve and turn on protection');
});

// After protection was turned on, a watchdog that hasn't reported yet reads as finishing, not its own card.
it('keeps the finishing list while a confirmed protection waits for its first report',async()=>{
 const confirmed={...plan,route:'already_funded' as const,lastEnable:'confirmed' as const};
 await act(async()=>{view=create(<SetupProtection context={context} live={live('watchdog_unverified')} protection={{resend:vi.fn(),plan:async()=>confirmed,enable:vi.fn(async()=>{})}} navigate={()=>{}}/>);});
 expect(text()).not.toContain('hasn’t reported yet');
});
