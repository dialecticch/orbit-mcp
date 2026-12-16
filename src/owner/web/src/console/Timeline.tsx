// The styled Activity timeline: a status mark, a plain title with a small network tag, one meta line, and the record
// behind "details".
import {useState} from 'react';
import type {TimelineEntry} from '../api';
import {chainName} from './ChainIcon';
import {ReadableDetails} from './ReadableDetails';
import {clock,reasonLine,transactionLink,type TimelineDay,type TimelineLine} from './timelineModel';

const MARK:Record<TimelineEntry['category'],string>={done:'',waiting:'!',stopped:'',failed:'',progress:'…',payment:'',info:'·'};

function Details({line,onClear}:{line:TimelineLine;onClear?:(ids:string[])=>Promise<void>}) {
 const [open,setOpen]=useState(false),[busy,setBusy]=useState(false),[failed,setFailed]=useState(false);
 const link=transactionLink(line.technical);
 return <>
  <button type="button" className="op-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>details</button>
  {open&&<div className="op-tl-details" data-details={line.id}>
   {link&&<p><a href={link} target="_blank" rel="noreferrer noopener" className="op-link">See the transaction</a></p>}
   {line.technical!=null&&<ReadableDetails value={line.technical}/>}
   {onClear&&line.clearIds.length>0&&<p className="op-tl-clear">
    <span>This didn’t go through and can’t run again. Clear it so it no longer counts as unfinished; it stays in your history.</span>
    <button type="button" className="op-link" disabled={busy} onClick={()=>{setBusy(true);setFailed(false);onClear(line.clearIds).catch(()=>setFailed(true)).finally(()=>setBusy(false));}}>{busy?'Clearing…':line.count>1?`Clear these ${line.count}`:'Clear'}</button>
    {failed&&<span role="alert" className="op-error-line">Nothing changed. Try again.</span>}
   </p>}
  </div>}
 </>;
}

/** One line: time · status dot ·
 * title with a short reason · the action on the right. Details open below. */
export function TimelineLineView({line,onReview,onClear}:{line:TimelineLine;onReview?:()=>void;onClear?:(ids:string[])=>Promise<void>}) {
 const network=line.network?chainName(line.network):null;
 return <li className="op-tl-line" data-category={line.category} data-line={line.id}>
  <span className="op-tl-time">{clock(line.time)}</span>
  <span className="op-mark" aria-hidden="true" data-mark={line.category==='done'||line.category==='payment'?'done':line.category==='stopped'||line.category==='failed'?'cross':undefined}>{MARK[line.category]}</span>
  <div className="op-tl-body">
   <div className="op-tl-title"><strong>{line.title}</strong>{network&&<span className="op-tag">{network}</span>}<span className="op-tl-meta">{reasonLine(line)}</span> <Details line={line} onClear={onClear}/></div>
  </div>
  <span className="op-tl-end">{line.review_id&&onReview&&<button type="button" className="op-link" onClick={onReview}>Review</button>}</span>
 </li>;
}

export function TimelineDays({days,onReview,onClear}:{days:TimelineDay[];onReview?:()=>void;onClear?:(ids:string[])=>Promise<void>}) {
 return <div className="op-timeline">{days.map(day=><section key={day.key} aria-label={day.label}>
  <h3 className="op-tl-day">{day.label}</h3>
  <ol className="op-tl-list">{day.lines.map(l=><TimelineLineView key={l.id} line={l} onReview={onReview} onClear={onClear}/>)}</ol>
 </section>)}</div>;
}

/** Home's short list: the same lines, no day headings. */
export function TimelineShort({days,onReview}:{days:TimelineDay[];onReview?:()=>void}) {
 return <ol className="op-tl-list">{days.flatMap(d=>d.lines).map(l=><TimelineLineView key={l.id} line={l} onReview={onReview}/>)}</ol>;
}
