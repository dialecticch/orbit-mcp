// A plan bought or renewed on Change plan goes on to its approval: the page reads the plan's price for this wallet, confirms it,
// and hands it to the plan's approval in Changes to approve.
// A busy or rate-limited answer (HTTP 429, a cooldown) is waited out a few times before the page says "Try again in a moment".
// Nothing raw is passed to the page.
import {refusalData,subscriptionBusy} from '../api';
import type {SafeScope} from './ownerNavigation';
import {confirmReviewedPayment,prepareSubscriptionApproval,presentQuote,ReviewChanged,type PaymentCall,type SubscriptionApprovalRequest,type SubscriptionQuote} from './subscriptionPayment';

export type PlanApproval=
 /** Handed to the approval (the page has moved on to Changes to approve). */
 {state:'staged'}
 /** A payment for this plan was already received; it is turning on. */
 |{state:'activating'}
 /** The plan's price for this wallet isn't the one shown; `price` is the new one ("0.02 USDC"). */
 |{state:'price_changed';price:string}
 /** An earlier plan payment from this wallet isn't confirmed yet (`earlier_payment_unconfirmed`). Retrying here
  * changes nothing; the agent finishing that payment does. */
 |{state:'earlier_payment'}
 /** Busy or rate-limited: wait `ms`, then ask again. */
 |{state:'wait';ms:number}
 /** Anything else: plain words, nothing charged. */
 |{state:'trouble'};

/** After the waits ran out, or for a short busy answer the owner retries. */
export const TRY_MOMENT='Try again in a moment. Nothing was charged.';
/** Anything else that stops the approval from being prepared. */
export const PREPARE_TROUBLE='Your payment couldn’t be prepared just now. Try again in a moment. Nothing was charged.';
/** What holds a new plan while an earlier payment is confirmed, and the one step that clears it. Never "try again". */
export const EARLIER_PAYMENT_WORDS='Your last plan payment is still being confirmed, so a new plan can’t start yet. This keeps you from paying twice. Nothing new was charged. Tell your agent: “Finish my plan payment.”';
/** Orbit's typed refusal while an earlier payment's outcome is open. */
export const earlierPaymentOpen=(error:unknown):boolean=>refusalData(error)?.code==='earlier_payment_unconfirmed';
export const ACTIVATING_WORDS='Your payment was received and your plan is turning on. There’s nothing more to do.';
export const priceChangedWords=(price:string)=>`The price is now ${price}. Press Continue to go on with this price.`;

/** A busy, cooldown or rate-limit answer, and how long to wait (1 to 30 s; 5 s when it doesn't say). Null otherwise. */
export function cooldownMs(error:unknown):number|null {
 const e=error as {status?:unknown;message?:unknown}|null;
 const text=typeof e?.message==='string'?e.message:'';
 const limited=subscriptionBusy(error)||e?.status===429||/\b429\b|cooldown|retry[_ ]after|rate.?limit|too many requests|checked a moment ago/i.test(text);
 if(!limited)return null;
 const m=/retry[_ ]after(?:_s)?["']?\s*[:=]\s*(\d+(?:\.\d+)?)/i.exec(text);
 const s=m?Number(m[1]):5;
 return Math.round(Math.min(30,Math.max(1,Number.isFinite(s)?s:5))*1000);
}

/** "0.0200" -> "0.02", "200.00" -> "200"; null when it isn't a plain amount. */
export function plainAmount(x:string):string|null {
 const t=x.trim();
 return /^\d+(\.\d+)?$/.test(t)?(t.includes('.')?t.replace(/0+$/,'').replace(/\.$/,''):t):null;
}
/** "0.0200" and "0.02" are the same price. */
const samePrice=(a:string,b:string)=>plainAmount(a)!==null&&plainAmount(a)===plainAmount(b);

/**
 * One attempt: the price for this wallet and plan, confirmed, then the approval. `expected` is the price the owner
 * was shown (the catalog's amount); a different one stops before anything is confirmed. Never throws.
 */
export async function startPlanApproval(scope:SafeScope,tier:'basic'|'pro',onApprovalRequired:(request:SubscriptionApprovalRequest)=>void|Promise<void>,
 options:{expected?:string|null;call?:PaymentCall}={}):Promise<PlanApproval> {
 const call=options.call;
 const attempt=async(retried:boolean):Promise<PlanApproval>=>{
  const q=call?await call<SubscriptionQuote>('present_subscription_quote',{safe:scope.safe,tier}):await presentQuote(scope.safe,tier);
  if(q.activating===true)return {state:'activating'};
  const terms=q.quote?.terms;
  if(options.expected&&terms?.amount_human&&!samePrice(options.expected,terms.amount_human))return {state:'price_changed',price:`${plainAmount(terms.amount_human)??terms.amount_human} ${terms.token_symbol}`};
  try{
   const reviewed=await confirmReviewedPayment(q,scope,call?{call}:{});
   await prepareSubscriptionApproval(reviewed,scope,onApprovalRequired,call?{call}:{});
   return {state:'staged'};
  }catch(e){
   // The terms moved between two reads (a new quote window): read them once more.
   if(e instanceof ReviewChanged&&!retried)return attempt(true);
   throw e;
  }
 };
 try{return await attempt(false);}
 catch(e){
  if(earlierPaymentOpen(e))return {state:'earlier_payment'};
  const ms=cooldownMs(e);
  return ms!==null?{state:'wait',ms}:{state:'trouble'};
 }
}
