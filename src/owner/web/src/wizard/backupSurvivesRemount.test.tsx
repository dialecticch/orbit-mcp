import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
vi.mock('../api',()=>({TOKEN:'test-owner-token'}));
const {RecoveryBackup}=await import('./RecoveryBackup');
// After "Download backup" the screen can be taken down and put back (a moment of "status could not be read", the
// reconnect after the wallet is created). It must come back with "I've saved it", never at its first state with only
// "Download backup", even when Orbit's backup status can't be read at that moment.
let view:ReactTestRenderer|undefined;
const key=(role:string,n:string)=>({role,address:'0x'+n.repeat(40),keystore:{crypto:{}},passphrase:'secret-'+role});
const bundle=JSON.stringify({format:'makinax-recovery-v1',keys:[key('operator','1'),key('guardian','2')]});
const ok=(body:unknown)=>({ok:true,status:200,json:async()=>body}) as Response;
const busy=()=>({ok:false,status:429,json:async()=>({})}) as Response;
const download=()=>({ok:true,status:200,headers:new Headers({'x-recovery-id':'delivery-1'}),text:async()=>bundle}) as unknown as Response;
const button=(label:string)=>view!.root.findAllByType('button').find(b=>b.children.join('')===label);
const flush=()=>act(async()=>{for(let i=0;i<8;i++)await Promise.resolve();});
beforeEach(()=>{
 vi.stubGlobal('URL',Object.assign(Object.create(URL),{createObjectURL:()=>'blob:test',revokeObjectURL:()=>{}}));
 vi.stubGlobal('document',{createElement:()=>({click(){},remove(){}}),body:{appendChild(){}}});
});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.unstubAllGlobals();vi.useRealTimers();});

it('comes back with "I’ve saved it" after a download, even when the status read fails on the way back',async()=>{
 const request=vi.fn(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?ok({can_acknowledge:false,saved_by_user:false,delivery_revision:null}):url==='/api/recovery/download'?download():ok({saved_by_user:true}));
 vi.stubGlobal('fetch',request);
 const saved=vi.fn();
 await act(async()=>{view=create(<RecoveryBackup afterCreate onSaved={saved}/>);});
 await act(async()=>{button('Download backup')!.props.onClick();});
 await flush();
 expect(button('I’ve saved it, continue')).toBeDefined();
 // Taken down and put back while Orbit is busy.
 await act(async()=>view!.unmount());
 request.mockImplementation(async(url:string,_init?:RequestInit)=>url==='/api/recovery/status'?busy():url==='/api/recovery/acknowledge'?ok({saved_by_user:true}):download());
 await act(async()=>{view=create(<RecoveryBackup afterCreate onSaved={saved}/>);});
 await flush();
 expect(button('I’ve saved it, continue')).toBeDefined();
 await act(async()=>{button('I’ve saved it, continue')!.props.onClick();});
 await flush();
 const ack=request.mock.calls.find(([url])=>url==='/api/recovery/acknowledge')!;
 expect(JSON.parse(ack[1]!.body as string)).toEqual({download_id:'delivery-1',saved_by_user:true});
 expect(saved).toHaveBeenCalledOnce();
});

it('reads the backup status again by itself when the first read fails, and then offers “I’ve saved it”',async()=>{
 vi.useFakeTimers();
 const revision='b'.repeat(64);
 const request=vi.fn().mockResolvedValueOnce(busy()).mockResolvedValue(ok({can_acknowledge:true,saved_by_user:false,delivery_revision:revision}));
 vi.stubGlobal('fetch',request);
 await act(async()=>{view=create(<RecoveryBackup onSaved={()=>{}}/>);});
 await flush();
 expect(button('I’ve saved it, continue')).toBeUndefined();
 await act(async()=>{await vi.advanceTimersByTimeAsync(10_000);});
 await flush();
 expect(button('I’ve saved it, continue')).toBeDefined();
 expect(JSON.stringify(view!.toJSON())).not.toContain('Your backup status could not be saved');
});
