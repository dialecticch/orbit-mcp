import {describe,expect,it} from 'vitest';
import fs from 'node:fs';
// When the review's own prepare gets module_creation_unverified, the page says Orbit couldn't check the setup, with Try again only when Orbit says retrying helps.
describe('the review names an unchecked setup',()=>{
 const s=fs.readFileSync(new URL('./SetupReview.tsx',import.meta.url),'utf8');
 it('keeps the refusal’s retry and says it plainly',()=>{
  expect(s).toContain("if(refusalData(error)?.code==='module_creation_unverified'){if(valid())setUnchecked({retry:refusalData(error)?.retry===true});return;}");
  expect(s).toContain('Orbit couldn’t check your setup safely just now, so nothing was prepared and nothing was sent.');
  expect(s).toMatch(/unchecked\.retry\?\{label:'Try again'/);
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
