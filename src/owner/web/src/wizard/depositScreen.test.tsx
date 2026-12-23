import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {OnboardingStatus,ReviewedBatchStatus,SafeSettings,WatchdogSettings} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import type {GuardianFundingPlan,LiveSetupContext} from './setupIntegration';
import type {ProtectionRead} from './setupReads';
// The screen that asks for money opens only on a finished setup, by the page's own rule (not a mocked one): with
// everything else finished, a wallet Orbit can't confirm as the user's never gets there.
const reads=vi.hoisted(()=>({status:null as unknown,review:null as unknown,protection:null as unknown}));
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getReviewedBatchStatus:vi.fn(async()=>reads.review),consoleCall:vi.fn(async()=>({}))}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>reads.status)}));
vi.mock('./setupReads',async original=>({...await original<typeof import('./setupReads')>(),readSafeFunding:vi.fn(async(s:SafeScope)=>({scope:s,block:10,available:true,balances:[],feeds:[]})),readProtection:vi.fn(async()=>reads.protection),guardianPlanMatches:()=>true}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
const address=(n:string)=>'0x'+n.repeat(40),hash='0x'+'a'.repeat(64);
const scope:SafeScope={safe:'base-test',chain:'base',chainId:8453,address:address('1')};
const identity={safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId,safe_tx_hash:hash};
function status():OnboardingStatus{return {safe:scope.safe,quick_setup:{},recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{machine:scope.safe,chain:scope.chain,safe_address:scope.address,local_root_active:true},protection:{ready:true,status:'ready',reason:'verified',chain:scope.chain,guardian:{address:address('3'),balance_base_units:'20',floor_base_units:'10'}}} as OnboardingStatus;}
function review():ReviewedBatchStatus{return {safe:scope.safe,safe_address:scope.address,module:address('4'),chain:scope.chain,chain_id:scope.chainId,safe_tx_hash:hash,reviewed_nonce:1,reviewed_root:hash,execution_status:'confirmed',execution:{transaction_hash:hash,block_number:10,block_hash:hash},execution_postconditions_met:true,postconditions:{root_matches:true,module_enabled:true,operator_active:true},local_root_active:true,next:'Verified'};}
function protection():ProtectionRead{return {settings:{machine:scope.safe,chain:scope.chain,chain_id:scope.chainId,safe:scope.address,module:address('4'),onchain:{guardian:{address:address('3'),native_balance_wei:{status:'observed',value:'20'}}}} as SafeSettings,watchdog:{identity,scope:{chain_id:scope.chainId,safe:scope.address,module:address('4'),guardian:address('3')},configured:true,scope_configured:true,application:'applied',process:'live',healthy:true,cycle:{healthy:true},covered_safes:[{name:scope.safe,chain:scope.chain,safe:scope.address,module:address('4')}]} as unknown as WatchdogSettings};}
const {SetupFunding}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});
const show=async(over:Partial<OnboardingStatus>)=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.stubGlobal('document',{hidden:false,addEventListener:()=>{},removeEventListener:()=>{}});
 reads.status={...status(),...over};reads.review=review();reads.protection=protection();
 const plans={plan:vi.fn(async()=>({lastEnable:'confirmed',route:'already_funded'})) as unknown as ()=>Promise<GuardianFundingPlan>,enable:vi.fn(),resend:vi.fn()};
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={identity} live={{recheck:()=>{}} as LiveSetupContext} protection={plans} token="t" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let j=0;j<8;j++)await act(async()=>{await Promise.resolve();});
 return JSON.stringify(view!.toJSON());
};
it('a finished setup asks for the first money, with the wallet address',async()=>{
 const text=await show({});
 expect(text).toContain('Fund your Orbit wallet.');expect(text).toContain(scope.address);
});
it('a wallet that is not confirmed as the user’s gets no deposit screen and no address',async()=>{
 const text=await show({ownership_not_confirmed:true});
 for(const no of ['Fund your Orbit wallet','Your Orbit is ready','Send USDC',scope.address])expect(text).not.toContain(no);
});
