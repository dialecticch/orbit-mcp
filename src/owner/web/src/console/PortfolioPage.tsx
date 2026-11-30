// Console Portfolio: the total, what is owned and owed, an allocation bar over Tokens / Earning / Trading,
// transfers between networks on their way, and one table grouped by type. Loans and the Hyperliquid account show
// their parts as indented lines. The detailed breakdown stays one click away.
import {Fragment,useEffect,useState} from 'react';
import {consoleCall} from '../api';
import type {GlobalPortfolioSnapshot} from './portfolioModel';
import {money} from './portfolioModel';
import {PortfolioDetail} from './PortfolioPanel';
import type {SafeScope} from './ownerNavigation';
import {Card,LetterMark,Notice,PageHead,StatusPill} from './ui';
import {dollars,missingSentence,withoutText,portfolioSummary,scopeDoc,shareOf,signedMoney,wholeMoney,type HoldingRow,type PortfolioSummary,type SafeRow} from './overviewModel';
import './ui/pages-overview.css';

function valueText(v:bigint|null,estimate=false):string {
 if(v===null)return 'Not priced';
 return `${estimate?'≈ ':''}${money(v,'USD')}`;
}

function Row({row,total}:{row:HoldingRow;total:bigint|null}) {
 const share=shareOf(row.value,total);
 const width=share&&!share.startsWith('<')?Math.min(100,parseFloat(share)):0;
 return <>
  <tr data-holding={row.id} data-kind={row.kind}>
   <td><span className="v-asset">{row.id.endsWith(':small')?<span className="v-mono" aria-hidden="true">·</span>:<LetterMark text={row.name}/>}<span className="v-line-main"><span className="v-line-title">{row.name}</span>{row.estimate&&<span className="v-line-sub">Uses a last-known price</span>}<span className="v-row-sub">{[row.network,row.amount].filter(Boolean).join(' · ')}</span></span></span></td>
   <td className="v-col-net v-muted v-small">{row.network}</td>
   <td className="r v-num v-col-amt">{row.amount??''}</td>
   <td className="r v-num">{valueText(row.value,row.estimate)}</td>
   <td className="r v-col-share">{share&&<span className="v-share v-num v-small">{share}<span className="v-bar" aria-hidden="true"><span style={{width:`${width}%`}}/></span></span>}</td>
  </tr>
  {row.lines.map(l=><tr key={l.id} className="v-sub-line" data-line={l.id}>
   <td className="v-indent">{l.label}<span className="v-row-sub">{l.amount??''}</span></td>
   <td className="v-col-net"/>
   <td className="r v-num v-muted v-col-amt">{l.amount??''}</td>
   <td className={`r v-num${l.value!==null&&l.value<0n?' v-neg':''}`}>{l.value===null?'Not priced':l.pnl?<><span className="v-muted v-small">{l.value<0n?'Loss ':'Profit '}</span>{signedMoney(l.value)}</>:signedMoney(l.value)}</td>
   <td className="v-col-share"/>
  </tr>)}
 </>;
}

export function PortfolioSummaryView({summary,sub,detail}:{summary:PortfolioSummary;sub:string;detail?:React.ReactNode}) {
 const s=summary,sum=s.byType.reduce((a,p)=>a+p.value,0n);
 const nothing=s.total===null&&!s.groups.length&&!s.unreadable;
 return <div className="v-portfolio" data-page="portfolio">
  <PageHead title="Portfolio" sub={sub}/>
  {s.missing.map(m=><Notice key={m.label} tone="error">{missingSentence(m)} Nothing changed; try again in a moment.</Notice>)}
  <Card as="section" aria-labelledby="v-total-label"><div className="v-card-body v-total-body">
   <span id="v-total-label" className="v-muted v-small">Total value</span>
   <div className="v-big v-num" data-total>{s.total===null?(nothing?'$0.00':'Not available'):`${s.approximate||s.missing.length?'≈ ':''}${money(s.total,'USD')}${withoutText(s.missing)}`}</div>
   {s.owe!==null&&s.owe>0n&&s.own!==null&&<p className="v-muted v-small v-num">You own {money(s.own,'USD')} and owe {money(s.owe,'USD')}.</p>}
   {s.approximate&&!s.missing.length&&<p className="v-muted v-small">Some holdings couldn’t be priced, so this is what could be.</p>}
   {sum>0n&&<>
    <div className="v-alloc" aria-hidden="true">{s.byType.map(p=><span key={p.key} style={{flex:dollars(p.value),background:p.color}}/>)}</div>
    <ul className="v-alloc-legend" aria-label="By type">{s.byType.map(p=>{const g=s.groups.find(x=>x.kind===p.key);return <li key={p.key} title={g?.caption}><i style={{background:p.color}} aria-hidden="true"/>{p.label} <span className="v-num v-muted">{wholeMoney(p.value)} · {shareOf(p.value,sum,0)}</span></li>;})}</ul>
   </>}
  </div></Card>
  {s.moving.count>0&&<div className="v-transit"><StatusPill status="progress">In progress</StatusPill><p>{s.moving.value!==null&&s.moving.value>0n?`${wholeMoney(s.moving.value)} is moving between networks.`:'A move between networks is on its way.'} It’s counted again once it arrives.</p></div>}
  {nothing?<Card><p className="v-empty">Nothing here yet. When you add money to your wallet, it shows here.</p></Card>
   :<Card as="section" aria-label="Holdings"><table className="v-table">
    <thead><tr><th scope="col">Asset</th><th scope="col" className="v-col-net">Network</th><th scope="col" className="r v-col-amt">Amount</th><th scope="col" className="r">Value</th><th scope="col" className="r v-col-share">Share</th></tr></thead>
    <tbody>{s.groups.map(g=><Fragment key={g.kind}>
     <tr className="v-group" data-group={g.kind}><th scope="rowgroup" colSpan={5}><i className="v-sw" style={{background:g.color}} aria-hidden="true"/>{g.label} · {g.caption}</th></tr>
     {g.rows.map(r=><Row key={r.id} row={r} total={s.total}/>)}
    </Fragment>)}</tbody>
   </table></Card>}
  {detail}
 </div>;
}

/**
 * While a wallet's module still waits in the setup approval, Orbit has nothing to read yet and refuses a fresh
 * portfolio read with this code. That is "not yet", not a failed connection: Orbit's own sentence, no retry.
 */
export const PORTFOLIO_NOT_YET='module_pending_in_owner_batch';
export function portfolioNotYet(e:unknown):string|null{
 const err=e as {data?:{code?:unknown};message?:unknown}|null;
 return err?.data?.code===PORTFOLIO_NOT_YET&&typeof err.message==='string'&&err.message.trim()?err.message.trim():null;
}

/** The page: a fresh all-Safes read, narrowed to the chosen Safe. */
export function PortfolioPage({scope,scopeLabel,safeCount,safes=[]}:{scope?:SafeScope;
 /** list_safes rows, to name a Safe that couldn't be read. */
 safes?:readonly SafeRow[];
 /** The chosen Safe as the switcher names it. */
 scopeLabel?:string;safeCount?:number}) {
 const [doc,setDoc]=useState<GlobalPortfolioSnapshot|null>(null),[error,setError]=useState<string|null>(null),[busy,setBusy]=useState(false),[tick,setTick]=useState(0),[notYet,setNotYet]=useState<string|null>(null);
 const [open,setOpen]=useState(false);
 useEffect(()=>{
  let alive=true;setBusy(true);setError(null);setNotYet(null);
  Promise.resolve().then(()=>consoleCall<GlobalPortfolioSnapshot>('get_portfolio',{safe:'*',fresh:true})).then(v=>{
   if(!Array.isArray(v?.safes)||!v.global)throw new Error('incomplete');
   if(alive)setDoc(v);
  }).catch(e=>{if(!alive)return;const later=portfolioNotYet(e);if(later)setNotYet(later);else setError('We couldn’t read your balances just now.');}).finally(()=>{if(alive)setBusy(false);});
  return()=>{alive=false;};
 },[tick]);
 const count=safeCount??doc?.safes.length??0;
 const sub=scope?`Your ${scopeLabel??'chosen'} wallet.`:count>1?`Everything across your ${count} wallets.`:'Everything in your wallet.';
 if(!doc)return <div className="v-portfolio" data-page="portfolio"><PageHead title="Portfolio" sub={sub}/>
  <Card>{notYet?<p className="v-empty" role="status" data-portfolio-not-yet="">{notYet}</p>:error?<div className="v-fail" role="status"><span>Couldn’t load your portfolio just now.</span><button type="button" className="v-link" onClick={()=>setTick(t=>t+1)}>Try again</button></div>:<p className="v-empty" role="status">Reading your balances…</p>}</Card></div>;
 return <PortfolioSummaryView summary={portfolioSummary(scopeDoc(doc,scope),safes)} sub={sub} detail={<section className="v-technical">
  {error&&<p className="v-muted v-small" role="status">Refresh failed. Showing your last balances.</p>}
  <button type="button" className="v-details-toggle" aria-expanded={open} onClick={()=>setOpen(o=>!o)}>{open?'Hide the full breakdown':'Show the full breakdown'}</button>
  {open&&<div className="v-technical-body"><PortfolioDetail doc={doc} error={error} busy={busy} onRefresh={()=>setTick(t=>t+1)}/></div>}
 </section>}/>;
}
