import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {PROTECTION_RECHECK_MS,SetupFunding,WAITING_GAS_RECHECK_MS} from './SetupFunding';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
import {getReviewedBatchStatus,consoleCall} from '../api';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:(e:{body?:{data?:unknown}}|null)=>(e?.body?.data as object|undefined)??null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'needs_funding'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
let view:ReactTestRenderer;
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();vi.clearAllMocks();});
// Every test starts from the same answers (clearAllMocks keeps implementations).
beforeEach(()=>{vi.mocked(consoleCall).mockReset().mockImplementation(async()=>({}));vi.mocked(getReviewedBatchStatus).mockImplementation(async()=>({local_root_active:true}) as never);});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const plan={scope,revision:'r1',available:true,lastEnable:'none',route:'operator_native',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'100',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
it.each(['none','refused'] as const)('a lost enable response stays pending even if the previous plan was %s',async(lastEnable)=>{
 const data=new Map<string,string>();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>data.get(k)??null,setItem:(k:string,v:string)=>data.set(k,v),removeItem:(k:string)=>data.delete(k)});
 const current={...plan,lastEnable};
 const enable=vi.fn(async()=>{throw new Error('Response lost after the server accepted the request');});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:async()=>current,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 await act(async()=>{await view.root.findAllByType('button').find(b=>b.children.includes('Approve and turn on protection'))!.props.onClick();});
 const text=JSON.stringify(view.toJSON());
 expect(enable).toHaveBeenCalledOnce();
 expect(text).not.toContain('Nothing was sent.');
 expect(text).not.toContain('Fund the protection wallet directly');
 expect(text).toContain('still being confirmed');
 // One saved request marker (the Finishing wait's start is kept alongside it since issue 321).
 expect([...data.keys()].filter(k=>!k.startsWith('orbit:finishing-since:'))).toHaveLength(1);
 expect(view.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['Check again']);
});

// A failed guardian plan read retries on the setup page's short schedule by itself, rather than leaving "could not be read"
// up until Check again or the next status change.
it.each(['funding','protection'] as const)('a failed plan read retries by itself (%s step)',async(step)=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  let reads=0;
  const planRead=vi.fn(async()=>{reads++;if(reads===1)throw new Error('connection reset');return plan;});
  const protection={plan:planRead,resend:vi.fn(),enable:vi.fn()};
  const live={recheck:()=>{},status:{protection:{status:'needs_funding'}}} as unknown as LiveSetupContext;
  const {SetupProtection}=await import('./SetupFunding');
  await act(async()=>{view=create(step==='funding'
   ?<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={live} protection={protection} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>
   :<SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={live} protection={protection} navigate={()=>{}}/>);});
  await act(async()=>{await Promise.resolve();});
  expect(JSON.stringify(view.toJSON())).toContain('couldn’t be read');
  await act(async()=>{await vi.advanceTimersByTimeAsync(6000);});
  expect(planRead.mock.calls.length).toBeGreaterThanOrEqual(2);
  expect(JSON.stringify(view.toJSON())).not.toContain('couldn’t be read');
 }finally{vi.useRealTimers();}
});

// After a round of retries runs out, one Check again sends one read, not two.
it.each(['funding','protection'] as const)('Check again after a spent round reads once (%s step)',async(step)=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 vi.useFakeTimers({shouldAdvanceTime:false});
 try{
  const planRead=vi.fn(async()=>{throw new Error('connection reset');});
  const protection={plan:planRead,resend:vi.fn(),enable:vi.fn()};
  const live={recheck:()=>{},status:{protection:{status:'needs_funding'}}} as unknown as LiveSetupContext;
  const {SetupProtection}=await import('./SetupFunding');
  const reads=()=>step==='funding'?vi.mocked(getReviewedBatchStatus).mock.calls.length:planRead.mock.calls.length;
  await act(async()=>{view=create(step==='funding'
   ?<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={live} protection={protection} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>
   :<SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={live} protection={protection} navigate={()=>{}}/>);});
  for(let i=0;i<10;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(5000);});
  expect(reads()).toBe(7);
  expect(planRead.mock.calls.length).toBe(7);
  const check=view.root.findAllByType('button').find(b=>b.children.join('')==='Check again')!;
  await act(async()=>{check.props.onClick();});
  await act(async()=>{await vi.advanceTimersByTimeAsync(100);});
  expect(reads()).toBe(8);
  expect(planRead.mock.calls.length).toBe(8);
 }finally{vi.useRealTimers();}
});

// Protection turns on by itself only when the server says the guardian's gas is already approved by the setup ("setup_permission")
// or not needed ("nothing_to_send"). A spending plan that pays it, a null field (not covered) or an older server without the
// field keep the explicit screen, whatever the route says.
it.each([
 ['setup_permission',true],['nothing_to_send',true],['spending_plan',false],[null,false],[undefined,false],
] as const)('protection turns on by itself only when already_approved_by allows it (%s)',async(approvedBy,auto)=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 const current={...plan,route:'safe_permission',already_approved_by:approvedBy} as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:async()=>current,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 if(auto)expect(enable).toHaveBeenCalledOnce();
 else{
  expect(enable).not.toHaveBeenCalled();
  // Under spending_plan the page runs the plan first (below); the other cases keep the explicit screen.
  if(approvedBy==='spending_plan')expect(vi.mocked(consoleCall).mock.calls.some(c=>c[0]==='run_funding_plan')).toBe(true);
  else expect(view.root.findAllByType('button').some(b=>b.children.join('')==='Approve and turn on protection')).toBe(true);
 }
});

// The route must agree with the field. Never sent from the operator wallet automatically.
it('never turns protection on by itself when the operator wallet would pay, whatever the field says',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 const current={...plan,route:'operator_native',already_approved_by:'setup_permission'} as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:async()=>current,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(enable).not.toHaveBeenCalled();
});

// When the approved spending plan pays the guardian, the page runs the plan once for that revision; the next read shows the
// guardian funded and the usual guard turns protection on. Enable is never sent while the plan still pays (Orbit refuses it with PLAN_PAYS_GUARDIAN).
const mount=async(protection:{plan:()=>Promise<GuardianFundingPlan>;enable:(...a:unknown[])=>Promise<unknown>})=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={protection as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
 for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
};
it('runs the spending plan once, then turns protection on when the guardian is funded',async()=>{
 const paying={...plan,route:'operator_native',already_approved_by:'spending_plan',revision:'r1'} as GuardianFundingPlan;
 const funded={...plan,route:'already_funded',already_approved_by:'nothing_to_send',revision:'r2'} as GuardianFundingPlan;
 let reads=0;const read=vi.fn(async()=>++reads===1?paying:funded);
 const enable=vi.fn(async()=>{});
 await mount({plan:read,enable});
 expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='run_funding_plan')).toEqual([['run_funding_plan',{}]]);
 expect(enable.mock.calls.some(c=>JSON.stringify(c).includes('"r1"'))).toBe(false);
 expect(enable).toHaveBeenCalledOnce();
});
it('says so plainly when running the plan fails, without retrying',async()=>{
 vi.mocked(consoleCall).mockRejectedValue(new Error('refused'));
 const paying={...plan,route:'operator_native',already_approved_by:'spending_plan',revision:'r1'} as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mount({plan:async()=>paying,enable});
 for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
 expect(vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='run_funding_plan')).toHaveLength(1);
 expect(enable).not.toHaveBeenCalled();
 // Orbit refuses Enable while the plan pays, so the page offers Check again, not Turn on protection.
 expect(JSON.stringify(view.toJSON())).toContain('Protection is waiting for your spending plan to pay its network fees.');
 expect(view.root.findAllByType('button').some(b=>b.children.join('')==='Check again')).toBe(true);
});

// The Orbit wallet is funded in USDC, the wrapped gas token or another supported token; plain gas tokens sent there
// can't be used by the agent (no package can wrap them).
it('fundingWords asks for USDC or WETH on Base, and warns about plain ETH',async()=>{
 const {fundingWords}=await import('./SetupFunding');
 expect(fundingWords('base')).toEqual({
  description:'Send USDC, WETH or another supported token to your Orbit wallet, from any wallet or exchange. Orbit can only use them within the rules you approved, and you can withdraw them at any time.',
  note:'Send wrapped ETH (WETH). Your agent can’t use plain ETH sent here.'});
});
it('fundingWords names HYPE and WHYPE on HyperEVM',async()=>{
 const {fundingWords}=await import('./SetupFunding');
 expect(fundingWords('hyperevm').description).toContain('Send USDC, WHYPE or another supported token');
 expect(fundingWords('hyperevm').note).toBe('Send wrapped HYPE (WHYPE). Your agent can’t use plain HYPE sent here.');
});

// run_funding_plan answers 200 even when nothing was paid. The page reads the guardian line: a refusal or a failed line
// stops with a plain sentence; a line still waiting is run again on a slow, bounded schedule, never once per read
// (the guardian revision can change on every read).
const guardianReply=(state:string,extra:Record<string,unknown>={})=>({status:'active',networks:[{chain:'base',name:'Base',lines:[{id:'g',kind:'guardian',words:'Guardian gas',state:{state}}]}],steps:[],...extra});
const runs=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='run_funding_plan').length;
it('a refused plan run stops once, with a plain sentence',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(guardianReply('waiting',{refused:'The plan is no longer in force.'}));
 const paying={...plan,route:'operator_native',already_approved_by:'spending_plan',revision:'r1'} as GuardianFundingPlan;
 await mount({plan:async()=>paying,enable:vi.fn(async()=>{})});
 expect(runs()).toBe(1);
 // A refused plan can't recover by checking again; the sentence says what helps.
 expect(JSON.stringify(view.toJSON())).toContain('Your spending plan has ended. Ask your agent for a new one.');
});
it('a plan line still waiting runs again on a slow schedule, not on every read, and stops after a few tries',{timeout:20000},async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  vi.mocked(consoleCall).mockResolvedValue(guardianReply('waiting'));
  let n=0;const read=vi.fn(async()=>({...plan,route:'operator_native',already_approved_by:'spending_plan',revision:`r${++n}`} as GuardianFundingPlan));
  await mount({plan:read,enable:vi.fn(async()=>{})});
  expect(runs()).toBe(1);
  await act(async()=>{await vi.advanceTimersByTimeAsync(10_000);});
  expect(runs()).toBe(1);
  for(let i=0;i<12;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(45_000);});
  expect(runs()).toBe(8);
  expect(JSON.stringify(view.toJSON())).toContain('Protection is waiting for your spending plan to pay its network fees.');
 }finally{vi.useRealTimers();}
});

// Each outcome of a plan run, pinned.
const paying=(revision='r1')=>({...plan,route:'operator_native',already_approved_by:'spending_plan',revision} as GuardianFundingPlan);
const text=()=>JSON.stringify(view.toJSON());
it.each([['a failed guardian line',guardianReply('failed')],['a stopped plan',{...guardianReply('waiting'),status:'stopped'}],['an expired plan',{...guardianReply('waiting'),status:'expired'}]])('%s ends the loop with the plan-ended sentence',async(_,reply)=>{
 vi.mocked(consoleCall).mockResolvedValue(reply);
 await mount({plan:async()=>paying(),enable:vi.fn(async()=>{})});
 expect(runs()).toBe(1);
 expect(text()).toContain(_==='a failed guardian line'?'The network fees for protection couldn’t be sent.':'Your spending plan has ended. Ask your agent for a new one.');
});
// Orbit's typed code keeps the page waiting (the sentence is not matched).
it.each([
 ['the typed plan_busy code',Object.assign(new Error('Busy.'),{body:{data:{code:'plan_busy',retry:true}}})],
])('a busy plan keeps waiting, not the stop screen (%s)',async(_,busy)=>{
 vi.mocked(consoleCall).mockRejectedValue(busy);
 await mount({plan:async()=>paying(),enable:vi.fn(async()=>{})});
 expect(runs()).toBe(1);
 expect(text()).not.toContain('Protection is waiting for your spending plan');
 expect(text()).not.toContain('Your spending plan has ended');
});
it('any other run error stops with the plain sentence',async()=>{
 vi.mocked(consoleCall).mockRejectedValue(new Error('Something else.'));
 await mount({plan:async()=>paying(),enable:vi.fn(async()=>{})});
 expect(text()).toContain('Protection is waiting for your spending plan to pay its network fees.');
});
it('Check again after the last try runs the plan again',{timeout:20000},async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  vi.mocked(consoleCall).mockResolvedValue(guardianReply('waiting'));
  await mount({plan:async()=>paying(),enable:vi.fn(async()=>{})});
  for(let i=0;i<10;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(45_000);});
  expect(runs()).toBe(8);
  const again=view.root.findAllByType('button').find(b=>b.children.join('')==='Check again')!;
  await act(async()=>{again.props.onClick();});
  for(let i=0;i<4;i++)await act(async()=>{await Promise.resolve();});
  expect(runs()).toBe(9);
 }finally{vi.useRealTimers();}
});
it('drops the answer of a run still pending when the page closes',async()=>{
 let answer:(v:unknown)=>void=()=>{};
 vi.mocked(consoleCall).mockImplementation(async()=>new Promise(r=>{answer=r;}));
 const read=vi.fn(async()=>paying());
 await mount({plan:read,enable:vi.fn(async()=>{})});
 const readsBefore=read.mock.calls.length;
 await act(async()=>view.unmount());
 await act(async()=>{answer(guardianReply('sent'));await Promise.resolve();});
 expect(read.mock.calls.length).toBe(readsBefore);
 view=create(<div/>);
});
// An earlier refused Enable doesn't stop the plan from running, and Enable is never offered while the plan pays.
it('runs the plan even when an earlier enable was refused, and offers no Enable',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(guardianReply('waiting'));
 const enable=vi.fn(async()=>{});
 await mount({plan:async()=>({...paying(),lastEnable:'refused'}),enable});
 expect(runs()).toBe(1);
 expect(view.root.findAllByType('button').some(b=>['Try again','Turn on protection','Approve and turn on protection'].includes(b.children.join('')))).toBe(false);
 expect(enable).not.toHaveBeenCalled();
});
// Right after the plan paid the guardian, a balance read that hasn't caught up must not put the
// operator-paid "Turn on protection" screen up (one click would pay twice). The page holds the list and reads again.
it('holds the finishing list while the balance catches up after the plan paid',async()=>{
 vi.mocked(consoleCall).mockResolvedValue(guardianReply('sent'));
 let n=0;const read=vi.fn(async()=>++n===1?paying():({...plan,route:'operator_native',already_approved_by:null,revision:'r9'} as GuardianFundingPlan));
 await mount({plan:read,enable:vi.fn(async()=>{})});
 expect(read.mock.calls.length).toBeGreaterThanOrEqual(2);
 expect(view.root.findAllByType('button').some(b=>b.children.join('')==='Approve and turn on protection')).toBe(false);
});
// A new wallet starts its own count and drops the old wallet's pending answer.
it('a new wallet mid-wait starts over and ignores the old answer',{timeout:20000},async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  let answer:(v:unknown)=>void=()=>{};
  vi.mocked(consoleCall).mockImplementation(async()=>new Promise(r=>{answer=r;}));
  await mount({plan:async()=>paying(),enable:vi.fn(async()=>{})});
  expect(runs()).toBe(1);
  const first=answer;
  const other={...scope,safe:'hyper-safe',chainId:999,chain:'hyperevm',address:'0x'+'5'.repeat(40)};
  vi.mocked(consoleCall).mockResolvedValue(guardianReply('waiting'));
  await act(async()=>{view.update(<SetupFunding context={{chain:'hyperevm',chainId:999,destination:other}} identity={{safe:other.safe,expected_safe:other.address,expected_chain_id:999,safe_tx_hash:'0x'+'6'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{plan:async()=>({...paying(),scope:other}),enable:vi.fn(async()=>{})} as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
  for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
  expect(runs()).toBe(2);
  await act(async()=>{first({...guardianReply('waiting'),status:'expired'});await Promise.resolve();});
  expect(JSON.stringify(view.toJSON())).not.toContain('Your spending plan has ended');
 }finally{vi.useRealTimers();}
});

// When Orbit says the setup approval covers protection, the page sends nothing itself and shows it turning on, with no click.
it('turns protection on with no click when the setup approval covers it',async()=>{
 const bySetup={...plan,route:'operator_native',already_approved_by:'setup_approval'} as unknown as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>bySetup),enable});
 expect(enable).not.toHaveBeenCalled();
 expect(JSON.stringify(view.toJSON())).toContain('Finishing your setup.');
 expect(view.root.findAll(n=>n.type==='button'&&/Turn on protection|Approve|Fund the protection wallet|Enable/.test([n.props.children].flat().join('')))).toHaveLength(0);
});
it('asks again when fees moved outside the setup approval',async()=>{
 const moved={...plan,route:'operator_native',already_approved_by:'setup_approval',outside_setup_approval:true} as unknown as GuardianFundingPlan;
 await mount({plan:vi.fn(async()=>moved),enable:vi.fn(async()=>{})});
 expect(JSON.stringify(view.toJSON())).not.toContain('Finishing your setup.');
});
it('uses Orbit’s plain protection figures when it gives them',async()=>{
 const {planFigure}=await import('./SetupFunding');
 expect(planFigure({...plan,amountBaseUnits:'750000000005250',plain:{amount:'0.000751 ETH'}} as never,'amount')).toBe('0.000751 ETH');
 expect(planFigure({...plan,amountBaseUnits:'100'} as never,'amount')).toBe('0.0000000000000001 ETH');
});

// A refused protection request shows what Orbit says, plainly, never "still being confirmed".
it('shows a refused protection request plainly, never as still being confirmed',async()=>{
 const {GuardianPlanView}=await import('./SetupFunding');
 const {renderToStaticMarkup}=await import('react-dom/server');
 const html=renderToStaticMarkup(<GuardianPlanView plan={{...plan,lastEnable:'unknown'} as never} busy={false} pending onEnable={()=>{}} onCheck={()=>{}} refusal="Protection is waiting for gas on Ethereum. It turns on when the gas arrives."/>);
 expect(html).toContain('Protection is waiting for gas on Ethereum. It turns on when the gas arrives.');
 expect(html).not.toContain('still being confirmed');
});
it('maps a refusal without Orbit words to one plain line',async()=>{
 const {refusalLine}=await import('./SetupFunding');
 expect(refusalLine(Object.assign(new Error('x'),{status:409,data:{code:'protection_waiting_for_gas',owner_words:'Orbit words.'}}),'mainnet')).toBe('Orbit words.');
 expect(refusalLine(Object.assign(new Error('x'),{status:409,data:{code:'whatever'}}),'mainnet')).toBe('Protection isn’t on yet on Ethereum. It turns on when its network fees arrive. Nothing was sent twice.');
 expect(refusalLine(new TypeError('Failed to fetch'),'mainnet')).toBeNull();
});
// protection_waiting_for_gas (retry true) is a quiet wait that re-checks, never an error.
it('waits quietly for the guardian gas, in Orbit’s words',async()=>{
 const {GuardianPlanView,refusalOf}=await import('./SetupFunding');
 const {renderToStaticMarkup}=await import('react-dom/server');
 const r=refusalOf(Object.assign(new Error('x'),{status:409,data:{code:'protection_waiting_for_gas',retry:true,owner_words:'Protection is waiting for gas on Ethereum. It turns on when the gas arrives.'}}),'mainnet');
 expect(r).toEqual({line:'Protection is waiting for gas on Ethereum. It turns on when the gas arrives.',waiting:true});
 const html=renderToStaticMarkup(<GuardianPlanView plan={plan} busy={false} pending={false} onEnable={()=>{}} onCheck={()=>{}} refusal={r}/>);
 expect(html).toContain('Protection is waiting for gas on Ethereum.');
 expect(html).not.toContain('isn’t on yet');
 expect(html).not.toContain('role="alert"');
});
// When the gas arrived through the spending plan (already_funded + nothing_to_send), nothing is sent and
// no consent is needed, so protection turns on with no click, even after an earlier "waiting for gas" refusal.
it('the protection step shows the most the approval can send before the button, and no such line when nothing is sent',async()=>{
 const {renderToStaticMarkup}=await import('react-dom/server');
 const {GuardianPlanView}=await import('./SetupFunding');
 const html=(p:object)=>renderToStaticMarkup(<GuardianPlanView plan={{...plan,plain:{amount:'0.00376 ETH',atMost:'0.0113 ETH'},...p} as never} busy={false} pending={false} onEnable={()=>{}} onCheck={()=>{}}/>);
 const sends=html({});
 expect(sends).toContain('At most 0.0113 ETH with this approval.');
 expect(sends.indexOf('At most')).toBeLessThan(sends.indexOf('Approve and turn on protection'));
 expect(html({route:'already_funded',plain:{amount:'0 ETH',atMost:null}})).not.toContain('At most');
});
it('turns protection on by itself once the gas arrived, even after a waiting refusal',async()=>{
 const arrived={...plan,route:'already_funded',already_approved_by:'nothing_to_send',lastEnable:'refused',revision:'r9'} as unknown as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>arrived),enable});
 expect(enable).toHaveBeenCalledOnce();
});
it('still never starts a second request while one is in flight',async()=>{
 const inFlight={...plan,route:'already_funded',already_approved_by:'nothing_to_send',lastEnable:'pending',revision:'r9'} as unknown as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>inFlight),enable});
 expect(enable).not.toHaveBeenCalled();
});
// A retry after a refused request sends gas from the agent's wallet, so it shows the plan (amount, fee,
// what for) and needs an explicit Approve, never a bare "Try again".
it('a retry after a refusal shows the amount and fee and asks for Approve',async()=>{
 const refused={...plan,lastEnable:'refused',route:'safe_permission',already_approved_by:null,plain:{amount:'0.00075 ETH',estimatedFee:'0.00001 ETH',operatorReserve:'0.0001 ETH'}} as unknown as GuardianFundingPlan;
 const enable=vi.fn(async()=>{});
 await mount({plan:vi.fn(async()=>refused),enable});
 const t=JSON.stringify(view.toJSON());
 expect(t).toContain('0.00075 ETH');expect(t).toContain('0.00001 ETH');expect(t).toContain('needs a little for network fees');
 const labels=view.root.findAllByType('button').map(b=>b.children.join(''));
 expect(labels).not.toContain('Try again');
 expect(labels).toContain('Approve and turn on protection');
 expect(enable).not.toHaveBeenCalled();
});
// When the gas reaches the guardian while the page shows the protection step, the step reads the plan again by itself,
// so a plan that turns nothing_to_send is enabled with no reload and no click.
it('notices the gas arriving without a reload and turns protection on',async()=>{
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  let n=0;const read=vi.fn(async()=>++n<=1?({...plan,route:'safe_permission',already_approved_by:null,revision:'r1'} as unknown as GuardianFundingPlan):({...plan,route:'already_funded',already_approved_by:'nothing_to_send',revision:'r2'} as unknown as GuardianFundingPlan));
  const enable=vi.fn(async()=>{});
  await mount({plan:read,enable});
  expect(enable).not.toHaveBeenCalled();
  await act(async()=>{vi.advanceTimersByTime(WAITING_GAS_RECHECK_MS);});
  for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
  expect(enable).toHaveBeenCalledOnce();
 }finally{vi.useRealTimers();}
});
// After protection was turned on, the watchdog not having reported yet is part of finishing, not a card of its own.
it('keeps the finishing list while a confirmed protection waits for its first report',async()=>{
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockResolvedValue({protection:{status:'watchdog_unverified'}} as never);
 await mount({plan:vi.fn(async()=>({...plan,route:'already_funded',already_approved_by:null,lastEnable:'confirmed',revision:'r3'} as unknown as GuardianFundingPlan)),enable:vi.fn(async()=>{})});
 const t=JSON.stringify(view.toJSON());
 expect(t).not.toContain('hasn’t reported yet');
 expect(t).toContain('Finishing your setup');
 vi.mocked(readSetupStatus).mockResolvedValue({protection:{status:'needs_funding'}} as never);
});
// The automatic request (refused while the gas is on its way) is not the user's attempt, so a later
// top-up opens with "Your guardian needs a little gas…", never "Protection wasn't turned on last time".
it('an automatic request that was refused never reads as a failed attempt',async()=>{
 const refuse=Object.assign(new Error('x'),{status:422,data:{code:'protection_waiting_for_gas',owner_words:'Waiting.'}});
 let n=0;const read=vi.fn(async()=>++n<=2?({...plan,route:'safe_permission',already_approved_by:'setup_permission',lastEnable:'none',revision:'r1'} as unknown as GuardianFundingPlan):({...plan,route:'safe_permission',already_approved_by:null,lastEnable:'refused',revision:'r2'} as unknown as GuardianFundingPlan));
 const enable=vi.fn(async()=>{throw refuse;});
 vi.useFakeTimers({shouldAdvanceTime:true});
 try{
  await mount({plan:read,enable});
  for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
  expect(enable).toHaveBeenCalledOnce();
  await act(async()=>{vi.advanceTimersByTime(WAITING_GAS_RECHECK_MS);});
  for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});
  const t=JSON.stringify(view.toJSON());
  expect(t).toContain('Your protection wallet needs a little for network fees to keep protecting your wallet.');
  expect(t).not.toContain('wasn’t turned on last time');
 }finally{vi.useRealTimers();}
});

// Under the setup approval Orbit turns protection on itself and the page only watches. The plan is the only thing that
// says so, and it lands after the list is already up; the page must start re-reading then, whatever the first status said.
it('keeps reading while Orbit turns protection on under the setup approval',async()=>{
 vi.stubGlobal('sessionStorage',{getItem:()=>null,setItem:()=>{},removeItem:()=>{}});
 const {readSetupStatus}=await import('./useSetupStatus');
 vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:null}) as never);
 vi.useFakeTimers({shouldAdvanceTime:false});
 try{
  const current={...plan,already_approved_by:'setup_approval'} as unknown as GuardianFundingPlan;
  const planRead=vi.fn(async()=>current),enable=vi.fn();
  await act(async()=>{view=create(<SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={{recheck:()=>{}} as LiveSetupContext} protection={{resend:vi.fn(),plan:planRead,enable}} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  expect(planRead).toHaveBeenCalledTimes(1);
  expect(JSON.stringify(view.toJSON())).toContain('Finishing your setup.');
  for(let i=0;i<3;i++)await act(async()=>{await vi.advanceTimersByTimeAsync(PROTECTION_RECHECK_MS);});
  expect(planRead.mock.calls.length).toBeGreaterThanOrEqual(3);
  expect(enable).not.toHaveBeenCalled();
 }finally{vi.useRealTimers();vi.mocked(readSetupStatus).mockImplementation(async()=>({protection:{status:'needs_funding'}}) as never);}
});
