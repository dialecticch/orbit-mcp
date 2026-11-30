import {openSetupStep} from './setupDone';
// Console Overview: a plain lead sentence, what needs the owner, the portfolio with two donuts, recent activity
// and the top holdings. The page reads; it changes nothing except through the Needs-you actions.
import {useCallback,useState,type ReactNode} from 'react';
import type {AgentRunState,HomeSummary,NeedItem,OnboardingStatus,TimelineEntry} from '../api';
import type {SafeScope} from './ownerNavigation';
import type {SidebarItem} from './sidebarModel';
import type {AgentControl} from './shellContext';
import {useShell} from './shellContext';
import {useDayHistories,useHomeSummary,useSetupStatuses,type Read,type SetupStatuses} from './homeReads';
import {agentWord,pageNeeds,protectionNeeds,protectionWord,type NeedsYouAction,type NeedsYouItem,type ProtectionWord} from './homeModel';
import {NeedsYouCard} from './NeedsYouCard';
import {OnchainSection,useOnchainPause} from './OnchainPause';
import {NetworkCheckSection,useNetworkCheck} from './NetworkCheck';
import {TransfersSection} from './TransfersCard';
import {missingSentence,withoutText,portfolioSummary,scopeDoc,sinceYesterday,signedMoney,topHoldingRows,shareOf,wholeMoney,dollars,entriesFor,type PortfolioSummary} from './overviewModel';
import {money,type GlobalPortfolioSnapshot} from './portfolioModel';
import {completedSetupFor,setupUnread,orbitFinishingChange} from './setupDone';
import {HomeSetup} from './HomeSetup';
import {useFundingPlanRunner} from '../wizard/FundingPlanCard';
import {Card,CardHead,Donut,LetterMark,type DonutPart} from './ui';
import {ActivityDrawer,ActivityPill,type SafeNames} from './ActivityParts';
import {clock,dayLabel} from './timelineModel';
import './ui/pages-overview.css';

/** The agent's card body, also used on the Agent page. */
export function AgentStateLine({agent}:{agent:AgentControl}) {
 const word=agentWord(agent.state);
 if(agent.state===null)return <span className="op-card-sub">Checking…</span>;
 if(!word)return <span className="op-card-sub">We couldn’t check your agent just now.</span>;
 return <span className={`op-card-state op-state-${agent.state}`}><span className="op-state-dot" aria-hidden="true"/>{word}</span>;
}

/** The big Pause (or Resume) on the Agent page. Overview leaves it to the top bar. */
export function PauseControl({agent}:{agent:AgentControl}) {
 if(agent.state==='running')return <button type="button" className="op-card op-pause" disabled={agent.busy} onClick={agent.requestPause} data-pause="pause"><span aria-hidden="true">❙❙</span> Pause agent</button>;
 if(agent.state==='paused')return <button type="button" className="op-card op-resume" disabled={agent.busy} onClick={agent.resume} data-pause="resume">{agent.busy?'Resuming…':'Resume agent'}</button>;
 return null;
}

/**
 * The lead sentence: the first part says the state, the second what follows from it. `needs` is null until Orbit
 * has said what needs the owner: never "Nothing needs you" before it has been checked.
 */
/** The words for a setup Orbit can't read right now. */
export const SETUP_UNREAD='Orbit can’t check your setup right now.';
export function leadSentence({agent,needs,failed,notSetUp=false,setupUnfinished=false,setupUnread=false}:{agent:AgentRunState|null;needs:number|null;failed:boolean;notSetUp?:boolean;
 /** The setup card shows; the lead never says nothing needs the owner above it. */setupUnfinished?:boolean;
 /** A setup Orbit can't read right now is "can't check", never "Nothing needs you". */setupUnread?:boolean}):[string,string] {
 const waiting=needs===null?'':needs===0?(setupUnread?SETUP_UNREAD:'Nothing needs you.'):needs===1?'One thing needs you.':`${needs} things need you.`;
 if(notSetUp)return ['Let’s finish setting up your agent.','A few steps, then it can start.'];
 if(setupUnfinished)return ['Let’s finish setting up your agent.','The next step is below.'];
 if(failed)return ['Orbit couldn’t read your wallets just now.','Your agent keeps to your rules either way.'];
 if(agent==='paused')return ['Your agent is paused.',needs?waiting:'It won’t open or add to positions until you resume it.'];
 if(agent==='running')return ['Your agent is running.',waiting];
 if(agent===null)return ['Checking your agent…',needs?waiting:''];
 return ['Orbit couldn’t check your agent just now.',needs?waiting:'Try again in a moment.'];
}

export interface HomeViewProps {
 /** The portfolio for the chosen scope; `value` is null until it is read. */
 portfolio:{value:PortfolioSummary|null;failed:boolean;retry:()=>void};
 /** "+$X since yesterday"; null hides it (history couldn't be read). */
 since?:bigint|null;
 activity:{entries:TimelineEntry[]|null;failed:boolean;retry:()=>void};
 /** `server` is null until the summary answers. */
 needs:{server:NeedItem[]|null;page:NeedsYouItem[];failed:boolean};
 agent:AgentControl;
 protection:ProtectionWord;
 /** The protection pill opens protection; when it is off, that is the same action as its Needs-you item. */
 onProtection?:()=>void;
 /** How many Safes protection covers, for "Protection on, 3 Safes". */
 safeCount?:number;
 /** One Safe chosen: only the By type donut. */
 oneSafe?:boolean;
 onNeed:(action:NeedsYouAction)=>void;
 onOpen:(item:SidebarItem)=>void;
 /** Something was decided; read again. */
 onChanged:()=>void;
 /** The on-chain pause card, shown under Needs you while a network is paused on-chain. */
 onchain?:ReactNode;
 networkCheck?:ReactNode;
 transfers?:ReactNode;
 /** The setup steps, shown first while setup is unfinished. */
 setup?:ReactNode;
 /** The setup card shows nothing just now, so the lead must not point below. */
 setupEmpty?:boolean;
 /** A setup status that could not be read; Overview says so quietly and asks nothing. */ setupUnread?:boolean;
 /** An executed change Orbit is finishing; `stalled` after a bounded wait. Not setup, not Needs you. */ finishing?:{stalled:boolean;onCheck:()=>void}|null;
 /** No Safe yet: there is no agent to run or pause, and no protection. */
 notSetUp?:boolean;
 names?:SafeNames;
}

function Trouble({what,onRetry}:{what:string;onRetry:()=>void}) {
 return <div className="v-fail" role="status"><span>{`Couldn’t load ${what} just now.`}</span><button type="button" className="v-link" onClick={onRetry}>Try again</button></div>;
}
const parts=(list:{key:string;label:string;color:string;value:bigint}[]):DonutPart[]=>list.map(p=>({key:p.key,label:p.label,color:p.color,value:dollars(p.value)}));
const legendMoney=(n:number)=>`${n<0?'−':''}$${Math.round(Math.abs(n)).toLocaleString('en-US')}`;
const EMPTY:PortfolioSummary={total:null,approximate:false,unpriced:0,own:null,owe:null,byType:[],byNetwork:[],groups:[],moving:{count:0,value:null},unreadable:false,missing:[]};

function PortfolioCard({portfolio,since,protection,onProtection,safeCount=0,oneSafe,notSetUp,onOpen}:Pick<HomeViewProps,'portfolio'|'since'|'protection'|'onProtection'|'safeCount'|'oneSafe'|'notSetUp'|'onOpen'>) {
 const s=portfolio.value;
 const failed=portfolio.failed&&!s;
 const pill=notSetUp||failed?null:protection==='off'
  ?<button type="button" className="v-prot off" onClick={onProtection} data-protection="off"><i aria-hidden="true"/>Protection off</button>
  :protection==='on'?<button type="button" className="v-prot" onClick={onProtection} data-protection="on" title="A watchdog checks your wallets for sudden losses"><i aria-hidden="true"/>{oneSafe||safeCount<2?'Protection on':`Protection on, ${safeCount} wallets`}</button>:null;
 return <Card as="section" className="v-span-3 v-pf" aria-labelledby="v-pf-title" data-home-section="portfolio">
  <div className="v-card-head v-pf-head">
   <div>
    <h2 id="v-pf-title" className="v-pf-label">Portfolio value</h2>
    {s&&s.total!==null&&<div className="v-pf-total v-num">{s.approximate||s.missing.length?'≈ ':''}{money(s.total,'USD')}{s.missing.length>0&&<span className="v-pf-without">{withoutText(s.missing)}</span>}
     {since!=null&&<span className="v-pf-delta" tabIndex={0} title="Change in total value since this time yesterday. Deposits, withdrawals and moves between networks count too, so this isn’t profit." data-since>{signedMoney(since)} since yesterday<span className="v-sr">. Deposits, withdrawals and moves between networks count too, so this isn’t profit.</span></span>}
    </div>}
    {s&&s.moving.count>0&&<p className="v-pf-note" data-moving>{s.moving.value!==null&&s.moving.value>0n?`Plus ${wholeMoney(s.moving.value)} moving between networks`:'Plus a move between networks on its way'}</p>}
    {s?.approximate&&!s.missing.length&&<p className="v-pf-note">Some holdings couldn’t be priced, so this is what could be.</p>}
    {s?.missing.map(m=><p key={m.label} className="v-pf-note" data-missing>{missingSentence(m)}</p>)}
   </div>
   <div className="v-pf-side">{pill}<button type="button" className="v-link" onClick={()=>onOpen('portfolio')}>View portfolio</button></div>
  </div>
  {failed?<Trouble what="your balances" onRetry={portfolio.retry}/>
   :!s?<p className="v-empty" role="status">Reading your balances…</p>
   :!s.byType.length?<p className="v-empty">{notSetUp?'Your balances show here once your wallet is set up.':'Nothing here yet. When you add money to your wallet, it shows here.'}</p>
   :<div className={oneSafe||!s.byNetwork.length?'v-donuts one':'v-donuts'}>
    <Donut id="type" title="By type" parts={parts(s.byType)} format={legendMoney}/>
    {!oneSafe&&s.byNetwork.length>0&&<Donut id="net" title="By network" parts={parts(s.byNetwork)} format={legendMoney}/>}
   </div>}
 </Card>;
}

function RecentActivity({activity,names,onOpen}:Pick<HomeViewProps,'activity'|'names'|'onOpen'>) {
 const [open,setOpen]=useState<TimelineEntry|null>(null);
 const rows=activity.entries?.slice(0,5)??null;
 const when=(t:number)=>{const d=dayLabel(t,Date.now());return d==='Today'?clock(t):`${d}, ${clock(t)}`;};
 return <Card as="section" className="v-span-2" aria-labelledby="v-recent-title" data-home-section="activity">
  <CardHead id="v-recent-title" title="Recent activity" actions={<button type="button" className="v-link" onClick={()=>onOpen('activity')}>View all</button>}/>
  {activity.failed&&!rows?<Trouble what="your activity" onRetry={activity.retry}/>
   :!rows?<p className="v-empty" role="status">Reading your activity…</p>
   :!rows.length?<p className="v-empty">Nothing has happened yet.</p>
   :<ul className="v-lines">{rows.map(e=><li key={e.id}><button type="button" className="v-line" onClick={()=>setOpen(e)} data-line={e.id}>
    <span className="v-line-main"><span className="v-line-title">{e.title}</span><span className="v-line-sub">{when(e.time)}</span></span>
    <ActivityPill entry={e}/>
   </button></li>)}</ul>}
  {open&&<ActivityDrawer entry={open} names={names} onClose={()=>setOpen(null)} onReview={()=>{setOpen(null);document.getElementById('v-needs-title')?.scrollIntoView?.({behavior:'smooth'});}}/>}
 </Card>;
}

function TopHoldings({portfolio}:Pick<HomeViewProps,'portfolio'>) {
 const s=portfolio.value,rows=s?topHoldingRows(s):null;
 return <Card as="section" aria-labelledby="v-top-title" data-home-section="holdings">
  <CardHead id="v-top-title" title="Top holdings"/>
  {portfolio.failed&&!s?<Trouble what="your holdings" onRetry={portfolio.retry}/>
   :!rows?<p className="v-empty" role="status">Reading your holdings…</p>
   :!rows.length?<p className="v-empty">Nothing held yet.</p>
   :<ul className="v-lines">{rows.map(h=><li key={h.id} className="v-line static" data-holding={h.id}>
    <span className="v-asset"><LetterMark text={h.name}/><span className="v-line-main"><span className="v-line-title">{h.name}</span><span className="v-line-sub">{h.network}</span></span></span>
    <span className="v-line-end v-num">{h.estimate?'≈ ':''}{wholeMoney(h.value!)}<span className="v-line-sub">{shareOf(h.value,s!.total,0)}</span></span>
   </li>)}</ul>}
 </Card>;
}

export function HomeView(props:HomeViewProps) {
 const {needs,agent,onNeed,onChanged,setup,notSetUp=false,portfolio}=props;
 const count=(needs.server?.length??0)+needs.page.length;
 const failed=portfolio.failed&&!portfolio.value&&needs.server===null&&needs.failed;
 const [lead,rest]=leadSentence({agent:agent.state,needs:needs.server===null?null:count,failed,notSetUp,setupUnfinished:!!setup&&!props.setupEmpty,setupUnread:!!props.setupUnread});
 const unreadInLead=rest===SETUP_UNREAD;
 return <div className="v-overview" data-page="home">
  <h1 className="v-lead">{lead}{rest&&<> <span>{rest}</span></>}</h1>
  {failed&&<div className="v-lead-retry"><button type="button" className="v-btn" onClick={onChanged}>Try again</button></div>}
  {agent.error&&<p className="v-need-error" role="alert">{agent.error}</p>}
  {/* With the setup card below, the owner's way on is there; "It keeps trying" only when nothing is asked of them. */}
  {props.setupUnread&&(setup&&!props.setupEmpty
   ?<p className="v-muted v-small" role="status">{SETUP_UNREAD}</p>
   :<p className="v-muted v-small" role="status">{unreadInLead?'It keeps trying.':`${SETUP_UNREAD} It keeps trying.`}</p>)}
  {props.finishing&&(props.finishing.stalled
   ?<p className="v-muted v-small" role="status">Orbit is still finishing this; check back later. <button type="button" className="v-link" onClick={props.finishing.onCheck}>Check again</button></p>
   :<p className="v-muted v-small" role="status">Finishing your change. There’s nothing for you to do.</p>)}
  {setup}
  <div className="v-ov-grid">
   {/* When every read failed, the lead sentence says so (with Try again); no empty red card. */}
   {(count>0||(!failed&&needs.server===null&&needs.failed))&&<NeedsYouCard server={needs.server??[]} page={needs.page} failed={!failed&&needs.server===null&&needs.failed} onPage={onNeed} onChanged={onChanged}/>}
   {props.onchain}
   {props.networkCheck}
   {props.transfers}
   <PortfolioCard {...props}/>
   <RecentActivity {...props}/>
   <TopHoldings portfolio={portfolio}/>
  </div>
 </div>;
}

/** Overview's reads, lifted so the shell's bell and the page share one Needs-you list. */
export interface OverviewReads {summary:Read<HomeSummary>;statuses:Read<(OnboardingStatus|null)[]>}
export function useOverviewReads(scopes:SafeScope[],noSafes:boolean):OverviewReads {
 return {summary:useHomeSummary(!noSafes),statuses:useSetupStatuses(scopes)};
}
/** The Needs-you items only the page can see (setup, a permissions update,
 * protection), and the Safe still being set up. While setup is unfinished,
 * Overview leads with the setup steps, so "finish setup" is not listed twice. */
export function overviewPageNeeds(scopes:SafeScope[],statuses:(OnboardingStatus|null)[]|null,noSafes:boolean,onboardingChain:string|null=null,
 /** The bell keeps the setup item that Overview's own card replaces. */ keepSetup=false):{items:NeedsYouItem[];setupScope:SafeScope|undefined;setupChain:string|null;rows:(OnboardingStatus|null)[]} {
 const rows:(OnboardingStatus|null)[]=statuses??scopes.map(()=>null);
 const done=scopes.map((s,i)=>completedSetupFor(rows[i],s));
 // Only a setup step still open makes the setup card (protection and the backup are their own items).
 const setupScope=scopes.find((s,i)=>rows[i]&&!done[i]&&!protectionNeeds([s],[rows[i]]).length&&openSetupStep(rows[i],s)!=='backup');
 const setupChain=noSafes?onboardingChain:setupScope?.chain??null;
 const items=pageNeeds({scopes,statuses:rows,setupDone:done,noSafes}).filter(i=>keepSetup||!(setupChain&&(i.id==='setup'||i.id.startsWith('setup:'))));
 return {items,setupScope,setupChain,rows};
}

/** Overview wired to its reads: one server summary (no fresh chain read),
 * each Safe's setup status, and a day of value history for "since yesterday". */
export function HomePage({scopes,scope,onNeed,onOpen,noSafes,onboardingChain=null,setupScreen,reads,names,planNeeds=[]}:{scopes:SafeScope[];
 /** A due plan (from the shell's billing read), listed with the page's own items. */
 planNeeds?:NeedsYouItem[];
 /** The Safe chosen in the switcher; none = All Safes. */
 scope?:SafeScope;
 onNeed:(action:NeedsYouAction)=>void;onOpen:(item:SidebarItem)=>void;noSafes:boolean;
 /** The network setup runs on when there is no Safe yet. */
 onboardingChain?:string|null;
 /** The live setup engine, shown inside Home for steps 1 and 3. */
 setupScreen?:(scope:SafeScope|null,chain:string)=>ReactNode;
 /** The console's own reads (shared with the bell); read here when absent. */
 reads?:OverviewReads;
 names?:SafeNames}) {
 const {agent}=useShell();
 // An approved spending plan is carried out while Home is open.
 useFundingPlanRunner(true);
 const own=useOverviewReads(reads?[]:scopes,noSafes||!!reads);
 const summary=reads?.summary??own.summary,statuses=reads?.statuses??own.statuses;
 const inScope=scope?[scope]:scopes;
 const history=useDayHistories(noSafes?[]:inScope);
 // While setup is unfinished, Overview leads with the three setup steps.
 const {items:page,setupScope,setupChain,rows}=overviewPageNeeds(scopes,statuses.value,noSafes,onboardingChain);
 const s=summary.value,doc=(s?.portfolio??null) as GlobalPortfolioSnapshot|null;
 const docOk=!!doc&&Array.isArray(doc.safes)&&!!doc.global;
 const value=docOk?portfolioSummary(scopeDoc(doc,scope),names?.rows):noSafes?EMPTY:null;
 const at=(sc:SafeScope)=>rows[scopes.findIndex(x=>x.safe===sc.safe)]??null;
 const covered=scope?[scope]:scopes;
 const offAt=covered.find(sc=>{const p=at(sc)?.protection;return !!p&&p.ready!==true;});
 // Every network, whatever Safe is chosen: the lift covers every paused network.
 const onchain=useOnchainPause(agent.state,summary.retry);
 const network=useNetworkCheck(agent.state,summary.retry);
 // The setup card can render nothing (its steps are all done while Orbit finishes); the lead follows it.
 const [setupEmpty,setSetupEmpty]=useState(false);
 const onSetupEmpty=useCallback((empty:boolean)=>setSetupEmpty(empty),[]);
 return <HomeView
  onchain={<OnchainSection {...onchain} pageFailed={summary.failed&&!s&&!noSafes}/>}
  networkCheck={<NetworkCheckSection pauses={network.pauses} checks={network.checks} onCheck={network.onCheck} onConnections={()=>onNeed({kind:'open',to:'connections'})}/>}
  transfers={<TransfersSection transfers={network.transfers}/>}
  setup={setupChain?<HomeSetup chain={setupChain} scope={setupScope??null} screen={setupScreen?.(setupScope??null,setupChain)??null} onEmpty={onSetupEmpty} onContinue={()=>onNeed({kind:'setup',...(setupScope?{scope:setupScope}:{})})}/>:null}
  setupEmpty={setupEmpty}
  setupUnread={covered.some(sc=>setupUnread(at(sc)))}
  finishing={covered.some(sc=>orbitFinishingChange(at(sc)))?{stalled:(statuses as Partial<SetupStatuses>).stalled===true,onCheck:()=>(statuses as Partial<SetupStatuses>).checkAgain?.()}:null}
  portfolio={{value,failed:summary.failed||(!!s&&!docOk),retry:summary.retry}}
  since={history.value?sinceYesterday(history.value):null}
  activity={{entries:s?entriesFor(s.activity,scope):noSafes?[]:null,failed:summary.failed,retry:summary.retry}}
  needs={{server:noSafes?[]:s?(s.needs_you??[]):null,page:noSafes?page:[...planNeeds,...page],failed:summary.failed||(!!s&&s.needs_you===null)}}
  agent={agent} protection={statuses.value?protectionWord(covered.map(at)):null}
  onProtection={()=>{const target=offAt??scope??scopes[0];onNeed({kind:'open',to:'protection',...(target?{scope:target}:{})});}}
  safeCount={covered.length} oneSafe={!!scope}
  notSetUp={noSafes} names={names}
  onNeed={onNeed} onOpen={onOpen} onChanged={summary.retry}/>;
}
