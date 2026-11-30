import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {proposerScreen} from './Wizard';
// On the owner page, first setup never asks for the proposal-key signature. The user approves the setup with their wallet
// (or the file); the key is asked once, at the first later Safe-app change.
const st=(status:object,authority='needs_owner_signature')=>({id:'proposer_set',label:'Proposer',authority,receipt:null,status}) as never;
describe('the proposal key is not a first-setup screen',()=>{
 it('a proposer waiting on the owner goes to Approve',()=>{
  expect(proposerScreen(st({kind:'waiting',on:'x',actor:'user'}),{walletNotRecorded:false})).toBe('approve');
 });
 it('a Safe-service fault at the proposer goes to Approve too (B5: the file and the wallet need no service)',()=>{
  expect(proposerScreen(st({kind:'could_not_observe',code:'rate_limited'}),{walletNotRecorded:false})).toBe('approve');
 });
 it('a proposer Orbit runs by itself keeps running; a wallet Orbit must still record keeps its screen',()=>{
  expect(proposerScreen(st({kind:'pending'},'auto'),{walletNotRecorded:false})).toBe('auto');
  expect(proposerScreen(st({kind:'waiting',on:'x',actor:'user'}),{walletNotRecorded:true})).toBe('proposer');
  expect(proposerScreen({id:'mandate_signed'} as never,{walletNotRecorded:false})).toBeNull();
 });
 it('the review sends to the Safe app through the one key approval when the key isn’t approved yet',()=>{
  const s=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
  expect(s).toContain('label="Send to your Safe app instead"');
  // A skipped stage at first setup is "not asked yet", so the Safe-app route asks for the key there.
  expect(s).toContain("const proposerApproved=proposerKeyApproved(live.rail);");
 });
});
