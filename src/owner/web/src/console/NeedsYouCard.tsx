// The Needs-you card on Overview: the same list and actions as NeedsYouList (reviews approved or rejected here,
// signatures opened, a hold lifted, a Safe-app change handed over, notices opening the page that fixes them).
// The record stays behind "Details".
import {useState} from 'react';
import type {NeedItem} from '../api';
import {chainName} from './ChainIcon';
import {ReadableDetails} from './ReadableDetails';
import {reviewTiming} from './timelineModel';
import type {NeedsYouAction,NeedsYouItem} from './homeModel';
import {BatchActions,OPEN_LABELS,ResetAction,ReviewActions,hasDetails,openTarget} from './NeedsYouList';

function ServerTask({item,primary,onPage,onChanged}:{item:NeedItem;primary:boolean;onPage:(a:NeedsYouAction)=>void;onChanged:()=>void}) {
 const [open,setOpen]=useState(false);
 const timing=reviewTiming(item),network=item.network?chainName(item.network):null,target=openTarget(item);
 const look={v15:true,primary};
 return <li className="v-task" data-need={item.id} data-kind={item.kind}>
  <div className="v-task-what">
   <h3>{item.title}{network&&<span className="v-task-net"> · {network}</span>}</h3>
   {item.detail&&<p>{item.detail}</p>}
   {timing&&<p>{timing}</p>}
   {hasDetails(item.technical)&&<button type="button" className="v-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>{open?'Hide details':'Details'}</button>}
   {open&&<div className="v-task-details"><ReadableDetails value={item.technical}/></div>}
  </div>
  <div className="v-task-side">
   {item.kind==='review'&&item.review&&<ReviewActions item={item} onDone={onChanged} {...look}/>}
   {item.batch&&<BatchActions batch={item.batch} {...look}/>}
   {item.kind==='signature'&&item.proposal_id&&<button type="button" className={primary?'v-btn primary':'v-btn'} onClick={()=>onPage({kind:'proposal',id:item.proposal_id!})}>Review and sign</button>}
   {item.kind==='notice'&&item.reset_safe&&<ResetAction safe={item.reset_safe} onDone={onChanged} {...look}/>}
   {target&&<button type="button" className={primary?'v-btn primary':'v-btn'} onClick={()=>onPage({kind:'open',to:target,safe:item.open_safe??null})}>{OPEN_LABELS[target]}</button>}
  </div>
 </li>;
}

export function NeedsYouCard({server,page,failed=false,onPage,onChanged}:{
 server:NeedItem[];page:NeedsYouItem[];
 /** The server's list couldn't be read; the page's own items still show. */
 failed?:boolean;
 onPage:(action:NeedsYouAction)=>void;onChanged:()=>void}) {
 return <section className="v-card v-needs v-span-3" aria-labelledby="v-needs-title" data-home-section="needs">
  <div className="v-card-head"><h2 id="v-needs-title">Needs you</h2></div>
  {failed&&<div className="v-fail" role="status"><span>We couldn’t check what needs you just now.</span><button type="button" className="v-link" onClick={onChanged}>Try again</button></div>}
  <ul className="v-tasks">
   {server.map((item,i)=><ServerTask key={item.id} item={item} primary={i===0} onPage={onPage} onChanged={onChanged}/>)}
   {page.map((item,i)=><li key={item.id} className="v-task" data-need={item.id}>
    <div className="v-task-what"><h3>{item.title}</h3>{item.detail&&<p>{item.detail}</p>}</div>
    {item.action&&<div className="v-task-side"><button type="button" className={!server.length&&i===0?'v-btn primary':'v-btn'} onClick={()=>onPage(item.action!.to)}>{item.action.label}</button></div>}
   </li>)}
  </ul>
 </section>;
}

/** The bell's short list: the same items, each opening what fixes it (or Overview, where a review is decided). */
export function bellNeeds(server:NeedItem[],page:NeedsYouItem[],onPage:(a:NeedsYouAction)=>void,onOverview:()=>void):{title:string;onOpen:()=>void}[] {
 return [
  ...server.map(item=>{
   const target=openTarget(item);
   return {title:item.title,onOpen:item.kind==='signature'&&item.proposal_id?()=>onPage({kind:'proposal',id:item.proposal_id!}):target?()=>onPage({kind:'open',to:target,safe:item.open_safe??null}):onOverview};
  }),
  ...page.map(item=>({title:item.title,onOpen:item.action?()=>onPage(item.action!.to):onOverview})),
 ];
}
