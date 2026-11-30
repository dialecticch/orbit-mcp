import {readFileSync,readdirSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {describe,expect,it} from 'vitest';

// Always show the full address, no shortcuts: in the console too, not only the wizard (wizard/bundle.test.ts).
// `0x7A1c…9dEf` compares equal to any address sharing its ends, which is how a wrong destination hides. Same shape
// check as the wizard's guard.
const SHORTENER=/slice\(\s*0\s*,\s*\d+\s*\)[\s\S]{0,80}slice\(\s*-\s*\d+\s*\)/;
// Not addresses: a bridge operation id is a reference, never a destination to compare.
const NOT_AN_ADDRESS=new Set(['portfolioModel.ts']);
const sourcesIn=(dir:string)=>readdirSync(dir).filter(f=>/\.(ts|tsx)$/.test(f)&&!/\.test\.tsx?$/.test(f)).map(f=>join(dir,f));
describe('console addresses are never truncated',()=>{
 const here=fileURLToPath(new URL('.',import.meta.url));
 const files=[...sourcesIn(here),...sourcesIn(join(here,'ui')),join(here,'..','App.tsx')];
 it('has sources to check',()=>{expect(files.length).toBeGreaterThan(20);});
 it('contains no address-shortening helper',()=>{
  const offenders=files.filter(f=>!NOT_AN_ADDRESS.has(f.split('/').pop()!)&&SHORTENER.test(readFileSync(f,'utf8'))).map(f=>f.split('/').pop());
  expect(offenders,'an address-shortening helper is back').toEqual([]);
 });
});
