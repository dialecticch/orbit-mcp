// Value over time for Overview's small line and Portfolio's chart, and "since yesterday". Pure, except the hook at the end.
// Orbit's total history (`get_history` for `safe: "*"`, answering `scope: "all"`) sums every wallet and the Hyperliquid
// account. Until an Orbit has it, the page sums each wallet's own history, but only when no Hyperliquid money is in the
// total: that history leaves Hyperliquid out, so the line would be wrong. Without either, the chart stays hidden.
import {useEffect,useState} from 'react';
import {consoleCall} from '../api';
import {decimal} from './portfolioModel';
import {sinceYesterday,type HistoryRead} from './overviewModel';
import type {SafeScope} from './ownerNavigation';

/** The chart's ranges. `seconds` null = everything Orbit kept. Hourly is the finest history Orbit stores; past 30 days it
 *  keeps one reading a day, so the month and All are read a day at a time. */
export const RANGES=[
 {id:'day',label:'1 day',seconds:86_400,resolution:'hourly'},
 {id:'week',label:'1 week',seconds:7*86_400,resolution:'hourly'},
 {id:'month',label:'1 month',seconds:30*86_400,resolution:'daily'},
 {id:'all',label:'All',seconds:null,resolution:'daily'},
] as const;
export type RangeId=typeof RANGES[number]['id'];

/** One reading: unix seconds and dollars. `partial`: some of the total wasn't in it. */
export interface ValuePoint {at:number;value:number;partial:boolean}
export interface ValueHistory {points:ValuePoint[];
 /** Change since about this time yesterday, in 18-decimal units; null hides it. Deposits and withdrawals are in it. */
 since:bigint|null;
 /** Orbit's sentence for a change it leaves out, to show in its place. */ sinceNote?:string|null}

/** Orbit's value history (`get_history`): for `safe: "*"` it says `scope: "all"`, for one wallet it doesn't. `points` is
 *  how many readings there are; the readings themselves are in `series`. `fixtures/valueHistory.json` has both answers. */
export interface TotalHistory {scope?:string;currency?:string;points?:number;
 /** `old_count`: this reading's Hyperliquid money was counted the earlier, wrong way, so it can't stand next to the others. */
 series?:{at?:number;total?:string|null;partial?:boolean;old_count?:boolean}[];
 since_yesterday?:{change:string|null;from_at:number;partial?:boolean;note?:string|null}|null}

const dollars=(v:bigint)=>Number(v/10n**12n)/1e6;

/** Orbit's total history as points; null when the answer isn't one. Partial points stay (the chart marks nothing
 *  else), but a "since yesterday" that is partial is hidden. Points counted the old way are left out: next to the
 *  corrected ones, and to the total shown now, they would read as a gain or a loss. */
export function fromTotal(answer:TotalHistory|null|undefined):ValueHistory|null {
 // One wallet's answer counts Hyperliquid too, but only since Orbit sends this change with it; and only in dollars.
 if(!answer||!Array.isArray(answer.series)||(answer.scope!=='all'&&(answer.since_yesterday===undefined||!/^USD/.test(answer.currency??''))))return null;
 const points=answer.series.filter(p=>p.old_count!==true).map(p=>({at:p.at??NaN,v:decimal(p.total),partial:p.partial===true}))
  .filter(p=>Number.isFinite(p.at)&&p.v!==null).map(p=>({at:p.at,value:dollars(p.v!),partial:p.partial})).sort((a,b)=>a.at-b.at);
 const s=answer.since_yesterday,change=s&&!s.partial?decimal(s.change)??null:null;
 return {points,since:change,sinceNote:change===null?s?.note??null:null};
}

/** Each wallet's history summed at the times every wallet has a reading. */
export function fromWallets(reads:(HistoryRead|null)[],bucket:number,nowUnix=Date.now()/1000):ValueHistory|null {
 if(!reads.length||reads.some(r=>!r||!Array.isArray(r.series)))return null;
 const sums=new Map<number,{v:bigint;n:number;partial:boolean}>();
 for(const r of reads){
  const seen=new Set<number>();
  for(const p of r!.series!){
   const t=Date.parse(p.ts)/1000,v=decimal(p.nav);
   if(!Number.isFinite(t)||v===null)continue;
   const k=Math.floor(t/bucket)*bucket;if(seen.has(k))continue;seen.add(k);
   const o=sums.get(k)??{v:0n,n:0,partial:false};
   sums.set(k,{v:o.v+v,n:o.n+1,partial:o.partial||p.partial===true});
  }
 }
 const points=[...sums].filter(([,s])=>s.n===reads.length).sort((a,b)=>a[0]-b[0]).map(([at,s])=>({at,value:dollars(s.v),partial:s.partial}));
 return {points,since:sinceYesterday(reads,nowUnix)};
}

/** The points worth drawing: two or more, none partial at the ends. Fewer means no line. */
export function drawable(h:ValueHistory|null):ValuePoint[] {
 const p=h?.points??[];
 return p.length>=2?p:[];
}

const fromArg=(r:typeof RANGES[number],now:number)=>String(r.seconds===null?0:Math.floor(now-r.seconds));

/** Reads one range: Orbit's total first; each wallet's own when that isn't there and no Hyperliquid money is counted.
 *  `value` stays null while reading and when there is nothing to show. */
export function useValueHistory(scopes:readonly SafeScope[],range:RangeId,opts:{active:boolean;hyperliquid:boolean;tick?:number}):{value:ValueHistory|null;done:boolean} {
 const [state,setState]=useState<{key:string;value:ValueHistory|null}|null>(null);
 const key=`${range}:${scopes.map(s=>s.safe).join('|')}:${opts.hyperliquid}:${opts.tick??0}`;
 useEffect(()=>{
  if(!opts.active)return;
  let alive=true;
  const r=RANGES.find(x=>x.id===range)!,now=Date.now()/1000,from=fromArg(r,now);
  // Every wallet is `safe: '*'`, as get_portfolio asks (`scope` is an identity key Orbit no longer takes).
  const safe=scopes.length===1?scopes[0].safe:'*';
  Promise.resolve().then(()=>consoleCall<TotalHistory>('get_history',{safe,from,resolution:r.resolution})).then(fromTotal,()=>null)
   .then(async all=>{
    if(all)return all;
    if(opts.hyperliquid||!scopes.length)return null;
    // A day back is always read hourly, so "since yesterday" has its point.
    const reads=await Promise.all(scopes.map(s=>consoleCall<HistoryRead>('get_history',{safe:s.safe,from,resolution:r.resolution}).catch(()=>null)));
    return fromWallets(reads,r.resolution==='hourly'?3_600:86_400,now);
   })
   .then(value=>{if(alive)setState({key,value});},()=>{if(alive)setState({key,value:null});});
  return()=>{alive=false;};
 },[key,opts.active]); // eslint-disable-line react-hooks/exhaustive-deps
 const mine=state?.key===key?state:null;
 return {value:mine?.value??null,done:!!mine};
}
