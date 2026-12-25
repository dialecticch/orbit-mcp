// The console frame: a left sidebar with the ORBIT wordmark and seven pages; a top bar with the Safe switcher, the
// agent's state with Pause or Resume (shown once, here), and a bell for what needs the owner. On a phone the sidebar
// is a drawer behind a menu button. Pages render inside it unchanged.
import {createContext,useContext,useEffect,useRef,useState,type ReactNode,type Ref} from 'react';
import {Address} from '../wizard/Address';
import type {OwnerRoute,SafeScope} from './ownerNavigation';
import type {Navigate} from './ownerNavigationHost';
import {SIDEBAR_ITEMS,scopedRoute,sidebarItemOf,sidebarRoute,type SidebarItem} from './sidebarModel';
import {ShellContext,useAgentControl,type AgentControl} from './shellContext';
import {chainName} from './ChainIcon';
import {getOnchain,setOnchain,type OnchainLine} from '../api';
import {onchainFailure,PAUSE_UNCONFIRMED} from './OnchainPause';
import {Icon,type IconName} from './ui/icons';
import {NetworkIcon} from '../blocks/tokenIcons';
import '../blocks/blocks.css';
import './shell.css';
import './ui/v15.css';
import './ui/legacy.css';

/** One configured Safe as the switcher shows it. */
/** Said instead of the address of a connected wallet Orbit can't confirm as the user's. */
export const NOT_CONFIRMED_NOTE="Orbit can’t confirm that this wallet is yours, so don’t send money to it. Setup creates a new wallet that you control.";
const NotConfirmedAddresses=createContext<readonly string[]>([]);
/** A connected wallet's own address, as a page shows it. For one Orbit can't confirm as the user's: the note, never the
 *  address. A list of what is about to be approved names its wallets exactly, and uses `Address`. */
export function WalletAddress({value,chain}:{value:string;chain?:string|number|null}) {
 return useContext(NotConfirmedAddresses).includes(value.toLowerCase())?<span className="small" role="note">{NOT_CONFIRMED_NOTE}</span>:<Address value={value} label="Wallet" chain={chain}/>;
}
export interface ShellSafe {scope:SafeScope;label:string;/** Connected, and Orbit can't confirm it is the user's: no address to copy. */notConfirmed?:boolean}
/** One thing waiting for the owner, as the bell lists it. */
export interface ShellNeed {title:string;onOpen:()=>void}
/** The switcher's entries from the list_safes rows and their resolved scopes:
 * each is labelled by its network ("Base"); only when two Safes share a
 * network is the Safe's own name (else its Orbit name) appended
 * ("Base · trading"). Two that would still read the same get the Orbit name too
 * ("Base · Savings (old-wallet)"). */
export function shellSafes(rows:readonly {name:string;display_name?:string|null;ownership_not_confirmed?:boolean}[],scopes:readonly SafeScope[]):ShellSafe[] {
 const named=scopes.map(scope=>{
  const row=rows.find(r=>r.name===scope.safe),own=row?.display_name?.trim();
  const unique=scopes.filter(s=>s.chain===scope.chain).length===1;
  return {scope,label:unique?chainName(scope.chain):`${chainName(scope.chain)} · ${own||scope.safe}`,...(row?.ownership_not_confirmed?{notConfirmed:true}:{})} as ShellSafe;
 });
 const same=(a:string,b:string)=>a.replace(/\s+/g,' ').toLowerCase()===b.replace(/\s+/g,' ').toLowerCase();
 return named.map(n=>named.some(o=>o!==n&&same(o.label,n.label))?{...n,label:`${n.label} (${n.scope.safe})`}:n);
}
/** Each wallet's name as the switcher has it, by its Orbit name. */
export const walletLabels=(rows:Parameters<typeof shellSafes>[0],scopes:readonly SafeScope[]):ReadonlyMap<string,string>=>new Map(shellSafes(rows,scopes).map(x=>[x.scope.safe,x.label]));
const ICONS:Record<SidebarItem,IconName>={home:'overview',activity:'activity',portfolio:'portfolio',packages:'packages',rules:'rules',billing:'billing',settings:'settings'};
const sameSafe=(a?:SafeScope,b?:SafeScope)=>!!a&&!!b&&a.safe===b.safe&&a.chainId===b.chainId&&a.address.toLowerCase()===b.address.toLowerCase();

/** The sidebar: wordmark and the seven pages, with the waiting count on Overview. Exported for tests. */
export function Sidebar({current,onNavigate,onClose,waiting=0,closeRef}:{
 current:SidebarItem;onNavigate:(item:SidebarItem)=>void;onClose:()=>void;
 /** Things waiting for the owner; shown on Overview, where Needs you lives. */
 waiting?:number;closeRef?:Ref<HTMLButtonElement>;
}) {
 return <aside className="v-side" aria-label="Orbit">
  <div className="v-side-head">
   {/* The Dialectic face is reserved for this literal ORBIT title. */}
   <button type="button" className="v-brand" onClick={()=>onNavigate('home')} aria-label="Orbit, go to Overview">ORBIT</button>
   <button ref={closeRef} type="button" className="v-icon-btn v-side-close" onClick={onClose} aria-label="Close the menu"><Icon name="close"/></button>
  </div>
  <nav data-console-nav className="v-nav op-side-nav" aria-label="Owner workspace"><ul>
   {SIDEBAR_ITEMS.map(item=>{
    const here=item.id===current,badge=item.id==='home'&&waiting>0;
    return <li key={item.id}><button type="button" data-sidebar-item={item.id} aria-current={here?'page':undefined} onClick={()=>onNavigate(item.id)}>
     <Icon name={ICONS[item.id]}/><span>{item.label}</span>
     {badge&&<span className="v-count" aria-label={`${waiting} waiting for you`}>{waiting}</span>}
    </button></li>;
   })}
  </ul></nav>
 </aside>;
}

type Menu='safes'|'needs'|null;
/** The Safe switcher: All Safes, then each configured Safe. Exported for tests. */
export function SafeSwitcher({safes,current,open,onToggle,onSelect,onManage}:{safes:readonly ShellSafe[];current?:SafeScope;open:boolean;onToggle:()=>void;onSelect:(scope?:SafeScope)=>void;onManage?:()=>void}) {
 const chosen=safes.find(s=>sameSafe(s.scope,current));
 return <div className="v-switcher" data-switcher="safes">
  <button type="button" className="v-switch-btn" aria-expanded={open} aria-controls="v-safe-menu" onClick={onToggle}>
   <span className="v-sr">Showing </span>{chosen?<NetworkIcon chain={chosen.scope.chainId}/>:<Icon name="layers" className="v-icon v-all"/>}<span className="v-switch-text">{chosen?chosen.label:'All chains'}</span><Icon name="chev"/>
  </button>
  {open&&<div className="v-menu" id="v-safe-menu" role="group" aria-label="Choose a wallet">
   <ul>
    <li><button type="button" data-safe-option="all" aria-current={!chosen?'true':undefined} onClick={()=>onSelect(undefined)}><Icon name="layers" className="v-icon v-all"/><span>All chains</span></button></li>
   </ul><hr/><ul>
    {safes.map(s=><li key={`${s.scope.safe}:${s.scope.chainId}`}><button type="button" data-safe-option={s.scope.safe} aria-current={chosen===s?'true':undefined} onClick={()=>onSelect(s.scope)}>
     <NetworkIcon chain={s.scope.chainId}/><span>{s.label}</span>
    </button></li>)}
   </ul>
   {onManage&&<><hr/><ul><li><button type="button" onClick={onManage}>Manage your wallets</button></li></ul></>}
  </div>}
 </div>;
}

/** The bell and its short list. Without a list, the count opens Overview. Exported for tests. */
export function NeedsBell({needs,waiting,note=null,open,onToggle,onOverview}:{needs?:readonly ShellNeed[];waiting:number;
 /** Why an empty list isn't "nothing", or that there may be more. */note?:string|null;open:boolean;onToggle:()=>void;onOverview:()=>void}) {
 const count=needs?needs.length:waiting;
 const items:ShellNeed[]=needs?[...needs]:waiting>0?[{title:waiting===1?'One thing is waiting for you':`${waiting} things are waiting for you`,onOpen:onOverview}]:[];
 return <div className="v-switcher" data-switcher="needs">
  <button type="button" className="v-icon-btn bell" aria-expanded={open} aria-controls="v-needs-menu" aria-label={count?`Needs you, ${count}${note?`. ${note}`:''}`:note?`Needs you. ${note}`:'Needs you, nothing waiting'} title="Needs you" onClick={onToggle}>
   <Icon name="bell"/>{count>0&&<span className="v-dot" aria-hidden="true">{count}</span>}
  </button>
  {open&&<div className="v-menu right" id="v-needs-menu" role="group" aria-label="Needs you">
   <p className="v-menu-title">{items.length?'Needs you':note??'Nothing needs you'}</p>
   {!!items.length&&<ul>{items.map((n,i)=><li key={i}><button type="button" data-need-option={i} onClick={n.onOpen}><span className="v-status alert" aria-hidden="true"><i/></span>{n.title}</button></li>)}</ul>}
   {!!items.length&&note&&<p className="v-menu-title" data-needs-note>{note}</p>}
  </div>}
 </div>;
}

/** The agent's state and its one control. Nothing shows while the state is unknown. */
export function AgentStatus({agent,settingUp=false,protectionOff=false}:{agent:AgentControl;/** A wallet's setup is open, so the badge says so. */settingUp?:boolean;
 /** Protection is off where the owner is looking: "running" alone would read as all clear. */protectionOff?:boolean}) {
 if(agent.state!=='running'&&agent.state!=='paused')return null;
 const paused=agent.state==='paused';
 return <>
  <span className={paused?'v-status paused':'v-status'} data-agent-state={agent.state}><i aria-hidden="true"/><span className="v-status-text">{paused?'Agent paused':settingUp?'Setting up':protectionOff?'Agent running without protection':'Agent running'}</span></span>
  {paused
   ?<button type="button" className="v-btn" disabled={agent.busy} onClick={agent.resume}>Resume</button>
   :<button type="button" className="v-btn" disabled={agent.busy} onClick={agent.requestPause}>Pause</button>}
 </>;
}

/** What an on-chain pause also stops. Shown wherever a wallet is, or is about to be, paused on-chain. */
export const ONCHAIN_STOPS='While it’s paused on-chain, your agent can’t close positions or pay back loans either. You can still do that yourself in your Safe app. Stop-losses already placed on Hyperliquid stay active.';

/** The on-chain part the owner ticked: sent once when this opens, then what happened on each network. */
export function OnchainStep({onDone,run=()=>setOnchain('pause')}:{onDone:()=>void;run?:()=>Promise<{networks:OnchainLine[]}>}) {
 const [busy,setBusy]=useState(true),[lines,setLines]=useState<OnchainLine[]|null>(null),[failed,setFailed]=useState<string|null>(null);
 const sent=useRef(false);
 const press=useRef(0);
 // No answer: the networks are read once more, and the button stays pressable all the while. A later press wins over that read.
 const go=()=>{const n=++press.current;setBusy(true);setFailed(null);Promise.resolve().then(run).then(r=>setLines(r.networks),e=>{
  const f=onchainFailure(e);setFailed(f);if(f!==PAUSE_UNCONFIRMED)return;
  Promise.resolve().then(getOnchain).then(r=>{if(press.current!==n)return;setLines(r.networks);if(r.networks.length&&r.networks.every(l=>l.state==='paused'))setFailed(null);}).catch(()=>{/* the words and the button stay */});
 }).finally(()=>setBusy(false));};
 useEffect(()=>{if(!sent.current){sent.current=true;go();}},[]); // eslint-disable-line react-hooks/exhaustive-deps
 return <>
  <h2 id="op-pause-title">Your agent is paused.</h2>
  <div role="status">
   {busy&&<p>Pausing on-chain…</p>}
   {lines&&<ul className="op-onchain-lines">{lines.map(l=><li key={l.safe} data-onchain={l.state}>{l.sentence}</li>)}{!lines.length&&<li>No network to pause on-chain.</li>}</ul>}
  </div>
  {!!lines?.length&&<p>{ONCHAIN_STOPS}</p>}
  {failed&&<p role="alert" className="op-error-line">{failed}</p>}
  <div className="v-dialog-actions">
   {failed&&<button type="button" className="v-btn primary lg" disabled={busy} onClick={go}>Try again</button>}
   <button type="button" className={failed?'v-btn lg':'v-btn primary lg'} disabled={busy} onClick={onDone}>Done</button>
  </div>
 </>;
}

/** Asked before pausing; resuming needs no confirmation. One tick also pauses on-chain, and the same window then says
 * what happened on each network. */
export function PauseDialog({busy,error,onConfirm,onCancel,pausedNow=false}:{busy:boolean;error:string|null;onConfirm:(onchain:boolean)=>void;onCancel:()=>void;/** The agent is paused and the on-chain part was ticked. */pausedNow?:boolean}) {
 const [onchain,setOnchainToo]=useState(false);
 return <div className="op-dialog-scrim v-dialog-scrim"><section className="v-dialog" role="alertdialog" aria-modal="true" aria-labelledby="op-pause-title" data-dialog="pause" data-step={pausedNow?'onchain':'confirm'}>
  {pausedNow?<OnchainStep onDone={onCancel}/>:<>
  <h2 id="op-pause-title">Pause your agent?</h2>
  <p>Pause stops your agent from opening positions and from changing orders or leverage on Hyperliquid. It can still close positions.</p>
  <p>Your agent could undo this pause if it can run commands on its computer. To stop it for good, take away its access in the Safe app.</p>
  <label className="v-check"><input type="checkbox" checked={onchain} disabled={busy} onChange={e=>setOnchainToo(e.target.checked)}/><span>Also pause on-chain<small>Where Orbit can’t send the pause itself, you approve it in your Safe app.</small></span></label>
  <div role="status">{onchain&&<p className="v-dialog-note">{ONCHAIN_STOPS}</p>}</div>
  {error&&<p role="alert" className="op-error-line">{error}</p>}
  <div className="v-dialog-actions">
   <button type="button" autoFocus className="v-btn primary lg" disabled={busy} onClick={()=>onConfirm(onchain)}>{busy?'Pausing…':'Pause agent'}</button>
   <button type="button" className="v-btn lg" disabled={busy} onClick={onCancel}>Keep running</button>
  </div></>}
 </section></div>;
}

/** Copies the full address of the one wallet shown; the address itself is on Settings. */
function CopyAddress({address,label}:{address:string;label:string}) {
 const [said,setSaid]=useState('');
 useEffect(()=>{setSaid('');},[address]);
 const copy=()=>{Promise.resolve().then(()=>navigator.clipboard.writeText(address)).then(()=>setSaid('Address copied'),()=>setSaid('Copy failed.'));};
 return <><button type="button" className="v-icon-btn" aria-label={`Copy address: ${label}`} title={said||'Copy address'} onClick={copy}><Icon name={said==='Address copied'?'check':'copy'}/></button><span className="v-sr" role="status">{said}</span></>;
}

export function OwnerShell({route,navigate,waiting=0,plan=null,defaultScope,safes=[],needs,needsNote,changesChip,children,settingUp=false,protectionOff=false,agentHidden=false}:{route:OwnerRoute;navigate:Navigate;waiting?:number;
 /** A screen that can't vouch for the agent's state shows no badge. */ agentHidden?:boolean;
 /** A wallet's setup is open; the badge reads Setting up. */ settingUp?:boolean;
 /** Protection is off in the current view; the badge says the agent runs without it. */ protectionOff?:boolean;
 /** The plan line; pages read it from ShellContext. */
 plan?:string|null;
 /** The Safe Rules, Billing and Settings open on when none is chosen yet (the Base Safe, where plans are paid). */
 defaultScope?:SafeScope;
 /** Configured Safes for the switcher (see shellSafes). Empty hides the switcher. */
 safes?:readonly ShellSafe[];
 /** What the bell lists. Without it the bell shows `waiting` and opens Overview. */
 needs?:readonly ShellNeed[];
 /** What the bell adds to its list (homeModel's reading of it). */
 needsNote?:string|null;
 /** A slot before the agent's state, for the changes-to-approve chip. */
 changesChip?:ReactNode;
 children:ReactNode}) {
 const [drawer,setDrawer]=useState(false),[menu,setMenu]=useState<Menu>(null);
 const {control,confirming,pausedNow,confirm,cancel}=useAgentControl();
 const current=sidebarItemOf(route);
 const top=useRef<HTMLElement>(null),menuButton=useRef<HTMLButtonElement>(null),closeButton=useRef<HTMLButtonElement>(null);
 const count=needs?needs.length:waiting;
 const shown=safes.find(s=>sameSafe(s.scope,route.scope));
 // Escape closes the open list first, then the phone drawer.
 useEffect(()=>{
  if((!drawer&&!menu)||typeof window==='undefined')return;
  const onKey=(e:KeyboardEvent)=>{
   if(e.key!=='Escape')return;
   if(menu){
    const trigger=top.current?.querySelector<HTMLElement>(`[data-switcher="${menu}"] > button`);
    setMenu(null);trigger?.focus?.();
   } else {setDrawer(false);menuButton.current?.focus?.();}
  };
  window.addEventListener('keydown',onKey);return()=>window.removeEventListener('keydown',onKey);
 },[drawer,menu]);
 // A click outside the open list closes it.
 useEffect(()=>{
  if(!menu||typeof document==='undefined')return;
  const onDown=(e:MouseEvent)=>{const box=top.current?.querySelector(`[data-switcher="${menu}"]`);if(box&&!box.contains(e.target as Node))setMenu(null);};
  document.addEventListener('mousedown',onDown);return()=>document.removeEventListener('mousedown',onDown);
 },[menu]);
 useEffect(()=>{if(drawer)closeButton.current?.focus?.();},[drawer]);
 const go=(item:SidebarItem)=>{setDrawer(false);setMenu(null);navigate(sidebarRoute(item,route.scope??(item==='rules'||item==='billing'||item==='settings'?defaultScope:undefined)));};
 const toggle=(which:Exclude<Menu,null>)=>setMenu(m=>m===which?null:which);
 const selectSafe=(scope?:SafeScope)=>{setMenu(null);if(scope?!sameSafe(scope,route.scope):!!route.scope)navigate(scopedRoute(route,scope));};
 const closeDrawer=()=>{setDrawer(false);menuButton.current?.focus?.();};
 return <NotConfirmedAddresses.Provider value={safes.filter(s=>s.notConfirmed).map(s=>s.scope.address.toLowerCase())}><ShellContext.Provider value={{agent:control,plan}}>
  <div className="owner-portfolio op-app v15 v-shell" data-drawer={drawer?'open':'closed'}>
   <a className="v-skip" href="#page" onClick={e=>{e.preventDefault();document.getElementById('page')?.focus();}}>Skip to the page</a>
   <Sidebar current={current} onNavigate={go} onClose={closeDrawer} waiting={count} closeRef={closeButton}/>
   <div className="v-side-scrim" onClick={closeDrawer} aria-hidden="true"/>
   <div className="v-main op-content">
    <header ref={top} className="v-top">
     <button ref={menuButton} type="button" className="v-icon-btn v-menu-btn" onClick={()=>setDrawer(true)} aria-label="Open the menu" aria-expanded={drawer}><Icon name="menu"/></button>
     {safes.length>0&&<SafeSwitcher safes={safes} current={route.scope} open={menu==='safes'} onToggle={()=>toggle('safes')} onSelect={selectSafe}
      onManage={()=>{setMenu(null);navigate({page:'settings',group:'safe',item:'owners-networks',...(route.scope?{scope:route.scope}:{})});}}/>}
     {shown&&!shown.notConfirmed&&<CopyAddress address={shown.scope.address} label={shown.label}/>}
     <div className="v-spacer"/>
     {changesChip}
     {!agentHidden&&<AgentStatus agent={control} settingUp={settingUp} protectionOff={protectionOff}/>}
     <NeedsBell needs={needs} waiting={waiting} note={needsNote} open={menu==='needs'} onToggle={()=>toggle('needs')} onOverview={()=>{setMenu(null);go('home');}}/>
    </header>
    <main className="v-content" id="page" tabIndex={-1}>{(shown?shown.notConfirmed:safes.length>0&&safes.every(s=>s.notConfirmed))&&<p className="v-warnp" role="note" data-wallet-not-confirmed>{NOT_CONFIRMED_NOTE}</p>}{children}</main>
   </div>
   {confirming&&<PauseDialog busy={control.busy} error={control.error} onConfirm={confirm} onCancel={cancel} pausedNow={pausedNow}/>}
  </div>
 </ShellContext.Provider></NotConfirmedAddresses.Provider>;
}
