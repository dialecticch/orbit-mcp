import {chainName} from './ChainIcon';
import {Trouble} from '../wizard/Trouble';
import {useEffect,useRef,useState} from 'react';
import {BridgeRefresh} from './BridgeRefresh';
import {ActivityEntry,Evidence,TransactionHash} from './ActivityEntry';
import {activityTabs,historyItems,mergeHistoryRows,type ActivityCategory,type HistoryItem,statusPill} from './activityModel';
import {consoleCall,type ExecutionsList,type OperationsList,type EventsList,type OperationRow} from '../api';
type Page<T>=T&{next_cursor?:string|null;coverage?:string;truncated?:boolean};
function EntryDetails({item,onOperation}:{item:HistoryItem;onOperation?:(row:OperationRow)=>void}){
 const x=item.execution,o=item.operation,e=item.event;
 return <><TransactionHash hash={item.hash} activity={item.activity}/><Evidence title="Recorded context" value={{safe:x?.safe??o?.machine??(e as {safe?:string}|undefined)?.safe,safe_address:item.activity?.safe_address,chain:item.activity?.chain,protocol:item.activity?.protocol}}/>
  {x&&<><Evidence title="Review" value={x.review}/><Evidence title="Mandate assessment" value={x.mandate_verdict}/>{x.mandate_verdict_note&&<p className="small muted">{x.mandate_verdict_note}</p>}<Evidence title="Execution result" value={x.result}/></>}
  {o&&<><BridgeRefresh operation={o} onUpdate={onOperation}/><Evidence title="Outcome" value={o.disposition}/><Evidence title="Next step" value={o.remediation}/></>}
  {e&&<><Evidence title="Recorded details" value={e.payload}/><Evidence title="Reported event" value={e.kind}/></>}
 </>;
}
/** Whether a record has anything for "Transaction details" beyond what its line says. */
export function hasDetails(item:HistoryItem):boolean{
 const x=item.execution,o=item.operation,e=item.event;
 const some=(v:unknown)=>v!=null&&(typeof v!=='object'||Object.values(v as object).some(some));
 return !!item.hash||!!o||(!!x&&[x.review,x.mandate_verdict,x.result,x.mandate_verdict_note].some(some))||(!!e&&some(e.payload));
}
export function ActivityHistory({items,category,onOperation}:{items:HistoryItem[];category:ActivityCategory;onOperation?:(row:OperationRow)=>void}){
 const rows=items.filter(x=>x.category===category);
 return <div className="activity-history">{!rows.length&&<p className="small muted">No matching records in the loaded history.</p>}{rows.map(item=><ActivityEntry key={item.id} label={item.label} status={item.flagged?'Check':statusPill(item.status)??undefined} rawStatus={item.status} context={item.context} time={item.time} chain={item.activity?.chain} summary={(item.operation?.reason||item.activity?.detail)&&<>{item.operation?.reason&&<p>{item.operation.reason}</p>}{item.activity?.detail&&<p className="small muted">{item.activity.detail}</p>}</>}>{hasDetails(item)?<EntryDetails item={item} onOperation={onOperation}/>:null}</ActivityEntry>)}</div>;
}
const EMPTY_SAFES: {name:string;display_name?:string|null;chain:string;safe:string}[]=[];
export function LedgerPanel({safes=EMPTY_SAFES,navigation,safe}:{navigation?:{category:ActivityCategory;onChange:(category:ActivityCategory)=>void};safe?:string|null;safes?:{name:string;display_name?:string|null;chain:string;safe:string}[]}){
 const generation=useRef(0);
 const [localTab,setLocalTab]=useState<ActivityCategory>('actions'),[refresh,setRefresh]=useState(0),[execs,setExecs]=useState<Page<ExecutionsList>|null>(null),[ops,setOps]=useState<Page<OperationsList>|null>(null),[events,setEvents]=useState<Page<EventsList>|null>(null),[error,setError]=useState<string|null>(null),[busy,setBusy]=useState(false),[loadingMore,setLoadingMore]=useState(false);
 const tab=navigation?.category??localTab;
 const setTab=(category:ActivityCategory)=>navigation?navigation.onChange(category):setLocalTab(category);
 useEffect(()=>{
  let alive=true;generation.current++;setLoadingMore(false);setBusy(true);setError(null);setExecs(null);setOps(null);setEvents(null);
  Promise.allSettled([
   consoleCall<Page<ExecutionsList>>('list_executions',{limit:50,...(safe?{safe}:{})}),
   consoleCall<Page<OperationsList>>('list_operations',{limit:50,...(safe?{safe}:{})}),
   consoleCall<Page<EventsList>>('get_history',{safe:safe??'*',view:'events'})
  ]).then(([x,o,e])=>{if(!alive)return;
   if(x.status==='fulfilled')setExecs(x.value);if(o.status==='fulfilled')setOps(o.value);if(e.status==='fulfilled')setEvents(e.value);
   if([x,o,e].some(r=>r.status==='rejected'))setError('Some history sources could not be read. Refresh to retry.');setBusy(false);
  });return()=>{alive=false;generation.current++;};
 },[safes,safe,refresh]);
 const loadMore=async()=>{
  if(loadingMore)return;const request=generation.current;setLoadingMore(true);setError(null);
  try{
   const [x,o]=await Promise.all([execs?.next_cursor?consoleCall<Page<ExecutionsList>>('list_executions',{limit:50,cursor:execs.next_cursor,...(safe?{safe}:{})}):null,ops?.next_cursor?consoleCall<Page<OperationsList>>('list_operations',{limit:50,cursor:ops.next_cursor,...(safe?{safe}:{})}):null]);
   if(request!==generation.current)return;
   if((x?.next_cursor&&x.next_cursor===execs?.next_cursor)||(o?.next_cursor&&o.next_cursor===ops?.next_cursor))throw new Error('History cursor did not advance.');
   if(x)setExecs(old=>({...x,executions:mergeHistoryRows(old?.executions??[],x.executions,r=>r.idempotency_key)}));
   if(o)setOps(old=>({...o,operations:mergeHistoryRows(old?.operations??[],o.operations,r=>r.id)}));
  }catch{if(request===generation.current)setError('Could not load more history. Your loaded records are preserved; try again.');}finally{if(request===generation.current)setLoadingMore(false);}
 };
 const items=historyItems(execs?.executions??[],ops?.operations??[],events?.events??[]).map(item=>{const chain=item.activity?.chain;const key=item.execution?.safe??item.operation?.machine??(item.event as {safe?:string}|undefined)?.safe;const count=new Set(safes.filter(s=>s.chain===chain).map(s=>s.safe.toLowerCase())).size;return {...item,context:chain?`${chainName(chain)}${count>1&&key?` · ${safes.find(s=>s.name===key)?.display_name||key}`:''}${item.activity?.protocol?` · ${item.activity.protocol}`:''}`:item.context};}),hasMore=tab!=='safe_events'&&tab!=='mandate_events'&&!!(execs?.next_cursor||ops?.next_cursor);
 return <section data-console-panel="ledger"><div className="activity-heading"><h2>Activity</h2><button disabled={busy||loadingMore} onClick={()=>setRefresh(n=>n+1)}>{busy?'Refreshing…':'Refresh'}</button></div>
  <nav className="console-nav activity-tabs" aria-label="Activity views">{activityTabs.map(([id,label])=><button key={id} aria-pressed={tab===id} className={tab===id?'selected':''} onClick={()=>setTab(id)}>{label}</button>)}</nav>
  <div className="activity-tab-content" aria-label={activityTabs.find(([id])=>id===tab)?.[1]} aria-busy={busy||loadingMore}>
   {tab==='subscription_payments'&&<p className="small muted">Approvals authorize collection; they are not payments. Collections outside Orbit may be absent from local history.</p>}
   {tab==='mandate_events'&&<p className="small muted">Recorded mandate changes only. Local history may not include earlier changes.</p>}
   {error&&<Trouble sentence="Couldn’t read activity." primary={{label:"Refresh",onClick:()=>setRefresh(n=>n+1)}}/>}{busy?<p role="status">Reading activity…</p>:<ActivityHistory items={items} category={tab} onOperation={row=>setOps(old=>old?{...old,operations:old.operations.map(existing=>existing.id===row.id?row:existing)}:old)}/>}
   {!busy&&<div className="activity-history-footer"><p className="small muted">Showing the last {items.length} event{items.length===1?'':'s'}.</p>{hasMore?<button disabled={loadingMore} onClick={()=>void loadMore()}>{loadingMore?'Loading…':'Show more'}</button>:<p className="small muted">{error?'Some history sources are unavailable.':(execs?.truncated||ops?.truncated||events?.truncated)?'Earlier events may not be on this machine.':'That is everything recorded on this machine.'}</p>}
    <details className="small muted"><summary>History coverage</summary><p>{tab==='safe_events'||tab==='mandate_events'?events?.coverage??'Event history is a bounded local snapshot.':[execs?.coverage,ops?.coverage].filter(Boolean).join(' ')||'Local history only; source coverage may be partial.'}</p></details>
   </div>}
  </div>
 </section>;
}
