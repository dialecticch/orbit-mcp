import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
// When the review's own prepare gets module_creation_unverified, the page says Orbit couldn't check the setup, with Check again from the start, and tries again by itself only when Orbit says retrying helps.
describe('the review names an unchecked setup',()=>{
 const s=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
 it('keeps the refusal’s retry and says it plainly',()=>{
  expect(s).toContain('const cut=uncheckedFrom(error);if(cut){if(valid())setUnchecked(cut);return;}');
  expect(s).toContain('return {retry:data.retry===true,');
  expect(s).toContain('export const UNCHECKED_AGAIN="Orbit couldn’t check your setup just now and is trying again. Nothing is lost."');
  expect(s).toContain('export const UNCHECKED_OVER="Orbit couldn’t check your setup just now. Nothing is lost."');
 });
});

// After the run's own stop card and its Try again, the review's earlier "couldn't check" card does not come back under "Preparing your setup…" while the new run works.
describe('G6: one answer at a time while setup is tried again',()=>{
 const s=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
 it('the run’s own stop replaces the review’s earlier card, and a new try clears it',()=>{
  expect(s).toContain('useEffect(()=>{if(live.stopped)setUnchecked(null);},[live.stopped]);');
  expect(s).toMatch(/const prepare=\(\)=>run\(async valid=>\{\n  setUnchecked\(null\);/);
 });
});
