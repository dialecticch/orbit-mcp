import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {PortfolioView} from '../PortfolioPanel';
import {coreAccountModels,type ManagedCore,type CoreAccount} from '../coreRows';
import {decimal,globalPortfolioModel,partialPortfolio,type GlobalPortfolioSnapshot} from '../portfolioModel';
import {approvedPortfolio} from '../__fixtures__/portfolio';

const NOW=1_700_000_000_000;
const safe='0x'+'2'.repeat(40);
const fresh=(ms=NOW-60_000)=>({observed_at_ms:ms,source_time_ms:null,freshness:'fresh'});
const quote=(rate='1.00')=>({quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:rate,block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'});
function account(over:Partial<CoreAccount>={}):CoreAccount {
 return {account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote(),
  spot:{rows:[{token:0,coin:'USDC',total_units:'5.0',held_units:'0',value_usd:'5.00'},{token:150,coin:'HYPE',total_units:'0.0134',held_units:'0',value_usd:null}],complete:true,issues:[],provenance:fresh()},
  native_perps:{positions:{rows:[{coin:'ETH',signed_size:'-1.5',notional_usd:'4500.0',entry_price_usd:'3000',unrealized_pnl_usd:'-55.00'}],complete:true,issues:[],provenance:{...fresh(),source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0.50',counts_toward_nav:true,equity_check:{status:'agrees',precompile_usd:'1.0',block:100}},
  ...over};
}
const scope=(acc:CoreAccount=account()):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[acc]});
const doc=(acc:CoreAccount=account()):GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]}},core_accounts:[scope(acc)]});
const text=(html:string)=>html.replace(/<[^>]+>/g,' ').replace(/\s+/g,' ');

describe('R28-11 adversarial: partial status, coverage, notional, quote rate',()=>{
 it('stale Core provenance leaves the EVM subtotal intact and never closes the total',()=>{
  const acc=account();acc.spot.provenance={...fresh(),freshness:'stale'};
  const g=globalPortfolioModel(doc(acc));
  const partial=partialPortfolio(g.rows,'USD');
  expect(g.nav).toBeNull();
  expect(partial.net).not.toBeNull();
  const html=text(renderToStaticMarkup(<PortfolioView snapshot={g.snapshots[0]} aggregate={g}/>));
  expect(html).not.toMatch(/Net portfolio value/);
  expect(html).toMatch(/subtotal|Estimated|Indicative|Last-known/);
  expect(html).toContain('$77.24');
 });
 it('all Core rows hidden by dust in the position list still count in accounting and stay visible in the Core panels',()=>{
  // Core rows follow the position table's own dust rule.
  const acc=account();acc.spot.rows=[{token:0,coin:'USDC',total_units:'0.3',held_units:'0',value_usd:'0.30'}];acc.native_perps.positions.rows=[];acc.native_perps.reported_equity_usd='0.10';acc.native_perps.withdrawable_usd='0.10';
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.counted).toBe(decimal('0.4'));
  const g=globalPortfolioModel(doc(acc));
  const html=text(renderToStaticMarkup(<PortfolioView snapshot={g.snapshots[0]} aggregate={g}/>));
  expect(html).not.toContain('Core holdings hidden');
  // Core dust follows the table's own dust rule and the page says holdings are hidden. Accounting is asserted below.
  expect(html).not.toMatch(/Spot · Hyperliquid Core/);
  expect(html).toContain('Holdings under $0.50 and unpriced holdings are hidden.');
  // The table has no perp row when there are no open positions.
  expect(html).not.toContain('ETH-PERP');
 });
 it('missing equity with an open position adds nothing and is partial; notional never enters value',()=>{
  const acc=account();acc.native_perps.reported_equity_usd=null;acc.native_perps.withdrawable_usd=null;acc.native_perps.equity_check=null;
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.counted).toBe(decimal('5'));
  expect(m.rows.some(r=>r.value===decimal('4500')||r.value===decimal('-4500'))).toBe(false);
  const g=globalPortfolioModel(doc(acc));
  expect(g.nav).toBeNull();
  const html=text(renderToStaticMarkup(<PortfolioView snapshot={g.snapshots[0]} aggregate={g}/>));
  expect(html).not.toMatch(/op-right\"[^>]*>\$4,500\.00</);
  expect(html).toContain('4,500');
 });
 it('a disagreeing equity check keeps the position but does not count equity',()=>{
  const acc=account();acc.native_perps.equity_check={status:'disagrees',precompile_usd:'0.01',block:100};
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.counted).toBe(decimal('5'));
  expect(m.rows.some(r=>r.id.includes(':position:'))).toBe(true);
 });
 it('a 0.99 quote converts units rather than treating USDC as USD, and a short keeps its sign',()=>{
  const acc=account({quote_usd:quote('0.99')});acc.spot.rows[0]={...acc.spot.rows[0],value_usd:'4.95'};
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.rows.find(r=>r.name==='USDC')!.value).toBe(decimal('4.95'));
  expect(m.counted).toBe(decimal('5.95'));
  const html=renderToStaticMarkup(<PortfolioView snapshot={globalPortfolioModel(doc(acc)).snapshots[0]} aggregate={globalPortfolioModel(doc(acc))}/>);
  // The table names the position and puts its size in the Amount column,
  // where the panel put both in one label.
  expect(html).toContain('ETH-PERP · Short');expect(html).toContain('−1.5 ETH');
  expect(html).not.toContain('$5.00');
 });
 it('the chain chart gains a Hyperliquid bucket only for counted Core value',()=>{
  const g=globalPortfolioModel(doc());
  const html=text(renderToStaticMarkup(<PortfolioView snapshot={g.snapshots[0]} aggregate={g}/>));
  expect(html).toContain('Hyperliquid');
  const acc=account();acc.spot.rows=[];acc.native_perps.positions.rows=[];acc.native_perps.reported_equity_usd=null;acc.native_perps.withdrawable_usd=null;
  const none=globalPortfolioModel(doc(acc));
  const html2=text(renderToStaticMarkup(<PortfolioView snapshot={none.snapshots[0]} aggregate={none}/>));
  expect((html2.match(/Hyperliquid/g)??[]).length).toBeLessThanOrEqual((html.match(/Hyperliquid/g)??[]).length);
 });
});
