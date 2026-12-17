import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// Adding a network: Orbit can hold the Enable request while the watchdog runs but doesn't answer (seen in a real browser). The
// page stops waiting after a minute, sends nothing twice, and Check again on the card can be pressed.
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
const ready={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const checkAgain=()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Check again');
it('an Enable request Orbit never answers sends once, and Check again on the card can be pressed',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 const store=new Map<string,string>();
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});
 const plan=vi.fn(async()=>ready);
 const enable=vi.fn(()=>new Promise<never>(()=>{}));
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan,enable} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await step(10);
 expect(enable).toHaveBeenCalledTimes(1);
 for(let t=0;t<Math.max(FINISHING_LONG_MS,60_000)+PROTECTION_RECHECK_MS*3;t+=PROTECTION_RECHECK_MS)await step(PROTECTION_RECHECK_MS);
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
 expect(checkAgain()).toBeDefined();
 expect(checkAgain()!.props.disabled).toBeFalsy();
 expect(enable).toHaveBeenCalledTimes(1);
});
