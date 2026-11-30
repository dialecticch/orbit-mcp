import {describe,expect,it} from 'vitest';
import type {GlobalPortfolioSnapshot,PortfolioSnapshot} from './portfolioModel';
import {approvedPortfolio} from './__fixtures__/portfolio';
import {purposeView} from './purposeModel';

const safe=(over:Partial<PortfolioSnapshot>,chain='base',id=8453,addr='1'):PortfolioSnapshot=>({...structuredClone(approvedPortfolio),safe:`${chain}-safe`,chain,chain_id:id,safe_address:'0x'+addr.repeat(40),accounting_basis:'oracle_reference_usd',...over} as PortfolioSnapshot);
const doc=(safes:PortfolioSnapshot[]):GlobalPortfolioSnapshot=>({safes,global:{chain_allocation:{status:'available',scope:'all_configured_safes',currency:'USD',reason:null,chains:safes.map(s=>({chain:s.chain,chain_id:s.chain_id,value:s.nav.amount}))},warnings:[]}} as unknown as GlobalPortfolioSnapshot);

describe('Portfolio by purpose',()=>{
 it('two kinds: a two-part ring, a card each, the loan in red',()=>{
  const v=purposeView(doc([safe({})]));
  expect(v.total).toBe('$77.24');
  expect(v.cards.map(c=>[c.name,c.totalText])).toEqual([['DeFi','$19.13'],['Spot','$58.11']]);
  expect(v.slices.map(s=>s.name)).toEqual(['DeFi','Spot']);
  expect(v.slices.reduce((a,s)=>a+s.fraction,0)).toBeCloseTo(1,3);
  expect(v.cards[1].lines.find(l=>l.name==='Cash')?.sub).toBe('Base · USDC');
  expect(v.cards[0].lines[0].sub).toContain('with a loan');
  expect(v.cashOnly).toBe(false);
 });
 it('an empty kind is hidden, never $0; one kind: no ring',()=>{
  const v=purposeView(doc([safe({nav:{amount:'19.13',currency:'USD',decimals:6},idle_balances:[]})]));
  expect(v.cards.map(c=>c.name)).toEqual(['DeFi']);
  expect(v.slices).toEqual([]);
 });
 it('nothing invested: cash, and what happens next',()=>{
  const v=purposeView(doc([safe({nav:{amount:'500',currency:'USD',decimals:6},positions:[],idle_balances:[{token:'USDC',amount:'500',address:'0x4444444444444444444444444444444444444444',value:'500',quantity_unit:'USDC'}]})]));
  expect(v.cashOnly).toBe(true);expect(v.cards.map(c=>c.name)).toEqual(['Spot']);expect(v.cards[0].lines[0].name).toBe('Cash');
 });
 it('network chips filter the cards and the total says which network',()=>{
  const both=doc([safe({}),safe({nav:{amount:'1',currency:'USD',decimals:6},positions:[],idle_balances:[{token:'USDC',amount:'1',address:'0x5555555555555555555555555555555555555555',value:'1',quantity_unit:'USDC'}]},'mainnet',1,'2')]);
  const all=purposeView(both);
  expect(all.networks.map(n=>n.name)).toEqual(['Base','Ethereum']);
  const eth=purposeView(both,'Ethereum');
  expect(eth.cards.map(c=>c.name)).toEqual(['Spot']);expect(eth.total).toBe('$1.00');
 });
 it('three kinds from a real Hyperliquid account: Spot, DeFi and Perps',()=>{
  const now=Date.now(),fresh={observed_at_ms:now-60_000,source_time_ms:null,freshness:'fresh'};
  const quote={quote_token:0,quote_token_id:'0x06',quote_contract:'0x'+'7'.repeat(40),module:'0x'+'8'.repeat(40),usd_per_quote_unit:'1.00',block:1,block_hash:'0x'+'0'.repeat(64),observed_at_ms:1,source:'configured_module_oracle_reference_usd'};
  const account={account:{address:'0x'+'2'.repeat(40),kind:'master'},mode:'default',mode_issues:[],combined_nav_usd:null,aggregation_status:'separate_surfaces_unreconciled',quote_usd:quote,
   spot:{rows:[{token:0,coin:'USDC',total_units:'5.0',held_units:'0',value_usd:'5.00'}],complete:true,issues:[],provenance:fresh},
   native_perps:{positions:{rows:[{coin:'ETH',signed_size:'-1.5',notional_usd:'4500.0',entry_price_usd:'3000',unrealized_pnl_usd:'-55.00'}],complete:true,issues:[],provenance:{...fresh,source_time_ms:1}},reported_equity_usd:'1.0',withdrawable_usd:'1.0',margin_used_usd:'0.5'}};
  const d={...doc([safe({})]),core_accounts:[{safe:'hyper',safe_address:'0x'+'2'.repeat(40),chain_id:999,source:'https://api.hyperliquid.xyz/info',issues:[],accounts:[account]}]} as unknown as GlobalPortfolioSnapshot;
  const v=purposeView(d);
  expect(v.cards.map(c=>c.name)).toEqual(['DeFi','Spot','Perps']);
  expect(v.slices).toHaveLength(3);
  expect(v.cards[2].caption).toMatch(/Hyperliquid$/);
  expect(v.networks.map(n=>n.name)).toContain('Hyperliquid');
  const perps=v.cards[2];
  expect(perps.totalText).toBe('$1.00');
  expect(perps.lines.map(l=>[l.name,l.value,l.negative])).toEqual([['ETH-PERP · Short','−$55.00',true]]);
  for(const l of perps.lines)expect(`${l.name} ${l.sub}`).not.toMatch(/\bhyper\b/);
 });
 it('a network that could not be read is said, never shown as empty',()=>{
  const d={safes:[{safe:'base-safe',error:'rpc down'}],global:{warnings:[]}} as unknown as GlobalPortfolioSnapshot;
  const v=purposeView(d);
  expect(v.unreadable).toBe(true);expect(v.cards).toEqual([]);
 });
});

// A dust holding counts in every total (it only hides its line), and a chart that hasn't been refreshed doesn't make the page
// say anything couldn't be priced.
describe('rc.1 portal review: totals and the unpriced line',()=>{
 const withDust=()=>{
  const s=safe({});
  s.idle_balances=[...(s.idle_balances??[]),{token:'DUST',amount:'0.13',address:'0x6666666666666666666666666666666666666666',value:'0.13',quantity_unit:'DUST'}];
  s.nav={...s.nav,amount:(Number(s.nav.amount)+0.13).toFixed(2)};
  return s;
 };
 it('a dust row gives the same headline in purposeView and portfolioHeadline',async()=>{
  const {portfolioHeadline}=await import('./homeModel');
  const d=doc([withDust()]);
  (d.global as {chain_allocation:unknown}).chain_allocation={status:'unavailable',reason:'Refresh all Safes to calculate chain allocation.'};
  const v=purposeView(d),h=portfolioHeadline(d);
  expect(v.total).toBe('$77.37');expect(h.value).toBe(v.total);
  expect(v.cards.find(c=>c.name==='Spot')?.totalText).toBe('$58.24');
  expect(v.cards.find(c=>c.name==='Spot')?.lines.some(l=>l.name==='Small balances'&&l.value==='$0.13')).toBe(true);
  expect(v.partial).toBe(false);expect(h.approximate).toBe(false);expect(h.unpriced).toBe(0);
 });
});
