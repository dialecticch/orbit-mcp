import {useEffect,useRef,useState} from 'react';
import {consoleCall} from '../api';
import {short,type ManagedCore} from './coreRows';
import {decimal,humanQuantity} from './portfolioModel';
import type {CoreHypeStatus} from './CoreHypeTopUp';

/** The compact "Hyperliquid transfers" card under Perp markets. Three state lines, one primary, three closed disclosures; the top-up batch semantics live in CoreHypeTopUp, untouched. */
export const WITHDRAW_GAS_HYPE='0.01';
export const SPOT_FEE_RESERVE_USDC='1';
const UNIT=10n**18n;
export interface TransfersModel {hype:string;usdc:string;pending:string|null;pendingSafeUrl:string|null;stranded:{units:string;note:string;snapshot:string}|null}

/** The three state lines from the top-up status and the Core read; nothing here is re-derived from a proposal. */
export function transfersModel(status:CoreHypeStatus|null,core:ManagedCore|null,coreUnread=false):TransfersModel {
 const units=status?.core_hype?.units??null;
 const hypeUnits=units===null?null:decimal(units);
 const gas=decimal(WITHDRAW_GAS_HYPE)??UNIT/100n;
 const withdrawals=hypeUnits===null?null:hypeUnits/gas;
 const hype=hypeUnits===null||withdrawals===null||units===null?'Core HYPE could not be read':`Core HYPE for withdrawals: ${humanQuantity(units)??units} HYPE · enough for ${withdrawals.toString()} withdrawal${withdrawals===1n?'':'s'}`;
 const usdcRow=core?.accounts?.[0]?.spot.rows.find(r=>r.token===0);
 const usdcUnits=usdcRow?decimal(usdcRow.total_units):null;
 // `core` is null both when the Safe has no Core account and when the read failed; an unread balance is not a zero balance.
 const usdc=coreUnread?'Spot USDC could not be read':usdcUnits!==null&&usdcUnits>0n?`Spot USDC reserve: ${SPOT_FEE_RESERVE_USDC} USDC kept for transfer fees`:'No spot USDC on Core';
 let pending:string|null=null;
 if(status?.status==='awaiting_owner_execution')pending='A Core HYPE top-up is waiting for you.';
 else if(status?.status==='executed'&&/^Core HYPE topped up/.test(status.message))pending=status.message;
 const escrow=core?.forwarder_escrow??null;
 const strandedUnits=escrow?decimal(escrow.attributed_units):null;
 const stranded=escrow&&strandedUnits!==null&&strandedUnits>0n?{units:escrow.attributed_units,note:escrow.note,snapshot:`Forwarder escrow ${humanQuantity(escrow.attributed_units)} HYPE from ${escrow.harvest_count} earlier gas top-up${escrow.harvest_count===1?'':'s'} through ${short(escrow.forwarder)}, excluded from every subtotal. Forwarder Core HYPE now: ${escrow.forwarder_core_hype_units?`${humanQuantity(escrow.forwarder_core_hype_units)} HYPE (shared by every wallet using it)`:'unavailable'}.`}:null;
 return {hype,usdc,pending,pendingSafeUrl:status?.safe_url??null,stranded};
}

export function HyperliquidTransfers({safe,safeAddress,chainId,onTopUp}:{safe:string;safeAddress:string;chainId:number;onTopUp:()=>void}) {
 const [status,setStatus]=useState<CoreHypeStatus|null>(null);
 // Whether the portfolio read failed, as distinct from answering with no Core account.
 const [coreUnread,setCoreUnread]=useState(false);
 const [core,setCore]=useState<ManagedCore|null>(null);
 const [error,setError]=useState<string|null>(null);
 const alive=useRef(true);
 useEffect(()=>{
  alive.current=true;
  void consoleCall<CoreHypeStatus>('get_core_hype_top_up_status',{safe,expected_safe:safeAddress,expected_chain_id:chainId}).then(s=>{if(alive.current&&s.safe===safe&&s.safe_address.toLowerCase()===safeAddress.toLowerCase())setStatus(s);}).catch(e=>{if(alive.current)setError(e instanceof Error?e.message:String(e));});
  void consoleCall<{core_accounts?:ManagedCore[]}>('get_portfolio',{safe,fresh:false}).then(d=>{if(alive.current){setCore(d.core_accounts?.[0]??null);setCoreUnread(false);}}).catch(()=>{if(alive.current)setCoreUnread(true);});
  return()=>{alive.current=false;};
 },[safe,safeAddress,chainId]);
 if(chainId!==999)return null;
 const m=transfersModel(status,core,coreUnread);
 return <section className="op-card" aria-label="Hyperliquid transfers" data-hl-transfers data-console-panel="hl-transfers">
  <div className="op-section-head"><h3>Hyperliquid transfers</h3></div>
  <ul className="op-state-lines">
   <li data-line="hype">{m.hype}</li>
   <li data-line="usdc">{m.usdc}</li>
   {m.pending&&<li data-line="pending">{m.pending}{m.pendingSafeUrl&&status?.status==='awaiting_owner_execution'&&<> <a href={m.pendingSafeUrl} target="_blank" rel="noopener noreferrer">Open your wallet</a></>}</li>}
  </ul>
  <button type="button" className="wz-primary" onClick={onTopUp}>Top up Core HYPE</button>
  {error&&<p role="alert">{error}</p>}
  <details className="op-core-details"><summary>How transfers work</summary><p className="op-caption">Your wallet sends HYPE to HyperCore itself, so the credit lands on your wallet's Core account. Orbit prepares one batch for you to review and execute. Orbit does not execute this; you do. Withdrawing from Hyperliquid costs Core gas paid in HYPE from your wallet's Core account, and a small USDC reserve stays on spot for fees.</p></details>
  {m.stranded&&<details className="op-core-details" data-stranded><summary>Stranded forwarder HYPE</summary><p className="op-caption">{m.stranded.note} {m.stranded.snapshot}</p><p className="op-caption">Not your wallet's balance; excluded from every total.</p></details>}

 </section>;
}
