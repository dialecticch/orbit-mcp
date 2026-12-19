import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// The reload twin of addNetworkRemountBusyRead: a real reload starts the JavaScript again, so every module-level store is
// empty (vi.resetModules) while sessionStorage survives. The 10-minute "Finishing your setup." should keep counting from
// the first Finishing across a reload. Today the wait's start lives in a module Map, so a reload restarts it (issue 321).
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{ready:false,status:'watchdog_unverified',chain:'base'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
type Page=typeof import('./SetupFunding');
let view:ReactTestRenderer|undefined;
const store=new Map<string,string>();
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;store.clear();vi.unstubAllGlobals();vi.useRealTimers();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const bySetup={scope,revision:'r1',available:false,lastEnable:'none',route:'already_funded',already_approved_by:'setup_approval',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const step=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);for(let j=0;j<8;j++)await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
/** A fresh page load: new module instances (empty module stores), same sessionStorage. */
const freshPage=async():Promise<Page>=>{vi.resetModules();return await import('./SetupFunding');};
// Should fail today (issue 321). Marked as failing until the wait's start survives a reload.
it.fails('a reload 9 min into a by-setup Finishing wait shows the card at the 10-minute limit, not a new 10-minute wait (fails today: issue 321)',async()=>{
 vi.useFakeTimers({toFake:['setTimeout','clearTimeout','setInterval','clearInterval','Date']});
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>{store.set(k,v);},removeItem:(k:string)=>{store.delete(k);}});
 const plan=vi.fn(async()=>bySetup);
 const enable=vi.fn();
 const mount=async(p:Page)=>{await act(async()=>{view=create(<p.SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'9'.repeat(64)}} live={{recheck:vi.fn()} as unknown as LiveSetupContext} protection={{plan,enable} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});await step(10);};
 const first=await freshPage();
 await mount(first);
 expect(text()).toContain('Finishing your setup.');
 await step(9*60_000);
 expect(text()).toContain('Finishing your setup.');
 await act(async()=>view!.unmount());
 const reloaded=await freshPage();
 await mount(reloaded);
 await step(2*60_000);
 expect(enable).not.toHaveBeenCalled();
 expect(text()).toContain('Protection is running but hasn’t reported yet.');
});
