// Console Activity: everything the agent did or tried and every change to the Safes, grouped by day,
// filtered, and opened in a drawer. A change on chain that no Orbit action made shows under All and "Needs a look".
import {useEffect,useState} from 'react';
import {clearOperations,getTimeline,type TimelineEntry} from '../api';
import {useTimeline} from './homeReads';
import {timelineDays,clock,type TimelineLine} from './timelineModel';
import {LedgerPanel} from './LedgerPanel';
import type {ManagedSafe} from './Console';
import type {SafeScope} from './ownerNavigation';
import {chainName} from './ChainIcon';
import {Notice,PageHead,Row,Seg,Topic} from './ui';
import {ActivityDetails,type SafeNames} from './ActivityParts';
import {activityFilters,activityMatches,activityStatus,entriesFor,type ActivityFilter} from './overviewModel';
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
 const [open,setOpen]=useState<string|null>(null);
 const toggle=(id:string)=>setOpen(o=>o===id?null:id);
 const shown=entries?.filter(e=>activityMatches(e,filter))??null;
 // What waits for the person, and money still on its way, stay on top; the rest is by day.
 const waiting=shown?.filter(e=>e.category==='waiting')??[],moving=shown?.filter(e=>e.category==='progress')??[];
 const days=shown?timelineDays(shown.filter(e=>e.category!=='waiting'&&e.category!=='progress'),'all'):null;
 const line=(l:TimelineEntry&Partial<TimelineLine>)=>{
  const s=activityStatus(l),net=l.network?chainName(l.network):'All chains',plain=s.status==='done'||s.status==='neutral';
  return <Row key={l.id} id={l.id} open={open===l.id} onToggle={toggle}
   label={<>{l.title}{(l.count??1)>1&&<span className="v-muted"> · {l.count} times</span>}</>} sub={`${clock(l.time)} · ${net}`}
   value={plain?undefined:s.label} mark={s.status==='waiting'||s.status==='check'?'todo':undefined}>
   <ActivityDetails entry={l} names={names} onReview={()=>{setOpen(null);onReview();}} onClear={onClear}/>
  </Row>;
 };
 return <div className="v-activity" data-page="activity">
  <PageHead title="Activity" sub="Everything your agent did or tried, and every change to your wallets."/>
  <Seg label="Show" options={activityFilters(entries??[])} value={filter} onChange={f=>{setOpen(null);onFilter(f);}}/>
  {failed&&!entries?<Notice tone="error" action={<button type="button" className="v-btn" onClick={onRetry}>Try again</button>}>Couldn’t load your activity just now.</Notice>
   :!days?<p className="v-muted" role="status">Reading your activity…</p>
   :!days.length&&!waiting.length&&!moving.length?<div className="v-rowcard"><div className="v-r"><div className="v-rh plain"><span className="v-rl v-muted">{filter==='all'?'Nothing has happened yet.':'Nothing here in this period.'}</span></div></div></div>
   :<>
    {waiting.length>0&&<Topic id="a-wait" title="Waiting for you">{waiting.map(e=>line(e))}</Topic>}
    {moving.length>0&&<Topic id="a-move" title="On its way" note="Money moving between networks">{moving.map(e=>line(e))}</Topic>}
    {days.map(day=><Topic key={day.key} id={`a-${day.key}`} title={day.label}>{day.lines.map(l=>line(l))}</Topic>)}
   </>}
  {entries&&!complete&&<p className="v-muted v-small">Some of this period couldn’t be read, so this list may be incomplete.</p>}
  {onEarlier&&<div className="v-earlier"><button type="button" className="v-btn" disabled={earlierBusy} onClick={onEarlier}>{earlierBusy?'Reading…':'Show earlier'}</button>{earlierFailed&&<span className="v-need-error" role="alert">We couldn’t read earlier activity. Try again.</span>}</div>}
  {technical}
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
  await clearOperations(ids);
  setCleared(c=>new Set([...c,...ids]));
 };
 // A cleared attempt stays in the history; it just stops counting as unfinished.
 const all=first.value?entriesFor([...first.value.entries,...earlier],scope).map(e=>e.dismiss_id&&cleared.has(e.dismiss_id)?{...e,dismiss_id:null}:e):null;
 return <ActivityView entries={all} complete={(first.value?.complete??true)&&earlierComplete} failed={first.failed} filter={filter} onFilter={setFilter} onRetry={first.retry}
  onEarlier={first.value?loadEarlier:undefined} earlierBusy={busy} earlierFailed={earlierFailed} onReview={onReview} onClear={clear}
  names={{rows:safes}} technical={<TechnicalLog safes={safes}/>}/>;
}
