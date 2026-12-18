import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {RecoveryBackup} from './RecoveryBackup';
vi.mock('../api',()=>({TOKEN:'test-owner-token'}));
let view:ReactTestRenderer|undefined;
afterEach(()=>{view?.unmount();view=undefined;vi.unstubAllGlobals();});
const revision='a'.repeat(64);
const response=(body:unknown,ok=true)=>({ok,status:ok?200:422,json:async()=>body}) as Response;
const acknowledgement=()=>view!.root.findAllByType('button').find(button=>button.children.includes('I’ve saved it, continue'));
it('reopens a saved delivery using metadata and waits for explicit acknowledgement',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision})).mockResolvedValueOnce(response({saved_by_user:true}));
 vi.stubGlobal('fetch',request);const saved=vi.fn();
 await act(async()=>{view=create(<RecoveryBackup onSaved={saved}/>);});
 expect(acknowledgement()).toBeDefined();expect(saved).not.toHaveBeenCalled();
 expect(request).toHaveBeenCalledTimes(1);expect(request.mock.calls[0][0]).toBe('/api/recovery/status');
 await act(async()=>acknowledgement()!.props.onClick());
 expect(request.mock.calls[1][0]).toBe('/api/recovery/acknowledge');
 expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({delivery_revision:revision,saved_by_user:true});
 expect(saved).toHaveBeenCalledOnce();
 expect(request.mock.calls.every(([url])=>url!=='/api/recovery/download')).toBe(true);
});
// No "Check saved backup status" button; after an unclear confirmation the page re-reads the status by itself.
it('refuses a superseded delivery without acknowledging or redelivering it',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision})).mockResolvedValueOnce(response({},false)).mockResolvedValueOnce(response({can_acknowledge:false,saved_by_user:false,delivery_revision:null}));
 vi.stubGlobal('fetch',request);const saved=vi.fn();
 await act(async()=>{view=create(<RecoveryBackup onSaved={saved}/>);});
 await act(async()=>acknowledgement()!.props.onClick());
 expect(saved).not.toHaveBeenCalled();
 await act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
 expect(JSON.stringify(view!.toJSON())).toContain('Your backup status could not be saved. Try again.');
 expect(acknowledgement()).toBeUndefined();
 expect(view!.root.findAllByType('button').some(button=>button.children.includes('Check saved backup status'))).toBe(false);
 expect(request.mock.calls[2][0]).toBe('/api/recovery/status');
 expect(request).toHaveBeenCalledTimes(3);
 expect(request.mock.calls.every(([url])=>url!=='/api/recovery/download')).toBe(true);
});
it('resolves a lost acknowledgement response through status and an explicit Continue',async()=>{
 const request=vi.fn().mockResolvedValueOnce(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision})).mockRejectedValueOnce(new Error('connection lost')).mockResolvedValueOnce(response({can_acknowledge:false,saved_by_user:true,delivery_revision:null}));
 vi.stubGlobal('fetch',request);const saved=vi.fn();
 await act(async()=>{view=create(<RecoveryBackup onSaved={saved}/>);});
 await act(async()=>acknowledgement()!.props.onClick());
 await act(async()=>{for(let i=0;i<6;i++)await Promise.resolve();});
 expect(acknowledgement()).toBeUndefined();expect(saved).not.toHaveBeenCalled();
 act(()=>view!.root.findAllByType('button').find(button=>button.children.includes('Continue'))!.props.onClick());
 expect(saved).toHaveBeenCalledOnce();
 expect(request.mock.calls.map(([url])=>url)).toEqual(['/api/recovery/status','/api/recovery/acknowledge','/api/recovery/status']);
});
it.each([
 {can_acknowledge:false,saved_by_user:false,delivery_revision:null},
 {can_acknowledge:true,saved_by_user:true,delivery_revision:revision},
 {can_acknowledge:true,saved_by_user:false,delivery_revision:'malformed'},
])('does not offer acknowledgement without a valid unsaved browser delivery',async status=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValue(response(status)));
 await act(async()=>{view=create(<RecoveryBackup onSaved={()=>{}}/>);});
 expect(acknowledgement()).toBeUndefined();
});
// DIA-3421: a protection wallet kept on another device has no key here, so its copy buttons don't show.
it.each([
 {roles:['operator'],guardian:false},
 {roles:['operator','guardian'],guardian:true},
 {roles:undefined,guardian:true},
])('offers the protection wallet copies only when its key is kept here ($roles)',async({roles,guardian})=>{
 vi.stubGlobal('fetch',vi.fn().mockResolvedValue(response({can_acknowledge:true,saved_by_user:false,delivery_revision:revision,...(roles?{roles}:{})})));
 await act(async()=>{view=create(<RecoveryBackup onSaved={()=>{}}/>);});
 const labels=view!.root.findAllByType('button').map(b=>b.props['aria-label']).filter(Boolean);
 expect(labels).toContain('Copy operator keystore');
 expect(labels.includes('Copy guardian keystore')).toBe(guardian);
 expect(labels.includes('Copy guardian passphrase')).toBe(guardian);
});
// The reconnect after the wallet is created can put the screen back while a download is still being prepared.
it('comes back ready to confirm when it is put back during a download',async()=>{
 let finish:(value:Response)=>void=()=>{};
 const bundle={format:'makinax-recovery-v1',keys:[{role:'operator',address:'0x'+'1'.repeat(40),keystore:{a:1},passphrase:'p'}]};
 const download={ok:true,status:200,headers:{get:()=>'id1'},text:async()=>JSON.stringify(bundle)} as unknown as Response;
 const request=vi.fn((url:string)=>url==='/api/recovery/download'?new Promise<Response>(resolve=>{finish=resolve;}):url==='/api/recovery/acknowledge'?Promise.resolve(response({saved_by_user:true})):Promise.resolve(response({can_acknowledge:true,saved_by_user:false,delivery_revision:null})));
 vi.stubGlobal('fetch',request);
 vi.stubGlobal('document',{createElement:()=>({click(){},remove(){}}),body:{appendChild(){}}});
 vi.stubGlobal('URL',Object.assign(function(){} as unknown as typeof URL,{createObjectURL:()=>'blob:x',revokeObjectURL(){}}));
 const saved=vi.fn();
 await act(async()=>{view=create(<RecoveryBackup onSaved={saved}/>);});
 const start=view!.root.findAllByType('button').find(button=>button.children.includes('Download backup'))!;
 await act(async()=>{void start.props.onClick();});
 await act(async()=>{view!.unmount();view=create(<RecoveryBackup onSaved={saved}/>);});
 await act(async()=>{finish(download);for(let i=0;i<10;i++)await Promise.resolve();});
 expect(acknowledgement()).toBeDefined();
 await act(async()=>acknowledgement()!.props.onClick());
 const sent=request.mock.calls.find(([url])=>url==='/api/recovery/acknowledge')!;
 expect(JSON.parse((sent as unknown as [string,{body:string}])[1].body)).toMatchObject({download_id:'id1'});
 expect(saved).toHaveBeenCalledOnce();
});
