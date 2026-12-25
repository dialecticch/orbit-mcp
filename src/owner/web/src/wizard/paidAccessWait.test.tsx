import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {paidAccessWait,PAID_WAIT_WORDS,setupStop,preparationFailure} from './envelope';
// A paid package waiting for an access code's grant is a wait the page names, and retries by itself.
describe('paid access still being confirmed',()=>{
 it('is said as a wait that Orbit retries by itself, never "still being installed"',()=>{
  expect(PAID_WAIT_WORDS('Basic')).toBe('Your access code’s Basic access is still being confirmed. Orbit checks again by itself, or you can choose again without it. Nothing was sent.');
  expect(PAID_WAIT_WORDS('Basic')).not.toMatch(/install/i);
 });
 it('is read from the run’s stop code and from the install row, not only composition',()=>{
  expect(paidAccessWait({stopped_code:'paid_access_pending'})).toBe(PAID_WAIT_WORDS('paid package'));
  expect(paidAccessWait({corridor:{packages:[{package_id:'dialectic/orbit-basic',ok:undefined,code:'paid_access_pending'}]}})).toBe(PAID_WAIT_WORDS('Basic'));
  const report={stopped_code:'paid_access_pending',corridor:{packages:[{package_id:'dialectic/orbit-basic',code:'paid_access_pending'}]}};
  expect(preparationFailure(report)).toBeNull();
  expect(setupStop(report,'Base')).toBeNull();
 });
 const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');
 it('the setup run is tried again by itself while it waits',()=>{
  expect(src('./Wizard.tsx')).toMatch(/if\(!paidWait\|\|running\|\|secondRead\)return;const t=setTimeout\(\(\)=>void run\(\),PAID_WAIT_RETRY_MS\)/);
 });
 it('the review treats a paid_access_pending refusal as that wait, not as installing',()=>{
  const s=src('./SetupReview.tsx');
  expect(s).toContain("refusalData(error)?.code==='paid_access_pending'");
  expect(s).toContain('setPaidRefused(');
 });
});
