import {useState,type KeyboardEvent,type PointerEvent} from 'react';
import {usd} from './format';

/** One reading: `label` says when, `value` is in dollars. Oldest first; the last one is now. */
export interface LinePoint {label:string;value:number}

const nice=(x:number)=>{const p=10**Math.floor(Math.log10(x));return [1,2,2.5,5,10].map(m=>m*p).find(v=>v>=x)!;};
/** Round gridlines that hold every value. Exported for tests. */
export function scale(values:number[]):{lo:number;hi:number;ticks:number[];step:number} {
 const mn=Math.min(...values),mx=Math.max(...values),step=nice((mx-mn)/2.2||Math.abs(mx)/10||1);
 const lo=Math.floor(mn/step)*step;let hi=Math.ceil(mx/step)*step;if(hi===lo)hi=lo+step;
 const ticks:number[]=[];for(let v=lo;v<=hi+step/2;v+=step)ticks.push(+v.toFixed(8));
 return {lo,hi,ticks,step};
}

/** Value over time as a line. Keyboard: the chart is one slider stop; Left and Right step through the readings,
 * Home and End jump to the first and the last. Screen readers hear the reading as the slider's value, and a
 * short sentence with the start, the end, the low and the high. */
/** `endLabel`: "Now", or the time of the last known value when the balance couldn't be read. */
export function LineChart({points,label='Value over time',note,endLabel='Now'}:{points:LinePoint[];label?:string;note?:string;endLabel?:string}) {
 const [k,setK]=useState<number|null>(null);
 if(points.length<2)return <p className="b-line-empty">{note??'Not enough history yet.'}</p>;
 const vals=points.map(p=>p.value),{lo,hi,ticks,step}=scale(vals),last=points.length-1;
 const y=(v:number)=>100-(v-lo)/(hi-lo)*100,x=(i:number)=>i/last*100;
 const pts=points.map((p,i)=>`${x(i).toFixed(2)},${y(p.value).toFixed(2)}`).join(' L');
 const cents=step<1;
 const at=k??last,now=at===last;
 const end=endLabel==='Now'?'now':endLabel;
 const text=(i:number)=>`${usd(points[i].value,true)}, ${i===last?end:points[i].label}`;
 const low=Math.min(...vals),high=Math.max(...vals);
 const say=`${label}: ${usd(points[0].value,true)} on ${points[0].label}, ${usd(points[last].value,true)} ${endLabel==='Now'?'now':`at ${endLabel}`}. Lowest ${usd(low,true)}, highest ${usd(high,true)}.`;
 const go=(i:number)=>setK(Math.max(0,Math.min(last,i)));
 const key=(e:KeyboardEvent<HTMLDivElement>)=>{
  const n={ArrowLeft:at-1,ArrowDown:at-1,ArrowRight:at+1,ArrowUp:at+1,PageDown:at-10,PageUp:at+10,Home:0,End:last}[e.key];
  if(n!==undefined){e.preventDefault();go(n);}
 };
 const hover=(e:PointerEvent<HTMLDivElement>)=>{const r=e.currentTarget.getBoundingClientRect();if(r.width>0)go(Math.round((e.clientX-r.left)/r.width*last));};
 const f=at/last,edge=f<.12?'left':f>.88?'right':'mid';
 return <figure className="b-line">
  <div className="b-plot" tabIndex={0} role="slider" aria-label={label} aria-valuemin={0} aria-valuemax={last} aria-valuenow={at} aria-valuetext={text(at)}
   onKeyDown={key} onPointerMove={hover} onPointerLeave={()=>setK(null)} onBlur={()=>setK(null)} onFocus={e=>{if(e.currentTarget.matches?.(':focus-visible'))setK(last);}}>
   <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
    {ticks.map(v=><line key={v} className="grid" x1="0" x2="100" y1={y(v).toFixed(2)} y2={y(v).toFixed(2)} vectorEffect="non-scaling-stroke"/>)}
    <path className="area" d={`M${pts} L100,100 L0,100Z`}/>
    <path className="line" d={`M${pts}`} vectorEffect="non-scaling-stroke"/>
   </svg>
   {ticks.map(v=><span key={v} className="b-axis y" style={{top:`${y(v)}%`}} aria-hidden="true">{usd(v,cents)}</span>)}
   {k!==null&&<div aria-hidden="true">
    <i className="b-hair" style={{left:`${f*100}%`}}/>
    <i className="b-knob" style={{left:`${f*100}%`,top:`${y(points[at].value)}%`}}/>
    <div className={`b-tip ${edge}`} style={{left:`${f*100}%`}}><b>{usd(points[at].value,true)}</b>{now?endLabel:points[at].label}</div>
   </div>}
  </div>
  <div className="b-axis x" aria-hidden="true"><span>{points[0].label}</span><span>{endLabel}</span></div>
  <figcaption className="b-sr">{say}</figcaption>
  {note?<p className="b-fine">{note}</p>:null}
 </figure>;
}
