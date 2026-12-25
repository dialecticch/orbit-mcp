// DIA-3418: the confirm card. A page action that needs the owner's wallet stops here: Orbit's
// sentence for exactly this request, one wallet prompt in place with the connected wallet, and the
// public signing page as the fallback for a wallet on another device. The card hands the wrapper
// (ownerSign.ts) the answer, or nothing when the owner cancels; it never sends the change itself.
import {useEffect,useId,useRef,useState} from 'react';
import {useAccount,useSignMessage} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {beginOwnerSign,forgetOpen,keepOpen,onOwnerSign,openAfterReload,ownerProof,sendAgain,signerHint,type OwnerQuestion,type OwnerSignRequest} from '../ownerSign';
import {checkReview} from '../console/reviewHold';
import {APPROVE_STILL_WAITS} from '../console/NeedsYouList';
import {forgetReads} from '../sharedReads';

type View={kind:'loading'}|{kind:'failed';line:string}|{kind:'question';q:OwnerQuestion};

/** Words for a wallet that didn't sign: the setup's own. */
export const WALLET_WORDS={
 cancelled:'You cancelled in your wallet. Nothing was signed.',
 failed:'Your wallet didn’t sign. Nothing was changed; try again.',
};

/** When a request kept across a reload is refused, and the server gave no words of its own. */
export const RESUMED_FAILED='That didn’t go through. Nothing was changed. Try again from the page.';

/** The same, with no answer: it may have gone through. The page's views are read again behind it. */
export const RESUMED_UNCONFIRMED='Orbit couldn’t confirm this, so it may have gone through. Look at the page again before you repeat it.';

/** `onResumed`: a request kept across a reload went through, or may have; the page reads its views again. */
export function OwnerSignDialog({onResumed}:{onResumed?:()=>void}={}) {
 const id=useId();
 const [request,setRequest]=useState<OwnerSignRequest|null>(null);
 const [view,setView]=useState<View>({kind:'loading'});
 const [line,setLine]=useState<string|null>(null);
 const [busy,setBusy]=useState(false);
 const [sig,setSig]=useState(''),[signer,setSigner]=useState('');
 const {isConnected,address}=useAccount();
 const {signMessageAsync}=useSignMessage();
 const {openConnectModal}=useConnectModal();
 const primary=useRef<HTMLButtonElement>(null);
 const resumed=useRef(onResumed);resumed.current=onResumed;

 const ask=(r:OwnerSignRequest)=>{
  setView({kind:'loading'});
  beginOwnerSign(r.path,r.body).then(q=>setView({kind:'question',q}),(e:Error)=>setView({kind:'failed',line:e.message}));
 };

 useEffect(()=>{
  onOwnerSign(r=>{setRequest(r);setLine(null);setBusy(false);setSig('');setSigner('');ask(r);});
  // A card left open before a reload comes back while its confirmation is still valid. Its first
  // caller is gone, so the card sends the request itself once the owner signs.
  const open=openAfterReload();
  if(open){
   // An approval of a waiting action isn't offered again before the list was read.
   const unconfirmed=()=>{
    forgetOpen();forgetReads();setView({kind:'failed',line:RESUMED_UNCONFIRMED});
    const id=/^\/api\/confirmations\/([^/]+)\/approve$/.exec(open.path)?.[1];
    if(id)void checkReview(decodeURIComponent(id),APPROVE_STILL_WAITS);
    resumed.current?.();
   };
   const r:OwnerSignRequest={path:open.path,body:open.body,resolve:proof=>{
    if(!proof)return;
    setRequest(r);setBusy(true);
    sendAgain(open,proof).then(async res=>{
     forgetOpen();
     if(res.ok){forgetReads();setRequest(null);resumed.current?.();return;}
     const b=await res.json().catch(()=>null);
     if(res.status>=500&&!b?.code){unconfirmed();return;}
     setView({kind:'failed',line:typeof b?.error==='string'?b.error:RESUMED_FAILED});
    },unconfirmed).finally(()=>setBusy(false));
   }};
   setRequest(r);setView({kind:'question',q:open.q});
  }
  return()=>onOwnerSign(null);
 },[]);
 // Kept for a reload while the question is open; forgotten once answered or cancelled.
 useEffect(()=>{if(request&&view.kind==='question')keepOpen({path:request.path,body:request.body,q:view.q});},[request,view]);
 useEffect(()=>{if(view.kind==='question')primary.current?.focus?.();},[view.kind]);

 const finish=(proof:string|null)=>{forgetOpen();const r=request;setRequest(null);r?.resolve(proof);};

 // A question that ran out of time is never signed: Orbit is asked again.
 const fresh=(q:OwnerQuestion)=>{
  if(q.expires_at*1000>Date.now())return true;
  if(request)ask(request);
  return false;
 };

 const signHere=async(q:OwnerQuestion)=>{
  if(!fresh(q))return;
  if(!isConnected){openConnectModal?.();return;}
  setBusy(true);setLine(null);
  try{const s=await signMessageAsync({message:q.message_to_sign});finish(ownerProof(q,s,signerHint(s,address)));}
  catch(e){setLine(/reject|denied|cancel/i.test(String((e as Error)?.message??''))?WALLET_WORDS.cancelled:WALLET_WORDS.failed);}
  finally{setBusy(false);}
 };

 const pasted=(q:OwnerQuestion)=>{if(fresh(q))finish(ownerProof(q,sig,signer));};

 if(!request)return null;
 return <div className="owner-sign-scrim">
  <section className="owner-sign" role="dialog" aria-modal="true" aria-labelledby={`${id}-title`} data-owner-sign={view.kind}
   onKeyDown={e=>{if(e.key==='Escape'&&!busy){e.stopPropagation();finish(null);}}}>
   <h2 id={`${id}-title`}>Confirm with your wallet</h2>
   {view.kind==='loading'&&<p role="status">Getting your confirmation ready…</p>}
   {view.kind==='failed'&&<>
    <p role="alert">{view.line}</p>
    <div className="actions"><button type="button" onClick={()=>finish(null)}>Cancel</button></div>
   </>}
   {view.kind==='question'&&<>
    <p className="owner-sign-sentence">{view.q.sentence}</p>
    {line&&<p role="status">{line}</p>}
    <div className="actions">
     <button ref={primary} type="button" className="primary" disabled={busy} onClick={()=>void signHere(view.q)}>
      {busy?'Check your wallet…':isConnected?'Sign with your wallet':'Connect your wallet'}
     </button>
     <button type="button" disabled={busy} onClick={()=>finish(null)}>Cancel</button>
    </div>
    <details className="owner-sign-elsewhere">
     <summary>Sign on the signing page instead</summary>
     <p>Open the signing page on the device that holds your wallet, sign there, then paste the signature here.</p>
     <p><a href={view.q.signing_link} target="_blank" rel="noreferrer noopener">Open the signing page</a></p>
     <label htmlFor={`${id}-sig`}>Signature</label>
     <input id={`${id}-sig`} className="mono" autoComplete="off" spellCheck={false} placeholder="0x…" value={sig} onChange={e=>setSig(e.target.value)}/>
     <label htmlFor={`${id}-signer`}>Contract wallet address (only if your Safe is owned by one)</label>
     <input id={`${id}-signer`} className="mono" autoComplete="off" spellCheck={false} value={signer} onChange={e=>setSigner(e.target.value)}/>
     <div className="actions"><button type="button" disabled={busy||!sig.trim()} onClick={()=>pasted(view.q)}>Confirm</button></div>
    </details>
   </>}
  </section>
 </div>;
}
