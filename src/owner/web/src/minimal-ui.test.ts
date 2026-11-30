import {readdirSync,readFileSync} from 'node:fs';
import {join} from 'node:path';
import {fileURLToPath} from 'node:url';
import {expect,it} from 'vitest';

// Routine diagnostics belong in the agent/tools, not in a growing collection
// of disclosure drawers. Real editors and consent reviews remain supported.
it('does not reintroduce routine technical drawers on any product page',()=>{
 const offenders:string[]=[];
 function visit(dir:string){for(const entry of readdirSync(dir,{withFileTypes:true})){
  const file=join(dir,entry.name);
  if(entry.isDirectory())visit(file);
  // SignedSteps is the exception: the exact calls owners sign. SetupReview's one fold is checked below.
  else if(file.endsWith('.tsx')&&!/\.test\./.test(file)&&!file.endsWith('SignedSteps.tsx')&&!file.endsWith('SetupReview.tsx')&&/<summary>Technical (?:details?|evidence)<\/summary>/i.test(readFileSync(file,'utf8')))offenders.push(file);
 }}
 visit(fileURLToPath(new URL('.',import.meta.url)));
 expect(offenders).toEqual([]);
});

// Approve (SetupReview) may hold the exact signed calls in one collapsed fold under the plain summary: exactly one such fold,
// never rendered open.
it('keeps the Approve technical fold single and collapsed',()=>{
 const src=readFileSync(fileURLToPath(new URL('./wizard/SetupReview.tsx',import.meta.url)),'utf8');
 const folds=[...src.matchAll(/<details([^>]*)><summary>Technical (?:details?|evidence)<\/summary>/gi)];
 expect(folds).toHaveLength(1);
 expect(folds[0][1]).not.toMatch(/\bopen\b/);
 expect(src.match(/<summary>Technical (?:details?|evidence)<\/summary>/gi)).toHaveLength(1);
});

// The unguided "Connect an existing Safe" panel (raw probe kind pill, module, deploy block, RPC and config JSON) stays deleted:
// nothing mounts it.
it('keeps the raw setup probe result off every product page',()=>{
 const offenders:string[]=[];
 function visit(dir:string){for(const entry of readdirSync(dir,{withFileTypes:true})){
  const file=join(dir,entry.name);
  if(entry.isDirectory())visit(file);
  else if(/\.tsx?$/.test(file)&&!/\.test\./.test(file)&&/pill probe-|deploy block|function SetupResult/.test(readFileSync(file,'utf8')))offenders.push(file);
 }}
 visit(fileURLToPath(new URL('.',import.meta.url)));
 expect(offenders).toEqual([]);
});

// The "waiting to sign" state is gone, so its action and the mandate page's own "Review and sign" button (reachable only as a
// loop back to Pending changes) must not linger as dead UI.
it('keeps no dead review-and-sign action behind',()=>{
 const read=(f:string)=>readFileSync(fileURLToPath(new URL(f,import.meta.url)),'utf8');
 expect(read('./console/PendingChangesPanel.tsx')).not.toMatch(/review-mandate|reviewMandate/);
 expect(read('./console/MandatePanel.tsx')).not.toMatch(/>Review and sign</);
});
