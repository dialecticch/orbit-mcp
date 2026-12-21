import {Fragment,useState,type ReactNode} from 'react';
import {NetworkIcon,NetworkPile,TokenIcon,type TokenRef} from './tokenIcons';
import {share,usd} from './format';

import {Glyph} from '../components/Glyph';
/** One place a holding sits, shown when its row is opened. */
export interface HoldingPlace {key:string;protocol?:string;position:string;network:string;chain?:string|number;quantity?:string;value:number}
/** One line per asset. A perp is its own line: a long BTC position isn't the same as holding BTC. */
export interface Holding {
 id:string;symbol:string;
 /** Leave out for a row that isn't one token, like small balances: it shows a dot. */
 token?:TokenRef;
 /** Chains behind `network`, for their marks; one or several. */
 chains?:(string|number)[];
 /** Always at the end, whatever the sort (small balances). */
 last?:boolean;
 /** Key of one of the table's `types` (Dollars, Crypto, …); it colours the share bar. */
 type:string;
 side?:'Long'|'Short';quantity?:string;protocol?:string;position:string;network:string;
 /** Dollars; null when there is no price, which keeps it out of the total and sorts it last. */
 value:number|null;
 /** Said in place of "No price" when the value is null for another reason. */
 valueText?:string;
 /** A last-known price stands in: the value shows with ≈. */
 approx?:boolean;
 /** A second line under the position, e.g. size, margin and profit for a perp. */
 extra?:ReactNode;
 /** A plain sentence under the row when something needs saying (no price, an old price). */
 note?:ReactNode;
 places?:HoldingPlace[];
}
export interface HoldingType {key:string;label:string;color:string}
type SortBy='value'|'asset'|'network';
const LABEL:Record<SortBy,string>={asset:'Asset',network:'Network',value:'Value'};

/** Sorted copy: priced rows first, then by the chosen column. Ties keep the larger value first. Exported for tests. */
export function sortHoldings(rows:Holding[],by:SortBy,down:boolean):Holding[] {
 const dir=down?-1:1;
 return [...rows].sort((a,b)=>{
  if(!!a.last!==!!b.last)return a.last?1:-1;
  if((a.value===null)!==(b.value===null))return a.value===null?1:-1;
  const c=by==='value'?(a.value??0)-(b.value??0):(by==='asset'?a.symbol:a.network).localeCompare(by==='asset'?b.symbol:b.network);
  return c*dir||(b.value??0)-(a.value??0);
 });
}

/** The holdings table with a colour key for the asset types, sortable Asset, Network and Value columns, rows that
 * open to show each place, and a narrow layout (under 760 px) that folds Protocol, Position and Network into a
 * line under the asset name. */
/** `showKey`: the colour key above the table; leave it out when each row has its own colour. */
export function HoldingsTable({rows,types,caption='Holdings',showKey=true}:{rows:Holding[];types:HoldingType[];caption?:string;showKey?:boolean}) {
 const [by,setBy]=useState<SortBy>('value'),[down,setDown]=useState(true),[open,setOpen]=useState<Set<string>>(new Set());
 const total=rows.reduce((a,r)=>a+(r.value??0),0);
 const color=(t:string)=>types.find(x=>x.key===t)?.color??'var(--g2)';
 const sorted=sortHoldings(rows,by,down);
 const sortBy=(k:SortBy)=>{if(k===by)setDown(d=>!d);else{setBy(k);setDown(k==='value');}};
 const toggle=(id:string)=>setOpen(s=>{const n=new Set(s);n.has(id)?n.delete(id):n.add(id);return n;});
 const head=(k:SortBy,className?:string)=><th scope="col" className={className} aria-sort={by===k?(down?'descending':'ascending'):undefined}>
  <button type="button" className="b-sort" onClick={()=>sortBy(k)}>{LABEL[k]}<span className="b-sr">{by===k?(down?', sorted high to low':', sorted A to Z'):', sort'}</span><span className="b-arrow" aria-hidden="true">{by===k?<Glyph c={down?'↓':'↑'}/>:null}</span></button>
 </th>;
 const used=types.map(t=>({...t,v:rows.filter(r=>r.type===t.key).reduce((a,r)=>a+(r.value??0),0)})).filter(t=>t.v>0);
 const dash=<><span className="b-sr">None</span><span aria-hidden="true">–</span></>;
 const money=(v:number|null,approx?:boolean,none='No price')=><span className={v===null||approx?'b-money old':'b-money'}>{v===null?none:<>{approx&&<><Glyph c="≈"/>{' '}</>}{usd(v)}</>}</span>;
 const bar=(v:number|null,c:string)=>v===null?dash:<>{share(v,total)}<span className="b-wbar" aria-hidden="true"><i style={{width:`${Math.max(1.5,v/total*100).toFixed(1)}%`,background:c}}/></span></>;
 return <div className="b-hold">
  {showKey&&<ul className="b-key" aria-label="Asset types">
   {used.map(t=><li key={t.key}><i style={{background:t.color}} aria-hidden="true"/>{t.label}<span>{share(t.v,total)}</span></li>)}
  </ul>}
  <table className="b-holdings">
   <caption className="b-sr">{caption}</caption>
   <thead><tr>{head('asset')}<th scope="col" className="b-wide">Protocol</th><th scope="col" className="b-wide">Position</th>{head('network','b-wide')}{head('value','r')}<th scope="col" className="r">Share</th></tr></thead>
   <tbody>{sorted.map(r=>{
    const many=(r.places?.length??0)>1,on=many&&open.has(r.id),c=color(r.type);
    const narrow=[r.protocol,r.position,r.network===r.protocol?null:r.network].filter(Boolean).join(' · ');
    return <Fragment key={r.id}>
     <tr className={['b-row',many?'can':'',on?'opened':'',r.note?'more':''].filter(Boolean).join(' ')} onClick={many?e=>{if(!(e.target as Element).closest?.('button,a'))toggle(r.id);}:undefined}>
      <td><div className="b-asset">{r.token?<TokenIcon token={r.token}/>:<span className="b-tok md letters" aria-hidden="true">·</span>}<div>
       <span className="b-name"><b>{r.symbol}</b>{r.side?<span className="b-side">{r.side}</span>:null}
        {many?<button type="button" className="b-fold" aria-expanded={on} aria-label={`${r.symbol}: show each place`} onClick={()=>toggle(r.id)}><svg width="14" height="14" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" aria-hidden="true"><path d="m5 8 5 5 5-5"/></svg></button>:null}</span>
       {r.quantity?<small>{r.quantity}</small>:null}
       <div className="b-narrow"><small>{narrow}</small>{r.extra?<small>{r.extra}</small>:null}</div>
      </div></div></td>
      <td className="b-wide dim">{r.protocol||dash}</td>
      <td className="b-wide">{r.position}{r.extra?<small>{r.extra}</small>:null}</td>
      <td className="b-wide">{r.chains&&r.chains.length>1?<span className="b-onnet"><NetworkPile chains={r.chains} names={r.network.split(/,\s*/)}/><span aria-hidden="true">{r.network}</span></span>:<span className="b-onnet">{r.chains?.[0]!==undefined?<NetworkIcon chain={r.chains[0]} name={r.network}/>:null}{r.network}</span>}</td>
      <td className="r">{money(r.value,r.approx,r.valueText)}</td>
      <td className="r share">{bar(r.value,c)}</td>
     </tr>
     {on?r.places!.map(p=><tr key={p.key} className="b-place">
      <td><span className="b-narrow">{[p.protocol,p.position,p.network===p.protocol?null:p.network].filter(Boolean).join(' · ')}</span>{p.quantity?<small>{p.quantity}</small>:null}</td>
      <td className="b-wide dim">{p.protocol||dash}</td><td className="b-wide">{p.position}</td><td className="b-wide"><span className="b-onnet">{p.chain!==undefined?<NetworkIcon chain={p.chain} name={p.network}/>:null}{p.network}</span></td>
      <td className="r">{money(p.value)}</td><td className="r share">{bar(p.value,c)}</td>
     </tr>):null}
     {r.note?<tr className="b-note"><td colSpan={6}><i className="b-dot" aria-hidden="true"/>{r.note}</td></tr>:null}
    </Fragment>;
   })}</tbody>
  </table>
 </div>;
}
