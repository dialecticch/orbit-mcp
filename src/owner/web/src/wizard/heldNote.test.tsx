import {create} from 'react-test-renderer';
import {expect,it} from 'vitest';
import {readFileSync} from 'node:fs';
import {SetupSitting} from './Wizard';

// while a status answer keeps a fact Orbit could not determine, the step stays and a short line says it is checking.
it('a held step says it is checking, and an ordinary one says nothing extra',()=>{
 const held=JSON.stringify(create(<SetupSitting rail={null} checking><p>Protect</p></SetupSitting>).toJSON());
 expect(held).toContain('Checking your setup…');
 expect(held).toContain('Protect');
 const plain=JSON.stringify(create(<SetupSitting rail={null}><p>Protect</p></SetupSitting>).toJSON());
 expect(plain).not.toContain('Checking your setup');
});
it('every setup screen passes the held flag on',()=>{
 const src=readFileSync(new URL('./Wizard.tsx',import.meta.url),'utf8');
 const uses=src.match(/<SetupSitting\b[^>]*>/g)??[];
 expect(uses.length).toBeGreaterThan(20);
 expect(uses.filter(u=>!u.includes('checking={setupStatus.held}'))).toEqual([]);
});
