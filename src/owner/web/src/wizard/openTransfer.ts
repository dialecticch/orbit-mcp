// The payment for the protection wallet's fees that Orbit made and that isn't settled yet: what the page says about it, in
// setup, on an added network and in Settings › Protection.
type Payment={lastEnable?:string;transactionHash?:string;transfer_state?:string;revision?:string;replaces?:{revision?:string;words?:string}|null;offered?:boolean;payment_waits?:boolean};
/** Where closing a payment that is no longer needed stands. `words` are Orbit's, shown as they are. */
export interface ClosePayment {status:'not_needed'|'closing'|'closed'|'arrived'|'not_closed';words:string;feeMax?:string;feeMaxBaseUnits?:string}
/** An earlier top-up of the protection wallet that was never confirmed and can still arrive: Orbit's words, on a plan that
 *  pays again. Shown where the owner is asked to approve. A plan an earlier approval covers starts as usual: Orbit checks
 *  again right before sending. In rare cases both can still arrive. */
export interface EarlierTopUp {owner_words?:string;next?:string}
export const earlierTopUpWords=(plan:{earlier_top_up?:EarlierTopUp|null}|null|undefined):string|null=>{const w=plan?.earlier_top_up?.owner_words;return typeof w==='string'&&w.trim()?w.trim():null;};
/** Orbit waits for an earlier top-up to settle and then turns protection on by itself, as the owner approved with the setup.
 *  Its words are all the page shows meanwhile: nothing to approve, and no attempt that failed. */
export interface WaitingForTopUp {owner_words?:string;/** Unix seconds; can lie in the past while a check is late. */next_check_at?:number}
export const topUpWaitWords=(plan:{available?:boolean;waiting_for_top_up?:WaitingForTopUp|null}|null|undefined):string|null=>{const w=plan?.available===false?plan.waiting_for_top_up?.owner_words:null;return typeof w==='string'&&w.trim()?w.trim():null;};
/** Orbit hasn't answered the plan read in time; it is read again by itself. */
export const PLAN_SLOW='Orbit is taking longer than usual to answer. This page keeps checking by itself.';
/** With no answer for this long, the page no longer says that Orbit goes on by itself: Orbit may have been closed. */
export const TOP_UP_WAIT_OLD_MS=5*60_000;
/** How often the page looks again during that wait, which can last a day. Orbit itself checks every few minutes. */
export const TOP_UP_WAIT_RECHECK_MS=60_000;
/** The plan the owner is asked about. While Orbit offers a new payment in place of the open one, that offer (marked
 *  `offered`), else the plan itself. Not while the open payment isn't needed any more, nor (unless asked for) while protection
 *  was started without it. */
export function shownPlan<T extends Payment&{offer?:unknown;close_payment?:ClosePayment|null;payment_open?:boolean}>(plan:T,alsoStarted=false):T{
 const offer=plan.offer as (T&{available?:boolean})|null|undefined;
 return offer&&offer.available===true&&typeof offer.revision==='string'&&offer.revision!==plan.revision&&!!offer.replaces?.revision&&offer.replaces.revision===plan.revision
  &&plan.close_payment==null&&(alsoStarted||!plan.payment_open)?{...offer,offered:true}:plan;
}
/** A new payment offered in place of an open one, approved by nobody yet: only the owner's Approve may send it. */
export const isReplacement=(plan:Payment|null)=>plan?.offered===true&&!!plan.replaces;
/** Orbit calls no plan with an open payment `available`; Check again may send exactly this one again. */
export const openTransfer=(plan:Payment|null)=>plan?.lastEnable==='pending'&&!!plan.transactionHash&&!isReplacement(plan)&&plan.payment_waits!==true;
/** A request to turn protection on whose outcome is open; an offered replacement isn't one. */
export const requestOpen=(plan:Payment|null)=>(plan?.lastEnable==='pending'||plan?.lastEnable==='unknown')&&!isReplacement(plan);
/** Protection is off and nothing is turning it on: Orbit has stopped checking its payment by itself, or another action went
 *  ahead of that payment (`payment_waits`: it isn't sent again, so there is only a read). `reason` says which. A start that
 *  failed has its own card. */
export const checksEnded=(plan:Payment&{start_checks_ended?:boolean;watchdog_start_failed?:boolean}|null)=>(plan?.start_checks_ended===true||plan?.payment_waits===true)&&plan.watchdog_start_failed!==true;
/** The network has the transfer that pays the protection wallet's fees; not yet confirmed (owner-approved wording). */
export const PENDING_TRANSFER_LINE='The network fees for your protection wallet are on their way. This usually takes a minute or two.';
export const RESEND_HINT='If it’s stuck, Check again can send it again with a higher network fee. Only one of the two can go through, so nothing is paid twice.';
/** While Orbit can't say that the transfer is on its way, the title says how things stand. */
export const NOT_ON_YET_TITLE='Protection isn’t on yet.';
/** The network doesn't know the transfer: nothing is on its way, and Check again sends the same one. */
export const NOT_SENT_LINE='The network doesn’t have the payment for your protection wallet’s network fees.';
export const NOT_SENT_HINT='Check again sends the same payment again. It can only go through once, so you never pay twice.';
/** Orbit can't tell whether the network has it: never "on its way". */
export const UNCONFIRMED_LINE='The payment for your protection wallet’s network fees isn’t confirmed yet.';
export const UNCONFIRMED_HINT='Check again looks once more. If the payment never arrived, Orbit sends it again. It can only go through once, so you never pay twice.';
export const SEE_TRANSFER='See the transfer';
/** The words for an open payment. An Orbit that doesn't say what the network knows counts as not certain. `link`: there is something to see. */
export function transferWords(plan:Payment|null):{state:'on-its-way'|'not-sent'|'unconfirmed';title:string;line:string;hint:string;link:boolean}{
 if(plan?.transfer_state==='on_network')return {state:'on-its-way',title:'Turning on protection.',line:PENDING_TRANSFER_LINE,hint:RESEND_HINT,link:true};
 if(plan?.transfer_state==='not_on_network')return {state:'not-sent',title:NOT_ON_YET_TITLE,line:NOT_SENT_LINE,hint:NOT_SENT_HINT,link:false};
 return {state:'unconfirmed',title:NOT_ON_YET_TITLE,line:UNCONFIRMED_LINE,hint:UNCONFIRMED_HINT,link:true};
}
