import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {readFileSync} from 'node:fs';
import {dirname,join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import type {OnboardingStatus,SafeSettings,WatchdogSettings} from '../api';
import type {SafeScope} from '../console/ownerNavigation';
import type {GuardianFundingPlan,LiveSetupContext} from './setupIntegration';
// On a poor connection every answer takes up to 30 s, longer than the page's own timers. A round of reads that is still open
// must never be cut or doubled: the page goes on by itself once the answers are in. A press meanwhile is remembered.
type Slow={statusMs:number;balanceMs:number;reviewMs:number;planMs:number;healthy:boolean;money:string;/** What the status says about protection, when it differs from the protection answer. */says?:string;/** The balance or plan read fails with this instead of answering. */balanceFails?:Error;planFails?:Error};
const now=vi.hoisted(()=>({} as Slow));
const seen=vi.hoisted(()=>({status:{open:0,most:0,asked:0,cut:0},balance:{open:0,most:0,asked:0,cut:0},plan:{open:0,most:0,asked:0,cut:0},scopes:[] as string[]}));
/** Answers after `ms`; a read whose caller leaves it counts as cut. */
const slow=vi.hoisted(()=>(what:'status'|'balance'|'plan',ms:number,answer:()=>unknown,signal?:AbortSignal)=>new Promise((ok,no)=>{
 const c=seen[what];c.asked++;c.open++;c.most=Math.max(c.most,c.open);
 let done=false;
 const t=setTimeout(()=>{done=true;c.open--;const fails=what==='balance'?now.balanceFails:what==='plan'?now.planFails:undefined;if(fails)no(fails);else ok(answer());},ms);
 signal?.addEventListener('abort',()=>{if(done)return;clearTimeout(t);c.open--;c.cut++;no(new Error('cut'));});
}));
const hash='0x'+'a'.repeat(64),address=(n:string)=>'0x'+n.repeat(40);
const scope:SafeScope={safe:'base-test',chain:'base',chainId:8453,address:address('1')},other:SafeScope={...scope,safe:'base-other',address:address('9')};
const idOf=(s:SafeScope)=>({safe:s.safe,expected_safe:s.address,expected_chain_id:s.chainId,safe_tx_hash:hash});
const statusOf=(s:SafeScope)=>({safe:s.safe,quick_setup:{},recovery_backup:{required:true,saved_by_user:true},batch_prerequisites:{machine:s.safe,chain:s.chain,safe_address:s.address,local_root_active:true},
 protection:{ready:now.healthy,status:now.says??(now.healthy?'healthy':'watchdog_unverified'),reason:'read',chain:s.chain,guardian:{address:address('3'),balance_base_units:'20',floor_base_units:'10'}}}) as unknown as OnboardingStatus;
const reviewOf=(s:SafeScope)=>({safe:s.safe,safe_address:s.address,module:address('4'),chain:s.chain,chain_id:s.chainId,safe_tx_hash:hash,reviewed_nonce:1,reviewed_root:hash,execution_status:'confirmed',execution:{transaction_hash:hash,block_number:10,block_hash:hash},execution_postconditions_met:true,postconditions:{root_matches:true,module_enabled:true,operator_active:true},local_root_active:true,next:'Verified'});
const protectionOf=(s:SafeScope)=>({settings:{machine:s.safe,chain:s.chain,chain_id:s.chainId,safe:s.address,module:address('4'),onchain:{guardian:{address:address('3'),native_balance_wei:{status:'observed',value:'20'}}}} as SafeSettings,
 watchdog:{identity:idOf(s),scope:{chain_id:s.chainId,safe:s.address,module:address('4'),guardian:address('3')},configured:true,scope_configured:true,application:'applied',process:'live',healthy:now.healthy,cycle:{healthy:now.healthy},covered_safes:now.healthy?[{name:s.safe,chain:s.chain,safe:s.address,module:address('4')}]:[]} as unknown as WatchdogSettings});
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn(async()=>({})),
 getReviewedBatchStatus:vi.fn((id:{safe:string})=>new Promise(ok=>setTimeout(()=>ok(reviewOf(id.safe===other.safe?other:scope)),now.reviewMs)))}));
vi.mock('./useSetupStatus',()=>({readSetupStatus:vi.fn((_c:string,_t:string,signal:AbortSignal,s:SafeScope)=>{seen.scopes.push(s.safe);return slow('status',now.statusMs,()=>statusOf(s),signal);})}));
vi.mock('./setupReads',async original=>({...await original<typeof import('./setupReads')>(),guardianPlanMatches:()=>true,
 readSafeFunding:vi.fn((s:SafeScope)=>slow('balance',now.balanceMs,()=>({scope:s,block:10,available:true,balances:[{raw:now.money}],feeds:[]}))),
 readProtection:vi.fn(async(s:SafeScope)=>protectionOf(s))}));
vi.mock('./SetupReview',()=>({SetupReview:()=>null}));
const {SetupFunding,SetupProtection,resetFinishingWaits,protectionBusy,STATUS_READ_MS}=await import('./SetupFunding');

let planNow:Partial<GuardianFundingPlan>={};
const planOf=()=>({scope,revision:hash,available:true,lastEnable:'confirmed',route:'already_funded',already_approved_by:null,guardianAddress:address('3'),sourceAddress:address('2'),nativeSymbol:'ETH',amountBaseUnits:'0',operatorBalanceBaseUnits:'5000',operatorReserveBaseUnits:'100',estimatedFeeBaseUnits:'10',reason:'ready',...planNow}) as unknown as GuardianFundingPlan;
let view:ReactTestRenderer|undefined;const enable=vi.fn(),recheck=vi.fn();
const settle=async()=>{for(let j=0;j<10;j++)await act(async()=>{await Promise.resolve();});};
/** Second by second, so that every render's timers take their turn. */
const pass=async(ms:number)=>{for(let t=0;t<ms;t+=1000)await act(async()=>{await vi.advanceTimersByTimeAsync(Math.min(1000,ms-t));});await settle();};
const text=()=>JSON.stringify(view!.toJSON());
const button=(name:string)=>view!.root.findAll(n=>n.type==='button'&&n.children.length===1&&n.children[0]===name);
/** The browser gives a click event to the handler; a handler must not take it for anything else. */
const press=async(name:string)=>{await act(async()=>{for(const b of button(name))if(!b.props.disabled)b.props.onClick({type:'click'});});};
const protection={plan:()=>slow('plan',now.planMs,planOf) as Promise<GuardianFundingPlan>,enable,resend:vi.fn()};
const page=(s:SafeScope=scope)=><SetupFunding context={{chain:'base',chainId:8453,destination:s}} identity={idOf(s)} live={{recheck} as unknown as LiveSetupContext} protection={protection} token="t" onIdentity={()=>{}} navigate={()=>{}} onAddChain={()=>{}}/>;
const open=async(el=page())=>{await act(async()=>{view=create(el);});await pass(10);};
const slowNow=()=>Object.assign(now,{statusMs:29_000,balanceMs:30_000,reviewMs:16_000,planMs:15_000});
beforeEach(()=>{
 vi.useFakeTimers();resetFinishingWaits();planNow={};enable.mockReset();recheck.mockReset();seen.scopes=[];
 for(const k of ['status','balance','plan'] as const)Object.assign(seen[k],{open:0,most:0,asked:0,cut:0});
 Object.assign(now,{statusMs:0,balanceMs:0,reviewMs:0,planMs:0,healthy:false,money:'5',says:undefined,balanceFails:undefined,planFails:undefined});
 const kept=new Map<string,string>();
 vi.stubGlobal('sessionStorage',{getItem:(k:string)=>kept.get(k)??null,setItem:(k:string,v:string)=>{kept.set(k,v);},removeItem:(k:string)=>{kept.delete(k);}});
 vi.stubGlobal('document',{hidden:false,addEventListener:()=>{},removeEventListener:()=>{}});
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.unstubAllGlobals();});

describe('answers that take 30 s',()=>{
 it('protection turning on: goes on to ready by itself, one round at a time',async()=>{
  await open();expect(text()).toContain('Finishing your setup.');
  slowNow();now.healthy=true;
  await pass(100_000);
  expect(text()).toContain('Your Orbit is ready.');
  expect(seen.status).toMatchObject({most:1,cut:0});expect(seen.balance.most).toBe(1);
  expect(enable).not.toHaveBeenCalled();
 });
 it('“Still checking your setup.”: its own checks leave the open round alone',async()=>{
  slowNow();now.healthy=true;await open();await pass(28_000);
  expect(text()).toContain('Still checking your setup.');expect(seen.status).toMatchObject({asked:1,cut:0});
  await pass(20_000);
  expect(text()).toContain('Your Orbit is ready.');expect(seen.status).toMatchObject({asked:1,cut:0});
 });
 it('protection not on yet: the slow check leaves the open round alone and the card comes',async()=>{
  now.says='needs_funding';planNow={lastEnable:'none',route:'operator_native',amountBaseUnits:'5'};await open();
  expect(text()).toContain('Turn on protection.');const before=seen.status.asked;
  slowNow();await pass(130_000);
  expect(seen.status).toMatchObject({most:1,cut:0});
  expect(seen.status.asked-before).toBeGreaterThan(1);expect(seen.plan.asked).toBeGreaterThan(2);
 });
 it('the protection step of an added network: plan reads are never doubled',async()=>{
  await open(<SetupProtection context={{chain:'base',chainId:8453,destination:scope}} live={{recheck,status:statusOf(scope)} as unknown as LiveSetupContext} protection={protection} navigate={()=>{}}/>);
  expect(text()).toContain('Finishing your setup.');
  now.planMs=20_000;const before=seen.plan.asked,rounds=recheck.mock.calls.length;await pass(100_000);
  // 20 s each: about four in 100 s, each asked for by its own round.
  expect(seen.plan.most).toBe(1);expect(seen.plan.asked-before).toBeGreaterThan(3);expect(recheck.mock.calls.length-rounds).toBe(seen.plan.asked-before);
 });
 it('waiting for the first money: balance reads are never doubled, and the money is seen',async()=>{
  now.healthy=true;now.money='0';await open();expect(button('Check now')).toHaveLength(1);
  now.balanceMs=30_000;await pass(20_000);
  await press('Check now');await press('Check now');const checking=button('Checking…').length;
  now.money='7';await pass(45_000);
  expect(seen.balance.most).toBe(1);expect(text()).toContain('Your Orbit is ready.');expect(checking).toBe(1);
 });
});
describe('a press on Check now or Check again',()=>{
 it('twelve presses during a round cut nothing, show at once that it is checking, and count as one new round',async()=>{
  slowNow();await open();await pass(15_000);
  for(let i=0;i<12;i++){await press('Check now');await pass(500);}
  expect(seen.status).toMatchObject({asked:1,cut:0});expect(button('Checking…')).toHaveLength(1);
  // The balance ends the reads at 30 s, the plan at 45 s; the pressed round starts right then.
  await pass(24_500);expect(seen.status).toMatchObject({asked:2,cut:0,most:1});
  now.healthy=true;await pass(20_000);expect(seen.status.asked).toBe(2);
 });
 it('starts a round at once when none is open',async()=>{
  // The status says on, protection's own answer doesn't yet: after about a minute the card with Check again shows.
  now.says='healthy';await open();await pass(95_000);
  expect(button('Check again')).toHaveLength(1);
  const before=seen.status.asked;slowNow();await press('Check again');await settle();
  expect(seen.status.asked).toBe(before+1);
 });
});
it('another wallet starts its own round at once, and nothing of the old one shows',async()=>{
 slowNow();await open();await pass(10_000);
 await act(async()=>{view!.update(page(other));});await settle();
 expect(seen.scopes).toEqual([scope.safe,other.safe]);expect(seen.status.cut).toBe(1);
});
it('a read that never answers ends after its time, and the page asks again',async()=>{
 now.statusMs=10*60_000;await open();
 await pass(STATUS_READ_MS-1000);expect(seen.status).toMatchObject({asked:1,cut:0});
 now.statusMs=0;now.healthy=true;await pass(20_000);
 expect(seen.status.cut).toBe(1);expect(text()).toContain('Your Orbit is ready.');
});
describe('a balance read that fails',()=>{
 const refused=()=>Object.assign(new Error('Orbit stopped the balance check'),{status:400});
 it('leaves the rest of the round standing: the step can be pressed, and “ready” waits for a real balance',async()=>{
  now.says='needs_funding';now.balanceFails=refused();planNow={lastEnable:'none',route:'operator_native',amountBaseUnits:'5'};await open();
  const go=button('Approve and turn on protection');expect(go).toHaveLength(1);expect(go[0].props.disabled).toBe(false);
  now.says=undefined;now.healthy=true;await pass(60_000);
  expect(text()).toContain('Finishing your setup.');expect(text()).not.toContain('Your Orbit is ready.');
  now.balanceFails=undefined;await pass(10_000);expect(text()).toContain('Your Orbit is ready.');
 });
 it('never says ready without one, and offers Check again after its time',async()=>{
  now.healthy=true;now.balanceFails=refused();await open();await pass(11*60_000);
  expect(text()).not.toContain('Your Orbit is ready.');expect(text()).not.toContain('Finishing your setup.');
  const asked=seen.balance.asked;await pass(60_000);expect(seen.balance.asked).toBe(asked);
  now.balanceFails=undefined;await press('Check again');await pass(1000);expect(text()).toContain('Your Orbit is ready.');
 });
 it('an answer for another wallet is still a failed round, never “not read yet”',async()=>{
  now.healthy=true;now.balanceFails=new Error('Orbit answered for another wallet.');await open();await pass(3000);
  expect(text()).not.toContain('Your Orbit is ready.');expect(seen.plan.asked).toBe(0);
 });
});
describe('Orbit is busy with protection',()=>{
 const busy=()=>new Error('Another protection operation is running; check its saved status');
 const asks={lastEnable:'none',route:'operator_native',amountBaseUnits:'5'} as const;
 it('knows Orbit’s own sentence',()=>{
  const rust=readFileSync(join(dirname(fileURLToPath(import.meta.url)),'../../../../tools/protection_tools.rs'),'utf8');
  expect(rust).toContain('const BUSY: &str = "Another protection operation is running";');expect(protectionBusy(busy())).toBe(true);expect(protectionBusy(new Error('other'))).toBe(false);
 });
 it('a plan read then is a wait, not a failure, and goes on by itself',async()=>{
  now.says='needs_funding';planNow=asks;now.planFails=busy();await open();await pass(60_000);
  expect(text()).toContain('Reading what your protection wallet needs…');expect(text()).not.toContain('couldn’t be read');
  now.planFails=undefined;await pass(6_000);expect(button('Approve and turn on protection')).toHaveLength(1);
 });
 it('after two minutes it is a failed read with Check again',async()=>{
  now.says='needs_funding';planNow=asks;now.planFails=busy();await open();await pass(200_000);
  expect(text()).toContain('couldn’t be read');expect(button('Check again')).toHaveLength(1);
 });
});
