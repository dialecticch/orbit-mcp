import { useState } from 'react';
import { useAccount, useSignMessage } from 'wagmi';
import { ConnectButton } from '@rainbow-me/rainbowkit';
import { confirmSafeWallets, type WalletsConfirmation } from '../api';

/** One press records the wallets that control the Safe. When Orbit
 * already has a record, a wallet on that record signs once. */
export function ConfirmWallets({machine,owners,threshold,onDone}:{machine:string;owners:string[];threshold:number;onDone:()=>void}) {
  const [ask,setAsk]=useState<WalletsConfirmation|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null);
  async function confirm(signature?:string,signerAddress?:string) {
    setBusy(true);setError(null);
    try {
      const r=await confirmSafeWallets(machine,owners,threshold,signature,signerAddress);
      if(r.signature_required)setAsk(r);else if(r.confirmed)onDone();
    } catch(e) { setError((e as Error).message||'That didn’t go through.'); }
    finally { setBusy(false); }
  }
  return <div className="confirm-wallets">
    <p>Orbit checks these approval keys before your limits are switched on.</p>
    {ask?.message_to_sign
      ? <SignOnce message={ask.message_to_sign} busy={busy} onSigned={confirm}/>
      : <button className="primary" disabled={busy} onClick={()=>confirm()}>{busy?'Confirming…':'Confirm these approval keys'}</button>}
    {error&&<p role="alert" className="small">{error}</p>}
  </div>;
}

function SignOnce({message,busy,onSigned}:{message:string;busy:boolean;onSigned:(signature:string,signerAddress?:string)=>void}) {
  const {isConnected,address}=useAccount();
  const {signMessageAsync,isPending}=useSignMessage();
  const [error,setError]=useState<string|null>(null);
  async function sign() {
    setError(null);
    // The connected wallet is named, so a wallet that is itself a
    // contract (another Safe) is checked as one.
    try { onSigned(await signMessageAsync({message}),address); }
    catch(e) { const m=(e as Error).message||''; setError(m.includes('User rejected')?'You cancelled the signing request.':'The signature didn’t go through.'); }
  }
  return <div>
    <p className="small">Sign once with an approval key for your wallet.</p>
    <ConnectButton showBalance={false} chainStatus="none" accountStatus="address"/>
    <button className="primary" disabled={busy||isPending||!isConnected} onClick={sign}>{isPending?'Check your approval key…':'Sign and confirm'}</button>
    {error&&<p role="alert" className="small">{error}</p>}
  </div>;
}
