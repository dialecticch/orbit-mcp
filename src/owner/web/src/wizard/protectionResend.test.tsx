import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import type {LiveSetupContext,GuardianFundingPlan} from './setupIntegration';
vi.mock('../api',()=>({getReviewedBatchStatus:vi.fn(async()=>({local_root_active:true})),consoleCall:vi.fn(async()=>({})),refusalData:()=>null}));
const status=vi.hoisted(()=>({now:'needs_funding'}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn(async()=>({protection:{status:status.now}}))}));
vi.mock('./setupIntegration',()=>({exactExecution:()=>true}));
vi.mock('./setupReads',async original=>({readSafeFunding:async()=>({}),readProtection:async()=>({}),guardianPlanMatches:(await original<typeof import('./setupReads')>()).guardianPlanMatches,setupReady:()=>false,protectionReady:()=>false,initialPrompts:[],bridgePrompt:()=>null}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
vi.mock('./RecoveryBackup',()=>({RecoveryBackup:()=>null,backupHoldsSetup:()=>false,backupAskedAfterSetup:()=>false}));
const {SetupFunding,SetupProtection,GuardianPlanView,PENDING_PATIENCE_MS}=await import('./SetupFunding');
const {createSetupTransports}=await import('./productionSetupTransport');
const {PENDING_TRANSFER_LINE,RESEND_HINT,SEE_TRANSFER,NOT_ON_YET_TITLE,NOT_SENT_LINE,NOT_SENT_HINT,UNCONFIRMED_LINE,UNCONFIRMED_HINT}=await import('./openTransfer');

// The network can refuse the payment for the protection wallet's fees. Orbit then keeps it open: the plan reads pending with
// its hash, and never `available`. Check again has to reach Orbit all the same, once per press and only for that payment,
// and the page says "on their way" only when the network has it.
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const hash='0x'+'a'.repeat(64);
const ready={scope,revision:'r1',available:true,lastEnable:'none',route:'operator_native',already_approved_by:null,sourceAddress:'0x'+'2'.repeat(40),guardianAddress:'0x'+'3'.repeat(40),nativeSymbol:'ETH',amountBaseUnits:'100',operatorBalanceBaseUnits:'1000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready'} as unknown as GuardianFundingPlan;
const open=(transfer_state?:unknown,more:object={})=>({...ready,available:false,lastEnable:'pending',lastEnableRevision:'r1',transactionHash:hash,...(transfer_state===undefined?{}:{transfer_state}),...more}) as unknown as GuardianFundingPlan;
let view:ReactTestRenderer;
const store=new Map<string,string>();
beforeEach(()=>{store.clear();status.now='needs_funding';vi.stubGlobal('sessionStorage',{getItem:(k:string)=>store.get(k)??null,setItem:(k:string,v:string)=>void store.set(k,v),removeItem:(k:string)=>void store.delete(k)});});
afterEach(async()=>{await act(async()=>view?.unmount());vi.unstubAllGlobals();});
const settle=async()=>{for(let i=0;i<10;i++)await act(async()=>{await Promise.resolve();});};
type Protection={plan:(...a:unknown[])=>Promise<GuardianFundingPlan>;enable:(...a:unknown[])=>Promise<unknown>};
/** The page's own transport over a stand-in Orbit: `plan` and `enable` answer its requests, so what's counted is what Orbit
 *  is asked. An answer that names no plan is the plan as last read. */
const overHttp=(orbit:Protection)=>{
 let last:unknown;
 const reply=(value:unknown,status=200)=>new Response(JSON.stringify(value),{status});
 return createSetupTransports('test',(async(path:string,init:RequestInit)=>{
  const body=JSON.parse(String(init.body));
  if(path==='/api/console/get_protection_plan')return reply(last=await orbit.plan());
  if(path!=='/api/console/enable_guardian_protection')throw new Error(`unexpected ${path}`);
  try{const said=await orbit.enable(undefined,body) as {scope?:unknown};return reply(said?.scope?said:last);}
  catch(e){const {status,data}=e as {status?:number;data?:unknown};if(!status)throw e;return reply({error:'refused',data},status);}
 }) as unknown as typeof fetch).protection;
};
const live={recheck:()=>{},status:{protection:{get status(){return status.now;},chain:'base'}}} as unknown as LiveSetupContext;
const surfaces:Record<string,(p:Protection)=>JSX.Element>={
 'first setup':p=><SetupFunding context={{chain:'base',chainId:8453,destination:scope}} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:8453,safe_tx_hash:'0x'+'4'.repeat(64)}} live={live} protection={p as never} token="" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>,
 'an added network':p=><SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={live} protection={p as never} navigate={()=>{}}/>,
};
const text=()=>JSON.stringify(view.toJSON());
const button=(label:string)=>view.root.findAllByType('button').find(b=>b.children.join('')===label);
const waitedLong=()=>store.set(`orbit:protection-pending-seen:${hash}`,String(Date.now()-PENDING_PATIENCE_MS-1000));
const card=(plan:GuardianFundingPlan)=>renderToStaticMarkup(<GuardianPlanView plan={plan} busy={false} pending onEnable={()=>{}} onCheck={()=>{}} onResend={()=>{}}/>);

describe('what the page says about an open payment',()=>{
 it('the network doesn’t know it: nothing is on its way, and the same payment is sent again',()=>{
  const html=card(open('not_on_network'));
  for(const said of [NOT_ON_YET_TITLE,NOT_SENT_LINE,NOT_SENT_HINT])expect(html).toContain(said);
  for(const never of ['on their way','on its way','higher network fee','Turning on protection.',SEE_TRANSFER])expect(html).not.toContain(never);
 });
 it('the network has it: on its way, with the link and the higher fee',()=>{
  const html=card(open('on_network'));
  for(const said of [PENDING_TRANSFER_LINE,RESEND_HINT,SEE_TRANSFER])expect(html).toContain(said);
  for(const never of [NOT_ON_YET_TITLE,NOT_SENT_LINE,UNCONFIRMED_LINE])expect(html).not.toContain(never);
 });
 it.each([['unconfirmed'],[undefined],[null],['something new']])('not certain (%s): not confirmed yet, never on its way',state=>{
  const html=card(open(state));
  for(const said of [NOT_ON_YET_TITLE,UNCONFIRMED_LINE,UNCONFIRMED_HINT])expect(html).toContain(said);
  for(const never of ['Turning on protection.','on their way','on its way','higher network fee',NOT_SENT_LINE])expect(html).not.toContain(never);
 });
});

describe.each(Object.keys(surfaces))('%s',name=>{
 let protection:Protection;
 const mount=async(p:Protection)=>{protection=overHttp(p) as unknown as Protection;await act(async()=>{view=create(surfaces[name](protection));});await settle();};
 const again=async()=>{await act(async()=>{view.update(surfaces[name](protection));});await settle();};
 const press=async(label:string)=>{await act(async()=>{button(label)!.props.onClick();});await settle();};

 it('offers the resend at once when the network doesn’t know the payment',async()=>{
  const enable=vi.fn(async()=>({}));await mount({plan:vi.fn(async()=>open('not_on_network')),enable});
  expect(text()).toContain(NOT_SENT_LINE);expect(text()).not.toContain('Finishing your setup.');
  expect(enable).not.toHaveBeenCalled();
 });

 it.each([['on_network'],['unconfirmed'],[undefined]])('waits before it shows a payment that is %s',async state=>{
  const enable=vi.fn(async()=>({}));await mount({plan:vi.fn(async()=>open(state)),enable});
  expect(text()).toContain('Finishing your setup.');expect(enable).not.toHaveBeenCalled();
 });

 it.each([['not_on_network'],['on_network'],['unconfirmed'],[undefined]])('Check again reads first, then asks Orbit once (%s)',async state=>{
  waitedLong();const order:string[]=[];
  const plan=vi.fn(async()=>{order.push('read');return open(state);}),enable=vi.fn(async(..._a:unknown[])=>{order.push('send');return {};});
  await mount({plan,enable});order.length=0;
  await press('Check again');
  expect(enable).toHaveBeenCalledOnce();expect(enable.mock.calls[0][1]).toMatchObject({revision:'r1'});
  expect(order.slice(0,2)).toEqual(['read','send']);
 });

 it('takes an answer that already names a newer plan as sent',async()=>{
  waitedLong();const enable=vi.fn(async(..._a:unknown[])=>open('on_network',{revision:'r2'}));
  await mount({plan:vi.fn(async()=>open('not_on_network')),enable});await press('Check again');
  expect(enable).toHaveBeenCalledOnce();expect(text()).not.toContain('That step did not complete.');
 });

 it('sends one request for a double press',async()=>{
  waitedLong();let answer=(_:unknown)=>{};
  const enable=vi.fn(()=>new Promise(r=>{answer=r;}));await mount({plan:vi.fn(async()=>open('not_on_network')),enable});
  const pressed=button('Check again')!.props.onClick;
  await act(async()=>{pressed();pressed();});await settle();
  await act(async()=>{pressed();});await settle();
  expect(enable).toHaveBeenCalledOnce();
  // Until Orbit answers, the button says so and takes no press.
  expect(button('Check again')).toBeUndefined();expect(button('Checking…')!.props.disabled).toBe(true);
  await act(async()=>{answer({});});await settle();expect(enable).toHaveBeenCalledOnce();expect(button('Check again')!.props.disabled).toBe(false);
 });

 it.each([
  ['was refused in the meantime',{...ready,lastEnable:'refused',lastEnableRevision:'r1'}],
  ['is settled',{...ready,lastEnable:'none',lastEnableRevision:'r1'}],
  ['belongs to another plan now',open('not_on_network',{revision:'r2'})],
  ['has no known outcome',{...open(),lastEnable:'unknown',transactionHash:undefined}],
 ])('a resend never becomes a first request: the payment %s',async(_what,next)=>{
  waitedLong();let now=open('not_on_network');
  const enable=vi.fn(async()=>({}));await mount({plan:vi.fn(async()=>now),enable});
  now=next as GuardianFundingPlan;await press('Check again');
  expect(enable).not.toHaveBeenCalled();expect(text()).not.toContain('That step did not complete.');
 });

 it('a first request still needs an available plan, on the screen and in the read before it',async()=>{
  let now=ready;const enable=vi.fn(async()=>({}));await mount({plan:vi.fn(async()=>now),enable});
  now={...ready,available:false} as GuardianFundingPlan;
  await press('Approve and turn on protection');
  expect(enable).not.toHaveBeenCalled();
  // Stopped before the attempt: no error, and nothing is marked as sent.
  expect(text()).not.toContain('That step did not complete.');expect([...store.keys()].filter(k=>k.startsWith('orbit:setup-enable:'))).toEqual([]);
  const again=button('Approve and turn on protection');if(again)await press('Approve and turn on protection');
  expect(enable).not.toHaveBeenCalled();
 });

 // Once the payment has arrived, Orbit's next plan has nothing left to send and is started once, by the page.
 const arrived={...ready,revision:'r2',route:'already_funded',already_approved_by:'nothing_to_send',amountBaseUnits:'0',lastEnable:'confirmed',lastEnableRevision:'r1'} as unknown as GuardianFundingPlan;
 const started=()=>{status.now='needs_watchdog';};
 it('turns protection on by itself once the re-sent payment has arrived',async()=>{
  waitedLong();let now=open('not_on_network');const enable=vi.fn(async(..._a:unknown[])=>({}));await mount({plan:vi.fn(async()=>now),enable});
  now=arrived;started();await press('Check again');await again();
  expect(enable.mock.calls.map(c=>(c[1] as GuardianFundingPlan).revision)).toEqual(['r2']);
 });
 it('also when the page was reloaded while the payment was open',async()=>{
  store.set(`orbit:setup-enable:${scope.safe}:${scope.chainId}:${scope.address}`,JSON.stringify({revision:'r1'}));started();
  const enable=vi.fn(async(..._a:unknown[])=>({}));await mount({plan:vi.fn(async()=>arrived),enable});await again();
  expect(enable.mock.calls.map(c=>(c[1] as GuardianFundingPlan).revision)).toEqual(['r2']);
 });
 it.each([['refused',{status:400,data:{code:'protection_not_turned_on'}}],['without an answer',{}]])('also after a resend that came back %s',async(_how,fault)=>{
  waitedLong();let now=open('not_on_network');const enable=vi.fn(async(..._a:unknown[])=>({}));
  enable.mockImplementationOnce(async()=>{throw Object.assign(new Error('no'),fault);});
  await mount({plan:vi.fn(async()=>now),enable});await press('Check again');expect(enable).toHaveBeenCalledOnce();
  now=arrived;started();await press('Check again');await again();
  expect(enable.mock.calls.map(c=>(c[1] as GuardianFundingPlan).revision)).toEqual(['r1','r2']);
  expect(text()).not.toContain('That step did not complete.');
 });

 const wait=async(ms:number)=>{for(let t=0;t<ms;t+=5_000){await act(async()=>{vi.advanceTimersByTime(5_000);});await settle();}};
 it('sends nothing without a press, however long the payment stays open',async()=>{
  vi.useFakeTimers();try{
   const enable=vi.fn(async()=>({})),plan=vi.fn(async()=>open('not_on_network'));await mount({plan,enable});
   const before=plan.mock.calls.length;await wait(300_000);
   expect(plan.mock.calls.length).toBeGreaterThan(before+5);expect(enable).not.toHaveBeenCalled();
  }finally{vi.useRealTimers();}
 });
 it('after a failed resend the payment can still arrive: protection turns on without another press',async()=>{
  vi.useFakeTimers();try{
   let now=open('not_on_network');const enable=vi.fn(async(..._a:unknown[])=>({}));enable.mockImplementationOnce(async()=>{throw new Error('no');});
   await mount({plan:vi.fn(async()=>now),enable});await press('Check again');expect(text()).toContain('Orbit couldn’t confirm that step');
   now=arrived;started();await again();await wait(60_000);
   expect(enable.mock.calls.map(c=>(c[1] as GuardianFundingPlan).revision)).toEqual(['r1','r2']);
   expect(text()).not.toContain('Orbit couldn’t confirm that step');
  }finally{vi.useRealTimers();}
 });
 it('a plan shown as not available starts nothing, even when a new read would allow it',async()=>{
  let now={...ready,available:false} as GuardianFundingPlan;const enable=vi.fn(async()=>({}));await mount({plan:vi.fn(async()=>now),enable});
  now=ready;const shown=button('Approve and turn on protection');expect(shown).toBeDefined();
  await act(async()=>{shown!.props.onClick();});await settle();
  expect(enable).not.toHaveBeenCalled();
 });

 it('a refused resend keeps the payment’s card and its button',async()=>{
  waitedLong();const enable=vi.fn(async()=>{throw Object.assign(new Error('no'),{status:400,data:{code:'protection_not_turned_on',owner_words:'Protection couldn’t be turned on just now.'}});});
  await mount({plan:vi.fn(async()=>open('not_on_network')),enable});
  await press('Check again');
  expect(enable).toHaveBeenCalledOnce();expect(text()).toContain(NOT_SENT_LINE);
  expect(view.root.findAll(n=>n.props['data-enable']==='refused')).toHaveLength(0);
  await press('Check again');expect(enable).toHaveBeenCalledTimes(2);
 });
});
