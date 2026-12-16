import {Address,AddressInline} from './Address';
import {UtilityButton} from "./UtilityButton";
import {featureIdentity,featureMutation,requireFeatureScope,type FeatureDraftStatus} from '../console/featureDraft';
import {ScopedOperation} from '../console/scopedOperation';
import { useEffect, useState, useRef } from "react";
import { getAddress, isAddress } from "viem";
import { consoleCall } from "../api";
import { Trouble } from "./Trouble";
import { editorTrouble } from "./editorTrouble";
import { chainDisplayName } from "./Wizard";
import { settingsSaved, type SettingsApprovalState } from "../components/SettingsApproval";
import {Glyph} from '../components/Glyph';
export interface AllowlistEntry { token_address:string; recipient:string }
export interface AllowlistStatus extends FeatureDraftStatus { chain:string; draft:{safe_address?:string|null;entries:AllowlistEntry[];revision:string;skipped:boolean};confirmed:boolean;approval?:SettingsApprovalState|null;active:{status:string;permissions?:AllowlistEntry[];other_package_permissions?:AllowlistEntry[]};diff:{added:AllowlistEntry[];removed:AllowlistEntry[]};
 /** The tokens Orbit knows on this network, and the symbol of every listed token it could read. */
 known_tokens?:{token_address:string;symbol:string}[];token_symbols?:Record<string,string>;
 /** Where each listed symbol came from (`orbit`: Orbit's own list), and Orbit's look-alike flags (address → the known symbol). */
 token_symbol_sources?:Record<string,string>;token_lookalikes?:Record<string,string> }
/** A token the owner checked here, as get_token_info named it. */
export interface CheckedToken { symbol:string; source?:string|null; lookalike_of?:string|null }
const byAddress=<T,>(map:Record<string,T>|undefined,key:string):T|undefined=>Object.entries(map??{}).find(([a])=>a.toLowerCase()===key)?.[1];
/** The symbol of a token, from what the read and any check have confirmed; null when unknown. */
export function tokenSymbol(status:AllowlistStatus|null,address:string,checked:Record<string,CheckedToken>={}):string|null {
 const key=address.toLowerCase();
 const known=status?.known_tokens?.find(t=>t.token_address.toLowerCase()===key)?.symbol;
 return known??byAddress(status?.token_symbols,key)??checked[key]?.symbol??null;
}
/** A token's name, whether Orbit's own list gave it, and the token Orbit says it only looks like.
 * The look-alike flag is Orbit's alone (token_lookalikes / lookalike_of); the page never compares names. */
export function tokenName(status:AllowlistStatus|null,address:string,checked:Record<string,CheckedToken>={}):{symbol:string;orbit:boolean;lookalikeOf:string|null}|null {
 const key=address.toLowerCase();
 const known=status?.known_tokens?.find(t=>t.token_address.toLowerCase()===key)?.symbol;
 if(known)return {symbol:known,orbit:true,lookalikeOf:null};
 const symbol=tokenSymbol(status,address,checked);
 if(!symbol)return null;
 const listed=byAddress(status?.token_symbols,key)!==undefined;
 const source=listed?byAddress(status?.token_symbol_sources,key):checked[key]?.source;
 const lookalikeOf=(listed?byAddress(status?.token_lookalikes,key):checked[key]?.lookalike_of)||null;
 return {symbol,orbit:source==='orbit'&&!lookalikeOf,lookalikeOf};
}
/** What the owner reads for a token: Orbit's own symbols alone; any other
 * symbol always beside its address, in full. A shortened address is the
 * shape a look-alike grinds for (see bundle.test.ts), so it is never cut. */
export function tokenLabel(status:AllowlistStatus|null,address:string,checked:Record<string,CheckedToken>={}):string|null {
 const name=tokenName(status,address,checked);
 if(!name)return null;
 return name.orbit?name.symbol:`${name.symbol} · ${address}`;
}
/** One plain line when a token only looks like one Orbit knows. */
export function TokenLookalike({status,address,checked}:{status:AllowlistStatus|null;address:string;checked?:Record<string,CheckedToken>}) {
 const name=tokenName(status,address,checked);
 return name?.lookalikeOf?<p className="wz-small" role="alert">{`Not the ${name.lookalikeOf} Orbit knows.`}</p>:null;
}
// Saved pairs ride the batch and the owner's signature approves them.
export const allowlistChoiceComplete=(s:AllowlistStatus|null)=>!!s&&(s.draft.skipped||settingsSaved(s.approval)||s.confirmed);
/** The first problem in the list, in the words a person reads; null when every row is fine. */
export function validateAllowlist(entries:AllowlistEntry[]):string|null {
 const seen=new Set<string>();
 for(const e of entries) {
  if(!isAddress(e.token_address)||/^0x0{40}$/i.test(e.token_address))return "Enter a token address.";
  if(!isAddress(e.recipient)||/^0x0{40}$/i.test(e.recipient))return "Enter a wallet address.";
  const key=`${e.token_address.toLowerCase()}:${e.recipient.toLowerCase()}`;if(seen.has(key))return "This pair is already listed.";seen.add(key);
 }
 return null;
}
/** The rows are the review. One primary saves and continues; an empty list continues without transfers. */
export function Erc20Allowlist({status,chain,onChanged,onReviewed,error:loadError,compact=false,onOpenPending}:{status:AllowlistStatus|null;chain:string;onChanged:(s:AllowlistStatus)=>void;error?:string|null;onReviewed?:(s:AllowlistStatus)=>void|Promise<void>;compact?:boolean;onOpenPending?:()=>void}) {
 const [entries,setEntries]=useState<AllowlistEntry[]>(status?.draft.entries??[]);
 const [editing,setEditing]=useState<number|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[saved,setSaved]=useState(false);
 // Other tokens the owner checked here (address → symbol), and rows set to "other token".
 const [checked,setChecked]=useState<Record<string,CheckedToken>>({}),[otherRows,setOtherRows]=useState<Set<number>>(new Set()),[checkProblem,setCheckProblem]=useState<string|null>(null);
 // In setup, Token Transfers was chosen on purpose, so an empty list opens straight into the first transfer, USDC picked.
 const firstEntry=():AllowlistEntry=>({token_address:status?.known_tokens?.find(t=>t.symbol==='USDC')?.token_address??"",recipient:""});
 useEffect(()=>{const saved=status?.draft.entries??[];
  if(!compact&&status&&saved.length===0){setEntries([firstEntry()]);setEditing(0);}else{setEntries(saved);setEditing(null);}
 },[status?.draft.revision]); // eslint-disable-line react-hooks/exhaustive-deps
 const operation=useRef(new ScopedOperation());const identity=featureIdentity(status,chain);operation.current.select(identity);
 const latest=useRef(status);latest.current=status;
 useEffect(()=>{setBusy(false);setError(null);setSaved(false);return()=>operation.current.invalidate();},[identity]);
 const network=chainDisplayName(chain);
 type Ticket={key:string;generation:number};
 async function run(task:(ticket:Ticket)=>Promise<void>){
  const ticket=operation.current.begin();if(!ticket)return;setBusy(true);setError(null);
  try{await task(ticket);}catch(e){if(operation.current.valid(ticket))setError((e as Error).message??String(e));}finally{if(operation.current.finish(ticket))setBusy(false);}
 }
 const guard=(ticket:Ticket,revision:string|undefined,s:AllowlistStatus)=>{if(!operation.current.valid(ticket)||latest.current?.draft.revision!==revision)return false;requireFeatureScope(s,chain,status?.safe??undefined,status?.safe_address??undefined);return true;};
 const saveAndContinue=()=>run(async ticket=>{
  if(!status)return;const revision=status.draft.revision;
  const normalized=entries.map(e=>({token_address:getAddress(e.token_address),recipient:getAddress(e.recipient)}));
  // An unchanged list Orbit already holds as confirmed is reviewed as it is, never saved again.
  const same=(a:AllowlistEntry[],b:AllowlistEntry[])=>a.length===b.length&&a.every((e,i)=>e.token_address.toLowerCase()===b[i].token_address.toLowerCase()&&e.recipient.toLowerCase()===b[i].recipient.toLowerCase());
  if(allowlistChoiceComplete(status)&&!status.draft.skipped&&same(normalized,status.draft.entries)){onChanged(status);await onReviewed?.(status);if(!operation.current.valid(ticket))return;setSaved(true);setEditing(null);return;}
  const draft=await consoleCall<AllowlistStatus>("save_erc20_allowlist",featureMutation(status,chain,{chain,entries:normalized}));
  if(!guard(ticket,revision,draft))return;
  // Saving is the whole step; the owner approves these pairs when they sign the batch.
  onChanged(draft);await onReviewed?.(draft);if(!operation.current.valid(ticket))return;setSaved(true);setEditing(null);
 });
 const skip=()=>run(async ticket=>{
  if(!status)return;const revision=status.draft.revision;let current=status;
  if(!compact&&entries.length===0){current=await consoleCall<AllowlistStatus>("save_erc20_allowlist",featureMutation(current,chain,{entries:[]}));if(!guard(ticket,revision,current))return;}
  const s=await consoleCall<AllowlistStatus>("skip_erc20_allowlist",featureMutation(current,chain,{chain}));
  if(!guard(ticket,revision,s))return;
  if(!s.draft.skipped)throw new Error("Settings changed while skipping. Try again.");
  onChanged(s);onReviewed?.(s);
 });
 // Tokens already on the saved or active list stay savable even when their
 // symbol cannot be read right now; only a newly entered one must be checked.
 const established=new Set([...(status?.draft.entries??[]),...(status?.active.permissions??[])].map(e=>e.token_address.toLowerCase()));
 const unnamed=entries.findIndex(e=>isAddress(e.token_address)&&!established.has(e.token_address.toLowerCase())&&!tokenSymbol(status,e.token_address,checked));
 const problem=validateAllowlist(entries)??(unnamed>=0?"Check the other token before saving.":null);
 const untouched=!compact&&entries.length===1&&!entries[0].recipient.trim();
 const checkToken=(i:number)=>run(async ticket=>{
  setCheckProblem(null);const address=entries[i]?.token_address.trim()??"";
  try{const info=await consoleCall<{token_address:string;is_token:boolean;symbol:string;source?:string|null;lookalike_of?:string|null}>("get_token_info",{chain,token_address:address});
   if(!operation.current.valid(ticket))return;
   if(!info.is_token||!info.symbol)throw new Error("not a token");
   setChecked(old=>({...old,[address.toLowerCase()]:{symbol:info.symbol,source:info.source,lookalike_of:info.lookalike_of}}));update(i,{token_address:info.token_address});
  }catch{if(operation.current.valid(ticket))setCheckProblem(`This address isn’t a token on ${network}. Check it and try again.`);}
 });
 const trouble=error?editorTrouble(error,"",network):null;
 const update=(i:number,patch:Partial<AllowlistEntry>)=>setEntries(old=>old.map((x,j)=>j===i?{...x,...patch}:x));
 const diffLine=status&&status.active.status!=="unknown"&&(status.diff.added.length||status.diff.removed.length)?[status.diff.added.length?`${status.diff.added.length} transfer${status.diff.added.length===1?"":"s"} added`:null,status.diff.removed.length?`${status.diff.removed.length} removed`:null].filter(Boolean).join(" · "):null;
 return <section className="wz-stop" data-stop="erc20-allowlist">
  <h2 className="wz-h">{compact?"Allowed transfers.":"Token transfers."}</h2>
  <p className="wz-lede">{compact?"Choose which token can be sent to which address. Your agent may send any amount, any time. You approve the list."
   :"Choose which token your agent can send to which wallet. It can send any amount, any time, so only add wallets you trust."}</p>
  {loadError&&!status&&<Trouble sentence="Couldn’t read the approved list." primary={{label:"Reload settings",onClick:()=>window.location.reload()}}/>}
  {entries.length===0&&compact&&<p className="wz-small" role="status">No transfers. Your agent won’t be able to send tokens to other wallets.</p>}
  <div className={compact?"permission-list":"setup-recipient-list"} aria-label="Token transfers">
   {entries.map((entry,i)=>editing===i?<div className="wz-field" key={i} data-transfer-row={i}>
    <label className="field"><span>Token</span><select aria-label="Token" value={otherRows.has(i)||(entry.token_address&&!status?.known_tokens?.some(t=>t.token_address.toLowerCase()===entry.token_address.toLowerCase()))?"other":entry.token_address} disabled={busy} onChange={e=>{const v=e.target.value;setCheckProblem(null);if(v==="other"){setOtherRows(old=>new Set(old).add(i));update(i,{token_address:""});}else{setOtherRows(old=>{const n=new Set(old);n.delete(i);return n;});update(i,{token_address:v});}}}>
     <option value="">Choose a token</option>
     {(status?.known_tokens??[]).map(t=><option key={t.token_address} value={t.token_address}>{t.symbol}</option>)}
     <option value="other">Other token (address)</option>
    </select></label>
    {(otherRows.has(i)||(entry.token_address&&!status?.known_tokens?.some(t=>t.token_address.toLowerCase()===entry.token_address.toLowerCase())))&&<div className="field">
     <label className="field"><span>Token address on {network}</span><input aria-label="Token address" className="wz-input wz-mono" value={entry.token_address} disabled={busy} placeholder="0x…" onChange={e=>{setCheckProblem(null);update(i,{token_address:e.target.value});}}/></label>
     {tokenSymbol(status,entry.token_address,checked)?<><p className="wz-small" role="status">Token: {tokenLabel(status,entry.token_address,checked)}</p><TokenLookalike status={status} address={entry.token_address} checked={checked}/></>
      :<button type="button" className="wz-ghost" disabled={busy||!isAddress(entry.token_address.trim())} onClick={()=>void checkToken(i)}>Check token</button>}
     {checkProblem&&<p className="wz-small" role="alert">{checkProblem}</p>}
    </div>}
    <label className="field"><span>Send to wallet</span><input aria-label="Recipient address" className="wz-input wz-mono" value={entry.recipient} disabled={busy} placeholder="0x…" onChange={e=>update(i,{recipient:e.target.value})}/></label>
    <button type="button" className="wz-ghost" disabled={busy} onClick={()=>setEditing(null)}>Done</button>
   </div>:!compact?<div className="setup-recipient" key={i} data-transfer-row={i}>
    <div className="setup-recipient-main"><span className="setup-recipient-name">{entry.token_address?tokenLabel(status,entry.token_address,checked)??<>Token <AddressInline value={entry.token_address} chain={chain}/></>:"No token yet"}</span>
     {entry.recipient?<AddressInline value={entry.recipient} chain={chain}/>:<span className="wz-muted">No address yet</span>}
     {entry.token_address&&<TokenLookalike status={status} address={entry.token_address} checked={checked}/>}</div>
    <span className="setup-recipient-amount">Any amount</span>
    <span className="setup-recipient-actions">
     <button type="button" className="wz-text-link" disabled={busy} aria-label={`Change transfer ${i+1}`} onClick={()=>setEditing(i)}>Change</button>
     <button type="button" className="wz-text-link" disabled={busy} aria-label={`Remove transfer ${i+1}`} onClick={()=>{setEntries(old=>old.filter((_,j)=>j!==i));setEditing(null);}}>Remove</button>
    </span>
   </div>:<div className="permission-recipient" key={i} data-transfer-row={i}>
    <div className="permission-recipient-info">
    <span>{entry.token_address?tokenLabel(status,entry.token_address,checked)??"Unnamed token":"No token yet"}</span>
    <span><Glyph c="→"/></span>{entry.recipient?<Address value={entry.recipient} label="Recipient" chain={chain}/>:<span>No address yet</span>}
    {entry.token_address&&<details className="small muted"><summary>Token details</summary><Address value={entry.token_address} label="Token" chain={chain}/></details>}
    {entry.token_address&&<TokenLookalike status={status} address={entry.token_address} checked={checked}/>}
    </div>
    <div className="permission-recipient-actions">
    <UtilityButton icon="edit" disabled={busy} aria-label={`Change transfer ${i+1}`} onClick={()=>setEditing(i)}>Change</UtilityButton>
    <UtilityButton icon="remove" disabled={busy} aria-label={`Remove transfer ${i+1}`} onClick={()=>{setEntries(old=>old.filter((_,j)=>j!==i));setEditing(null);}}>Remove</UtilityButton>
    </div>
   </div>)}
  </div>
  <button type="button" className={compact?"wz-ghost":"wz-text-link"} data-action="add-transfer" disabled={busy} onClick={()=>{setEntries(old=>[...old,{token_address:"",recipient:""}]);setEditing(entries.length);}}>Add a transfer</button>
  {problem&&!untouched&&<p className="wz-small" role="alert">{problem}</p>}
  {diffLine&&<p className="wz-small" role="status">{diffLine}</p>}
  {!compact&&status?.approval?.sentence&&<p className="wz-small" role="status" data-settings-approval={status.approval.state}>{status.approval.sentence}</p>}
  {saved&&compact&&<p className="wz-small" role="status">Added to pending changes. You approve it there.{onOpenPending&&<> <button type="button" className="wz-ghost" onClick={onOpenPending}>Open pending changes</button></>}</p>}
  <div className="wz-actions">
   {/* No skip in setup. Token Transfers was chosen, so it needs a transfer; to drop it, go back and turn it off. */}
   <button className="wz-primary" disabled={busy||!!problem||!status||(!compact&&entries.length===0)} onClick={()=>void saveAndContinue()}>{busy?"Saving…":compact?"Save and add to pending changes":"Continue"}</button>
   {compact&&<button className="wz-ghost" disabled={busy} onClick={()=>void skip()}>Cancel</button>}
  </div>
  {trouble&&<Trouble sentence={trouble.sentence} primary={trouble.action==="Reload settings"?{label:"Reload settings",onClick:()=>window.location.reload()}:trouble.action==="Try again"?{label:"Try again",onClick:()=>setError(null)}:undefined}/>}
  {!compact&&(entries.length===0||untouched)&&<p className="wz-small wz-muted" role="status">Add a wallet to continue, or go back and turn off Token Transfers.</p>}
  {compact&&<p className="wz-small">The agent picks the amount each time; there is no cap. You approve the list.</p>}
 </section>;
}
