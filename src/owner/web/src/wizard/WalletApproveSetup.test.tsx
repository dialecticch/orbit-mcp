import {describe,expect,it} from 'vitest';
import {approvalWords} from './WalletApproveSetup';

describe('Approve once in your wallet (#233 gap 4)',()=>{
 it('executed: the agent sent it and paid',()=>{
  expect(approvalWords({stage:'executed',status_ok:true})).toEqual({done:true,sentence:'Approved. Your agent sent your setup and paid for it.'});
 });
 it('a failed send says nothing changed, and is not done',()=>{
  const w=approvalWords({stage:'executed',status_ok:false});
  expect(w.done).toBe(false);
  expect(w.sentence).toContain('Nothing changed');
 });
 it('below the threshold the next wallet signs here',()=>{
  // "wallet", never "approval key".
  expect(approvalWords({stage:'collected',have:1,need:2}).sentence).toBe('Signed. 1 more wallet signs next, from this page.');
  expect(approvalWords({stage:'collected',have:1,need:3}).sentence).toBe('Signed. 2 more wallets sign next, from this page.');
 });
 it('never says co-owner, and the page wires it into the review',async()=>{
  const fs=await import('node:fs');
  const src=fs.readFileSync(new URL('./WalletApproveSetup.tsx',import.meta.url),'utf8');
  expect(src).not.toMatch(/co-?owner/i);
  expect(src).toContain("'present_batch_for_signing'");
  expect(src).toContain("'submit_batch_signature'");
  const review=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
  expect(review).toContain('<WalletApproveSetup');
  // The same gates as every other approve action, plus: never while limits are owed but not yet shown (limitsBlock).
  // Never for a batch that can no longer run (dead).
  expect(review).toContain('const walletApprove=!dead&&!signing&&!!scope&&routeKnown&&statusRead&&!!artifact&&!missingRequirements&&!pending&&attemptReady;');
  expect(review).toContain('{walletApprove&&!limitsBlock&&<WalletApproveSetup');
  expect(src).not.toMatch(/approval key/i);
 });
});
