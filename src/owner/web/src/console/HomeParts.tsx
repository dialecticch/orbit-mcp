// The small building blocks Home and Agent share.
import type {ReactNode} from 'react';

import {Glyph} from '../components/Glyph';
export function SummaryCard({label,onOpen,children,tone}:{label:string;onOpen?:()=>void;children:ReactNode;tone?:'alert'}) {
 const body=<><span className="op-card-label">{label}</span>{children}</>;
 return onOpen
  ?<button type="button" className={`op-card${tone?` op-card-${tone}`:''}`} onClick={onOpen}>{body}</button>
  :<div className={`op-card${tone?` op-card-${tone}`:''}`}>{body}</div>;
}

export function HomeSection({title,seeAll,seeAllLabel='See all',children,id}:{title:string;seeAll?:()=>void;seeAllLabel?:string;children:ReactNode;id:string}) {
 return <section className="op-home-section" aria-labelledby={`op-home-${id}`} data-home-section={id}>
  <div className="op-home-section-head"><h2 id={`op-home-${id}`}>{title}</h2>{seeAll&&<button type="button" className="op-link" onClick={seeAll}>{seeAllLabel}{seeAllLabel==='See all'&&<span aria-hidden="true"> <Glyph c="→"/></span>}</button>}</div>
  {children}
 </section>;
}

/** A section that could not be read: one sentence, one action, nothing else changes. */
export function SectionTrouble({sentence,onRetry}:{sentence:string;onRetry:()=>void}) {
 return <p className="op-section-trouble" role="status">{sentence} <button type="button" className="op-link" onClick={onRetry}>Try again</button></p>;
}

export function NetworkTag({name}:{name:string|null}) {
 return name?<span className="op-tag">{name}</span>:null;
}
