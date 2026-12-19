import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// A later visit to a short protection wallet, on a fresh page load. Which card shows depends on the last enable:
// confirmed is the fees card, refused is "Turn on protection." with the plan's figures. Neither sends by itself:
// a refused request is never retried by itself (refusedEnable), and a confirmed one holds the automatic step.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,PROTECTION_RECHECK_MS,resetFinishingWaits}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
const store=new Map<string,string>();
beforeEach(()=>{store.clear();vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;resetFinishingWaits();vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const base={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const mount=async(protection:unknown)=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
};


const later=(lastEnable:'refused'|'confirmed')=>({...base,route:'safe_permission',already_approved_by:'setup_permission',
 amountBaseUnits:'250000000000000',estimatedFeeBaseUnits:'20000000000',lastEnable,lastEnableRevision:'r0',
 plain:{amount:'0.00025 ETH',estimatedFee:'0.00002 ETH'}}) as unknown as GuardianFundingPlan;
const shortStatus=async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{ready:false,status:'needs_funding',chain:'base'}}) as never);
};

it('a later visit after a refused enable shows Turn on protection with the plan’s figures and sends nothing',async()=>{
 await shortStatus();
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('refused')),enable});
 for(let i=0;i<4;i++)await step(PROTECTION_RECHECK_MS);
 expect(text()).toContain('Turn on protection.');
 expect(text()).not.toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Finishing your setup.');
 expect(text()).toContain('0.00025 ETH');
 expect(enable).not.toHaveBeenCalled();
});

it('a later visit after a confirmed enable shows the fees card and sends nothing',async()=>{
 await shortStatus();
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>later('confirmed')),enable});
 for(let i=0;i<4;i++)await step(PROTECTION_RECHECK_MS);
 expect(text()).toContain('Your protection wallet needs fees.');
 expect(text()).not.toContain('Turn on protection.');
 expect(text()).not.toContain('Finishing your setup.');
 expect(enable).not.toHaveBeenCalled();
});
