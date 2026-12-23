import {readFileSync} from 'node:fs';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
import {readSetupStatus} from './useSetupStatus';
// Settings > Turn on protection sends an owner whose agent's wallet is short (route operator_recovery) back through setup.
// Setup then asks for the agent-wallet top-up instead of showing Ready, and Ready only ticks "Protection on" when Orbit
// reports protection healthy.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'needs_funding'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>true,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const base={scope,revision:'r1',available:true,lastEnable:'none',route:'already_funded',already_approved_by:'nothing_to_send',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'0',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
const recovery={...base,route:'operator_recovery',already_approved_by:null,amountBaseUnits:'100',operatorFunding:{address:'0x'+'5'.repeat(40),shortfallBaseUnits:'20'},reason:'Your agent’s wallet is short of network fees.'} as GuardianFundingPlan;
const render=async(plan:GuardianFundingPlan,status:string,fundLater=false)=>{
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>fundLater&&k.startsWith('orbit:setup-fund-later:')?'yes':null,setItem:()=>{},removeItem:()=>{}});
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{status}}) as never);
 const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:async()=>plan,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
 return {text:JSON.stringify(view!.toJSON()),enable};
};
it('an agent wallet short of fees lands on its top-up card, not on Ready',async()=>{
 const {text,enable}=await render(recovery,'needs_funding');
 expect(text).toContain('Add to your agent’s wallet');
 expect(text).toContain('0x'+'5'.repeat(40));
 expect(text).toContain('Check balance');
 expect(text).not.toContain('Your Orbit is ready');
 expect(text).not.toContain('Protection on');
 expect(enable).not.toHaveBeenCalled();
});
it('Ready ticks "Protection on" only when Orbit reports protection healthy',()=>{
 // SetupCompletion itself is rendered with and without protectionOn in setupIntegration.test; here the wizard must
 // derive it from Orbit's status, never pass it unconditionally.
 const src=readFileSync(new URL('./SetupFunding.tsx',import.meta.url),'utf8');
 const uses=src.match(/<SetupCompletion [^>]*>/g)??[];
 expect(uses.length).toBeGreaterThan(0);
 for(const use of uses)expect(use).toMatch(/protectionOn=\{read\?\.status\.protection\?\.status==='healthy'\}/);
});
