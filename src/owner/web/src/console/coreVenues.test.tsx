import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {PortfolioView} from './PortfolioPanel';
import {coreAccountModels,type ManagedCore,type CoreAccount,type CoreVenueAccount} from './coreRows';
import {decimal,globalPortfolioModel,holdingGroups,type GlobalPortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';

// HIP-3 venues on the owner page: each declared venue is its own row group, counted exactly as the
// server counts it (`counts_toward_nav`), with the chat answer's plain sentence when it makes the total partial.
const NOW=1_700_000_000_000;
const safe='0x'+'2'.repeat(40);
const fresh=()=>({observed_at_ms:NOW-60_000,source_time_ms:NOW-60_000,freshness:'fresh'});
const quote=()=>({quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'});
/** The bug's numbers: 7.93 on the main account, 12 on xyz with an xyz:NVDA long. */
function xyz(over:Partial<CoreVenueAccount>={}):CoreVenueAccount {
 return {venue:'xyz',dex:1,positions:{rows:[{coin:'xyz:NVDA',signed_size:'0.05',notional_usd:'9.1',entry_price_usd:'180.0',unrealized_pnl_usd:'0.1'}],complete:true,issues:[],provenance:fresh(),source:'fresh'},
  reported_equity_usd:'12.0',withdrawable_usd:'10.18',margin_used_usd:'1.82',counts_toward_nav:true,overlap_reason:null,positions_source:'fresh',positions_observed_at_ms:NOW-60_000,...over};
}
function account(venues?:CoreVenueAccount[],over:Partial<CoreAccount>={}):CoreAccount {
 return {account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote(),
  spot:{rows:[],complete:true,issues:[],provenance:fresh(),source:'fresh'},
  native_perps:{positions:{rows:[],complete:true,issues:[],provenance:fresh(),source:'fresh'},reported_equity_usd:'7.93',withdrawable_usd:'7.93',counts_toward_nav:true},
  ...(venues?{venues}:{}),...over};
}
const scope=(acc:CoreAccount):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[acc]});
const doc=(acc:CoreAccount):GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},nav:{amount:'UNVERIFIABLE'},warnings:[]},core_accounts:[scope(acc)]} as unknown as GlobalPortfolioSnapshot);

describe('HIP-3 venues in the Core rows',()=>{
 it('a counted venue is its own row group and its money is in the Core total',()=>{
  const [m]=coreAccountModels(scope(account([xyz()])),NOW);
  expect(m.counted).toBe(decimal('19.93'));expect(m.perps).toBe(decimal('19.93'));expect(m.partial).toBe(false);
  const row=m.rows.find(r=>r.id.endsWith(':venue:1:account'))!;
  expect(row.name).toBe('xyz venue account');expect(row.value).toBe(decimal('12'));expect(row.counted).toBe(true);expect(row.detail).toContain('Withdrawable $10.18');
  const position=m.rows.find(r=>r.id.includes(':venue:1:position:'))!;
  expect(position.name).toBe('xyz:NVDA-PERP · Long');expect(position.kind).toBe('exposure');expect(position.counted).toBe(false);
  const group=holdingGroups(m.rows).find(g=>g.id.endsWith(':venue:1'))!;
  expect(group.name).toBe('Hyperliquid xyz venue · hyper');expect(group.value).toBe(decimal('12'));expect(group.rows).toHaveLength(2);
  const g=globalPortfolioModel(doc(account([xyz()])),NOW);
  expect(g.partial).toBe(false);expect(g.sleeves.perps).toBe(decimal('19.93'));
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc(account()).safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc(account()).global.chain_allocation}/>);
  expect(html).toContain('xyz venue account');expect(html).toContain('xyz:NVDA-PERP');
 });
 it('a venue the account mode may already count is shown, not added, and the total is partial with a plain note',()=>{
  const v=xyz({counts_toward_nav:false,overlap_reason:'The account mode may already count this venue in the main account'});
  const [m]=coreAccountModels(scope(account([v],{mode:'dex_abstraction'})),NOW);
  expect(m.counted).toBe(decimal('7.93'));expect(m.partial).toBe(true);
  const row=m.rows.find(r=>r.id.endsWith(':venue:1:account'))!;
  expect(row.counted).toBe(false);expect(row.value).toBe(decimal('12'));expect(row.detail).toContain('may already count this venue');
  expect(m.warnings).toContain('hyper · Hyperliquid: Your Hyperliquid account mode may already count the xyz venue in your main account, so the total leaves it out rather than count it twice.');
  // An empty venue in the same mode leaves nothing in doubt.
  const empty=xyz({counts_toward_nav:false,reported_equity_usd:'0.0',positions:{rows:[],complete:true,issues:[],provenance:fresh(),source:'fresh'}});
  const [e]=coreAccountModels(scope(account([empty],{mode:'dex_abstraction'})),NOW);
  expect(e.partial).toBe(false);expect(e.counted).toBe(decimal('7.93'));expect(e.rows.some(r=>r.id.includes(':venue:'))).toBe(false);
 });
 it('in a unified account a venue is part of the spot balance: shown, not added, and nothing is missing',()=>{
  const v=xyz({counts_toward_nav:false,overlap_reason:'Included in your Hyperliquid spot balance (unified account)'});
  const [m]=coreAccountModels(scope(account([v],{mode:'unified_account'})),NOW);
  expect(m.partial).toBe(false);expect(m.warnings).toEqual([]);expect(m.counted).toBe(decimal('7.93'));
  expect(m.rows.find(r=>r.id.endsWith(':venue:1:account'))!.detail).toContain('Included in your Hyperliquid spot balance');
 });
 it('a venue that cannot be read makes the total partial and is named',()=>{
  const v=xyz({reported_equity_usd:null,withdrawable_usd:null,margin_used_usd:null,positions:{rows:[],complete:false,issues:['source_unavailable'],provenance:null,source:'unavailable'},positions_source:'unavailable',positions_observed_at_ms:null});
  const [m]=coreAccountModels(scope(account([v])),NOW);
  expect(m.partial).toBe(true);expect(m.counted).toBe(decimal('7.93'));
  const row=m.rows.find(r=>r.id.endsWith(':venue:1:account'))!;expect(row.value).toBeNull();expect(row.detail).toContain('Could not be read just now');
  expect(m.warnings).toContain('hyper · Hyperliquid: Orbit couldn’t read the xyz venue on Hyperliquid just now, so the total leaves out its money and positions.');
  const g=globalPortfolioModel(doc(account([v])),NOW);expect(g.partial).toBe(true);expect(g.nav).toBeNull();
  expect(g.warnings.some(w=>w.includes('the xyz venue'))).toBe(true);
  // A venue from the last complete read is counted, cached and partial, like the main account.
  const cached=xyz({positions:{...xyz().positions,provenance:{...fresh(),observed_at_ms:NOW-5*60_000,freshness:'stale'},source:'cached'},positions_source:'cached',positions_observed_at_ms:NOW-5*60_000});
  const [c]=coreAccountModels(scope(account([cached])),NOW);
  expect(c.counted).toBe(decimal('19.93'));expect(c.cached).toBe(true);expect(c.partial).toBe(true);expect(c.cachedAge).toBe('5m ago');
  expect(c.warnings).toContain('hyper · Hyperliquid: Hyperliquid was busy; figures for the xyz venue are from 5 minutes ago.');
 });
 it('no venues: the rows and total are what they were',()=>{
  const without=coreAccountModels(scope(account()),NOW),empty=coreAccountModels(scope(account([])),NOW);
  expect(without).toEqual(empty);
  expect(without[0].counted).toBe(decimal('7.93'));expect(without[0].partial).toBe(false);
  expect(without[0].rows.some(r=>r.id.includes(':venue:'))).toBe(false);expect(without[0].warnings).toEqual([]);
 });
});
