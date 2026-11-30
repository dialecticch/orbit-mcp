import {describe,it,expect} from 'vitest';
import {featureMutation,requireFeatureScope,featureIdentity,type FeatureDraftStatus} from './featureDraft';
import {ScopedOperation} from './scopedOperation';
const a='0x'+'1'.repeat(40),b='0x'+'2'.repeat(40);
const status=(safe=a):FeatureDraftStatus=>({chain:'mainnet',safe:'demo',safe_address:safe,scope:{chain_id:1,draft_scope:'safe',draft_editable:true},draft:{safe_address:safe,revision:'revision-a'}});
describe('feature mutation identity and revision boundary',()=>{
 it('sends exact canonical scope and revision for edits and the confirmation schema',()=>{
  const saved=featureMutation(status(),'ethereum',{values:{unit:'ETH'}});
  expect(saved).toEqual({chain:'mainnet',safe:'demo',expected_safe:a,expected_revision:'revision-a',values:{unit:'ETH'}});
  const confirmed=featureMutation(status(),'mainnet',{revision:'revision-a'},true);
  expect(confirmed).toEqual({chain:'mainnet',safe:'demo',expected_safe:a,revision:'revision-a'});
 });
 it('rejects mismatched response identities, missing scoped identity and noneditable state',()=>{
  expect(()=>requireFeatureScope(status(),'base','demo',a)).toThrow('different wallet or chain');
  expect(()=>requireFeatureScope(status(),'mainnet','other',a)).toThrow();
  expect(()=>requireFeatureScope(status(),'mainnet','demo',b)).toThrow();
  expect(()=>featureMutation({...status(),safe_address:undefined,draft:{revision:'a'}},'mainnet',{})).toThrow('identity');
  expect(()=>featureMutation({...status(),scope:{chain_id:1,draft_scope:'safe',draft_editable:false}},'mainnet',{})).toThrow('unavailable');
  expect(()=>featureMutation({...status(),draft:{safe_address:b,revision:'a'}},'mainnet',{})).toThrow('inconsistent');
 });
 it('retains predeployment drafts and uses the latest revision between save and skip',()=>{
  expect(featureMutation({chain:'base',draft:{revision:'before'}},'base',{})).toEqual({chain:'base',expected_revision:'before'});
  const after={...status(),draft:{...status().draft,revision:'after-save'}};
  expect(featureMutation(after,'mainnet',{}).expected_revision).toBe('after-save');
 });
 it('drops old scope completions and releases only the matching busy operation',()=>{
  const op=new ScopedOperation();op.select(featureIdentity(status(),'mainnet'));const old=op.begin()!;
  expect(op.begin()).toBeNull();op.select(featureIdentity(status(b),'mainnet'));const current=op.begin()!;
  expect(op.valid(old)).toBe(false);expect(op.finish(old)).toBe(false);expect(op.begin()).toBeNull();
  expect(op.valid(current)).toBe(true);expect(op.finish(current)).toBe(true);expect(op.begin()).not.toBeNull();
 });
});
