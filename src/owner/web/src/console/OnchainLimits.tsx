// Rules > On-chain limits: what your Safe on each network enforces, one column per network. Reads fan out in
// parallel per Safe (the live module read, gas top-ups, token transfers and perp markets), each with its own error
// so one failing Safe never blanks the table. Edits go through the module-settings prepare into that Safe's
// checkout draft; nothing is signed here.
import {useEffect,useMemo,useState,type ReactNode} from 'react';
import {formatUnits} from 'viem';
import {consoleCall,getModuleSettings} from '../api';
import {networksHavePerps} from './sidebarModel';
import {addressUrl} from '../wizard/Address';
import {AddressLink} from './AddressLink';
import {tokenLabel,type AllowlistStatus} from '../wizard/Erc20Allowlist';
import type {GasStatus} from '../wizard/GasTopUp';
import {chainName} from './ChainIcon';
import {requireFeatureScope} from './featureDraft';
import {controlInteger,controlValue,prepareControl,snapshotMatches,type ControlKey,type ControlReview,type ControlSnapshot} from './OnchainControlsPanel';
import type {SafeScope,SettingsItem} from './ownerNavigation';
import {Card,CardHead,NetworkLabel,Savebar,TokenChip} from './ui';
import {UnitInput} from './UnitInput';
import {WaitSelect,isWaitChoice} from '../components/WaitChoice';
import {ONCHAIN_GROUPS,cellKey,changedCells,onchainSavebarMessage,onchainValue} from './rulesModel';

export type Read<T>={state:'loading'}|{state:'error'}|{state:'ok';value:T};
interface PerpStatus {package_installed?:boolean;active?:{status?:string;markets?:{label:string}[]}}
export interface NetworkReads {module:Read<ControlSnapshot>;gas:Read<GasStatus>;erc20:Read<AllowlistStatus>;perps:Read<PerpStatus>}
const LOADING:NetworkReads={module:{state:'loading'},gas:{state:'loading'},erc20:{state:'loading'},perps:{state:'loading'}};

/** Reads one Safe's four sources at once, each settling on its own. */
export function readNetwork(scope:SafeScope,set:(part:Partial<NetworkReads>)=>void):void {
 const settle=<K extends keyof NetworkReads>(key:K,p:Promise<unknown>)=>{p.then(value=>set({[key]:{state:'ok',value}} as Partial<NetworkReads>),()=>set({[key]:{state:'error'}} as Partial<NetworkReads>));};
 settle('module',getModuleSettings(scope.safe).then(raw=>{const data=raw as unknown as {machine:string;snapshot:ControlSnapshot|null};if(data.machine!==scope.safe||!data.snapshot||!snapshotMatches(data.snapshot,scope))throw new Error('unreadable');return data.snapshot;}));
 settle('gas',consoleCall<GasStatus>('get_gas_top_up',{chain:scope.chain,safe:scope.safe}).then(s=>{requireFeatureScope(s,scope.chain,scope.safe,scope.address);return s;}));
 settle('erc20',consoleCall<AllowlistStatus>('get_erc20_allowlist',{chain:scope.chain,safe:scope.safe}).then(s=>{requireFeatureScope(s,scope.chain,scope.safe,scope.address);return s;}));
 settle('perps',consoleCall<PerpStatus>('get_perp_permissions',{safe:scope.safe}));
}
function useNetworkReads(scopes:readonly SafeScope[]) {
 const key=scopes.map(s=>`${s.safe}:${s.chainId}:${s.address}`).join('|');
 const [reads,setReads]=useState<Record<string,NetworkReads>>({});
 useEffect(()=>{
  let alive=true;
  setReads(Object.fromEntries(scopes.map(s=>[s.safe,LOADING])));
  for(const s of scopes)readNetwork(s,part=>{if(alive)setReads(old=>({...old,[s.safe]:{...(old[s.safe]??LOADING),...part}}));});
  return()=>{alive=false;};
 },[key]); // eslint-disable-line react-hooks/exhaustive-deps
 const retry=(safe:string)=>{const s=scopes.find(x=>x.safe===safe);if(!s)return;setReads(old=>({...old,[safe]:LOADING}));readNetwork(s,part=>setReads(old=>({...old,[safe]:{...(old[safe]??LOADING),...part}})));};
 return {reads,retry};
}

const amount=(base:string,unit:string|undefined)=>/^\d+$/.test(base)?`${formatUnits(BigInt(base),18)}${unit?` ${unit}`:''}`:base;
/** One fixed top-up amount, for the agent's wallet or the watchdog's. */
export function topUpWords(gas:GasStatus,role:'operator'|'guardian'):string {
 if(gas.package_installed===false)return 'Not set up';
 const p=gas.active_permission;
 if(!p||!['permission_available','absent'].includes(p.status))return 'Unavailable';
 const who=(role==='operator'?gas.operator_address:gas.guardian_address)?.toLowerCase();
 const row=who?p.permissions?.find(x=>x.recipient.toLowerCase()===who):undefined;
 return row?amount(row.amount_base_units,gas.draft?.values?.unit):'None';
}

/** A column that could not be read: one cell spanning the card's rows, with its own retry. */
function TroubleCell({scope,rows,what,onRetry}:{scope:SafeScope;rows:number;what:'loading'|'error';onRetry:()=>void}) {
 return <td rowSpan={rows} className="v-cell-note" data-network-state={what}>{what==='loading'?<span className="v-muted" role="status">Reading {chainName(scope.chain)}…</span>
  :<span role="alert">Couldn’t read {chainName(scope.chain)} just now <span aria-hidden="true">·</span> <button type="button" className="v-link" onClick={onRetry}>Try again</button></span>}</td>;
}
function NetTable({scopes,head='Setting',children}:{scopes:readonly SafeScope[];head?:string;children:ReactNode}) {
 return <div className="v-table-wrap"><table className="v-table v-netcols">
  <colgroup><col className="v-col-label"/>{scopes.map(s=><col key={s.safe}/>)}</colgroup>
  <thead><tr><th scope="col">{head}</th>{scopes.map(s=><th scope="col" key={s.safe} className="r"><NetworkLabel chain={s.chain}/></th>)}</tr></thead>
  <tbody>{children}</tbody>
 </table></div>;
}

export interface OnchainLimitsViewProps {
 scopes:readonly SafeScope[];reads:Readonly<Record<string,NetworkReads>>;modules:Readonly<Record<string,string>>;
 editing:boolean;draft:Readonly<Record<string,string>>;errors?:Readonly<Record<string,string>>;busy?:boolean;
 onDraft:(cell:string,next:{wire:string}|{error:string})=>void;onRetry:(safe:string)=>void;
 /** Opens the existing editor for a limit that is not a number (fee top-ups, token transfers, routes, markets). */
 onChange?:(item:SettingsItem,scope:SafeScope)=>void;
}
export function OnchainLimitsView({scopes,reads,editing,draft,errors={},busy=false,onDraft,onRetry,onChange}:OnchainLimitsViewProps) {
 const at=(s:SafeScope)=>reads[s.safe]??LOADING;
 const changeLinks=(item:SettingsItem,label:string)=>editing&&onChange?<div className="v-card-actions v-change-links">{scopes.map(s=><button type="button" key={s.safe} className="v-btn ghost" onClick={()=>onChange(item,s)}>{scopes.length>1?`${label} on ${chainName(s.chain)}`:label}</button>)}</div>:undefined;
 // Token transfers: every wallet any network allows, then its tokens per network.
 const wallets=[...new Map(scopes.flatMap(s=>{const r=at(s).erc20;return r.state==='ok'?(r.value.active.permissions??[]).map(p=>[p.recipient.toLowerCase(),p.recipient] as const):[];})).values()];
 const routes=scopes.flatMap(s=>{const r=at(s).module;return r.state==='ok'?(r.value.state.controls?.bridge_recipients??[]).filter(b=>b.allowed===true).map(b=>({from:s,to:b.destination_chain_id,recipient:b.recipient})):[];});
 const safeName=(chainId:string,recipient:string)=>{const own=scopes.find(s=>String(s.chainId)===chainId&&s.address.toLowerCase()===recipient.toLowerCase());return own?`Your ${chainName(own.chain)} wallet`:null;};
 return <div className="v-rules-cards">
  {ONCHAIN_GROUPS.map(g=><Card as="section" key={g.id} className="v-rules-card" data-onchain-card={g.id} aria-labelledby={`oc-${g.id}`}><CardHead id={`oc-${g.id}`} title={g.title}/><p className="v-card-note">{g.note}</p>
   <NetTable scopes={scopes}>{g.rows.map((row,i)=><tr key={row.key}><th scope="row">{row.label}</th>{scopes.map(s=>{
    const r=at(s).module;
    if(r.state!=='ok')return i===0?<TroubleCell key={s.safe} scope={s} rows={g.rows.length} what={r.state} onRetry={()=>onRetry(s.safe)}/>:null;
    const current=controlValue({kind:'set_control',field:row.key,value:''},r.value.state) as string|null,cell=cellKey(row.key,s.safe);
    const changed=draft[cell]!==undefined&&draft[cell].trim()!==(current??'');
    const label=`${g.title}: ${row.label.toLowerCase()} on ${chainName(s.chain)}`;
    return <td key={s.safe} className={changed?'r v-num is-changed':'r v-num'} data-cell={cell}>
     {editing&&current!==null?<>{row.fmt==='dur'?<WaitSelect wire={draft[cell]??current} current={current} label={label} disabled={busy} onChange={next=>onDraft(cell,next)}/>
      :<UnitInput fmt={row.fmt} wire={draft[cell]??current} label={label} invalid={!!errors[cell]} disabled={busy} onChange={next=>onDraft(cell,next)}/>}{errors[cell]&&<span className="v-cell-error" role="alert">{errors[cell]}</span>}</>
     :onchainValue(row.fmt,current)}
    </td>;})}</tr>)}</NetTable>
  </Card>)}
  <Card as="section" className="v-rules-card" data-onchain-card="fees" aria-labelledby="oc-fees"><CardHead id="oc-fees" title="Fee top-ups" actions={changeLinks('gas-top-ups','Change')}/><p className="v-card-note">Fixed amounts the agent may send to Orbit’s wallets to pay network fees.</p>
   <NetTable scopes={scopes}>{(['operator','guardian'] as const).map((role,i)=><tr key={role}><th scope="row">{role==='operator'?'To the agent’s wallet':'To your protection wallet'}</th>{scopes.map(s=>{const r=at(s).gas;
    if(r.state!=='ok')return i===0?<TroubleCell key={s.safe} scope={s} rows={2} what={r.state} onRetry={()=>onRetry(s.safe)}/>:null;
    return <td key={s.safe} className="r v-num">{topUpWords(r.value,role)}</td>;})}</tr>)}</NetTable>
  </Card>
  <Card as="section" className="v-rules-card" data-onchain-card="transfers" aria-labelledby="oc-transfers"><CardHead id="oc-transfers" title="Token transfers" actions={changeLinks('token-transfers','Change')}/><p className="v-card-note">Which tokens may be sent to each of your wallets. Spending caps are in Agent rules.</p>
   <NetTable scopes={scopes} head="Wallet">{wallets.length===0?<tr><th scope="row" className="v-muted">No wallets yet</th>{scopes.map(s=>{const r=at(s).erc20;return r.state==='ok'?<td key={s.safe} className="r v-muted">None</td>:<TroubleCell key={s.safe} scope={s} rows={1} what={r.state} onRetry={()=>onRetry(s.safe)}/>;})}</tr>
    :wallets.map((w,i)=><tr key={w}><th scope="row"><AddressLink chain={scopes[0]?.chain??null} value={w}/></th>{scopes.map(s=>{const r=at(s).erc20;
     if(r.state!=='ok')return i===0?<TroubleCell key={s.safe} scope={s} rows={wallets.length} what={r.state} onRetry={()=>onRetry(s.safe)}/>:null;
     const tokens=(r.value.active.permissions??[]).filter(p=>p.recipient.toLowerCase()===w.toLowerCase());
     return <td key={s.safe} className="r">{tokens.length?<span className="v-chips">{tokens.map(t=><TokenChip key={t.token_address} symbol={tokenLabel(r.value,t.token_address)??'Token'} href={addressUrl(s.chain,t.token_address)} title={`${tokenLabel(r.value,t.token_address)??'Token'} on ${chainName(s.chain)}: ${t.token_address}`}/>)}</span>:<span className="v-muted">None</span>}</td>;})}</tr>)}
   </NetTable>
  </Card>
  <div className="v-pair">
   <Card as="section" className="v-rules-card" data-onchain-card="routes" aria-labelledby="oc-routes"><CardHead id="oc-routes" title="Moving between networks"/><p className="v-card-note">The only places your agent can move funds to on another network.</p>
    <div className="v-rows">{routes.length?routes.map(r=>{const name=safeName(r.to,r.recipient);return <div className="v-row" key={`${r.from.safe}:${r.to}:${r.recipient}`}><span><NetworkLabel chain={r.from.chain}/> to <NetworkLabel chain={r.to}/></span><span className="v-row-v">{name??<AddressLink chain={Number(r.to)} value={r.recipient}/>}</span></div>;})
     :<div className="v-row"><span className="v-muted">{scopes.some(s=>at(s).module.state==='loading')?'Reading…':'None'}</span></div>}</div>
   </Card>
   {networksHavePerps(scopes)&&<Card as="section" className="v-rules-card" data-onchain-card="perps" aria-labelledby="oc-perps"><CardHead id="oc-perps" title="Perp markets" actions={changeLinks('perp-markets','Change')}/><p className="v-card-note">Markets your agent can trade on Hyperliquid.</p>
    <div className="v-rows">{scopes.map(s=>{const r=at(s).perps;const markets=r.state==='ok'?r.value.active?.markets??[]:[];return <div className="v-row" key={s.safe}><NetworkLabel chain={s.chain}/>
     {r.state==='loading'?<span className="v-muted" role="status">Reading…</span>:r.state==='error'?<span role="alert">Couldn’t read {chainName(s.chain)} just now <button type="button" className="v-link" onClick={()=>onRetry(s.safe)}>Try again</button></span>
      :markets.length?<span className="v-chips">{markets.map(m=><span className="v-chip" key={m.label}>{m.label}</span>)}</span>:<span className="v-muted">None</span>}</div>;})}</div>
   </Card>}
  </div>
 </div>;
}

/** Our own messages (a network changed since it was read) pass through; anything else is the plain fallback. */
function plainFailure(e:unknown):string {
 const m=(e as Error)?.message??'';
 return /changed since it was read/.test(m)?m:'That didn’t go through. Nothing changed.';
}

/** Stages one prepared review into that Safe's checkout draft. */
export type StageControl=(scope:SafeScope,module:string,review:ControlReview)=>Promise<void>;
export function OnchainLimits({scopes,modules,editing,onEditDone,onStaged,onChange,stage}:{
 scopes:readonly SafeScope[];modules:Readonly<Record<string,string>>;editing:boolean;onEditDone:()=>void;
 /** After every change is in its Safe's pending changes. */
 onStaged:(staged:SafeScope[])=>void;onChange?:(item:SettingsItem,scope:SafeScope)=>void;
 /** Absent when pending changes are not available in this build. */
 stage?:StageControl;
}) {
 const {reads,retry}=useNetworkReads(scopes);
 const [draft,setDraft]=useState<Record<string,string>>({}),[errors,setErrors]=useState<Record<string,string>>({}),[busy,setBusy]=useState(false),[failure,setFailure]=useState<string|null>(null);
 useEffect(()=>{if(!editing){setDraft({});setErrors({});setFailure(null);}},[editing]);
 const current=(key:ControlKey,safe:string)=>{const r=reads[safe]?.module;return r?.state==='ok'?(controlValue({kind:'set_control',field:key,value:''},r.value.state) as string|null):null;};
 const changes=useMemo(()=>changedCells(draft,current),[draft,reads]); // eslint-disable-line react-hooks/exhaustive-deps
 const chainOf=(safe:string)=>scopes.find(s=>s.safe===safe)?.chain??safe;
 const review=async()=>{
  if(!stage||busy||!changes.length)return;
  if(Object.keys(errors).length)return;
  const bad:Record<string,string>={};
  for(const c of changes){try{controlInteger(c.value,c.key.endsWith('_bps'));if(c.key.endsWith('_cooldown_seconds')&&!isWaitChoice(c.value))throw new Error();}catch{bad[cellKey(c.key,c.safe)]='This value can’t be used here.';}}
  setErrors(bad);if(Object.keys(bad).length)return;
  setBusy(true);setFailure(null);const staged:SafeScope[]=[];
  try{
   for(const c of changes){
    const scope=scopes.find(s=>s.safe===c.safe)!,r=reads[c.safe]?.module,module=modules[c.safe];
    if(r?.state!=='ok'||!module||r.value.module.toLowerCase()!==module.toLowerCase())throw new Error(`${chainName(scope.chain)} changed since it was read. Try again.`);
    const prepared=await prepareControl(scope,r.value,{kind:'set_control',field:c.key,value:c.value});
    await stage(scope,module,prepared);
    if(!staged.includes(scope))staged.push(scope);
   }
   onStaged(staged);
  }catch(e){setFailure(`${staged.length?`Added the changes for ${staged.map(s=>chainName(s.chain)).join(' and ')}. `:''}${plainFailure(e)}`);}
  finally{setBusy(false);}
 };
 return <>
  <OnchainLimitsView scopes={scopes} reads={reads} modules={modules} editing={editing} draft={draft} errors={errors} busy={busy} onRetry={retry} onChange={onChange} onDraft={(cell,next)=>{
   // A usable value goes to the draft; one that isn't leaves the draft as it was and blocks Review with its plain reason.
   if('wire' in next){setDraft(d=>({...d,[cell]:next.wire}));setErrors(e=>{const{[cell]:_,...rest}=e;return rest;});}
   else setErrors(e=>({...e,[cell]:next.error}));
  }}/>
  {editing&&<>
   {failure&&<p className="v-notice error" role="alert"><span className="v-notice-text">{failure}</span></p>}
   {!stage&&<p className="v-notice" role="status"><span className="v-notice-text">Changing on-chain limits isn’t available in this build.</span></p>}
   <Savebar message={busy?'Adding your changes…':onchainSavebarMessage(changes,chainOf)}>
    <button type="button" className="v-btn" disabled={busy} onClick={onEditDone}>Discard</button>
    <button type="button" className="v-btn primary" disabled={busy||!stage||!changes.length||Object.keys(errors).length>0} onClick={()=>void review()}>Review</button>
   </Savebar>
  </>}
 </>;
}
