import {useState} from 'react';

/** One slice. `color` is fixed per entity (never per rank): use TYPE_COLORS
 * for asset types and NETWORK_COLORS for networks, in a stable order. */
export interface DonutPart {key:string;label:string;value:number;color:string}
/** Asset types: the validated categorical set. */
export const TYPE_COLORS=['var(--c1)','var(--c2)','var(--c3)','var(--c4)','var(--c5)'] as const;
/** Networks: the validated grey slots. */
export const NETWORK_COLORS=['var(--g1)','var(--g2)','var(--g3)'] as const;

const usd=(n:number)=>'$'+n.toLocaleString('en-US',{maximumFractionDigits:0});
/** Whole percent; a slice that is there but under 1% says so rather than 0%. */
export function shareText(value:number,total:number):string {
 if(!(total>0)||!(value>0))return '0%';
 const pct=value/total*100;
 return pct<1?'<1%':`${Math.round(pct)}%`;
}

const R=54,C=2*Math.PI*R,GAP=2,STROKE=14;
/** A thin ring from 12 o'clock with 2px gaps, and a legend that carries
 * the name, value and share. Hovering or focusing a legend row (or hovering
 * a slice) highlights the pair and puts the share in the centre. */
export function Donut({id,title,parts,total,format=usd}:{id:string;title:string;parts:readonly DonutPart[];total?:number;format?:(value:number)=>string}) {
 const [on,setOn]=useState<string|null>(null);
 const shown=parts.filter(p=>p.value>0);
 const sum=total??shown.reduce((a,p)=>a+p.value,0);
 let offset=0;
 const arcs=shown.map(p=>{
  const len=sum>0?p.value/sum*C:0;
  const arc={p,dash:`${Math.max(len-GAP,0.5)} ${C}`,offset:-offset};
  offset+=len;
  return arc;
 });
 const active=on?shown.find(p=>p.key===on):undefined;
 const summary=`${title}: ${shown.map(p=>`${p.label} ${shareText(p.value,sum)}`).join(', ')||'nothing yet'}`;
 return <div className={active?'v-donut is-hover':'v-donut'} data-donut={id} onMouseLeave={()=>setOn(null)}>
  <div className="v-donut-fig">
   <svg viewBox="0 0 140 140" role="img" aria-label={summary}>
    <g transform="rotate(-90 70 70)">
     {arcs.map(({p,dash,offset})=><circle key={p.key} className={on===p.key?'v-seg-arc on':'v-seg-arc'} data-seg={`${id}:${p.key}`} cx="70" cy="70" r={R} fill="none" stroke={p.color} strokeWidth={STROKE} strokeDasharray={dash} strokeDashoffset={offset} onMouseEnter={()=>setOn(p.key)}>
      <title>{`${p.label}: ${format(p.value)} (${shareText(p.value,sum)})`}</title>
     </circle>)}
    </g>
   </svg>
   <div className="v-donut-c" aria-hidden="true"><span className="v">{active?shareText(active.value,sum):title}</span><span className="l">{active?.label??''}</span></div>
  </div>
  <ul className="v-legend" aria-label={title}>
   {shown.map(p=><li key={p.key} tabIndex={0} className={on===p.key?'on':undefined} data-seg={`${id}:${p.key}`} onMouseEnter={()=>setOn(p.key)} onFocus={()=>setOn(p.key)} onBlur={()=>setOn(c=>c===p.key?null:c)}>
    <i style={{background:p.color}} aria-hidden="true"/><span className="name">{p.label}</span><span className="v-num">{format(p.value)}</span><span className="v-num pct">{shareText(p.value,sum)}</span>
   </li>)}
  </ul>
 </div>;
}
