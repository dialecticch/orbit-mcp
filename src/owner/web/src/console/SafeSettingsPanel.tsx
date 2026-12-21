import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import { useEffect, useState } from 'react';
import { formatUnits } from 'viem';
import { getSafeSettings, type SafeSettings, type RoleWallet } from '../api';
import { ConfirmWallets } from './ConfirmWallets';
import { GuardianPlace } from './GuardianPlace';
import { NOT_CONFIRMED_NOTE } from './OwnerShell';

import {Glyph} from '../components/Glyph';
function Address({value}: {value:string}) {
  const [copied,setCopied]=useState(false);
  return <span className="settings-address"><code>{value}</code><button aria-label={`Copy ${value}`} onClick={()=>navigator.clipboard.writeText(value).then(()=>setCopied(true)).catch(()=>setCopied(false))}>{copied?'Copied':'Copy'}</button></span>;
}

function Wallet({title,wallet,symbol}: {title:string;wallet:RoleWallet;symbol:string|null}) {
  if (!wallet.address) return <div><h4>{title}</h4><p className="muted">Not configured</p></div>;
  const balance=wallet.native_balance_wei.value;
  return <div><h4>{title}</h4><Address value={wallet.address}/><p className="small">{wallet.registered.status==='observed' ? (wallet.registered.value?'Registered on module':'Not registered on module'):'Registration unknown'} · {balance!==null&&symbol ? `${formatUnits(BigInt(balance),18)} ${symbol}`:'Balance unknown'}</p></div>;
}

/** Whether the agent wallet may queue transactions for the owners. 'no' only after a complete, owner-verified page for this Safe. */
export function agentProposal(value:SafeSettings):'yes'|'no'|'unknown' {
  const agent=value.onchain.operator.address?.toLowerCase(),p=value.proposers;
  if(!agent||p.status!=='observed'||value.proposer_owner_check!=='current_owners_verified')return 'unknown';
  if(p.rows.some(r=>r.delegate.toLowerCase()===agent))return 'yes';
  return p.complete&&p.offset===0&&!value.queried_delegator?'no':'unknown';
}
const proposalSentence={yes:'The agent wallet is registered as a proposer, so it can queue transactions for you to sign.',no:'No proposer registration for the agent wallet was found on this wallet. You can still sign exported batches in your Safe app.',unknown:'Proposer registrations couldn’t be checked right now.'} as const;
export function SafeSettingsView({value,busy,error,onRefresh,onNext,onOwner,onApiKey}: {value:SafeSettings;busy:boolean;error:string|null;onRefresh:()=>void;onNext:()=>void;onOwner:(owner:string|null)=>void;/** Opens Settings → Safe → Safe API key. */onApiKey?:()=>void}) {
  const {onchain,proposers}=value,proposal=agentProposal(value);
  return <div className="card settings-safe">
    <div className="pr-head"><h3>{chainName(value.chain)} · {value.machine}</h3><button disabled={busy} onClick={onRefresh}>{busy?'Reading…':'Refresh'}</button></div>
    {value.ownership_not_confirmed?<p className="small" role="note">{NOT_CONFIRMED_NOTE}</p>:<Address value={value.safe}/>}
    <div className="actions">{value.settings_url&&<a href={value.settings_url} target="_blank" rel="noreferrer">Edit in Safe app settings <Glyph c="↗"/></a>}{value.explorer_url&&<a href={value.explorer_url} target="_blank" rel="noreferrer">Explorer <Glyph c="↗"/></a>}</div>
    <section><h4>Approval keys that control the wallet</h4><p><strong>{onchain.threshold.status==='observed'&&onchain.owners.status==='observed' ? (onchain.owners.value!.length===1?`Approvals needed: ${onchain.threshold.value}`:`Approvals needed: ${onchain.threshold.value} of your ${onchain.owners.value!.length} approval keys`):'The approval keys that control the wallet couldn’t be read.'}</strong></p>{onchain.owners.value?.map(address=><p key={address}><Address value={address}/></p>)}{value.owners_record==='needs_confirmation'&&onchain.owners.value&&onchain.threshold.value!==null&&<ConfirmWallets machine={value.machine} owners={onchain.owners.value} threshold={onchain.threshold.value} onDone={onRefresh}/>}</section>
    <section data-agent-proposal={proposal}><h4>Agent can propose: {proposal}</h4><p>{proposalSentence[proposal]}{proposal==='unknown'&&<> Adding a {onApiKey?<button type="button" className="link" onClick={onApiKey}>Safe API key</button>:'Safe API key'} usually fixes this.</>}</p></section>
    <GuardianPlace machine={value.machine} kept={value.guardian_kept} move={value.guardian_move} onDone={onRefresh}/>
    <details className="advanced"><summary>Module and approval keys</summary><Address value={value.module}/><p className="small">Operator {onchain.operator.registered.status==='observed'?(onchain.operator.registered.value?'registered':'not registered'):'unknown'} · Guardian {onchain.guardian.registered.status==='observed'?(onchain.guardian.registered.value?'registered':'not registered'):'unknown'}</p><p className="small">{onchain.module_enabled.status==='observed' ? (onchain.module_enabled.value?'Module enabled':'Module not enabled'):'Module status unknown'}</p><Wallet title="Operator" wallet={onchain.operator} symbol={value.native_symbol}/><Wallet title="Guardian" wallet={onchain.guardian} symbol={value.native_symbol}/><p className="small">Watchdog: {value.watchdog?.status==='observed'&&value.watchdog.value?'Healthy cycle verified for this wallet':'Health unverified'}</p></details>
    <details className="advanced"><summary>Proposer registrations</summary>
      {proposers.status==='unknown'&&<p className="small" role="status">{proposers.reason??'Proposer status is unknown.'}</p>}
      <p className="small muted">Off-chain registrations. This wallet's list excludes global registrations; inspect an owner to include theirs.</p>
      <label className="field"><span>Registration scope</span><select disabled={busy} value={value.queried_delegator??''} onChange={e=>onOwner(e.target.value||null)}><option value="">This wallet only</option>{onchain.owners.value?.map(owner=><option key={owner} value={owner}>Owner {owner}</option>)}</select></label>
      {value.proposer_owner_check==='owner_membership_unknown'&&<Trouble sentence="Current owner membership couldn’t be verified, so whether these registrations apply is unknown." primary={{label:"Refresh",onClick:onRefresh}}/>}

      {proposers.rows.map((row,i)=><div key={`${row.delegate}:${row.delegator}:${i}`} className="settings-proposer"><strong>{row.label||'Proposer'}</strong><Address value={row.delegate}/><details><summary>Registered by</summary><Address value={row.delegator}/><p className="small">{row.safe?'This wallet':'Global delegation'}</p></details></div>)}
      {proposers.status==='observed'&&!proposers.rows.length&&proposers.complete&&<p>{value.proposer_owner_check==='current_owners_verified'?'No applicable registrations in this scope.':'No registrations returned in this scope.'}</p>}
      {proposers.status==='observed'&&<p className="small">Service offset {proposers.offset} · {proposers.rows.length} applicable registrations on this page</p>}
      {proposers.offset>0&&<button disabled={busy} onClick={()=>onOwner(value.queried_delegator)}>First page</button>}
      {proposers.next_offset!==null&&<button disabled={busy} onClick={onNext}>Next page</button>}
    </details>
    {error&&<Trouble sentence="Couldn’t read this wallet." primary={{label:"Refresh",onClick:onRefresh}}/>}
    <p className="small muted">Orbit {value.kit_version} · {onchain.block===null?'Chain read unavailable · ':''}Read {new Date(value.observed_at).toLocaleString()}</p>
  </div>;
}

export function SafeSettingsPanel({safe,onApiKey}: {safe:string|null;onApiKey?:()=>void}) {
  const [value,setValue]=useState<SafeSettings|null>(null),[busy,setBusy]=useState(false),[error,setError]=useState<string|null>(null),[request,setRequest]=useState<{offset:number;revision:number;delegator:string|null}>({offset:0,revision:0,delegator:null});
  useEffect(()=>{
    if(!safe)return;
    let live=true;setBusy(true);setError(null);
    if(request.offset===0)setValue(null);
    getSafeSettings(safe,request.offset,request.delegator).then(next=>{
      if(!live)return;
      if(next.machine!==safe)throw new Error('Wallet changed');
      // A new page carries a fresh on-chain snapshot. Do not combine records
      // checked against different owner sets; present one bounded page at a time.
      setValue(next);
    }).catch(()=>live&&setError('Could not read this wallet. Refresh to try again.')).finally(()=>live&&setBusy(false));
    return()=>{live=false;};
  },[safe,request]);
  if(!safe)return <p>Select a wallet to view its settings.</p>;
  const refresh=()=>setRequest(old=>({offset:0,revision:old.revision+1,delegator:null}));
  if(!value)return <div>{busy?<p role="status">Reading wallet settings…</p>:<><p role="alert">{error}</p><button onClick={refresh}>Retry</button></>}</div>;
  return <SafeSettingsView value={value} busy={busy} error={error} onApiKey={onApiKey} onRefresh={refresh} onNext={()=>setRequest(old=>({offset:value.proposers.next_offset??0,revision:old.revision+1,delegator:value.queried_delegator}))} onOwner={delegator=>setRequest(old=>({offset:0,revision:old.revision+1,delegator}))}/>;
}
