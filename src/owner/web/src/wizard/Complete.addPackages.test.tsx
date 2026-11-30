import {describe,it,expect} from 'vitest';
import {addPackagesNotice} from './Complete';
import type {BatchPrerequisites} from '../api';

describe('swap-only finish',()=>{
 it('says how to add packages only while the first selection is open',()=>{
  const open={first_selection_open:true} as unknown as BatchPrerequisites;
  const closed={first_selection_open:false} as unknown as BatchPrerequisites;
  expect(addPackagesNotice(open)).toBe("Swaps are ready. To add more, ask your agent; you'll approve the permissions once.");
  expect(addPackagesNotice(closed)).toBeNull();
  expect(addPackagesNotice(null)).toBeNull();
  expect(addPackagesNotice(undefined)).toBeNull();
 });
});
