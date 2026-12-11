// DIA-3418: the confirm card. A page action that needs the owner's wallet stops here: Orbit's
// sentence for exactly this request, one wallet prompt in place with the connected wallet, and the
// public signing page as the fallback for a wallet on another device. The card hands the wrapper
// (ownerSign.ts) the answer, or nothing when the owner cancels; it never sends the change itself.
import {useEffect,useId,useRef,useState} from 'react';
import {useAccount,useSignMessage} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {beginOwnerSign,onOwnerSign,ownerProof,type OwnerQuestion,type OwnerSignRequest} from '../ownerSign';

type View={kind:'loading'}|{kind:'failed';line:string}|{kind:'question';q:OwnerQuestion};

/** Words for a wallet that didn't sign: the setup's own. */
export const WALLET_WORDS={
 cancelled:'You cancelled in your wallet. Nothing was signed.',
 failed:'Your wallet didn’t sign. Nothing was changed; try again.',
};

export function OwnerSignDialog() {
 const id=useId();
 const [request,setRequest]=useState<OwnerSignRequest|null>(null);
 const [view,setView]=useState<View>({kind:'loading'});
 const [line,setLine]=useState<string|null>(null);
 const [busy,setBusy]=useState(false);
 const [sig,setSig]=useState(''),[signer,setSigner]=useState('');
 const {isConnected}=useAccount();
 const {signMessageAsync}=useSignMessage();
 const {openConnectModal}=useConnectModal();
 const primary=useRef<HTMLButtonElement>(null);

 const ask=(r:OwnerSignRequest)=>{
  setView({kind:'loading'});
  beginOwnerSign(r.path,r.body).then(q=>setView({kind:'question',q}),(e:Error)=>setView({kind:'failed',line:e.message}));
 };

 useEffect(()=>{
  onOwnerSign(r=>{setRequest(r);setLine(null);setBusy(false);setSig('');setSigner('');ask(r);});
  return()=>onOwnerSign(null);
 },[]);
 useEffect(()=>{if(view.kind==='question')primary.current?.focus?.();},[view.kind]);

 const finish=(proof:string|null)=>{request?.resolve(proof);setRequest(null);};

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
  try{finish(ownerProof(q,await signMessageAsync({message:q.message_to_sign})));}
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
