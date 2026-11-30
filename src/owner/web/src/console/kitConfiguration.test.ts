import {describe,it,expect} from 'vitest';
import {kitConfigurationFace} from './KitConfigurationPanel';

/** A state Orbit can detect it must also be able to repair, from the product. */
describe('Orbit configuration card',()=>{
 it('offers the repair only where the repair is justified',()=>{
  const stale=kitConfigurationFace({root_state:'stale_local_pin'})!;
  expect(stale.headline).toBe('Your wallet is up to date; Orbit isn’t.');
  // The exact wording is the point here, so the positive is specific.
  expect(stale.primary).toEqual({label:'Refresh from your wallet'});
  expect(stale.consent).toContain('signs nothing and sends nothing');
  // An unrecognised root is not an Orbit that is behind, so there is no repair
  // and no claim about which side is right.
  const unknown=kitConfigurationFace({root_state:'unknown_root'})!;
  expect(unknown.primary).toBeNull();
  expect(unknown.sentence).toContain('Check your wallet before acting');
  const bare=kitConfigurationFace({root_state:'not_configured'})!;
  expect(bare.primary).toBeNull();
  // A read that failed is not a mismatch and never reports one.
  const unreadable=kitConfigurationFace({root_state:'unreadable'})!;
  expect(unreadable.primary).toEqual({label:'Read again'});
  expect(unreadable.sentence).toContain('Nothing about your wallet has changed.');
 });

 it('says nothing at all when Orbit and the Safe agree',()=>{
  expect(kitConfigurationFace({root_state:'matched'})).toBeNull();
  expect(kitConfigurationFace(null)).toBeNull();
 });

 it('never asks anyone to edit a file and never says the Safe is wrong',()=>{
  for(const state of ['stale_local_pin','unknown_root','not_configured','unreadable'] as const){
   const face=kitConfigurationFace({root_state:state})!;
   const text=`${face.headline} ${face.sentence} ${face.consent??''}`;
   // Non-vacuity: every forbidden word is absent from an empty string too, so a face that lost its words would pass this
   // guard; there must be something to inspect first.
   expect(face.headline.trim().length,`the ${state} face has no headline`).toBeGreaterThan(0);
   expect(face.sentence.trim().length,`the ${state} face has no sentence`).toBeGreaterThan(0);
   for(const forbidden of ['config.toml','edit the file','your Safe is wrong','rootfile'])
    expect(text.toLowerCase()).not.toContain(forbidden.toLowerCase());
  }
 });
});

// The two 32-byte hashes are technical detail. They sit
// in the collapsed "Other options" drawer, never in the card's main view.
import {renderToStaticMarkup} from 'react-dom/server';
import {createElement} from 'react';
import {KitRootDetails} from './KitConfigurationPanel';
describe('Orbit configuration hashes',()=>{
 it('show only inside the collapsed drawer',()=>{
  const live='0x'+'ab'.repeat(32),ours='0x'+'cd'.repeat(32);
  const html=renderToStaticMarkup(createElement(KitRootDetails,{facts:{root_state:'unknown_root',onchain_root:live,library_root:ours}}));
  expect(html.startsWith('<details')).toBe(true);
  expect(html).not.toContain(' open');
  expect(html).toContain('<summary>Other options</summary>');
  const outside=html.replace(/<details[\s\S]*<\/details>/,'');
  expect(outside).not.toContain(live);expect(outside).not.toContain(ours);
  expect(html).toContain(live);expect(html).toContain(ours);
 });
});
