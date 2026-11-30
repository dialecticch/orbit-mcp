import { describe,it,expect } from 'vitest';
import { packageAccess } from './packageAccess';
import type { BillingStatus } from '../api';
const base: BillingStatus = {safe:'alice',safe_source:'explicit',safe_address:'0x1111111111111111111111111111111111111111',curators:[{
  curator:'issuer',package_id:'issuer/base',endpoint:'https://issuer.invalid',read:'reported',safe_binding:{matches:true},
  package_access:{status:'verified',rank:2},billing:{effective_tier:{id:'pro',rank:2,paid_rank:0,granted_rank:2},layers:[],indexed_as_of:null},
}]};
describe('package access and billing navigation',()=>{
 it('uses backend-verified access for grants without claiming payment',()=>{
   expect(packageAccess(base,'alice','issuer','pro')).toBe('entitled');
 });
 it('does not turn missing, malformed, mismatched or pending status into unpaid',()=>{
   expect(packageAccess(null,'alice','issuer','pro')).toBe('unknown');
   expect(packageAccess(base,'bob','issuer','pro')).toBe('unknown');
   for(const update of [{read:'unanswered' as const},{package_access:undefined},{package_access:{status:'unknown' as const}},
     {package_access:{status:'verified' as const,rank:0},payment_progress:{state:'awaiting_index'}}])
     expect(packageAccess({...base,curators:[{...base.curators[0],...update}]},'alice','issuer','pro')).toBe('unknown');
   expect(packageAccess({...base,curators:[{...base.curators[0],safe_binding:{matches:false}}]},'alice','issuer','pro')).toBe('mismatch');
 });
 it('offers an upgrade only for a verified lower tier',()=>{
   expect(packageAccess({...base,curators:[{...base.curators[0],package_access:{status:'verified',rank:1}}]},'alice','issuer','pro')).toBe('unpaid');
 });
});
