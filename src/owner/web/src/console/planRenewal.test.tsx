// Renewing a lapsed or due plan goes through the same checkout and approval as subscribing, with the tier set; a busy or
// rate-limited answer is waited out and reads "Try again in a moment"; a due plan has one action on Billing and one Needs-you item.
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,describe,expect,it,vi} from 'vitest';
import type {BillingRead,BillingStatus} from '../api';
import type {Plans} from '../contracts/v015';
import type {SafeScope} from './ownerNavigation';
import {USDC,type PaymentCall,type SubscriptionQuote} from './subscriptionPayment';

const calls=vi.hoisted(()=>({console:vi.fn(),plans:vi.fn(),billing:vi.fn()}));
vi.mock('../api',async importOriginal=>({...(await importOriginal<typeof import('../api')>()),
 consoleCall:(tool:string,input:unknown)=>calls.console(tool,input),
 getBillingRead:()=>calls.billing(),getTimeline:async()=>({entries:[]})}));
vi.mock('../contracts/v015Client',async importOriginal=>({...(await importOriginal<typeof import('../contracts/v015Client')>()),getPlans:()=>calls.plans()}));

import {APPROVAL_WAITS,BillingView,ChangePlanPage,ChangePlanView,type BillingNav} from './BillingPage';
import {cooldownMs,startPlanApproval,TRY_MOMENT,PREPARE_TROUBLE,type PlanApproval} from './planApproval';
import {planDueNeeds} from './homeModel';

const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/\s+/g,' ');
/** Every string the page renders, joined. */
const words=(v:ReactTestRenderer)=>v.root.findAll(n=>typeof n.type==='string').flatMap(n=>n.children.filter((c):c is string=>typeof c==='string')).join(' ');
const RAW=/HTTP|\b429\b|cooldown|retry_after|curator|entitled|Nothing was charged twice|\{/i;
const scope:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
const epoch=1789214400000;
function quote(tier:'basic'|'pro'='pro',amount='0.02'):SubscriptionQuote {
 const payer={safe:scope.safe,chain:scope.chain,chain_id:8453,safe_address:scope.address,module_address:'0x'+'2'.repeat(40)};
 const terms={package_id:`dialectic/subscription-${tier}`,tier_id:tier,amount_raw:String(Math.round(Number(amount)*1e6)),amount_human:amount,period_s:120,token:USDC,token_symbol:'USDC',spender:'0x'+'3'.repeat(40),source:'signed_catalog'};
 return {safe:scope.safe,safe_address:scope.address,payment_network:{chain:'base',chain_id:8453},confirmed:false,
  quote:{schema_version:1,revision:4,payer,curator:'dialectic',endpoint:'https://issuer.example',catalog_digest:'a'.repeat(64),terms,issued_at:epoch/1000,expires_at:epoch/1000+900,quote_digest:'b'.repeat(64)},
  payment:{payer,quote_digest:'b'.repeat(64)},packages:[{package_id:terms.package_id,tier,price_raw:terms.amount_raw,price_human:terms.amount_human,period_s:terms.period_s,token:terms.token,token_symbol:terms.token_symbol,spender:terms.spender,source:terms.source}]};
}
/** Orbit answering the plan's price and its confirmation, as present_subscription_quote / confirm_subscription do. */
const orbit=(q=quote())=>{let confirmed=false;return vi.fn(async(tool:string,_input?:unknown)=>{
 // Orbit's present answers confirmed:true once the terms were confirmed.
 if(tool==='present_subscription_quote')return {...q,confirmed};
 if(tool==='confirm_subscription'){confirmed=true;return {confirmed:true,tier:q.quote!.terms.tier_id,payment:q.payment,expires_at:q.quote!.expires_at};}
 throw new Error(`unexpected ${tool}`);
});};
const limited=()=>Object.assign(new Error('the curator answered HTTP 429 when asked for billing status: {"error": "cooldown", "retry_after": 4}'),{status:429});

beforeEach(()=>{vi.useFakeTimers({toFake:['Date']});vi.setSystemTime(epoch+1000);});
afterEach(()=>{vi.useRealTimers();vi.clearAllMocks();});

describe('N-S4: the plan approval from Change plan',()=>{
 it('asks for the chosen plan (tier set), confirms it and hands it to the plan’s approval',async()=>{
  const call=orbit(),approval=vi.fn();
  const r=await startPlanApproval(scope,'pro',approval,{expected:'0.0200',call:call as unknown as PaymentCall});
  expect(r).toEqual({state:'staged'});
  expect(call.mock.calls.filter(c=>c[0]==='present_subscription_quote').every(c=>(c[1] as {tier?:string}).tier==='pro')).toBe(true);
  expect(call.mock.calls.map(c=>c[0])).toContain('confirm_subscription');
  expect(call.mock.calls.map(c=>c[0])).not.toContain('check_now');
  expect(approval).toHaveBeenCalledOnce();
  expect(approval.mock.calls[0][0]).toMatchObject({tier:'pro',scope});
 });
 it('a 429 or cooldown is a wait, never an error with raw words; other failures are plain trouble',async()=>{
  const approval=vi.fn();
  const busy=vi.fn(async()=>{throw limited();});
  expect(await startPlanApproval(scope,'pro',approval,{call:busy as unknown as PaymentCall})).toEqual({state:'wait',ms:4000});
  const broken=vi.fn(async()=>{throw new Error('The signed payment terms are incomplete or do not match this plan.');});
  expect(await startPlanApproval(scope,'pro',approval,{call:broken as unknown as PaymentCall})).toEqual({state:'trouble'});
  expect(approval).not.toHaveBeenCalled();
  expect(cooldownMs(new Error('Checked a moment ago'))).toBe(5000);
  expect(cooldownMs({data:{code:'subscription_busy'}})).toBe(5000);
  expect(cooldownMs(Object.assign(new Error('x'),{status:429}))).toBe(5000);
  expect(cooldownMs(new Error('retry_after: 900'))).toBe(30000);
  expect(cooldownMs(new Error('not found'))).toBeNull();
 });
 it('a different price stops before anything is confirmed; a payment already received is said plainly',async()=>{
  const call=orbit(quote('pro','0.05')),approval=vi.fn();
  expect(await startPlanApproval(scope,'pro',approval,{expected:'0.02',call:call as unknown as PaymentCall})).toEqual({state:'price_changed',price:'0.05 USDC'});
  expect(call.mock.calls.map(c=>c[0])).not.toContain('confirm_subscription');
  const activating=vi.fn(async()=>({...quote(),activating:true}));
  expect(await startPlanApproval(scope,'pro',approval,{call:activating as unknown as PaymentCall})).toEqual({state:'activating'});
  expect(approval).not.toHaveBeenCalled();
 });
 it('the confirm card shows the approval states in plain words only',()=>{
  const tiers:Plans['tiers']=[{id:'free',rank:0,amount:null,token_symbol:'USDC',period_s:null},{id:'pro',rank:2,amount:'0.02',token_symbol:'USDC',period_s:172800}];
  const plans:Plans={tiers,source:'signed_catalog',current:{tier:'free',state:'ended',ended_paid_tier:undefined,next_payment_due:null} as never,packages:[]};
  const base={plans:{available:true as const,data:{...plans,current:{...plans.current!,tier:'pro' as const,state:'ended' as const}}},billing:null,usdc:'5',pick:'pro' as const,onPick:()=>{},onBack:()=>{},onContinue:()=>{},onRenewal:()=>{},onPaymentScreen:()=>{},onRetry:()=>{},safe:'base-safe'};
  const states=[{state:'working'},{state:'activating'},{state:'price',price:'0.05 USDC'},{state:'trouble',words:TRY_MOMENT},{state:'trouble',words:PREPARE_TROUBLE}] as const;
  const seen=states.map(a=>text(renderToStaticMarkup(<ChangePlanView {...base} approval={a} onApprovalRetry={()=>{}}/>)));
  expect(seen[0]).toContain('Getting your payment ready…');
  expect(seen[1]).toContain('Your payment was received and your plan is turning on.');
  expect(seen[2]).toContain('The price is now 0.05 USDC. Press Continue to go on with this price.');
  expect(seen[3]).toContain('Try again in a moment. Nothing was charged.');
  expect(seen[4]).toContain('Try again');
  for(const t of seen){expect(t).not.toMatch(RAW);expect(t).not.toContain('Your subscription');}
  // No checkout card while the approval is prepared (it already ran).
  expect(seen[0]).not.toContain('Getting your plan details');
 });
});

describe('N-S4: Renew from Billing, end to end on the page',()=>{
 const lapsed:BillingRead={plan:'Free',state:'ended',state_words:'Ended',next_payment_due:'2026-11-19T00:00:00Z',auto_renew:{on:false,words:'Off: you approve each renewal.'},status_line:'Your paid plan has ended. Renew to get paid access back.',notices:[]};
 const plans:Plans={tiers:[{id:'free',rank:0,amount:null,token_symbol:'USDC',period_s:null},{id:'pro',rank:2,amount:'0.0200',token_symbol:'USDC',period_s:172800}],
  source:'signed_catalog',current:{tier:'pro',state:'ended',next_payment_due:null} as never,packages:[]};
 let view:ReactTestRenderer|undefined;
 afterEach(()=>{view?.unmount();view=undefined;});
 const setup=(answers:PlanApproval[])=>{
  calls.billing.mockResolvedValue(lapsed);calls.plans.mockResolvedValue({available:true,data:plans});
  // Orbit already holds this plan's checkout statement: the card is the plain Continue.
  calls.console.mockImplementation(async(tool:string)=>tool==='start_checkout'?{needed:false,state:'not_needed'}:tool==='get_balances'?{balances:[]}:{});
  const nav:BillingNav={changePlan:vi.fn(),billing:vi.fn(),approve:vi.fn()};
  for(const a of answers)(nav.approve as ReturnType<typeof vi.fn>).mockResolvedValueOnce(a);
  return nav;
 };
 const flush=async()=>{for(let i=0;i<8;i++)await act(async()=>{await Promise.resolve();});};
 const press=async(label:string)=>{const b=view!.root.findAllByType('button').find(x=>x.children.join('')===label);expect(b,label).toBeDefined();await act(async()=>b!.props.onClick());};
 it('Continue goes to the plan’s approval with the tier and the shown price',async()=>{
  const nav=setup([{state:'staged'}]);
  await act(async()=>{view=create(<ChangePlanPage safe="base-safe" pick="pro" nav={nav}/>);});
  await flush();
  await press('Continue');await flush();
  expect(nav.approve).toHaveBeenCalledWith('pro','0.0200');
 });
 it('a cooldown is waited out by itself; when it never clears the page says "Try again in a moment"',async()=>{
  vi.useRealTimers();vi.useFakeTimers();
  const nav=setup([...Array(APPROVAL_WAITS+1)].map(()=>({state:'wait',ms:4000} as PlanApproval)));
  await act(async()=>{view=create(<ChangePlanPage safe="base-safe" pick="pro" nav={nav}/>);});
  await flush();
  await press('Continue');await flush();
  expect(words(view!)).toContain('Getting your payment ready');
  for(let i=0;i<APPROVAL_WAITS;i++){await act(async()=>{await vi.advanceTimersByTimeAsync(4000);});await flush();}
  expect(nav.approve).toHaveBeenCalledTimes(APPROVAL_WAITS+1);
  const t=words(view!);
  expect(t).toContain('Try again in a moment. Nothing was charged.');
  expect(t).not.toMatch(RAW);
  (nav.approve as ReturnType<typeof vi.fn>).mockResolvedValueOnce({state:'staged'});
  await press('Try again');await flush();
  expect(nav.approve).toHaveBeenCalledTimes(APPROVAL_WAITS+2);
 });
 it('when the payment can’t be prepared (no approval in this build, no Base wallet) it says so plainly',async()=>{
  const nav=setup([{state:'trouble'}]);
  await act(async()=>{view=create(<ChangePlanPage safe="base-safe" pick="pro" nav={nav}/>);});
  await flush();
  await press('Continue');await flush();
  const t=words(view!);
  expect(t).toContain('Your payment couldn’t be prepared just now. Try again in a moment. Nothing was charged.');
  expect(t).not.toMatch(RAW);
 });
});

describe('N-S5: a due plan has one action',()=>{
 const due:BillingRead={plan:'Pro',state:'due',state_words:'A payment is due',next_payment_due:'2026-11-22T00:00:00Z',auto_renew:{on:false,words:'Off: you approve each renewal.'},status_line:null,notices:[]};
 it('Billing shows "Renew Pro" with the date the payment was due',async()=>{
  const onRenew=vi.fn();
  const p={billing:due,payments:{lines:[],failed:false,onRetry:()=>{}},onChangePlan:()=>{},onRenew,onRenewal:()=>{}};
  const t=text(renderToStaticMarkup(<BillingView {...p}/>));
  expect(t).toContain('Your Pro plan needs renewing. Payment was due on 22 November 2026.');
  // The end of the period paid for is the only date; no later one.
  expect(t).not.toContain('Renew by');expect(t).not.toContain('24 November 2026');
  expect(t).toContain('A payment is due');
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<BillingView {...p}/>);});
  const renew=view.root.findAllByType('button').filter(b=>b.children.join('')==='Renew Pro');
  expect(renew).toHaveLength(1);
  await act(async()=>renew[0].props.onClick());
  expect(onRenew).toHaveBeenCalledWith('pro');
 });
 it('a current plan has no renew notice',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={{...due,state:'current',state_words:'Paid and active'}} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
  expect(t).not.toContain('needs renewing');
 });
 const status=(plan:object|undefined):BillingStatus=>({safe:'base-safe',safe_source:'explicit',safe_address:scope.address,
  curators:[{curator:'dialectic',package_id:'p',endpoint:'e',read:'reported',...(plan?{plan}:{})}]} as BillingStatus);
 it('Needs you lists it once, with the same Renew action',()=>{
  const items=planDueNeeds(status({status:'due',tier:'pro',next_payment_due:'2026-11-22T00:00:00Z'}));
  expect(items).toEqual([{id:'plan-due',title:'Your Pro plan needs renewing',detail:'Payment was due on 22 November 2026.',action:{label:'Renew Pro',to:{kind:'renew',tier:'pro'}}}]);
  // Orbit's own renewal notice already lists it: not twice.
  expect(planDueNeeds(status({status:'due',tier:'pro'}),[{id:'renewal:0'}])).toEqual([]);
  for(const s of [{status:'current',tier:'pro'},{status:'ended',tier:'pro'},{status:'due',tier:'free'}])expect(planDueNeeds(status(s))).toEqual([]);
  expect(planDueNeeds(null)).toEqual([]);
 });
});
