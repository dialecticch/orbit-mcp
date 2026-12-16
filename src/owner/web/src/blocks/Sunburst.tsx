import {useMemo,useRef,useState,type CSSProperties,type KeyboardEvent,type ReactNode} from 'react';
import {TokenIcon,type TokenRef} from './tokenIcons';
import {share,usd} from './format';

import {Glyph} from '../components/Glyph';
/** One holding in the outer ring. Places of the same token share its colour in fading shades. */
export interface SunItem {key:string;label:string;detail?:string;value:number;color:string;token?:TokenRef;approx?:boolean}
/** One asset type in the inner ring, e.g. Dollars or Crypto. `color` is fixed per type, never per rank. */
export interface SunGroup {key:string;label:string;color:string;items:SunItem[]}

const TAU=Math.PI*2;
interface Arc {seg:string;d:string;color:string;width:number;opacity:number}
/** An SVG arc from angle a0 to a1 (0 = 12 o'clock) with a small gap at each end. */
export function arcPath(c:number,r:number,a0:number,a1:number,gap:number):string {
 let x=a0+gap/r,y=a1-gap/r;
 if(y<=x){const m=(a0+a1)/2;x=m-.004;y=m+.004;}
 if(y-x>=TAU-1e-6)y=x+TAU-1e-3;
 const p=(a:number)=>`${(c+r*Math.sin(a)).toFixed(2)} ${(c-r*Math.cos(a)).toFixed(2)}`;
 return `M${p(x)} A${r} ${r} 0 ${y-x>Math.PI?1:0} 1 ${p(y)}`;
}
/** 1 for the first place of a token, fading for each further place of the same token. */
function shades(items:SunItem[]):number[] {
 const n:Record<string,number>={},seen:Record<string,number>={};
 for(const i of items)n[i.color]=(n[i.color]??0)+1;
 return items.map(i=>{const q=seen[i.color]=(seen[i.color]??-1)+1;return 1-q*Math.min(.16,.62/Math.max(1,n[i.color]-1));});
}

/** Two rings: asset types inside, each holding outside, with a legend that names everything.
 * Keyboard: Tab reaches the legend once; arrows, Home and End move; Enter or Space pins a row; Escape clears.
 * Screen readers: the picture has one summary label; each legend row is a button that reads name, value and share. */
export function Sunburst({title='What you hold',groups,total:given,totalLabel='Total value',approx=false}:{
 title?:string;groups:SunGroup[];total?:number;totalLabel?:string;approx?:boolean;
}) {
 const shown=useMemo(()=>groups.map(g=>({...g,items:g.items.filter(i=>i.value>0)})).filter(g=>g.items.length>0),[groups]);
 const total=given??shown.reduce((a,g)=>a+g.items.reduce((b,i)=>b+i.value,0),0);
 const [lit,setLit]=useState<string|null>(null),[pin,setPin]=useState<string|null>(null),[cur,setCur]=useState(0);
 const legend=useRef<HTMLDivElement>(null);
 const id=lit??pin;
 const rows:{seg:string;label:string;value:number}[]=[];
 const inner:Arc[]=[],outer:Arc[]=[];
 let at=0;
 for(const g of shown){
  const gv=g.items.reduce((a,i)=>a+i.value,0),end=at+gv/total*TAU;
  rows.push({seg:g.key,label:g.label,value:gv});
  inner.push({seg:g.key,d:arcPath(120,104,at,end,1.1),color:g.color,width:24,opacity:1});
  let b=at;const sh=shades(g.items);
  g.items.forEach((i,n)=>{
   const f=b+i.value/total*TAU,seg=`${g.key}:${i.key}`;
   rows.push({seg,label:i.label,value:i.value});
   outer.push({seg,d:arcPath(120,79,b,f,.7),color:i.color,width:16,opacity:sh[n]});
   b=f;
  });
  at=end;
 }
 const on=(seg:string)=>!!id&&(seg===id||seg.startsWith(id+':')||id.startsWith(seg+':'));
 const cls=(seg:string)=>[on(seg)?'on':'',seg===id?'self':''].filter(Boolean).join(' ')||undefined;
 const mid=rows.find(r=>r.seg===id);
 const summary=`${title}: ${shown.map(g=>`${g.label} ${share(g.items.reduce((a,i)=>a+i.value,0),total)}`).join(', ')||'nothing yet'}`;
 const move=(e:KeyboardEvent<HTMLButtonElement>,k:number)=>{
  const n={ArrowDown:k+1,ArrowRight:k+1,ArrowUp:k-1,ArrowLeft:k-1,Home:0,End:rows.length-1}[e.key];
  if(e.key==='Escape'){setPin(null);setLit(null);return;}
  if(n===undefined)return;
  e.preventDefault();const to=Math.max(0,Math.min(rows.length-1,n));setCur(to);
  legend.current?.querySelectorAll<HTMLButtonElement>('button[data-seg]')[to]?.focus();
 };
 let k=-1;
 const button=(seg:string,body:ReactNode,className:string)=>{const idx=++k;return <button type="button" className={[className,cls(seg)].filter(Boolean).join(' ')} data-seg={seg}
  aria-pressed={pin===seg} tabIndex={idx===cur?0:-1}
  onClick={()=>{setPin(p=>p===seg?null:seg);setCur(idx);}} onKeyDown={e=>move(e,idx)}
  onFocus={()=>{setLit(seg);setCur(idx);}} onBlur={()=>setLit(l=>l===seg?null:l)}
  onPointerEnter={e=>{if(e.pointerType!=='touch')setLit(seg);}} onPointerLeave={()=>setLit(null)}>{body}</button>;};
 return <div className={id?'b-sun focusing':'b-sun'}>
  <div className="b-sun-fig" onPointerLeave={()=>setLit(null)}>
   <svg viewBox="0 0 240 240" role="img" aria-label={summary}
    onPointerOver={e=>{const s=(e.target as Element).getAttribute?.('data-seg');if(s&&e.pointerType!=='touch')setLit(s);}}
    onClick={e=>{const s=(e.target as Element).getAttribute?.('data-seg');if(s)setPin(p=>p===s?null:s);}}>
    {[...inner,...outer].map(a=><path key={a.seg} data-seg={a.seg} className={cls(a.seg)} d={a.d} fill="none" stroke={a.color} strokeOpacity={a.opacity.toFixed(2)} strokeWidth={a.width} style={{'--w':`${a.width+4}px`} as CSSProperties}/>)}
   </svg>
   <div className="b-mid" aria-hidden="true">
    {mid?<><b>{share(mid.value,total)}</b><span>{mid.label}</span><span>{usd(mid.value)}</span></>
     :<><span>{totalLabel}</span><b>{approx&&<><Glyph c="≈"/>{' '}</>}{usd(total,false)}</b></>}
   </div>
  </div>
  <div className="b-sun-leg" ref={legend} aria-label={title} role="group">
   {shown.map(g=>{const gv=g.items.reduce((a,i)=>a+i.value,0),sh=shades(g.items);return <div className="b-cls" key={g.key}>
    <h3>{button(g.key,<><i style={{background:g.color}}/><b>{g.label}</b><span>{usd(gv)}</span><span className="pc">{share(gv,total)}</span></>,'b-lh')}</h3>
    <ul>{g.items.map((i,n)=><li key={i.key}>{button(`${g.key}:${i.key}`,<>
     <i style={{background:i.color,opacity:sh[n]}}/>{i.token?<TokenIcon token={i.token} size="sm"/>:<span/>}
     <span className="nm"><b>{i.label}</b> {i.detail?<small>{i.detail}</small>:null}</span>
     <span>{i.approx&&<><Glyph c="≈"/>{' '}</>}{usd(i.value)}</span><span className="pc">{share(i.value,total)}</span></>,'b-li')}</li>)}</ul>
   </div>;})}
  </div>
 </div>;
}
