import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {PortfolioView} from './PortfolioPanel';
import {type ManagedCore,type CoreAccount} from './coreRows';
import {decimal,globalPortfolioModel,positionTypes,type GlobalPortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';

/** Sleeves, the HyperEVM fold, cached and busy states, row fields, no identifiers. */
const NOW=1_700_000_000_000;
const safe='0x'+'2'.repeat(40);
const fresh=(ms=NOW-60_000)=>({observed_at_ms:ms,source_time_ms:null,freshness:'fresh'});
const quote=()=>({quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'});
const position=()=>({coin:'ETH',signed_size:'-1.5',notional_usd:'4575',entry_price_usd:'3000',mark_price_usd:'3050',unrealized_pnl_usd:'-55.00',liquidation_price_usd:'4100',leverage:{type:'cross',value:20},margin_used_usd:'229',funding_paid_usd:'1.25',return_on_equity_pct:'-5.23',max_leverage:25,perp_index:1});
function account(over:Partial<CoreAccount>={}):CoreAccount {
 return {account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'mode_or_open_positions_require_separate_accounting',quote_usd:quote(),
  spot:{source:'fresh',rows:[{token:0,coin:'USDC',total_units:'5.0',held_units:'0',value_usd:'5.00',usd_value_issue:null},{token:150,coin:'HYPE',total_units:'0.0134',held_units:'0',value_usd:null,usd_value_issue:'core_usd_conversion_unverified',valuation:{amount_quote:'0.62',quote_coin:'USDC',quote_token:0,quote_token_id:'0x06',base_token_id:'0x0d',market_index:107,mark_quote_per_unit:'46.3',observed_at_ms:NOW-60_000,source:'spotMetaAndAssetCtxs',status:'indicative_quote_units_not_usd'}}],complete:true,issues:[],provenance:fresh()},
  native_perps:{positions:{source:'fresh',rows:[position()],complete:true,issues:[],provenance:{...fresh(),source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'0.5',margin_used_usd:'0.5',counts_toward_nav:true,equity_check:{status:'agrees',precompile_usd:'1.0',block:100},gross_notional_usd:'1.8',account_leverage:'1.80',funding_paid_usd:'1.25',positions_source:'fresh',positions_observed_at_ms:NOW-60_000},
  ...over};
}
const scope=(acc:CoreAccount=account()):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[acc]});
const doc=(acc:CoreAccount=account(),global:Partial<GlobalPortfolioSnapshot['global']>={}):GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},nav:{amount:'83.24'},warnings:[],...global},core_accounts:[scope(acc)]});
const render=(d:GlobalPortfolioSnapshot,onRefresh?:()=>void)=>{const g=globalPortfolioModel(d,NOW);return {g,html:renderToStaticMarkup(<PortfolioView snapshot={d.safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={d.global.chain_allocation} onRefresh={onRefresh}/>)};};

describe('Spec 1: sleeves and the HyperEVM fold',()=>{
 it('sleeves sum to the net portfolio value under every mode, and the line reads DeFi · Spot · Perps',()=>{
  const acc=account();acc.spot.rows[1]={...acc.spot.rows[1],value_usd:'0.62',usd_value_issue:null};
  const {g,html}=render(doc(acc));
  expect(g.nav).not.toBeNull();
  expect(g.sleeves.defi+g.sleeves.spot+g.sleeves.perps+g.sleeves.transit).toBe(g.nav);
  expect(html).toContain('DeFi $19.13 · Spot $63.73 · Perps $1.00');
  const unified=account({mode:'unified_account'});unified.native_perps={...unified.native_perps,counts_toward_nav:false,overlap_reason:'Included in your Hyperliquid spot balance (unified account)'};unified.spot.rows[1]={...unified.spot.rows[1],value_usd:'0.62'};
  const u=globalPortfolioModel(doc(unified),NOW);
  expect(u.sleeves.defi+u.sleeves.spot+u.sleeves.perps+u.sleeves.transit).toBe(u.nav);
 });
 it('prefers Orbit sleeves when the document carries them, so chat and page show the same numbers',()=>{
  const acc=account();acc.spot.rows[1]={...acc.spot.rows[1],value_usd:'0.62',usd_value_issue:null};
  const summary=['Your portfolio is $83.86: $19.13 in DeFi, $63.73 in spot and $1.00 of perp equity on Hyperliquid (1 open position: ETH short 1.5 ETH at cross 20×, PnL -$55.00). Perp notional $4,575.00 is exposure, not value.'];
  const {g,html}=render(doc(acc,{sleeves:{defi_usd:'19.13',spot_usd:'63.73',perps_equity_usd:'1.00',bridges_usd:'0.00',total_usd:'83.86',partial:false,unverified:[]},summary}));
  expect(html).toContain('DeFi $19.13 · Spot $63.73 · Perps $1.00');
  expect(g.sleeves.defi).toBe(decimal('19.13'));expect(g.sleeves.spot).toBe(decimal('63.73'));expect(g.sleeves.perps).toBe(decimal('1.00'));
  expect(summary[0]).toContain('$19.13 in DeFi, $63.73 in spot and $1.00 of perp equity');
 });
 it('the HyperEVM chain row carries the Core value and is never $0 while equity is counted',()=>{
  const acc=account();acc.spot.rows[1]={...acc.spot.rows[1],value_usd:'0.62',usd_value_issue:null};
  const {g,html}=render(doc(acc));
  const row=g.chainModel.data.find(c=>c.id==='999')!;
  expect(row.value).toBe(decimal('6.62'));expect(row.caption).toBe('incl. Hyperliquid Core');
  expect(html).toContain('incl. Hyperliquid Core');expect(html).not.toContain('core:hyperliquid');
  const folded=doc(acc);folded.global.chain_allocation!.chains.push({chain:'hyperevm',chain_id:999,value:'6.62',core_usd:'6.62'});
  const f=globalPortfolioModel(folded,NOW);
  expect(f.chainModel.data.find(c=>c.id==='999')!.value).toBe(decimal('6.62'));
  expect(f.chainModel.evmTotal).toBe(decimal('77.24'));
 });
 it('the chart names the perps sleeve and never charts notional',()=>{
  const {g,html}=render(doc());
  expect(html).toContain('Position Type');
  expect(g.types.find(t=>t.id==='perps')?.value).toBe(decimal('1'));
  expect(g.rows.some(r=>r.value===decimal('4575')||r.value===decimal('-4575'))).toBe(false);
 });
 // While Hyperliquid is rate-limited the Perps slice is still drawn: absence would read as "you have no perps".
 it('C5: one table carries the Core rows, and a perps sleeve that could not be read is drawn as zero with its reason',()=>{
  const {html}=render(doc());
  // One table. The Core rows are in the position list, not only in the panels.
  const table=html.slice(html.indexOf('op-holdings'),html.indexOf('data-core-detail'));
  expect(table).toContain('ETH-PERP \u00b7 Short');expect(table).toContain('Perp equity');expect(table).toContain('Spot \u00b7 Hyperliquid');
  // The Core detail panels below the table are gone: the same positions twice.
  expect(html).not.toContain('Perps · Hyperliquid');

  // Hyperliquid answers nothing: equity unreadable, so it is not in the
  // figure, the page says so in both places, and Perps is still drawn.
  const busy=account();
  busy.native_perps={...busy.native_perps,reported_equity_usd:null,counts_toward_nav:true,
   positions:{...busy.native_perps.positions,source:'unavailable',rows:[],complete:false,issues:[]}};
  const {g,html:down}=render(doc(busy));
  expect(g.coreAccounts[0].rows.some(r=>r.counted!==false&&r.value===null)).toBe(true);
  expect(down).toContain('could not be read');
  expect(down).toContain('Hyperliquid Core could not be included');
  expect(down).toContain('could not be read, so it is not in this figure.');
  // The slice is drawn at zero and captioned, not omitted: absence would have
  // read as "you have no perps".
  expect(down).toContain('Perps<small class="op-legend-caption"> could not be read</small>');
  expect(down).toContain('Perps: $0.00, 0%');
 });
 // Both models filter to value > 0n, so a sleeve whose NET value is negative reaches the chart indistinguishable from an
 // absent one; it is captioned as negative, not "no DeFi positions".
 it('C5: a sleeve below zero says so rather than reading as one that is not there',()=>{
  expect(positionTypes([],{defi:'no DeFi positions'},['defi','spot','perps'],['defi'])
   .find(t=>t.id==='defi')!.caption).toBe('net value is below zero');
  // And the two stay distinct: an absent sleeve keeps its own words.
  expect(positionTypes([],{defi:'no DeFi positions'},['defi','spot','perps'],[])
   .find(t=>t.id==='defi')!.caption).toBe('no DeFi positions');
  // A sleeve with a real balance is never captioned at all, either way.
  expect(positionTypes([{id:'defi',name:'DeFi',value:decimal('5')!,category:'defi'}],
   {defi:'no DeFi positions'},['defi','spot','perps'],['defi'])
   .find(t=>t.id==='defi')!.caption).toBeUndefined();
 });
});

/* The Perps and Spot panels are not on the Portfolio page: the Core rows are in the position table. */
