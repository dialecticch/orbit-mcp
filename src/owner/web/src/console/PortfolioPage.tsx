// Portfolio: the total with its line over time, then one card for what is held
// (a few facts, by kind of place and by network, and one line per asset), then the small wallets that pay network fees.
// The last saved reading shows first, so a slow or failed fresh read never blanks the page; a failed one says so, with
// the saved value's time and Try again. Parts whose data Orbit doesn't send yet stay out: the asset types, "Put to work"
// and "Idle cash" (asset class per token), the line and "since yesterday" (history with Hyperliquid), the fee wallets.
import {useEffect,useState,type CSSProperties,type ReactNode} from 'react';
import {consoleCall,refusalData} from '../api';
import {HoldingsTable,LineChart,NetworkIcon,Ring,TokenIcon} from '../blocks';
import type {GlobalPortfolioSnapshot} from './portfolioModel';
import {money} from './portfolioModel';
import type {SafeScope} from './ownerNavigation';
import {chainName} from './ChainIcon';
import {FullAddress,PageHead,Row} from './ui';
import {missingSentence,unpricedSentences,portfolioSummary,scopeDoc,signedMoney,type PortfolioSummary,type SafeRow} from './overviewModel';
import {holdingsView,lineTypes,networkChain} from './holdingsView';
import {RANGES,useValueHistory,type RangeId,type ValuePoint} from './valueHistory';
import {atText,readAt,staleWallets} from './readState';
import {TotalGaps,countsHyperliquid} from './HomePage';
import './ui/pages-overview.css';
import './ui/overview.css';

import {Glyph} from '../components/Glyph';
/** A quiet amber line with Try again. */
function Warn({children,onRetry}:{children:ReactNode;onRetry?:()=>void}) {
 return <p className="v-ov-warn" role="status"><span><i className="v-mark" aria-hidden="true"/>{children}</span>{onRetry&&<button type="button" className="v-link" onClick={onRetry}>Try again</button>}</p>;
}

/** When a reading on the chart was taken: a weekday and time for a day or a week, a date beyond. */
function pointLabel(at:number,range:RangeId):string {
 const d=new Date(at*1000);
 return range==='day'||range==='week'?d.toLocaleString('en-GB',{weekday:'short',hour:'2-digit',minute:'2-digit'}):d.toLocaleDateString('en-GB',{day:'numeric',month:'short'});
}

export interface PortfolioViewProps {
 summary:PortfolioSummary;sub:string;
 /** The document behind it: money on its way and the fee wallets. */
 doc?:GlobalPortfolioSnapshot|null;
 /** When it was read ("09:41 today"). */
 asOf?:string|null;
 /** The fresh read failed: this is the last known value, from then. */
 old?:string|null;
 /** Wallets whose read failed, counted at their last known value. */
 stale?:{network:string;at:string}[];
 busy?:boolean;onRefresh?:()=>void;
 range?:RangeId;onRange?:(r:RangeId)=>void;
 /** The chosen range's readings; null while reading. */
 points?:ValuePoint[]|null;
 since?:bigint|null;
 /** Orbit's sentence when it leaves that change out. */
 sinceNote?:string|null;
 /** Wallets to show when nothing is held yet. */
 wallets?:{scope:SafeScope;name:string}[];
}

const FEE_DECIMALS=6;
/** A fee balance as shown: at most six decimals, cut off and never rounded up, so it never says more than is there. */
export function shortFeeAmount(amount:string):string {
 const m=/^(\d+)\.(\d+)$/.exec(amount);
 if(!m||m[2].length<=FEE_DECIMALS)return amount;
 const cut=m[2].slice(0,FEE_DECIMALS);
 if(/^0+$/.test(m[1]+cut)&&/[1-9]/.test(m[2]))return `<0.${'0'.repeat(FEE_DECIMALS-1)}1`;
 const rest=cut.replace(/0+$/,'');return rest?`${m[1]}.${rest}`:m[1];
}

function Fees({doc}:{doc:GlobalPortfolioSnapshot}) {
 const rows=(doc.gas_wallets??[]).filter(g=>g.role);
 const chains=[...new Set(rows.map(g=>g.chain))];
 if(!chains.length)return null;
 const amount=(chain:string,role:'agent'|'protection')=>{const g=rows.find(x=>x.chain===chain&&x.role===role);return g?<><TokenIcon token={{symbol:g.native.symbol,chain}} size="sm"/>{`${shortFeeAmount(g.native.amount)} ${g.native.symbol}`}</>:<span aria-hidden="true">–</span>;};
 const shortened=rows.filter(g=>shortFeeAmount(g.native.amount)!==g.native.amount);
 return <section className="v-card v-pf-fees" aria-labelledby="v-fh">
  <div className="v-pf-fees-head"><h2 id="v-fh">Wallets for network fees</h2><p>Small amounts that pay network fees. They aren’t part of your total.</p></div>
  <table><thead><tr><th scope="col">Network</th><th scope="col" className="r">Agent’s wallet</th><th scope="col" className="r">Protection wallet</th></tr></thead>
   <tbody>{chains.map(c=><tr key={c}><td><span className="v-pf-onnet"><NetworkIcon chain={c} name={chainName(c)}/>{chainName(c)}</span></td><td className="r"><span className="v-pf-onnet">{amount(c,'agent')}</span></td><td className="r"><span className="v-pf-onnet">{amount(c,'protection')}</span></td></tr>)}</tbody>
  </table>
  {shortened.length>0&&<details className="v-pf-fees-exact"><summary>Exact amounts</summary><dl>{shortened.map(g=><div key={`${g.chain}:${g.role}`}><dt>{`${chainName(g.chain)}, ${g.role==='agent'?'agent’s wallet':'protection wallet'}`}</dt><dd>{`${g.native.amount} ${g.native.symbol}`}</dd></div>)}</dl></details>}
 </section>;
}

export function PortfolioSummaryView({summary:s,sub,doc,asOf,old,stale=[],busy,onRefresh,range='week',onRange,points,since,sinceNote,wallets=[]}:PortfolioViewProps) {
 const [who,setWho]=useState<string|null>(null);
 const head=<PageHead title="Portfolio" sub={sub}/>;
 const nothing=(s.total===null||s.total<=0n)&&!s.groups.length&&!s.unreadable&&!s.missing.length&&!s.unpricedNames.length&&!s.leftOut.length&&!s.transfers.length;
 if(s.noTotal)return <div className="v-pf v-portfolio" data-page="portfolio">{head}<div className="v-pf-stack">
  <section className="v-card v-pf-worth"><h2 className="v-ov-label">Total value</h2><div className="v-ov-big" data-total><span aria-label="Not available">–</span></div><p className="v-ov-since">{s.leftOut.join(' ')}</p></section>
 </div></div>;
 if(nothing)return <div className="v-pf v-portfolio" data-page="portfolio">{head}<div className="v-pf-stack">
  <section className="v-card v-pf-worth"><h2 className="v-ov-label">Total value</h2><div className="v-ov-big" data-total>$0.00</div><p className="v-ov-since">Nothing here yet. When you add money to your wallet, it shows here.</p></section>
  {wallets.length>0&&<section className="v-card" aria-labelledby="v-eh"><div className="v-pf-empty-head"><h2 id="v-eh">Your wallets</h2></div><div className="v-ov-wallets">
   {wallets.map(w=><Row key={w.scope.safe} id={`w:${w.scope.safe}`} icon={<NetworkIcon chain={w.scope.chainId} name={w.name}/>} label={w.name} open={who===w.scope.safe} onToggle={()=>setWho(x=>x===w.scope.safe?null:w.scope.safe)}><FullAddress value={w.scope.address} name={w.name}/></Row>)}
  </div></section>}
 </div></div>;
 const view=holdingsView(s,doc);
 const approx=s.approximate||s.missing.length>0||stale.length>0||s.leftOut.length>0||s.transfers.length>0;
 const sentences=[
  ...stale.map(x=>`Couldn’t read ${x.network} just now. Its last known value is counted, from ${x.at}.`),
  ...s.missing.map(missingSentence),
  ...unpricedSentences(s)];
 const note=old?<Warn onRetry={onRefresh}>{`Couldn’t read your balances just now. This is the last known value, from ${old}.`}</Warn>
  :sentences.length?<Warn onRetry={stale.length||s.missing.length?onRefresh:undefined}>{sentences.join(' ')}</Warn>
  :s.approximate?<p className="v-ov-since">Some holdings couldn’t be priced, so this is what could be.</p>
  :since!=null&&!s.transfers.length?<p className="v-ov-since" data-since><b>{signedMoney(since)}</b> since yesterday<span className="v-sr">. Deposits, withdrawals and moves between networks count too, so this isn’t profit.</span></p>
  :sinceNote&&!s.transfers.length?<p className="v-ov-since" data-since-note>{sinceNote}</p>:null;
 const line=points&&points.length>=2?points:null;
 // No history yet: the total stands alone. Once the owner picks another range, an empty one says so.
 const chart=!!line||range!=='week';
 const facts:[string,string,string][]=[['Holdings',String(view.count),`In ${view.places} place${view.places===1?'':'s'}`]];
 if(view.largest)facts.push(['Largest holding',view.largest.symbol,view.largest.sub]);
 return <div className="v-pf v-portfolio" data-page="portfolio">{head}<div className="v-pf-stack">
  <section className="v-card v-pf-worth" aria-labelledby="v-tv">
   <div className="v-pf-worth-top"><div>
    <h2 id="v-tv" className="v-ov-label">Total value</h2>
    <div className={old?'v-ov-big old':'v-ov-big'} data-total>{s.total===null?<span aria-label="Not available">–</span>:<>{approx&&<><Glyph c="≈"/>{' '}</>}{money(s.total,'USD')}</>}</div>
    {note}<TotalGaps summary={s}/>
    {s.owe!==null&&s.owe>0n&&s.own!==null&&<p className="v-ov-since">You own {money(s.own,'USD')} and owe <span className="v-neg">{money(s.owe,'USD')}</span>.</p>}
   </div>
   {chart&&<div className="v-pf-seg" role="radiogroup" aria-label="Time shown">{RANGES.map(r=><button key={r.id} type="button" role="radio" aria-checked={r.id===range} tabIndex={r.id===range?0:-1} data-range={r.id} onClick={()=>onRange?.(r.id)}
    onKeyDown={e=>{const i=RANGES.findIndex(x=>x.id===range),n=/Right|Down/.test(e.key)?1:/Left|Up/.test(e.key)?-1:0;if(n){e.preventDefault();onRange?.(RANGES[(i+n+RANGES.length)%RANGES.length].id);}}}>{r.label}</button>)}</div>}
   </div>
   {chart&&(line?<LineChart points={line.map(p=>({label:pointLabel(p.at,range),value:p.value}))} endLabel={old??'Now'}/>:points===null||points===undefined?null:<LineChart points={[]}/>)}
  </section>
  {view.lines.length>0&&<section className="v-card v-pf-hold" aria-labelledby="v-sh">
   <div className="v-pf-split"><h2 id="v-sh">What you hold</h2>{(asOf||onRefresh)&&<p className="v-pf-fresh">{asOf&&<span>{`As of ${asOf}`}</span>}{onRefresh&&<button type="button" className="v-link" disabled={busy} onClick={onRefresh}>Refresh</button>}</p>}</div>
   <dl className="v-pf-facts" style={{'--n':facts.length} as CSSProperties}>{facts.map(([t,v,sm])=><div key={t}><dt>{t}</dt><dd>{v}<small>{sm}</small></dd></div>)}</dl>
   {(view.byKind.length>0||view.byNetwork.length>0)&&<div className="v-pf-charts">
    <div><Ring title="By type" parts={view.byKind}/></div>
    <div><Ring title="By network" parts={view.byNetwork.map(p=>({...p,mark:<NetworkIcon chain={networkChain(p.label)} name={p.label}/>}))}/></div>
   </div>}
   <HoldingsTable showKey={false} types={lineTypes(view.lines)} rows={view.lines.map(l=>l.elsewhere?{...l,note:`${l.elsewhere.replace(/\.$/,'')}.`}:l.value===null?{...l,note:`${l.symbol} has no price just now, so it isn’t in the total.`}:l)}/>
  </section>}
  {doc&&<Fees doc={doc}/>}
 </div></div>;
}

/**
 * While a wallet's module still waits in the setup approval, Orbit has nothing to read yet and refuses a fresh
 * portfolio read with this code. That is "not yet", not a failed connection: Orbit's own sentence, no retry.
 */
export const PORTFOLIO_NOT_YET='module_pending_in_owner_batch';
export function portfolioNotYet(e:unknown):string|null{
 // consoleCall puts the server's answer on e.body: refusalData reads it there.
 const said=(e as {message?:unknown}|null)?.message;
 return refusalData(e)?.code===PORTFOLIO_NOT_YET&&typeof said==='string'&&said.trim()?said.trim():null;
}
const docOk=(v:unknown):v is GlobalPortfolioSnapshot=>Array.isArray((v as GlobalPortfolioSnapshot|null)?.safes)&&!!(v as GlobalPortfolioSnapshot).global;

/** The page: the saved reading first, then a fresh all-wallets read, narrowed to the chosen wallet. */
export function PortfolioPage({scope,scopeLabel,safeCount,safes=[],scopes=[],saved}:{scope?:SafeScope;
 /** list_safes rows, to name a wallet that couldn't be read. */
 safes?:readonly SafeRow[];
 /** Every wallet, for the history and the empty state. */
 scopes?:readonly SafeScope[];
 /** Orbit's last saved reading (the Overview summary's portfolio), shown until the fresh one arrives. */
 saved?:unknown;
 /** The chosen wallet as the switcher names it. */
 scopeLabel?:string;safeCount?:number}) {
 const [doc,setDoc]=useState<GlobalPortfolioSnapshot|null>(null),[error,setError]=useState(false),[busy,setBusy]=useState(false),[tick,setTick]=useState(0),[notYet,setNotYet]=useState<string|null>(null);
 const [range,setRange]=useState<RangeId>('week');
 useEffect(()=>{
  let alive=true;setBusy(true);setError(false);setNotYet(null);
  Promise.resolve().then(()=>consoleCall<GlobalPortfolioSnapshot>('get_portfolio',{safe:'*',fresh:true})).then(v=>{
   if(!docOk(v))throw new Error('incomplete');
   if(alive)setDoc(v);
  }).catch(e=>{if(!alive)return;const later=portfolioNotYet(e);if(later)setNotYet(later);else setError(true);}).finally(()=>{if(alive)setBusy(false);});
  return()=>{alive=false;};
 },[tick]);
 const shown=doc??(docOk(saved)?saved:null);
 const scoped=shown?scopeDoc(shown,scope):null;
 const inScope=scope?[scope]:[...scopes];
 const hl=!!scoped&&countsHyperliquid(scoped);
 const history=useValueHistory(inScope,range,{active:!!scoped,hyperliquid:hl,tick});
 const day=useValueHistory(inScope,'day',{active:!!scoped,hyperliquid:hl,tick});
 const count=safeCount??shown?.safes.length??0;
 const sub=scope?`Your ${scopeLabel??'chosen'} wallet.`:count>1?'Everything you hold, on all networks.':'Everything in your wallet.';
 const retry=()=>setTick(t=>t+1);
 if(!scoped||notYet)return <div className="v-pf v-portfolio" data-page="portfolio"><PageHead title="Portfolio" sub={sub}/><div className="v-pf-stack">
  <section className="v-card v-pf-worth">{notYet?<p className="v-pf-notyet" role="status" data-portfolio-not-yet="">{notYet}</p>
   :error?<><h2 className="v-ov-label">Total value</h2><Warn onRetry={retry}>Couldn’t load your portfolio just now.</Warn></>
   :<><h2 className="v-ov-label">Total value</h2><span className="v-ov-sk big"/><p className="v-ov-since" role="status">Reading your balances…</p></>}</section>
 </div></div>;
 const at=readAt(scoped);
 return <PortfolioSummaryView summary={portfolioSummary(scoped,safes)} sub={sub} doc={scoped}
  asOf={at?atText(at):null} old={error&&at?atText(at):null} stale={staleWallets(scoped).map(x=>({network:x.network,at:atText(x.at)}))}
  busy={busy} onRefresh={retry} range={range} onRange={setRange} points={history.done?(history.value?.points??[]):null} since={error?null:day.value?.since??null} sinceNote={error?null:day.value?.sinceNote??null}
  wallets={inScope.filter(sc=>!scopes.some(x=>x.safe===sc.safe&&x.notConfirmed)).map(sc=>({scope:sc,name:chainName(sc.chain)}))}/>;
}
