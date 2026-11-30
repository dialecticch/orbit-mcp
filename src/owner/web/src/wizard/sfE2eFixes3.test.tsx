// Small copy and routing checks from the browser re-run.
import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {setupPackageLine,setupPackageName} from './PackageSelection';
const read=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');
describe('H2: while Orbit checks what happened in the Safe app',()=>{
 it('the earlier "waiting in your Safe app" answer is not shown above the checking line',()=>{
  const s=read('./SetupReview.tsx');
  expect(s).toMatch(/\{resultSentence&&!executed&&!dead&&!outcomeWait&&routeAnswerShown\(/);
 });
});
describe('H6: adding a network, Confirm your setup',()=>{
 it('names packages in words, never raw ids, and the approval in plain words',()=>{
  const s=read('./GatherForm.tsx');
  expect(s).not.toContain('Export for owner review and submission');
  expect(s).not.toMatch(/value:packages\.join\(/);
  expect(s).toMatch(/packages\.map\(id=>setupPackageName\(id\)\)\.join\(', '\)/);
  expect(setupPackageName('dialectic/gas-top-up')).not.toContain('/');
  expect(setupPackageName('dialectic/starter-kit')).not.toContain('/');
 });
 it('Hyperliquid Perpetuals says what it does',()=>{
  expect(setupPackageLine('dialectic/hyperliquid-perps')).toMatch(/Hyperliquid/);
 });
});
