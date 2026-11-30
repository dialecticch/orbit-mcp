// A plan payment the service refused before collecting anything ends the wait: the tray says so in plain words, shows no
// spinner, and goes back to waiting (or to the confirmation) by itself when a later read says so.
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall,type BillingStatus} from '../api';
import type {ChangePlan,PendingChanges} from '../contracts/v015';
import type {CheckoutDraft} from './PendingChangesPanel';
import {checkoutScope} from './checkoutHost';
import {PAID_UNAVAILABLE_REASON,trayPlan} from './changesModel';
import {BLOCKED_WORDS,ChangesPage,TRAY_RECHECK_MS,type TrayRead} from './ChangesPage';
import type {SafeScope} from './ownerNavigation';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getTimeline:vi.fn(async()=>({entries:[]})),getProposal:vi.fn(async()=>{throw new Error('not in these tests');}),rejectProposal:vi.fn(),getBillingRead:vi.fn(async()=>{throw new Error('no billing read in these tests');})}));

const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')}];
const sb=checkoutScope(base,safes[0].module);
const DAY=86_400_000,iso=(ms:number)=>new Date(ms).toISOString();
const draft:CheckoutDraft={schema_version:1,scope:sb,revision:5,digest:hash('a'),items:[{id:'i-sub',intent:{kind:'subscription',tier:'basic',
 payment:{payer:{safe:base.safe,chain:'base',chain_id:8453,safe_address:base.address,module_address:sb.module},quote_digest:'d'.repeat(64)}}}]};
const pending:PendingChanges={mandate:[],checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:5,digest:hash('a'),items:[{item_id:'i-sub',kind:'subscription'}],review_id:null,proposal_status:null}],total:1};
const step=(refused:boolean):ChangePlan=>({pending_total:1,steps:[{id:`activating:${base.safe}`,kind:'wait',network:'base',safe:base.safe,
 title:refused?'Your plan wasn\'t bought':'Activating your plan',after:[],reason_code:refused?'paid_unavailable':'plan_activating',state:refused?'blocked':'active',
 items:[{source:'checkout',item_id:'i-sub',label:'subscription',before:null,after:null}]}]});
const free={safe:base.safe,safe_source:'config',safe_address:base.address,curators:[{curator:'dialectic',package_id:'dialectic/plan',endpoint:'https://curator.example',read:'reported',safe_binding:{matches:true},
 package_access:{status:'verified',rank:0},billing:{layers:[]}}]} as unknown as BillingStatus;
const paid={...free,curators:[{...free.curators[0],package_access:{status:'verified',rank:1},payment_progress:{state:'active'},
 billing:{layers:[{tier:'basic',rank:1,state:'current',entitled:true,last_payment_at:iso(Date.now()-60_000),next_payment_due:iso(Date.now()+2*DAY)}]}}]} as unknown as BillingStatus;

let renderer:ReactTestRenderer|undefined,refused=true,status:BillingStatus=free;
const read=vi.fn(async():Promise<TrayRead>=>({pending,plan:trayPlan(pending,step(refused)),partial:false}));
beforeEach(()=>{vi.clearAllMocks();refused=true;status=free;const m=new Map<string,string>();const s={getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)};
 vi.stubGlobal('localStorage',s);vi.stubGlobal('sessionStorage',s);vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='get_checkout_draft')return draft;if(name==='get_billing_status')return status;if(name==='update_checkout_draft')return {...draft,items:[]};throw new Error(name);});});
afterEach(async()=>{await act(async()=>{renderer?.unmount();});renderer=undefined;vi.useRealTimers();vi.unstubAllGlobals();});
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<30;n++)await Promise.resolve();});}
const text=()=>JSON.stringify(renderer!.toJSON());
const mount=async()=>{await flush(()=>{renderer=create(<ChangesPage scopes={[base]} safes={safes} proposals={[]} navigate={vi.fn()} read={read}/>);});await flush();await flush();};
const tick=async()=>{await act(async()=>{await vi.advanceTimersByTimeAsync(TRAY_RECHECK_MS+10);});await flush();};

describe('a plan payment that was refused before anything was collected',()=>{
 it('says the same plain words the agent was given, with nothing charged, and stops waiting',async()=>{
  await mount();
  const t=text();
  expect(BLOCKED_WORDS[PAID_UNAVAILABLE_REASON]).toBe('Paid plans can’t be bought from this Orbit right now. Your current plan and Free keep working. Nothing was charged.');
  expect(t).toContain(BLOCKED_WORDS[PAID_UNAVAILABLE_REASON]);
  expect(t).not.toContain('Activating your plan');
  expect(t).not.toContain('Orbit is waiting for the payment');
  expect(t).not.toContain('v-spin');
  expect(t).toContain('Stopped');
  expect(t).not.toContain('"Wait"');
  expect(t).not.toContain('Finish my plan payment');
  for(const w of ['paid_unavailable','checkout','curator','HTTP','collect'])expect(t).not.toContain(w);
 });
 it('goes back to waiting by itself once a new attempt is under way, with no reload and no press',async()=>{
  vi.useFakeTimers();
  await mount();
  expect(text()).toContain(BLOCKED_WORDS[PAID_UNAVAILABLE_REASON]);
  refused=false;
  await tick();
  expect(text()).not.toContain(BLOCKED_WORDS[PAID_UNAVAILABLE_REASON]);
  expect(text()).toContain('Activating your plan');
 });
 it('shows the confirmation by itself when the plan turns on after all',async()=>{
  vi.useFakeTimers();
  await mount();
  expect(text()).not.toContain('You’re on');
  status=paid;
  await tick();
  expect(text()).toContain('You’re on Basic');
  expect(text()).not.toContain(BLOCKED_WORDS[PAID_UNAVAILABLE_REASON]);
 });
});
