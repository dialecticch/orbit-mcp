import {useRef,useState,type CSSProperties,type KeyboardEvent,type ReactNode} from 'react';
import {arcPath} from './Sunburst';
import {share,usd} from './format';

/** One slice. `color` is fixed per entity, never per rank. `mark` is an optional icon in the legend (e.g. a NetworkIcon). */
export interface RingPart {key:string;label:string;value:number;color:string;mark?:ReactNode}

const TAU=Math.PI*2;
/** A small single ring ("By type", "By network") with its legend. The same keyboard and screen-reader behaviour as the
 * Sunburst: one Tab stop, arrows/Home/End move, Enter or Space pins, Escape clears; the picture has one summary label. */
export function Ring({title,parts,total:given}:{title:string;parts:RingPart[];total?:number}) {
 const shown=parts.filter(p=>p.value>0),total=given??shown.reduce((a,p)=>a+p.value,0);
 const [lit,setLit]=useState<string|null>(null),[pin,setPin]=useState<string|null>(null),[cur,setCur]=useState(0);
 const list=useRef<HTMLUListElement>(null);
 const id=lit??pin,active=shown.find(p=>p.key===id);
 let at=0;
 const arcs=shown.map(p=>{const e=at+p.value/total*TAU,d=arcPath(62,54,at,e,shown.length>1?1:.01);at=e;return {p,d};});
 const move=(e:KeyboardEvent<HTMLButtonElement>,k:number)=>{
  if(e.key==='Escape'){setPin(null);setLit(null);return;}
  const n={ArrowDown:k+1,ArrowRight:k+1,ArrowUp:k-1,ArrowLeft:k-1,Home:0,End:shown.length-1}[e.key];
  if(n===undefined)return;
  e.preventDefault();const to=Math.max(0,Math.min(shown.length-1,n));setCur(to);
  list.current?.querySelectorAll<HTMLButtonElement>('button')[to]?.focus();
 };
 return <div className={id?'b-ring b-sun focusing':'b-ring b-sun'}>
  <div className="b-ring-fig" onPointerLeave={()=>setLit(null)}>
   <svg viewBox="0 0 124 124" role="img" aria-label={`${title}: ${shown.map(p=>`${p.label} ${share(p.value,total)}`).join(', ')||'nothing yet'}`}>
    {arcs.map(({p,d})=><path key={p.key} data-seg={p.key} className={p.key===id?'on self':undefined} d={d} fill="none" stroke={p.color} strokeWidth={13}
     style={{'--w':'17px'} as CSSProperties} onPointerEnter={e=>{if(e.pointerType!=='touch')setLit(p.key);}} onClick={()=>setPin(x=>x===p.key?null:p.key)}/>)}
   </svg>
   <div className="b-mid" aria-hidden="true">{active?<><b>{share(active.value,total)}</b><span>{active.label}</span></>:<span className="ttl">{title}</span>}</div>
  </div>
  <ul ref={list} aria-label={title}>
   {shown.map((p,k)=><li key={p.key}><button type="button" className={['b-dl',p.key===id?'on':''].filter(Boolean).join(' ')} aria-pressed={pin===p.key} tabIndex={k===cur?0:-1}
    onClick={()=>{setPin(x=>x===p.key?null:p.key);setCur(k);}} onKeyDown={e=>move(e,k)}
    onFocus={()=>{setLit(p.key);setCur(k);}} onBlur={()=>setLit(l=>l===p.key?null:l)}
    onPointerEnter={e=>{if(e.pointerType!=='touch')setLit(p.key);}} onPointerLeave={()=>setLit(null)}>
    <i style={{background:p.color}}/><span className="nm">{p.mark}<span>{p.label}</span></span><span>{usd(p.value)}</span><span className="pc">{share(p.value,total)}</span>
   </button></li>)}
  </ul>
 </div>;
}
