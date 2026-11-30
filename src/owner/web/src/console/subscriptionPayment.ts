import {consoleCall, retryWhileBusy, type BillingStatus, type TimelineEntry} from '../api';
import type {SafeScope} from './ownerNavigation';
import {packageAccess} from './packageAccess';

export interface PaymentPayer {safe:string;chain:string;chain_id:number;safe_address:string;module_address:string}
export interface PaymentReference {payer:PaymentPayer;quote_digest:string}
export interface QuoteTerms {package_id:string;tier_id:string;amount_raw:string;amount_human:string;period_s:number;token:string;token_symbol:string;spender:string;source:string}
export interface ReviewedQuote {
  schema_version:number;revision:number;payer:PaymentPayer;curator:string;endpoint:string;catalog_digest:string;
  terms:QuoteTerms;issued_at:number;expires_at:number;quote_digest:string;
}
export interface SubscriptionQuote {
  safe:string;safe_address?:string;payment_network?:{chain:string;chain_id:number}|null;
  packages:{package_id:string;tier:string;price_raw:string;price_human:string;token:string;token_symbol:string;period_s:number;spender:string;source:string;curator?:string;endpoint?:string}[];
  unavailable_tiers?:{tier:string;reason:string}[];
  quote?:ReviewedQuote|null;payment?:PaymentReference|null;confirmed?:boolean;
  /** Tier-less presents only: the review already held for this payer, while its terms are current. */
  held_review?:{tier:string;quote:ReviewedQuote;payment:PaymentReference;confirmed:boolean}|null;
  /** A collected payment is waiting for the issuer; no quote is offered. */
  activating?:boolean;next?:string;
}
// Identical quote requests share one call in flight, so panels that open together never present twice. A busy lock is waited out.
const quotesInFlight=new Map<string,Promise<unknown>>();
export function presentQuote<T=SubscriptionQuote>(safe:string,tier?:string):Promise<T> {
  const key=JSON.stringify([safe,tier??null]);
  let pending=quotesInFlight.get(key);
  if(!pending){pending=retryWhileBusy(()=>consoleCall<T>('present_subscription_quote',tier?{safe,tier}:{safe})).finally(()=>quotesInFlight.delete(key));quotesInFlight.set(key,pending);}
  return pending as Promise<T>;
}
export interface SubscriptionApprovalRequest {scope:SafeScope;payment:PaymentReference;tier:string;quote:SubscriptionQuote}
export type PaymentCall = <T>(tool:string,input:unknown)=>Promise<T>;
const address=(v:unknown):v is string=>typeof v==='string'&&/^0x[0-9a-f]{40}$/i.test(v)&&!/^0x0{40}$/i.test(v);
const digest=(v:unknown):v is string=>typeof v==='string'&&/^[0-9a-f]{64}$/i.test(v);
/** Two addresses match only when both are there: billing's safe_address is null while no Safe is set up yet. */
export const sameAddress=(a:string|null|undefined,b:string|null|undefined)=>!!a&&!!b&&a.toLowerCase()===b.toLowerCase();
/** The USDC contract on Base, which plan payments are made in. */
export const USDC='0x833589fcd6edb6e08f4c7c32d4f71b54bda02913';
const payerKey=(p:PaymentPayer)=>JSON.stringify([p.safe,p.chain,p.chain_id,p.safe_address.toLowerCase(),p.module_address.toLowerCase()]);
export const samePayment=(a:PaymentReference,b:PaymentReference)=>payerKey(a.payer)===payerKey(b.payer)&&a.quote_digest===b.quote_digest;

/** Validate a real backend review, not a tier inferred from navigation or old global consent. */
// Longest quote window the backend issues: QUOTE_TTL in src/onboard/subscription_consent.rs (24 hours).
const QUOTE_TTL_S=24*60*60;
export function quoteBlock(value:SubscriptionQuote|null,scope:SafeScope|undefined,tier:string,now=Date.now()):string|null {
  try{return checkedQuoteBlock(value,scope,tier,now);}catch{return 'The payment review is malformed. Refresh the quote.';}
}
function checkedQuoteBlock(value:SubscriptionQuote|null,scope:SafeScope|undefined,tier:string,now:number):string|null {
  if(value?.activating===true)return 'Payment received. Access is activating — no new payment is needed.';
  if(!scope)return 'Select a configured wallet before reviewing payment.';
  if(scope.chain!=='base'||scope.chainId!==8453)return 'Subscriptions are paid in USDC on Base. This wallet cannot be used as a Base payer.';
  const q=value?.quote,p=value?.payment;
  if(!value||!q||!p)return 'Refresh the quote to review this wallet’s exact payment terms.';
  if(q.schema_version!==1||!Number.isSafeInteger(q.revision)||q.revision<0||!digest(q.quote_digest)||!digest(q.catalog_digest))return 'The payment review is incomplete. Refresh the quote.';
  const payer=q.payer;
  if(!payer||!address(payer.safe_address)||!address(payer.module_address)||payer.safe!==scope.safe||payer.chain!==scope.chain||payer.chain_id!==scope.chainId||!sameAddress(payer.safe_address,scope.address))return 'The payment quote belongs to a different wallet or network.';
  if(!p.payer||!address(p.payer.safe_address)||!address(p.payer.module_address)||!samePayment(p,{payer,quote_digest:q.quote_digest}))return 'The payment reference does not match the reviewed quote.';
  if(value.safe!==scope.safe||!value.safe_address||!sameAddress(value.safe_address,scope.address)||value.payment_network?.chain!==scope.chain||value.payment_network.chain_id!==scope.chainId)return 'The displayed payer does not match the reviewed wallet.';
  if(!Number.isSafeInteger(q.issued_at)||!Number.isSafeInteger(q.expires_at)||q.expires_at<=q.issued_at||q.expires_at-q.issued_at>QUOTE_TTL_S)return 'The payment review is incomplete. Refresh the quote.';
  if(q.issued_at>Math.floor(now/1000)||q.expires_at<=Math.floor(now/1000))return 'This quote has expired. Review current terms again.';
  const t=q.terms,d=value.packages;
  if(!t||!['basic','pro'].includes(tier)||t.tier_id!==tier||t.source!=='signed_catalog'||!/^\d+$/.test(t.amount_raw)||BigInt(t.amount_raw)<=0n||!Number.isSafeInteger(t.period_s)||t.period_s<=0||!address(t.spender)||t.token.toLowerCase()!==USDC||t.token_symbol!=='USDC'||!q.curator||!q.endpoint||!Array.isArray(d)||d.length!==1)return 'The signed payment terms are incomplete or do not match this plan.';
  const v=d[0];
  if(v.package_id!==t.package_id||v.tier!==t.tier_id||v.price_raw!==t.amount_raw||v.price_human!==t.amount_human||v.period_s!==t.period_s||!address(v.token)||!sameAddress(v.token,t.token)||v.token_symbol!==t.token_symbol||!address(v.spender)||!sameAddress(v.spender,t.spender)||v.source!==t.source)return 'The displayed price differs from the signed review. Refresh the quote.';
  return null;
}
export function paymentAuthority(q:SubscriptionQuote,scope:SafeScope):boolean {
  return q.confirmed===true&&quoteBlock(q,scope,q.quote?.terms.tier_id??'')===null;
}
export function sameReview(a:SubscriptionQuote,b:SubscriptionQuote):boolean {
  return !!a.quote&&!!b.quote&&!!a.payment&&!!b.payment&&samePayment(a.payment,b.payment)&&a.quote.revision===b.quote.revision&&JSON.stringify(a.quote)===JSON.stringify(b.quote);
}
/** Explicit review click only. This is local consent, never allowance approval or collection. */
export async function confirmPayment(q:SubscriptionQuote,scope:SafeScope,call:PaymentCall=consoleCall):Promise<SubscriptionQuote> {
  const tier=q.quote?.terms.tier_id??'';const block=quoteBlock(q,scope,tier);if(block)throw new Error(block);
  // Confirming is idempotent; a busy lock is waited out, bounded.
  const reply=await retryWhileBusy(()=>call<{confirmed:boolean;tier:string;payment:PaymentReference;expires_at:number}>('confirm_subscription',{tier,payment:q.payment}));
  if(reply.confirmed!==true||reply.tier!==tier||!reply.payment?.payer||!samePayment(reply.payment,q.payment!)||reply.expires_at!==q.quote!.expires_at)throw new Error('The review confirmation could not be verified. Refresh the quote before continuing.');
  return {...q,confirmed:true};
}
export function reconcilePayment(scope:SafeScope,call:PaymentCall=consoleCall):Promise<BillingStatus> {
  return call('get_billing_status',{safe:scope.safe,refresh_index:true});
}
/** What a fresh read of the account says about the plan after an
 * unconfirmed collection: paid, not paid, or still unknown. */
export function checkAgainResult(status:BillingStatus|null,safe:string|null,tier:string):'paid'|'not_paid'|'unknown' {
  if(!safe||!status||status.curators.length!==1)return 'unknown';
  const access=packageAccess(status,safe,status.curators[0].curator,tier);
  return access==='entitled'?'paid':access==='unpaid'?'not_paid':'unknown';
}
/** What the confirmation screen may say once a plan payment went through. */
export interface PlanActivated {tier:'basic'|'pro';lastPaymentAt:string;nextPaymentDue:string}
/**
 * The plan is on for THIS Safe and tier, paid. Fail closed: the read must be this Safe's (name and
 * address), the tier verified as entitled (the same rule as "Check again"), and the curator must report exactly one
 * entitled layer for this tier with a recorded payment and a next payment due in the future. A grant (no paid layer),
 * another tier, a renewal still due or anything unreadable is not success.
 */
export function planActivated(status:BillingStatus|null,scope:Pick<SafeScope,'safe'|'address'>,tier:string,now=Date.now()):PlanActivated|null {
  if(tier!=='basic'&&tier!=='pro')return null;
  if(!status||status.safe!==scope.safe||!sameAddress(status.safe_address,scope.address))return null;
  if(checkAgainResult(status,scope.safe,tier)!=='paid')return null;
  const layers=status.curators[0].billing?.layers?.filter(l=>l.tier===tier)??[];
  if(layers.length!==1)return null;
  const l=layers[0],last=Date.parse(l.last_payment_at??''),due=Date.parse(l.next_payment_due??'');
  if(l.entitled!==true||!Number.isFinite(last)||!Number.isFinite(due)||due<=now)return null;
  return {tier,lastPaymentAt:l.last_payment_at!,nextPaymentDue:l.next_payment_due!};
}
/**
 * The amount of THIS payment, from Activity's payment row (the confirmed quote's amount, never a current price). Only a Paid
 * row for this Safe and tier, recorded at or after the curator's last payment; else null and the screen leaves the amount out.
 */
export function paidAmount(entries:readonly TimelineEntry[],safe:string,tier:string,lastPaymentAt:string):{amount:string;token:string}|null {
  const since=Date.parse(lastPaymentAt);if(!Number.isFinite(since))return null;
  const rows=entries.filter(e=>{
    const t=(e.technical&&typeof e.technical==='object'?e.technical:{}) as {tier?:unknown;state?:unknown;amount?:unknown;payer_safe?:unknown};
    return e.category==='payment'&&t.tier===tier&&t.state==='active'&&t.payer_safe===safe&&typeof t.amount==='string'&&/^\d+(\.\d+)?$/.test(t.amount)&&e.time*1000>=since;
  }).sort((a,b)=>b.time-a.time);
  if(!rows.length)return null;
  const t=rows[0].technical as {amount:string;token_symbol?:unknown};
  return {amount:/^\d+\.0+$/.test(t.amount)?t.amount.replace(/\.0+$/,''):t.amount,token:typeof t.token_symbol==='string'&&t.token_symbol?t.token_symbol:'USDC'};
}
export class ReviewChanged extends Error {constructor(public fresh:SubscriptionQuote){super('The quote changed. Review and confirm the current terms.');}}
const assertCurrent=(valid:()=>boolean)=>{if(!valid())throw new Error('The selected wallet or plan changed. No further request was sent.');};
async function freshReview(q:SubscriptionQuote,scope:SafeScope,call:PaymentCall,valid:()=>boolean):Promise<SubscriptionQuote>{
  const block=quoteBlock(q,scope,q.quote?.terms.tier_id??'');if(block)throw new Error(block);assertCurrent(valid);
  const fresh=await retryWhileBusy(()=>call<SubscriptionQuote>('present_subscription_quote',{safe:scope.safe,tier:q.quote!.terms.tier_id}));assertCurrent(valid);
  if(!sameReview(q,fresh))throw new ReviewChanged(fresh);
  const freshBlock=quoteBlock(fresh,scope,q.quote!.terms.tier_id);if(freshBlock)throw new Error(freshBlock);return fresh;
}
export async function confirmReviewedPayment(q:SubscriptionQuote,scope:SafeScope,options:{call?:PaymentCall;valid?:()=>boolean}={}):Promise<SubscriptionQuote>{
  const call=options.call??consoleCall,valid=options.valid??(()=>true);
  const fresh=await freshReview(q,scope,call,valid);assertCurrent(valid);
  return confirmPayment(fresh,scope,call);
}
export async function prepareSubscriptionApproval(q:SubscriptionQuote,scope:SafeScope,onApprovalRequired:(request:SubscriptionApprovalRequest)=>void|Promise<void>,options:{call?:PaymentCall;valid?:()=>boolean}={}):Promise<void>{
  const valid=options.valid??(()=>true),fresh=await freshReview(q,scope,options.call??consoleCall,valid);
  if(!paymentAuthority(fresh,scope))throw new Error('Confirm the current payment terms before preparing an approval.');
  assertCurrent(valid);await onApprovalRequired({scope,payment:fresh.payment!,tier:fresh.quote!.terms.tier_id,quote:fresh});
}
