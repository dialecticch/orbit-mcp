import {describe,expect,it,vi} from 'vitest';
import fs from 'node:fs';
import {canPrepareAgain} from './SetupReview';
import {createSetupTransports} from './productionSetupTransport';
// The setup was rejected in the Safe app, the wallet moved past it, or settings changed after it was sent: the page offers
// one "Prepare again" (discard, run setup again, forget the old review).
describe('Prepare again',()=>{
 const st=(execution_status:string,extra={})=>({execution_status,superseded:false,...extra}) as never;
 it('shows for a review that can no longer run, or one kept after a settings change; never otherwise',()=>{
  expect(canPrepareAgain(st('not_observed'),null)).toBe(true);
  expect(canPrepareAgain(null,'Your earlier update was already sent…')).toBe(true);
  expect(canPrepareAgain(st('pending'),null)).toBe(false);
  expect(canPrepareAgain(st('confirmed'),null)).toBe(false);
  expect(canPrepareAgain(st('not_observed',{superseded:true}),null)).toBe(false);
 });
 it('the transport discards through discard_setup_batch with the wallet named',async()=>{
  const fetchMock=vi.fn(async(_u:string,_i?:RequestInit)=>new Response(JSON.stringify({content:[{type:'text',text:JSON.stringify({discarded:true})}]})));
  const {transport}=createSetupTransports('t',fetchMock as never);
  await transport.discardBatch!({chain:'base',chainId:8453,destination:{safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'a'.repeat(40)}} as never);
  const [url,init]=fetchMock.mock.calls[0];
  expect(url).toContain('discard_setup_batch');
  expect(JSON.parse(init!.body as string)).toMatchObject({chain:'base',safe:'base-safe'});
 });
 it('the review wires the control: discard, run again, forget the old identity',()=>{
  const s=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
  expect(s).toContain('>Prepare again</button>');
  expect(s).toMatch(/await transport\.discardBatch\(context\)[\s\S]{0,900}onForgetIdentity\?\.\(\)[\s\S]{0,200}live\.runAuto/);
  expect(fs.readFileSync(new URL('./ProductionSetupAdapter.tsx',import.meta.url),'utf8')).toContain('onForgetIdentity={onForgetIdentity}');
 });
});
