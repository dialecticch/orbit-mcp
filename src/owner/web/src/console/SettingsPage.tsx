// Settings: a left subnav (Safes, Protection, Recovery, Connections, About Orbit) over the Settings items. Every
// item route opens in the section it belongs to and hosts its panel. Wording: "your wallets", never anyone else.
import {useEffect,useState,type ReactNode} from 'react';
import {getSafeSettings,getWatchdogSettings,type SafeSettings} from '../api';
import {AddressLink} from './AddressLink';
import {useSetupStatuses} from './homeReads';
import {ProtectionOffCard} from './ProtectionTopUp';
import {protectionOpensSetup,openSetupStep,type OpenSetupStep} from './setupDone';
import {ConfirmWallets} from './ConfirmWallets';
import {chainName} from './ChainIcon';
import type {ManagedSafe} from './Console';
import type {SafeScope,SettingsItem} from './ownerNavigation';
import {SafeSettingsPanel} from './SafeSettingsPanel';
import {GetHelp} from './GetHelp';
import {Card,CardHead,Icon,NetworkLabel,Notice,PageHead,StatusPill,type PillStatus} from './ui';
import {protectionState,type ControlledWatchdogSettings,type ProtectionState} from './WatchdogPanel';
import './ui/pages-rules.css';

export type SettingsSub='safes'|'protection'|'recovery'|'connections'|'about';
/** The subnav in order; each Settings-area item lives in exactly one section. The first item is the section's own route. */
export const SETTINGS_SUBS:readonly {id:SettingsSub;label:string;items:readonly SettingsItem[]}[]=[
 {id:'safes',label:'Wallets',items:['owners-networks','add-network']},
 {id:'protection',label:'Protection',items:['watchdog','on-chain-limits']},
 {id:'recovery',label:'Recovery',items:['recovery']},
 {id:'connections',label:'Connections',items:['endpoints','api-key','feeds-swappers']},
 {id:'about',label:'About Orbit',items:['orbit-version','kit-configuration']},
];
export function settingsSubOf(item?:SettingsItem):SettingsSub {return SETTINGS_SUBS.find(s=>item&&s.items.includes(item))?.id??'safes';}
export const settingsSubItem=(sub:SettingsSub):SettingsItem=>SETTINGS_SUBS.find(s=>s.id===sub)!.items[0];

const realSafe=(s:ManagedSafe)=>!/^0x0{40}$/i.test(s.safe);
function CopyButton({value}:{value:string}) {
 const [done,setDone]=useState(false);
 return <button type="button" className="v-icon-btn sm" aria-label={done?'Address copied':'Copy address'} title={done?'Copied':'Copy address'} onClick={()=>navigator.clipboard?.writeText(value).then(()=>setDone(true),()=>setDone(false))}><Icon name={done?'check':'copy'}/></button>;
}

/** Your Safes: every configured Safe, one per network. */
export function YourSafes({safes,onAddNetwork,open=[],onContinue,onOpenStep}:{safes:readonly ManagedSafe[];onAddNetwork?:()=>void;
 /** The step still open on each wallet, with the way to it. */ open?:readonly {safe:string;step:OpenSetupStep}[];onContinue?:(safe:string)=>void;onOpenStep?:(safe:string,step:'protection'|'backup')=>void}) {
 const rows=safes.filter(realSafe);
 return <Card as="section" aria-labelledby="set-safes"><CardHead id="set-safes" title="Your wallets" sub="Each one is a Safe smart wallet that you control. Your agent works inside it, within your rules." actions={onAddNetwork&&<button type="button" className="v-btn" onClick={onAddNetwork}>Add a network</button>}/>
  {rows.length?<div className="v-table-wrap"><table className="v-table"><thead><tr><th scope="col">Network</th><th scope="col">Address</th><th scope="col"><span className="v-sr">Actions</span></th></tr></thead><tbody>
   {rows.map(s=><tr key={s.name} data-safe={s.name}><td><NetworkLabel chain={s.chain}/>{s.display_name&&<div className="v-muted v-small">{s.display_name}</div>}{(()=>{const step=open.find(o=>o.safe===s.name)?.step;if(!step)return null;
     const [pill,action]=step==='setup'?['Setup not finished','Continue setting up']:step==='protection'?['Protection off','Turn on protection']:['Backup not saved','Save backup'];
     const go=step==='setup'?(onContinue&&(()=>onContinue(s.name))):(onOpenStep&&(()=>onOpenStep(s.name,step)));
     return <div className="v-small"><StatusPill status="waiting">{pill}</StatusPill>{go&&<> <button type="button" className="v-link" onClick={go}>{action}</button></>}</div>;})()}</td><td><AddressLink chain={s.chain} value={s.safe}/></td><td className="r v-nowrap"><CopyButton value={s.safe}/></td></tr>)}
  </tbody></table></div>:<p className="v-card-note v-empty">No wallet is set up yet.</p>}
 </Card>;
}

/** Your wallets: the wallets that approve changes on this Safe, and whether Orbit has them on record. */
export function YourWalletsView({value,onRefresh}:{value:SafeSettings;onRefresh:()=>void}) {
 const {owners,threshold}=value.onchain;
 const list=owners.status==='observed'?owners.value??[]:null;
 const need=threshold.status==='observed'?threshold.value:null;
 const confirmed=value.owners_record==='confirmed';
 const sub=!list||need===null?'We couldn’t read the approval keys for this wallet just now.':list.length===1?'The approval key you use to approve changes.':`The approval keys you use to approve changes. Every change needs ${need} of your ${list.length} approval keys.`;
 return <Card as="section" aria-labelledby="set-wallets" data-wallets={value.machine}><CardHead id="set-wallets" title="Your approval keys" sub={sub}/>
  {list&&<div className="v-rows">{list.map((address,i)=><div className="v-row" key={address}><div className="v-row-who"><div>{list.length===1?'Your approval key':`Approval key ${i+1}`}</div><AddressLink chain={value.chain} value={address}/></div>
   <StatusPill status={confirmed?'done':value.owners_record==='needs_confirmation'?'waiting':'neutral'}>{confirmed?'Confirmed':value.owners_record==='needs_confirmation'?'Not confirmed yet':'Not checked'}</StatusPill></div>)}</div>}
  {value.owners_record==='needs_confirmation'&&list&&need!==null&&<div className="v-card-body"><ConfirmWallets machine={value.machine} owners={list} threshold={need} onDone={onRefresh}/></div>}
 </Card>;
}
function YourWallets({scope}:{scope:SafeScope}) {
 const [value,setValue]=useState<SafeSettings|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0);
 useEffect(()=>{let alive=true;setFailed(false);getSafeSettings(scope.safe).then(v=>{if(!alive)return;if(v.machine!==scope.safe)throw new Error('changed');setValue(v);}).catch(()=>{if(alive)setFailed(true);});return()=>{alive=false;};},[scope.safe,tick]);
 if(!value)return <Card as="section" aria-labelledby="set-wallets"><CardHead id="set-wallets" title="Your approval keys"/>{failed?<div className="v-card-body"><Notice tone="error" action={<button type="button" className="v-btn" onClick={()=>setTick(t=>t+1)}>Try again</button>}>We couldn’t read your approval keys just now.</Notice></div>:<p className="v-card-note v-muted" role="status">Reading your approval keys…</p>}</Card>;
 return <YourWalletsView value={value} onRefresh={()=>setTick(t=>t+1)}/>;
}
/** The existing Safe details, mounted only when opened (it reads the network). */
function MoreAboutSafe({scope,onApiKey}:{scope:SafeScope;onApiKey:()=>void}) {
 const [open,setOpen]=useState(false);
 return <Card as="section" aria-labelledby="set-more"><CardHead id="set-more" title={`More about your ${chainName(scope.chain)} wallet`} actions={<button type="button" className="v-btn ghost" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>{open?'Hide':'Show'}</button>}/>
  {open&&<div className="v-card-body v-legacy"><SafeSettingsPanel key={scope.safe} safe={scope.safe} onApiKey={onApiKey}/></div>}
 </Card>;
}

const PROTECTION:Record<ProtectionState,{status:PillStatus;words:string}>={on:{status:'done',words:'Watching'},restart:{status:'waiting',words:'Needs a restart'},off:{status:'waiting',words:'Off'},unverified:{status:'neutral',words:'Couldn’t check'}};
/** Protection: one row per Safe, from its watchdog read. */
export function ProtectionRows({scopes,states,onOpen,setupOff=[],onTurnOn}:{scopes:readonly SafeScope[];states:Readonly<Record<string,ProtectionState|'loading'>>;onOpen:(scope:SafeScope)=>void;
 /** Wallets whose setup protection step is open (Overview says "Protection off"); Turn on goes there. */ setupOff?:readonly string[];onTurnOn?:(scope:SafeScope)=>void}) {
 return <Card as="section" aria-labelledby="set-protection"><CardHead id="set-protection" title="Protection" sub="A watchdog checks each wallet around the clock and stops your agent if losses pass your limit."/>
  <div className="v-rows">{scopes.map(s=>{const toSetup=!!onTurnOn&&setupOff.includes(s.safe);const st=toSetup?'off':states[s.safe]??'loading';return <div className="v-row" key={s.safe} data-protection={st}><span>{chainName(s.chain)} wallet</span>
   <span className="v-row-actions">{st==='loading'?<span className="v-muted" role="status">Checking…</span>:<StatusPill status={PROTECTION[st].status}>{PROTECTION[st].words}</StatusPill>}
    {st!=='loading'&&st!=='on'&&<button type="button" className={st==='off'?'v-btn primary':'v-btn'} onClick={()=>toSetup?onTurnOn!(s):onOpen(s)}>{st==='off'?'Turn on':'Open'}</button>}</span></div>;})}
  {!scopes.length&&<p className="v-card-note v-empty">No wallet is set up yet.</p>}</div>
 </Card>;
}
/** How often a row that isn't on is read again. */
export const PROTECTION_ROWS_RECHECK_MS=10_000;
export function useProtection(scopes:readonly SafeScope[],refresh=0):Record<string,ProtectionState|'loading'> {
 const key=scopes.map(s=>`${s.safe}:${s.chainId}:${s.address}`).join('|');
 const [states,setStates]=useState<Record<string,ProtectionState|'loading'>>({}),[tick,setTick]=useState(0);
 const allOn=scopes.length>0&&scopes.every(s=>states[s.safe]==='on');
 useEffect(()=>{if(!scopes.length||allOn)return;const t=setTimeout(()=>setTick(n=>n+1),PROTECTION_ROWS_RECHECK_MS);return()=>clearTimeout(t);},[key,allOn,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{let alive=true;if(tick===0&&refresh===0)setStates({});
  for(const s of scopes){const identity={safe:s.safe,expected_safe:s.address,expected_chain_id:s.chainId};
   getWatchdogSettings(identity).then(v=>{if(alive)setStates(o=>({...o,[s.safe]:protectionState(v as ControlledWatchdogSettings,identity)}));},()=>{if(alive)setStates(o=>({...o,[s.safe]:'unverified'}));});}
  return()=>{alive=false;};
 },[key,tick,refresh]); // eslint-disable-line react-hooks/exhaustive-deps
 return states;
}

/** A card that opens one existing panel; the current item's card shows its panel. */
function ItemCard({id,title,sub,open,onOpen,children}:{id:SettingsItem;title:string;sub?:string;open:boolean;onOpen:()=>void;children?:ReactNode}) {
 return <Card as="section" data-settings-item={id} aria-labelledby={`set-${id}`}><CardHead id={`set-${id}`} title={title} sub={sub} actions={!open&&<button type="button" className="v-btn" onClick={onOpen}>Open</button>}/>
  {open&&<div className="v-card-body v-legacy">{children}</div>}
 </Card>;
}

export interface SettingsPageProps {
 item?:SettingsItem;scope?:SafeScope;safes:readonly ManagedSafe[];scopes:readonly SafeScope[];
 /** The current item's existing panel (from Console). */
 panel:ReactNode;
 /** The header's setup and pending-change actions. */
 actions?:ReactNode;note?:ReactNode;
 onOpen:(item:SettingsItem,scope?:SafeScope)=>void;onAddNetwork?:()=>void;onRules:()=>void;
 /** Reopen setup for a wallet whose setup isn't finished. */ onContinueSetup?:(scope:SafeScope)=>void;
}
export function SettingsPage({item,scope,safes,scopes,panel,actions,note,onOpen,onAddNetwork,onRules,onContinueSetup}:SettingsPageProps) {
 const sub=settingsSubOf(item),current=item??settingsSubItem(sub);
 const statuses=useSetupStatuses(sub==='safes'||sub==='protection'?[...scopes]:[]);
 // A wallet whose setup protection step is open reads off here too, and its way on is that step.
 const setupOff=sub==='protection'&&statuses.value&&onContinueSetup?scopes.filter(sc=>protectionOpensSetup(statuses.value,scopes,sc)).map(sc=>sc.safe):[];
 const openSteps=sub==='safes'&&statuses.value?scopes.map((sc,i)=>({safe:sc.safe,step:openSetupStep(statuses.value![i],sc)})).filter((o):o is {safe:string;step:OpenSetupStep}=>o.step!==null):[];
 const [protectionRead,setProtectionRead]=useState(0);
 const protection=useProtection(sub==='protection'?scopes:[],protectionRead);
 const choose=<p className="v-muted" role="status">{scopes.length?'Choose a wallet above to see its settings.':'No wallet is configured yet. Finish setup to see its settings here.'}</p>;
 const panes:Record<SettingsSub,()=>ReactNode>={
  safes:()=><>
   <YourSafes safes={safes} onAddNetwork={onAddNetwork} open={openSteps} onContinue={onContinueSetup?name=>{const sc=scopes.find(x=>x.safe===name);if(sc)onContinueSetup(sc);}:undefined}
    onOpenStep={(name,step)=>{const sc=scopes.find(x=>x.safe===name);if(step==='protection'&&sc&&onContinueSetup){onContinueSetup(sc);return;}onOpen(step==='protection'?'watchdog':'recovery',sc);}}/>
   {current==='add-network'&&<div className="v-legacy">{panel}</div>}
   {scope?<section data-console-panel="settings" className="v-settings-stack"><YourWallets key={scope.safe} scope={scope}/><MoreAboutSafe key={`more:${scope.safe}`} scope={scope} onApiKey={()=>onOpen('api-key')}/></section>:choose}
  </>,
  protection:()=><>
   <ProtectionRows scopes={scopes} states={protection} onOpen={s=>onOpen('watchdog',s)} setupOff={setupOff} onTurnOn={onContinueSetup}/>
   <Card as="section" aria-labelledby="set-steps-in"><CardHead id="set-steps-in" title="When it steps in" actions={<button type="button" className="v-link" onClick={onRules}>Change in Rules</button>}/><p className="v-card-note">The losses that stop your agent are part of your agent rules. Closing positions is always allowed.</p></Card>
   {scope&&(current==='watchdog'||current==='on-chain-limits')&&<Card as="section" data-settings-item={current} aria-labelledby="set-detail"><CardHead id="set-detail" title={current==='watchdog'?`Protection on ${chainName(scope.chain)}`:`On-chain limits on ${chainName(scope.chain)}`}/><div className="v-card-body v-legacy">{current==='watchdog'&&setupOff.includes(scope.safe)&&onContinueSetup?<ProtectionOffCard key={scope.safe} identity={{safe:scope.safe,expected_safe:scope.address,expected_chain_id:scope.chainId}} network={chainName(scope.chain).replace(/ mainnet$/,'')} onSetup={()=>onContinueSetup(scope)} onChanged={()=>{statuses.retry();setProtectionRead(n=>n+1);}}/>:panel}</div></Card>}
  </>,
  recovery:()=><Card as="section" data-settings-item="recovery" aria-labelledby="set-recovery"><CardHead id="set-recovery" title="Recovery backup" sub="Lets you restore Orbit on a new computer. Keep it somewhere safe and offline."/><div className="v-card-body v-legacy">{panel}</div></Card>,
  connections:()=><>
   <ItemCard id="endpoints" title="Network connections" sub="How Orbit reads the networks. The defaults work for most people." open={current==='endpoints'} onOpen={()=>onOpen('endpoints')}>{panel}</ItemCard>
   <ItemCard id="api-key" title="Safe app key" sub="Lets Orbit send changes straight to your Safe app." open={current==='api-key'} onOpen={()=>onOpen('api-key')}>{panel}</ItemCard>
   <ItemCard id="feeds-swappers" title="Prices and swaps" sub="Where your wallet reads prices and makes swaps." open={current==='feeds-swappers'} onOpen={()=>onOpen('feeds-swappers')}>{scope?panel:choose}</ItemCard>
  </>,
  about:()=><>
   <ItemCard id="orbit-version" title="Version" open={current==='orbit-version'} onOpen={()=>onOpen('orbit-version')}>{panel}</ItemCard>
   <ItemCard id="kit-configuration" title="Orbit configuration" sub="The settings Orbit was set up with." open={current==='kit-configuration'} onOpen={()=>onOpen('kit-configuration')}>{scope?panel:choose}</ItemCard>
   <GetHelp/>
  </>,
 };
 return <div className="op-manage v-settings-page" data-settings-page data-settings-sub={sub}>
  <PageHead title="Settings" actions={actions}/>
  {note}
  <div className="v-settings">
   <nav className="v-subnav console-nav" aria-label="Settings sections">
    {SETTINGS_SUBS.map(s=><button type="button" key={s.id} aria-current={s.id===sub?'page':undefined} onClick={()=>{if(s.id!==sub)onOpen(s.items[0]);}}>{s.label}</button>)}
   </nav>
   <div className="v-settings-panes">{panes[sub]()}</div>
  </div>
 </div>;
}
