import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {safeLink} from './SetupReview';
const src=()=>fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
const SAFE='0x'+'a'.repeat(40);
const context={chain:'base',chainId:8453,destination:{safe:'base-safe',chain:'base',chainId:8453,address:SAFE}} as never;
const artifact=(url:string)=>({body:{primary_action:{url}}}) as never;

// After switching from the file to the queue, "Open your wallet" opens the queue, not the Transaction Builder link frozen into the artifact when it was generated.
describe('the queue link is built from the network',()=>{
 it('prefers the Safe queue for this wallet over the frozen primary action',()=>{
  expect(safeLink(artifact('https://app.safe.global/apps/open?safe=base:'+SAFE+'&appUrl=x'),context)).toBe(`https://app.safe.global/transactions/queue?safe=base:${SAFE}`);
 });
 it('falls back to the primary action only when the network has no queue link',()=>{
  const other={chain:'zz',chainId:5,destination:{safe:'s',chain:'zz',chainId:5,address:SAFE}} as never;
  expect(safeLink(artifact('https://example.org/q'),other)).toBe('https://example.org/q');
 });
});

// The file route promises protection turns on by itself; the download records the acknowledgement.
describe('download records the protection acknowledgement',()=>{
 it('download() acknowledges before handing over the file',()=>{
  const body=src().match(/const download=\(\)=>run\(async valid=>\{([\s\S]*?)\n \}?\);/)?.[1]??src().split('const download=')[1].slice(0,400);
  expect(body.indexOf('ackProtection()')).toBeGreaterThan(-1);
  expect(body.indexOf('ackProtection()')).toBeLessThan(body.indexOf('createObjectURL'));
 });
});

// "They sign and execute in the Safe app" never says who.
describe('waiting copy says who',()=>{
 it('no bare "They sign"',()=>{
  expect(src()).not.toContain('They sign and execute in the Safe app');
  expect(src()).toContain('Sign and execute it in your Safe app. This page updates by itself.');
 });
});
