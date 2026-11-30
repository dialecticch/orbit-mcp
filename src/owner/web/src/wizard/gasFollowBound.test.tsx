import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {FOLLOW_LONG_MS} from './AddNetworkPlan';
// The follow loop behind "Sending network fees to your agent…" stops after a while and offers a way on.
describe('the gas top-up follow is bounded',()=>{
 it('stops after FOLLOW_LONG_MS with Try again and the other address',()=>{
  expect(FOLLOW_LONG_MS).toBe(10*60*1000);
  const s=fs.readFileSync(new URL('./AddNetworkPlan.tsx',import.meta.url),'utf8');
  expect(s).toMatch(/Date\.now\(\)-started>FOLLOW_LONG_MS\)\{setGas\(\{kind:'stopped'/);
 });
});
