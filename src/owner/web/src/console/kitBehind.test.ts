import {describe,it,expect} from 'vitest';
import {subscriptionRootFace,operatorNotAuthorizedFace} from './kitBehind';

/** The sub-case keys on which condition failed, never on what the response carries: a bare Safe (no module enabled, a library present) must not be told its Orbit's copy is out of date. */
describe('a root mismatch says which thing is behind',()=>{
 const root=(d:string)=>`0x${d.repeat(64)}`;

 it('a bare Safe with a library present is told to set the Safe up, not to update Orbit',()=>{
  const face=subscriptionRootFace({status:'needs_root',module_enabled:false,required_root:root('a'),installed_root:root('b')})!;
  expect(face.headline).toBe('This wallet isn’t set up for your agent yet.');
  expect(face.sentence).toContain('Orbit isn’t turned on for this wallet');
  expect(face.primary).toEqual({label:'Set up this wallet',action:'set-up'});
  // The second asserts the action rather than the label: a negative pinned to a string goes vacuously true when the
  // button is renamed.
  expect(face.sentence).not.toContain('out of date');
  expect(face.primary.action).not.toBe('update-kit');
 });

 /**
  * A missing required root answers two questions. A copy that is present and current but holds no leaf for these terms
  * is not an Orbit that is behind, and telling that person to update it cannot work.
  */
 it('a current library that cannot authorise these terms is never told to update itself',()=>{
  const incompatible=subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:null,installed_root:root('b'),library_present:true})!;
  expect(incompatible.sentence).toContain('can’t authorise these exact payment terms');
  expect(incompatible.sentence).toContain('Nothing is wrong with your wallet');
  expect(incompatible.detail).toContain('Subscription Payment Rail');
  expect(incompatible.primary).toEqual({label:'Open Packages',action:'open-packages'});
  expect(incompatible.sentence).not.toContain('out of date');
  expect(incompatible.sentence).not.toContain('can’t read its copy');
 });

 it('an Orbit that cannot read its copy and an Orbit whose copy is behind are different sentences',()=>{
  const unreadable=subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:null,installed_root:root('b')})!;
  expect(unreadable.sentence).toContain('can’t read its copy');
  expect(unreadable.primary.action).toBe('update-kit');
  expect(unreadable.copyDetailsOnFailure).toBe(true);
  const behind=subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:root('a'),installed_root:root('b')})!;
  expect(behind.sentence).toContain('copy of your permissions is out of date');
  expect(behind.sentence).toContain('Your wallet is already correct');
  expect(behind.primary.action).toBe('update-kit');
 });

 it('case ordering is module, then a missing leaf, then a differing root',()=>{
  // Every one of these is missing the module too; the module wins each time.
  for(const required of [null,root('a')])
   expect(subscriptionRootFace({status:'needs_root',module_enabled:false,required_root:required,installed_root:root('b')})!.primary.action).toBe('set-up');
 });

 it('says nothing for a plan that is not in this state, and never claims the Safe is wrong',()=>{
  for(const status of ['ready','already_approved','already_active','reconcile_required'])
   expect(subscriptionRootFace({status,module_enabled:false})).toBeNull();
  expect(subscriptionRootFace(null)).toBeNull();
  const faces=[
   subscriptionRootFace({status:'needs_root',module_enabled:false}),
   subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:null}),
   subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:root('a'),installed_root:root('b')}),
   operatorNotAuthorizedFace('Configured operator is not authorized on this module; complete operator setup before approval'),
  ];
  for(const face of faces){
   expect(face).not.toBeNull();
   // Non-vacuity: a face whose words went missing contains no forbidden word either, so prove there are words before forbidding any.
   expect(face!.headline.trim().length).toBeGreaterThan(0);
   expect(face!.sentence.trim().length).toBeGreaterThan(0);
   for(const forbidden of ['root','library','Merkle','config.toml','leaf'])
    expect(`${face!.headline} ${face!.sentence} ${face!.detail??''}`.toLowerCase()).not.toContain(forbidden.toLowerCase());
   expect(face!.sentence).not.toContain('your Safe is wrong');
  }
 });

 it('the case where a root matches but the status still refuses says the honest thing',()=>{
  const same=subscriptionRootFace({status:'needs_root',module_enabled:true,required_root:root('a'),installed_root:root('A')})!;
  expect(same.headline).toBe('This plan can’t be paid yet.');
  expect(same.sentence).toContain('can’t prepare the payment');
  expect(same.sentence).not.toContain('out of date');
 });

 it('the operator refusal is its own face and says nothing was charged',()=>{
  const face=operatorNotAuthorizedFace('Configured operator is not authorized on this module; complete operator setup before approval')!;
  expect(face.headline).toBe('Your agent isn’t authorized on this wallet yet.');
  expect(face.sentence).toContain('nothing was charged');
  expect(face.primary).toEqual({label:'Finish setup',action:'finish-setup'});
  expect(operatorNotAuthorizedFace('something else entirely')).toBeNull();
  expect(operatorNotAuthorizedFace(null)).toBeNull();
 });
});
