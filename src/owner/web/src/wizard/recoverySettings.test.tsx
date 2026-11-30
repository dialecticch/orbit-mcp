// Settings → Recovery reads the backup status. A saved backup says so and offers another copy (no "Save your backup" again);
// an unsaved one offers the same one-click "I’ve saved it" as setup.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {RecoveryBackup} from './RecoveryBackup';
vi.mock('../api',()=>({TOKEN:'test-owner-token'}));
let view:ReactTestRenderer|undefined;
afterEach(()=>{view?.unmount();view=undefined;vi.unstubAllGlobals();});
const revision='a'.repeat(64);
const response=(body:unknown,ok=true)=>({ok,status:ok?200:422,json:async()=>body}) as Response;
const labels=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
const page=()=>JSON.stringify(view!.toJSON());

it('a saved backup reads as saved in Settings, with another copy to download and nothing to confirm',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:false,saved_by_user:true,delivery_revision:null,reason:'This backup is already confirmed.'}));
 vi.stubGlobal('fetch',request);
 await act(async()=>{view=create(<RecoveryBackup settings/>);});
 expect(page()).toContain('Your backup is saved.');
 expect(page()).not.toContain('Save your backup.');
 expect(page()).not.toContain('already confirmed');
 expect(labels()).toEqual(['Download another copy']);
 expect(request.mock.calls.map(([url])=>url)).toEqual(['/api/recovery/status']);
});

it('an unsaved backup in Settings can be confirmed with one click, and then reads as saved',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision})).mockResolvedValueOnce(response({saved_by_user:true}));
 vi.stubGlobal('fetch',request);
 await act(async()=>{view=create(<RecoveryBackup settings/>);});
 expect(page()).toContain('Save your backup.');
 const confirm=view!.root.findAllByType('button').find(b=>b.children.join('')==='I’ve saved it');
 expect(confirm).toBeDefined();
 await act(async()=>confirm!.props.onClick());
 expect(request.mock.calls[1][0]).toBe('/api/recovery/acknowledge');
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({delivery_revision:revision,saved_by_user:true});
 expect(page()).toContain('Your backup is saved.');
 expect(labels()).toEqual(['Download another copy']);
});

it('setup keeps its own words (no Settings mode by default)',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision}));
 vi.stubGlobal('fetch',request);
 await act(async()=>{view=create(<RecoveryBackup onSaved={()=>{}}/>);});
 expect(labels()).toContain('I’ve saved it, continue');
});
