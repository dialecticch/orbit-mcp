// How Activity is shown. The server says what each entry is (category, title, line); the page groups by the owner's own day,
// folds repeats into one line, and filters. Pure.
import type {NeedItem,TimelineEntry} from '../api';

export type TimelineFilter='all'|'needs'|'done'|'stopped'|'payments';
export const FILTERS:readonly {id:TimelineFilter;label:string}[]=[
 {id:'all',label:'All'},{id:'needs',label:'Needs you'},{id:'done',label:'Done'},{id:'stopped',label:'Stopped'},{id:'payments',label:'Payments'},
];
export function matches(e:TimelineEntry,f:TimelineFilter):boolean {
 switch(f){
  case 'all':return true;
  case 'needs':return e.category==='waiting';
  case 'done':return e.category==='done';
  case 'stopped':return e.category==='stopped'||e.category==='failed';
  case 'payments':return e.category==='payment';
 }
}

/** One line on the page: an entry, or a run of the same thing folded into one. */
export interface TimelineLine extends TimelineEntry {count:number;/** Every folded entry's id, newest first. */ids:string[];clearIds:string[]}
export interface TimelineDay {key:string;label:string;lines:TimelineLine[]}

/** Repeats that fold: routine and failed lines. Waiting, done and payment lines are each their own. */
const FOLDS:ReadonlySet<TimelineEntry['category']>=new Set(['info','failed','stopped','progress']);

function dayKey(unix:number):string {const d=new Date(unix*1000);return `${d.getFullYear()}-${d.getMonth()+1}-${d.getDate()}`;}
export function dayLabel(unix:number,now:number):string {
 const key=dayKey(unix);
 if(key===dayKey(now/1000))return 'Today';
 if(key===dayKey(now/1000-86_400))return 'Yesterday';
 return new Date(unix*1000).toLocaleDateString([], {weekday:'short',day:'numeric',month:'short'});
}
export function clock(unix:number):string {
 const d=new Date(unix*1000);
 return Number.isFinite(d.getTime())?d.toLocaleTimeString([], {hour:'2-digit',minute:'2-digit'}):'';
}

/** Group newest-first entries by day and fold consecutive repeats within a day. */
export function timelineDays(entries:TimelineEntry[],filter:TimelineFilter='all',now=Date.now()):TimelineDay[] {
 const days:TimelineDay[]=[];
 for(const e of entries.filter(x=>matches(x,filter))){
  const key=dayKey(e.time);
  let day=days[days.length-1];
  if(!day||day.key!==key){day={key,label:dayLabel(e.time,now),lines:[]};days.push(day);}
  const last=day.lines[day.lines.length-1];
  if(last&&FOLDS.has(e.category)&&last.category===e.category&&last.title===e.title&&last.line===e.line&&(last.network??null)===(e.network??null)){
   last.count++;last.ids.push(e.id);if(e.dismiss_id)last.clearIds.push(e.dismiss_id);continue;
  }
  day.lines.push({...e,count:1,ids:[e.id],clearIds:e.dismiss_id?[e.dismiss_id]:[]});
 }
 return days;
}

/** The short reason beside a title in the one-line row (the time has its own column). */
export function reasonLine(l:TimelineLine):string {
 return `${l.line}${l.count>1?` · ${l.count} times`:''}`;
}

/** The meta line under a title: "Done · 13:47", "Gas top-up 6 times" style folding included. */
export function metaLine(l:TimelineLine):string {
 const times=l.count>1?` · ${l.count} times`:'';
 return [`${l.line}${times}`,clock(l.time)].filter(Boolean).join(' · ');
}

/** "Goes ahead at 14:30 unless you reject it" / "Waits for you until 18:00". */
/** A time as the page shows it elsewhere: the clock today, else the day and the clock. */
const atTime=(unix:number,now:number)=>{const label=dayLabel(unix,now);return label==='Today'?clock(unix):`${label} ${clock(unix)}`;};
/** The item's title, with the time Orbit gives to tell same-titled items apart (title_at), in the page's own time format. */
export function needTitle(item:Pick<NeedItem,'title'|'title_at'>,now=Date.now()):string {
 const t=item.title_at;if(!t||typeof t.at_unix!=='number'||!Number.isFinite(t.at_unix))return item.title;
 return `${item.title} (${t.kind==='ended'?'ended':'ordered'} ${atTime(t.at_unix,now)})`;
}
export function reviewTiming(item:NeedItem,now=Date.now()):string|null {
 const r=item.review;if(!r)return null;
 const at=(unix:number)=>atTime(unix,now);
 if(r.mode==='veto_window'&&typeof r.resolve_after==='number')return `Goes ahead at ${at(r.resolve_after)} unless you reject it`;
 return `Waits for you until ${at(r.expires_unix)}`;
}

/** Needs-you counts for the filter chip. */
export function waitingCount(entries:TimelineEntry[]):number {return entries.filter(e=>e.category==='waiting').length;}

/** A transaction link from the record, only when it is a plain https explorer link. */
export function transactionLink(technical:unknown):string|null {
 const t=(technical as {transaction?:unknown}|null)?.transaction;
 if(typeof t!=='string')return null;
 try{const u=new URL(t);return u.protocol==='https:'&&!u.username&&!u.password?u.href:null;}catch{return null;}
}
