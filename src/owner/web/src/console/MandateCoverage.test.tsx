import {renderToStaticMarkup} from 'react-dom/server';
import {describe,it,expect} from 'vitest';
import {MandateCoverage} from './SettingsPanel';
import type {GlobalMandateInfo} from '../api';
import type {SafeScope} from './ownerNavigation';
const address='0x1111111111111111111111111111111111111111';
const base:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address};
const eth:SafeScope={safe:'eth-safe',chain:'mainnet',chainId:1,address};
const active:GlobalMandateInfo={active:true,schema:'g1',version:1,safes:['base-safe'],coverage:{status:'partial',verification:'active_signed_scope',uncovered_safes:['eth-safe'],safes:[{safe:'base-safe',chain:'base',chain_id:8453,address,status:'covered'},{safe:'eth-safe',chain:'mainnet',chain_id:1,address,status:'uncovered'}]}};
describe('selected Safe and fleet mandate coverage',()=>{
 it('shows a new Safe excluded from the signed fleet before displaying global limits',()=>{
  const html=renderToStaticMarkup(<MandateCoverage active={active} scope={eth}/>);
  // The decision is asserted, not data-model vocabulary.
  expect(html).toContain('These limits do not apply to this wallet.');
  expect(html).toContain('Mandate v1');
  expect(html).toContain('do not apply to every wallet');
  expect(html).toContain('eth-safe');
  expect(html).not.toContain('These limits apply to this wallet.');
  // Words that carry the data model rather than the reader's meaning.
  for(const jargon of ['fleet','signed scope','Coverage for this Safe'])
   expect(html,`${jargon} is back`).not.toContain(jargon);
 });
 it('distinguishes covered selected identity from partial overall fleet',()=>{
  const html=renderToStaticMarkup(<MandateCoverage active={active} scope={base}/>);
  expect(html).toContain('These limits apply to this wallet.');
  expect(html).toContain('do not apply to every wallet');
 });
 it('does not infer coverage from a name or an address reused on another chain',()=>{
  for(const scope of [{...base,chainId:1},{...base,address:'0x2222222222222222222222222222222222222222'}]){
   const html=renderToStaticMarkup(<MandateCoverage active={active} scope={scope}/>);
   expect(html).toContain('could not be verified, so do not assume they do');
   expect(html).not.toContain('This Safe is included');
  }
 });
 it('shows unknown coverage for a legacy or unavailable scope response',()=>{
  const html=renderToStaticMarkup(<MandateCoverage active={{...active,coverage:undefined}} scope={base}/>);
  expect(html).toContain('Which wallets these limits apply to could not be verified');
  expect(html).toContain('so do not assume they do');
 });
});
