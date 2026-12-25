// Settings: one page of topics; each row is one line with its state and opens in place.
// Rows hold today's panels where there is no new form yet; a closed row reads nothing beyond its line.
import {useEffect,useMemo,useState,type ReactNode} from 'react';
import {consoleCall,getOrbitVersion,getPortalPairings,getRpcSettings,getSafeServiceSettings,getSafeSettings,getWatchdogSettings,type OnboardingStatus,type RpcSettingsOverview,type SafeServiceSettings,type SafeSettings} from '../api';
import {NetworkIcon} from '../blocks/tokenIcons';
import {chainName} from './ChainIcon';
import {ConfirmWallets} from './ConfirmWallets';
import {CoreHypeTopUp} from './CoreHypeTopUp';
import type {ManagedSafe} from './Console';
import {GetHelpBody} from './GetHelp';
import {GuardianPlace} from './GuardianPlace';
import {useSetupStatuses} from './homeReads';
import {HyperliquidAccountSettings} from './HyperliquidAccountSettings';
import {HyperliquidSigner} from './HyperliquidSigner';
import {HyperliquidTransfers} from './HyperliquidTransfers';
import type {SafeScope,SettingsItem} from './ownerNavigation';
import {humanQuantity} from './portfolioModel';
import {formatUnits} from 'viem';
import {EarlierPayment,ProtectionOffCard} from './ProtectionTopUp';
import {NOT_CONFIRMED_NOTE,walletLabels} from './OwnerShell';
import {openSetupStep,protectionOpensSetup} from './setupDone';
import {PairedBrowsers} from './PairedBrowsers';
import {RpcEditor} from './SettingsPanel';
import {serviceKeyStatus} from './SafeServiceKeyPanel';
import {StopForGoodTopic} from './StopForGood';
import {Do,FullAddress,Icon,LinkRow,PageHead,Row,RowGroup,Topic,type RowMark} from './ui';
import {protectionState,type ControlledWatchdogSettings,type ProtectionState} from './WatchdogPanel';

const net=(chain:string)=>chainName(chain).replace(/ mainnet$/,'');
const realSafe=(s:ManagedSafe)=>!/^0x0{40}$/i.test(s.safe);

/** How often a protection row is read again (also while on, so the row never says "Watching" next to a detail that
 *  couldn't verify it). */
export const PROTECTION_ROWS_RECHECK_MS=10_000;
/** How often setup's status is read again while a row says "Off" from it although the running protection answers. */
export const PROTECTION_STATUS_RECHECK_MS=60_000;
export function useProtection(scopes:readonly SafeScope[],refresh=0):Record<string,ProtectionState|'loading'> {
 const key=scopes.map(s=>`${s.safe}:${s.chainId}:${s.address}`).join('|');
 const [states,setStates]=useState<Record<string,ProtectionState|'loading'>>({}),[tick,setTick]=useState(0);
 useEffect(()=>{if(!scopes.length)return;const t=setTimeout(()=>setTick(n=>n+1),PROTECTION_ROWS_RECHECK_MS);return()=>clearTimeout(t);},[key,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{let alive=true;if(tick===0&&refresh===0)setStates({});
  for(const s of scopes){const identity={safe:s.safe,expected_safe:s.address,expected_chain_id:s.chainId};
   getWatchdogSettings(identity).then(v=>{let st:ProtectionState;try{st=protectionState(v as ControlledWatchdogSettings,identity);}catch{st='unverified';}if(alive)setStates(o=>({...o,[s.safe]:st}));},()=>{if(alive)setStates(o=>({...o,[s.safe]:'unverified'}));});}
  return()=>{alive=false;};
 },[key,tick,refresh]); // eslint-disable-line react-hooks/exhaustive-deps
 return states;
}

type Read<T>={value:T|null;failed:boolean};
function useOne<T>(load:()=>Promise<T>,tick:number):Read<T> {
 const [r,setR]=useState<Read<T>>({value:null,failed:false});
 useEffect(()=>{let alive=true;setR(o=>({value:o.value,failed:false}));load().then(value=>{if(alive)setR({value,failed:false});},()=>{if(alive)setR(o=>({value:o.value,failed:true}));});return()=>{alive=false;};},[tick]); // eslint-disable-line react-hooks/exhaustive-deps
 return r;
}
/** Each wallet's settings (approval keys, protection wallet), read once per wallet. */
function useWalletSettings(scopes:readonly SafeScope[],tick:number):Record<string,SafeSettings|'failed'> {
 const key=scopes.map(s=>s.safe).join('|');
 const [m,setM]=useState<Record<string,SafeSettings|'failed'>>({});
 useEffect(()=>{let alive=true;for(const s of scopes)getSafeSettings(s.safe).then(v=>{if(alive&&v.machine===s.safe)setM(o=>({...o,[s.safe]:v}));},()=>{if(alive)setM(o=>({...o,[s.safe]:'failed'}));});return()=>{alive=false;};},[key,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 return m;
}

const NOT_SET_UP='Not set up';
export const UNUSED_NOT_WATCHED='This wallet isn’t set up with Orbit, so Orbit doesn’t watch it or send from it.';
const NEEDS_FEES:{v:string;mark?:RowMark}={v:'Needs network fees',mark:'todo'};
const PROTECTION:Record<ProtectionState|'loading',{v:string;mark?:RowMark}>={on:{v:'Watching',mark:'ok'},restart:{v:'Needs a restart',mark:'todo'},stuck:{v:'Not checking',mark:'todo'},off:{v:'Off',mark:'todo'},unverified:{v:'Couldn’t check',mark:'todo'},loading:{v:'Checking…'}};

/** The row a link to an old Settings item opens. */
function rowOf(item:SettingsItem|undefined,scope:SafeScope|undefined,first:SafeScope|undefined):string|null {
 const at=(scope??first)?.safe;
 switch(item){
  case 'owners-networks':return at?`w:${at}`:null;
  case 'watchdog':return at?`p:${at}`:null;
  case 'recovery':return 'recovery';
  case 'api-key':return 'safekey';
  case 'orbit-version':return 'ver';
  case 'kit-configuration':return 'conf';
  default:return null;
 }
}

export interface SettingsPageProps {
 item?:SettingsItem;scope?:SafeScope;safes:readonly ManagedSafe[];scopes:readonly SafeScope[];
 /** Today's panel for an item, for one wallet (Console). */
 panelFor:(item:SettingsItem,scope?:SafeScope)=>ReactNode;
 /** The header's setup and pending-change actions. */
 actions?:ReactNode;note?:ReactNode;
 onOpen:(item:SettingsItem,scope?:SafeScope)=>void;onAddNetwork?:()=>void;onRules:()=>void;
 /** Reopen setup for a wallet whose setup isn't finished. */ onContinueSetup?:(scope:SafeScope)=>void;
}
export function SettingsPage({item,scope,safes,scopes,panelFor,actions,note,onAddNetwork,onRules,onContinueSetup}:SettingsPageProps) {
 const shown=useMemo(()=>scope?scopes.filter(s=>s.safe===scope.safe):[...scopes],[scope,scopes]);
 const [open,setOpen]=useState<string|null>(()=>rowOf(item,scope,shown[0]));
 useEffect(()=>{const r=rowOf(item,scope,shown[0]);if(r)setOpen(r);},[item,scope?.safe]); // eslint-disable-line react-hooks/exhaustive-deps
 const toggle=(id:string)=>setOpen(o=>o===id?null:id);
 const [tick,setTick]=useState(0),[protectionRead,setProtectionRead]=useState(0),[hlTopUp,setHlTopUp]=useState(false);
 const statuses=useSetupStatuses([...shown]);
 const protection=useProtection(shown,protectionRead);
 const [reread,setReread]=useState<Record<string,OnboardingStatus>>({});
 useEffect(()=>{setReread({});},[statuses.value]);
 const wallets=useWalletSettings(shown,tick);
 const rpc=useOne<RpcSettingsOverview>(getRpcSettings,tick),key=useOne<SafeServiceSettings>(getSafeServiceSettings,tick),version=useOne(getOrbitVersion,0),paired=useOne(getPortalPairings,tick);
 const status=(sc:SafeScope)=>statuses.value?.[shown.indexOf(sc)]??null;
 const network=(sc:SafeScope)=>net(sc.chain);
 // As the wallet switcher names it: the network, plus the wallet's own name when two wallets share a network.
 const labels=useMemo(()=>walletLabels(safes,scopes),[safes,scopes]);
 const name=(sc:SafeScope)=>labels.get(sc.safe)??network(sc);
 const settingsOf=(sc:SafeScope)=>{const v=wallets[sc.safe];return v&&v!=='failed'?v:null;};
 const rowProps=(id:string)=>({id,open:open===id,onToggle:toggle});
 const legacy=(node:ReactNode)=><div className="v-legacy">{node}</div>;

 // Your wallets
 const walletRows=shown.filter(sc=>safes.some(s=>s.name===sc.safe&&realSafe(s))||!safes.length).map(sc=>{
  const notConfirmed=safes.some(x=>x.name===sc.safe&&x.ownership_not_confirmed);
  const unused=!notConfirmed&&!!sc.notSetUp;
  const unfinished=!notConfirmed&&!unused&&statuses.value&&openSetupStep(status(sc),sc)==='setup',s=settingsOf(sc);
  return <Row key={sc.safe} {...rowProps(`w:${sc.safe}`)} icon={<NetworkIcon chain={sc.chainId} name={network(sc)}/>} label={name(sc)} value={unfinished?'Setup not finished':unused?NOT_SET_UP:undefined} mark={unfinished?'todo':undefined}>
   {unfinished&&onContinueSetup&&<div className="v-fix"><Do><button type="button" className="v-btn primary" onClick={()=>onContinueSetup(sc)}>Continue setup</button></Do></div>}
   {notConfirmed?<p className="v-warnp" role="note">{NOT_CONFIRMED_NOTE}</p>:<FullAddress value={sc.address} name={`${name(sc)} wallet`} href={s?.explorer_url}/>}
  </Row>;
 });

 // Your approval keys: one group when every wallet has the same keys, else one per wallet.
 const keyed=shown.map(sc=>({sc,s:settingsOf(sc)})).filter((x):x is {sc:SafeScope;s:SafeSettings}=>!!x.s&&x.s.onchain.owners.status==='observed');
 const lists=keyed.reduce<{sc:SafeScope;s:SafeSettings;also:SafeScope[]}[]>((acc,x)=>{const same=acc.find(a=>JSON.stringify(a.s.onchain.owners.value?.map(o=>o.toLowerCase()).sort())===JSON.stringify(x.s.onchain.owners.value?.map(o=>o.toLowerCase()).sort())&&a.s.onchain.threshold.value===x.s.onchain.threshold.value);if(same)same.also.push(x.sc);else acc.push({...x,also:[]});return acc;},[]);
 const keysUnread=shown.some(sc=>wallets[sc.safe]==='failed')&&!lists.length;
 const keysNote=lists.length===1?(()=>{const n=lists[0].s.onchain.owners.value!.length,t=lists[0].s.onchain.threshold.value;return n===1?'The approval key you use to approve changes.':t!==null?`Every change needs ${t} of your ${n} approval keys.`:undefined;})():undefined;
 const keyGroups=lists.map(({sc,s,also})=>{
  const owners=s.onchain.owners.value!,needs=[sc,...also].some(x=>settingsOf(x)?.owners_record==='needs_confirmation'),all=[sc,...also].every(x=>settingsOf(x)?.owners_record==='confirmed');
  const n=owners.length,count=`${n} ${n===1?'key':'keys'}`;
  return <RowGroup key={sc.safe} id={`g-keys:${sc.safe}`} label={lists.length>1?`Approval keys on ${[sc,...also].map(name).join(', ')}`:'Approval keys'} value={needs?`${count}, not confirmed yet`:all?`${count}, ${n===1?'confirmed':'all confirmed'}`:count} needsYou={needs}>
   {owners.map((a,i)=><Row key={a} {...rowProps(`k:${sc.safe}:${a}`)} label={`Approval key ${i+1}`} value={needs?'Not confirmed yet':all?'Confirmed':undefined}><FullAddress value={a} name={`Approval key ${i+1}`}/></Row>)}
   {needs?<Row {...rowProps(`k-do:${sc.safe}`)} label="Confirm these approval keys" mark="todo" open onToggle={()=>{}}>{legacy([sc,...also].filter(x=>settingsOf(x)?.owners_record==='needs_confirmation').map(x=><ConfirmWallets key={x.safe} machine={x.safe} owners={owners} threshold={s.onchain.threshold.value??1} onDone={()=>setTick(t=>t+1)}/>))}</Row>
    :<Row {...rowProps(`k-do:${sc.safe}`)} label="Change your approval keys"><p>You add, remove or replace approval keys in your Safe app. Orbit then asks you to confirm the new list. Until you confirm, your agent can’t act on that wallet.</p>
     {(s.settings_url??s.safe_url)&&<Do><a className="v-btn" href={(s.settings_url??s.safe_url)!} target="_blank" rel="noreferrer"><Icon name="out"/>Open your Safe app</a></Do>}</Row>}
  </RowGroup>;
 });

 // Protection
 const read=statuses.value?.map((v,i)=>reread[shown[i]?.safe]??v)??null;
 const setupOff=read&&onContinueSetup?shown.filter(sc=>protectionOpensSetup(read,[...shown],sc)).map(sc=>sc.safe):[];
 // It runs, and Orbit says that only its wallet's network fees are missing: never "Off".
 const needsFees=(safe:string)=>setupOff.includes(safe)&&protection[safe]==='on'&&read?.[shown.findIndex(s=>s.safe===safe)]?.protection?.status==='needs_funding';
 // Turned on elsewhere, say by the agent: "Off" and its card come from an earlier status, so that wallet's is read again.
 // The card only goes when the status says so (protection can run while its wallet still needs network fees), and a read
 // that fails changes nothing.
 const onButOff=setupOff.filter(s=>protection[s]==='on').join('|');
 useEffect(()=>{if(!onButOff)return;let alive=true;
  const again=()=>{for(const safe of onButOff.split('|'))consoleCall<OnboardingStatus>('get_onboarding_status',{safe},{fresh:true}).then(v=>{if(alive&&v)setReread(o=>({...o,[safe]:v}));},()=>{});};
  again();const t=setInterval(again,PROTECTION_STATUS_RECHECK_MS);return()=>{alive=false;clearInterval(t);};
 },[onButOff]);
 const protectionRows=shown.map(sc=>{
  // Orbit doesn't watch it, and says so: "Couldn't check" would leave open whether it does.
  if(sc.notSetUp)return <Row key={sc.safe} {...rowProps(`p:${sc.safe}`)} icon={<NetworkIcon chain={sc.chainId} name={network(sc)}/>} label={name(sc)} value={NOT_SET_UP}><p>{UNUSED_NOT_WATCHED}</p></Row>;
  const st=setupOff.includes(sc.safe)?'off':protection[sc.safe]??'loading',fees=needsFees(sc.safe),p=fees?NEEDS_FEES:PROTECTION[st];
  return <Row key={sc.safe} {...rowProps(`p:${sc.safe}`)} icon={<NetworkIcon chain={sc.chainId} name={network(sc)}/>} label={name(sc)} value={p.v} mark={p.mark}>
   {st==='unverified'?<><p className="v-warnp">Couldn’t check protection just now.</p><Do><button type="button" className="v-btn" onClick={()=>setProtectionRead(n=>n+1)}>Try again</button></Do></>
    :setupOff.includes(sc.safe)?legacy(<ProtectionOffCard on={fees} identity={{safe:sc.safe,expected_safe:sc.address,expected_chain_id:sc.chainId}} network={network(sc)} onSetup={()=>onContinueSetup!(sc)} onChanged={()=>{statuses.retry();setProtectionRead(n=>n+1);}}/>)
    :legacy(<><EarlierPayment on={st==='on'} identity={{safe:sc.safe,expected_safe:sc.address,expected_chain_id:sc.chainId}}/>{panelFor('watchdog',sc)}</>)}
  </Row>;
 });
 const guarded=shown.map(sc=>({sc,s:settingsOf(sc)})).filter((x):x is {sc:SafeScope;s:SafeSettings}=>!!x.s?.onchain.guardian?.address);
 const guardians=[...new Set(guarded.map(x=>x.s.onchain.guardian.address!.toLowerCase()))];
 const protectionWallet=guarded.length>0&&<Row {...rowProps('pw')} label="Protection wallet">
  <p>It pays the network fees for an emergency pause. It isn’t part of your total.</p>
  <ul className="v-amounts">{guarded.map(({sc,s})=>{const b=s.onchain.guardian.native_balance_wei;const q=b.status==='observed'&&b.value!==null&&/^\d+$/.test(b.value)?humanQuantity(formatUnits(BigInt(b.value),18)):null;return <li key={sc.safe}><NetworkIcon chain={sc.chainId} name={network(sc)}/><span>{name(sc)}</span><span className="amt">{q&&s.native_symbol?`${q} ${s.native_symbol}`:'Couldn’t check'}</span></li>;})}</ul>
  {guardians.length===1&&<FullAddress value={guarded[0].s.onchain.guardian.address!} name="protection wallet"/>}
  {legacy(<GuardianPlace machine={guarded[0].sc.safe} kept={guarded[0].s.guardian_kept} move={guarded[0].s.guardian_move} onDone={()=>setTick(t=>t+1)}/>)}
 </Row>;

 // Hyperliquid
 const hl=shown.find(sc=>sc.chainId===999);
 const hyperliquid=hl&&<Topic id="t-hl" title="Hyperliquid" note="Your account there belongs to your HyperEVM wallet.">
  <Row {...rowProps('hl-signer')} label="Who signs leverage and margin">{legacy(<HyperliquidSigner safe={hl.safe} safeAddress={hl.address} chainId={hl.chainId} chainLabel={network(hl)}/>)}</Row>
  <Row {...rowProps('hl-lev')} label="Leverage and margin">{legacy(<HyperliquidAccountSettings safe={hl.safe} safeAddress={hl.address} chainId={hl.chainId} onRegisterSigner={()=>setOpen('hl-signer')}/>)}</Row>
  <Row {...rowProps('hl-hype')} label="HYPE for Hyperliquid fees">{legacy(hlTopUp?<><CoreHypeTopUp safe={hl.safe} safeAddress={hl.address} chainId={hl.chainId}/><Do><button type="button" className="v-btn" onClick={()=>setHlTopUp(false)}>Back</button></Do></>
   :<HyperliquidTransfers safe={hl.safe} safeAddress={hl.address} chainId={hl.chainId} onTopUp={()=>setHlTopUp(true)}/>)}</Row>
 </Topic>;

 // Recovery
 const backups=shown.map(sc=>status(sc)?.recovery_backup).filter(Boolean);
 const unsaved=backups.some(b=>b!.required&&!b!.saved_by_user);

 // Connections
 const chains=new Set(shown.map(sc=>sc.chainId));
 const rpcRows=rpc.value?rpc.value.rows.filter(r=>r.chain_id===null||chains.has(r.chain_id)):[];
 const down=rpcRows.filter(r=>r.reachable===false);
 const netRows=rpc.value&&rpcRows.map(r=><Row key={r.chain} {...rowProps(`c:${r.chain}`)} icon={<NetworkIcon chain={r.chain_id??r.chain} name={net(r.chain)}/>} label={net(r.chain)} value={r.reachable===false?'Not reachable right now':r.reachable===true?'Connected':undefined} mark={r.reachable===false?'todo':undefined}>
  {r.reachable===false&&<p className="v-warnp">Orbit can’t reach this network just now. It keeps trying.</p>}
  <p>How Orbit reads this network. The defaults work for most people. If you use your own, its provider can see your activity, and its address is private, like a password.</p>
  {legacy(<RpcEditor row={r} revision={rpc.value!.revision} onSaved={()=>setTick(t=>t+1)} changedOutside={r.not_approved||r.awaiting_owner?rpc.value!.notice:undefined}/>)}
 </Row>);

 return <div className="op-manage v-settings-page" data-settings-page>
  <PageHead title="Settings" actions={actions}/>
  {note}
  <Topic id="t-wallets" title="Your wallets" note="Each one is a Safe smart wallet that you control. Your agent works inside it, within your rules.">
   {walletRows}
   {onAddNetwork&&<LinkRow id="addnet" label="Add a network" sub="Orbit sets up a wallet for you on another network." onClick={onAddNetwork}/>}
  </Topic>
  <Topic id="t-keys" title="Your approval keys" note={keysNote}>
   {keysUnread?<Row {...rowProps('keys-unread')} label="Approval keys" value="Couldn’t check" mark="todo"><p className="v-warnp">We couldn’t read your approval keys just now.</p><Do><button type="button" className="v-btn" onClick={()=>setTick(t=>t+1)}>Try again</button></Do></Row>
    :keyGroups.length?keyGroups:<div className="v-r"><div className="v-rh plain"><span className="v-sk"/></div></div>}
  </Topic>
  <Topic id="t-protection" title="Protection" note="A watchdog checks each wallet while it runs and pauses it if losses pass the watchdog’s own limit. When this computer sleeps or is off, nothing watches.">
   {protectionRows}{protectionWallet}
  </Topic>
  {hyperliquid}
  <Topic id="t-recovery" title="Recovery" note="Lets you restore Orbit on a new computer. Keep it somewhere safe and offline.">
   <Row {...rowProps('recovery')} label="Recovery backup" value={!backups.length?undefined:unsaved?'Not saved':'Saved'} mark={!backups.length?undefined:unsaved?'todo':'ok'}>{legacy(panelFor('recovery'))}</Row>
  </Topic>
  <Topic id="t-connections" title="Connections" note="How Orbit reaches the networks and your Safe app.">
   {rpc.failed&&!rpc.value?<Row {...rowProps('c-unread')} label="Networks" value="Couldn’t check" mark="todo"><Do><button type="button" className="v-btn" onClick={()=>setTick(t=>t+1)}>Try again</button></Do></Row>
    :netRows&&(netRows.length>1?<RowGroup id="g-conn" startOpen={item==='endpoints'} label="Networks" value={down.length?down.map(r=>`${net(r.chain)} is not reachable right now`).join('. '):'All connected'} needsYou={down.length>0}>{netRows}</RowGroup>:netRows)}
   <Row {...rowProps('safekey')} label="Safe app key" value={key.value?(key.value.source==='environment'?serviceKeyStatus(key.value):key.value.configured?'Added':'None'):undefined}>{legacy(panelFor('api-key'))}</Row>
   <PairedBrowsers pairings={paired.value?.pairings??null} failed={paired.failed} rowProps={rowProps} onChanged={()=>setTick(t=>t+1)}/>
   {/* Prices and swaps are rules each wallet keeps; they live on the Rules page. */}
   <LinkRow id="prices" label="Prices and swaps" sub="Where your wallet reads prices and makes swaps." onClick={onRules}/>
  </Topic>
  <StopForGoodTopic shown={shown} rowProps={rowProps} name={safe=>labels.get(safe)}/>
  <Topic id="t-about" title="About Orbit">
   <Row {...rowProps('ver')} label="Version" value={version.value?.version}>{legacy(panelFor('orbit-version'))}</Row>
   <Row {...rowProps('conf')} label="Orbit configuration">{shown.map(sc=><div key={sc.safe}>{shown.length>1&&<h3>{name(sc)}</h3>}{legacy(panelFor('kit-configuration',sc))}</div>)}</Row>
   <Row {...rowProps('help')} label="Get help"><GetHelpBody/></Row>
  </Topic>
 </div>;
}
