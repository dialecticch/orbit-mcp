import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// Adding a network whose guardian the setup approval funds (no enable of its own, lastEnable none): the page above can
// mount this screen again while Orbit answers every plan read with "busy" (seen in a real browser, about 6 s after the
// remount). The new mount must keep "Finishing your setup." until the limit, not flash the protection card.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,FINISHING_LONG_MS,PROTECTION_RECHECK_MS,resetFinishingWaits}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const bySetup={scope,revision:'r1',available:false,lastEnable:'none',route:'already_funded',already_approved_by:'setup_approval',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
it('a new mount during a by-setup wait with a busy read keeps Finishing until the limit',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 let busy=false;
 const plan=vi.fn(async()=>{if(busy)throw new Error('Another protection operation is running; check its saved status');return bySetup;});
 const enable=vi.fn();
 const page=()=><SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'9'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan,enable} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>;
 await act(async()=>{view=create(page());});
 await step(10);
 expect(text()).toContain('Finishing your setup.');
 busy=true;
 await act(async()=>view!.unmount());
 await act(async()=>{view=create(page());});
 for(let i=0;i<10;i++){await step(PROTECTION_RECHECK_MS);
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('hasn’t reported yet');}
 expect(enable).not.toHaveBeenCalled();
 await step(FINISHING_LONG_MS);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(buttons()).toContain('Check again');
});
