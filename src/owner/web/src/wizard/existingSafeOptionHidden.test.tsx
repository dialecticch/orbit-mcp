import {describe,expect,it} from 'vitest';
import {readFileSync} from 'node:fs';

// Connecting a Safe Orbit did not set up has no way to the console yet, so the setup form never offers it:
// no "I already have a Safe wallet" on the start screen and no "Connect an existing wallet" choice.
describe('the setup form on the page',()=>{
 const adapter=readFileSync(new URL('./ProductionSetupAdapter.tsx',import.meta.url),'utf8');
 const gather=adapter.slice(adapter.indexOf('gather:submit=><GatherForm'));
 const mount=gather.slice(0,gather.indexOf('/>'));
 it('is mounted without the existing-wallet route',()=>{
  expect(mount).toContain('<GatherForm');
  expect(mount).not.toContain('onExisting');
 });
 it('is the only GatherForm the page mounts',()=>{
  const app=readFileSync(new URL('../App.tsx',import.meta.url),'utf8');
  expect(app).not.toContain('<GatherForm');
  expect(adapter.split('<GatherForm').length-1).toBe(1);
 });
});
