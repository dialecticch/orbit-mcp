import {readdirSync,readFileSync} from 'node:fs';
import {join,relative} from 'node:path';
import {fileURLToPath} from 'node:url';
import {isValidElement,type ReactNode} from 'react';
import {renderToStaticMarkup} from 'react-dom/server';
import {describe,expect,it} from 'vitest';
import {Glyph,withGlyphs} from './components/Glyph';

// The shipped fonts cannot draw these characters, so a bare one shows as a
// missing-glyph box. Rendered text routes them through Glyph, which draws the
// mark and keeps the character for copy, search and screen readers.

// Text a node carries, read from the React tree rather than from markup.
const textOf=(n:ReactNode):string=>{
 if(typeof n==='string')return n;
 if(Array.isArray(n))return n.map(textOf).join('');
 if(isValidElement(n)){const p=n.props as {children?:ReactNode;c?:string};return p.children!==undefined?textOf(p.children):(p.c??'');}
 return '';
};

const root=fileURLToPath(new URL('.',import.meta.url));
function sources(dir=root,out:string[]=[]):string[]{
 for(const entry of readdirSync(dir,{withFileTypes:true})){
  const file=join(dir,entry.name);
  if(entry.isDirectory()){if(!/fixtures?$/.test(entry.name))sources(file,out);}
  else if(/\.tsx$/.test(file)&&!/\.test\./.test(file)&&!/preview\.tsx$/.test(file)&&!/Glyph\.tsx$/.test(file))out.push(file);
 }
 return out;
}
function code(text:string):string{
 return text
  .replace(/\/\*[\s\S]*?\*\//g,'')
  .replace(/\{\s*\/\*[\s\S]*?\*\/\s*\}/g,'')
  .replace(/(^|[^:'"`])\/\/.*$/gm,'$1')
  .replace(/aria-label=(?:"[^"]*"|\{[^}]*\})/g,'');
}

describe('drawn glyphs',()=>{
 it('no rendered JSX text holds a character the fonts cannot draw',()=>{
  const bad:string[]=[];
  for(const file of sources()){
   const text=code(readFileSync(file,'utf8'));
   for(const m of text.matchAll(/>[^<>{}]*[→↗↑↓≈][^<>{}]*</g))bad.push(`${relative(root,file)}: ${m[0].trim()}`);
   // A string built with these characters must reach the page through withGlyphs.
   if(!text.includes('withGlyphs('))for(const m of text.matchAll(/['"`]≈ /g))bad.push(`${relative(root,file)}: ${m[0]}`);
  }
  expect(bad).toEqual([]);
 });

 it('Glyph names each mark and keeps the character',()=>{
  const cases=[['→','right'],['↗','up-right'],['↑','up'],['↓','down'],['≈','approx']] as const;
  for(const [c,name] of cases){
   expect(renderToStaticMarkup(<Glyph c={c}/>)).toBe(`<span class="drawn-glyph" data-glyph="${name}">${c}</span>`);
  }
 });

 it('withGlyphs swaps only those characters and keeps the text',()=>{
  expect(withGlyphs('plain text')).toBe('plain text');
  const html=renderToStaticMarkup(<p>{withGlyphs('Spend USDC → Base ≈ 4')}</p>);
  expect(html).toBe('<p>Spend USDC <span class="drawn-glyph" data-glyph="right">→</span> Base <span class="drawn-glyph" data-glyph="approx">≈</span> 4</p>');
  expect(textOf(withGlyphs('Spend USDC → Base ≈ 4'))).toBe('Spend USDC → Base ≈ 4');
 });
});
