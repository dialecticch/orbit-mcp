// The Needs-you card on Overview: the same list and actions as NeedsYouList (reviews approved or rejected here,
// signatures opened, a hold lifted, a Safe-app change handed over, notices opening the page that fixes them).
// The record stays behind "Details".
import {useState} from 'react';
import type {NeedItem} from '../api';
import {chainName} from './ChainIcon';
import {NetworkIcon} from '../blocks/tokenIcons';
import {ReadableDetails} from './ReadableDetails';
import {needTitle,reviewTiming} from './timelineModel';
import type {NeedsYouAction,NeedsYouItem} from './homeModel';
import {pastWaiting,useReviewHold,useWithHeld} from './reviewHold';
import {BatchActions,HyperliquidActions,OPEN_LABELS,ResetAction,ReviewActions,hasDetails,hyperliquidKind,openTarget} from './NeedsYouList';

/** The network a task is on, with its mark, unless the title already names it. */
function OnNetwork({title,network}:{title:string;network?:string|null}) {
 if(!network)return null;
 const name=chainName(network);
 return title.includes(name)?null:<p className="v-need-net"><NetworkIcon chain={network} name={name}/>{name}</p>;
}

function ServerTask({item,held=false,primary,onPage,onChanged}:{item:NeedItem;held?:boolean;primary:boolean;onPage:(a:NeedsYouAction)=>void;onChanged:()=>void}) {
 const [open,setOpen]=useState(false);
 const hold=useReviewHold(item.review?.id??''),timing=pastWaiting(hold,held)?null:reviewTiming(item),own=item.page_action as NeedsYouItem['action'],target=own?null:openTarget(item);
 const look={v15:true,primary};
 // An alert or notice that carries its own answers keeps Open as the quiet way to everything else.
 const answersHere=hyperliquidKind(item)==='orders'||hyperliquidKind(item)==='notice';
 return <li className="v-need" data-need={item.id} data-kind={item.kind}>
  <div className="v-need-what">
   <h3>{needTitle(item)}</h3>
   <OnNetwork title={needTitle(item)} network={item.network}/>
   {item.detail&&<p>{item.detail}</p>}
   {timing&&<p>{timing}</p>}
   {hasDetails(item.technical)&&<button type="button" className="v-link v-need-more" aria-expanded={open} aria-label={`${open?'Hide details':'Details'}: ${needTitle(item)}`} onClick={()=>setOpen(o=>!o)}>{open?'Hide details':'Details'}</button>}
   {open&&<div className="v-need-details"><ReadableDetails value={item.technical}/></div>}
  </div>
  <div className="v-need-do">
   {item.kind==='review'&&item.review&&<ReviewActions item={item} held={held} onDone={onChanged} {...look}/>}
   {item.batch&&<BatchActions batch={item.batch} {...look}/>}
   {item.kind==='signature'&&item.proposal_id&&<button type="button" className={primary?'v-btn primary':'v-btn'} onClick={()=>onPage({kind:'proposal',id:item.proposal_id!})}>Review and sign</button>}
   {item.kind==='notice'&&item.reset_safe&&<ResetAction safe={item.reset_safe} onDone={onChanged} {...look}/>}
   <HyperliquidActions item={item} onDone={onChanged} {...look}/>
   {own&&<button type="button" className={primary?'v-btn primary':'v-btn'} onClick={()=>onPage(own.to)}>{own.label}</button>}
   {target&&<button type="button" className={primary&&!answersHere?'v-btn primary':'v-btn'} onClick={()=>onPage({kind:'open',to:target,safe:item.open_safe??null})}>{OPEN_LABELS[target]}</button>}
  </div>
 </li>;
}

/** How many tasks show before "Show N more". */
export const NEEDS_SHOWN=3;
export function NeedsYouCard({server,page,failed=false,onPage,onChanged}:{
 server:NeedItem[];page:NeedsYouItem[];
 /** The server's list couldn't be read; the page's own items still show. */
 failed?:boolean;
 onPage:(action:NeedsYouAction)=>void;onChanged:()=>void}) {
 const [all,setAll]=useState(false);
 const shown=useWithHeld(server);
 const tasks=[...shown.map(({item,held},i)=><ServerTask key={item.id} item={item} held={held} primary={i===0} onPage={onPage} onChanged={onChanged}/>),
  ...page.map((item,i)=><li key={item.id} className="v-need" data-need={item.id}>
   <div className="v-need-what"><h3>{item.title}</h3>{item.detail&&<p>{item.detail}</p>}</div>
   {item.action&&<div className="v-need-do"><button type="button" className={!shown.length&&i===0?'v-btn primary':'v-btn'} onClick={()=>onPage(item.action!.to)}>{item.action.label}</button></div>}
  </li>)];
 const rest=tasks.length-NEEDS_SHOWN;
 return <section className="v-card v-needs" aria-labelledby="v-needs-title" data-home-section="needs">
  <h2 id="v-needs-title" className="v-sr">Needs you</h2>
  {failed&&<p className="v-ov-warn" role="status"><span><i className="v-mark" aria-hidden="true"/>We couldn’t check what needs you just now.</span><button type="button" className="v-link" onClick={onChanged}>Try again</button></p>}
  <ul className="v-need-list">{all?tasks:tasks.slice(0,NEEDS_SHOWN)}</ul>
  {rest>0&&<button type="button" className="v-foot-btn" aria-expanded={all} onClick={()=>setAll(a=>!a)}>{all?'Show fewer':`Show ${rest} more`}</button>}
 </section>;
}

/** The bell's short list: the same items, each opening what fixes it (or Overview, where a review is decided). */
export function bellNeeds(server:NeedItem[],page:NeedsYouItem[],onPage:(a:NeedsYouAction)=>void,onOverview:()=>void):{title:string;onOpen:()=>void}[] {
 return [
  ...server.map(item=>{
   const target=openTarget(item);
   const own=item.page_action as NeedsYouItem['action'];
   return {title:needTitle(item),onOpen:own?()=>onPage(own.to):item.kind==='signature'&&item.proposal_id?()=>onPage({kind:'proposal',id:item.proposal_id!}):target?()=>onPage({kind:'open',to:target,safe:item.open_safe??null}):onOverview};
  }),
  ...page.map(item=>({title:item.title,onOpen:item.action?()=>onPage(item.action!.to):onOverview})),
 ];
}
