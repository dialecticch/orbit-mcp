import type {LinePoint} from './LineChart';
import {usd} from './format';

/** The overview's small line: no axes, no pointer, one label for screen readers. `endLabel` is "Now", or the time of the
 * last known value when the balance couldn't be read. Captions are props, because the owner approves the words. */
export function Sparkline({points,label,startCaption,endLabel='Now'}:{points:LinePoint[];label:string;startCaption?:string;endLabel?:string}) {
 if(points.length<2)return null;
 const v=points.map(p=>p.value),lo=Math.min(...v),hi=Math.max(...v),span=hi-lo||1,last=points.length-1;
 const xy=points.map((p,k)=>`${(k/last*100).toFixed(2)},${(96-(p.value-lo)/span*92).toFixed(2)}`).join(' L');
 return <figure className="b-spark" role="img" aria-label={`${label}: ${usd(points[0].value,false)} → ${usd(points[last].value,false)}`}>
  <svg viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">
   <path className="area" d={`M${xy} L100,100 L0,100Z`}/><path className="line" d={`M${xy}`} vectorEffect="non-scaling-stroke"/>
  </svg>
  <figcaption aria-hidden="true"><span>{startCaption??points[0].label}</span><span>{endLabel}</span></figcaption>
 </figure>;
}
