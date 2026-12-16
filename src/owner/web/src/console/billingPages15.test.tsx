// Billing and Change plan: prices only from the signed catalog, no downgrade button, "not available yet" without
// get_plans, the lapsed Renew, and Continue handing the plan to the existing payment flow.
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,expect,it,vi} from 'vitest';
import type {BillingRead,TimelineEntry} from '../api';
import type {Plans} from '../contracts/v015';
import {BASE_USDC,BillingView,ChangePlanView,baseUsdc,lastCollectionWords,lastPaidDate,lastPaymentWords,paymentLines,type PaymentLine,renewalOffWords,usdcShortfall,type ChangePlanViewProps} from './BillingPage';

const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/\s+/g,' ');
const billing:BillingRead={plan:'Pro',state:'current',state_words:'Paid and active',next_payment_due:'2026-11-26T00:00:00Z',
 auto_renew:{on:true,words:'On: your agent pays up to 200 USDC when it’s due.'},status_line:null,notices:[]};
const lapsed:BillingRead={...billing,state:'ended',state_words:'Ended',next_payment_due:'2026-11-03T00:00:00Z',auto_renew:{on:false,words:'Off: you approve each renewal.'},status_line:'Your paid plan has ended. Renew to get paid access back.'};
const tiers:Plans['tiers']=[
 {id:'free',rank:0,amount:null,token_symbol:'USDC',period_s:null},
 {id:'basic',rank:1,amount:'20.00',token_symbol:'USDC',period_s:2592000},
 {id:'pro',rank:2,amount:'200.00',token_symbol:'USDC',period_s:2592000},
];
const plans=(state:'current'|'ended'|'free',tier:'pro'|'free'='pro'):Plans=>({tiers,source:'signed_catalog',
 current:{tier,state,next_payment_due:null},
 packages:[{package_id:'a',name:'Starter Kit',min_tier:'free'},{package_id:'b',name:'USD Yield',min_tier:'basic'},{package_id:'c',name:'Borrow',min_tier:'pro'},{package_id:'d',name:'Perp Hedger',min_tier:null}]});
const props=(over:Partial<ChangePlanViewProps>={}):ChangePlanViewProps=>({plans:{available:true,data:plans('current')},billing,usdc:'6,240',pick:null,onPick:()=>{},onBack:()=>{},onContinue:()=>{},onRenewal:()=>{},onRetry:()=>{},...over});
const buttons=(view:ReactTestRenderer)=>view.root.findAllByType('button').map(b=>b.children.join(''));

describe('Change plan',()=>{
 it('without get_plans says plainly the plans couldn’t load, with Try again, and shows only the current plan',async()=>{
  const onRetry=vi.fn();
  const html=renderToStaticMarkup(<ChangePlanView {...props({plans:{available:false}})}/>),t=text(html);
  expect(t).toContain('We couldn’t load the plans just now. Try again in a moment.');
  expect(t).not.toMatch(/payment screen|aren’t available/);
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<ChangePlanView {...props({plans:'failed',onRetry})}/>);});
  expect(text(renderToStaticMarkup(<ChangePlanView {...props({plans:'failed'})}/>))).toContain('We couldn’t load the plans just now. Try again in a moment.');
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Try again')!.props.onClick());
  expect(onRetry).toHaveBeenCalled();
  expect([...html.matchAll(/data-plan-card="([a-z]+)"/g)].map(m=>m[1])).toEqual(['pro']);
  expect(t).not.toMatch(/Upgrade to|\b20 USDC|\b200 USDC/);
  expect(t).toContain('Turn off automatic renewal');
 });
 it('has no downgrade button: lower plans say to turn off renewal (D4)',async()=>{
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<ChangePlanView {...props()}/>);});
  const t=text(renderToStaticMarkup(<ChangePlanView {...props()}/>));
  expect(t).toContain('To move to Basic, turn off renewal. Pro ends on 26 November 2026, then you can choose Basic.');
  expect(t).toContain('To move to Free, turn off renewal.');
  expect(buttons(view)).not.toEqual(expect.arrayContaining([expect.stringMatching(/Basic|Free|Downgrade/)]));
  expect(buttons(view)).toContain('Turn off automatic renewal');
 });
 it('prices come from the catalog, and a package with no plan isn’t listed under one',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props()}/>));
  expect(t).toContain('200 USDC / 30 days');expect(t).toContain('20 USDC / 30 days');
  expect(t).toContain('Everything in Basic, plus Borrow');expect(t).not.toContain('Perp Hedger');
 });
 it('after a plan ends: Free is now, and Renew Pro opens the confirm with the Safe’s USDC',async()=>{
  const onPick=vi.fn(),onContinue=vi.fn();
  const p=props({plans:{available:true,data:plans('ended')},billing:lapsed,onPick,onContinue});
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<ChangePlanView {...p}/>);});
  expect(text(renderToStaticMarkup(<ChangePlanView {...p}/>))).toContain('Now, after Pro ended');
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Renew Pro')!.props.onClick());
  expect(onPick).toHaveBeenCalledWith('pro');
  await act(async()=>{view.update(<ChangePlanView {...p} pick="pro"/>);});
  const t=text(renderToStaticMarkup(<ChangePlanView {...p} pick="pro"/>));
  for(const w of ['When your payment is collected','200 USDC for 30 days','Your Base wallet, which holds 6,240 USDC'])expect(t).toContain(w);
  // Automatic renewal is offered in one step before the checkout card, not as a switch into the agent rules.
  expect(t).not.toContain('Renew automatically');expect(t).not.toContain('agent rules');
  expect(t).not.toMatch(/Activating/);
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Continue')!.props.onClick());
  expect(onContinue).toHaveBeenCalledWith('pro');
 });
 it('a plan you can’t buy from here never opens the confirm',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props({pick:'basic'})}/>));
  expect(t).not.toContain('Continue');
 });
});

describe('Billing',()=>{
 it('shows the plan with the catalog price, where it is paid from and the renewal switch',async()=>{
  const onRenewal=vi.fn();
  const p={billing,plans:plans('current'),payments:{lines:[],failed:false,onRetry:()=>{}},onChangePlan:()=>{},onRenew:()=>{},onRenewal};
  const t=text(renderToStaticMarkup(<BillingView {...p}/>));
  for(const w of ['Change plan','200 USDC every 30 days','Next payment','26 November 2026','Your Base wallet, in USDC','Renew automatically','it needs your signature'])expect(t).toContain(w);
  // One date: the end of the period paid for. No later date and no second row.
  expect(t).not.toContain('Plan stays on until');expect(t).not.toContain('28 November 2026');
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<BillingView {...p}/>);});
  await act(async()=>view.root.findByProps({role:'switch'}).props.onClick());
  expect(onRenewal).toHaveBeenCalled();
 });
 it('no price without the catalog',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={billing} plans={null} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
  expect(t).not.toMatch(/\d+ USDC every/);
 });
 it('a lapsed plan leads with Renew',async()=>{
  const onRenew=vi.fn();let view!:ReactTestRenderer;
  await act(async()=>{view=create(<BillingView billing={lapsed} payments={{lines:null,failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={onRenew} onRenewal={()=>{}}/>);});
  expect(JSON.stringify(view.toJSON())).toContain('Your paid plan has ended. Renew to get paid access back.');
  await act(async()=>view.root.findAllByType('button').find(b=>b.children.join('')==='Renew Pro')!.props.onClick());
  expect(onRenew).toHaveBeenCalledWith('pro');
 });
 it('payments are Activity’s payment rows; a missing amount is left out, never a dash',()=>{
  const T=1_793_000_000;
  const entries:TimelineEntry[]=[
   {id:'p1',time:T,category:'payment',title:'Paid for Pro',line:'Payment',network:'base',technical:{tier:'pro',state:'active',amount:'200.00',token_symbol:'USDC',payer_safe:'base-safe'}},
   {id:'p2',time:T-86400*30,category:'payment',title:'Paid for Basic',line:'Payment',network:'base',technical:{tier:'basic',state:'pending'}},
   {id:'x',time:T,category:'done',title:'Swap',line:'Done'},
  ];
  const lines=paymentLines(entries,[{safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)}]);
  expect(lines.map(l=>[l.what,l.from,l.amount,l.status?.words])).toEqual([['Paid for Pro','Your Base wallet','200 USDC','Paid'],['Paid for Basic','Your Base wallet',null,'Confirming']]);
  const t=text(renderToStaticMarkup(<BillingView billing={billing} payments={{lines,failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
  expect(t).toContain('200 USDC');expect(t).toContain('Paid for Basic');expect(t).not.toContain('—');
 });
});

describe('the low-USDC check reads Base USDC by its address (review M4)',()=>{
 it('ignores a token that only calls itself USDC',()=>{
  expect(baseUsdc([{address:'0x'+'9'.repeat(40),amount:'1000000'} as never,{address:BASE_USDC.toUpperCase().replace('0X','0x'),amount:'12.5'}])).toBe('12.5');
  expect(baseUsdc([{address:'0x'+'9'.repeat(40),amount:'1000000',symbol:'USDC'} as never])).toBeNull();
  expect(baseUsdc(undefined)).toBeNull();
 });
});

describe('payments before Orbit sends their state and amount (review M2)',()=>{
 it('no status pill without a state, and no Amount column when no payment has one',()=>{
  const T=1_793_000_000;
  const entries:TimelineEntry[]=[
   {id:'p1',time:T,category:'payment',title:'Paid for Pro',line:'Payment',network:'base',technical:{tier:'pro'}},
   {id:'p2',time:T-86400,category:'payment',title:'Payment for Pro expired',line:'Payment · in progress',network:'base',technical:{tier:'pro'}},
  ];
  const lines=paymentLines(entries,[]);
  expect(lines.every(l=>l.status===null)).toBe(true);
  const html=renderToStaticMarkup(<BillingView billing={billing} payments={{lines,failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>);
  const t=text(html);
  expect(t).not.toContain('in progress');expect(t).not.toContain('Amount');expect(t).not.toContain('Status');
  expect(t).toContain('Payment for Pro expired');
 });
});

describe('Change plan warns when the Base Safe holds less USDC than the plan costs',()=>{
 it('names the shortfall exactly, in micro-units',()=>{
  expect(usdcShortfall('9.98','200.00','USDC')).toBe('190.02');
  expect(usdcShortfall('19.999999','20','USDC')).toBe('0.000001');
 });
 it('says nothing when the Safe holds enough, or an amount is unknown',()=>{
  expect(usdcShortfall('6240.18','200.00','USDC')).toBeNull();
  expect(usdcShortfall('200','200.00','USDC')).toBeNull();
  expect(usdcShortfall(null,'200.00','USDC')).toBeNull();
  expect(usdcShortfall('9.98',null,'USDC')).toBeNull();
  expect(usdcShortfall('9.98','200','EURC')).toBeNull();
 });
});

// A lapsed paid Pro with Basic still granted by an access code. Orbit names the paid tier that ended
// (`ended_paid_tier`); Basic stays the current access and Pro is what the owner renews.
describe('a paid plan ended while an access-code Basic stays on',()=>{
 const grantBilling={...billing,plan:'Basic',state:'granted',state_words:'From your access code',next_payment_due:null,
  auto_renew:{on:false,words:'Off: you approve each renewal.'},status_line:'Your paid plan has ended. Renew to get paid access back.',ended_paid_tier:'pro'} as BillingRead;
 it('Billing shows Basic from your access code, and the notice renews Pro',async()=>{
  const onRenew=vi.fn();
  const t=text(renderToStaticMarkup(<BillingView billing={grantBilling} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={onRenew} onRenewal={()=>{}}/>));
  expect(t).toContain('Basic');expect(t).toContain('From your access code');
  expect(t).toContain('Your paid plan has ended. Renew to get paid access back.');
  expect(t).toContain('Renew Pro');expect(t).not.toContain('Renew Basic');
  let view!:ReactTestRenderer;
  await act(async()=>{view=create(<BillingView billing={grantBilling} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={onRenew} onRenewal={()=>{}}/>);});
  await act(async()=>{view.root.findAllByType('button').find(b=>b.children.join('')==='Renew Pro')!.props.onClick();});
  expect(onRenew).toHaveBeenCalledWith('pro');
 });
 it('Change plan marks Basic as the plan now, offers Renew Pro, and never Free or Basic',()=>{
  const data:Plans={...plans('current'),current:{tier:'basic',state:'granted',next_payment_due:null,ended_paid_tier:'pro'} as Plans['current']};
  const html=renderToStaticMarkup(<ChangePlanView {...props({plans:{available:true,data},billing:grantBilling})}/>),t=text(html);
  expect(html).toContain('v-bl-plan current" data-plan-card="basic"');
  // A grant has no paid-through date and nothing to downgrade from.
  expect(t).not.toContain('paid-through date');
  expect(t).toContain('Renew Pro');expect(t).not.toContain('Renew Basic');expect(t).not.toContain('Upgrade to Pro');
  expect(html).not.toContain('v-bl-plan current" data-plan-card="free"');
 });
});
it('a granted plan never offers to turn off a renewal it doesn’t have, even when Orbit says renewal is on',()=>{
 const on={plan:'Basic',state:'granted',state_words:'From your access code',next_payment_due:null,
  auto_renew:{on:true,words:'On: your Pro plan renews by itself, up to 200 USDC a period.'},status_line:'Your paid plan has ended. Renew to get paid access back.',notices:[],ended_paid_tier:'pro'} as BillingRead;
 const data:Plans={...plans('current'),current:{tier:'basic',state:'granted',next_payment_due:null,ended_paid_tier:'pro'}};
 const t=text(renderToStaticMarkup(<ChangePlanView {...props({plans:{available:true,data},billing:on})}/>));
 expect(t).not.toContain('Turn off renewal');expect(t).toContain('Renew Pro');
 const b=text(renderToStaticMarkup(<BillingView billing={on} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
 expect(b).not.toContain('Renew automatically');
});

// Plan cards sell the upgrade with the curator's own signed benefit lines.
describe('plan cards show the signed catalog’s perks',()=>{
 const withPerks=(perks:Record<string,unknown>):ChangePlanViewProps=>props({plans:{available:true,data:{...plans('current','free'),
  current:{tier:'free',state:'free',next_payment_due:null},
  tiers:tiers.map(t=>({...t,perks:(perks[t.id]??null) as string[]|null}))}},billing:null});
 const card=(html:string,id:string)=>text(html.split(`data-plan-card="${id}"`)[1].split('data-plan-card=')[0]);
 it('renders each line verbatim, in order, instead of the package line',()=>{
  const html=renderToStaticMarkup(<ChangePlanView {...withPerks({pro:['Everything in Basic','Borrow packages','Swap fee 0.00%'],basic:['USD Yield']})}/>);
  const pro=card(html,'pro');
  expect(pro).toMatch(/Everything in Basic .*Borrow packages .*Swap fee 0\.00%/);
  expect(pro).not.toContain('plus Borrow');
  expect(card(html,'basic')).toContain('USD Yield');
  expect(card(html,'basic')).not.toContain('Everything in Free');
  expect([...html.matchAll(/<li[^>]*data-perk[^>]*>/g)]).toHaveLength(4);
 });
 it('without perks, keeps today’s line',()=>{
  const html=renderToStaticMarkup(<ChangePlanView {...withPerks({})}/>);
  expect(card(html,'pro')).toContain('Everything in Basic, plus Borrow');
  expect(html).not.toContain('data-perk');
 });
 it('an invalid list is dropped and the card falls back to today’s line',()=>{
  for(const bad of [[],['ok',''],['x'.repeat(121)],['a','b','c','d','e','f'],['ok',5],'Swap fee 0.05%']){
   const html=renderToStaticMarkup(<ChangePlanView {...withPerks({pro:bad})}/>);
   expect(card(html,'pro')).toContain('Everything in Basic, plus Borrow');
   expect(html).not.toContain('data-perk');
  }
 });
});

// A plan's end is the end of the period paid for: one date, never a later one.
describe('renewal off says when the plan ends',()=>{
 const off:BillingRead={...billing,auto_renew:{on:false,words:'Off: you approve each renewal.'}};
 it('on the current plan card',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props({billing:off})}/>));
  expect(t).toContain('Renewal is off. Pro ends on 26 November 2026.');
  expect(t).not.toContain('stays on until');expect(t).not.toContain('Renew by');expect(t).not.toContain('28 November 2026');
 });
 it('when only the current plan can be shown',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props({billing:off,plans:{available:false}})}/>));
  expect(t).toContain('Renewal is off. Pro ends on 26 November 2026.');
  expect(t).not.toContain('stays on until');
 });
 it('says no date when it has none',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props({billing:{...off,next_payment_due:null}})}/>));
  expect(t).not.toContain('Renewal is off.');expect(t).not.toContain('Invalid');
  expect(renewalOffWords('Pro',null)).toBeNull();
  expect(renewalOffWords('Pro','2026-11-26T00:00:00Z')).toBe('Renewal is off. Pro ends on 26 November 2026.');
 });
 it('with renewal on, the current plan says the next payment is the plan end date',()=>{
  const t=text(renderToStaticMarkup(<ChangePlanView {...props({plans:{available:false}})}/>));
  expect(t).toContain('Paid and active · next payment 26 November 2026');expect(t).not.toContain('payment due');
 });
});

describe('Last renewal payment (last_collection)',()=>{
 const view=(lc:BillingRead['last_collection'])=>renderToStaticMarkup(<BillingView billing={{...billing,last_collection:lc}} plans={null} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>);
 it('a short balance shows the balance, the amount and that nothing was taken',()=>{
  const t=text(view({at:'2026-12-15T08:00:00Z',outcome:'balance_insufficient',amount:'9.00',balance:'4.10'}));
  expect(t).toContain('Last payment');
  expect(t).toContain('Your Pro payment didn’t go through. Your Base wallet holds 4.10 USDC, and Pro costs 9.00 USDC.');
  expect(t).toContain('Nothing was taken.');
 });
 it('a failed or refused payment never says nothing was taken',()=>{
  for(const outcome of ['failed','refused','something_new']){
   const w=lastCollectionWords({at:null,outcome,amount:'9.00',balance:null});
   expect(w).not.toBeNull();
   expect(w).not.toContain('Nothing was taken');
  }
  expect(lastCollectionWords({outcome:'refused'})).toBe('Your Pro payment didn’t go through.');
  expect(lastCollectionWords({outcome:'not_due'})).toBeNull();
  expect(lastCollectionWords({outcome:'balance_insufficient',amount:null,balance:null})).toBe('Your Base wallet didn’t hold enough USDC, so nothing was taken.');
 });
 it('values from Orbit render as text',()=>{
  const html=view({at:{x:1},outcome:'balance_insufficient',amount:'<b>9</b>',balance:'<img src=x>'});
  expect(html).not.toContain('<b>9</b>');
  expect(html).not.toContain('<img');
  expect(html).toContain('&lt;b&gt;9&lt;/b&gt;');
 });
 it('without a payment taken, Last payment says so; a renewal not due yet adds nothing',()=>{
  for(const lc of [null,undefined,{outcome:'not_due'}]){
   const t=text(view(lc));
   expect(t).toMatch(/Last payment\s*No payment yet/);
   expect(t).not.toContain('not taken yet');expect(t).not.toContain('didn’t go through');
  }
 });
 const line=(id:string,date:string,pill:'done'|'failed'):PaymentLine=>({id,date,what:'Pro plan',from:'Your Base wallet',amount:'200 USDC',status:{pill,words:pill==='done'?'Paid':'Not collected'}});
 const withLines=(lines:PaymentLine[]|null,lc:BillingRead['last_collection']=null)=>text(renderToStaticMarkup(<BillingView billing={{...billing,last_collection:lc}} plans={null} payments={{lines,failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
 it('Last payment is the date of the newest payment taken, and Next payment the plan end date',()=>{
  const t=withLines([line('b','15 December 2026','failed'),line('a','27 October 2026','done')],{outcome:'failed'});
  expect(t).toContain('Last payment');expect(t).toContain('27 October 2026');expect(t).not.toContain('No payment yet');
  expect(t).toContain('Your Pro payment didn’t go through.');
  expect(t).toMatch(/Next payment\s*26 November 2026/);
  expect(lastPaidDate([line('b','1 December 2026','failed')])).toBeNull();
 });
 it('Last payment shows the amount taken with its date',()=>{
  expect(withLines([line('a','27 October 2026','done')])).toMatch(/Last payment\s*27 October 2026 · 200 USDC/);
  expect(lastPaymentWords([{...line('a','27 October 2026','done'),amount:null}],null)).toBe('27 October 2026');
 });
 it('a payment older than the listed rows still shows, from the curator’s date; never “No payment yet”',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={{...billing,last_payment_at:'2026-06-02T10:00:00Z'}} plans={null} payments={{lines:[line('b','1 December 2026','failed')],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
  expect(t).toMatch(/Last payment\s*2 June 2026/);expect(t).not.toContain('No payment yet');
 });
 it('a Paid row without a date is skipped, not read as no payment',()=>{
  const rows=[line('c','','done'),line('a','27 October 2026','done')];
  expect(lastPaidDate(rows)).toBe('27 October 2026');
  expect(lastPaymentWords(rows,null)).toBe('27 October 2026 · 200 USDC');
  expect(lastPaymentWords([line('c','','done')],'2026-10-27T08:00:00Z')).toBe('27 October 2026');
  expect(lastPaymentWords([line('c','','done')],null)).toBeNull();
 });
 it('when the payments read fails, Last payment still shows the curator’s date',()=>{
  const t=text(renderToStaticMarkup(<BillingView billing={{...billing,last_payment_at:'2026-06-02T10:00:00Z'}} plans={null} payments={{lines:null,failed:true,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>));
  expect(t).toMatch(/Last payment\s*2 June 2026/);expect(t).not.toContain('No payment yet');
  expect(t).toContain('We couldn’t read your payments just now.');
 });
 it('no Last payment row while payments are still being read, or on a plan that isn’t paid',()=>{
  expect(withLines(null)).not.toContain('Last payment');
  expect(text(renderToStaticMarkup(<BillingView billing={{...billing,state:'granted'}} plans={null} payments={{lines:[],failed:false,onRetry:()=>{}}} onChangePlan={()=>{}} onRenew={()=>{}} onRenewal={()=>{}}/>))).not.toContain('Last payment');
 });
});
