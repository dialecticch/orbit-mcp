import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {OnboardingStatus,ReviewedBatchStatus,SafeSettings,WatchdogSettings} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import type {GuardianFundingPlan,LiveSetupContext} from './setupIntegration';
import type {ProtectionRead} from './setupReads';
// The finishing screen reads the status and protection side by side. When the first healthy check lands between the two
// answers, the status says on and the protection answer still says "not yet": the page has to go on by itself.
const reads=vi.hoisted(()=>({status:null as unknown,review:null as unknown,protection:null as unknown,protectionReads:0}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(async()=>reads.review),consoleCall:vi.fn(async()=>({}))}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>reads.status)}));
vi.mock('./setupReads',async original=>({...await original<typeof import('./setupReads')>(),
 readSafeFunding:vi.fn(async(s:SafeScope)=>({scope:s,block:10,available:true,balances:[{raw:'5'}],feeds:[]})),
 readProtection:vi.fn(async()=>{reads.protectionReads++;return reads.protection;}),guardianPlanMatches:()=>true}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
const {SetupFunding,resetFinishingWaits}=await import('./SetupFunding');

const address=(n:string)=>'0x'+n.repeat(40),hash='0x'+'a'.repeat(64);
const scope:SafeScope={safe:'base-test',chain:'base',chainId:8453,address:address('1')};
const identity={safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,safe_tx_hash:hash};
const status=(protection:string)=>({safe:scope.safe,quick_setup:{},recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{machine:scope.safe,chain:scope.chain,safe_address:scope.address,local_root_active:true},
 protection:{ready:protection==='healthy',status:protection,reason:'read',chain:scope.chain,guardian:{address:address('3'),balance_base_units:'20',floor_base_units:'10'}}}) as unknown as OnboardingStatus;
const review=()=>({safe:scope.safe,safe_address:scope.address,module:address('4'),chain:scope.chain,chain_id:scope.chainId,safe_tx_hash:hash,reviewed_nonce:1,reviewed_root:hash,execution_status:'confirmed',execution:{transaction_hash:hash,block_number:10,block_hash:hash},execution_postconditions_met:true,postconditions:{root_matches:true,module_enabled:true,operator_active:true},local_root_active:true,next:'Verified'}) as unknown as ReviewedBatchStatus;
const protection=(healthy:boolean):ProtectionRead=>({settings:{machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:address('4'),onchain:{guardian:{address:address('3'),native_balance_wei:{status:'observed',value:'20'}}}} as SafeSettings,
 watchdog:{identity,scope:{chain_id:scope.chainId,safe:scope.address,module:address('4'),guardian:address('3')},configured:true,scope_configured:true,application:'applied',process:'live',healthy,cycle:{healthy},covered_safes:healthy?[{name:scope.safe,chain:scope.chain,safe:scope.address,module:address('4')}]:[]} as unknown as WatchdogSettings});
const enough={scope,revision:hash,available:true,lastEnable:'confirmed',route:'already_funded',already_approved_by:null,guardianAddress:address('3'),nativeSymbol:'ETH',amountBaseUnits:'0'} as unknown as GuardianFundingPlan;
let view:ReactTestRenderer|undefined;const enable=vi.fn();
const settle=async()=>{for(let j=0;j<10;j++)await act(async()=>{await Promise.resolve();});};
const pass=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});await settle();};
const text=()=>JSON.stringify(view!.toJSON());
const button=(name:string)=>view!.root.findAll(n=>n.type==='button'&&n.children.length===1&&n.children[0]===name);
const open=async()=>{
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={identity} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:vi.fn(async()=>enough) as unknown as ()=>Promise<GuardianFundingPlan>,enable}} token="t" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await settle();
};
beforeEach(()=>{
 vi.useFakeTimers();resetFinishingWaits();reads.protectionReads=0;reads.review=review();enable.mockReset();
 const kept=new Map<string,string>();
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>kept.get(k)??null,setItem:(k:string,v:string)=>{kept.set(k,v);},removeItem:(k:string)=>{kept.delete(k);}});
 vi.stubGlobal('document',{hidden:false,addEventListener:()=>{},removeEventListener:()=>{}});
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});

it('goes on to ready by itself when protection comes on between the two answers',async()=>{
 reads.status=status('healthy');reads.protection=protection(false);
 await open();
 expect(text()).toContain('Finishing your setup.');expect(button('Turn on protection')).toHaveLength(0);
 await pass(4_100);
 expect(text()).toContain('Finishing your setup.');expect(reads.protectionReads).toBe(2);
 reads.protection=protection(true);
 await pass(4_100);
 expect(text()).toContain('Your Orbit is ready.');
 expect(enable).not.toHaveBeenCalled();
 // Nothing is asked for once it is ready.
 const n=reads.protectionReads;await pass(20_000);expect(reads.protectionReads).toBe(n);
});
it('brings the card with Check again back after about a minute, and stops asking by itself',async()=>{
 reads.status=status('healthy');reads.protection=protection(false);
 await open();await pass(50_000);
 expect(text()).toContain('Finishing your setup.');
 await pass(45_000);
 expect(text()).not.toContain('Finishing your setup.');expect(button('Check again')).toHaveLength(1);
 const n=reads.protectionReads;await pass(30_000);expect(reads.protectionReads).toBe(n);
 // The person's own check still goes on to ready.
 reads.protection=protection(true);
 await act(async()=>{button('Check again')[0].props.onClick();});await settle();
 expect(text()).toContain('Your Orbit is ready.');
});
it('a press on Turn on protection in that state asks Orbit once, however often it is pressed',async()=>{
 reads.status=status('healthy');reads.protection=protection(false);
 let done:(v:unknown)=>void=()=>{};enable.mockImplementation(()=>new Promise(r=>{done=r;}));
 await open();await pass(95_000);
 const b=button('Turn on protection');expect(b).toHaveLength(1);
 await act(async()=>{b[0].props.onClick();b[0].props.onClick();});await settle();
 for(const again of button('Turn on protection'))if(!again.props.disabled)await act(async()=>{again.props.onClick();});
 expect(enable).toHaveBeenCalledTimes(1);
 await act(async()=>{done(enough);});await settle();
 expect(enable).toHaveBeenCalledTimes(1);
});
it('protection that is off shows its button at once',async()=>{
 reads.status=status('needs_watchdog');reads.protection=protection(false);
 await open();
 expect(text()).not.toContain('Finishing your setup.');expect(button('Turn on protection')).toHaveLength(1);
 // Its answer isn't asked for every few seconds: one more read in this time, as before.
 await pass(20_000);expect(reads.protectionReads).toBeLessThanOrEqual(2);expect(button('Turn on protection')).toHaveLength(1);
});
