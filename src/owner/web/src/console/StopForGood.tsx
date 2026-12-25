// Stop for good (#143): removes Orbit's keys from a wallet, one network at a time. Orbit only
// prepares the change; the owner approves it once in the Safe app and then checks here. Every
// sentence and button label is the server's (src/owner/stop_for_good_route.rs).
import {useEffect,useRef,useState} from 'react';
import {getStopForGood,postStopForGood,type StopForGoodView} from '../api';
import {BatchActions} from './NeedsYouList';
import {onchainFailure,PAGE_EXPIRED,PAUSE_UNCONFIRMED} from './OnchainPause';
import {NetworkIcon} from '../blocks/tokenIcons';
import {Do,Notice,Row,Topic,type RowMark} from './ui';

export const CHECK_AGAIN='Check again',PREPARE_AGAIN='Prepare it again';
/** The one line this page adds: the box under the server's "Tick the box to remove them too." */
export const OTHERS_TOO='Remove these keys too';
export const STOP_UNREAD='We couldn’t read your wallets just now.';

type Batch=NonNullable<StopForGoodView['batch']>;
interface One {view:StopForGoodView;batch:Batch|null;busy:boolean;failed:string|null;others:boolean}

/** A row's mark: waiting for the owner, or finished. */
export function stopMark(v:StopForGoodView):RowMark|undefined {
 if(v.state==='done')return 'ok';
 return v.state==='waiting'||v.state==='checking'?'todo':undefined;
}

/** The buttons a check result offers; a module still waiting or unchecked offers Check again. */
export function stopButtons(v:StopForGoodView):string[] {
 if(v.state==='waiting')return [CHECK_AGAIN];
 if(v.state!=='checking')return [];
 const out=new Set<string>();
 if(v.module&&v.module.state!=='done')out.add(CHECK_AGAIN);
 for(const b of v.hyperliquid?.buttons??[])if(b===CHECK_AGAIN||b===PREPARE_AGAIN)out.add(b);
 return [...out];
}

/** Reads every network's view and runs prepare / check for one wallet at a time. */
export function useStopForGood(read=getStopForGood,send=postStopForGood) {
 const [rows,setRows]=useState<Record<string,One>|null>(null),[order,setOrder]=useState<string[]>([]);
 const [readFailed,setReadFailed]=useState<string|false>(false),[tick,setTick]=useState(0);
 useEffect(()=>{let alive=true;setReadFailed(false);Promise.resolve().then(read).then(r=>{if(!alive)return;
  setOrder(r.networks.map(v=>v.safe));
  setRows(prev=>Object.fromEntries(r.networks.map(v=>[v.safe,{view:v,batch:v.state==='waiting'?prev?.[v.safe]?.batch??null:null,busy:false,failed:null,others:prev?.[v.safe]?.others??false}])));
 },e=>{if(alive)setReadFailed(onchainFailure(e)===PAGE_EXPIRED?PAGE_EXPIRED:STOP_UNREAD);});return()=>{alive=false;};},[read,tick]);
 const presses=useRef<Record<string,number>>({});
 const patch=(safe:string,p:Partial<One>)=>setRows(r=>r&&r[safe]?{...r,[safe]:{...r[safe],...p}}:r);
 const run=(safe:string,action:'prepare'|'check')=>{
  const one=rows?.[safe];if(!one||one.busy)return;
  const n=presses.current[safe]=(presses.current[safe]??0)+1;
  patch(safe,{busy:true,failed:null});
  Promise.resolve().then(()=>send(action,safe,action==='prepare'&&one.others)).then(view=>{
   const batch=view.batch??(view.state==='waiting'||view.state==='checking'?one.batch:null);
   patch(safe,{view,batch,busy:false});
  },e=>{
   const failed=onchainFailure(e);patch(safe,{busy:false,failed});
   if(failed!==PAUSE_UNCONFIRMED)return;
   // No answer: what Orbit says now shows, and the buttons stay pressable all the while.
   Promise.resolve().then(read).then(r=>{const v=r.networks.find(x=>x.safe===safe);if(!v||presses.current[safe]!==n)return;patch(safe,{view:v,batch:v.batch??one.batch,...(v.state!==one.view.state?{failed:null}:{})});}).catch(()=>{/* the words and the buttons stay */});
  });
 };
 return {views:rows?order.map(s=>rows[s]).filter(Boolean):null,readFailed,
  onRetry:()=>setTick(t=>t+1),
  onPrepare:(safe:string)=>run(safe,'prepare'),onCheck:(safe:string)=>run(safe,'check'),
  onOthers:(safe:string,on:boolean)=>patch(safe,{others:on})};
}

/** What one network's open row shows, as the server worded it. */
export function StopForGoodBody({one,onPrepare,onCheck,onOthers,onRetry}:{one:One;onPrepare:()=>void;onCheck:()=>void;onOthers:(on:boolean)=>void;onRetry:()=>void}) {
 const {view:v,batch,busy,failed,others}=one;
 const fail=failed&&<Notice tone="error">{failed}</Notice>;
 if(v.state==='ready')return <div data-stop={v.state}>
  {v.heading&&<p><strong>{v.heading}</strong></p>}
  {v.body&&<p>{v.body}</p>}
  {v.close_first&&<p className="v-warnp">{v.close_first}</p>}
  {v.other_keys&&<><p>{v.other_keys}</p>
   <label className="v-check"><input type="checkbox" checked={others} disabled={busy} onChange={e=>onOthers(e.target.checked)}/><span>{OTHERS_TOO}</span></label></>}
  {v.raw_action&&<p>{v.raw_action}</p>}
  {v.line&&<p>{v.line}</p>}
  {fail}
  {v.button&&<Do><button type="button" className="v-btn primary" disabled={busy} onClick={onPrepare}>{v.button}</button></Do>}
 </div>;
 const buttons=stopButtons(v),part=v.module;
 if(v.state==='waiting'||v.state==='checking'||(v.state==='done'&&v.module))return <div data-stop={v.state}>
  {part?<>
   <p>{part.sentence}</p>
   {part.keys_left&&<p>{part.keys_left}</p>}
   {v.hyperliquid&&<p>{v.hyperliquid.sentence}</p>}
  </>:v.sentence&&<p>{v.sentence}</p>}
  {v.state==='waiting'&&v.raw_action&&<p>{v.raw_action}</p>}
  {v.state!=='done'&&batch&&<BatchActions batch={batch} v15 primary/>}
  {fail}
  {buttons.length>0&&<Do>{buttons.map(b=><button key={b} type="button" className="v-btn" disabled={busy} onClick={b===PREPARE_AGAIN?onPrepare:onCheck}>{b}</button>)}</Do>}
 </div>;
 // nothing_to_remove, unreadable, hyperliquid_name_unremovable, error: the sentence; the last three can be read again.
 return <div data-stop={v.state}>
  {v.sentence&&<p className={v.state==='nothing_to_remove'?undefined:'v-warnp'}>{v.sentence}</p>}
  {fail}
  {v.state!=='nothing_to_remove'&&<Do><button type="button" className="v-btn" disabled={busy} onClick={onRetry}>Try again</button></Do>}
 </div>;
}

type Scope={safe:string;chainId:number|string};
/** Settings topic: one row per shown wallet; the row opens the server's screen for that network. */
export function StopForGoodTopic({shown,rowProps,name,read,send}:{shown:readonly Scope[];/** The row's name, where the network alone wouldn't tell two wallets apart. */name?:(safe:string)=>string|undefined;rowProps:(id:string)=>{id:string;open:boolean;onToggle:(id:string)=>void};read?:typeof getStopForGood;send?:typeof postStopForGood}) {
 const s=useStopForGood(read,send);
 const ones=(s.views??[]).filter(o=>shown.some(sc=>sc.safe===o.view.safe));
 if(!s.readFailed&&!ones.length)return null;
 return <Topic id="t-stop" title="Stop for good">
  {s.readFailed&&!s.views?<Row {...rowProps('stop-unread')} label="Stop for good" value="Couldn’t check" mark="todo"><p className="v-warnp">{s.readFailed}</p><Do><button type="button" className="v-btn" onClick={s.onRetry}>Try again</button></Do></Row>
  :ones.map(o=>{const sc=shown.find(x=>x.safe===o.view.safe)!;
   return <Row key={o.view.safe} {...rowProps(`stop:${o.view.safe}`)} icon={<NetworkIcon chain={sc.chainId} name={o.view.network_name}/>} label={name?.(o.view.safe)??o.view.network_name} mark={stopMark(o.view)}>
    <StopForGoodBody one={o} onPrepare={()=>s.onPrepare(o.view.safe)} onCheck={()=>s.onCheck(o.view.safe)} onOthers={on=>s.onOthers(o.view.safe,on)} onRetry={s.onRetry}/>
   </Row>;})}
 </Topic>;
}
