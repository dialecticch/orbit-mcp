// Automatic renewal in one step: the words (the plan, price and period from the signed plan), one signature to turn
// it on or off, one click to decline, and where the step stands on the page (before the checkout card; under
// Billing's switch). The wallet is a stub: nothing here can sign.
import {renderToStaticMarkup} from 'react-dom/server';
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,expect,it,vi} from 'vitest';
import type {BillingRead,Proposal} from '../api';
import type {Plans} from '../contracts/v015';
import {BillingView,ChangePlanView,renewalTerms,type ChangePlanViewProps} from './BillingPage';
import {CheckoutCard} from './CheckoutCard';
import type {CheckoutStart} from './checkout';
import {APPROVE_RENEWAL,DECLINE_RENEWAL,RENEWAL_CANCELLED,RENEWAL_CONNECT,RENEWAL_OFF_TROUBLE,RENEWAL_PRICE_CHANGED,RENEWAL_TROUBLE,RENEWAL_WRONG_KEY,
 RenewalOff,RenewalOffer,TURN_OFF_RENEWAL,periodWords,renewalLine,runRenewal,type RenewalAnswer,type RenewalBody,type RenewalDeps,type RenewalTerms,type SignOutcome} from './RenewalStep';

const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/&#x27;/g,"'").replace(/&quot;/g,'"').replace(/\s+/g,' ');
const words=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());
const button=(v:ReactTestRenderer,label:string)=>v.root.findAllByType('button').find(b=>b.children.join('')===label)!;
const flush=async()=>{for(let i=0;i<6;i++)await act(async()=>{await Promise.resolve();});};
const pro:RenewalTerms={tier:'pro',price:'0.02',period_s:30*86400};
const proposal={id:'gp_1',message_to_sign:'m',rows:[{label:'Version',value:'2'}]} as unknown as Proposal;
const deps=(answers:RenewalAnswer[],signed:SignOutcome='active')=>{
 const post=vi.fn(async(_:RenewalBody)=>answers.shift()??{state:'try_later'} as RenewalAnswer);
 const sign=vi.fn(async()=>signed),load=vi.fn(async()=>({proposal}));
 return {post,sign,load,deps:{post,sign,load} as unknown as RenewalDeps};
};

describe('the automatic-renewal words',()=>{
 it('name the plan, its price and its period, and nothing else',()=>{
  expect(renewalLine(pro)).toBe('Renew Pro automatically? Your agent then pays 0.02 USDC every 30 days from your Base wallet, and never more than 0.02 USDC a period. You sign this once and can turn it off any time.');
  expect(renewalLine({tier:'basic',price:'20.00',period_s:86400})).toBe('Renew Basic automatically? Your agent then pays 20 USDC every day from your Base wallet, and never more than 20 USDC a period. You sign this once and can turn it off any time.');
  expect(renewalLine({...pro,replaces:'basic'})).toBe('Automatic renewal is signed for Basic. Change it to Pro? Your agent then pays 0.02 USDC every 30 days from your Base wallet, and never more than 0.02 USDC a period. You sign this once and can turn it off any time.');
  expect([APPROVE_RENEWAL,DECLINE_RENEWAL,TURN_OFF_RENEWAL]).toEqual(['Approve automatic renewal','No, ask me each time','Turn off automatic renewal']);
  expect(periodWords(7200)).toBe('2 hours');expect(periodWords(120)).toBe('120 seconds');
 });
 it('never mention the grace days, a second date or a technical word',()=>{
  for(const s of [renewalLine(pro),renewalLine({...pro,replaces:'basic'}),RENEWAL_TROUBLE,RENEWAL_OFF_TROUBLE,RENEWAL_CANCELLED,RENEWAL_CONNECT,RENEWAL_WRONG_KEY,RENEWAL_PRICE_CHANGED])
   expect(s).not.toMatch(/grace|paid_until|stays on|mandate|proposal|limits|Safe\b/i);
 });
 it('the terms come from the signed plan, or there are none',()=>{
  const tier={id:'pro',rank:2,amount:'200.00',token_symbol:'USDC',period_s:2592000} as Plans['tiers'][number];
  expect(renewalTerms(tier)).toEqual({tier:'pro',price:'200.00',period_s:2592000});
  expect(renewalTerms({...tier,amount:null})).toBeNull();expect(renewalTerms({...tier,period_s:null})).toBeNull();
  expect(renewalTerms({...tier,id:'free'})).toBeNull();expect(renewalTerms(undefined)).toBeNull();
 });
});

describe('one press',()=>{
 it('approve: Orbit prepares the one-line change at the price shown, and the wallet signs exactly that',async()=>{
  const d=deps([{state:'sign',proposal_id:'gp_1'}]);
  expect(await runRenewal({safe:'base-safe',tier:'pro',choice:'approve',expectedMax:'0.02'},d.deps)).toEqual({state:'done'});
  expect(d.post).toHaveBeenCalledWith({safe:'base-safe',tier:'pro',choice:'approve',expected_max:'0.02'});
  expect(d.load).toHaveBeenCalledWith('gp_1');expect(d.sign).toHaveBeenCalledWith(proposal);expect(d.sign).toHaveBeenCalledTimes(1);
 });
 it('a price other than the one shown is shown first, never signed unseen',async()=>{
  const d=deps([{state:'price_changed',renewal:{tier:'pro',max_price_per_period:'0.03',period_s:2592000}}]);
  expect(await runRenewal({safe:'s',tier:'pro',choice:'approve',expectedMax:'0.02'},d.deps)).toEqual({state:'price',terms:{price:'0.03',period_s:2592000}});
  expect(d.sign).not.toHaveBeenCalled();
 });
 it('already on, or already off, signs nothing',async()=>{
  const on=deps([{state:'on'}]),off=deps([{state:'off'}]);
  expect(await runRenewal({safe:'s',tier:'pro',choice:'approve'},on.deps)).toEqual({state:'done'});
  expect(await runRenewal({safe:'s',tier:'pro',choice:'turn_off'},off.deps)).toEqual({state:'done'});
  expect(on.sign).not.toHaveBeenCalled();expect(off.sign).not.toHaveBeenCalled();
 });
 it('says in plain words what stopped it; nothing is on until the signature',async()=>{
  for(const [signed,say] of [['cancelled',RENEWAL_CANCELLED],['connect',RENEWAL_CONNECT],['wrong_key',RENEWAL_WRONG_KEY],['failed',RENEWAL_TROUBLE]] as [SignOutcome,string][]){
   const d=deps([{state:'sign',proposal_id:'gp_1'}],signed);
   expect(await runRenewal({safe:'s',tier:'pro',choice:'approve'},d.deps)).toEqual({state:'say',words:say});
  }
  const waiting=deps([{state:'rules_waiting',owner_words:'A change to your agent rules is waiting for you. Approve or decline it first, then set automatic renewal.'}]);
  expect(await runRenewal({safe:'s',tier:'pro',choice:'approve'},waiting.deps)).toEqual({state:'say',words:'A change to your agent rules is waiting for you. Approve or decline it first, then set automatic renewal.'});
  expect(await runRenewal({safe:'s',tier:'pro',choice:'turn_off'},deps([]).deps)).toEqual({state:'say',words:RENEWAL_OFF_TROUBLE});
  const unread=deps([{state:'sign',proposal_id:'gp_1'}]);unread.load.mockRejectedValueOnce(new Error('x'));
  expect(await runRenewal({safe:'s',tier:'pro',choice:'approve'},unread.deps)).toEqual({state:'say',words:RENEWAL_TROUBLE});
  expect(unread.sign).not.toHaveBeenCalled();
 });
});

describe('the offer step',()=>{
 it('is one line and two buttons; approve is one signature',async()=>{
  const d=deps([{state:'sign',proposal_id:'gp_1'}]),onDone=vi.fn();
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<RenewalOffer safe="base-safe" terms={pro} onDone={onDone} deps={d.deps}/>);});
  expect(v.root.findByProps({'data-renewal-words':true}).children.join('')).toBe(renewalLine(pro));
  expect(v.root.findAllByType('button').map(b=>b.children.join(''))).toEqual(['No, ask me each time','Approve automatic renewal']);
  expect(v.root.findAllByType('input')).toHaveLength(0);
  await act(async()=>button(v,APPROVE_RENEWAL).props.onClick());await flush();
  expect(d.sign).toHaveBeenCalledTimes(1);expect(onDone).toHaveBeenCalledTimes(1);
 });
 it('decline is one click and signs nothing',async()=>{
  const d=deps([{state:'declined'}]),onDone=vi.fn();
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<RenewalOffer safe="base-safe" terms={pro} onDone={onDone} deps={d.deps}/>);});
  await act(async()=>button(v,DECLINE_RENEWAL).props.onClick());await flush();
  expect(d.post).toHaveBeenCalledWith({safe:'base-safe',tier:'pro',choice:'decline'});
  expect(d.sign).not.toHaveBeenCalled();expect(onDone).toHaveBeenCalledTimes(1);
 });
 it('a cancelled signature stays on the step and says so; a new price is read again',async()=>{
  const d=deps([{state:'sign',proposal_id:'gp_1'},{state:'price_changed',renewal:{tier:'pro',max_price_per_period:'0.03',period_s:2592000}}],'cancelled'),onDone=vi.fn();
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<RenewalOffer safe="base-safe" terms={pro} onDone={onDone} deps={d.deps}/>);});
  await act(async()=>button(v,APPROVE_RENEWAL).props.onClick());await flush();
  expect(words(v)).toContain(RENEWAL_CANCELLED);expect(onDone).not.toHaveBeenCalled();
  await act(async()=>button(v,APPROVE_RENEWAL).props.onClick());await flush();
  expect(words(v)).toContain(RENEWAL_PRICE_CHANGED);
  expect(v.root.findByProps({'data-renewal-words':true}).children.join('')).toContain('never more than 0.03 USDC a period');
  expect(onDone).not.toHaveBeenCalled();
 });
});

describe('turning it off',()=>{
 it('is one press and one signature',async()=>{
  const d=deps([{state:'sign',proposal_id:'gp_1'}]),onDone=vi.fn();
  await act(async()=>{create(<RenewalOff safe="base-safe" tier="pro" onDone={onDone} deps={d.deps} started/>);});await flush();
  expect(d.post).toHaveBeenCalledTimes(1);expect(d.post).toHaveBeenCalledWith({safe:'base-safe',tier:'pro',choice:'turn_off'});
  expect(d.sign).toHaveBeenCalledTimes(1);expect(onDone).toHaveBeenCalledTimes(1);
 });
 it('a cancelled signature leaves the button to press again',async()=>{
  const d=deps([{state:'sign',proposal_id:'gp_1'},{state:'sign',proposal_id:'gp_1'}],'cancelled'),onDone=vi.fn();
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<RenewalOff safe="base-safe" tier="pro" onDone={onDone} deps={d.deps} started/>);});await flush();
  expect(words(v)).toContain(RENEWAL_CANCELLED);expect(onDone).not.toHaveBeenCalled();
  await act(async()=>button(v,TURN_OFF_RENEWAL).props.onClick());await flush();
  expect(d.post).toHaveBeenCalledTimes(2);
 });
});

describe('where the step stands',()=>{
 const started:CheckoutStart={needed:true,state:'started',checkout_id:'c-1',tier:'pro',owner_words:'Pro plan: 0.02 USDC every 30 days.',text_hash:'aa',terms_url:'https://orbit.example.invalid/terms/1',withdrawal_line:'line',prefill_country:'DE'};
 const offer:CheckoutStart={needed:true,state:'renewal_offer',tier:'pro',renewal:{tier:'pro',max_price_per_period:'0.02',period_s:2592000,period:'30 days'}};
 it('before the checkout card: no country, email or plan details until it is answered, then the checkout starts by itself',async()=>{
  const answers=[offer,started],start=vi.fn(async()=>answers.shift()!);
  let finish!:()=>void;
  const renewal=vi.fn((terms:RenewalTerms,done:()=>void)=>{finish=done;return <p data-fake-step>{renewalLine(terms)}</p>;});
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<CheckoutCard safe="base-safe" tier="pro" price="0.02 USDC" onReady={vi.fn()} start={start} renewal={renewal}/>);});await flush();
  expect(renewal).toHaveBeenCalled();expect(renewal.mock.calls[0][0]).toEqual({tier:'pro',price:'0.02',period_s:2592000,replaces:null});
  expect(v.root.findAllByType('input')).toHaveLength(0);
  expect(words(v)).toContain('Renew Pro automatically?');expect(words(v)).not.toContain('Subscribe and pay');
  await act(async()=>finish());await flush();
  expect(start).toHaveBeenCalledTimes(2);
  expect(v.root.findAllByType('input').map(i=>i.props.autoComplete)).toEqual(['country-name','email']);
  expect(words(v)).toContain('Subscribe and pay 0.02 USDC');
 });
 const billing:BillingRead={plan:'Pro',state:'current',state_words:'Paid and active',next_payment_due:'2026-12-26T00:00:00Z',
  auto_renew:{on:false,words:'Off: you approve each renewal.'},status_line:null,notices:[]};
 it('under Billing’s switch, with no way into the agent rules',async()=>{
  const onRenewal=vi.fn();
  const p={billing,payments:{lines:[],failed:false,onRetry:()=>{}},onChangePlan:()=>{},onRenew:()=>{},onRenewal};
  const closed=text(renderToStaticMarkup(<BillingView {...p}/>));
  expect(closed).toContain('Renew automatically');expect(closed).toContain('Off: you approve each renewal. Changing it needs your signature.');
  expect(closed).not.toContain('agent rules');expect(closed).not.toContain('Renew Pro automatically?');
  const open=text(renderToStaticMarkup(<BillingView {...p} renewalStep={<p>{renewalLine(pro)}</p>}/>));
  expect(open).toContain('Renew Pro automatically?');
  expect(open.indexOf('Renew automatically')).toBeLessThan(open.indexOf('Renew Pro automatically?'));
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<BillingView {...p}/>);});
  await act(async()=>v.root.findByProps({role:'switch'}).props.onClick());
  expect(onRenewal).toHaveBeenCalledTimes(1);
  // A granted plan is never paid: no switch and no step.
  const granted=text(renderToStaticMarkup(<BillingView {...p} billing={{...billing,state:'granted'}} renewalStep={<p>step</p>}/>));
  expect(granted).not.toContain('Renew automatically');expect(granted).not.toContain('step');
 });
 it('Change plan: the confirm card has no renewal switch, and Turn off automatic renewal is one button',async()=>{
  const tiers:Plans['tiers']=[{id:'free',rank:0,amount:null,token_symbol:'USDC',period_s:null},{id:'pro',rank:2,amount:'0.02',token_symbol:'USDC',period_s:2592000}];
  const plans:Plans={tiers,source:'signed_catalog',current:{tier:'pro',state:'current',next_payment_due:null},packages:[]};
  const onRenewal=vi.fn();
  const p:ChangePlanViewProps={plans:{available:true,data:plans},billing:{...billing,auto_renew:{on:true,words:'On.'}},usdc:'5',pick:null,onPick:()=>{},onBack:()=>{},onContinue:()=>{},onRenewal,onRetry:()=>{}};
  let v!:ReactTestRenderer;
  await act(async()=>{v=create(<ChangePlanView {...p}/>);});
  await act(async()=>button(v,TURN_OFF_RENEWAL).props.onClick());
  expect(onRenewal).toHaveBeenCalledTimes(1);
  const pressed=text(renderToStaticMarkup(<ChangePlanView {...p} renewalStep={<span>Check your approval key…</span>}/>));
  expect(pressed).toContain('Check your approval key…');expect(pressed).not.toContain('agent rules');
  const due:Plans={...plans,current:{tier:'pro',state:'due',next_payment_due:null}};
  const confirm=text(renderToStaticMarkup(<ChangePlanView {...p} plans={{available:true,data:due}} pick="pro"/>));
  expect(confirm).toContain('Renew Pro');expect(confirm).not.toContain('Renew automatically');expect(confirm).not.toContain('agent rules');
 });
});
