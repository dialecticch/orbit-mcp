import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {StopKeystore} from './StopKeystore';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn(),TOKEN:'test-token'}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();(await import('./StopKeystore')).clearKeystoreBackup();});
it('reconnects a saved key by itself on arrival and rechecks the rail after success',async()=>{
 const onCreated=vi.fn();vi.mocked(consoleCall).mockResolvedValue({config:'reloaded',signer:{reloaded:true,wallet_built:true}});
 await act(async()=>{view=create(<StopKeystore existingKey onCreated={onCreated}/>);});
 expect(consoleCall).toHaveBeenCalledExactlyOnceWith('refresh_state',{});expect(onCreated).toHaveBeenCalledOnce();
 expect(view!.root.findAllByType('button')).toHaveLength(0);
 expect(JSON.stringify(view!.toJSON())).not.toContain('create-operator-keystore');
});
it.each([{config:'invalid_kept_previous',error:'Invalid configuration'}, {config:'reloaded',signer:{reloaded:false,error:'Could not load saved key'}}])('keeps failed recovery visible with one Try again and never recreates the wallet',async report=>{
 const onCreated=vi.fn();vi.mocked(consoleCall).mockResolvedValue(report);
 await act(async()=>{view=create(<StopKeystore existingKey onCreated={onCreated}/>);});
 expect(onCreated).not.toHaveBeenCalled();expect(view!.root.findByProps({role:'alert'})).toBeDefined();
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Your agent wallet could not be reconnected.');expect(text).not.toContain('create-operator-keystore');expect(text).not.toContain('"warn"');
 const buttons=view!.root.findAllByType('button');expect(buttons.map(b=>b.children.join(''))).toEqual(['Try again']);
 expect(consoleCall).toHaveBeenCalledExactlyOnceWith('refresh_state',{});
 await act(async()=>buttons[0].props.onClick());
 expect(vi.mocked(consoleCall).mock.calls.filter(([name])=>name==='refresh_state')).toHaveLength(2);expect(onCreated).not.toHaveBeenCalled();
});

it('after creation the same screen continues into the backup, and the reconnect needs no click', async()=>{
 const {consoleCall}=await import('../api');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='create_operator_keystore')return {role:'operator',address:'0x'+'1'.repeat(40),keystore:'k',passphrase_file:'p',backup:{delivered:'NOT in this response, by design',where_the_user_collects_it:'p',keystore_file:'k'}};if(name==='refresh_state')return {config:'reloaded',signer:{reloaded:true,wallet_built:true}};throw new Error('unexpected '+name);});
 vi.stubGlobal('fetch',vi.fn(async()=>new Response(JSON.stringify({delivery_revision:null,saved_by_user:false,retryable:false}),{status:200})));
 const onCreated=vi.fn();
 await act(async()=>{view=create(<StopKeystore onCreated={onCreated}/>);});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.props['data-action']==='create-operator-keystore')!.props.onClick();});
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('Your agent’s wallet is ready. Save its backup.');expect(text).toContain('Download backup');expect(text).not.toContain('create-operator-keystore');
});

// Creating the wallet hands no credential to the browser. The backup screen that follows reads only its status;
// the credentials are fetched when a person clicks Download (or Copy), and not before.
it('creating the wallet fetches no credentials until the Download click', async()=>{
 const {consoleCall}=await import('../api');
 vi.mocked(consoleCall).mockImplementation(async(name:string)=>{if(name==='create_operator_keystore')return {role:'operator',address:'0x'+'1'.repeat(40),keystore:'k',passphrase_file:'p',backup:{delivered:'NOT in this response, by design'}};throw new Error('unexpected '+name);});
 const fetch=vi.fn(async(url:string)=>url==='/api/recovery/status'?new Response(JSON.stringify({delivery_revision:null,saved_by_user:false,retryable:false}),{status:200}):new Response('{}',{status:500}));
 vi.stubGlobal('fetch',fetch);
 await act(async()=>{view=create(<StopKeystore onCreated={vi.fn()}/>);});
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.props['data-action']==='create-operator-keystore')!.props.onClick();});
 expect(fetch.mock.calls.map(([url])=>url)).not.toContain('/api/recovery/download');
 await act(async()=>{view!.root.findAllByType('button').find(b=>b.children.join('').includes('Download backup'))!.props.onClick();await new Promise(r=>setTimeout(r,20));});
 expect(fetch.mock.calls.map(([url])=>url)).toContain('/api/recovery/download');
});
