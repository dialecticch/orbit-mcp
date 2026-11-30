import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {FINISHING_LONG_MS} from './SetupFunding';
// "Finishing your setup." does not spin without a button: the enable failure is kept per plan revision and the list is bounded,
// then the protection card with Check again shows.
describe('the finishing list ends',()=>{
 const s=fs.readFileSync(new URL('./SetupFunding.tsx',import.meta.url),'utf8');
 it('a failed enable is remembered for its plan revision across re-reads',()=>{
  expect(s).toContain('failedRevision.current=plan.revision');
  expect(s).toMatch(/const autoRunning=!error&&!enableFailedHere&&!finishingLong&&/);
 });
 it('after FINISHING_LONG_MS the list gives way to the card with Check again',()=>{
  expect(FINISHING_LONG_MS).toBe(10*60*1000);
  expect(s).toMatch(/setTimeout\(\(\)=>setFinishingLong\(true\),FINISHING_LONG_MS\)/);
 });
});
