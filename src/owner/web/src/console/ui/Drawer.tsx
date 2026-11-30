import {useEffect,useId,useRef,type KeyboardEvent,type ReactNode} from 'react';
import {Icon} from './icons';

const FOCUSABLE='a[href],button:not([disabled]),input:not([disabled]),select:not([disabled]),textarea:not([disabled]),[tabindex]:not([tabindex="-1"])';

/** A side panel over the page. Modal: Escape and the scrim close it, focus
 * moves into it on open, Tab stays inside, and focus goes back to whatever
 * opened it on close. Render it only while open. */
export function Drawer({title,onClose,children,footer}:{title:string;onClose:()=>void;children:ReactNode;footer?:ReactNode}) {
 const titleId=useId(),panel=useRef<HTMLElement>(null),close=useRef<HTMLButtonElement>(null);
 const onCloseRef=useRef(onClose);onCloseRef.current=onClose;
 useEffect(()=>{
  if(typeof document==='undefined')return;
  const opener=document.activeElement as HTMLElement|null;
  close.current?.focus?.();
  const onKey=(e:globalThis.KeyboardEvent)=>{if(e.key==='Escape'){e.stopPropagation();onCloseRef.current();}};
  document.addEventListener('keydown',onKey);
  return()=>{document.removeEventListener('keydown',onKey);opener?.focus?.();};
 },[]);
 const trap=(e:KeyboardEvent<HTMLElement>)=>{
  if(e.key!=='Tab'||!panel.current)return;
  const items=[...panel.current.querySelectorAll<HTMLElement>(FOCUSABLE)];
  if(!items.length)return;
  const first=items[0],last=items[items.length-1],active=typeof document==='undefined'?null:document.activeElement;
  if(e.shiftKey&&active===first){e.preventDefault();last.focus();}
  else if(!e.shiftKey&&active===last){e.preventDefault();first.focus();}
 };
 return <>
  <div className="v-scrim" onClick={onClose} aria-hidden="true"/>
  <aside ref={panel} className="v-drawer" role="dialog" aria-modal="true" aria-labelledby={titleId} onKeyDown={trap}>
   <div className="v-drawer-head"><h2 id={titleId}>{title}</h2><button ref={close} type="button" className="v-icon-btn" onClick={onClose} aria-label="Close"><Icon name="close"/></button></div>
   <div className="v-drawer-body">{children}</div>
   {footer&&<div className="v-drawer-foot">{footer}</div>}
  </aside>
 </>;
}
