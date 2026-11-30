import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
import {setupPackageName} from './PackageSelection';
const src=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');
// Copy on the setup page.
describe('no raw package ids',()=>{
 it('a name that is only the id reads as words',()=>{
  expect(setupPackageName('dialectic/erc20-transfers','dialectic/erc20-transfers')).not.toContain('dialectic/');
  expect(setupPackageName('dialectic/some-new-thing','dialectic/some-new-thing')).toBe('Some New Thing');
  expect(setupPackageName('dialectic/some-new-thing','Something')).toBe('Something');
 });
 it('the technical list and the package rows name packages the same way',()=>{
  expect(src('./SetupEffects.tsx')).toContain('setupPackageName(p.id,p.name)');
  expect(src('./PackageSelection.tsx')).toContain('const name=setupPackageName(id,available.find(p=>p.id===id)?.name);');
 });
});
describe('the step bar says Approve until the setup ran',()=>{
 it('the review after a complete rail is Approve, Protect only once executed',()=>{
  expect(src('./Wizard.tsx')).toContain('phase={batchPrerequisites?.execution_confirmed?"Protect":"Approve"}>{stopCard}{activated?');
 });
});
