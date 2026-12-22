import {expect,test} from 'vitest';
import fixture from './fixtures/portalHoldings.json';
import {decimal,globalPortfolioModel,partialPortfolio,type GlobalPortfolioSnapshot} from './portfolioModel';

// Orbit's rows for the paired page (src/owner/portal_holdings.rs) add up to the total this page shows
// for the same readings. The Rust test keeps the fixture current.
type Row={kind:string;counted:boolean;value_usd:string|null};
const total=(rows:Row[])=>rows.filter(r=>r.counted&&r.value_usd!==null)
 .reduce((s,r)=>s+(r.kind==='loan'?-1n:1n)*decimal(r.value_usd)!,0n);
const owner=(doc:unknown)=>globalPortfolioModel(doc as GlobalPortfolioSnapshot,2_000);

test('a complete reading: the same exact total',()=>{
 const {portfolio,holdings}=fixture.complete,m=owner(portfolio);
 expect(holdings.complete).toBe(true);
 expect(m.nav).not.toBeNull();
 expect(total(holdings.rows)).toBe(m.nav);
});

test('unpriced, last-known and moving money: the same partial total',()=>{
 const {portfolio,holdings}=fixture.partial,m=owner(portfolio);
 expect(holdings.complete).toBe(false);
 expect(m.nav).toBeNull();
 expect(total(holdings.rows)).toBe(partialPortfolio(m.rows,'USD').net);
});
