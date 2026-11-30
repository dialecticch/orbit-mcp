import {expect,it} from 'vitest';
import {trayHead,NOTHING_TO_APPROVE_HEAD} from './ChangesPage';
// A tray whose only step is "Activating your plan" (nothing to do) is not headed "Changes to approve".
it('the tray says Changes to approve only while a step asks the owner for something',()=>{
 expect(trayHead([{kind:'wait',state:'active'}],0)).toBe(NOTHING_TO_APPROVE_HEAD);
 expect(trayHead([{kind:'safe_transaction',state:'done'},{kind:'wait',state:'active'}],0)).toBe(NOTHING_TO_APPROVE_HEAD);
 expect(trayHead([{kind:'signature',state:'active'},{kind:'wait',state:'active'}],0)).toBe('Changes to approve');
 expect(trayHead([{kind:'wait',state:'active'}],1)).toBe('Changes to approve');
});
