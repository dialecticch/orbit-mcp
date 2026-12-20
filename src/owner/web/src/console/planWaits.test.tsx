import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {consoleCall} from '../api';
import type {ChangePlan,PendingChanges} from '../contracts/v015';
import type {CheckoutDraft} from './PendingChangesPanel';
import {checkoutScope} from './checkoutHost';
import {trayPlan} from './changesModel';
import {ChangesPage,type TrayRead} from './ChangesPage';
import {planWaitNeeds} from './homeModel';
import type {SafeScope} from './ownerNavigation';

// #378: the plan wait's paste sentence has a Copy button, and Overview lists the wait once per wallet, never beside a renewal.
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(),getTimeline:vi.fn(async()=>{throw new Error('no activity in this test');}),getProposal:vi.fn(async()=>{throw new Error('not in these tests');}),rejectProposal:vi.fn(),getBillingRead:vi.fn(async()=>{throw new Error('no billing read in these tests');})}));
vi.mock('../components/SignCeremony',()=>({SignCeremony:()=><p>Sign ceremony</p>}));
vi.mock('../wizard/ProposerApprove',()=>({ProposerApprove:(p:{label:string})=><button type="button">{p.label}</button>}));

const address=(n:string)=>'0x'+n.repeat(40),hash=(n:string)=>'0x'+n.repeat(64);
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:address('1')};
const safes=[{name:base.safe,chain:'base',safe:base.address,module:address('3')}];
const sb=checkoutScope(base,safes[0].module);

const subDraft=(tier:string,payerSafe=base.safe):CheckoutDraft=>({schema_version:1,scope:sb,revision:5,digest:hash('a'),items:[{id:'i-sub',intent:{kind:'subscription',tier,
 payment:{payer:{safe:payerSafe,chain:'base',chain_id:8453,safe_address:base.address,module_address:sb.module},quote_digest:'d'.repeat(64)}}}]});
const emptyDraft:CheckoutDraft={schema_version:1,scope:sb,revision:6,digest:hash('b'),items:[]};
const pending:PendingChanges={mandate:[],checkouts:[{safe:base.safe,network:'base',chain_id:8453,revision:5,digest:hash('a'),items:[{item_id:'i-sub',kind:'subscription'}],review_id:null,proposal_status:null}],total:1};
const waitPlan:ChangePlan={pending_total:1,steps:[{id:`activating:${base.safe}`,kind:'wait',network:'base',safe:base.safe,title:'Activating your plan',after:[],reason_code:'plan_activating',state:'active',items:[{source:'checkout',item_id:'i-sub',label:'subscription',before:null,after:null}]}]};
const empty:PendingChanges={mandate:[],checkouts:[],total:0};

let renderer:ReactTestRenderer|undefined,cleared=false;
const store=()=>{const m=new Map<string,string>();return {getItem:(k:string)=>m.get(k)??null,setItem:(k:string,v:string)=>m.set(k,v),removeItem:(k:string)=>m.delete(k)};};
beforeEach(()=>{vi.clearAllMocks();cleared=false;vi.stubGlobal('localStorage',store());vi.stubGlobal('sessionStorage',store());vi.stubGlobal('fetch',vi.fn(()=>{throw new Error('Unexpected live HTTP');}));});
afterEach(async()=>{await act(async()=>{renderer?.unmount();});renderer=undefined;vi.useRealTimers();vi.unstubAllGlobals();});
async function flush(task:()=>void=()=>{}){await act(async()=>{task();for(let n=0;n<30;n++)await Promise.resolve();});}
const text=()=>JSON.stringify(renderer!.toJSON());
type Node={children:(string|Node)[]};
const words=(n:Node):string=>n.children.map(c=>typeof c==='string'?c:words(c)).join('');
const read=vi.fn(async():Promise<TrayRead>=>cleared?{pending:empty,plan:trayPlan(empty,null),partial:false}:{pending,plan:trayPlan(pending,waitPlan),partial:false});
function backend(draft:CheckoutDraft,status:()=>unknown){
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
const removals=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='update_checkout_draft');

describe('the wait step: the sentence to paste, one click to copy (#378 a)',()=>{
 it('shows the note unchanged and a Copy button that copies “Finish my plan payment.”',async()=>{
  const writeText=vi.fn(async()=>{});vi.stubGlobal('navigator',{clipboard:{writeText}});
  backend(subDraft('pro'),()=>{throw new Error('curator unreachable');});
  await mount();
  const start=renderer!.root.findAll(n=>n.type==='button'&&n.children.join('')==='Start');
  await flush(()=>start[0].props.onClick());await flush();
  expect(text()).toContain('Your agent makes this payment. If your plan isn’t active in a few minutes, tell your agent: “Finish my plan payment.” This page updates by itself.');
  const copy=renderer!.root.findAll(n=>n.type==='button'&&words(n as unknown as Node).includes('“Finish my plan payment.”'));
  expect(copy).toHaveLength(1);
  expect(words(copy[0] as unknown as Node)).toBe('“Finish my plan payment.”Copy');
  await flush(()=>copy[0].props.onClick());
  expect(writeText).toHaveBeenCalledWith('Finish my plan payment.');
  expect(words(copy[0] as unknown as Node)).toBe('“Finish my plan payment.”Copied');
  expect(removals()).toHaveLength(0);
 });
});

const step=(state:'pending'|'active'|'done'|'unknown'|'blocked',safe='base-safe',reason='plan_activating')=>
 ({id:`activating:${safe}`,kind:'wait' as const,network:'base' as const,safe,title:'Activating your plan',after:[],reason_code:reason,state,items:[]});
const planOf=(...steps:ReturnType<typeof step>[]):ChangePlan=>({pending_total:steps.length,steps});
describe('Overview: one Needs-you item while a plan payment waits (#378 b, pure)',()=>{
 it('the step’s own title and note, opening Changes, for a waiting, active or unread wait',()=>{
  for(const s of ['pending','active','unknown'] as const){
   expect(planWaitNeeds(planOf(step(s)))).toEqual([{id:'plan-wait:base-safe',title:'Activating your plan',
    detail:'Your agent makes this payment. If your plan isn’t active in a few minutes, tell your agent: “Finish my plan payment.” This page updates by itself.',
    action:{label:'Open Changes',to:{kind:'open',to:'changes'}}}]);
  }
 });
 it('gone as soon as the step is done, blocked, or no longer the plan wait',()=>{
  expect(planWaitNeeds(planOf(step('done')))).toEqual([]);
  expect(planWaitNeeds(planOf(step('blocked')))).toEqual([]);
  expect(planWaitNeeds(planOf(step('active','base-safe','paid_unavailable')))).toEqual([]);
  expect(planWaitNeeds(planOf())).toEqual([]);
  expect(planWaitNeeds(null)).toEqual([]);
 });
 it('one item per wallet',()=>{
  expect(planWaitNeeds(planOf(step('active'),step('pending'),step('active','other-safe'))).map(i=>i.id)).toEqual(['plan-wait:base-safe','plan-wait:other-safe']);
 });
 it('never beside a renewal already in Needs you: Orbit’s renewal notice or the page’s due plan (no doubled item)',()=>{
  expect(planWaitNeeds(planOf(step('active')),[{id:'renewal:0'}])).toEqual([]);
  expect(planWaitNeeds(planOf(step('active')),[],[{id:'plan-due'}])).toEqual([]);
  // Other server items don't hide it.
  expect(planWaitNeeds(planOf(step('active')),[{id:'hyperliquid-stopped:base-safe'}])).toHaveLength(1);
 });
});
