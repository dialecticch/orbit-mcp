import {act,create} from 'react-test-renderer';
import {describe,expect,it,vi} from 'vitest';
import {useRereadOnReturn} from './homeReads';

// Coming back to Overview reads it again, so a removed change leaves no ghost "1 change waiting".
function Probe({page,retry}:{page:string;retry:()=>void}){useRereadOnReturn(page,retry);return null;}
describe('Overview is read again on return',()=>{
 it('reads on each arrival at home, not while elsewhere',async()=>{
  const retry=vi.fn();
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<Probe page="changes" retry={retry}/>);});
  expect(retry).not.toHaveBeenCalled();
  await act(async()=>{view.update(<Probe page="home" retry={retry}/>);});
  expect(retry).toHaveBeenCalledTimes(1);
  await act(async()=>{view.update(<Probe page="settings" retry={retry}/>);});
  await act(async()=>{view.update(<Probe page="home" retry={retry}/>);});
  expect(retry).toHaveBeenCalledTimes(2);
  await act(async()=>view.unmount());
 });
});
