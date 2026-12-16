import { Fragment, useEffect, useId, useState, type CSSProperties } from 'react';
import {ChainIcon,chainName} from './ChainIcon';
import {clock,dayLabel} from './timelineModel';
import { consoleCall } from '../api';
import { partialPortfolio, annularSector, visibleHoldingGroups, hiddenHoldingsCaption, globalPortfolioModel, positionTypes, coreInHeadline, humanQuantity, type GlobalPortfolioSnapshot, chainAllocationModel, type ChainAllocation, decimal, money, moneyParts, percent, portfolioModel, type Allocation, type PortfolioSnapshot } from './portfolioModel';

import {withGlyphs} from '../components/Glyph';
function AllocationChart({data, total, currency, center, caption, values, reason}: {data: Allocation[];total: bigint | null;currency: string;center: string;caption: string;values?: boolean;reason: string | null}) {
  let angle = -Math.PI / 2, spotIndex = 0, defiIndex = 0;
  // Perps has its own colour token, distinct from the first colour of the spot ramp.
  const palette = ['var(--op-stock)', 'var(--op-nvda)', 'var(--op-googl)', 'var(--op-cash)'];
  const colored = data.map(row => ({...row, color: row.category === 'defi' ? (defiIndex++ === 0 ? 'var(--op-brand-red)' : 'var(--op-accent)') : row.category === 'perps' ? 'var(--op-perps)' : palette[spotIndex++ % palette.length]}));
  return <div className="op-chart-body">
    <div className={`op-donut${reason ? ' op-donut-empty' : ''}`}>
      {!reason && total !== null && total > 0n && <svg viewBox="0 0 160 160" role="img" aria-label={data.map(d => `${d.name}: ${money(d.value,currency)}, ${percent(d.value,total)}`).join('; ')}>
        {colored.map(row => {
          const fraction = Number(row.value) / Number(total), path = annularSector(angle,fraction);
          angle += fraction * Math.PI * 2;
          return <path key={row.id} d={path} fill={row.color}><title>{`${row.name}: ${money(row.value,currency)}, ${percent(row.value,total)}`}</title></path>;
        })}
      </svg>}
      <div className="op-donut-center"><b>{reason ? '—' : center}</b><span>{reason ? 'unavailable' : caption}</span></div>
    </div>
    {reason ? <p className="op-caption op-chart-reason">{reason}</p> : <div className="op-legend">{colored.map(row => <div className="op-legend-row" key={row.id} style={{'--swatch':row.color} as CSSProperties}>
      <span className="op-dot" aria-hidden="true"/><span>{row.name}{row.caption&&<small className="op-legend-caption"> {row.caption}</small>}</span><span className="op-percent">{percent(row.value,total!)}</span>
      {values && <span className="op-legend-value">{money(row.value,currency)}</span>}
    </div>)}</div>}
  </div>;
}
function isPartialSleeves(aggregate:ReturnType<typeof globalPortfolioModel>|undefined,partialEvm:boolean):{defi:boolean;spot:boolean;perps:boolean} {
 const core=aggregate?.coreAccounts??[];
 const spotEstimated=core.some(a=>a.rows.some(r=>r.category==='spot'&&r.counted!==false&&(r.value===null||r.indicative))||a.spot===0n&&a.cached);
 const perpsEstimated=core.some(a=>a.cached||a.rows.some(r=>r.category==='perps'&&r.kind==='value'&&r.counted!==false&&(r.value===null||r.indicative)));
 return {defi:partialEvm,spot:spotEstimated||partialEvm,perps:perpsEstimated};
}
/** DeFi $X · Spot $Y · Perps $Z (· In transit $B). Orbit's sleeves when the document carries them, else the page's own sums; "≈" marks an estimated sleeve. */
function sleevesLine(aggregate:ReturnType<typeof globalPortfolioModel>|undefined,estimated:{defi:boolean;spot:boolean;perps:boolean}):string|null {
 if(!aggregate)return null;
 const kit=aggregate.kitSleeves;
 const pick=(id:'defi'|'spot'|'perps'|'transit',kitValue:string|null|undefined)=>{const fromKit=typeof kitValue==='string'?decimal(kitValue):null;return fromKit??aggregate.sleeves[id];};
 const defi=pick('defi',kit?.defi_usd),spot=pick('spot',kit?.spot_usd),perps=pick('perps',kit?.perps_equity_usd),transit=pick('transit',kit?.bridges_usd);
 const mark=(flag:boolean)=>flag?'≈ ':'';
 const parts=[`DeFi ${mark(estimated.defi)}${money(defi,'USD')}`,`Spot ${mark(estimated.spot)}${money(spot,'USD')}`];
 if(aggregate.coreAccounts.length>0||perps!==0n)parts.push(`Perps ${mark(estimated.perps)}${money(perps,'USD')}`);
 if(transit>0n)parts.push(`In transit ${money(transit,'USD')}`);
 return parts.join(' · ');
}
export function PortfolioView({snapshot, aggregate, chainAllocation, chainError, refreshing=false, onRefresh}: {snapshot: PortfolioSnapshot;aggregate?: ReturnType<typeof globalPortfolioModel>;chainAllocation?: ChainAllocation | null;chainError?: string | null;refreshing?: boolean;onRefresh?: () => void}) {
  const model = aggregate??portfolioModel(snapshot), chainModel = chainAllocationModel(chainAllocation), id = useId();
  const partial=partialPortfolio(model.rows,model.currency),isPartial=!!chainError||model.nav===null||aggregate?.partial===true||model.rows.some(r=>r.indicative||r.value===null)||(partial.net!==null&&partial.net!==model.nav);
  const displayNav=isPartial?partial.net:model.nav;
  // One table: Core rows sit in the position list; the Core panels below hold what a table cannot (margin,
  // liquidation, funding) and are captioned as detail for these rows.
  const displayed=visibleHoldingGroups(model.rows,model.currency);
  const coreAccounts=aggregate?.coreAccounts??[];
  const core=coreInHeadline(coreAccounts);
  const coreScopes=aggregate?.scopes??[];
  const cachedAge=coreAccounts.map(account=>account.cachedAge).find(age=>typeof age==='string');
  const sleeves=sleevesLine(aggregate,isPartialSleeves(aggregate,partial.currentPriced<partial.total||!!chainError));
  const allocatable=new Set(partial.holdings.map(row=>row.id));
  const visibleAllocations:Allocation[]=displayed.filter(group=>group.value!==null&&group.value>0n&&(!isPartial||allocatable.has(group.id))).map(group=>({id:group.id,name:group.name,value:group.value!,category:group.rows[0].category}));
  const hasLastKnown=partial.lastKnown>0;
  const estimatedBasis=partial.currentPriced===0?'Last-known estimates':'Includes last-known estimates';
  const valueLabel=hasLastKnown?(partial.currentPriced===0?'Last-known subtotal':'Estimated subtotal'):(isPartial?"Indicative subtotal":"Net portfolio value");
  const parts = displayNav !== null ? moneyParts(displayNav,model.currency) : null;
  const spot = model.types.find(t => t.id === 'spot')?.value ?? 0n;
  const time = Date.parse(snapshot.as_of), validTime = Number.isFinite(time);
  // All three sleeves are always drawn. A sleeve at zero keeps its legend row and says why it is zero, because
  // "absent", "zero" and "could not be read" are different answers. The chart's own `reason` moves to the section
  // caption so the slices stay on screen.
  // A Safe with no Hyperliquid has two sleeves. `coreScopes` is the configured Safes, not the accounts read from them,
  // so a Core read that failed outright still draws the sleeve and says it could not be read.
  const perpsDrawn=(isPartial?partial.types:model.types).some(t=>(t.id==='perps'||t.category==='perps')&&t.value!==0n);
  // A sleeve below zero is filtered out upstream like an absent one, so it is named here instead of being captioned
  // "no DeFi positions" under a caption saying its net value is negative.
  const belowZero=(aggregate?[{id:'defi',value:aggregate.sleeves.defi},{id:'spot',value:aggregate.sleeves.spot},{id:'perps',value:aggregate.sleeves.perps}]:[])
   .filter(t=>t.value<0n).map(t=>t.id as 'defi'|'spot'|'perps');
  const sleeveSlices=positionTypes(isPartial?partial.types:model.types,{
   perps:core.included?'no perp equity':'could not be read',
   spot:'nothing held in spot',defi:'no DeFi positions'},
   coreScopes.length>0||core.present||perpsDrawn?['defi','spot','perps']:['defi','spot'],
   belowZero);
  const typeReason=isPartial?(partial.typeTotal>0n?null:'No priced positive holdings.'):model.typeReason;
  return <main className="op-main" aria-busy={refreshing}>
    <div className="op-topline"><h1>{valueLabel}</h1><span className="op-snapshot">Snapshot · {model.currency}</span></div>
    <div className="op-nav-value" title={aggregate || snapshot.nav.currency === 'USD (oracle reference)' ? 'Valued using oracle reference prices' : undefined} aria-label={`${valueLabel}: ${money(displayNav,model.currency)}`}>{parts ? <>{parts.sign}{parts.prefix}{parts.whole}<span className="op-cents">{parts.cents}</span><span className="op-currency">{parts.suffix}</span></> : 'Unavailable'}</div>
    {isPartial&&<p className="op-caption">{hasLastKnown?<>{partial.currentPriced===0?'Current valuation unavailable':'Includes last-known estimates'} · {partial.currentPriced} of {partial.total} prices current</>:<>Indicative subtotal · {partial.priced} of {partial.total} positions priced · Missing values excluded</>}{typeof cachedAge==='string'&&<> · Last read {cachedAge.replace(/^(\d+)m ago$/,'$1 min ago')}</>}{core.note&&<> · {core.note}</>}</p>}
    {!isPartial&&core.note&&<p className="op-caption" data-core-headline="excluded">{core.note}</p>}
    {sleeves&&<p className="op-sleeves" data-sleeves>{withGlyphs(sleeves)}</p>}
    <div className="op-equation"><span>{hasLastKnown?"Estimated assets":"Assets"} <strong>{money(isPartial?partial.assets:model.assets,model.currency)}</strong></span><span aria-hidden="true">-</span><span>{hasLastKnown?"Estimated debt":"Debt"} <strong>{money(isPartial?partial.debt:model.debt,model.currency)}</strong></span></div>
    <p className="op-caption op-selected-scope">{aggregate?(core.present?`All managed wallets · All chains · Hyperliquid Core ${core.included?'included':'could not be included'}`:'All managed wallets · All chains'):`Selected wallet · ${snapshot.safe || snapshot.machine} · ${chainName(snapshot.chain)}`} </p>
    <div className="op-charts">
      <section aria-labelledby={`${id}-positions`}><h2 id={`${id}-positions`}>Position allocation</h2><p className="op-caption">{hasLastKnown?estimatedBasis:isPartial?"Priced holdings only · Linked debt included when priced":"Linked positions shown net of debt."}</p>
        <AllocationChart data={visibleAllocations} total={isPartial?partial.allocationTotal:model.nav} currency={model.currency} center={String(visibleAllocations.length)} caption={visibleAllocations.length === 1 ? "holding" : "holdings"} reason={isPartial?(partial.allocationTotal>0n?null:'No priced positive holdings.'):model.positionReason}/>
      </section>
      <section aria-labelledby={`${id}-types`}><h2 id={`${id}-types`}>Position Type</h2><p className="op-caption">{typeReason??(hasLastKnown?estimatedBasis:isPartial?"Priced positive holdings · Missing values excluded":"Share of net portfolio value.")}</p>
        <AllocationChart data={sleeveSlices} total={isPartial?partial.typeTotal:model.nav} currency={model.currency} center={isPartial?percent(partial.types.find(t=>t.id==='spot')?.value??0n,partial.typeTotal):model.nav ? percent(spot,model.nav) : '—'} caption="spot" values reason={null}/>
      </section>
      <section aria-labelledby={`${id}-chains`}><h2 id={`${id}-chains`}>Chain allocation</h2><p className="op-caption">{hasLastKnown?estimatedBasis:isPartial?"Priced positive holdings · All managed wallets":"All managed wallets · Net value in USD."}</p>
        <AllocationChart data={isPartial?partial.chains:(aggregate?.chainModel??chainModel).data} total={isPartial?partial.chainTotal:(aggregate?.chainModel??chainModel).total} currency="USD" center={String(isPartial?partial.chains.length:(aggregate?.chainModel??chainModel).data.length)} caption={(isPartial?partial.chains.length:(aggregate?.chainModel??chainModel).data.length) === 1 ? "chain" : "chains"} values reason={isPartial?(partial.chainTotal>0n?null:'A complete chain allocation is unavailable.'):chainError || (aggregate?.chainModel??chainModel).reason}/>
      </section>
    </div>
    <section className="op-holdings" aria-labelledby={`${id}-holdings`}>
      <div className="op-section-title"><h2 id={`${id}-holdings`}>Positions</h2><span className="op-count">Including debt</span></div>
      <table aria-label={`Portfolio positions including debt, values in ${model.currency}`}>
        <thead><tr><th scope="col">Position</th><th scope="col" className="op-type-col">Type</th><th scope="col" className="op-right op-quantity-col">Amount</th><th scope="col" className="op-right">Value</th></tr></thead>
        <tbody>{displayed.map(group=><Fragment key={group.id}>
          {(group.linked||group.core)&&<tr className="op-holding-group"><td><div className="op-name">{group.name}</div><div className="op-detail">{group.core?(group.value===null?(model.rows.find(row=>row.holdingId===group.id&&row.kind==='value'&&row.value===null)?.detail??'Perp equity unavailable'):`Perp equity and open positions${group.rows.some(row=>row.indicative)?' · Last observed':''}`):group.rows.some(row=>row.indicative)?"Includes last-known estimates":"Linked collateral and debt"}</div></td><td className="op-type-col op-type">{group.core?"Perp account":group.rows.some(row=>row.indicative)?"Estimated net holding":"Net holding"}</td><td className="op-quantity-col"/><td className="op-right">{group.core&&group.rows.some(row=>row.kind==='value'&&row.counted!==false)&&group.rows.filter(row=>row.kind==='value'&&row.counted!==false).length<2?'':money(group.value,group.currency??model.currency)}</td></tr>}
          {group.rows.map(row=><tr key={row.id} className={group.linked||group.core?"op-component-row":undefined}><td><div className="op-position"><ChainIcon chain={row.chain??snapshot.chain}/><div className="op-position-label"><div className="op-name">{row.name}</div><div className="op-detail">{row.detail}<span className="op-amount-mobile"><br/>{row.quantity ?? (row.kind==='value'&&row.venue==='core'?'—':'Amount unavailable')}</span></div></div></div></td><td className="op-type-col op-type">{row.venue==='core'?(row.kind==='exposure'?'Perp position':row.category==='spot'?'Spot':'Perp equity'):row.category === 'spot' ? 'Spot' : row.category === 'transit' ? 'In transit' : row.debt ? 'DeFi debt' : 'DeFi'}</td><td className="op-right op-quantity-col">{row.quantity ?? (row.debt||(row.kind==='value'&&row.venue==='core')?'—':'Unavailable')}</td><td className={`op-right${row.debt||(row.kind==='exposure'&&row.value!==null&&row.value<0n) ? ' op-debt' : ''}`}>{row.kind==='exposure'?(row.value===null?'PnL —':`PnL ${row.value>0n?'+':row.value<0n?'-':''}${money(row.value<0n?-row.value:row.value,row.currency??model.currency)}`):money(row.value,row.currency??model.currency)}</td></tr>)}
        </Fragment>)}</tbody>
        <tfoot><tr><td>{valueLabel}</td><td className="op-type-col"/><td className="op-quantity-col"/><td className="op-right">{money(displayNav,model.currency)}</td></tr></tfoot>
      </table>
      {displayed.reduce((count,group)=>count+group.rows.length,0)<model.rows.length&&<p className="op-caption">{hiddenHoldingsCaption(model.currency)}</p>}
      {!model.rows.length && <p className="op-caption">No positions are reported in this snapshot.</p>}
    </section>
    {/* The caption below keeps the stranded forwarder HYPE: it is not a position and deliberately not in the model's
        rows, so it is disclosed as a caption, not a table row. */}
    {coreScopes.flatMap(scope=>{
      const escrow=scope.forwarder_escrow;
      const units=escrow?decimal(escrow.attributed_units):null;
      return escrow&&units!==null&&units>0n
        ?[<p className="op-caption" data-stranded-escrow key={scope.safe_address}>HYPE (stranded) · {humanQuantity(escrow.attributed_units)??escrow.attributed_units} HYPE · Held by Orbit&rsquo;s gas forwarder, not your wallet · Not counted</p>]
        :[];
    })}
    {coreAccounts.length>0&&<p className="op-caption" data-nav-rule>Portfolio value = DeFi positions + spot balances we can price + perp account equity. Perp position sizes are exposure and are not added.</p>}
    {(()=>{
     // The landing page: notes meant for debugging (hex roots, provider errors, library internals) carry the technical
     // prefix and go behind their own disclosure.
     const shown=model.warnings.filter(w=>!w.startsWith('technical: ')).filter(w=>!/^Portfolio value = DeFi positions/.test(w)||!coreAccounts.length);

     if(!shown.length)return null;
     return <div className="op-warnings" role="status">
      <ul>{shown.map(w => <li key={w}>{w.includes("NAV `unverifiable` not addable")?"Current portfolio valuation is unavailable.":w}</li>)}</ul>

     </div>;
    })()}
    <footer className="op-footer op-global-footer"><span>{aggregate?`${aggregate.snapshots.length} ${aggregate.snapshots.length===1?'wallet':'wallets'} · All chains · ${aggregate.reason?'Incomplete snapshot':core.note?'Some values could not be read':'Complete USD snapshots'}`:snapshot.chain}<br/>{validTime?<>As of <time dateTime={snapshot.as_of}>{`${dayLabel(time/1000,Date.now())} ${clock(time/1000)}`}</time></>:'Snapshot time unavailable'}</span>{onRefresh&&<button type="button" className="op-refresh" disabled={refreshing} onClick={onRefresh}>{refreshing?'Refreshing…':'Refresh portfolio'}</button>}</footer>
  </main>;
}
export function PortfolioPanel({active}: {safe?: string | null;active: boolean}) {
  const [doc,setDoc]=useState<GlobalPortfolioSnapshot|null>(null),[error,setError]=useState<string|null>(null),[refresh,setRefresh]=useState(0),[busy,setBusy]=useState(false);
  useEffect(()=>{
    if(!active)return;
    let alive=true;setBusy(true);setError(null);
    void consoleCall<GlobalPortfolioSnapshot>('get_portfolio',{safe:'*',fresh:true}).then(value=>{
      if(!Array.isArray(value.safes)||!value.global)throw new Error('The all-wallets portfolio response is incomplete.');
      if(alive)setDoc(value);
    }).catch(e=>{if(alive){setError(e instanceof Error?e.message:'Portfolio could not be read.');}}).finally(()=>{if(alive)setBusy(false);});
    return()=>{alive=false;};
  },[active,refresh]);
  const reload=()=>setRefresh(n=>n+1);
  return <PortfolioDetail doc={doc} error={error} busy={busy} onRefresh={reload}/>;
}
/** The detailed view of one all-Safes snapshot (charts, the positions table). */
export function PortfolioDetail({doc,error,busy,onRefresh}:{doc:GlobalPortfolioSnapshot|null;error:string|null;busy:boolean;onRefresh:()=>void}) {
  const reload=onRefresh;
  if(error&&!doc)return <main className="op-main op-empty"><h1>Portfolio unavailable</h1><p role="alert">{error}</p><button onClick={reload}>Try again</button></main>;
  if(!doc)return <main className="op-main op-empty"><h1>Portfolio value</h1><p role="status">Reading all managed wallets…</p></main>;
  const visibleDoc=error?{...doc,safes:doc.safes.map(s=>'warnings' in s?{...s,warnings:[...s.warnings,'Refresh failed; showing the previous snapshot.']}:s)}:doc;
  const aggregate=globalPortfolioModel(visibleDoc),times=aggregate.snapshots.map(s=>s.as_of).filter(s=>Number.isFinite(Date.parse(s))).sort();
  const context:PortfolioSnapshot={chain:'All chains',as_of:times[0]??'',block:0,data_age_seconds:0,nav:{amount:'0',currency:'USD (oracle reference)'},idle_balances:[],positions:[],warnings:[]};
  return <>{error&&<p className="op-caption" role="status">Refresh failed. Showing the previous snapshot and its original timestamp.</p>}<PortfolioView snapshot={context} aggregate={aggregate} chainAllocation={doc.global.chain_allocation} chainError={error??aggregate.reason} refreshing={busy} onRefresh={reload}/></>;
}
