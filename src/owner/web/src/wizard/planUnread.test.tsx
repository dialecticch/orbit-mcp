// Adding a network: a spending plan Orbit can't work out (for example, the fee for moving network fees can't be priced)
// is waited out a bounded number of answers, then the owner gets the send-it-yourself step with one line saying why.
import fs from 'node:fs';
import {expect,it} from 'vitest';
import {PLAN_RUN_EVERY_MS,PLAN_UNREAD_MAX,planReadFailure,planUnworked} from './SetupFunding';
import {PLAN_FUND_FALLBACK,PLAN_FUND_UNREAD} from './Wizard';

const err=(data:unknown)=>Object.assign(new Error('x'),{status:400,data});
const unpriced=err({code:'gas_price_unavailable',retry:true});

it('a plan that can’t be read is read again a bounded number of times, then the owner sends the fees',()=>{
  const seen:string[]=[];
  for(let before=0;before<PLAN_UNREAD_MAX;before++)seen.push(planReadFailure(unpriced,before));
  expect(seen.slice(0,-1).every(s=>s==='unread')).toBe(true);
  expect(seen[seen.length-1]).toBe('unreadable');
  // The whole wait is short: under two minutes of "Nothing for you to do".
  expect((PLAN_UNREAD_MAX-1)*PLAN_RUN_EVERY_MS).toBeLessThanOrEqual(120_000);
  expect(PLAN_UNREAD_MAX).toBeGreaterThanOrEqual(2);
  expect(planUnworked(unpriced)).toBe(true);
});
it('a read that never reached Orbit is only read again and never counted',()=>{
  for(const before of [0,PLAN_UNREAD_MAX-1,PLAN_UNREAD_MAX*5])expect(planReadFailure(new Error('network'),before)).toBe('unread');
  expect(planUnworked(new Error('network'))).toBe(false);
  expect(planUnworked(err({code:'plan_busy'}))).toBe(false);
  expect(planUnworked(err({code:'source_gas_short',retry:false}))).toBe(false);
});
it('a typed refusal still goes straight to the funding step, and a busy plan is only waited for',()=>{
  expect(planReadFailure(err({code:'source_gas_short',retry:false}),0)).toBe('refused');
  for(const before of [0,PLAN_UNREAD_MAX,PLAN_UNREAD_MAX*5])expect(planReadFailure(err({code:'plan_busy'}),before)).toBe('busy');
});
it('the line above the funding step says why, in plain words, and differs from a plan that ran and failed',()=>{
  expect(PLAN_FUND_UNREAD).toBe('Orbit couldn’t work out how to move your agent’s network fees just now, so nothing was moved. Send them yourself below.');
  expect(PLAN_FUND_UNREAD).not.toBe(PLAN_FUND_FALLBACK);
  for(const w of ['quote','bridge','Relay','gas','RPC','price_unavailable'])expect(PLAN_FUND_UNREAD).not.toContain(w);
});
it('the wizard counts unread reads, starts over on a read that answers, and shows the matching line',()=>{
  const s=fs.readFileSync(new URL('./Wizard.tsx',import.meta.url),'utf8');
  expect(s).toMatch(/planReadFailure\(e,planUnread\.current\)/);
  expect(s).toMatch(/planUnread\.current=0/);
  expect(s).toMatch(/if\(planUnworked\(e\)\)planUnread\.current\+=1/);
  expect(s).toContain('endFirst(null,why==="unreadable"?PLAN_FUND_UNREAD:PLAN_FUND_FALLBACK)');
  expect(s).toContain('fundNote={planFund === "fallback" ? fundLine.current : undefined}');
});
