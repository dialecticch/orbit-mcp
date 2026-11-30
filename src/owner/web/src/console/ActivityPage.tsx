// Console Activity: everything the agent did or tried and every change to the Safes, grouped by day,
// filtered, and opened in a drawer. A change on chain that no Orbit action made shows under All and "Needs a look".
import {Fragment,useEffect,useState} from 'react';
import {clearOperation,getTimeline,type TimelineEntry} from '../api';
import {useTimeline} from './homeReads';
import {timelineDays,clock,type TimelineLine} from './timelineModel';
import {LedgerPanel} from './LedgerPanel';
import type {ManagedSafe} from './Console';
import type {SafeScope} from './ownerNavigation';
import {chainName} from './ChainIcon';
import {Card,PageHead,Seg} from './ui';
import {ActivityDrawer,ActivityPill,type SafeNames} from './ActivityParts';
import {activityFilters,activityMatches,entriesFor,type ActivityFilter} from './overviewModel';
import './ui/pages-overview.css';

const PAGE_DAYS=7;

export function ActivityView({entries,complete,failed,filter,onFilter,onRetry,onEarlier,earlierBusy,earlierFailed,onReview,onClear,technical,names}:{
 entries:TimelineEntry[]|null;complete:boolean;failed:boolean;
 filter:ActivityFilter;onFilter:(f:ActivityFilter)=>void;onRetry:()=>void;
 onEarlier?:()=>void;earlierBusy?:boolean;earlierFailed?:boolean;
 onReview:()=>void;onClear:(ids:string[])=>Promise<void>;
 /** The technical log, rendered only when opened. */
 technical?:React.ReactNode;
 names?:SafeNames;
}) {
 const [open,setOpen]=useState<TimelineLine|null>(null);
 const days=entries?timelineDays(entries.filter(e=>activityMatches(e,filter)),'all'):null;
 return <div className="v-activity" data-page="activity">
  <PageHead title="Activity" sub="Everything your agent did or tried, and every change to your wallets."/>
  <Seg label="Show" options={activityFilters(entries??[])} value={filter} onChange={onFilter}/>
  <Card as="section" aria-label="Activity">
   {failed&&!entries?<div className="v-fail" role="status"><span>Couldn’t load your activity just now.</span><button type="button" className="v-link" onClick={onRetry}>Try again</button></div>
    :!days?<p className="v-empty" role="status">Reading your activity…</p>
    :!days.length?<p className="v-empty">{filter==='all'?'Nothing has happened yet.':'Nothing here in this period.'}</p>
    :<table className="v-table">
     <thead><tr><th scope="col" className="v-col-time">Time</th><th scope="col">What happened</th><th scope="col" className="v-col-net">Network</th><th scope="col" className="r">Status</th></tr></thead>
     <tbody>{days.map(day=><Fragment key={day.key}>
      <tr className="v-group"><th scope="rowgroup" colSpan={4}>{day.label}</th></tr>
      {day.lines.map(l=>{const net=l.network?chainName(l.network):'All chains';return <tr key={l.id} className="v-click" data-line={l.id} data-category={l.category}>
       <td className="v-col-time v-muted v-num v-small">{clock(l.time)}</td>
       <td><button type="button" className="v-row-btn" onClick={()=>setOpen(l)}>{l.title}{l.count>1&&<span className="v-muted"> · {l.count} times</span>}</button><span className="v-row-sub">{clock(l.time)} · {net}</span></td>
       <td className="v-col-net v-muted v-small">{net}</td>
       <td className="r"><ActivityPill entry={l}/></td>
      </tr>;})}
     </Fragment>)}</tbody>
    </table>}
  </Card>
  {entries&&!complete&&<p className="v-muted v-small">Some of this period couldn’t be read, so this list may be incomplete.</p>}
  {onEarlier&&<div className="v-earlier"><button type="button" className="v-btn" disabled={earlierBusy} onClick={onEarlier}>{earlierBusy?'Reading…':'Show earlier'}</button>{earlierFailed&&<span className="v-need-error" role="alert">We couldn’t read earlier activity. Try again.</span>}</div>}
  {technical}
  {open&&<ActivityDrawer entry={open} names={names} onClose={()=>setOpen(null)} onReview={()=>{setOpen(null);onReview();}} onClear={onClear}/>}
 </div>;
}

/** The full technical log, one click away. */
function TechnicalLog({safes}:{safes:ManagedSafe[]}) {
 const [open,setOpen]=useState(false);
 return <section className="v-technical">
  <button type="button" className="v-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>{open?'Hide the full technical log':'Show the full technical log'}</button>
  {open&&<div className="v-technical-body"><LedgerPanel safes={safes} safe={null}/></div>}
 </section>;
}

export function ActivityPage({safes,scope,onReview}:{safes:ManagedSafe[];
 /** The Safe chosen in the switcher; none = All Safes. */
 scope?:SafeScope;onReview:()=>void}) {
 const first=useTimeline(PAGE_DAYS);
 const [filter,setFilter]=useState<ActivityFilter>('all');
 const [earlier,setEarlier]=useState<TimelineEntry[]>([]),[oldest,setOldest]=useState<number|null>(null),[busy,setBusy]=useState(false),[earlierFailed,setEarlierFailed]=useState(false),[earlierComplete,setEarlierComplete]=useState(true);
 const [cleared,setCleared]=useState<Set<string>>(new Set());
 useEffect(()=>{if(first.value&&oldest===null)setOldest(first.value.from);},[first.value,oldest]);
 const loadEarlier=()=>{
  if(oldest===null)return;
  setBusy(true);setEarlierFailed(false);
  Promise.resolve().then(()=>getTimeline(PAGE_DAYS,oldest)).then(page=>{setEarlier(e=>[...e,...page.entries]);setOldest(page.from);setEarlierComplete(c=>c&&page.complete);},()=>setEarlierFailed(true)).finally(()=>setBusy(false));
 };
 const clear=async(ids:string[])=>{
  for(const id of ids)await clearOperation(id);
  setCleared(c=>new Set([...c,...ids]));
 };
 // A cleared attempt stays in the history; it just stops counting as unfinished.
 const all=first.value?entriesFor([...first.value.entries,...earlier],scope).map(e=>e.dismiss_id&&cleared.has(e.dismiss_id)?{...e,dismiss_id:null}:e):null;
 return <ActivityView entries={all} complete={(first.value?.complete??true)&&earlierComplete} failed={first.failed} filter={filter} onFilter={setFilter} onRetry={first.retry}
  onEarlier={first.value?loadEarlier:undefined} earlierBusy={busy} earlierFailed={earlierFailed} onReview={onReview} onClear={clear}
  names={{rows:safes}} technical={<TechnicalLog safes={safes}/>}/>;
}
