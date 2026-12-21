// Billing and Change plan.
//
// Billing: the plan card from `/api/owner/billing`, the price from the signed catalog (`get_plans`) when Orbit has
// it, and the payments Activity already records (category `payment`, amounts when present).
//
// Change plan: plan cards from `get_plans` only. Without it the page says "We couldn’t load the plans just now.
// Try again in a moment." (with Try again) and shows the current plan; prices are never written into the page.
// There is no downgrade: a lower plan says to turn off renewal. A plan payment is not an owner transaction: after
// the checkout card, Continue confirms the plan's terms and prepares its one approval here (planApproval.ts), the
// same for a first plan, an upgrade, a due plan and a plan that ended.
// Automatic renewal is one step (RenewalStep): offered before the checkout card, and behind Billing's switch. One
// signature turns it on or off; it never goes through the agent rules page.
import {USDC} from './subscriptionPayment';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {consoleCall,getBillingRead,getTimeline,type BillingRead,type TimelineEntry} from '../api';
import {getPlans} from '../contracts/v015Client';
import type {Availability,PaymentActivityTechnical,PlanTier,Plans,TierId} from '../contracts/v015';
import {chainName} from './ChainIcon';
import type {SafeScope} from './ownerNavigation';
import {TIER_NAME,TIER_RANK,tierOf} from './packagesModel';
import {Card,CardHead,Do,FullAddress,Icon,Notice,PageHead,Row,StatusPill,Toggle,Topic,type PillStatus} from './ui';
import {addressUrl} from '../wizard/Address';
import './ui/pages-packages.css';
import {changeCountry,fetchReceipt,requestInvoice} from './checkout';
import {ReceiptDialog} from './ReceiptDialog';
import {CheckoutCard} from './CheckoutCard';
import {TURN_OFF_RENEWAL,type RenewalControls,type RenewalTerms} from './RenewalStep';
import {dueWords} from './homeModel';
import {ACTIVATING_WORDS,EARLIER_PAYMENT_WORDS,PREPARE_TROUBLE,TRY_MOMENT,priceChangedWords,type PlanApproval} from './planApproval';

/** Why the last renewal payment wasn't taken, in words for the owner; null when nothing went wrong (not due yet).
 * Only a short balance says nothing was taken; refused, failed and unknown outcomes never do. Values from Orbit go in as plain text. */
export function lastCollectionWords(c:BillingRead['last_collection'],plan='Pro'):string|null {
 if(!c||typeof c.outcome!=='string')return null;
 const amount=typeof c.amount==='string'?c.amount:null,balance=typeof c.balance==='string'?c.balance:null;
 switch(c.outcome){
  case 'balance_insufficient':return amount&&balance
   ?`Your ${plan} payment didn’t go through. Your Base wallet holds ${balance} USDC, and ${plan} costs ${amount} USDC. Nothing was taken.`
   :'Your Base wallet didn’t hold enough USDC, so nothing was taken.';
  case 'not_due':return null;
  default:return `Your ${plan} payment didn’t go through.`;
 }
}
/** The date of the newest payment that was taken, or null when none is listed. */
export const lastPaidDate=(lines:readonly PaymentLine[])=>lines.find(l=>l.status?.pill==='done'&&l.date)?.date||null;
/**
 * The last payment taken, in words: the newest Paid row's date and amount; when the rows Billing lists hold none (they
 * cover recent months only), the date the curator reports (`at`). Null only when neither knows of a payment.
 */
export function lastPaymentWords(lines:readonly PaymentLine[],at:string|null|undefined):string|null {
 const row=lines.find(l=>l.status?.pill==='done'&&l.date);
 if(row)return row.amount?`${row.date} · ${row.amount}`:row.date;
 return dayWords(at);
}
/** "12 November 2026", from the server's date. */
export function dayWords(iso:string|null|undefined):string|null {
 if(!iso)return null;
 const d=new Date(iso);
 return Number.isNaN(d.getTime())?null:d.toLocaleDateString('en-GB',{day:'numeric',month:'long',year:'numeric',timeZone:'UTC'});
}
/** "200.00" -> "200", "20.50" stays. */
export const amountWords=(a:string)=>/^\d+\.0+$/.test(a)?a.replace(/\.0+$/,''):a;
const periodWords=(s:number|null)=>!s?null:s%86400===0?`${s/86400} days`:s%3600===0?`${s/3600} hours`:`${Math.round(s/60)} minutes`;
/** "200 USDC every 30 days", or null when the catalog didn't say. */
export function priceWords(t:PlanTier|undefined):string|null {
 if(!t?.amount)return null;
 const p=periodWords(t.period_s);
 return `${amountWords(t.amount)} ${t.token_symbol}${p?` every ${p}`:''}`;
}
/** What automatic renewal of this plan would be signed at: its signed price and period, or null without both. */
export function renewalTerms(t:PlanTier|undefined):RenewalTerms|null {
 return t&&(t.id==='basic'||t.id==='pro')&&t.amount&&t.period_s?{tier:t.id,price:t.amount,period_s:t.period_s}:null;
}
/** A tier's signed benefit lines, as Orbit checks them (1 to 5 non-empty lines of at most 120 characters),
 * verbatim and in order; null when there are none or the list isn't valid, and the card keeps its package line. */
export function tierPerks(t:PlanTier|undefined):string[]|null {
 const p:unknown=t?.perks;
 if(!Array.isArray(p)||p.length<1||p.length>5)return null;
 return p.every(x=>typeof x==='string'&&x.trim()!==''&&[...x].length<=120&&!/[\u0000-\u001f\u007f-\u009f]/.test(x))?p as string[]:null;
}
/** With renewal off, the day the plan ends: the end of the period paid for. Null when that day isn't known. */
export function renewalOffWords(plan:string,nextDue:string|null|undefined):string|null {
 const due=dayWords(nextDue);
 return due?`Renewal is off. ${plan} ends on ${due}.`:null;
}
/** Plan states that mean the plan is on now (`PlanState`). */
const ON=['current','due','activating','unconfirmed','granted','active'];
const tierFromWords=(plan:string|null|undefined)=>tierOf(plan?.trim().toLowerCase());

/** The USDC contract on Base (the one plan payments use; defined once, in subscriptionPayment). */
export const BASE_USDC=USDC;
/** The Safe's Base USDC balance, found by address, or null when it isn't there or isn't a plain amount. */
export function baseUsdc(balances:readonly {address?:string|null;amount?:string}[]|undefined):string|null {
 const row=balances?.find(x=>x.address?.toLowerCase()===BASE_USDC);
 return typeof row?.amount==='string'&&/^\d+(\.\d+)?$/.test(row.amount.trim())?row.amount.trim():null;
}
export interface PaymentLine {id:string;date:string;what:string;from:string;amount:string|null;
 /** A collected payment's transaction, for its receipt and invoice; null otherwise. */
 tx?:string|null;
 /** Only when Orbit sends the payment's state; without it the For column already says what it was. */
 status:{pill:PillStatus;words:string}|null}
const PAYMENT_STATUS:Record<string,{pill:PillStatus;words:string}>={
 active:{pill:'done',words:'Paid'},pending:{pill:'progress',words:'Confirming'},awaiting_index:{pill:'progress',words:'Confirming'},
 sending:{pill:'progress',words:'Confirming'},not_collected:{pill:'failed',words:'Not collected'},expired:{pill:'stopped',words:'Expired'},unknown:{pill:'check',words:'Not confirmed'},
};
/** Activity's payment rows as Billing shows them; fields Orbit doesn't send yet are left out, never guessed. */
export function paymentLines(entries:readonly TimelineEntry[],scopes:readonly SafeScope[]=[]):PaymentLine[] {
 return entries.filter(e=>e.category==='payment').sort((a,b)=>b.time-a.time).map(e=>{
  const t=(e.technical&&typeof e.technical==='object'?e.technical:{}) as Partial<PaymentActivityTechnical>;
  const payer=t.payer_safe?scopes.find(s=>s.safe===t.payer_safe):undefined;
  const network=payer?.chain??e.network??null;
  return {id:e.id,date:dayWords(new Date(e.time*1000).toISOString())??'',what:e.title,
   from:network?`Your ${chainName(network)} wallet`:'—',
   amount:typeof t.amount==='string'&&t.amount?`${amountWords(t.amount)} ${t.token_symbol??'USDC'}`:null,
   status:(t.state&&PAYMENT_STATUS[t.state])||null,
   tx:t.state==='active'&&typeof t.tx_hash==='string'&&/^0x[0-9a-f]{64}$/i.test(t.tx_hash)?t.tx_hash:null};
 });
}

// ---------------------------------------------------------------- Billing ----

export interface BillingViewProps {
 billing:BillingRead|null;failed?:boolean;onRetry?:()=>void;
 plans?:Plans|null;
 payments:{lines:PaymentLine[]|null;failed:boolean;onRetry:()=>void};
 onChangePlan:()=>void;onRenew:(tier:TierId|null)=>void;onRenewal:()=>void;
 /** The wallet whose receipts and invoices the payment rows offer. */
 safe?:string|null;
 /** The automatic-renewal step, shown under the switch after it is pressed. */
 renewalStep?:ReactNode;
 /** The Base wallet the plan is paid from, for its address. */
 payer?:SafeScope|null;
}

export function BillingView({billing,failed=false,onRetry=()=>{},plans=null,payments,onChangePlan,onRenew,onRenewal,safe=null,renewalStep=null,payer=null}:BillingViewProps) {
 const [open,setOpen]=useState<string|null>(null);
 const toggle=(id:string)=>setOpen(o=>o===id?null:id);
 const head=<PageHead title="Billing" sub="Your Orbit plan and payments."/>;
 if(!billing)return <div className="v-bl" data-page="billing">{head}
  {failed?<Notice tone="error" action={<button type="button" className="v-btn" onClick={onRetry}>Try again</button>}>We couldn’t read your plan just now. Nothing has changed.</Notice>:<p className="v-muted" role="status">Reading your plan…</p>}
 </div>;
 // A granted plan (an access code) is never paid: no price, payer or renewal for it.
 const tier=tierFromWords(billing.plan),paid=!!tier&&tier!=='free'&&billing.state!=='granted';
 const tierData=plans?.tiers.find(t=>t.id===tier),price=paid?priceWords(tierData):null,perks=tierPerks(tierData);
 // A paid plan that ended while a grant keeps another tier on. The notice renews the paid tier that ended.
 const endedPaid=tierFromWords(billing.ended_paid_tier??undefined);
 const ended=billing.state==='ended'||(!!endedPaid&&endedPaid!=='free');
 const renewTier=endedPaid&&endedPaid!=='free'?endedPaid:tier,renewName=endedPaid&&endedPaid!=='free'?TIER_NAME[endedPaid]:billing.plan;
 // One date: when the next payment is due, which is the end of the period paid for.
 const next=dayWords(billing.next_payment_due);
 const due=billing.state==='due'&&!ended&&(tier==='basic'||tier==='pro');
 const missed=paid?lastCollectionWords(billing.last_collection,billing.plan):null;
 const whenEnds='When your paid plan ends, your agent can’t add money to positions that use paid packages. It can still take money out and close them.';
 return <div className="v-bl" data-page="billing">
  {head}
  {ended&&<Notice tone="error" action={<button type="button" className="v-btn primary" onClick={()=>onRenew(renewTier)}>{`Renew ${renewName}`}</button>}>
   {billing.status_line??`Your ${billing.plan} plan ended${next?` on ${next}`:''}.`}
  </Notice>}
  {/* A payment that is due has one action: renew it, the same way as buying it. */}
  {due&&<Notice data-plan-due action={<button type="button" className="v-btn primary" onClick={()=>onRenew(tier)}>{`Renew ${billing.plan}`}</button>}>
   {dueWords(billing.plan,billing.next_payment_due)}
  </Notice>}
  {billing.notices.map((n,i)=><Notice key={i}><strong className="v-pk-strong">{n.title}</strong>{n.detail&&<span className="v-pk-sub">{n.detail}</span>}</Notice>)}
  <Topic id="bl-plan" title="Plan">
   <div className="v-r v-bl-top" data-cell="plan"><div className="v-rh plain">
    <span className="v-rl"><span className="v-bl-name">{billing.plan}</span>{price&&<small className="v-num">{price}</small>}<small>{billing.state_words}</small></span>
    <button type="button" className="v-btn" onClick={onChangePlan}>Change plan</button>
   </div></div>
   {perks&&perks.length>0&&<Row id="inc" label="What’s included" open={open==='inc'} onToggle={toggle}><ul className="v-ticks">{perks.map(x=><li key={x}><Icon name="check"/><span>{x}</span></li>)}</ul></Row>}
   {/* Last payment: the date of the newest payment taken. A renewal that wasn't taken says why under it.
       Without the payments read (still reading, or it failed), the server's date alone keeps the row. */}
   {paid&&(payments.lines!==null||!!dayWords(billing.last_payment_at))&&<div className="v-r" data-cell="last-collection"><div className="v-rh plain"><span className="v-rl">Last payment{missed&&<small>{missed}</small>}</span><span className="v-rv">{lastPaymentWords(payments.lines??[],billing.last_payment_at)??'No payment yet'}</span></div></div>}
   {/* Next payment: the end of the period paid for, the plan's only end date. */}
   {next&&!ended&&<div className="v-r" data-cell="next"><div className="v-rh plain"><span className="v-rl">Next payment</span><span className="v-rv">{next}</span></div></div>}
   {paid&&(payer?<Row id="from" label="Paid from" sub="Your Base wallet, in USDC" open={open==='from'} onToggle={toggle}><p>Send USDC here on Base only.</p><FullAddress value={payer.address} name="Your Base wallet" href={addressUrl(payer.chain,payer.address)}/></Row>
    :<div className="v-r"><div className="v-rh plain"><span className="v-rl">Paid from</span><span className="v-rv">Your Base wallet, in USDC</span></div></div>)}
   {paid&&<div className="v-r" data-auto-renew={billing.auto_renew.on?'on':'off'}><div className="v-rh plain">
    <span className="v-rl"><span id="bl-renew">Renew automatically</span><small>{billing.auto_renew.words} Changing it needs your signature.</small></span>
    <Toggle checked={billing.auto_renew.on} labelledBy="bl-renew" onChange={onRenewal}/>
   </div>{renewalStep&&<div className="v-rb" data-renewal-row>{renewalStep}</div>}</div>}
   {paid&&billing.country&&safe&&(tier==='basic'||tier==='pro')&&<CountryRow safe={safe} tier={tier} country={billing.country} onSaved={onRetry}/>}
   {paid&&!due&&!ended&&next&&<Row id="end" label="End your plan" open={open==='end'} onToggle={toggle}>
    {billing.auto_renew.on?<><p>Turn off automatic renewal. Your agent then stops paying by itself, and {billing.plan} ends on {next}. You keep it until then.</p><p>{whenEnds}</p><Do><button type="button" className="v-btn" onClick={onRenewal}>Turn off automatic renewal</button></Do></>
     :<><p>There’s nothing to cancel. Renewal is off, so {billing.plan} ends on {next} unless you renew it. You keep it until then.</p><p>{whenEnds}</p></>}
   </Row>}
  </Topic>
  <Topic id="bl-payments" title="Payments" note="The last 90 days">
   {payments.lines===null?<div className="v-r"><div className="v-rh plain">{payments.failed?<><span className="v-rl" role="alert">We couldn’t read your payments just now.</span><button type="button" className="v-btn ghost" onClick={payments.onRetry}>Try again</button></>:<span className="v-rl v-muted" role="status">Reading your payments…</span>}</div></div>
   :!payments.lines.length?<div className="v-r"><div className="v-rh plain"><span className="v-rl v-muted">No payments in the last 90 days.</span></div></div>
   :payments.lines.map(l=><Row key={l.id} id={`p:${l.id}`} label={l.what} sub={l.date} value={<>{l.amount&&<span className="v-num">{l.amount}</span>}{l.status&&<small className="v-bl-state">{l.status.words}</small>}</>} open={open===`p:${l.id}`} onToggle={toggle}>
    <dl className="v-facts"><div><dt>Paid from</dt><dd>{l.from}</dd></div>{l.status&&<div><dt>Status</dt><dd><StatusPill status={l.status.pill}>{l.status.words}</StatusPill></dd></div>}</dl>
    {safe&&l.tx&&billing.receipts!==false&&<PaymentDocs safe={safe} tx={l.tx}/>}
   </Row>)}
  </Topic>
 </div>;
}

/** "Germany" for "DE"; the code itself when the browser has no name for it. */
export function countryName(code:string):string {
 try{return new Intl.DisplayNames(['en'],{type:'region'}).of(code.toUpperCase())??code;}catch{return code;}
}

/** "Country of residence: Germany · Change". Change opens the same checkout card for the current plan, in
 *  country-update mode (nothing to pay); saved, the plan reads again. */
export function CountryRow({safe,tier,country,onSaved,start=changeCountry}:{safe:string;tier:'basic'|'pro';country:string;onSaved:()=>void;start?:typeof changeCountry}) {
 const [open,setOpen]=useState(false),[saved,setSaved]=useState(false),[note,setNote]=useState<string|null>(null);
 return <Row id="country" label="Country of residence" sub={saved?<span role="status">Saved. Nothing was charged; your next renewal uses it.</span>:note?<span role="status" data-country-note>{note}</span>:undefined} value={countryName(country)} open={open} onToggle={()=>{setSaved(false);setNote(null);setOpen(o=>!o);}}>
  <div data-country-change><CheckoutCard safe={safe} tier={tier} price={null} mode="country" start={start} onReady={()=>{setOpen(false);setSaved(true);onSaved();}} onCancel={()=>setOpen(false)}
   onStop={words=>{setOpen(false);setNote(words);}}/></div>
 </Row>;
}

/** "Receipt" (shown in a sandboxed frame) and "Request an invoice" (name and address). */
export function PaymentDocs({safe,tx,fetch:get=fetchReceipt,request=requestInvoice}:{safe:string;tx:string;fetch?:typeof fetchReceipt;request?:typeof requestInvoice}) {
 const [html,setHtml]=useState<string|null>(null),[say,setSay]=useState<string|null>(null),[form,setForm]=useState(false);
 const [name,setName]=useState(''),[postal,setPostal]=useState(''),[busy,setBusy]=useState(false);
 const receipt=async()=>{setSay(null);setBusy(true);try{const r=await get(safe,tx);if('html' in r)setHtml(r.html);else setSay(r.words);}finally{setBusy(false);}};
 const invoice=async()=>{setBusy(true);try{const r=await request(safe,tx,name,postal);setSay(r.owner_words);if(r.state==='requested')setForm(false);}catch{setSay('Your request couldn’t be sent right now. Please try again shortly.');}finally{setBusy(false);}};
 return <span className="v-pk-docs" data-payment-docs>
  <span className="v-do"><button type="button" className="v-btn" disabled={busy} onClick={()=>void receipt()}>Receipt</button>
  <button type="button" className="v-btn" disabled={busy} onClick={()=>{setSay(null);setForm(f=>!f);}}>Request an invoice</button></span>
  {form&&<span className="v-co" data-invoice-form>
   <label className="field"><span>Name on the invoice</span><input autoComplete="name" value={name} onChange={e=>setName(e.target.value)}/></label>
   <label className="field"><span>Postal address</span><textarea rows={3} autoComplete="street-address" value={postal} onChange={e=>setPostal(e.target.value)}/></label>
   <button type="button" className="v-btn primary" disabled={busy||!name.trim()||!postal.trim()} onClick={()=>void invoice()}>Send request</button>
  </span>}
  {say&&<span className="v-small" role="status" data-docs-say>{say}</span>}
  {html&&<ReceiptDialog html={html} onClose={()=>setHtml(null)}/>}
 </span>;
}

// ------------------------------------------------------------ Change plan ----

export interface ChangePlanViewProps {
 /** null while reading; `failed` when the read itself failed. */
 plans:Availability<Plans>|null|'failed';
 billing:BillingRead|null;
 /** The Base Safe's USDC as a decimal string, when it could be read. */
 usdc:string|null;
 pick:TierId|null;onPick:(tier:TierId|null)=>void;
 onBack:()=>void;onContinue:(tier:'basic'|'pro')=>void;onRenewal:()=>void;onRetry:()=>void;
 /** The wallet, when the confirm card runs the checkout (CheckoutCard) in place of Continue. */
 safe?:string|null;
 /** After the checkout, the plan's approval is being prepared here (null: the checkout card shows). */
 approval?:ApprovalView|null;
 /** Try again, or Continue at a changed price. */
 onApprovalRetry?:()=>void;
 /** The automatic-renewal offer, shown before the checkout card when Orbit offers it. */
 renewalOffer?:(terms:RenewalTerms,done:()=>void)=>ReactNode;
 /** Turning automatic renewal off, in place of its button once pressed. */
 renewalStep?:ReactNode;
}
/** What the confirm card says while the approval is prepared, in plain words only. */
export type ApprovalView={state:'working'}|{state:'activating'}|{state:'earlier_payment'}|{state:'price';price:string}|{state:'trouble';words:string};

function ApprovalStep({view,onRetry,onCancel}:{view:ApprovalView;onRetry?:()=>void;onCancel:()=>void}) {
 if(view.state==='working')return <p className="v-muted v-small" role="status" data-plan-approval="working">Getting your payment ready…</p>;
 if(view.state==='activating')return <Notice data-plan-approval="activating">{ACTIVATING_WORDS}</Notice>;
 // An earlier payment holds the new plan. Its one step is the agent's; "Try again" would change nothing.
 if(view.state==='earlier_payment')return <div className="v-co" data-plan-approval="earlier_payment">
  <Notice>{EARLIER_PAYMENT_WORDS}</Notice>
  <span className="v-pk-tags"><button type="button" className="v-btn ghost" onClick={onCancel}>Not now</button></span>
 </div>;
 const words=view.state==='price'?priceChangedWords(view.price):view.words;
 return <div className="v-co" data-plan-approval={view.state}>
  <Notice tone={view.state==='trouble'?'error':undefined}>{words}</Notice>
  <span className="v-pk-tags"><button type="button" className="v-btn ghost" onClick={onCancel}>Not now</button>{onRetry&&<button type="button" className="v-btn primary" onClick={onRetry}>{view.state==='price'?'Continue':'Try again'}</button>}</span>
 </div>;
}

function CurrentOnly({billing,onRenewal,renewalStep}:Pick<ChangePlanViewProps,'billing'|'onRenewal'|'renewalStep'>) {
 const tier=tierFromWords(billing?.plan),paid=!!tier&&tier!=='free'&&billing?.state!=='granted',due=dayWords(billing?.next_payment_due);
 return <Card as="section" className="v-bl-plan current" aria-labelledby="bl-current" data-plan-card={tier??'unknown'}>
  <div className="v-pk-top"><h3 id="bl-current">{billing?.plan??'Your plan'}</h3><span className="v-pk-tag">Your plan</span></div>
  {billing&&<p className="v-muted v-small">{billing.state_words}{due&&paid&&billing.auto_renew.on?` · next payment ${due}`:''}</p>}
  <div className="v-pk-foot">
   {paid&&billing&&(billing.auto_renew.on?(renewalStep??<button type="button" className="v-btn" onClick={onRenewal}>{TURN_OFF_RENEWAL}</button>):due&&<span className="v-muted v-small">{renewalOffWords(billing.plan,billing.next_payment_due)}</span>)}
  </div>
 </Card>;
}

/** How much more USDC the Base Safe needs for this plan, as words ("190.02"), or null when it holds enough
 * or either amount is unknown. Compared in micro-units (USDC has 6 decimals); never guessed. */
export function usdcShortfall(balance:string|null,price:string|null|undefined,symbol:string|null|undefined):string|null {
 if(balance===null||!price||(symbol&&symbol!=='USDC'))return null;
 const micro=(x:string)=>{const m=/^(\d+)(?:\.(\d+))?$/.exec(x.trim());return m?BigInt(m[1])*1_000_000n+BigInt((m[2]??'').padEnd(6,'0').slice(0,6)||'0'):null;};
 const have=micro(balance),need=micro(price);
 if(have===null||need===null||have>=need)return null;
 const gap=need-have,whole=gap/1_000_000n,frac=(gap%1_000_000n).toString().padStart(6,'0').replace(/0+$/,'');
 return amountWords(frac?`${whole}.${frac}`:`${whole}`);
}

/** Change plan without the plans (the read failed, or Orbit has none to offer right now). */
export const PLANS_UNAVAILABLE='We couldn’t load the plans just now. Try again in a moment.';

export function ChangePlanView(p:ChangePlanViewProps) {
 const back=<div><button type="button" className="v-btn ghost v-pk-back" onClick={p.onBack}><Icon name="back"/>Billing</button></div>;
 const head=<PageHead title="Change plan" sub="Your agent pays in USDC from your Base wallet."/>;
 if(p.plans===null)return <div className="v-bl" data-page="change-plan">{back}{head}<p className="v-muted" role="status">Reading the plans…</p></div>;
 if(p.plans==='failed'||!p.plans.available)return <div className="v-bl" data-page="change-plan">{back}{head}
  {/* No plans read means one plain sentence and Try again, never the old payment screen. */}
  <Notice tone="error" data-plans-unavailable action={<button type="button" className="v-btn" onClick={p.onRetry}>Try again</button>}>{PLANS_UNAVAILABLE}</Notice>
  <CurrentOnly billing={p.billing} onRenewal={p.onRenewal} renewalStep={p.renewalStep}/>
 </div>;
 const plans=p.plans.data,current=plans.current;
 const tiers=[...plans.tiers].sort((a,b)=>a.rank-b.rank);
 const on=!!current&&ON.includes(current.state)&&!!current.tier;
 const curTier:TierId=on?current!.tier!:'free';
 // A paid plan that ended: the current tier itself, or the paid tier that ended under a grant that stays on.
 const ended=current?.state==='ended'?current.tier:current?.ended_paid_tier&&current.ended_paid_tier!=='free'?current.ended_paid_tier:null;
 // The plan's end is the end of the period paid for.
 const periodEnd=current?.next_payment_due??p.billing?.next_payment_due,until=dayWords(periodEnd);
 const offWords=renewalOffWords(TIER_NAME[curTier],periodEnd);
 const renewalOn=p.billing?p.billing.auto_renew.on:null;
 const curName=TIER_NAME[curTier];
 const includes=(t:TierId)=>plans.packages.filter(x=>x.min_tier===t).map(x=>x.name);
 const lower=tiers.filter(t=>TIER_RANK[t.id]<TIER_RANK[curTier]).map(t=>t.id);
 const canBuy=(t:TierId):t is 'basic'|'pro'=>t!=='free'&&(TIER_RANK[t]>TIER_RANK[curTier]||t===curTier&&current?.state==='due');
 const pick=p.pick&&canBuy(p.pick)?tiers.find(t=>t.id===p.pick):undefined;
 const renewing=(t:TierId)=>t===ended||t===curTier;
 return <div className="v-bl" data-page="change-plan">
  {back}{head}
  <div className="v-bl-grid">{tiers.map(t=>{
   const isCur=t.id===curTier,list=includes(t.id),below=tiers.filter(x=>x.rank<t.rank).pop(),perks=tierPerks(t);
   return <Card as="article" key={t.id} className={`v-bl-plan${isCur?' current':''}${pick?.id===t.id?' picked':''}`} data-plan-card={t.id} aria-labelledby={`bl-${t.id}`}>
    <div className="v-pk-top"><h3 id={`bl-${t.id}`}>{TIER_NAME[t.id]}</h3>{isCur&&<span className="v-pk-tag">{ended?`Now, after ${TIER_NAME[ended]} ended`:'Your plan'}</span>}</div>
    <div className="v-bl-price v-num">{t.amount?<>{amountWords(t.amount)} <span>{`${t.token_symbol}${periodWords(t.period_s)?` / ${periodWords(t.period_s)}`:''}`}</span></>:<>0 <span>{t.token_symbol}</span></>}</div>
    {perks?<ul className="v-bl-perks v-small">{perks.map((line,i)=><li key={i} data-perk><Icon name="check"/><span>{line}</span></li>)}</ul>
    :(list.length>0||t.rank>0&&below)&&<p className="v-muted v-small">{[t.rank>0&&below?`Everything in ${TIER_NAME[below.id]}`:null,list.length?list.join(', '):null].filter(Boolean).join(', plus ')}</p>}
    <div className="v-pk-foot">
     {isCur&&t.id!=='free'&&current?.state!=='due'?(current?.state==='granted'?null:renewalOn?(p.renewalStep??<button type="button" className="v-btn" onClick={p.onRenewal}>{TURN_OFF_RENEWAL}</button>):renewalOn===false&&offWords?<span className="v-muted v-small">{offWords}</span>:null)
     // A granted plan isn't paid, so there's no paid period to wait out and nothing to say on lower plans.
     :lower.includes(t.id)?(current?.state==='granted'?null:<span className="v-muted v-small" data-no-downgrade>{renewalOn===false?`${curName} ends on ${until??'the last day you paid for'}, then you can choose ${TIER_NAME[t.id]}.`:`To move to ${TIER_NAME[t.id]}, turn off renewal. ${curName} ends on ${until??'the last day you paid for'}, then you can choose ${TIER_NAME[t.id]}.`}</span>)
     :canBuy(t.id)?<button type="button" className="v-btn primary" aria-pressed={pick?.id===t.id} onClick={()=>p.onPick(t.id)}>{renewing(t.id)?`Renew ${TIER_NAME[t.id]}`:`Upgrade to ${TIER_NAME[t.id]}`}</button>:null}
    </div>
   </Card>;
  })}</div>
  {pick&&<Card as="section" aria-labelledby="bl-confirm" data-plan-confirm={pick.id}>
   <CardHead id="bl-confirm" title={`${renewing(pick.id)?'Renew':'Upgrade to'} ${TIER_NAME[pick.id]}`}/>
   <div className="v-card-body v-pk-rows">
    <div className="v-pk-row"><span className="v-pk-k">Starts</span><span className="v-pk-v">When your payment is collected</span></div>
    {pick.amount&&<div className="v-pk-row"><span className="v-pk-k">Your agent pays</span><span className="v-pk-v v-num">{`${amountWords(pick.amount)} ${pick.token_symbol}${periodWords(pick.period_s)?` for ${periodWords(pick.period_s)}`:''}`}</span></div>}
    <div className="v-pk-row"><span className="v-pk-k">From</span><span className="v-pk-v">{p.usdc!==null?`Your Base wallet, which holds ${amountWords(p.usdc)} USDC`:'Your Base wallet'}</span></div>
    {(()=>{const short=usdcShortfall(p.usdc,pick.amount,pick.token_symbol);return short&&<Notice tone="error" data-low-balance>{`Your Base wallet holds ${amountWords(p.usdc!)} USDC, and ${TIER_NAME[pick.id]} costs ${amountWords(pick.amount!)} USDC. Add at least ${short} USDC to your Base wallet first, or your agent won’t be able to pay.`}</Notice>;})()}
   </div>
   <div className="v-bl-foot">
    <span className="v-muted v-small">Next you’ll review the payment. If your Base wallet can’t pay for plans yet, that adds one approval in your Safe app.</span>
    {p.approval?<ApprovalStep view={p.approval} onRetry={p.onApprovalRetry} onCancel={()=>p.onPick(null)}/>
    :p.safe?<CheckoutCard key={`${p.safe}:${pick.id}`} safe={p.safe} tier={pick.id as 'basic'|'pro'} price={pick.amount?`${amountWords(pick.amount)} ${pick.token_symbol}`:null} onReady={()=>p.onContinue(pick.id as 'basic'|'pro')} onCancel={()=>p.onPick(null)} renewal={p.renewalOffer}/>
    :<span className="v-pk-tags"><button type="button" className="v-btn ghost" onClick={()=>p.onPick(null)}>Not now</button><button type="button" className="v-btn primary" onClick={()=>p.onContinue(pick.id as 'basic'|'pro')}>Continue</button></span>}
   </div>
  </Card>}
 </div>;
}

// ------------------------------------------------------------- containers ----

function useBilling(safe:string|null) {
 const [billing,setBilling]=useState<BillingRead|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 useEffect(()=>{let alive=true;setFailed(false);if(!safe)return;getBillingRead(safe).then(b=>{if(alive)setBilling(b);}).catch(()=>{if(alive)setFailed(true);});return()=>{alive=false;};},[safe,tick]);
 return {billing,failed,retry:()=>setTick(t=>t+1)};
}
function usePlans(safe:string|null) {
 const [plans,setPlans]=useState<Availability<Plans>|null|'failed'>(null),[tick,setTick]=useState(0);
 useEffect(()=>{let alive=true;setPlans(null);if(!safe)return;getPlans({safe}).then(r=>{if(alive)setPlans(r);}).catch(()=>{if(alive)setPlans('failed');});return()=>{alive=false;};},[safe,tick]);
 return {plans,retry:()=>setTick(t=>t+1)};
}

export interface BillingNav {
 changePlan:(tier?:TierId|null)=>void;
 billing:()=>void;
 /** The automatic-renewal step (one signature on, one off). Absent: this build can't sign it here. */
 renewal?:RenewalControls;
 /** The plan's approval, prepared from Change plan (price confirmed, then Changes to approve). One attempt;
  *  `expected` is the price the owner was shown. */
 approve:(tier:'basic'|'pro',expected:string|null)=>Promise<PlanApproval>;
}
/** How many times a busy or rate-limited answer is waited out before the page says "Try again in a moment". */
export const APPROVAL_WAITS=3;
const sleep=(ms:number)=>new Promise<void>(r=>setTimeout(r,ms));

export function BillingPage({safe,scopes=[],nav}:{safe:string|null;scopes?:SafeScope[];nav:BillingNav}) {
 const read=useBilling(safe),{plans}=usePlans(safe);
 const [payments,setPayments]=useState<PaymentLine[]|null>(null),[payFailed,setPayFailed]=useState(false),[payTick,setPayTick]=useState(0);
 useEffect(()=>{let alive=true;setPayFailed(false);getTimeline(90).then(p=>{if(alive)setPayments(paymentLines(p.entries,scopes));}).catch(()=>{if(alive)setPayFailed(true);});return()=>{alive=false;};},[payTick]); // eslint-disable-line react-hooks/exhaustive-deps
 // The switch opens the one step: the offer (off) or turning it off (on). Done, the plan reads again.
 const [step,setStep]=useState<null|'offer'|'off'>(null);
 useEffect(()=>setStep(null),[safe]);
 if(!safe)return <div className="v-bl" data-page="billing"><PageHead title="Billing" sub="Your Orbit plan and payments."/><p className="v-muted">Your plan appears once your wallet is set up.</p></div>;
 const catalog=plans&&plans!=='failed'&&plans.available?plans.data:null;
 const tier=tierFromWords(read.billing?.plan),done=()=>{setStep(null);read.retry();};
 const renewalStep=!step||!nav.renewal||(tier!=='basic'&&tier!=='pro')?null
  :step==='off'?nav.renewal.off({safe,tier,onDone:done,started:true})
  :(()=>{const terms=renewalTerms(catalog?.tiers.find(t=>t.id===tier));return terms?nav.renewal!.offer({safe,terms,onDone:done}):<Notice tone="error">{PLANS_UNAVAILABLE}</Notice>;})();
 return <BillingView billing={read.billing} failed={read.failed} onRetry={read.retry} plans={catalog}
  payments={{lines:payments,failed:payFailed,onRetry:()=>setPayTick(t=>t+1)}}
  onChangePlan={()=>nav.changePlan()} onRenew={tier=>nav.changePlan(tier)} onRenewal={()=>setStep(s=>s?null:read.billing?.auto_renew.on?'off':'offer')} safe={safe} renewalStep={renewalStep} payer={scopes.find(s=>s.chainId===8453&&!s.notConfirmed)??null}/>;
}

export function ChangePlanPage({safe,pick:initial,nav}:{safe:string|null;pick?:TierId|null;nav:BillingNav}) {
 const read=useBilling(safe),{plans,retry}=usePlans(safe);
 const [pick,setPick]=useState<TierId|null>(initial??null);
 useEffect(()=>setPick(initial??null),[initial]);
 // The approval after the checkout, prepared here. A busy answer is waited out (APPROVAL_WAITS times).
 const [approval,setApproval]=useState<{view:ApprovalView;tier:'basic'|'pro';expected:string|null}|null>(null);
 const runs=useRef(0);
 useEffect(()=>{runs.current++;setApproval(null);},[pick,safe]);
 useEffect(()=>()=>{runs.current++;},[]);
 const approve=async(tier:'basic'|'pro',expected:string|null)=>{
  const run=++runs.current,live=()=>runs.current===run;
  setApproval({view:{state:'working'},tier,expected});
  let r=await nav.approve(tier,expected);
  for(let waited=0;r.state==='wait'&&waited<APPROVAL_WAITS;waited++){
   await sleep(r.ms);if(!live())return;
   r=await nav.approve(tier,expected);
  }
  if(!live())return;
  if(r.state==='staged'){setApproval(null);return;}
  setApproval({tier,expected:r.state==='price_changed'?r.price.split(' ')[0]:expected,
   view:r.state==='activating'?{state:'activating'}:r.state==='earlier_payment'?{state:'earlier_payment'}:r.state==='price_changed'?{state:'price',price:r.price}:{state:'trouble',words:r.state==='wait'?TRY_MOMENT:PREPARE_TROUBLE}});
 };
 const [usdc,setUsdc]=useState<string|null>(null);
 useEffect(()=>{
  let alive=true;setUsdc(null);if(!safe)return;
  // Matched by Base USDC's address: a token that only calls itself "USDC" can't move the warning.
  consoleCall<{balances?:{address?:string|null;symbol?:string|null;amount?:string}[]}>('get_balances',{safe,fresh:false})
   .then(b=>{const v=baseUsdc(b?.balances);if(alive&&v!==null)setUsdc(v);}).catch(()=>{});
  return()=>{alive=false;};
 },[safe]);
 // "Turn off automatic renewal" is one press and one signature, in place; done, the plan reads again.
 const [turningOff,setTurningOff]=useState(false);
 useEffect(()=>setTurningOff(false),[safe]);
 if(!safe)return <div className="v-bl" data-page="change-plan"><PageHead title="Change plan"/><p className="v-muted">Plans appear once your wallet is set up.</p></div>;
 const curTier=tierFromWords(read.billing?.plan),renewal=nav.renewal;
 const renewalStep=turningOff&&renewal&&(curTier==='basic'||curTier==='pro')?renewal.off({safe,tier:curTier,started:true,onDone:()=>{setTurningOff(false);read.retry();}}):undefined;
 return <ChangePlanView plans={plans} billing={read.billing} usdc={usdc} pick={pick} onPick={setPick} onBack={nav.billing}
  onContinue={tier=>{
   // The same approval for every plan bought here (first, upgrade, due, ended).
   const shown=plans&&plans!=='failed'&&plans.available?plans.data.tiers.find(t=>t.id===tier)?.amount??null:null;void approve(tier,shown);
  }} onRenewal={()=>setTurningOff(true)} onRetry={retry} safe={safe} renewalStep={renewalStep}
  renewalOffer={renewal?(terms,done)=>renewal.offer({safe,terms,onDone:done}):undefined}
  approval={approval?.view??null} onApprovalRetry={approval&&approval.view.state!=='working'&&approval.view.state!=='activating'?()=>void approve(approval.tier,approval.expected):undefined}/>;
}
