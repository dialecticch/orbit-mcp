import {describe,expect,it} from 'vitest';
import {isSetupBusy,setSetupBusy} from './setupActivity';
describe('T7: setup activity signal',()=>{
 it('reports busy only while the wizard says a request is running or unconfirmed',()=>{
  expect(isSetupBusy()).toBe(false);setSetupBusy(true);expect(isSetupBusy()).toBe(true);setSetupBusy(false);expect(isSetupBusy()).toBe(false);
 });
});
