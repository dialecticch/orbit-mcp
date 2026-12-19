import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
vi.mock('../api',()=>({TOKEN:'test-owner-token'}));
type Mod=typeof import('./RecoveryBackup');
/** A fresh page load: new module instances (empty module stores). */
const freshPage=async():Promise<Mod>=>{vi.resetModules();return await import('./RecoveryBackup');};
// The reload twins of backupSurvivesRemount: a real reload starts the JavaScript again, so the module's memory of the
// last delivery is gone. What carries "I've saved it" across a reload is Orbit's own backup status (its delivery
// revision), so these tests read that status after a fresh module load.
let view:ReactTestRenderer|undefined;
const key=(role:string,n:string)=>({role,address:'0x'+n.repeat(40),keystore:{crypto:{}},passphrase:'secret-'+role});
const bundle=JSON.stringify({format:'makinax-recovery-v1',keys:[key('operator','1'),key('guardian','2')]});
const ok=(body:unknown)=>({ok:true,status:200,json:async()=>body}) as Response;
const busy=()=>({ok:false,status:429,json:async()=>({})}) as Response;
const download=()=>({ok:true,status:200,headers:new Headers({'x-recovery-id':'delivery-1'}),text:async()=>bundle}) as unknown as Response;
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);
const flush=()=>act(async()=>{for(let i=0;i<8;i++)await Promise.resolve();});
beforeEach(()=>{
 // Only the two blob helpers: replacing URL itself would break the fresh module import.
 URL.createObjectURL=()=>'blob:test';URL.revokeObjectURL=()=>{};
 vi.stubGlobal('document',{createElement:()=>({click(){},remove(){}}),body:{appendChild(){}}});
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.useRealTimers();});

it('a reload after a download comes back with “I’ve saved it” from Orbit’s backup status',async()=>{
 const revision='b'.repeat(64);
 const request=vi.fn(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?ok({can_acknowledge:false,saved_by_user:false,delivery_revision:null}):url==='/api/recovery/download'?download():ok({saved_by_user:true}));
 vi.stubGlobal('fetch',request);
 const saved=vi.fn();
 const first=await freshPage();
 await act(async()=>{view=create(<first.RecoveryBackup afterCreate onSaved={saved}/>);});
 await act(async()=>{button('Download backup')!.props.onClick();});
 await flush();
 expect(button('I’ve saved it, continue')).toBeDefined();
 // The reload: Orbit now reports the delivery.
 await act(async()=>view!.unmount());
 request.mockImplementation(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?ok({can_acknowledge:true,saved_by_user:false,delivery_revision:revision,downloaded_unix:1766150382}):url==='/api/recovery/acknowledge'?ok({saved_by_user:true}):download());
 const reloaded=await freshPage();
 await act(async()=>{view=create(<reloaded.RecoveryBackup afterCreate onSaved={saved}/>);});
 await flush();
 expect(button('I’ve saved it, continue')).toBeDefined();
 expect(request.mock.calls.filter(([url])=>url==='/api/recovery/download')).toHaveLength(1);
 await act(async()=>{button('I’ve saved it, continue')!.props.onClick();});
 await flush();
 expect(saved).toHaveBeenCalledOnce();
});

it('a reload after a download while Orbit’s backup status can’t be read still offers a way on (Download backup), never a dead end',async()=>{
 const request=vi.fn(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?ok({can_acknowledge:false,saved_by_user:false,delivery_revision:null}):url==='/api/recovery/download'?download():ok({saved_by_user:true}));
 vi.stubGlobal('fetch',request);
 const first=await freshPage();
 await act(async()=>{view=create(<first.RecoveryBackup afterCreate onSaved={()=>{}}/>);});
 await act(async()=>{button('Download backup')!.props.onClick();});
 await flush();
 await act(async()=>view!.unmount());
 request.mockImplementation(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?busy():download());
 const reloaded=await freshPage();
 await act(async()=>{view=create(<reloaded.RecoveryBackup afterCreate onSaved={()=>{}}/>);});
 await flush();
 // The page cannot know about the earlier delivery here; a second download is the way on (same keys, one press more).
 expect(button('Download backup')??button('I’ve saved it, continue')).toBeDefined();
});
