// Orbit refused to turn protection on (one failed read, nothing sent). Check again reads the plan again and, when it is
// usable and no request is open, brings back the plan with its amounts and Approve. Nothing is sent without that click.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {SetupFunding,SetupProtection,WAITING_GAS_RECHECK_MS} from './SetupFunding';
import type {GuardianFundingPlan,LiveSetupContext} from './setupIntegration';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:(e:{body?:{data?:unknown}}|null)=>(e?.body?.data as object|undefined)??null}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:'needs_funding'}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',()=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:()=>true,setupReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null}));
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const plan={scope,revision:'r1',available:true,lastEnable:'none',route:'operator_native',sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'1000000000000000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as GuardianFundingPlan;
const WORDS='Protection couldn\'t be turned on just now. Check again in a moment.';
const refused=(code='protection_not_turned_on',more={})=>Object.assign(new Error('Funding RPC identity is unavailable'),{status:400,data:{code,owner_words:WORDS,...more}});
const APPROVE='Approve and turn on protection';
let view:ReactTestRenderer;const data=new Map<string,string>();
beforeEach(()=>{data.clear();vi.stubGlobal('sessionStorage',{getItem:(k:string)=>data.get(k)??null,setItem:(k:string,v:string)=>{data.set(k,v);},removeItem:(k:string)=>{data.delete(k);}});vi.useFakeTimers();});
afterEach(async()=>{await act(async()=>view?.unmount());vi.useRealTimers();vi.unstubAllGlobals();});
const settle=async()=>{for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});};
const text=()=>JSON.stringify(view.toJSON());
const button=(name:string)=>view.root.findAllByType('button').find(b=>b.children.join('')===name);
const press=async(name:string)=>{const b=button(name);expect(b,`button ${name}`).toBeTruthy();expect(b!.props.disabled).toBeFalsy();await act(async()=>{b!.props.onClick();});await settle();};

describe.each(['setup','added network'] as const)('after a refused request (%s)',step=>{
 let read:ReturnType<typeof vi.fn>,enable:ReturnType<typeof vi.fn>;
 const context={chain:'base',chainId:8453,destination:scope};
 const live={recheck:()=>{},status:{protection:{ready:false,status:'needs_funding',chain:'base'}}} as unknown as LiveSetupContext;
 const open=async()=>{
  const protection={plan:read,enable} as never;
  await act(async()=>{view=create(step==='setup'
   ?<SetupFunding context={context} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={live} protection={protection} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>
   :<SetupProtection context={context} live={live} protection={protection} navigate={()=>{}}/>);});
  await settle();
 };
 const refuseOnce=async()=>{await open();await press(APPROVE);expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();expect(enable).toHaveBeenCalledOnce();};
 beforeEach(()=>{read=vi.fn(async()=>plan);enable=vi.fn(async()=>({})).mockRejectedValueOnce(refused());});

 it.each(['none','refused'] as const)('Check again brings back the plan with its amounts and Approve, and sends nothing (last request: %s)',async lastEnable=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...plan,revision:'r2',lastEnable}));
  await press('Check again');
  expect(text()).not.toContain('Protection isn’t on yet.');
  expect(text()).toContain('will be sent from your agent’s wallet.');
  expect(button(APPROVE)!.props.disabled).toBe(false);
  expect(enable).toHaveBeenCalledOnce();
  // Approve is one more request, of the plan shown.
  await press(APPROVE);
  expect(enable).toHaveBeenCalledTimes(2);
  expect(enable.mock.calls[1][1]).toMatchObject({revision:'r2'});
 });
 it('refused twice: each Check again brings Approve back once',async()=>{
  await refuseOnce();
  enable.mockRejectedValueOnce(refused());
  await press('Check again');await press(APPROVE);
  expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();
  await press('Check again');
  expect(button(APPROVE)).toBeTruthy();
  expect(enable).toHaveBeenCalledTimes(2);
 });
 it('after a reload the plan is there with Approve, and nothing was sent by itself',async()=>{
  await refuseOnce();
  await act(async()=>view.unmount());await open();
  expect(button(APPROVE)).toBeTruthy();expect(enable).toHaveBeenCalledOnce();
 });
 it('a failed read leaves the card as it is; the next good one brings Approve back',async()=>{
  await refuseOnce();
  read.mockRejectedValueOnce(new Error('connection reset'));
  await press('Check again');
  expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();
  await act(async()=>{await vi.advanceTimersByTimeAsync(6_000);});await settle();
  expect(button(APPROVE)).toBeTruthy();expect(enable).toHaveBeenCalledOnce();
 });
 it.each(['pending','unknown'] as const)('while an earlier request may still go through (%s) no Approve is offered',async lastEnable=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...plan,revision:'r2',lastEnable,...(lastEnable==='pending'?{transactionHash:'0x'+'5'.repeat(64)}:{})}));
  await press('Check again');
  if(lastEnable==='unknown')expect(text()).toContain('Protection isn’t on yet.');
  expect(button(APPROVE)).toBeUndefined();expect(enable).toHaveBeenCalledOnce();
  await act(async()=>{await vi.advanceTimersByTimeAsync(WAITING_GAS_RECHECK_MS+1_000);});await settle();
  expect(button(APPROVE)).toBeUndefined();expect(enable).toHaveBeenCalledOnce();
  // Orbit settled it as refused: only now does Approve come back.
  read.mockImplementation(async()=>({...plan,revision:'r3',lastEnable:'refused'}));
  await act(async()=>{await vi.advanceTimersByTimeAsync(WAITING_GAS_RECHECK_MS+1_000);});await settle();
  expect(button(APPROVE)).toBeTruthy();expect(enable).toHaveBeenCalledOnce();
 });
 it('a plan that can’t be used leaves the card as it is',async()=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...plan,revision:'r2',available:false}));
  await press('Check again');
  expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();
 });
 it('a read that began before Check again doesn’t bring Approve back; the one after it does',async()=>{
  read.mockImplementation(async()=>({...plan,expires_at:Math.floor(Date.now()/1000)+5}));
  await refuseOnce();
  let early!:(p:unknown)=>void,late!:(p:unknown)=>void;
  read.mockImplementationOnce(()=>new Promise(done=>{early=done;})).mockImplementationOnce(()=>new Promise(done=>{late=done;}));
  // The shown plan runs out and is read again; the owner presses while that read is still open.
  await act(async()=>{await vi.advanceTimersByTimeAsync(5_500);});await settle();expect(early).toBeTruthy();
  await press('Check again');expect(late).toBeTruthy();
  await act(async()=>{early({...plan,revision:'old'});});await settle();
  expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();
  await act(async()=>{late({...plan,revision:'new'});});await settle();
  expect(button(APPROVE)).toBeTruthy();expect(enable).toHaveBeenCalledOnce();
 });
 it('without Check again a new plan doesn’t clear the refusal',async()=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...plan,revision:'r2'}));
  await act(async()=>{await vi.advanceTimersByTimeAsync(WAITING_GAS_RECHECK_MS+1_000);});await settle();
  expect(read.mock.calls.length).toBeGreaterThan(2);
  expect(text()).toContain('Protection isn’t on yet.');expect(enable).toHaveBeenCalledOnce();
 });
 it('a plan the page would start by itself waits for the click after Check again',async()=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...plan,revision:'r2',route:'already_funded',already_approved_by:'nothing_to_send',amountBaseUnits:'0'}));
  await press('Check again');
  await act(async()=>{await vi.advanceTimersByTimeAsync(WAITING_GAS_RECHECK_MS+1_000);});await settle();
  expect(enable).toHaveBeenCalledOnce();
  await press('Turn on protection');
  expect(enable).toHaveBeenCalledTimes(2);
 });
 it('protection was on and only its fees are short: Add fees comes back, and one press is one request',async()=>{
  read.mockImplementation(async()=>({...plan,lastEnable:'confirmed'}));
  await open();await press('Add fees');
  expect(text()).toContain('Protection isn’t on yet.');expect(button('Add fees')).toBeUndefined();
  read.mockImplementation(async()=>({...plan,revision:'r2',lastEnable:'confirmed'}));
  await press('Check again');
  expect(text()).toContain('Your protection wallet needs fees.');expect(enable).toHaveBeenCalledOnce();
  await press('Add fees');
  expect(enable).toHaveBeenCalledTimes(2);
 });
 const short={...plan,revision:'r2',available:false,route:'operator_recovery',operatorFunding:{address:'0x'+'6'.repeat(40),shortfallBaseUnits:'2000000000000000'}};
 it('the agent’s wallet is short: its address and amount show with no Approve; topped up, Approve waits for the press',async()=>{
  await refuseOnce();
  read.mockImplementation(async()=>short);
  await press('Check again');
  expect(text()).not.toContain('Protection isn’t on yet.');
  expect(text()).toContain('Add to your agent’s wallet');expect(text()).toContain('0x'+'6'.repeat(40));expect(text()).toContain('0.002');
  expect(button(APPROVE)).toBeUndefined();
  read.mockImplementation(async()=>({...plan,revision:'r3'}));
  await act(async()=>{await vi.advanceTimersByTimeAsync(WAITING_GAS_RECHECK_MS+1_000);});await settle();
  expect(button(APPROVE)).toBeTruthy();expect(enable).toHaveBeenCalledOnce();
 });
 it.each(['pending','unknown'] as const)('a short agent’s wallet doesn’t clear the card while a request may still go through (%s)',async lastEnable=>{
  await refuseOnce();
  read.mockImplementation(async()=>({...short,lastEnable}));
  await press('Check again');
  expect(text()).toContain('Protection isn’t on yet.');expect(button(APPROVE)).toBeUndefined();expect(enable).toHaveBeenCalledOnce();
 });
 it('waiting for gas stays the quiet wait: Check now brings no Approve',async()=>{
  enable=vi.fn(async()=>({})).mockRejectedValueOnce(refused('protection_waiting_for_gas',{retry:true}));
  await open();await press(APPROVE);
  expect(text()).toContain('This page checks again by itself.');
  await press('Check now');
  expect(text()).toContain('This page checks again by itself.');expect(button(APPROVE)).toBeUndefined();expect(enable).toHaveBeenCalledOnce();
 });
});
