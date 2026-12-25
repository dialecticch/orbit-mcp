// The funding screen sends Orbit's own figure from the owner's connected wallet, so the address and amount are never copied by
// hand. The figure is exactly the one Orbit gave (never a page guess); the owner's wallet shows the transfer and the owner
// confirms it there. The page's balance check picks up the arrival as it does for any other transfer.
// "Nothing was sent" only for a cause known to come before the send (a typed rejection, or the wallet staying on another
// network); a send that returned a hash, or ended unknown, holds the button for the same network, wallet and figure across
// checks, reloads, navigation and every tab of this browser until it arrives or the window passes.
import {useContext,useEffect,useRef,useState} from 'react';
import {WagmiContext,useAccount,useSendTransaction,useSwitchChain} from 'wagmi';
import {useConnectModal} from '@rainbow-me/rainbowkit';
import {parseEther} from 'viem';
import {txExplorerUrl} from './timeline';

/** The networks this can send on, with the unit their figure is in. */
const NETWORKS:Readonly<Record<string,{chainId:number;unit:string}>>={base:{chainId:8453,unit:'ETH'},mainnet:{chainId:1,unit:'ETH'},hyperevm:{chainId:999,unit:'HYPE'}};
/** How long a send (or an unknown outcome) holds the button for the same figure. */
export const FUND_HOLD_MS=15*60*1000;

/** Orbit's figure as a plain number when it is one exact amount in the network's own unit; otherwise null
 *  ("At least …", nothing to send, another unit, or a network this can't send on). */
export function sendableAmount(figure:string|null|undefined,chain:string|null|undefined):string|null{
 const net=chain?NETWORKS[chain]:undefined;
 const m=net&&figure?new RegExp(`^(\\d+(?:\\.\\d{1,18})?) ${net.unit}$`).exec(figure.trim()):null;
 return m&&/[1-9]/.test(m[1])?m[1]:null;
}
/** The same test the destination address uses on this screen: a full address, never the zero address. */
const validRecipient=(a:string)=>/^0x[0-9a-fA-F]{40}$/.test(a)&&!/^0x0{40}$/i.test(a);

interface Sent {value:string;hash:string|null;at:number;/** The agent wallet's balance (wei) when it was sent, when Orbit gave one. */balance?:string|null}
const sentKey=(chain:string,to:string)=>`orbit:fund-sent:${chain}:${to.toLowerCase()}`;
/** A send holds this network and recipient whatever the figure, until the agent wallet's balance goes
 *  up from its value at send time (the transfer arrived) or the window ends. */
/** Kept in localStorage, which every tab of this browser shares: a second tab (open before the send or opened after it)
 *  holds the same button (19 Dec: three tabs sent the same figure three times while the first transfer waited). */
function readSent(chain:string,to:string,balance:string|null|undefined):Sent|null{
 try{
  if(typeof localStorage==='undefined')return null;
  const s=JSON.parse(localStorage.getItem(sentKey(chain,to))??'null') as Sent|null;
  if(!s||typeof s.at!=='number'||Date.now()-s.at>=FUND_HOLD_MS){if(s)localStorage.removeItem(sentKey(chain,to));return null;}
  if(balance&&/^\d+$/.test(balance)&&s.balance&&/^\d+$/.test(s.balance)&&BigInt(balance)>BigInt(s.balance)){localStorage.removeItem(sentKey(chain,to));return null;}
  return s;
 }catch{return null;}
}
/** This browser sent the fees to `to` a short while ago, and the page hasn't seen them arrive. */
export const paymentOnItsWay=(chain:string,to:string):boolean=>readSent(chain,to,null)!==null;
function writeSent(chain:string,to:string,sent:Sent){try{if(typeof localStorage!=='undefined')localStorage.setItem(sentKey(chain,to),JSON.stringify(sent));}catch{/* this mount still holds it */}}

/** A typed rejection anywhere in the error's cause chain (viem wraps it); never read from message text. */
const rejected=(e:unknown)=>{let x=e as {code?:unknown;name?:unknown;cause?:unknown}|null;
 for(let i=0;x&&i<8;i++,x=x.cause as typeof x){if(x.code===4001||x.name==='UserRejectedRequestError')return true;}
 return false;};
/** Typed errors wagmi and viem raise before any transaction is sent (no wallet session, no account, the
 *  wallet on another network); anywhere in the cause chain. */
const BEFORE_SEND:Readonly<Record<string,Said>>={ConnectorNotConnectedError:'notReady',ConnectorAccountNotFoundError:'notReady',ChainMismatchError:'network'};
const beforeSend=(e:unknown):Said=>{let x=e as {name?:unknown;cause?:unknown}|null;
 for(let i=0;x&&i<8;i++,x=x.cause as typeof x){const k=typeof x.name==='string'?BEFORE_SEND[x.name]:undefined;if(k)return k;}
 return null;};
type Said='cancelled'|'network'|'notReady'|'stale'|null;
const WORDS={cancelled:'You cancelled in your wallet. Nothing was sent.',network:'Your wallet stayed on another network. Nothing was sent.',
 notReady:'Your wallet isn’t connected. Nothing was sent; connect it and try again.',stale:'This amount needs a fresh price. It updates in a moment; nothing was sent.'};
const WAITING='Sent, waiting for it to arrive.';
const UNKNOWN='Your wallet didn’t confirm it. Check your wallet’s activity before sending again. This page updates when it arrives.';

export function FundFromWallet({chain,to,amount,balance=null,validUntilMs=null}:{chain:string|null;to:string|null;amount:string|null;
 /** The agent wallet's balance (wei) Orbit read with this figure; a rise releases the hold after a send. */balance?:string|null;
 /** When Orbit's figure is a price conversion that expires (HYPE), the moment it stops being good. */validUntilMs?:number|null}){
 const value=sendableAmount(amount,chain);
 if(!value||!to||!validRecipient(to)||!chain)return null;
 // A different network or wallet never inherits another's state.
 return <FundButton key={`${chain}:${to.toLowerCase()}`} chain={chain} chainId={NETWORKS[chain].chainId} to={to} value={value} label={amount!.trim()} balance={balance} validUntilMs={validUntilMs}/>;
}

/** Without the wallet providers (a page rendered without them) there is nothing to send with. */
export function FundFromWalletWhenAvailable(props:{chain:string|null;to:string|null;amount:string|null;balance?:string|null;validUntilMs?:number|null}){
 return useContext(WagmiContext)?<FundFromWallet {...props}/>:null;
}

function FundButton({chain,chainId,to,value,label,balance,validUntilMs}:{chain:string;chainId:number;to:string;value:string;label:string;balance:string|null;validUntilMs:number|null}){
 const {isConnected,chainId:walletChain,connector}=useAccount();
 const {sendTransactionAsync}=useSendTransaction();
 const {switchChainAsync}=useSwitchChain();
 const {openConnectModal}=useConnectModal();
 const [busy,setBusy]=useState(false),[said,setSaid]=useState<Said>(null),[sent,setSent]=useState<Sent|null>(()=>readSent(chain,to,balance));
 useEffect(()=>{setSent(readSent(chain,to,balance));setSaid(null);},[chain,to,value,balance]);
 // A send from another tab holds this one at once.
 useEffect(()=>{if(typeof window==='undefined')return;const k=sentKey(chain,to);
  const on=(e:StorageEvent)=>{if(e.key===null||e.key===k)setSent(readSent(chain,to,balance));};
  window.addEventListener('storage',on);return()=>window.removeEventListener('storage',on);},[chain,to,balance]);
 const inFlight=useRef(false);
 // A Safe connector would only propose the transfer, so the button isn't offered there.
 if(connector?.id==='safe')return null;
 if(sent){const url=sent.hash?txExplorerUrl(chain,sent.hash):null;
  return <p className="wz-small" role="status" data-fund-sent="">{sent.hash?<>{WAITING} {url?<a href={url} target="_blank" rel="noopener noreferrer">View the transfer</a>:<code className="wz-mono">{sent.hash}</code>}</>:UNKNOWN}</p>;}
 const send=async()=>{
  if(inFlight.current)return;
  // Another tab may have sent since this one last looked.
  const other=readSent(chain,to,balance);if(other){setSent(other);return;}
  if(!isConnected){openConnectModal?.();return;}
  if(typeof validUntilMs==='number'&&Date.now()>=validUntilMs){setSaid('stale');return;}
  inFlight.current=true;setBusy(true);setSaid(null);
  try{
   if(walletChain!==chainId){
    let switched:number|null=null;
    try{switched=(await switchChainAsync({chainId}))?.id??null;}catch(e){setSaid(rejected(e)?'cancelled':'network');return;}
    if(switched!==chainId){setSaid('network');return;}
   }
   let hash:string|null=null;
   try{hash=await sendTransactionAsync({to:to as `0x${string}`,value:parseEther(value),chainId});}
   catch(e){if(rejected(e)){setSaid('cancelled');return;}const before=beforeSend(e);if(before){setSaid(before);return;}}
   // A hash, or an outcome that isn't a known refusal: the transfer may be on its way, so the button holds.
   const record={value,hash,at:Date.now(),balance};writeSent(chain,to,record);setSent(record);
  }finally{inFlight.current=false;setBusy(false);}
 };
 return <div className="wz-fund-from-wallet" data-fund-from-wallet="">
  <div className="wz-actions"><button type="button" className="wz-primary" disabled={busy} onClick={()=>void send()}>{busy?'Check your wallet…':`Send ${label} from your wallet`}</button></div>
  {said&&<p className="wz-small" role="status">{WORDS[said]}</p>}
 </div>;
}
