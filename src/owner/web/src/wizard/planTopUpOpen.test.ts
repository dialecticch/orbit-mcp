import {expect,it} from 'vitest';
import {PLAN_RUN_EVERY_MS,PLAN_RUN_MAX,PLAN_TOP_UP_PATIENCE_MS,planRunOutcome,planTopUpOpen} from './SetupFunding';

// The plan's Safe-paid top-up on Base runs first and the gas move waits for it. While it is open (waiting between swaps, or
// sending), the add-network page keeps running the plan without using up its tries, so it doesn't fall back to "send it yourself".
const reply=(topUp:string|null,route='waiting')=>({status:'active',networks:[
 {chain:'base',lines:topUp?[{kind:'safe_top_up',state:{state:topUp}}]:[]},
 {chain:'mainnet',lines:[{kind:'gas_route',state:{state:route}}]}]});

it('an open top-up keeps the page running the plan',()=>{
 expect(planTopUpOpen(reply('waiting'))).toBe(true);
 expect(planTopUpOpen(reply('attempted'))).toBe(true);
 expect(planRunOutcome(reply('waiting'),'mainnet','gas_route')).toBe('continue');
});

it('a finished, failed or absent top-up uses tries as before',()=>{
 for(const s of ['sent','not_needed','failed'])expect(planTopUpOpen(reply(s))).toBe(false);
 expect(planTopUpOpen(reply(null))).toBe(false);
 expect(planTopUpOpen(null)).toBe(false);
 expect(planRunOutcome(reply('failed','failed'),'mainnet','gas_route')).toBe('line_failed');
});

it('the patience outlasts the tries it saves',()=>{
 expect(PLAN_TOP_UP_PATIENCE_MS).toBeGreaterThan(PLAN_RUN_MAX*PLAN_RUN_EVERY_MS);
});
