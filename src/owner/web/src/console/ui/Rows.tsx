// A page of topics: a name and one sentence on the left, rows on the right. A row is one line with its value and opens
// in place. What is inside is mounted only while it is open, so a closed row reads nothing.
import {useEffect,useId,useState,type ReactNode} from 'react';
import {Icon} from './icons';
import './rows.css';

/** 'todo': something for the person to do or look at. 'ok': checked and fine. */
export type RowMark='todo'|'ok';

export function Topic({id,title,note,level=2,children}:{id:string;title:string;note?:ReactNode;/** 3 inside a part with its own heading. */level?:2|3;children:ReactNode}) {
 const H=level===3?'h3':'h2';
 return <section className="v-topic" aria-labelledby={id}>
  <div className="v-topic-head"><H id={id}>{title}</H>{note&&<p>{note}</p>}</div>
  <div className="v-rowcard">{children}</div>
 </section>;
}
function Label({id,icon,label,sub}:{id:string;icon?:ReactNode;label:ReactNode;sub?:ReactNode}) {
 return <span className={icon?'v-rl with-icon':'v-rl'}>{icon}<span>{label}{sub&&<small id={`${id}-sub`}>{sub}</small>}</span></span>;
}
function Value({value,mark}:{value?:ReactNode;mark?:RowMark}) {
 return <span className={mark==='todo'?'v-rv todo':'v-rv'}>{mark&&value&&<i className={mark==='ok'?'v-mark ok':'v-mark'} aria-hidden="true"/>}{value}</span>;
}
export function Row({id,label,sub,icon,value,mark,open,onToggle,children}:{id:string;label:ReactNode;sub?:ReactNode;icon?:ReactNode;value?:ReactNode;mark?:RowMark;open:boolean;onToggle:(id:string)=>void;children?:ReactNode}) {
 const body=useId();
 return <div className={open?'v-r open':'v-r'} data-row={id}>
  <button type="button" className="v-rh" aria-expanded={open} aria-controls={open?body:undefined} onClick={()=>onToggle(id)}><Label id={id} icon={icon} label={label} sub={sub}/><Value value={value} mark={mark}/><Icon name="chev" className="v-icon v-rchev"/></button>
  {open&&<div className="v-rb" id={body}>{children}</div>}
 </div>;
}
/** Equal rows in one. Open when something in it needs the person; otherwise as they left it. */
export function RowGroup({id,label,value,needsYou=false,startOpen=false,children}:{id:string;label:ReactNode;value?:ReactNode;needsYou?:boolean;/** A link led to a row inside. */startOpen?:boolean;children:ReactNode}) {
 const [open,setOpen]=useState(needsYou||startOpen);
 const body=useId();
 useEffect(()=>{if(needsYou||startOpen)setOpen(true);},[needsYou,startOpen]);
 return <div className={open?'v-r open':'v-r'} data-row={id}>
  <button type="button" className="v-rh" aria-expanded={open} aria-controls={open?body:undefined} onClick={()=>setOpen(o=>!o)}><Label id={id} label={label}/><Value value={value} mark={needsYou?'todo':undefined}/><Icon name="chev" className="v-icon v-rchev"/></button>
  {open&&<div className="v-rkids" id={body}>{children}</div>}
 </div>;
}
export function LinkRow({id,label,sub,icon,onClick}:{id:string;label:ReactNode;sub?:ReactNode;icon?:ReactNode;onClick:()=>void}) {
 return <div className="v-r" data-row={id}><button type="button" className="v-rh" onClick={onClick}><Label id={id} icon={icon} label={label} sub={sub}/><span/><Icon name="chev" className="v-icon v-rgo"/></button></div>;
}
export function ToggleRow({id,label,sub,checked,disabled,onChange}:{id:string;label:string;sub?:ReactNode;checked:boolean;disabled?:boolean;onChange:(on:boolean)=>void}) {
 return <div className="v-r" data-row={id}><div className="v-rh plain"><Label id={id} label={label} sub={sub}/>
  <button type="button" className="v-toggle" role="switch" aria-checked={checked} aria-label={label} aria-describedby={sub?`${id}-sub`:undefined} disabled={disabled} onClick={()=>onChange(!checked)}/></div></div>;
}
/** The buttons of an open row. */
export function Do({children}:{children:ReactNode}) {return <div className="v-do">{children}</div>;}
/** A full address on one line, with Copy and the block explorer. */
export function FullAddress({value,name,href}:{value:string;name:string;href?:string|null}) {
 const [said,setSaid]=useState<string|null>(null);
 return <><p className="v-address">{value}</p><Do>
  <button type="button" className="v-btn" aria-label={`Copy address: ${name}`} onClick={()=>{Promise.resolve().then(()=>navigator.clipboard.writeText(value)).then(()=>setSaid('Address copied'),()=>setSaid('Copy failed.'));}}><Icon name={said==='Address copied'?'check':'copy'}/>Copy address</button>
  {href&&<a className="v-btn" href={href} target="_blank" rel="noreferrer"><Icon name="out"/>View on block explorer</a>}
 </Do><span className="v-sr" role="status">{said}</span></>;
}
