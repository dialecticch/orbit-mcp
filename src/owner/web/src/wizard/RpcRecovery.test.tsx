import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {RpcRecovery} from './RpcRecovery';
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
it('masks endpoints and preserves edits after rejected validation without showing secret errors',async()=>{
 const save=vi.fn().mockRejectedValue(new Error('Invalid https://rpc.invalid/secret-key'));
 await act(async()=>{view=create(<RpcRecovery scopeKey="base" onSave={save}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 await act(async()=>view!.root.findByType('input').props.onChange({target:{value:'https://rpc.invalid/secret-key'}}));
 expect(view!.root.findByType('input').props.type).toBe('password');expect(save).not.toHaveBeenCalled();
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Save connection'))!.props.onClick());
 expect(save).toHaveBeenCalledExactlyOnceWith({kind:'private',url:'https://rpc.invalid/secret-key'});
 expect(view!.root.findByType('input').props.value).toBe('https://rpc.invalid/secret-key');
 expect(view!.root.findByProps({role:'alert'}).children.join('')).not.toContain('secret-key');
 await act(async()=>view!.update(<RpcRecovery scopeKey="mainnet" onSave={save}/>));
 expect(view!.root.findAllByType('input')).toHaveLength(0);
});
it.each([
 ['connection timed out',false],
 ['HTTP 429 for network https://rpc.invalid/secret-key',false],
 ['RPC did not return a valid eth_chainId; config was not changed',false],
 ['RPC answered chain 1, expected 8453; config was not changed',true],
])('distinguishes verified wrong-chain from a failed connection: %s',async(message,mismatch)=>{
 const save=vi.fn().mockRejectedValue(new Error(message));
 await act(async()=>{view=create(<RpcRecovery scopeKey="base" onSave={save}/>);});
 await act(async()=>view!.root.findByType('button').props.onClick());
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.includes('Use a public connection'))!.props.onClick());
 const text=JSON.stringify(view!.toJSON());
 expect(text.includes('different network')).toBe(mismatch);
 expect(text).not.toContain('secret-key');
 if(!mismatch)expect(text).toContain('Could not verify this connection.');
});
