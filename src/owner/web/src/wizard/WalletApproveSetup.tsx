// "Approve once" in the owner's wallet. The page shows the setup batch's exact digest (from Orbit's own presentation of the
// reviewed batch), the wallet signs it, and at the Safe's threshold the agent sends the approved batch and pays the gas, so
// the owner needs no gas on any network. The agent never signs for anyone; the Safe-app route stays available.
import {useEffect,useRef,useState} from 'react';
import {useAccount,useSignMessage,useSwitchChain} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {consoleCall} from '../api';

interface Presented {presentation_id:string;digest:string}
export interface SubmitAnswer {stage:'collected'|'executed'|'sent';have?:number;need?:number;status_ok?:boolean;tx_hash?:string;confirmed?:boolean}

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
/** How long "sent, still confirming" holds before the page offers a retry: eight of the review's own 15 s checks.
 *  Orbit has already waited up to about 140 s for a receipt before it answered "sent". A broadcast that was dropped
 *  never lands, so the owner isn't left on a screen with no way on; a retry is safe (the Safe nonce binds the
 *  transaction, so at most one runs). A landing one moves the review on before this ends. */
export const SENT_CONFIRM_MAX_MS=120_000;
/** Orbit was asked to send and its answer didn't come back. It may have gone out, so never "nothing was sent". */
export const SUBMIT_UNKNOWN='Orbit couldn’t confirm your approval yet. If it went through, this page moves on by itself. If nothing changes in a minute, try again. Your wallet will then ask you to sign the same approval once more.';

/** The plain sentence for what Orbit answered after a signature. */
export function approvalWords(a:SubmitAnswer):{done:boolean;sentence:string} {
 if(a.stage==='sent')return {done:false,sentence:SENT_UNCONFIRMED};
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

export function WalletApproveSetup({safe,chainId,onDone,before,expectedSafeTxHash,acknowledge,owners,autoStart=false}:{safe:string;chainId:number;onDone:()=>void;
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
 // Whether Orbit was asked to send in this sitting: after that, an error never means "nothing was sent".
 const submitted=useRef(false);
 // A different reviewed transaction never reuses an earlier presentation ("Sign with the next wallet").
 useEffect(()=>{setPresented(null);setNextWallet(false);setFailed(false);setConfirming(false);},[expectedSafeTxHash]);
 // Still nothing after the bound: the uncertain sentence, with Try again.
 useEffect(()=>{if(!confirming)return;const t=setTimeout(()=>{setConfirming(false);setFailed(true);setLine(SUBMIT_UNKNOWN);},SENT_CONFIRM_MAX_MS);return()=>clearTimeout(t);},[confirming]);
 const started=useRef(false);
 useEffect(()=>{if(!autoStart||started.current)return;started.current=true;void approve(true);},[autoStart]); // eslint-disable-line react-hooks/exhaustive-deps
 const approve=async(secondStep=false)=>{
  if(!isConnected){openConnectModal?.();return;}
  const known=(owners??[]).filter(o=>/^0x[0-9a-fA-F]{40}$/.test(o));
  if(address&&known.length&&!known.some(o=>o.toLowerCase()===address.toLowerCase())){setLine(notOwnerWords(known));setFailed(true);return;}
  setBusy(true);setLine(null);setSent(false);setFailed(false);submitted.current=false;
  try{
   await acknowledge?.();
   if(before){setLine('Step 1 of 2: sign your agent’s limits in your wallet.');if(!await before.run()){setLine(null);return;}setLine(STEP_TWO);}
   else if(secondStep)setLine(STEP_TWO);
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
   const answer=await consoleCall<SubmitAnswer>('submit_batch_signature',{presentation_id:p.presentation_id,signature});
   const words=approvalWords(answer);
   setLine(words.sentence);
   if(words.done){setPresented(null);onDone();}
   else if(answer.stage==='sent'){setPresented(null);setConfirming(true);}
   else if(answer.stage==='executed'){setPresented(null);setFailed(true);}
   else setNextWallet(Math.max((answer.need??0)-(answer.have??0),0)>0);
  }catch(e){
   setFailed(true);setSent(false);
   setLine(notOwnerRefusal(e)?notOwnerWords(owners):submitted.current?SUBMIT_UNKNOWN:declined(e)?'You declined in your wallet. Nothing was sent.':'Your approval couldn’t be sent. Nothing was sent; try again.');
  }finally{setBusy(false);}
 };
 return <div className="setup-wallet-approve" data-approve="wallet">
  <button className="wz-primary wz-wallet" disabled={busy||confirming} onClick={()=>void approve()}>{confirming?'Confirming…':busy?(sent?'Finishing…':'Waiting for your wallet…'):nextWallet&&!failed?'Sign with the next wallet':failed?'Try again':'Approve with your wallet'}</button>
  <p className="wz-small wz-muted">Your agent sends it and pays the network fee, so it costs you nothing.</p>
  {presented&&!failed&&<p className="wz-small setup-wallet-code" data-digest={presented.digest}>Check that your wallet shows this same code: <code data-full-code>{groupedCode(presented.digest)}</code></p>}
  {line&&<p className="wz-small" role="status">{line}</p>}
 </div>;
}
