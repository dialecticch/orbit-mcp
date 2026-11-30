// Discard removes a plan payment that hasn't started (nothing approved on chain, nothing collected). One that has started
// stays, and the page says what waits and the one step that finishes it. A new plan held by an earlier payment says the same
// step on Change plan, never "Try again in a moment".
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {renderToStaticMarkup} from 'react-dom/server';
import {consoleCall} from '../api';
import type {ChangePlan,PendingChanges} from '../contracts/v015';
type Item=PendingChanges['checkouts'][number]['items'][number];
import {checkoutScope} from './checkoutHost';
import {trayPlan} from './changesModel';
import {ChangesPage,PLAN_STARTED_WORDS,type TrayRead} from './ChangesPage';
import {ChangePlanView} from './BillingPage';
import {EARLIER_PAYMENT_WORDS,PREPARE_TROUBLE,startPlanApproval} from './planApproval';
import type {PaymentCall} from './subscriptionPayment';
import type {SafeScope} from './ownerNavigation';
import type {Plans} from '../contracts/v015';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getProposal:vi.fn(async()=>{throw new Error('not in these tests');}),rejectProposal:vi.fn(),getBillingRead:vi.fn(async()=>{throw new Error('no billing in these tests');})}));

const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')}];
const sb=checkoutScope(base,safes[0].module);
/** A tray with one plan payment (revision 5), its wait the only step. */
const pending=(items:Item[]=[{item_id:'i-sub',kind:'subscription'}]):PendingChanges=>({mandate:[],
 checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:5,digest:hash('a'),items,review_id:null,proposal_status:null}],total:items.length});
const plan=(state:'pending'|'active',extra:ChangePlan['steps']=[]):ChangePlan=>({pending_total:1+extra.length,steps:[...extra,
 {id:'activating:base-safe',kind:'wait',network:'base',safe:base.safe,title:'Activating your plan',after:[],reason_code:'plan_activating',state,
  items:[{source:'checkout',item_id:'i-sub',label:'subscription',before:null,after:null}]}]});
const empty:TrayRead={pending:{mandate:[],checkouts:[],total:0},plan:trayPlan({mandate:[],checkouts:[],total:0},{pending_total:0,steps:[]}),partial:false};

let renderer:ReactTestRenderer|undefined;
beforeEach(()=>{vi.clearAllMocks();const m=new Map<string,string>();vi.stubGlobal('localStorage',{getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)});vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));});
afterEach(async()=>{await act(async()=>{renderer?.unmount();});renderer=undefined;vi.unstubAllGlobals();});
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<20;n++)await Promise.resolve();});}
const text=()=>JSON.stringify(renderer!.toJSON());
const buttons=(label:string)=>renderer!.root.findAllByType('button').filter(b=>b.children.join('')===label||b.props['aria-label']===label);
const press=async(label:string)=>{const b=buttons(label);expect(b.length,label).toBeGreaterThan(0);await flush(()=>b[b.length-1].props.onClick());};
const removals=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='update_checkout_draft').map(c=>(c[1] as {expected_revision:number;change:{kind:string;item_id:string}}));

describe('N-S9: discarding a plan payment',()=>{
 it('removes a plan payment that hasn’t started: the confirmation’s Discard all sends the removal and the tray empties',async()=>{
  let reads=0;
  const read=vi.fn(async():Promise<TrayRead>=>reads++===0?{pending:pending(),plan:trayPlan(pending(),plan('pending')),partial:false}:empty);
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='update_checkout_draft')return {schema_version:1,scope:sb,revision:6,digest:hash('c'),items:[]};throw new Error(name);});
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  expect(text()).toContain('Activating your plan');
  await press('Discard all');
  // The first press only asks; nothing is removed yet.
  expect(removals()).toEqual([]);
  expect(text()).toContain('Nothing has changed yet, so nothing is undone.');
  await press('Discard all');
  expect(removals()).toEqual([expect.objectContaining({expected_revision:5,change:{kind:'remove',item_id:'i-sub'}})]);
  expect(text()).toContain('Nothing to approve.');
  expect(text()).not.toContain('Activating your plan');
  expect(text()).not.toContain(PLAN_STARTED_WORDS);
 });
 it('keeps a plan payment that has started, says what waits and the one step, and still discards the rest',async()=>{
  const items:Item[]=[{item_id:'i-sub',kind:'subscription'},{item_id:'i-ctl',kind:'module_control'}];
  const other:ChangePlan['steps']=[{id:'safe_transaction:base-safe',kind:'safe_transaction',network:'base',safe:base.safe,title:'Approve your changes on Base',after:[],reason_code:'checkout_draft',state:'pending',registration:'registered',
   items:[{source:'checkout',item_id:'i-ctl',label:'module_control',before:null,after:null}]}];
  const read=vi.fn(async():Promise<TrayRead>=>({pending:pending(items),plan:trayPlan(pending(items),plan('active',other)),partial:false}));
  vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='update_checkout_draft')return {schema_version:1,scope:sb,revision:6,digest:hash('c'),items:[]};throw new Error(name);});
  await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});
  // Its own × says why instead of removing it.
  await press('Remove Let your wallet pay for your plan');
  expect(removals()).toEqual([]);
  expect(text()).toContain(PLAN_STARTED_WORDS);
  await press('Discard all');
  expect(text()).toContain('Your plan payment has already started, so it stays.');
  expect(text()).not.toContain('nothing is undone');
  await press('Discard all');
  expect(removals().map(r=>r.change.item_id)).toEqual(['i-ctl']);
  const t=text();
  expect(t).toContain('Tell your agent: “Finish my plan payment.”');
  for(const w of ['Try again','try again','reconcile','Reconcile','collection'])expect(t).not.toContain(w);
 });
});

describe('N-S9: a new plan held by an earlier payment',()=>{
 const scope=base;
 it('Orbit’s typed refusal is its own state, never "trouble"',async()=>{
  const refused=Object.assign(new Error('REFUSED: an earlier pro plan payment from this Safe isn’t confirmed yet'),{status:400,data:{code:'earlier_payment_unconfirmed',tier:'pro',next:{tool:'get_billing_status'}}});
  const call=vi.fn(async()=>{throw refused;});
  expect(await startPlanApproval(scope,'basic',vi.fn(),{call:call as unknown as PaymentCall})).toEqual({state:'earlier_payment'});
  // Another refusal is still plain trouble.
  const broken=vi.fn(async()=>{throw new Error('The signed payment terms are incomplete.');});
  expect(await startPlanApproval(scope,'basic',vi.fn(),{call:broken as unknown as PaymentCall})).toEqual({state:'trouble'});
 });
 it('Change plan names what waits and the one step, with no "Try again"',()=>{
  const tiers:Plans['tiers']=[{id:'free',rank:0,amount:null,token_symbol:'USDC',period_s:null},{id:'basic',rank:1,amount:'0.002',token_symbol:'USDC',period_s:172800}];
  const plans:Plans={tiers,source:'signed_catalog',current:{tier:'free',state:'ended',next_payment_due:null} as never,packages:[]};
  const html=renderToStaticMarkup(<ChangePlanView plans={{available:true,data:plans}} billing={null} usdc="5" pick="basic" onPick={()=>{}} onBack={()=>{}} onContinue={()=>{}} onRenewal={()=>{}} onRetry={()=>{}} safe="base-safe" approval={{state:'earlier_payment'}} onApprovalRetry={()=>{}}/>);
  const t=html.replace(/<[^>]+>/g,' ').replace(/\s+/g,' ');
  expect(t).toContain(EARLIER_PAYMENT_WORDS);
  expect(EARLIER_PAYMENT_WORDS).toContain('Tell your agent: “Finish my plan payment.”');
  expect(t).not.toContain(PREPARE_TROUBLE);
  expect(t).not.toMatch(/Try again|try again in a moment|reconcile|collection|HTTP|\{/i);
 });
});
