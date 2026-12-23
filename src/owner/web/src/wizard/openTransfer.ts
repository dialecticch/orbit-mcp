// The payment for the protection wallet's fees that Orbit made and that isn't settled yet: what the page says about it, in
// setup, on an added network and in Settings › Protection.
type Payment={lastEnable?:string;transactionHash?:string;transfer_state?:string};
/** Orbit calls no plan with an open payment `available`; Check again may send exactly this one again. */
export const openTransfer=(plan:Payment|null)=>plan?.lastEnable==='pending'&&!!plan.transactionHash;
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
