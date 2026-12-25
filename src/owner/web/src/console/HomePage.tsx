// Overview. The heading answers "is anything waiting for me?"; protection is one
// quiet line under it. Then what needs the owner, the total with a week's line, and recent activity, each read and failed
// on its own. A failed read never blanks a part: it shows the last known value with its time, a plain sentence and
// Try again. The page changes nothing except through the Needs-you actions.
import {useHeldOutside} from './reviewHold';
import {REVIEW_SENDING} from './NeedsYouList';
import {useCallback,useEffect,useRef,useState,type ReactNode} from 'react';
import type {AgentRunState,HomeSummary,NeedItem,OnboardingStatus,TimelineEntry} from '../api';
import {NetworkIcon,Sparkline,usd} from '../blocks';
import type {SafeScope} from './ownerNavigation';
import type {SidebarItem} from './sidebarModel';
import type {AgentControl} from './shellContext';
import {useShell} from './shellContext';
import {useHomeSummary,useSetupStatuses,type Read,type SetupStatuses} from './homeReads';
import {termsPending} from './TermsAccept';
import {isSetupItem,needsUnread,pageNeeds,protectionNeeds,protectionWord,setAside,wholeList,type NeedsYouAction,type NeedsYouItem} from './homeModel';
import {NeedsYouCard} from './NeedsYouCard';
import {OnchainSection,useOnchainPause} from './OnchainPause';
import {NetworkCheckSection,useNetworkCheck} from './NetworkCheck';
import {TransfersSection} from './TransfersCard';
import {activityStatus,doneBy,entriesFor,missingSentence,unpricedSentences,portfolioSummary,scopeDoc,signedMoney,type PortfolioSummary} from './overviewModel';
import {globalPortfolioModel,money,type GlobalPortfolioSnapshot} from './portfolioModel';
import {completedSetupFor,openSetupStep,orbitFinishingChange,setupUnread} from './setupDone';
import {HomeSetup} from './HomeSetup';
import {useFundingPlanRunner} from '../wizard/FundingPlanCard';
import {chainName} from './ChainIcon';
import {Do,FullAddress,Icon,Row} from './ui';
import {reviewable,safeLabel,why,type SafeNames} from './ActivityParts';
import {clock,dayLabel,transactionLink} from './timelineModel';
import {useValueHistory,type ValuePoint} from './valueHistory';
import {atText,protectionLine,readAt,staleWallets,type ProtectionLine} from './readState';
import './ui/pages-overview.css';
import './ui/overview.css';

import {Glyph} from '../components/Glyph';
/** The words for a setup Orbit can't read right now. */
export const SETUP_UNREAD='Orbit can’t check your setup right now.';
/**
 * The heading and the line under it. The heading is the answer: what needs the owner, or why Orbit can't say. `needs` is
 * null until Orbit has said what needs the owner: never "Nothing needs you" before it has been checked.
 */
/** The paired page's words too (Docs Writer, 22 Dec). */
export const NEEDS_UNREAD='We couldn’t check what needs you just now.';
export const NEEDS_MAYBE_MORE='There may be more. Orbit couldn’t check everything just now.';
/** The paired page's words too: the Terms banner stands above, so the title never says nothing needs the owner. */
export const TERMS_WAITING='Orbit’s Terms are waiting for you.';
export function leadSentence({agent,needs,down=false,staleAt=null,notSetUp=false,setupUnfinished=false,setupUnread=false,unread=false,termsOpen=false,empty=false,held=null}:{agent:AgentRunState|null;needs:number|null;
 /** The line of a review the owner approved that Orbit no longer lists (reviewHold.ts). */held?:string|null;
 /** Orbit answered nothing at all. */down?:boolean;
 /** Orbit stopped answering after an earlier read; when that read was ("09:12 today"). */staleAt?:string|null;
 notSetUp?:boolean;
 /** The setup card shows; the lead never says nothing needs the owner above it. */setupUnfinished?:boolean;
 /** A setup Orbit can't read right now is "can't check", never "Nothing needs you". */setupUnread?:boolean;
 /** Orbit couldn't check everything that may need the owner. */unread?:boolean;
 /** The Terms banner shows. */termsOpen?:boolean;
 /** Nothing held yet. */empty?:boolean}):[string,string] {
 const waiting=needs===1?'One thing needs you.':`${needs} things need you.`;
 if(notSetUp)return ['Let’s finish setting up your agent.','A few steps, then it can start.'];
 if(down)return ['Orbit isn’t answering just now.','Nothing was changed. This page keeps trying.'];
 if(staleAt)return ['Orbit couldn’t read your wallets just now.',`What you see is from ${staleAt}, and something may be waiting for you. Orbit keeps trying.`];
 if(setupUnfinished)return ['Let’s finish setting up your agent.','The next step is below.'];
 if(agent==='paused')return ['Your agent is paused.',`It won’t open or add to positions until you resume it.${needs?` ${waiting}`:''}`];
 if(unread&&!needs&&!held)return [NEEDS_UNREAD,''];
 if(needs===null)return ['Checking your agent…',''];
 if(needs)return [waiting,unread?NEEDS_MAYBE_MORE:''];
 if(held)return [held,''];
 if(setupUnread)return [SETUP_UNREAD,''];
 if(empty)return ['Add money to get started.','Send USDC to one of your wallets below, on that wallet’s network only.'];
 return [termsOpen?TERMS_WAITING:'Nothing needs you.',''];
}

/** The bell's words beside its list, by the heading's rules: never "Nothing needs you" when Orbit couldn't check, hasn't
 *  answered yet, or the Terms are open. null = the list says it all. */
export function bellNote(s:HomeSummary|null|undefined,failed:boolean,count:number):string|null {
 if(!s)return failed?NEEDS_UNREAD:'Checking your agent…';
 if(failed||needsUnread(s))return count?NEEDS_MAYBE_MORE:NEEDS_UNREAD;
 return !count&&termsPending(s.terms)?TERMS_WAITING:null;
}

/** Protection in one word: on everywhere, off somewhere, or couldn't be checked. */
export type ProtectionState='on'|'off'|'unread'|null;
export interface HomeViewProps {
 /** The portfolio for the chosen scope; `value` is null until it is read. `old`: the value is the last known one, from
  * that time ("09:12 today"). `stale`: wallets whose read failed, counted at their last known value. */
 portfolio:{value:PortfolioSummary|null;failed:boolean;retry:()=>void;old?:string|null;stale?:{network:string;at:string}[]};
 /** "+$X since yesterday"; null hides it. */
 since?:bigint|null;
 /** Orbit's sentence when it leaves that change out. */
 sinceNote?:string|null;
 /** The past week, oldest first; null or fewer than two points hides the line. */
 week?:ValuePoint[]|null;
 activity:{entries:TimelineEntry[]|null;failed:boolean;retry:()=>void};
 /** `server` is null until the summary answers. */
 needs:{server:NeedItem[]|null;page:NeedsYouItem[];failed:boolean};
 /** Orbit couldn't check everything: an empty list is then never "Nothing needs you." */
 needsUnread?:boolean;
 /** The Terms banner shows above. */
 termsOpen?:boolean;
 agent:AgentControl;
 protection:ProtectionState;
 /** The protection line opens protection. */
 onProtection?:()=>void;
 /** Protection couldn't be checked: read it again. */
 onProtectionRetry?:()=>void;
 /** How many wallets protection covers, for "Protection on, 3 wallets". */
 safeCount?:number;
 /** One wallet chosen above. */
 oneSafe?:boolean;
 /** Orbit stopped answering after an earlier read, at this time. */
 staleAt?:string|null;
 /** Wallets money can be sent to (setup finished), for the empty state. */
 wallets?:{scope:SafeScope;name:string}[];
 /** A wallet shown here is connected, and Orbit can't confirm it is the user's: money is asked for only when another wallet can take it. */
 unconfirmed?:boolean;
 /** The wallet chosen in the switcher isn’t set up with Orbit, while another one is. */ unused?:boolean;
 onNeed:(action:NeedsYouAction)=>void;
 onOpen:(item:SidebarItem)=>void;
 /** Something was decided, or Try again: read again. */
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
 /** No wallet yet: there is no agent to run or pause, and no protection. */
 notSetUp?:boolean;
 names?:SafeNames;
}

/** A quiet amber line with Try again: something couldn't be read. */
function Warn({children,onRetry,className='v-ov-warn'}:{children:ReactNode;onRetry?:()=>void;className?:string}) {
 return <p className={className} role="status"><span><i className="v-mark" aria-hidden="true"/>{children}</span>{onRetry&&<button type="button" className="v-link" onClick={onRetry}>Try again</button>}</p>;
}

/** Protection, one quiet line. Left out where a card below already says it's off. */
function Guard({unused,protection,count,oneSafe,agent,cardSaysOff,onOpen,onRetry}:{unused?:boolean;protection:ProtectionState;count:number;oneSafe:boolean;agent:AgentRunState|null;cardSaysOff:boolean;onOpen?:()=>void;onRetry?:()=>void}) {
 // With protection off nothing watches the agent, so "running" alone would read as all clear.
 const bare=protection==='off';
 const running=agent==='running'&&<span className="v-ov-phone" data-agent-unprotected={bare||undefined}><i className={bare?'v-mark':'v-mark ok'} aria-hidden="true"/>{bare?'Agent running without protection':'Agent running'}</span>;
 if(unused)return <p className="v-ov-guard">{running}<span className="v-ov-phone"><i className="v-mark" aria-hidden="true"/>Not set up</span></p>;
 if(protection==='unread')return <Warn className="v-ov-guard warn" onRetry={onRetry}>Couldn’t check protection just now.</Warn>;
 if(protection==='off'&&cardSaysOff)return running?<p className="v-ov-guard">{running}</p>:null;
 if(protection==='on'||protection==='off')return <p className="v-ov-guard">{running}<button type="button" className="v-ov-guard-btn" data-protection={protection} onClick={onOpen}>
  <i className={protection==='on'?'v-mark ok':'v-mark'} aria-hidden="true"/>{protection==='on'?(!oneSafe&&count>1?`Protection on, ${count} wallets`:'Protection on'):'Protection off'}<Icon name="chev" className="v-icon v-ov-go"/></button></p>;
 return running?<p className="v-ov-guard">{running}</p>:null;
}

/** Where the week's line starts. History shorter than a week says when it starts instead. */
function weekStart(p:ValuePoint):string {
 return p.at<=Date.now()/1000-6*86_400?`${usd(p.value,false)} a week ago`:`${usd(p.value,false)}, ${atText(p.at)}`;
}
/** Beside the note about the total, not instead of it: a wallet that is left out stays left out until it is set up. */
export function TotalGaps({summary}:{summary:Pick<PortfolioSummary,'leftOut'|'transfers'>}) {
 return <>{summary.transfers.length>0&&<Warn>{summary.transfers.join(' ')}</Warn>}{summary.leftOut.length>0&&<p className="v-ov-since" data-left-out>{summary.leftOut.join(' ')}</p>}</>;
}
function MoneyCard({portfolio,since,sinceNote,week,notSetUp,wallets=[],staleAt,onOpen}:Pick<HomeViewProps,'portfolio'|'since'|'sinceNote'|'week'|'notSetUp'|'wallets'|'staleAt'|'onOpen'>) {
 const [who,setWho]=useState<string|null>(null);
 const s=portfolio.value;
 const head=<h2 id="v-mh" className="v-ov-label">Total value</h2>;
 const link=<p className="v-ov-go-line"><button type="button" className="v-link" onClick={()=>onOpen('portfolio')}>View portfolio</button></p>;
 if(!s&&portfolio.failed&&!notSetUp)return <section className="v-card v-ov-money" aria-labelledby="v-mh" data-home-section="portfolio"><div>{head}<Warn onRetry={portfolio.retry}>Couldn’t load your balances just now.</Warn></div></section>;
 if(!s&&!notSetUp)return <section className="v-card v-ov-money" aria-labelledby="v-mh" data-home-section="portfolio"><div>{head}<span className="v-ov-sk big"/><p className="v-ov-since" role="status">Reading your balances…</p></div><span className="v-ov-sk line"/></section>;
 if(s?.noTotal)return <section className="v-card v-ov-money alone" aria-labelledby="v-mh" data-home-section="portfolio"><div>{head}<div className="v-ov-big" data-total><span aria-label="Not available">–</span></div><p className="v-ov-since">{s.leftOut.join(' ')}</p></div></section>;
 const empty=notSetUp||(!!s&&(s.total===null||s.total<=0n)&&!s.groups.length&&!s.unreadable&&!s.missing.length&&!s.unpricedNames.length&&!s.leftOut.length&&!s.transfers.length);
 if(empty)return <section className="v-card" aria-labelledby="v-mh" data-home-section="portfolio">
  <div className="v-ov-money one"><div>{head}<div className="v-ov-big">$0.00</div><p className="v-ov-since">{notSetUp?'Your balances show here once your wallet is set up.':'Nothing here yet. When you add money to your wallet, it shows here.'}</p></div></div>
  {!notSetUp&&wallets.length>0&&<div className="v-ov-wallets">{wallets.map(w=><Row key={w.scope.safe} id={`add:${w.scope.safe}`} icon={<NetworkIcon chain={w.scope.chainId} name={w.name}/>} label={w.name} open={who===w.scope.safe} onToggle={()=>setWho(x=>x===w.scope.safe?null:w.scope.safe)}>
   <p>{`Send USDC on ${w.name} only. Money sent on another network could be lost.`}</p>
   <FullAddress value={w.scope.address} name={w.name}/>
  </Row>)}</div>}
 </section>;
 const old=portfolio.old??null,stale=portfolio.stale??[];
 const approx=s!.approximate||s!.missing.length>0||stale.length>0||s!.leftOut.length>0||s!.transfers.length>0;
 const said=old?(staleAt?<p className="v-ov-since">{`Last known value, from ${old}`}</p>:<Warn onRetry={portfolio.retry}>{`Couldn’t read your balances just now. This is the last known value, from ${old}.`}</Warn>)
  :stale.length?<Warn onRetry={portfolio.retry}>{stale.map(x=>`Couldn’t read ${x.network} just now. Its last known value is counted, from ${x.at}.`).concat(unpricedSentences(s!)).join(' ')}</Warn>
  :s!.missing.length?<Warn onRetry={portfolio.retry}>{s!.missing.map(missingSentence).concat(unpricedSentences(s!)).join(' ')}</Warn>
  :s!.unpricedNames.length?<p className="v-ov-since">{unpricedSentences(s!).join(' ')}</p>
  :s!.approximate?<p className="v-ov-since">Some holdings couldn’t be priced, so this is what could be.</p>
  :since!=null&&!s!.transfers.length?<p className="v-ov-since" data-since><b>{signedMoney(since)}</b> since yesterday<span className="v-sr">. Deposits, withdrawals and moves between networks count too, so this isn’t profit.</span></p>
  :sinceNote&&!s!.transfers.length?<p className="v-ov-since" data-since-note>{sinceNote}</p>:null;
 const note=<>{said}<TotalGaps summary={s!}/></>;
 const big=<div className={old?'v-ov-big old':'v-ov-big'} data-total>{approx&&<><Glyph c="≈"/>{' '}</>}{money(s!.total,'USD')}</div>;
 const line=(week?.length??0)>=2?week!:null;
 if(!line)return <section className="v-card v-ov-money alone" aria-labelledby="v-mh" data-home-section="portfolio"><div>{head}{big}{note}</div>{link}</section>;
 return <section className="v-card v-ov-money" aria-labelledby="v-mh" data-home-section="portfolio">
  <div>{head}{big}{note}{link}</div>
  <div className="v-ov-spark"><Sparkline points={line.map(p=>({label:'',value:p.value}))} label="Past week" startCaption={weekStart(line[0])} endLabel={old??'Now'}/></div>
 </section>;
}

function RecentActivity({activity,names,onOpen}:Pick<HomeViewProps,'activity'|'names'|'onOpen'>) {
 const [open,setOpen]=useState<string|null>(null);
 const rows=activity.entries?.slice(0,5)??null;
 const when=(t:number)=>{const d=dayLabel(t,Date.now());return d==='Today'?clock(t):`${d}, ${clock(t)}`;};
 return <section className="v-card v-ov-did" aria-labelledby="v-dh" data-home-section="activity">
  <div className="v-ov-did-head"><h2 id="v-dh">Recent activity</h2>{rows?.length?<button type="button" className="v-link" onClick={()=>onOpen('activity')}>View all</button>:null}</div>
  {activity.failed&&!rows?<Warn className="v-ov-warn pad" onRetry={activity.retry}>Couldn’t load your activity just now.</Warn>
   :!rows?<><p className="v-sr" role="status">Reading your activity…</p>{[1,2,3].map(k=><div key={k} className="v-ov-sk-row"><span className="v-ov-sk dot"/><span className="v-ov-sk text"/></div>)}</>
   :!rows.length?<p className="v-ov-quiet">Nothing has happened yet.</p>
   :<div className="v-ov-rows">{rows.map(e=>{
    const st=activityStatus(e),link=transactionLink(e.technical),by=doneBy(e),reason=why(e);
    return <Row key={e.id} id={`a:${e.id}`} open={open===e.id} onToggle={()=>setOpen(x=>x===e.id?null:e.id)}
     icon={e.network?<NetworkIcon chain={e.network} name={chainName(e.network)} size="md"/>:<span className="b-tok md letters" aria-hidden="true">·</span>}
     label={e.title} sub={when(e.time)} value={st.status==='done'?undefined:st.label}>
     {reason&&reason!==st.label&&<p>{reason}</p>}
     <dl className="v-pairs"><div><dt>Wallet</dt><dd>{safeLabel(e,names)}</dd></div>{by&&<div><dt>Done by</dt><dd>{by}</dd></div>}</dl>
     {(link||reviewable(e))&&<Do>
      {reviewable(e)&&<button type="button" className="v-btn primary" onClick={()=>document.getElementById('v-needs-title')?.parentElement?.scrollIntoView?.({behavior:'smooth'})}>Review</button>}
      {link&&<a className="v-btn" href={link} target="_blank" rel="noreferrer noopener"><Icon name="out"/>View on block explorer</a>}
     </Do>}
    </Row>;
   })}</div>}
 </section>;
}

export function HomeView(props:HomeViewProps) {
 const {needs,agent,onNeed,onChanged,setup,notSetUp=false,portfolio}=props;
 const count=(needs.server?.length??0)+needs.page.length;
 // A review approved here stays on the card after Orbit's list drops it (reviewHold.ts), so the card stays too.
 const heldOut=useHeldOutside(needs.server??[]),held=heldOut.length;
 // With nothing else waiting, the heading says what the held card says, never "Nothing needs you." above it.
 const heldLine=heldOut.length?(heldOut[0].phase==='approving'?REVIEW_SENDING:heldOut[0].line):null;
 const down=portfolio.failed&&!portfolio.value&&needs.server===null&&needs.failed&&!notSetUp;
 const s=portfolio.value,empty=!!s&&(s.total===null||s.total<=0n)&&!s.groups.length&&!s.unreadable&&!s.missing.length&&!s.unpricedNames.length&&!s.leftOut.length&&!s.transfers.length;
 const setupShown=!!setup&&!props.setupEmpty;
 const [lead,rest]=leadSentence({agent:agent.state,needs:needs.server===null&&!notSetUp?null:count,down,staleAt:down?null:props.staleAt??null,notSetUp,setupUnfinished:setupShown,setupUnread:!!props.setupUnread,unread:!!props.needsUnread,termsOpen:!!props.termsOpen,empty:empty&&!(props.unconfirmed&&!props.wallets?.length),held:heldLine});
 const stale=!!props.staleAt&&!down;
 const cardSaysOff=[...(needs.server??[]),...needs.page].some(n=>n.id.startsWith('protection:'));
 const quiet=notSetUp||down||stale||setupShown||needs.server===null&&agent.state===null;
 return <div className="v-overview v-ov" data-page="home">
  <h1 className="v-ov-h1">{lead}</h1>
  {rest&&<p className="v-ov-lede">{rest}</p>}
  {!quiet&&<Guard unused={props.unused} protection={props.protection} count={props.safeCount??0} oneSafe={!!props.oneSafe} agent={agent.state} cardSaysOff={cardSaysOff} onOpen={props.onProtection} onRetry={props.onProtectionRetry}/>}
  {(down||stale)&&<p className="v-ov-do"><button type="button" className={down?'v-btn primary':'v-btn'} onClick={onChanged}>Try again</button></p>}
  {agent.error&&<p className="v-need-error" role="alert">{agent.error}</p>}
  {props.setupUnread&&lead!==SETUP_UNREAD&&<p className="v-muted v-small" role="status">{setupShown?SETUP_UNREAD:`${SETUP_UNREAD} It keeps trying.`}</p>}
  {props.setupUnread&&lead===SETUP_UNREAD&&<p className="v-muted v-small" role="status">It keeps trying.</p>}
  {props.finishing&&(props.finishing.stalled
   ?<p className="v-muted v-small" role="status">Orbit is still finishing this; check back later. <button type="button" className="v-link" onClick={props.finishing.onCheck}>Check again</button></p>
   :<p className="v-muted v-small" role="status">Finishing your change. There’s nothing for you to do.</p>)}
  {setup}
  <div className="v-ov-stack">
   {(count>0||held>0||(!down&&needs.server===null&&needs.failed))&&<NeedsYouCard server={needs.server??[]} page={needs.page} failed={!down&&needs.server===null&&needs.failed} onPage={onNeed} onChanged={onChanged}/>}
   {props.onchain}
   {props.networkCheck}
   {props.transfers}
   {!down&&<MoneyCard {...props}/>}
   {!down&&<RecentActivity {...props}/>}
  </div>
 </div>;
}

/** Overview's reads, lifted so the shell's bell and the page share one Needs-you list. */
export interface OverviewReads {summary:Read<HomeSummary>;statuses:Read<(OnboardingStatus|null)[]>}
export function useOverviewReads(scopes:SafeScope[],noSafes:boolean):OverviewReads {
 const summary=useHomeSummary(!noSafes),statuses=useSetupStatuses(scopes);
 // Each later summary read (the 30 s poll, Try again, coming back) reads each Safe's setup status too, so a
 // protection row ("needs network fees") clears or appears without a reload. Not the first: both were just read.
 const first=useRef(true),{retry}=statuses;
 useEffect(()=>{if(summary.at==null)return;if(first.current){first.current=false;return;}retry();},[summary.at,retry]);
 return {summary,statuses};
}
/** The Needs-you items only the page can see (setup, a permissions update,
 * protection), and the Safe still being set up. While setup is unfinished,
 * Overview leads with the setup steps, so "finish setup" is not listed twice. */
export function overviewPageNeeds(scopes:SafeScope[],statuses:(OnboardingStatus|null)[]|null,noSafes:boolean,onboardingChain:string|null=null,
 /** The bell keeps the setup item that Overview's own card replaces. */ keepSetup=false):{items:NeedsYouItem[];setupScope:SafeScope|undefined;setupChain:string|null;rows:(OnboardingStatus|null)[]} {
 const rows:(OnboardingStatus|null)[]=statuses??scopes.map(()=>null);
 const done=scopes.map((s,i)=>completedSetupFor(rows[i],s));
 // Only a setup step still open makes the setup card (protection and the backup are their own items).
 const setupScope=scopes.find((s,i)=>rows[i]&&!done[i]&&!s.notConfirmed&&!setAside(s,scopes)&&!protectionNeeds([s],[rows[i]]).length&&openSetupStep(rows[i],s)!=='backup');
 const setupChain=noSafes?onboardingChain:setupScope?.chain??null;
 const items=pageNeeds({scopes,statuses:rows,setupDone:done,noSafes}).filter(i=>keepSetup||!(setupChain&&isSetupItem(i)));
 return {items,setupScope,setupChain,rows};
}

/** Protection for the wallets in view, in one word: Overview's line and the header's badge both say this one. `rows`: each
 *  one's setup status. */
export function pageProtection(s:HomeSummary|null|undefined,statuses:{value:unknown;failed:boolean},rows:(OnboardingStatus|null)[],scope?:SafeScope):ProtectionLine {
 const fallback=statuses.failed&&!statuses.value?'unread':statuses.value?(rows.some(r=>r?.protection?.status==='unknown')?'unread':protectionWord(rows)):null;
 return protectionLine(s?.protection?.networks?.filter(n=>!scope||n.safe===scope.safe)??null,fallback,rows.length);
}

const docOk=(d:unknown):d is GlobalPortfolioSnapshot=>!!d&&Array.isArray((d as GlobalPortfolioSnapshot).safes)&&!!(d as GlobalPortfolioSnapshot).global;
/** Hyperliquid money is in the total: wallet-by-wallet history leaves it out, so it can't draw the line. */
export const countsHyperliquid=(doc:GlobalPortfolioSnapshot)=>globalPortfolioModel(doc).coreAccounts.some(a=>a.counted!==0n||a.partial);

/** Overview wired to its reads: one server summary (no fresh chain read), each wallet's setup status, and a week of
 * value history for the line and "since yesterday". */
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
 // While setup is unfinished, Overview leads with the three setup steps.
 const {items:page,setupScope,setupChain,rows}=overviewPageNeeds(scopes,statuses.value,noSafes,onboardingChain);
 const listed=wholeList(summary.value?.needs_you??null,!!summary.value?.overview,[...(noSafes?[]:planNeeds),...page],scopes);
 const s=summary.value,fresh=docOk(s?.portfolio)?s!.portfolio as GlobalPortfolioSnapshot:null;
 // The last good portfolio stays on screen, with its time, when a later read has none.
 const kept=useRef<GlobalPortfolioSnapshot|null>(null);
 if(fresh)kept.current=fresh;
 const doc=fresh??kept.current;
 const scoped=doc?scopeDoc(doc,scope):null;
 const value=scoped?portfolioSummary(scoped,names?.rows):null;
 const staleLead=summary.failed&&!!s&&!noSafes?atText((summary.at??Date.now())/1000):null;
 const readTime=readAt(scoped);
 const old=staleLead&&readTime?atText(readTime):!fresh&&doc&&readTime?atText(readTime):null;
 const history=useValueHistory(inScope,'week',{active:!noSafes&&!!scoped,hyperliquid:!!scoped&&countsHyperliquid(scoped)});
 const at=(sc:SafeScope)=>rows[scopes.findIndex(x=>x.safe===sc.safe)]??null;
 const covered=scope?[scope]:scopes;
 // A wallet that isn’t set up is watched by nobody; it says nothing about the protection of the others.
 const watched=covered.filter(sc=>!setAside(sc,scopes));
 const offAt=watched.find(sc=>{const p=at(sc)?.protection;return !!p&&p.ready!==true;});
 const line=watched.length?pageProtection(s,statuses,watched.map(at),scope):null;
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
  portfolio={{value,failed:summary.failed||(!!s&&!fresh),retry:summary.retry,old,stale:staleWallets(scoped).map(x=>({network:x.network,at:atText(x.at)}))}}
  since={old?null:history.value?.since??null}
  sinceNote={old?null:history.value?.sinceNote??null}
  week={history.value?.points??null}
  staleAt={staleLead}
  activity={{entries:s?entriesFor(s.activity,scope):noSafes?[]:null,failed:summary.failed,retry:summary.retry}}
  needs={{server:noSafes?[]:listed.server?.filter(i=>!(setupChain&&isSetupItem(i)))??null,page:listed.page,failed:summary.failed||(!!s&&s.needs_you===null)}}
  needsUnread={!noSafes&&needsUnread(s)}
  termsOpen={termsPending(s?.terms)}
  agent={agent} protection={line?.state??null}
  onProtection={()=>{const target=offAt??scope??scopes[0];onNeed({kind:'open',to:'protection',...(target?{scope:target}:{})});}}
  onProtectionRetry={()=>{statuses.retry();summary.retry();}}
  safeCount={line?.state==='on'?line.count:watched.length} oneSafe={!!scope}
  unused={!!scope&&setAside(scope,scopes)}
  unconfirmed={covered.some(sc=>scopes.some(x=>x.safe===sc.safe&&x.notConfirmed))}
  wallets={covered.filter(sc=>completedSetupFor(at(sc),sc)&&!scopes.some(x=>x.safe===sc.safe&&x.notConfirmed)).map(sc=>({scope:sc,name:chainName(sc.chain)}))}
  notSetUp={noSafes} names={names}
  onNeed={onNeed} onOpen={onOpen} onChanged={summary.retry}/>;
}
