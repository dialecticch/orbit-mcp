import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
// "Open console" after setup opens Overview (home), never Portfolio or Settings.
const read=(f:string)=>fs.readFileSync(new URL(f,import.meta.url),'utf8');
describe('Open console lands on Overview',()=>{
 it('the setup page’s console exits navigate home',()=>{
  expect(read('./ProductionSetupAdapter.tsx')).toContain("onManage={()=>navigate({page:'home',");
  expect(read('./SetupFunding.tsx')).not.toMatch(/onOpenConsole=\{[^}]*page:'portfolio'/);
  expect(read('./Wizard.tsx')).toContain('onClick={onManage ?? onConsole}>Open console');
 });
});
