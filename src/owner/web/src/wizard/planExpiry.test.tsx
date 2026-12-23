import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
// 0.1.17-rc.2 F1/F2: a setup protection plan expires 300 s after Orbit makes it. The page reads it again at expiry
// (like Settings › Protection) and never offers an expired plan; Approve on a plan that expired under the owner's hand
// goes ahead in the same click when Orbit's fresh plan has the same figures, and shows new figures quietly otherwise.
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'needs_funding'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({balances:[]}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const {SetupFunding,GuardianPlanView,guardianPlanExpired,sameApprovedFigures}=await import('./SetupFunding');
let view:ReactTestRenderer|undefined;
const T0=Date.UTC(2026,11,16,22,0,0);const sec=()=>Math.floor(Date.now()/1000);
beforeEach(()=>{vi.useFakeTimers({toFake:['setTimeout','clearTimeout','Date']});vi.setSystemTime(T0);vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const base={scope,revision:'r1',available:true,lastEnable:'none',route:'safe_permission',already_approved_by:null,sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'1000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'Raw backend reason text'} as GuardianFundingPlan;
const settle=async()=>{for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});};
const text=()=>JSON.stringify(view!.toJSON());
const render=async(plans:GuardianFundingPlan[])=>{
 const plan=vi.fn(async()=>plans.length>1?plans.shift()!:plans[0]);const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await settle();return {plan,enable};
};
const approve=async()=>{const b=view!.root.findAll(n=>n.type==='button'&&JSON.stringify(n.props.children).includes('Approve and turn on protection'))[0];await act(async()=>{b.props.onClick();});await settle();};

it('expiry and same-figure checks',()=>{
 expect(guardianPlanExpired({...base,expires_at:sec()-1})).toBe(true);
 expect(guardianPlanExpired({...base,expires_at:sec()+60})).toBe(false);
 expect(guardianPlanExpired(base)).toBe(false);
 expect(sameApprovedFigures(base,{...base,revision:'r2',estimatedFeeBaseUnits:'12'})).toBe(true);
 for(const change of [{amountBaseUnits:'1001'},{route:'operator_native'},{sourceAddress:'0x'+'9'.repeat(40)},{guardianAddress:'0x'+'9'.repeat(40)},{operatorReserveBaseUnits:'101'},{conversion:{amount:'1',asset:'USDC'}},{plain:{atMost:'0.0113 ETH'}},{scope:{...scope,chainId:1}}])
  expect(sameApprovedFigures(base,{...base,...change} as GuardianFundingPlan)).toBe(false);
});

it('F1: the shown plan is read again at its expiry and the card follows the current plan',async()=>{
 const short={...base,route:'operator_recovery',available:false,operatorFunding:{address:'0x'+'5'.repeat(40),shortfallBaseUnits:'20'},expires_at:sec()+300} as GuardianFundingPlan;
 const funded={...base,revision:'r2',expires_at:sec()+600};
 const {plan}=await render([short,funded]);
 expect(text()).toContain('Add to your agent’s wallet');
 expect(text()).toContain('Add this to your agent’s wallet so protection can pay its fees.');
 expect(text()).not.toContain('Raw backend reason text');
 expect(text()).not.toContain('Exact shortfall');
 const reads=plan.mock.calls.length;
 await act(async()=>{await vi.advanceTimersByTimeAsync(10_000);});await settle();
 expect(plan.mock.calls.length).toBeGreaterThan(reads);
 expect(text()).not.toContain('Add to your agent’s wallet');
 expect(text()).toContain('Approve and turn on protection');
});

it('F1: an expired plan is never offered for Approve',()=>{
 const props={busy:false,pending:false,onEnable:()=>{},onCheck:()=>{}};
 const html=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...base,expires_at:sec()-1}} stale/>);
 expect(html).toContain('Checking what your protection wallet needs');expect(html).not.toContain('Approve');
});

it('F2: Approve on a plan that expired goes ahead in one click with the fresh same-figure plan',async()=>{
 const held={...base,expires_at:sec()+300};const fresh={...base,revision:'r2',estimatedFeeBaseUnits:'11',expires_at:sec()+900};
 const {enable}=await render([held,fresh]);
 vi.setSystemTime(T0+301_000); // the tab slept past expiry; no timer has fired yet
 await approve();
 expect(enable).toHaveBeenCalledTimes(1);
 expect((enable.mock.calls[0] as unknown[])[1]).toMatchObject({revision:'r2'});
 expect(text()).not.toContain('funding plan changed');
 expect(text()).not.toContain('did not complete');
});

it('F2: an expired plan with new figures shows them quietly for the next Approve, no error',async()=>{
 const held={...base,expires_at:sec()+300};const fresh={...base,revision:'r2',amountBaseUnits:'2000',expires_at:sec()+900};
 const {enable}=await render([held,fresh]);
 vi.setSystemTime(T0+301_000);
 await approve();
 expect(enable).not.toHaveBeenCalled();
 expect(text()).not.toContain('funding plan changed');
 expect(text()).not.toContain('did not complete');
 expect(text()).toContain('Approve and turn on protection');
 expect(text()).toContain('The amounts changed, so this is an updated plan. Check it before you approve.');
 await approve();
 expect(enable).toHaveBeenCalledTimes(1);
 expect(text()).not.toContain('The amounts changed');
});

const UPDATED='The amounts changed, so this is an updated plan. Check it before you approve.';
it('an unexpired plan that changed asks for review with one plain line, no error',async()=>{
 const held={...base,expires_at:sec()+300};const fresh={...base,revision:'r2',amountBaseUnits:'2000',expires_at:sec()+900};
 const {enable}=await render([held,fresh]);
 await approve();
 expect(enable).not.toHaveBeenCalled();
 expect(text()).not.toContain('did not complete');
 expect(text().split(UPDATED).length-1).toBe(1);
 expect(text()).toContain('Approve and turn on protection');
});

it('a fresh plan that cannot be approved gets no updated-plan line',async()=>{
 const held={...base,expires_at:sec()+300};const fresh={...base,revision:'r2',available:false,amountBaseUnits:'2000',expires_at:sec()+900};
 const {enable}=await render([held,fresh]);
 await approve();
 expect(enable).not.toHaveBeenCalled();
 expect(text()).not.toContain(UPDATED);
});

it('already-funded plans show no zero reserve or fee lines, and a changed plan shows one message',()=>{
 const props={busy:false,pending:false,onEnable:()=>{},onCheck:()=>{}};
 const funded=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...base,route:'already_funded',amountBaseUnits:'0',operatorReserveBaseUnits:'0',estimatedFeeBaseUnits:'0'}}/>);
 expect(funded).not.toContain('Kept in your agent’s wallet');expect(funded).not.toContain('Estimated network fee');expect(funded).toContain('Network');
 const changed=renderToStaticMarkup(<GuardianPlanView {...props} plan={{...base,lastEnable:'refused'}} attemptedHere refusal={{line:'The protection plan changed since you approved it. Approve it again.',waiting:false,changed:true}}/>);
 expect(changed).toContain('changed since you approved');expect(changed).not.toContain('wasn’t turned on last time');
});

it('a device clock running ahead of Orbit keeps Approve and reads at the regular pace, not every second',async()=>{
 // Every plan arrives already past its expiry by this device's clock.
 const ahead={...base,expires_at:sec()-600};
 const {plan}=await render([ahead]);
 expect(text()).toContain('Approve and turn on protection');
 expect(text()).not.toContain('Checking what your protection wallet needs');
 const reads=plan.mock.calls.length;
 await act(async()=>{await vi.advanceTimersByTimeAsync(9_000);});await settle();
 expect(plan.mock.calls.length).toBe(reads);
 await act(async()=>{await vi.advanceTimersByTimeAsync(31_000);});await settle();
 expect(plan.mock.calls.length-reads).toBeLessThanOrEqual(4);
 expect(text()).toContain('Approve and turn on protection');
});
