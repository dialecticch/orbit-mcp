import {SafeText} from '../wizard/Address';
import {useEffect,useRef,useState} from 'react';
import {useAccount,useSignTypedData} from 'wagmi';
import {consoleCall} from '../api';
import {Trouble} from '../wizard/Trouble';
import {money,decimal} from './portfolioModel';

/** Hyperliquid account settings under Perp markets. The exchange setting (margin schedule) and the mandate cap are shown as two different things; the card, the typed data and every result sentence come from Orbit. */
export interface MarketRow {asset:number;coin:string;market:string;mode:'cross'|'isolated'|null;leverage:number|null;setting:string;margin_used_usd:string|null;position_open:boolean;max_leverage:number|null}
/** The pause is account-level (any isolated market plus a perp cap); Orbit says so with one line. */
export interface AccountSettingsStatus {route:string;safe:string;safe_address:string;chain:string;chain_id:number;mandate_cap:{line:string;value:string|null};valid_for_s:number;signers:string[];owners?:string[];signer_state:'registered'|'not_registered'|'expired'|'unknown';expired_registrations?:number;signer_issue?:string;rows:MarketRow[];rows_state:'fresh'|'busy'|'unavailable';agent_orders_paused?:boolean;agent_orders_paused_line?:string|null;summary:string}
export type ActionInput={action:'set_leverage';asset:number;cross:boolean;leverage:number}|{action:'switch_to_isolated';asset:number;leverage:number}|{action:'switch_to_cross';asset:number;leverage:number}|{action:'add_isolated_margin';asset:number;usdc:string}|{action:'remove_isolated_margin';asset:number;usdc:string};
export interface Presented {stage:'presented';presentation_id:string;valid_for_s:number;card:{headline:string;rows:{safe:string;market:string;setting:string;signers:string[];signer_names?:{address:string;name:string}[];valid_for:string};consequence:string;agent_orders_paused:boolean};message_to_sign:string;typed_data:{types:Record<string,{name:string;type:string}[]>;primaryType:string;domain:{name:string;version:string;chainId:number;verifyingContract:string};message:{source:string;connectionId:string}};signing:{kind:string;cast_command:string;wallet_prompt:string;etherscan_supported:boolean;note:string};technical:unknown}
export interface ResultCard {state:string;headline:string;sentence:string;primary:string;summary:string;technical?:unknown}
/** Addresses in full. */
export const short=(a:string)=>a;
const usd=(v:string|null|undefined)=>{const d=v?decimal(v):null;return d===null?null:money(d,'USD');};
/** The row line: "ETH-PERP · Cross 20× · Margin $229" or "BTC-PERP · Isolated 10×"; the pause is one caption above the rows. */
export function rowLine(row:MarketRow):string {
 const margin=usd(row.margin_used_usd);
 return `${row.market} · ${row.setting}${margin?` · Margin ${margin}`:''}`;
}
/** The Signer row: the signer name with the short address when Orbit knows it. */
export function signerLabel(address:string,names?:{address:string;name:string}[]):string {
 const name=names?.find(n=>n.address.toLowerCase()===address.toLowerCase())?.name;
 return name?`${name} ${short(address)}`:short(address);
}
/** viem derives the domain type itself; Orbit's JSON carries EIP712Domain for cast, so it is dropped here. */
export function walletTypedData(typed:Presented['typed_data']) {
 const types=Object.fromEntries(Object.entries(typed.types).filter(([k])=>k!=='EIP712Domain'));
 return {domain:{name:typed.domain.name,version:typed.domain.version,chainId:BigInt(typed.domain.chainId),verifyingContract:typed.domain.verifyingContract as `0x${string}`},types,primaryType:typed.primaryType,message:{source:typed.message.source,connectionId:typed.message.connectionId as `0x${string}`}};
}
/** Which action a row offers, given its mode and whether a position is open. */
export function actionsFor(row:MarketRow):{id:ActionInput['action'];label:string}[] {
 const out:{id:ActionInput['action'];label:string}[]=[{id:'set_leverage',label:'Set leverage'}];
 if(row.mode==='isolated'){out.push({id:'switch_to_cross',label:'Switch to cross'});if(row.position_open){out.push({id:'add_isolated_margin',label:'Add isolated margin'},{id:'remove_isolated_margin',label:'Remove isolated margin'});}}
 else out.push({id:'switch_to_isolated',label:'Switch to isolated'});
 return out;
}
export function buildAction(row:MarketRow,kind:ActionInput['action'],leverage:number,usdc:string):ActionInput {
 switch(kind){
  case 'set_leverage':return {action:'set_leverage',asset:row.asset,cross:row.mode!=='isolated',leverage};
  case 'switch_to_isolated':return {action:'switch_to_isolated',asset:row.asset,leverage:row.leverage??leverage};
  case 'switch_to_cross':return {action:'switch_to_cross',asset:row.asset,leverage:row.leverage??leverage};
  case 'add_isolated_margin':return {action:'add_isolated_margin',asset:row.asset,usdc};
  case 'remove_isolated_margin':return {action:'remove_isolated_margin',asset:row.asset,usdc};
 }
}

export function HyperliquidAccountSettings({safe,safeAddress,chainId,onRegisterSigner,onOpenPositions}:{safe:string;safeAddress:string;chainId:number;onRegisterSigner?:()=>void;onOpenPositions?:()=>void}) {
 const [status,setStatus]=useState<AccountSettingsStatus|null>(null);
 const [error,setError]=useState<string|null>(null);
 const [actionError,setActionError]=useState<{phase:'prepare'|'submit';text:string}|null>(null);
 const [editing,setEditing]=useState<MarketRow|null>(null);
 const [kind,setKind]=useState<ActionInput['action']>('set_leverage');
 const [leverage,setLeverage]=useState(1);
 const [usdc,setUsdc]=useState('');
 const [presented,setPresented]=useState<Presented|null>(null);
 const [result,setResult]=useState<ResultCard|null>(null);
 const [pasted,setPasted]=useState('');
 const [busy,setBusy]=useState(false);
 const [sending,setSending]=useState(false);
 const alive=useRef(true);
 const {address,isConnected}=useAccount();
 const {signTypedDataAsync}=useSignTypedData();
 const identity={safe,expected_safe:safeAddress,expected_chain_id:chainId};
 const read=async()=>{setBusy(true);try{const s=await consoleCall<AccountSettingsStatus>('get_hyperliquid_account_settings',identity);if(alive.current&&s.safe===safe&&s.safe_address.toLowerCase()===safeAddress.toLowerCase()){setStatus(s);setError(null);}}catch(e){if(alive.current)setError(e instanceof Error?e.message:String(e));}finally{if(alive.current)setBusy(false);}};
 useEffect(()=>{alive.current=true;void read();return()=>{alive.current=false;};},[safe,safeAddress,chainId]);
 if(chainId!==999)return null;
 const present=async(row:MarketRow)=>{setBusy(true);setActionError(null);try{const p=await consoleCall<Presented|ResultCard>('present_hyperliquid_account_action',{...identity,action:buildAction(row,kind,leverage,usdc)});if(!alive.current)return;if('stage' in p&&p.stage==='presented'){setPresented(p);setResult(null);}else setResult(p as ResultCard);}catch(e){if(alive.current)setActionError({phase:'prepare',text:e instanceof Error?e.message:String(e)});}finally{if(alive.current)setBusy(false);}};
 const submit=async(signature:string)=>{if(!presented)return;setSending(true);setActionError(null);try{const r=await consoleCall<ResultCard>('submit_hyperliquid_account_signature',{presentation_id:presented.presentation_id,signature});if(alive.current){setResult(r);setPresented(null);setPasted('');if(r.state==='confirmed'||r.state==='submitted')void read();}}catch(e){if(alive.current)setActionError({phase:'submit',text:e instanceof Error?e.message:String(e)});}finally{if(alive.current)setSending(false);}};
 const signWithWallet=async()=>{if(!presented)return;try{const signature=await signTypedDataAsync(walletTypedData(presented.typed_data));await submit(signature);}catch(e){setActionError({phase:'submit',text:e instanceof Error?e.message:String(e)});}};
 const connectedIsSigner=!!address&&!!presented&&presented.card.rows.signers.some(s=>s.toLowerCase()===address.toLowerCase());
 const primaryFor=(card:ResultCard)=>{switch(card.primary){
  case 'Back to markets':case 'Check again':return ()=>{setResult(null);setEditing(null);void read();};
  case 'Register a signer':return ()=>{setResult(null);setPresented(null);setEditing(null);onRegisterSigner?.();};
  case 'Try again':return ()=>{setResult(null);if(editing)void present(editing);};
  case 'Prepare again':return ()=>{setResult(null);setPresented(null);};
  case 'Open positions':return ()=>{setResult(null);onOpenPositions?.();};
  default:return ()=>{setResult(null);};
 }};
 return <section className="op-card" aria-label="Hyperliquid account settings" data-console-panel="hl-account-settings" data-rows-state={status?.rows_state}>
  <div className="op-section-head"><h3>Hyperliquid account settings</h3></div>
  {status&&<p className="op-caption" data-mandate-cap>{status.mandate_cap.line}</p>}
  {!status&&!error&&<p className="op-caption" role="status">Reading the account settings…</p>}
  {error&&!presented&&!result&&<Trouble sentence={/busy/i.test(error)?'Hyperliquid is busy right now. Try again in a minute; nothing was sent.':'The account settings could not be read.'} primary={{label:'Try again',onClick:()=>{setError(null);void read();}}}/>}
  {actionError&&!result&&(actionError.phase==='prepare'
   ?<Trouble sentence="That didn't go through. Nothing was sent." primary={{label:'Try again',onClick:()=>setActionError(null)}}/>
   :<Trouble sentence="The result couldn't be read. Check again before signing again." primary={{label:'Check again',onClick:()=>{setActionError(null);setPresented(null);void read();}}}/>)}
  {result&&<Trouble headline={result.headline} sentence={result.sentence} stop={`hl-action-${result.state}`} primary={{label:result.primary,onClick:primaryFor(result)}}/>}
  {presented&&!result&&<div className="wz-stop" data-stop="hl-action-present">
   <h2 className="wz-h">{presented.card.headline}</h2>
   <dl className="readable-details">
    <div><dt>Wallet</dt><dd><SafeText value={presented.card.rows.safe} label="Wallet" chain="hyperevm"/></dd></div>
    <div><dt>Market</dt><dd>{presented.card.rows.market}</dd></div>
    <div><dt>Setting</dt><dd>{presented.card.rows.setting}</dd></div>
    <div><dt>Signer</dt><dd>{presented.card.rows.signers.map(a=>signerLabel(a,presented.card.rows.signer_names)).join(', ')}</dd></div>
    <div><dt>Valid for</dt><dd>{presented.card.rows.valid_for.replace(/^Valid for /,'')}</dd></div>
   </dl>
   <p data-consequence>{presented.card.consequence}</p>
   {sending?<p role="status">Sending to Hyperliquid…</p>:<>
    {isConnected&&connectedIsSigner?<button type="button" className="wz-primary" disabled={busy} onClick={()=>void signWithWallet()}>Sign with your approval key</button>
     :<p className="wz-small" data-signer-line>Connect the registered approval key: {presented.card.rows.signers.map(short).join(' or ')}</p>}
    <p className="wz-small">{presented.signing.note}</p>
    <button type="button" className="wz-ghost" onClick={()=>{setPresented(null);}}>Not now</button>

    <details className="op-core-details"><summary>Sign another way</summary>
     <p className="wz-small">Command line: <code>{presented.signing.cast_command}</code></p>
     <p className="wz-small">Hardware or another app: sign the typed data above, then paste the 65-byte signature.</p>
     <label className="wz-field">Signature<input className="wz-input" aria-label="Signature" value={pasted} onChange={e=>setPasted(e.target.value)}/></label>
     <button type="button" className="wz-ghost" disabled={!/^(0x)?[0-9a-fA-F]{130}$/.test(pasted.trim())} onClick={()=>void submit(pasted.trim())}>Submit signature</button>
    </details>

   </>}
  </div>}
  {status&&!presented&&!result&&<>
   {status.rows_state==='busy'&&<p className="op-caption" role="status">Hyperliquid is busy right now. Try again in a minute; nothing was sent.</p>}
   {status.rows_state==='unavailable'&&<p className="op-caption" role="status">Hyperliquid could not be read right now; the settings will appear when it answers.</p>}
   {status.rows_state==='fresh'&&status.rows.length===0&&<p className="op-caption">No perp markets yet. Enable markets below or open a position first.</p>}
   {status.agent_orders_paused&&<p className="op-caption" role="status" data-orders-paused>{status.agent_orders_paused_line??'Agent orders paused: a market is isolated and a leverage limit is set.'}</p>}
   {status.rows.length>0&&<div className="permission-list">{status.rows.map(row=><div className="permission-row" key={row.asset} data-market-row={row.market}>
    <span>{rowLine(row)}</span>
    <button type="button" className="wz-ghost" disabled={busy||status.signer_state==='unknown'} onClick={()=>{setEditing(row);setKind('set_leverage');setLeverage(row.leverage??1);setUsdc('');}}>Change</button>
   </div>)}</div>}
   {editing&&<div className="wz-stop" data-stop="hl-action-edit">
    <h2 className="wz-h">{editing.market}</h2>
    <label className="wz-field">Action<select className="wz-input" aria-label="Action" value={kind} onChange={e=>setKind(e.target.value as ActionInput['action'])}>{actionsFor(editing).map(a=><option key={a.id} value={a.id}>{a.label}</option>)}</select></label>
    {kind==='set_leverage'&&<label className="wz-field">Leverage (1 to {editing.max_leverage??'the market maximum'})<input className="wz-input" type="number" min={1} max={editing.max_leverage??undefined} aria-label="Leverage" value={leverage} onChange={e=>setLeverage(Math.max(1,Math.floor(Number(e.target.value)||1)))}/></label>}
    {(kind==='add_isolated_margin'||kind==='remove_isolated_margin')&&<label className="wz-field">USDC<input className="wz-input" inputMode="decimal" aria-label="USDC amount" value={usdc} onChange={e=>setUsdc(e.target.value)} placeholder="50"/></label>}
    <button type="button" className="wz-primary" disabled={busy||((kind==='add_isolated_margin'||kind==='remove_isolated_margin')&&!/^\d+(\.\d{1,6})?$/.test(usdc))||(kind==='set_leverage'&&!!editing.max_leverage&&leverage>editing.max_leverage)} onClick={()=>void present(editing)}>Prepare</button>
    <button type="button" className="wz-ghost" onClick={()=>setEditing(null)}>Cancel</button>
   </div>}
  </>}
 </section>;
}
