// "Approve once" in the owner's wallet. The page shows the setup batch's exact digest (from Orbit's own presentation of the
// reviewed batch), the wallet signs it, and at the Safe's threshold the agent sends the approved batch and pays the gas, so
// the owner needs no gas on any network. The agent never signs for anyone; the Safe-app route stays available.
import {useEffect,useRef,useState} from 'react';
import {useAccount,useSignMessage,useSwitchChain} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {consoleCall,refusalData,type SetupsCompared} from '../api';
export type {SetupsCompared};

interface Presented {presentation_id:string;digest:string}
export interface SubmitAnswer {/** `earlier_approval_ran`: the setup changed, and the approval signed before the change is the one that was mined. */ stage:'collected'|'executed'|'sent'|'earlier_approval_ran';owner_words?:string;/** With `sent`: what is out is that earlier approval. */ earlier_approval?:boolean;signature_valid_until?:number|null;have?:number;need?:number;status_ok?:boolean;/** With `earlier_approval_ran`; null when that approval failed. */ compared?:SetupsCompared|null;tx_hash?:string;confirmed?:boolean}

/** A wallet's own "the user said no", by its standard code or error name. */
function declined(e:unknown):boolean{
 const x=e as {code?:number;name?:string;cause?:{code?:number}};
 return x?.code===4001||x?.cause?.code===4001||x?.name==='UserRejectedRequestError';
}

/** Step 2 of the one "Approve with your wallet" button. */
export const STEP_TWO='Step 2 of 2: approve your setup in your wallet.';

/** Orbit sent the approved setup and no network answer has confirmed it yet. Never "try again": a second
 *  signature would only race the one already out. The review checks by itself and moves on once it lands. */
export const SENT_UNCONFIRMED='Your setup was sent. Orbit is still confirming it; this page moves on by itself.';
/** An approval signed before the setup changed is still out, so nobody says that this one was sent. */
export const EARLIER_OPEN='An earlier approval of yours is on its way. The one you just signed hasn’t been sent.';
/** The earlier approval is the one that ran, from an Orbit that gave no words of its own. */
export const EARLIER_RAN='Your earlier approval went through. The one you just signed did not run. Check the setup that is active now.';
/** How long "sent, still confirming" holds before the page offers a retry: eight of the review's own 15 s checks.
 *  Orbit has already waited up to about 140 s for a receipt before it answered "sent". A broadcast that was dropped
 *  never lands, so the owner isn't left on a screen with no way on; a retry is safe (the Safe nonce binds the
 *  transaction, so at most one runs). A landing one moves the review on before this ends. */
export const SENT_CONFIRM_MAX_MS=120_000;
/** Orbit was asked to send and its answer didn't come back. It may have gone out, so never "nothing was sent". */
export const SUBMIT_UNKNOWN_KEPT='Orbit couldn’t confirm your approval yet. If it went through, this page moves on by itself. If nothing changes in a minute, try again.';
/** The same where the page has no signature Orbit would still take, so the wallet is asked again. */
export const SUBMIT_UNKNOWN=`${SUBMIT_UNKNOWN_KEPT} Your wallet will then ask you to sign the same approval once more.`;
/** Added to Orbit's own sentence where the page has no signature Orbit would still take. */
export const WALLET_ASKS_AGAIN='Your wallet will ask you to sign once more.';
/** Shown only while the page really sends the kept signature again. */
export const SENDING_AGAIN='Orbit sends your approval again. You don’t need to sign.';
interface SubmitRefusal {owner_words?:unknown;signature_valid_until?:unknown;network_fee_wei?:unknown}
/** The network fee Orbit asks a yes for before it sends the same signature (its `owner_words` are then the question). */
export function feeAsked(e:unknown):string|null{
 const fee=(refusalData(e) as SubmitRefusal|null)?.network_fee_wei;
 return typeof fee==='string'&&/^\d+$/.test(fee)?fee:null;
}
/** The sentence for an error after Orbit was asked to send: Orbit's own words where it gave some ("wasn't sent" only where
 *  it proved that for every try), else the uncertain one. `held`: the page still has the signature. */
export function submitFailedWords(e:unknown,held:boolean):string{
 const said=(refusalData(e) as SubmitRefusal|null)?.owner_words;
 // A question about the fee can only be answered with the signature it is about.
 if(typeof said==='string'&&said.trim()&&(held||!feeAsked(e)))return held?said.trim():`${said.trim()} ${WALLET_ASKS_AGAIN}`;
 return held?SUBMIT_UNKNOWN_KEPT:SUBMIT_UNKNOWN;
}
/** Whether Orbit may still take the same signature after this error: it says until when, its answer was lost, or it couldn't
 *  read the network. Any other refusal (the approval ran out, was used, or the wallet moved on) ends it. */
export function signatureStillGood(e:unknown):boolean{
 if(typeof (refusalData(e) as SubmitRefusal|null)?.signature_valid_until==='number')return true;
 const status=(e as {status?:number}|null)?.status;
 return status===undefined||status>=500;
}

/** The plain sentence for what Orbit answered after a signature. */
export function approvalWords(a:SubmitAnswer):{done:boolean;sentence:string} {
 if(a.stage==='sent')return {done:false,sentence:a.earlier_approval===true?EARLIER_OPEN:SENT_UNCONFIRMED};
 if(a.stage==='earlier_approval_ran')return {done:false,sentence:a.owner_words?.trim()||EARLIER_RAN};
 if(a.stage==='executed')return a.status_ok===false
  ?{done:false,sentence:'Your setup was sent but didn’t go through. Nothing changed in your wallet; try again.'}
  :{done:true,sentence:'Approved. Your agent sent your setup and paid for it.'};
 const left=Math.max((a.need??0)-(a.have??0),0);
 return {done:false,sentence:left>0?`Signed. ${left} more ${left===1?'wallet signs':'wallets sign'} next, from this page.`:'Signed.'};
}

/** The whole code, in groups of four so it is easy to compare with the wallet. Never shortened: a shortened code matches
 * any other that shares its ends. */
export const groupedCode=(digest:string)=>digest.replace(/^0x/,'').match(/.{1,4}/g)?.join(' ')??digest;

/** The plain line when Orbit's presentation isn't the transaction this page reviewed. */
export const APPROVAL_CHANGED='This approval changed since you opened it. Review it again.';

/** The plain sentence when the account that signs isn't one of this wallet's owners, naming the account to
 *  switch to when the page knows the owners. Addresses are shown in full (bundle test). */
export function notOwnerWords(owners:string[]|null|undefined):string{
 const known=(owners??[]).filter(o=>/^0x[0-9a-fA-F]{40}$/.test(o));
 const to=known.length===1?`Switch to ${known[0]} in your wallet`:known.length>1?`Switch to ${known.join(' or ')} in your wallet`:'Switch to an owner account in your wallet';
 return `This account isn’t an owner of this wallet, so nothing was sent. ${to}, then try again.`;
}
/** Orbit's refusal when the signature recovers an account that isn't an owner (admit_signer). */
export const notOwnerRefusal=(e:unknown)=>/not an owner of this safe/i.test(String((e as Error)?.message??''));

export function WalletApproveSetup({safe,chainId,onDone,before,expectedSafeTxHash,acknowledge,owners,autoStart=false,onEarlierRan}:{safe:string;chainId:number;onDone:()=>void;
 /** Another approval than the one on screen ran: Orbit's words for it. The review reads everything again. */
 onEarlierRan?:(words:string,compared:SetupsCompared|null)=>void;
 /** Step 2 of 2 of the button the owner already pressed (their limits are signed): the wallet is asked once, as soon as
  *  this reviewed setup is on screen, without another click. Never again after that: a cancel leaves "Try again". */
 autoStart?:boolean;
 /** The wallet's owners when the page knows them; a connected account that isn't one is never asked to sign. */
 owners?:string[]|null;
 /** Records the owner's acknowledgement of the protection line, first; never blocks the approval. */
 acknowledge?:()=>Promise<unknown>;
 /** The SafeTx hash of the reviewed transaction on screen. Only a presentation whose digest is exactly this
  *  hash is ever signed. */
 expectedSafeTxHash:string;
 /** The agent's limits, signed first in the same sitting; resolves false to stop before the setup signature. */
 before?:{run:()=>Promise<boolean>}}) {
 const {isConnected,chainId:walletChain,address}=useAccount();
 const {openConnectModal}=useConnectModal();
 const {switchChainAsync}=useSwitchChain();
 const {signMessageAsync}=useSignMessage();
 const [presented,setPresented]=useState<Presented|null>(null);
 const [busy,setBusy]=useState(false);
 const [line,setLine]=useState<string|null>(null);
 const [sent,setSent]=useState(false);
 // "Sign with the next wallet" only once a signature was collected and more are needed; otherwise "Try again".
 const [nextWallet,setNextWallet]=useState(false),[failed,setFailed]=useState(false);
 // Sent and not yet confirmed: no button to sign again; the review moves on once it lands.
 const [confirming,setConfirming]=useState(false);
 // The setup ran: nothing is left to approve here, so there is no button until the review moves on.
 const [done,setDone]=useState(false);
 // Whether Orbit was asked to send in this sitting: after that, an error never means "nothing was sent".
 const submitted=useRef(false);
 // The signature this page collected last and Orbit hasn't answered for: "Try again" sends it again instead of asking the
 // wallet. In memory only, never stored or logged; gone with this screen, another setup or another account.
 const kept=useRef<{digest:string;presentation:string;signer?:string;signature:string}|null>(null);
 useEffect(()=>()=>{kept.current=null;},[]);
 // The fee Orbit asked about, for exactly the kept signature. Only the owner's own "Send it" passes it on, once: a fee that
 // rose again is a new question.
 const [fee,setFee]=useState<string|null>(null);
 useEffect(()=>{if(fee!==null&&kept.current?.signer!==address){setFee(null);setLine(SUBMIT_UNKNOWN);}},[address]); // eslint-disable-line react-hooks/exhaustive-deps
 // A different reviewed transaction never reuses an earlier presentation ("Sign with the next wallet").
 useEffect(()=>{setPresented(null);setNextWallet(false);setFailed(false);setConfirming(false);setDone(false);setFee(null);kept.current=null;},[expectedSafeTxHash]);
 // Still nothing after the bound: the uncertain sentence, with Try again.
 useEffect(()=>{if(!confirming)return;const t=setTimeout(()=>{setConfirming(false);setFailed(true);setLine(kept.current?SUBMIT_UNKNOWN_KEPT:SUBMIT_UNKNOWN);},SENT_CONFIRM_MAX_MS);return()=>clearTimeout(t);},[confirming]);
 const started=useRef(false);
 useEffect(()=>{if(!autoStart||started.current)return;started.current=true;void approve(true);},[autoStart]); // eslint-disable-line react-hooks/exhaustive-deps
 /** Hands one signature to Orbit. An answer settles it, except a send that isn't confirmed yet and that Orbit would find
  *  or repeat with the same signature; an error leaves that to the caller. */
 const submit=async(presentation_id:string,signature:string,feeYes:string|null=null)=>{
  const answer=await consoleCall<SubmitAnswer>('submit_batch_signature',{presentation_id,signature,...(feeYes!==null?{network_fee_yes_wei:feeYes}:{})});
  if(!(answer.stage==='sent'&&typeof answer.signature_valid_until==='number'))kept.current=null;
  const words=approvalWords(answer);
  setLine(words.sentence);
  if(words.done){setPresented(null);setDone(true);onDone();}
  else if(answer.stage==='earlier_approval_ran'){setPresented(null);setDone(true);onEarlierRan?.(words.sentence,answer.compared??null);}
  else if(answer.stage==='sent'){setPresented(null);setConfirming(true);}
  else if(answer.stage==='executed'){setPresented(null);setFailed(true);}
  else setNextWallet(Math.max((answer.need??0)-(answer.have??0),0)>0);
 };
 const approve=async(secondStep=false,feeYes:string|null=null)=>{
  if(!isConnected){openConnectModal?.();return;}
  const known=(owners??[]).filter(o=>/^0x[0-9a-fA-F]{40}$/.test(o));
  if(address&&known.length&&!known.some(o=>o.toLowerCase()===address.toLowerCase())){setLine(notOwnerWords(known));setFailed(true);return;}
  setBusy(true);setLine(null);setFee(null);setSent(false);setFailed(false);submitted.current=false;
  try{
   await acknowledge?.();
   if(before){setLine('Step 1 of 2: sign your agent’s limits in your wallet.');if(!await before.run()){setLine(null);return;}setLine(STEP_TWO);}
   else if(secondStep)setLine(STEP_TWO);
   // Only for exactly the setup on screen, signed by the account that is connected now.
   const again=kept.current&&kept.current.digest.toLowerCase()===expectedSafeTxHash.toLowerCase()&&kept.current.signer===address?kept.current:null;
   if(!again)kept.current=null;
   if(again){
    setSent(true);setLine(SENDING_AGAIN);submitted.current=true;
    await submit(again.presentation,again.signature,feeYes);
    return;
   }
   if(walletChain!==chainId)await switchChainAsync({chainId});
   // One presentation per sitting: every wallet signs the same digest.
   const p=presented??await consoleCall<Presented>('present_batch_for_signing',{safe});
   if(!/^0x[0-9a-fA-F]{64}$/.test(p.digest))throw new Error('unreadable digest');
   // present_batch_for_signing's digest IS the SafeTx hash; anything else is not what the owner reviewed.
   if(p.digest.toLowerCase()!==expectedSafeTxHash.toLowerCase()){setPresented(null);setLine(APPROVAL_CHANGED);return;}
   setPresented(p);
   const signature=await signMessageAsync({message:{raw:p.digest as `0x${string}`}});
   // The wallet signed; say so at once while Orbit sends and confirms it.
   setSent(true);setLine('Approved. Finishing your setup…');
   submitted.current=true;
   kept.current={digest:p.digest,presentation:p.presentation_id,signer:address,signature};
   await submit(p.presentation_id,signature);
  }catch(e){
   setFailed(true);setSent(false);
   // Orbit no longer takes this signature: the next try shows the approval anew and asks the wallet.
   if(submitted.current&&kept.current&&!signatureStillGood(e)){kept.current=null;setPresented(null);}
   setFee(submitted.current&&kept.current?feeAsked(e):null);
   setLine(notOwnerRefusal(e)?notOwnerWords(owners):submitted.current?submitFailedWords(e,!!kept.current):declined(e)?'You declined in your wallet. Nothing was sent.':'Your approval couldn’t be sent. Nothing was sent; try again.');
  }finally{setBusy(false);}
 };
 return <div className="setup-wallet-approve" data-approve="wallet">
  {!done&&<><button className="wz-primary wz-wallet" disabled={busy||confirming} onClick={()=>void approve(false,fee)}>{confirming?'Confirming…':busy?(sent?'Finishing…':'Waiting for your wallet…'):nextWallet&&!failed?'Sign with the next wallet':fee!==null?'Send it':failed?'Try again':'Approve with your wallet'}</button>
  {fee===null&&<p className="wz-small wz-muted">Your agent sends it and pays the network fee, so it costs you nothing.</p>}</>}
  {presented&&!failed&&<p className="wz-small setup-wallet-code" data-digest={presented.digest}>Check that your wallet shows this same code: <code data-full-code>{groupedCode(presented.digest)}</code></p>}
  {line&&<p className="wz-small" role="status">{line}</p>}
 </div>;
}
