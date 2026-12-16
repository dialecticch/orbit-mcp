import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall,getTimeline,type BillingStatus} from '../api';
import type {ChangePlan,PendingChanges} from '../contracts/v015';
import type {CheckoutDraft} from './PendingChangesPanel';
import {checkoutScope} from './checkoutHost';
import {trayPlan} from './changesModel';
import {ChangesPage,TRAY_RECHECK_MS,type TrayRead} from './ChangesPage';
import {paidAmount,planActivated} from './subscriptionPayment';
import type {SafeScope} from './ownerNavigation';

// After Change plan → Upgrade → Continue, the wait step re-reads billing by itself and, only on a confirmed active PAID plan for
// this Safe and tier, shows a confirmation and clears the paid item.
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getTimeline:vi.fn(async()=>{throw new Error('no activity in this test');}),getProposal:vi.fn(async()=>{throw new Error('not in these tests');}),rejectProposal:vi.fn(),getBillingRead:vi.fn(async()=>{throw new Error('no billing read in these tests');})}));
vi.mock('../components/SignCeremony',()=>({SignCeremony:()=><p>Sign ceremony</p>}));
vi.mock('../wizard/ProposerApprove',()=>({ProposerApprove:(p:{label:string})=><button type="button">{p.label}</button>}));

const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')}];
const sb=checkoutScope(base,safes[0].module);
const DAY=86_400_000;
const iso=(ms:number)=>new Date(ms).toISOString();

const subDraft=(tier:string,payerSafe=base.safe):CheckoutDraft=>({schema_version:1,scope:sb,revision:5,digest:hash('a'),items:[{id:'i-sub',intent:{kind:'subscription',tier,
 payment:{payer:{safe:payerSafe,chain:'base',chain_id:8453,safe_address:base.address,module_address:sb.module},quote_digest:'d'.repeat(64)}}}]});
const emptyDraft:CheckoutDraft={schema_version:1,scope:sb,revision:6,digest:hash('b'),items:[]};
const pending:PendingChanges={mandate:[],checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:5,digest:hash('a'),items:[{item_id:'i-sub',kind:'subscription'}],review_id:null,proposal_status:null}],total:1};
const waitPlan:ChangePlan={pending_total:1,steps:[{id:`activating:${base.safe}`,kind:'wait',network:'base',safe:base.safe,title:'Activating your plan',after:[],reason_code:'plan_activating',state:'active',items:[{source:'checkout',item_id:'i-sub',label:'subscription',before:null,after:null}]}]};
const empty:PendingChanges={mandate:[],checkouts:[],total:0};

/** get_billing_status for `safe`: `tier` active and paid, the next payment due in the future. */
function billing({tier='pro',safe=base.safe,safeAddress=base.address,rank,granted=false,due=Date.now()+30*DAY}:{tier?:string;safe?:string;safeAddress?:string;rank?:number;granted?:boolean;due?:number}={}):BillingStatus {
 const r=rank??(tier==='pro'?2:1);
 return {safe,safe_source:'config',safe_address:safeAddress,curators:[{curator:'dialectic',package_id:'dialectic/plan',endpoint:'https://curator.example',read:'reported',safe_binding:{matches:true},
  package_access:{status:'verified',rank:r},payment_progress:{state:'active'},
  billing:{layers:granted?[]:[{tier,rank:r,state:'current',entitled:true,last_payment_at:iso(Date.now()-60_000),next_payment_due:iso(due)}]}}]} as BillingStatus;
}
const paymentRow=(tier='pro',amount:string|null='200.00')=>({id:'pay-1',time:Math.floor(Date.now()/1000),category:'payment' as const,title:`Paid for ${tier}`,line:'',network:'base',
 technical:{curator:'dialectic',tier,state:'active',source:'curator_response',tx_hash:hash('c'),note:null,amount,token_symbol:'USDC',payer_safe:base.safe}});

let renderer:ReactTestRenderer|undefined,cleared=false;
const store=()=>{const m=new Map<string,string>();return {getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)};};
beforeEach(()=>{vi.clearAllMocks();cleared=false;vi.stubGlobal('localStorage',store());vi.stubGlobal('sessionStorage',store());vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));});
afterEach(async()=>{await act(async()=>{renderer?.unmount();});renderer=undefined;vi.useRealTimers();vi.unstubAllGlobals();});
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<30;n++)await Promise.resolve();});}
const text=()=>JSON.stringify(renderer!.toJSON());
const read=vi.fn(async():Promise<TrayRead>=>cleared?{pending:empty,plan:trayPlan(empty,null),partial:false}:{pending,plan:trayPlan(pending,waitPlan),partial:false});
function backend(draft:CheckoutDraft,status:()=>BillingStatus|Promise<BillingStatus>){
 vi.mocked(consoleCall).mockImplementation(async(name:string,input?:unknown)=>{
  switch(name){
   case 'get_checkout_draft':return cleared?emptyDraft:draft;
   case 'get_billing_status':return status();
   case 'update_checkout_draft':{const c=(input as {change:{kind:string;item_id:string}}).change;if(c.kind==='remove'&&c.item_id==='i-sub')cleared=true;return emptyDraft;}
  }
  throw new Error(name);
 });
}
const mount=async(navigate=vi.fn())=>{await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={navigate} read={read}/>);});await flush();await flush();return navigate;};
const billingCalls=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='get_billing_status');
const removals=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='update_checkout_draft');

describe('what counts as the plan being on (pure)',()=>{
 it('a paid, active plan for this Safe and tier',()=>{
  const ok=planActivated(billing(),base,'pro');
  expect(ok).toMatchObject({tier:'pro'});
  expect(ok?.nextPaymentDue).toBeTruthy();
  expect(planActivated(billing({tier:'basic'}),base,'basic')).toMatchObject({tier:'basic'});
 });
 it('never another tier, another Safe, a grant, a renewal still due or an unreadable state',()=>{
  expect(planActivated(billing({tier:'basic'}),base,'pro')).toBeNull();
  expect(planActivated(billing({safe:'other-safe'}),base,'pro')).toBeNull();
  expect(planActivated(billing({safeAddress:address('9')}),base,'pro')).toBeNull();
  expect(planActivated(billing({granted:true}),base,'pro')).toBeNull();
  expect(planActivated(billing({due:Date.now()-DAY}),base,'pro')).toBeNull();
  expect(planActivated(null,base,'pro')).toBeNull();
  expect(planActivated({...billing(),curators:[{...billing().curators[0],package_access:{status:'unknown'}}]},base,'pro')).toBeNull();
  expect(planActivated(billing(),base,'free')).toBeNull();
 });
 it('the amount comes only from this payment’s Activity row',()=>{
  const lastPaid=billing().curators[0].billing!.layers![0].last_payment_at!;
  expect(paidAmount([paymentRow()],base.safe,'pro',lastPaid)).toEqual({amount:'200',token:'USDC'});
  expect(paidAmount([paymentRow('basic')],base.safe,'pro',lastPaid)).toBeNull();
  expect(paidAmount([paymentRow('pro',null)],base.safe,'pro',lastPaid)).toBeNull();
  expect(paidAmount([{...paymentRow(),time:Math.floor(Date.parse(lastPaid)/1000)-3600}],base.safe,'pro',lastPaid)).toBeNull();
  expect(paidAmount([{...paymentRow(),technical:{...paymentRow().technical,payer_safe:'other-safe'}}],base.safe,'pro',lastPaid)).toBeNull();
 });
});

describe('the activating step notices the plan by itself',()=>{
 it('active Pro: the confirmation replaces the spinner, the paid item leaves the tray, Done goes to Billing',async()=>{
  vi.mocked(getTimeline).mockResolvedValue({entries:[paymentRow()]} as never);
  backend(subDraft('pro'),()=>billing());
  const navigate=await mount();
  expect(billingCalls()[0]?.[1]).toEqual({safe:base.safe,refresh_index:true});
  expect(text()).toContain('You’re on Pro');
  expect(text()).toContain('200 USDC');
  expect(text()).toContain('Next payment');
  expect(text()).not.toContain('payment due');
  expect(text()).not.toContain('Activating your plan');
  expect(removals()).toHaveLength(1);
  expect(removals()[0][1]).toMatchObject({expected_revision:5,change:{kind:'remove',item_id:'i-sub'}});
  expect(cleared).toBe(true);
  const done=renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Done');
  expect(done).toHaveLength(1);
  await flush(()=>done[0].props.onClick());
  expect(navigate).toHaveBeenCalledWith({page:'billing'});
 });
 it('active Basic: the same, with Basic’s name, and no amount when Activity doesn’t have it',async()=>{
  backend(subDraft('basic'),()=>billing({tier:'basic'}));
  await mount();
  expect(text()).toContain('You’re on Basic');
  expect(text()).not.toContain('USDC');
  expect(cleared).toBe(true);
 });
 it('a failed read keeps waiting, says the agent makes the payment, and clears nothing',async()=>{
  backend(subDraft('pro'),()=>{throw new Error('curator unreachable');});
  await mount();
  const start=renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start');
  expect(start).toHaveLength(1);
  await flush(()=>start[0].props.onClick());await flush();
  expect(text()).toContain('Activating your plan');
  expect(text()).toContain('tell your agent: “Finish my plan payment.”');
  expect(text()).not.toContain('You’re on');
  expect(removals()).toHaveLength(0);
 });
 it('active, but for another tier or another Safe: still waiting',async()=>{
  backend(subDraft('pro'),()=>billing({tier:'basic'}));
  await mount();
  expect(text()).not.toContain('You’re on');
  expect(text()).toContain('Activating your plan');
  await flush(()=>{renderer!.unmount();renderer=undefined;});
  backend(subDraft('pro'),()=>billing({safe:'other-safe'}));
  await mount();
  expect(text()).not.toContain('You’re on');
  // A paid item staged for another payer is not this Safe's plan either.
  await flush(()=>{renderer!.unmount();renderer=undefined;});
  backend(subDraft('pro','other-safe'),()=>billing());
  await mount();
  expect(text()).not.toContain('You’re on');
  expect(removals()).toHaveLength(0);
 });
 it('with a paid install still waiting behind the plan, the one button carries on in the tray',async()=>{
  const after:PendingChanges={mandate:[],checkouts:[{...pending.checkouts[0],revision:6,digest:hash('b'),items:[{item_id:'i-pkg',kind:'permission_root'}]}],total:1};
  const afterPlan:ChangePlan={pending_total:1,steps:[{id:`safe_transaction:${base.safe}`,kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve your changes on Base',after:[],reason_code:'checkout_draft',state:'active',items:[{source:'checkout',item_id:'i-pkg',label:'permission_root',before:null,after:null}]}]};
  const both:ChangePlan={pending_total:2,steps:[waitPlan.steps[0],{...afterPlan.steps[0],after:[waitPlan.steps[0].id],state:'pending'}]};
  const twoItems:PendingChanges={...pending,checkouts:[{...pending.checkouts[0],items:[...pending.checkouts[0].items,{item_id:'i-pkg',kind:'permission_root'}]}],total:2};
  const read2=vi.fn(async():Promise<TrayRead>=>cleared?{pending:after,plan:trayPlan(after,afterPlan),partial:false}:{pending:twoItems,plan:trayPlan(twoItems,both),partial:false});
  backend(subDraft('pro'),()=>billing());
  const navigate=vi.fn();
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={navigate} read={read2}/>);});await flush();await flush();
  expect(text()).toContain('You’re on Pro');
  const go=renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Continue');
  expect(go).toHaveLength(1);
  expect(renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Done')).toHaveLength(0);
  await flush(()=>go[0].props.onClick());await flush();
  expect(navigate).not.toHaveBeenCalled();
  expect(text()).toContain('Approve your changes on Base');
  expect(text()).not.toContain('You’re on Pro');
 });
 // The Activity row can land after the plan is on; the amount still shows.
 it('re-checks Activity for the amount on the same cadence, and never shows a catalog price',async()=>{
  vi.useFakeTimers({toFake:['setInterval','clearInterval','setTimeout','clearTimeout']});
  let rows:ReturnType<typeof paymentRow>[]=[];
  vi.mocked(getTimeline).mockImplementation(async()=>({entries:rows}) as never);
  backend(subDraft('pro'),()=>billing());
  await mount();
  expect(text()).toContain('You’re on Pro');
  expect(text()).not.toContain('USDC');
  const reads=vi.mocked(getTimeline).mock.calls.length;
  rows=[paymentRow('pro','200.00')];
  await flush(()=>{vi.advanceTimersByTime(TRAY_RECHECK_MS);});
  await flush();await flush();
  expect(vi.mocked(getTimeline).mock.calls.length).toBeGreaterThan(reads);
  expect(text()).toContain('200 USDC');
  expect(text()).toContain('You’re on Pro');
  // Found once: no more Activity reads for it.
  const after=vi.mocked(getTimeline).mock.calls.length;
  await flush(()=>{vi.advanceTimersByTime(TRAY_RECHECK_MS*2);});
  await flush();
  expect(vi.mocked(getTimeline).mock.calls.length).toBe(after);
  expect(removals()).toHaveLength(1);
 });
 it('reads billing again on the tray’s own cadence until the plan is on',async()=>{
  vi.useFakeTimers({toFake:['setInterval','clearInterval','setTimeout','clearTimeout']});
  let paid=false;
  backend(subDraft('pro'),()=>paid?billing():billing({tier:'basic'}));
  await mount();
  expect(text()).not.toContain('You’re on');
  const before=billingCalls().length;
  paid=true;
  await flush(()=>{vi.advanceTimersByTime(TRAY_RECHECK_MS);});
  await flush();await flush();
  expect(billingCalls().length).toBeGreaterThan(before);
  expect(text()).toContain('You’re on Pro');
 });
});
