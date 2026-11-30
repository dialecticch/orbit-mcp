// The page's checkout with the billing service. Start, receipts and invoices go through local Orbit (console
// actions). "Subscribe and pay" records the page acceptance through Orbit's owner route (`/api/owner/checkout`, never
// an agent tool), then the browser submits the details directly to the billing service's one-time
// `/c/{token}/submit`, so it sees the person's real connection. The text shown is the billing service's own, verbatim.
import {TOKEN,consoleCall} from '../api';

/** `start_checkout`: needed:false means continue as before. */
export interface CheckoutStart {
  needed:boolean;state:string;checkout_id?:string;tier?:string;
  owner_words?:string;text_hash?:string;terms_url?:string;withdrawal_line?:string|null;
  ip_country?:string|null;prefill_country?:string|null;closed?:boolean;free_kept?:boolean;
  /** `country_change` when the checkout only updates the country (nothing to pay). */
  purpose?:'plan'|'country_change';country?:string;
  /** A country update's own question (billing's words); there are no plan details to read. */
  final_question?:string;
  /** `state: renewal_offer`: automatic renewal is offered before the plan details (the plan's signed price and period). */
  renewal?:{tier:'basic'|'pro';max_price_per_period:string;period_s:number;period?:string;replaces?:'basic'|'pro'|null};
  /** `state: terms_needed`: Orbit's Terms come first (accepted in the card, then the checkout starts). */
  terms?:import('../api').TermsStatus;
}
/** What Orbit says after each page step. */
export interface CheckoutAnswer {
  state:'ready'|'complete'|'needs_address'|'needs_acceptance'|'closed_market'|'not_changed'|'question'|'confirm_in_orbit'|'try_later'|'refused'|'waiting'|'no_checkout'|'no_key'|'expired'|'not_needed'|string;
  submit_url?:string;owner_words?:string;text_hash?:string;changed?:'text'|'withdrawal_line'|'none';
  withdrawal_line?:string|null;notice?:string|null;
  /** A country question that changed since it was shown (billing's new words). */
  final_question?:string;
}

/** Billing down, unreachable, or answering oddly: the plan doesn't change. */
export const TRY_SHORTLY='Plans can’t be bought right now. Please try again shortly. Your current plan and your Free plan keep working. Nothing was charged.';
/** After the withdrawal line changed for the country chosen. */
export const READ_LINE='Please read the line under the button, then press it again.';

export const payLabel=(price:string|null)=>price?`Subscribe and pay ${price}`:'Subscribe and pay';

/** `country` only when the person chose one other than the pre-filled country; billing checks it first. */
export function startCheckout(safe:string,tier:'basic'|'pro',country?:string):Promise<CheckoutStart> {
  return consoleCall<CheckoutStart>('start_checkout',country?{safe,tier,country}:{safe,tier});
}

/** Billing's "Country of residence · Change". The owner's own act on the page is the request. */
export const COUNTRY_REQUEST='Change my country of residence';
export function changeCountry(safe:string,_tier:'basic'|'pro',country?:string):Promise<CheckoutStart> {
  return consoleCall<CheckoutStart>('change_country',{safe,country:country??'',user_reply:COUNTRY_REQUEST});
}

/** The owner route; any failure reads as "try again shortly". */
export async function ownerCheckout(body:Record<string,unknown>,f:typeof fetch=fetch):Promise<CheckoutAnswer> {
  try{
    const res=await f('/api/owner/checkout',{method:'POST',headers:{Authorization:`Bearer ${TOKEN}`,'Content-Type':'application/json'},body:JSON.stringify(body)});
    const b=await res.json().catch(()=>({}));
    return typeof b?.state==='string'?b as CheckoutAnswer:{state:'try_later',owner_words:b?.owner_words??TRY_SHORTLY};
  }catch{return {state:'try_later',owner_words:TRY_SHORTLY};}
}

/** `confirm_reply`: a country update's answer ("Confirm"); no email then (billing keeps the one it has). */
export interface Details {email:string;country:string;billing_address?:string;withdrawal_reply?:string;confirm_reply?:string}
/** The browser's own submit to the billing service (real IP). A refusal keeps its plain words. */
export async function submitDirect(url:string,d:Details,f:typeof fetch=fetch):Promise<{status?:string;owner_words?:string;error?:string}|null> {
  const body:Partial<Details>={};
  if(d.email.trim())body.email=d.email.trim();
  body.country=d.country.trim().toUpperCase();
  if(d.billing_address?.trim())body.billing_address=d.billing_address.trim();
  if(d.withdrawal_reply)body.withdrawal_reply=d.withdrawal_reply;
  if(d.confirm_reply)body.confirm_reply=d.confirm_reply;
  try{
    const res=await f(url,{method:'POST',headers:{'Content-Type':'application/json'},body:JSON.stringify(body)});
    const b=await res.json().catch(()=>null);
    return b&&typeof b==='object'?b:null;
  }catch{return null;}
}

/** One press of "Subscribe and pay": accept the shown text, submit directly, keep Orbit in step. */
export async function payPress(o:{safe:string;checkoutId:string;textHash:string;details:Details;tier:'basic'|'pro'},f:typeof fetch=fetch):Promise<CheckoutAnswer> {
  const confirm=await ownerCheckout({step:'confirm',safe:o.safe,checkout_id:o.checkoutId,text_hash:o.textHash},f);
  if(confirm.state!=='ready'||!confirm.submit_url)return confirm;
  const r=await submitDirect(confirm.submit_url,o.details,f);
  if(!r)return {state:'try_later',owner_words:TRY_SHORTLY};
  if(!r.status)return {state:r.error==='link_expired'?'expired':'refused',owner_words:r.owner_words??TRY_SHORTLY};
  const res=await ownerCheckout({step:'result',safe:o.safe,result:r},f);
  // A move into a new tax treatment can't be accepted without the key; the same press finishes over Orbit's keyed path.
  if(res.state==='confirm_in_orbit'&&o.details.confirm_reply){
    const b:Record<string,unknown>={step:'country_confirm',safe:o.safe,country:o.details.country.trim().toUpperCase()};
    if(o.details.billing_address?.trim())b.billing_address=o.details.billing_address.trim();
    return ownerCheckout(b,f);
  }
  // The browser's answer can't carry the withdrawal line; Orbit asks for it.
  if(res.state==='needs_acceptance'&&res.changed==='none')
    return ownerCheckout({step:'line',safe:o.safe,email:o.details.email,country:o.details.country},f);
  return res;
}

/** Receipt: Orbit fetched it with the wallet's key. The page never opens
 * it on its own origin: ReceiptDialog renders it in a sandboxed frame. */
export async function fetchReceipt(safe:string,txHash:string):Promise<{html:string}|{words:string}> {
  try{
    const r=await consoleCall<{state:string;html?:string;owner_words?:string}>('get_receipt',{safe,tx_hash:txHash});
    return r.state==='ready'&&r.html?{html:r.html}:{words:r.owner_words??'There’s no receipt for that payment yet. Try again shortly.'};
  }catch{return {words:TRY_SHORTLY};}
}

export function requestInvoice(safe:string,txHash:string,name:string,postal:string):Promise<{state:string;owner_words:string}> {
  return consoleCall('request_invoice',{safe,tx_hash:txHash,name,postal_address:postal});
}
