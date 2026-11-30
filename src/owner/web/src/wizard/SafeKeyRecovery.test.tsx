import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {SafeKeyRecovery} from './SafeKeyRecovery';
import {getSafeServiceSettings,saveSafeServiceSettings} from '../api';
vi.mock('../api',async importOriginal=>({...await importOriginal<typeof import('../api')>(),getSafeServiceSettings:vi.fn(),saveSafeServiceSettings:vi.fn()}));
const settings={configured:false,source:'none' as const,editable:true,revision:'rev-1',origin:'https://api.safe.global',verification:'not_checked' as const};
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.clearAllMocks();});
const buttons=()=>view!.root.findAllByType('button').map(b=>b.children.join(''));
// The bottom-bar ghost beside Change RPC. Its label follows the saved state, the field is the RpcRecovery shape,
// and a failed save is one sentence that never carries the key.
it('the bar ghost says Add or Replace, opens the password field, and reports a failed save without the key',async()=>{
 vi.mocked(getSafeServiceSettings).mockResolvedValue(settings);
 const onSaved=vi.fn();
 await act(async()=>{view=create(<SafeKeyRecovery variant="bar" scopeKey="base" onSaved={onSaved}/>);});
 expect(buttons()).toEqual(['Add Safe API key']);
 await act(async()=>view!.root.findByType('button').props.onClick());
 expect(view!.root.findByProps({'aria-label':'Safe API key'})).toBeTruthy();
 expect(JSON.stringify(view!.toJSON())).toContain('Used for Safe’s transaction service. The network connection is separate.');
 vi.mocked(saveSafeServiceSettings).mockRejectedValue(new Error('HTTP 409 SECRET-IN-ERROR'));
 await act(async()=>view!.root.findByType('input').props.onChange({target:{value:'SECRET-KEY-TEXT'}}));
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Save key')!.props.onClick());
 const alert=view!.root.findByProps({role:'alert'}).children.join('');
 expect(alert).toBe('The key could not be saved. Check it and try again.');
 expect(JSON.stringify(view!.toJSON())).not.toContain('SECRET-IN-ERROR');
 expect(onSaved).not.toHaveBeenCalled();
 await act(async()=>view!.root.findAllByType('button').find(b=>b.children.join('')==='Cancel')!.props.onClick());
 expect(view!.root.findAllByType('input')).toHaveLength(0);
 vi.mocked(getSafeServiceSettings).mockResolvedValue({...settings,configured:true});
 await act(async()=>{view!.update(<SafeKeyRecovery variant="bar" scopeKey="mainnet" onSaved={onSaved}/>);});
 expect(buttons()).toEqual(['Replace Safe API key']);
});
it('a host-managed key renders nothing in the bar',async()=>{
 vi.mocked(getSafeServiceSettings).mockResolvedValue({...settings,source:'environment',editable:false});
 await act(async()=>{view=create(<SafeKeyRecovery variant="bar" scopeKey="base" onSaved={vi.fn()}/>);});
 expect(view!.toJSON()).toBeNull();
});
