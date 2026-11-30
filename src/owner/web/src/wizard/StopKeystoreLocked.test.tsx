import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {StopKeystore} from './StopKeystore';
import {consoleCall} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn(),TOKEN:'test-token'}));
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.resetAllMocks();});

// A saved wallet with no passphrase Orbit can use is named, never an endless "Activating…", and nothing reconnects or recreates it by itself.
it('says a locked saved wallet cannot be unlocked and offers one Check again',async()=>{
 const onCreated=vi.fn();vi.mocked(consoleCall).mockResolvedValue({config:'unchanged'});
 await act(async()=>{view=create(<StopKeystore existingKey locked onCreated={onCreated}/>);});
 expect(consoleCall).not.toHaveBeenCalled();
 const text=JSON.stringify(view!.toJSON());
 expect(text).toContain('can’t unlock your agent’s saved wallet');
 expect(text).not.toContain('Activating it in Orbit');
 expect(text).not.toContain('create-operator-keystore');
 const buttons=view!.root.findAllByType('button');expect(buttons.map(b=>b.children.join(''))).toEqual(['Check again']);
 await act(async()=>buttons[0].props.onClick());
 expect(consoleCall).toHaveBeenCalledExactlyOnceWith('refresh_state',{});
});
