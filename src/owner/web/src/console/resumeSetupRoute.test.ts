import {describe,it,expect} from 'vitest';
import {resumeSetupRoute} from './resumeSetupRoute';
import {parseOwnerNavigation,serializeOwnerNavigation,type OwnerRoute} from './ownerNavigation';
import type {OnboardingStatus,NetworkCapability} from '../api';
const address='0x'+'1'.repeat(40);
const route:OwnerRoute={page:'setup',scope:{safe:'base-safe',chain:'base',chainId:8453,address}};
const networks=[{chain:'base',chain_id:8453},{chain:'hyperevm',chain_id:999}] as NetworkCapability[];
const status:OnboardingStatus={safe:'base-safe',quick_setup:{},setup_resume:{chain:'base',chain_id:8453,safe:'base-safe',address,source_safe:'hyper-safe',source_address:address,source_chain_id:999}};
describe('destination setup resumes persisted source identity',()=>{
 it('restores distinct-chain same-address source and roundtrips the canonical route',()=>{
  const resumed=resumeSetupRoute(route,status,networks)!;
  expect(resumed.scope).toEqual(route.scope);
  expect(resumed.journey).toMatchObject({kind:'add-chain',source:{safe:'hyper-safe',chain:'hyperevm',chainId:999,address},destination:{scope:route.scope},returnTo:'manage_networks'});
  expect(parseOwnerNavigation(serializeOwnerNavigation(resumed))).toEqual({kind:'route',route:resumed});
  expect(resumeSetupRoute(resumed,status,networks)).toBeNull();
 });
 it('refuses mismatched destinations and missing or same-chain sources',()=>{
  for(const change of [{safe:'other'},{address:'0x'+'2'.repeat(40)},{chain_id:1},{source_safe:null},{source_chain_id:8453},{source_chain_id:123456}])expect(()=>resumeSetupRoute(route,{...status,setup_resume:{...status.setup_resume!,...change}},networks)).toThrow();
 });
 it('does not invent a journey for ordinary initial or unrelated pages',()=>{
  expect(resumeSetupRoute(route,{...status,setup_resume:null},networks)).toBeNull();
  expect(resumeSetupRoute({...route,page:'settings'},status,networks)).toBeNull();
  expect(resumeSetupRoute({page:'setup'},status,networks)).toBeNull();
 });
});
