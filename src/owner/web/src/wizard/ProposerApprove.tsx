import {useState} from 'react';
import {useAccount,useSignTypedData,useSwitchChain} from 'wagmi';
import {ConnectButton,useConnectModal} from '@rainbow-me/rainbowkit';
import {consoleCall} from '../api';
import {networkName} from './InitialNetworkChoice';
import {SafeKeyRecovery} from './SafeKeyRecovery';

/** The EIP-712 delegate message exactly as Orbit presented it. */
export interface DelegateTyped {types:Record<string,{name:string;type:string}[]>;primaryType:string;domain:{name:string;version:string;chainId:number;safe:string};message:{delegateAddress:string;totp:string;action:string}}

/** The Safe Queue Service delegate approval is built here, in the same structure as the static sign page
 * (sign-core delegateTypedData, link v=2). Orbit supplies only the delegate address, the hour counter and the Safe;
 * any other shape, another network, another Safe, the old Transaction Service domain or a malformed value is
 * refused before the wallet is asked. wagmi wants numbers as bigint. The domain type list is given explicitly:
 * left implied, the non-standard `safe` field would be dropped and the wallet would sign another message. */
/** The presented approval names another network. Trying again fails the same way, so the page says so. */
export class DelegateNetworkMismatch extends Error {}
export const WRONG_NETWORK_APPROVAL='Orbit prepared this approval for a different network, so nothing was signed. Ask your agent to check which network this wallet is on.';
const ADDRESS=/^0x[0-9a-fA-F]{40}$/;
export const DELEGATE_DOMAIN_TYPES=[{name:'name',type:'string'},{name:'version',type:'string'},{name:'chainId',type:'uint256'},{name:'safe',type:'address'}] as const;
export function delegateWalletTypedData(t:DelegateTyped,chainId:number,safe:string){
 const delegate=t?.message?.delegateAddress,totp=t?.message?.totp,domainSafe=t?.domain?.safe;
 if(t?.domain&&t.domain.chainId!==undefined&&Number(t.domain.chainId)!==chainId)throw new DelegateNetworkMismatch('The approval Orbit presented is for another network.');
 if(t?.primaryType!=='Delegate'||t.domain?.name!=='Safe Queue Service'||t.domain?.version!=='1.0'||Number(t.domain?.chainId)!==chainId
  ||typeof domainSafe!=='string'||!ADDRESS.test(domainSafe)||typeof safe!=='string'||!ADDRESS.test(safe)||domainSafe.toLowerCase()!==safe.toLowerCase()
  ||t.message?.action!=='add'
  ||typeof delegate!=='string'||!ADDRESS.test(delegate)||!/^\d{1,20}$/.test(String(totp)))
  throw new Error('The approval Orbit presented is not the expected proposer approval.');
 return {domain:{name:'Safe Queue Service',version:'1.0',chainId:BigInt(chainId),safe:domainSafe as `0x${string}`},
  types:{EIP712Domain:[...DELEGATE_DOMAIN_TYPES],Delegate:[{name:'delegateAddress',type:'address'},{name:'totp',type:'uint256'},{name:'action',type:'string'}]},primaryType:'Delegate' as const,
  message:{delegateAddress:delegate as `0x${string}`,totp:BigInt(String(totp)),action:'add'}};
}

/** Orbit couldn't register the key (refused, unreachable, rate limited) and the setup goes by file instead. */
export const registrationFellBack=(outcome:string|null|undefined)=>!!outcome&&outcome.startsWith('registration_');
/** A wallet's own "the user said no", by its standard code or error name. */
function declined(e:unknown):boolean{
 const x=e as {code?:number;name?:string;cause?:{code?:number}};
 return x?.code===4001||x?.cause?.code===4001||x?.name==='UserRejectedRequestError';
}

/** The approval, in the sign-ceremony pattern: connect a wallet, be on the
 * Safe's network, sign, and let Orbit check the signer is an owner. Each
 * failure has its own plain sentence; "nothing changed on your Safe" is said
 * only when nothing can have changed. As an optional offer (`className` set
 * to a secondary style) it stays one quiet button: when no wallet is
 * connected, the button opens the wallet chooser. */
export function ProposerApprove({safe,safeAddress,chain,chainId,label='Approve with your approval key',onDone,onOutcome,className='wz-primary',owners}:{safe:string;
 /** The Safe's address when the page knows it: the approval must name this Safe. Otherwise the Safe Orbit names. */ safeAddress?:string|null;
 /** The wallet's owners when the page knows them; the connected account is checked before any prompt. */ owners?:string[]|null;
 /** The Safe's network key and id: the approval is signed for it. */ chain:string;chainId:number;
 label?:string;onDone:()=>void|Promise<void>;
 /** The outcome Orbit answered, so the caller can take the setup to the file on a registration_* fallback. */ onOutcome?:(outcome:string)=>void;
 /** A non-blocking offer renders as a secondary action. */ className?:string}){
 const {address,isConnected,chainId:walletChain}=useAccount();
 const {switchChainAsync}=useSwitchChain();
 const {signTypedDataAsync}=useSignTypedData();
 const {openConnectModal}=useConnectModal();
 const [busy,setBusy]=useState(false),[note,setNote]=useState<string|null>(null),[notOwner,setNotOwner]=useState(false),[expected,setExpected]=useState<string[]>([]);
 // Safe's service limited the approval (rate or quota). The key field is offered right here; after saving,
 // the owner approves again.
 const [limited,setLimited]=useState(false);
 // A connected account that isn't an owner is never asked to sign; the owner to switch to is named.
 const notAnOwner=(list:string[]|null|undefined)=>{const known=(list??[]).filter(o=>/^0x[0-9a-fA-F]{40}$/.test(o));if(!known.length||!address||known.some(o=>o.toLowerCase()===address.toLowerCase()))return false;
  setExpected(known);setNotOwner(true);setNote(`This account isn’t an owner of this wallet. Switch to ${known.length===1?'it':'one of them'} in your wallet, then approve again.`);return true;};
 const optional=className!=='wz-primary';
 const run=async()=>{
  if(!isConnected){openConnectModal?.();return;}
  setBusy(true);setNote(null);setNotOwner(false);setExpected([]);setLimited(false);
  if(notAnOwner(owners)){setBusy(false);return;}
  try{
   if(walletChain!==chainId){
    try{await switchChainAsync({chainId});}
    catch{setNote(`Switch your approval key to ${networkName(chain)} and try again.`);return;}
   }
   type Presented={presentation_id:string;typed_data:DelegateTyped;owners?:string[]|null;safe?:string;outcome?:string;owner_summary?:string};
   let presented:Presented;
   try{presented=await consoleCall<Presented>('present_proposer_registration',{safe});}
   catch{setNote('Orbit couldn’t prepare the approval. Nothing changed on your wallet. Try again.');return;}
   // Safe's service already holds this approval (copied over, or given earlier): nothing to sign.
   if(presented.outcome==='registered'){setNote(presented.owner_summary??null);onOutcome?.('registered');await onDone();return;}
   if(notAnOwner(presented.owners))return;
   let signature:string;
   let typed;
   try{typed=delegateWalletTypedData(presented.typed_data,chainId,safeAddress??presented.safe??'');}
   catch(e){setNote(e instanceof DelegateNetworkMismatch?WRONG_NETWORK_APPROVAL:'Orbit couldn’t prepare the approval. Nothing changed on your wallet. Try again.');return;}
   try{signature=await signTypedDataAsync(typed as never);}
   catch(e){setNote(declined(e)?'You declined with your approval key. Nothing was sent.':'Something went wrong with your approval key; nothing changed on your wallet.');return;}
   let result:{outcome:string;owner_summary?:string;code?:string};
   try{result=await consoleCall<{outcome:string;owner_summary?:string;code?:string}>('submit_proposer_signature',{presentation_id:presented.presentation_id,signature});}
   catch(e){
    const status=(e as {status?:number}).status,message=(e as Error).message??'';
    // A refusal before anything changed says why; anything else may have
    // reached Safe's service, so the page checks rather than claims.
    if(status===400&&/not from a current owner/i.test(message)){setNotOwner(true);setNote('This account isn’t an approval key for this wallet. Switch accounts and approve again.');}
    else if(status===400)setNote('Safe’s service refused this approval. Nothing changed on your wallet. Try again.');
    else setNote('Safe’s service didn’t answer. This page checks again.');
    await onDone();
    return;
   }
   // Orbit's own sentence for the owner, as given.
   // A refused or unreachable approval is a fallback to the file, said in Orbit's own words; the setup page then offers the download.
   setNote(result.outcome==='registered'||result.outcome.startsWith('registration_')?(result.owner_summary??null):'Safe’s service has not confirmed it yet. This page checks again.');
   setLimited(result.outcome==='registration_unreachable'&&(result.code==='rate_limited'||result.code==='monthly_quota'));
   onOutcome?.(result.outcome);
   await onDone();
  }finally{setBusy(false);}
 };
 if(!isConnected&&!optional)return <>
  <ConnectButton showBalance={false} chainStatus="none" accountStatus="address"/>
  <p className="wz-small">Connect an approval key for this wallet to approve.</p>
 </>;
 return <>
  <button className={className} disabled={busy} onClick={()=>void run()}>{busy?'Waiting for your approval key…':label}</button>
  {note&&<p className="wz-small" role="status">{note}</p>}
  {notOwner&&expected.length>0&&<ul className="wz-list" aria-label="Owners of this wallet">{expected.map(o=><li key={o}><code className="wz-mono">{o}</code></li>)}</ul>}
  {notOwner&&<ConnectButton showBalance={false} chainStatus="none" accountStatus="address"/>}
  {limited&&<><p className="wz-small">Safe’s service allows more requests with a free API key. Add one, then approve again.</p><SafeKeyRecovery scopeKey={`proposer:${chain}:${safe}`} onSaved={()=>{setLimited(false);setNote('Key saved. Approve again to use your Safe app queue.');}}/></>}
 </>;
}
