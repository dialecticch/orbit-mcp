import {renderToStaticMarkup} from 'react-dom/server';
import {readFileSync} from 'node:fs';
import {fileURLToPath} from 'node:url';
import {describe,expect,it} from 'vitest';
import {PortfolioView} from './PortfolioPanel';
import {coreAccountModels,type ManagedCore,type CoreAccount} from './coreRows';
import {decimal,globalPortfolioModel,holdingGroups,partialPortfolio,visibleHoldingGroups,type GlobalPortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import {portfolioSummary} from './overviewModel';
import {holdingsView} from './holdingsView';
import {PortfolioSummaryView} from './PortfolioPage';

const NOW=1_700_000_000_000;
const safe='0x'+'2'.repeat(40);
const fresh=()=>({observed_at_ms:NOW-60_000,source_time_ms:null,freshness:'fresh'});
const quote=()=>({quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'});
/** Base scenario (fixture numbers): spot USDC 5, HYPE 0.0134 unpriced, equity 1.00, ETH short 1.5 at 4500 notional. */
function account(over:Partial<CoreAccount>={}):CoreAccount {
 return {account:{address:safe,kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote(),
  spot:{rows:[{token:0,coin:'USDC',total_units:'5.0',held_units:'0',value_usd:'5.00'},{token:150,coin:'HYPE',total_units:'0.0134',held_units:'0',value_usd:null}],complete:true,issues:[],provenance:fresh()},
  native_perps:{positions:{rows:[{coin:'ETH',signed_size:'-1.5',notional_usd:'4500.0',entry_price_usd:'3000',unrealized_pnl_usd:'-55.00'}],complete:true,issues:[],provenance:{...fresh(),source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0.5'},
  ...over};
}
const scope=(acc:CoreAccount=account()):ManagedCore=>({safe:'hyper',safe_address:safe,chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[acc]});
const doc=(acc:CoreAccount=account()):GlobalPortfolioSnapshot=>({safes:[{...structuredClone(approvedPortfolio),safe:'alpha',chain_id:8453,safe_address:'0x'+'1'.repeat(40),accounting_basis:'oracle_reference_usd'}],global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:[{chain:'base',chain_id:8453,value:'77.24'}]},nav:{amount:'UNVERIFIABLE'},warnings:[]},core_accounts:[scope(acc)]} as unknown as GlobalPortfolioSnapshot);

describe('R28-11 unified Core rows',()=>{
 it('values spot by the module oracle, equity once, and positions as exposure with signs kept',()=>{
  const [m]=coreAccountModels(scope(),NOW);
  expect(m.counted).toBe(decimal('6'));
  const equity=m.rows.find(r=>r.id.endsWith(':equity'))!,position=m.rows.find(r=>r.id.includes(':position:'))!,usdc=m.rows.find(r=>r.name==='USDC')!;
  expect(equity.value).toBe(decimal('1'));expect(equity.counted).toBe(true);expect(equity.quantity).toBeNull();expect(equity.detail).toContain('Withdrawable $1.00 · Margin used $0.50');
  expect(position.kind).toBe('exposure');expect(position.counted).toBe(false);expect(position.quantity).toBe('-1.5 ETH');expect(position.value).toBe(decimal('-55'));expect(position.name).toBe('ETH-PERP · Short');expect(position.exposureUsd).toBe(decimal('4500'));
  expect(usdc.value).toBe(decimal('5'));expect(m.rows.find(r=>r.name==='HYPE')!.value).toBeNull();
  const group=holdingGroups(m.rows).find(g=>g.core)!;expect(group.value).toBe(decimal('1'));expect(group.rows).toHaveLength(2);expect(group.name).toBe('Hyperliquid · hyper');
  expect(position.detail).toContain('Included in perp equity');expect(m.holdings.find(h=>h.category==='spot')!.name).toBe('USDC · Hyperliquid');
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={globalPortfolioModel(doc(),NOW)} chainAllocation={doc().global.chain_allocation}/>);
  expect(html).toContain('PnL -$55.00');expect(html).not.toMatch(/Perp account<\/td><td class="op-quantity-col"><\/td><td class="op-right">\$1\.00/);
 });
 // The server's rule (hypercore_account.rs apply_overlap): the spot balance is the whole account in these two modes.
 const IN_SPOT='Included in your Hyperliquid spot balance (unified account)';
 const unified=(mode='unified_account',over:Partial<CoreAccount>={})=>{const acc=account({mode,...over});acc.spot.rows=[acc.spot.rows[0]];acc.native_perps={...acc.native_perps,counts_toward_nav:false,overlap_reason:IN_SPOT};return acc;};
 it.each(['unified_account','portfolio_margin'])('%s: spot USDC counts once, perp equity is part of it, and nothing is missing',(mode)=>{
  const [m]=coreAccountModels(scope(unified(mode)),NOW);
  expect(m.counted).toBe(decimal('5'));expect(m.partial).toBe(false);expect(m.perps).toBe(0n);
  const equity=m.rows.find(r=>r.id.endsWith(':equity'))!;expect(equity.counted).toBe(false);expect(equity.detail).toContain(IN_SPOT);
  expect(partialPortfolio(m.rows,'USD').net).toBe(decimal('5'));
  const g=globalPortfolioModel(doc(unified(mode)),NOW);expect(g.nav).toBe(decimal('82.24'));expect(g.partial).toBe(false);
 });
 // The accounts of the server's own tests (src/reads/hypercore_unified_tests.rs), as the server reports them: each must give
 // the server's total and the server's partial. The recordings are Hyperliquid's own answers; the flags are apply_overlap's.
 const recording=(name:string)=>JSON.parse(readFileSync(fileURLToPath(new URL(`../../../../../tests/fixtures/real/hyperliquid/${name}.json`,import.meta.url)),'utf8'));
 const times=(units:string,price:string)=>{const v=decimal(units)!*decimal(price)!/10n**18n,n=v<0n?-v:v;return `${v<0n?'-':''}${n/10n**18n}.${(n%10n**18n).toString().padStart(18,'0')}`;};
 type Balance={token:number;coin:string;total:string;hold:string};
 const reported=(mode:string,balances:Balance[],equity:string,over:{hype?:string;issue?:string;positions?:{position:{coin:string;szi:string;positionValue:string;entryPx:string;unrealizedPnl:string}}[]}={}):CoreAccount=>{
  const inSpot=mode==='unified_account'||mode==='portfolio_margin',usdcOut=mode==='unknown'||mode==='dex_abstraction';
  return account({mode,spot:{complete:!over.issue,issues:over.issue?[over.issue]:[],provenance:fresh(),source:'fresh',rows:balances.map(b=>({token:b.token,coin:b.coin,total_units:b.total,held_units:b.hold,value_usd:times(b.total,b.token===0?'1':over.hype!),counts_toward_nav:!(usdcOut&&b.token===0),overlap_reason:usdcOut&&b.token===0?'x':null}))},
   native_perps:{reported_equity_usd:equity,counts_toward_nav:!inSpot,overlap_reason:inSpot?IN_SPOT:null,positions:{complete:true,issues:[],provenance:fresh(),source:'fresh',rows:(over.positions??[]).map(({position:p})=>({coin:p.coin,signed_size:p.szi,notional_usd:p.positionValue,entry_price_usd:p.entryPx,unrealized_pnl_usd:p.unrealizedPnl}))}}});
 };
 const usdc=(total:string):Balance=>({token:0,coin:'USDC',total,hold:'0.0'});
 const both=(acc:CoreAccount)=>{const [m]=coreAccountModels(scope(acc),NOW),g=globalPortfolioModel(doc(acc),NOW);expect(g.partial).toBe(m.partial);expect(partialPortfolio(m.rows,'USD').net??0n).toBe(m.counted);return m;};
 it.each([['account_unified','unified_account','64',10n**16n],['account_portfolio_margin','portfolio_margin',null,null]] as const)('%s: the recorded account comes to Hyperliquid’s own figure, and is not partial',(name,mode,hype,within)=>{
  const r=recording(name),exchange=decimal(r.exchange_account_value)!;
  const m=both(reported(mode,r.spot.balances,r.perps.marginSummary.accountValue,{hype:hype??r.hype_mid,positions:r.perps.assetPositions}));
  const off=m.counted-exchange;expect(off<0n?-off:off).toBeLessThanOrEqual(within??exchange/1000n);
  expect(m.partial).toBe(false);expect(m.warnings).toEqual([]);expect(m.rows.some(x=>x.kind==='exposure')).toBe(true);
 });
 it.each([
  ['default','5.0',undefined,'17',false],['disabled','5.0',undefined,'17',false],
  ['unknown','5.0',undefined,'12',true],['dex_abstraction','5.0',undefined,'12',true],['unknown','0.0',undefined,'12',false],['dex_abstraction','0.0',undefined,'12',false],
  ['unified_account',null,'spot_balances_unavailable','0',true],['unified_account',null,'invalid_spot_balance','0',true],['unified_account',null,'duplicate_spot_identity','0',true],
  ['unified_account','50.0',undefined,'50',false],['disabled','50.0',undefined,'62',false],
 ] as const)('server account: %s with spot %s (%s) is $%s, partial %s',(mode,spot,issue,total,partial)=>{
  const m=both(reported(mode,spot===null?[]:[usdc(spot)],'12.0',{issue}));
  expect(m.counted).toBe(decimal(total));expect(m.partial).toBe(partial);
 });
 it('an equity figure that is not counted never takes the total away when it is unreadable',()=>{
  const acc=unified();acc.native_perps={...acc.native_perps,reported_equity_usd:'not a number'};
  const g=globalPortfolioModel(doc(acc),NOW);expect(g.reason).toBeNull();expect(g.nav).toBe(decimal('82.24'));
 });
 it.each([['unknown','couldn’t read your Hyperliquid account mode'],['dex_abstraction','may already count your spot USDC']])('%s: spot USDC is left out, and the total says it is partial and why',(mode,why)=>{
  const acc=account({mode});acc.spot.rows=[{...acc.spot.rows[0],counts_toward_nav:false,overlap_reason:'x'}];
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.counted).toBe(decimal('1'));expect(m.partial).toBe(true);expect(m.warnings.some(w=>w.includes(why))).toBe(true);
  acc.spot.rows[0]={...acc.spot.rows[0],total_units:'0.0',value_usd:'0'};
  expect(coreAccountModels(scope(acc),NOW)[0].partial).toBe(false);
 });
 it.each(['spot_balances_unavailable','invalid_spot_balance','duplicate_spot_identity'])('%s makes the total partial',(issue)=>{
  const acc=unified();acc.spot={...acc.spot,issues:[issue]};
  const [m]=coreAccountModels(scope(acc),NOW);expect(m.partial).toBe(true);expect(m.warnings.some(w=>w.includes('spot balances couldn’t be read'))).toBe(true);
 });
 it('USDC borrowed under portfolio margin is a debt: it lowers the total and shows as owed',()=>{
  const acc=unified('portfolio_margin');acc.spot.rows=[{...acc.spot.rows[0],total_units:'-20.0',value_usd:'-20.00'},{token:150,coin:'HYPE',total_units:'2',held_units:'0',value_usd:'60.00'}];
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.counted).toBe(decimal('40'));expect(m.countedAssets).toBe(decimal('60'));expect(m.countedDebt).toBe(decimal('20'));
  expect(m.countedAssets-m.countedDebt).toBe(m.counted);expect(m.rows.find(r=>r.name==='USDC')!.debt).toBe(true);
  const g=globalPortfolioModel(doc(acc),NOW);expect(g.debt! - globalPortfolioModel(doc(unified()),NOW).debt!).toBe(decimal('20'));
 });
 it('Portfolio keeps a unified account’s open positions and says where the money is counted, never "no price"',()=>{
  const d=doc(unified()),s=portfolioSummary(d),v=holdingsView(s,d);
  expect(s.approximate).toBe(false);expect(s.unpriced).toBe(0);
  const line=v.lines.find(l=>l.symbol==='Hyperliquid account')!;expect(line.elsewhere).toBe(IN_SPOT);expect(line.value).toBeNull();
  const html=renderToStaticMarkup(<PortfolioSummaryView summary={s} sub="" doc={d}/>);
  expect(html).toContain('ETH · Short');expect(html).toContain(`${IN_SPOT}.`);expect(html).toContain('Included in spot</span>');expect(html).not.toContain('no price just now');
 });
 it('never turns quote-unit marks into USD',()=>{
  const acc=account({quote_usd:null});acc.spot.rows[0]={...acc.spot.rows[0],value_usd:null,valuation:{amount_quote:'5.0',quote_coin:'USDC',quote_token:0,quote_token_id:'0x06',base_token_id:'0x0d',market_index:null,mark_quote_per_unit:'1',observed_at_ms:1,source:'spotMetaAndAssetCtxs',status:'indicative_quote_units_not_usd'}};
  const [m]=coreAccountModels(scope(acc),NOW);
  expect(m.rows.find(r=>r.name==='USDC')!.value).toBeNull();expect(m.counted).toBe(decimal('1'));
  const g=globalPortfolioModel(doc(acc),NOW);expect(g.nav).toBeNull();expect(g.partial).toBe(true);expect(partialPortfolio(g.rows,'USD').net).toBe(decimal('78.24'));
 });
 it('stale Core reads as last observed and makes the portfolio partial, never a closed value',()=>{
  const acc=account();acc.spot.provenance={...fresh(),observed_at_ms:NOW-12*60_000,freshness:'stale'};
  const g=globalPortfolioModel(doc(acc),NOW);expect(g.nav).toBeNull();expect(g.partial).toBe(true);
  const usdc=g.rows.find(r=>r.name==='USDC')!;expect(usdc.indicative).toBe(true);expect(usdc.detail).toContain('Last observed 12m ago');
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc().global.chain_allocation}/>);
  expect(html).toContain('Estimated subtotal');expect(html).not.toContain('Net portfolio value</td>');expect(html).not.toContain('Last known');
 });
 it('disagreeing equity reads null the equity, keep the account partial and say so',()=>{
  const acc=account();acc.native_perps={...acc.native_perps,equity_check:{status:'disagrees',precompile_usd:'2.0',block:5}};
  const [m]=coreAccountModels(scope(acc),NOW);
  const equity=m.rows.find(r=>r.id.endsWith(':equity'))!;expect(equity.value).toBeNull();expect(equity.detail).toContain('Equity reads disagree');expect(m.counted).toBe(decimal('5'));
  expect(m.warnings.some(w=>/equity reads disagree/.test(w))).toBe(true);
  const g=globalPortfolioModel(doc(acc),NOW);expect(g.nav).toBeNull();expect(g.partial).toBe(true);expect(g.reason).toBeNull();
  expect(partialPortfolio(g.rows,'USD').net).toBe(decimal('82.24'));
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc().global.chain_allocation}/>);
  expect(html).toContain('Indicative subtotal');
  // The table's own row detail carries the equity-unavailable fact.
  expect(html).toContain('Equity reads disagree');
 });
 it('keeps dust-sized Core holdings visible in their own panels while the position list hides them (Spec 1 supersedes the coverage line)',()=>{
  const acc=account();acc.spot.rows=[{token:0,coin:'USDC',total_units:'0.30',held_units:'0',value_usd:'0.30'}];acc.native_perps={...acc.native_perps,positions:{...acc.native_perps.positions,rows:[]},reported_equity_usd:'0.10',withdrawable_usd:null,margin_used_usd:null};
  const g=globalPortfolioModel(doc(acc),NOW);
  expect(g.partial).toBe(false);expect(g.nav).toBe(decimal('77.64'));
  expect(visibleHoldingGroups(g.rows,'USD').some(group=>group.rows.some(r=>r.venue==='core'))).toBe(false);
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc().global.chain_allocation}/>);
  expect(html).not.toContain('Core holdings hidden');
  // Core dust is hidden by the same rule as EVM dust, and the page says something is hidden rather than dropping it
  // silently. The accounting below still counts.
  expect(html).not.toContain('USDC · 0.3 USDC');
  expect(html).toContain('Holdings under $0.50 and unpriced holdings are hidden.');expect(html).toContain('$0.10');
 });
 it('notional never enters value, and a missing equity read is a partial portfolio, never 4500',()=>{
  const acc=account();acc.native_perps={...acc.native_perps,reported_equity_usd:null,positions:{...acc.native_perps.positions,issues:['perp_equity_unavailable'],complete:false}};
  const g=globalPortfolioModel(doc(acc),NOW);
  expect(g.nav).toBeNull();expect(g.partial).toBe(true);expect(g.reason).toBeNull();
  const partial=partialPortfolio(g.rows,'USD');expect(partial.net).toBe(decimal('82.24'));
  expect(renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc().global.chain_allocation}/>)).toContain('Indicative subtotal');
  expect(g.rows.some(r=>r.value===decimal('4500')||r.value===decimal('-4500'))).toBe(false);
 });
 it('an EVM-only document renders exactly as before',()=>{
  const d=doc();d.core_accounts=[];
  const g=globalPortfolioModel(d,NOW);expect(g.nav).toBe(decimal('77.24'));expect(g.coreAccounts).toHaveLength(0);
  const html=renderToStaticMarkup(<PortfolioView snapshot={d.safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={d.global.chain_allocation}/>);
  expect(html).toContain('Net portfolio value');expect(html).toContain('All managed wallets · All chains');expect(html).not.toContain('Hyperliquid');
 });
 it('the forwarder escrow is one uncounted stranded row on the Spot panel, never a value (Spec 4)',()=>{
  const s=scope();s.forwarder_escrow={forwarder:'0x'+'9'.repeat(40),attributed_units:'0.007',harvest_count:14,forwarder_core_hype_units:'0.007',forwarder_balance_source:'evmEscrows',observed_at_ms:5,status:'observed',note:"Not your Safe's Core balance. Credited to Orbit's forwarder by earlier gas top-ups. No release path is known."};
  const [m]=coreAccountModels(s,NOW);expect(m.rows.some(r=>/escrow|stranded/i.test(r.name)||/escrow/i.test(r.detail))).toBe(false);expect(m.counted).toBe(decimal('6'));
  const d=doc();d.core_accounts=[s];const g=globalPortfolioModel(d,NOW);
  const html=renderToStaticMarkup(<PortfolioView snapshot={d.safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={d.global.chain_allocation}/>);
  // The stranded-escrow line is a caption: it is not a position and has nowhere else to be said.
  expect(html).toContain('HYPE (stranded) · 0.007 HYPE');
  expect(html).toContain('gas forwarder, not your wallet · Not counted');
  expect(html).not.toContain('Source and coverage');expect(html).not.toContain('Top up Core HYPE');expect(g.coreAccounts[0].counted).toBe(decimal('6'));expect(partialPortfolio(g.rows,'USD').net).toBe(decimal('83.24'));
 });
});

/** Parity with chat's counted_core_usd (reads::hypercore): the same fixture table decides "partial" on both surfaces. */
describe('partial status agrees with the chat total',()=>{
 const table:[string,(a:CoreAccount)=>void,boolean][]=[
  ['fresh, every counted row priced, equity read',a=>{a.spot.rows[1]={...a.spot.rows[1],value_usd:'0.30'};},false],
  ['fresh with an unpriced counted dust row',()=>{},true],
  ['stale spot surface',a=>{a.spot.provenance={...fresh(),freshness:'stale'};},true],
  ['unpriced counted spot row',a=>{a.spot.rows[0]={...a.spot.rows[0],value_usd:null};},true],
  ['missing equity with an open position',a=>{a.native_perps={...a.native_perps,reported_equity_usd:null};},true],
  ['no perps at all, spot priced',a=>{a.spot.rows[1]={...a.spot.rows[1],value_usd:'0.30'};a.native_perps={...a.native_perps,reported_equity_usd:null,positions:{...a.native_perps.positions,rows:[]}};},false],
 ];
 it.each(table)('%s',(_name,change,expected)=>{
  const acc=account();change(acc);
  const g=globalPortfolioModel(doc(acc),NOW);
  expect(g.partial).toBe(expected);
  const html=renderToStaticMarkup(<PortfolioView snapshot={doc().safes[0] as typeof approvedPortfolio} aggregate={g} chainAllocation={doc().global.chain_allocation}/>);
  expect(html.includes('Net portfolio value</h1>')).toBe(!expected);
 });
});
