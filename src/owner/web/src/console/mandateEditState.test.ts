// An edit that was not proposed yet never reads as
// awaiting a signature, and a disabled "Propose changes" says why.
import {describe,expect,it} from 'vitest';
import {fieldValueIn} from '../components/MandateView';
import {proposeBlockedReason} from './MandatePanel';
describe('mandate edit state',()=>{
 it('a local edit reads "Not proposed yet", never "Awaiting your signature"',()=>{
  const line=fieldValueIn('caps.per_tx','1000','edited');
  expect(line.startsWith('Not proposed yet · ')).toBe(true);
  expect(line).not.toContain('Awaiting');
 });
 it('a disabled Propose changes has a plain reason',()=>{
  expect(proposeBlockedReason({busy:false,proposed:false,hasBase:true,undecided:0,changed:true})).toBeNull();
  expect(proposeBlockedReason({busy:false,proposed:false,hasBase:true,undecided:0,changed:false})).toBe('Change a setting to propose it.');
  expect(proposeBlockedReason({busy:false,proposed:false,hasBase:true,undecided:3,changed:true})).toBe('Fill in the 3 settings that are still empty first.');
  expect(proposeBlockedReason({busy:false,proposed:false,hasBase:true,undecided:1,changed:true})).toBe('Fill in the 1 setting that is still empty first.');
  expect(proposeBlockedReason({busy:false,proposed:true,hasBase:true,undecided:0,changed:true})).toBe('A proposal is already waiting for your signature under Approvals.');
  expect(proposeBlockedReason({busy:false,proposed:false,hasBase:false,undecided:0,changed:true})).toBe('Reload settings before proposing changes.');
  expect(proposeBlockedReason({busy:true,proposed:false,hasBase:true,undecided:0,changed:true})).toBeNull();
 });
});
