import {expect,it,vi} from 'vitest';
import {act,create} from 'react-test-renderer';
import type {NeedItem} from '../api';
import {NeedsYouList} from './NeedsYouList';

vi.mock('../api',async original=>({...await original<typeof import('../api')>()}));
// A signature item says whether its signing link was sent or answered, and says nothing when that isn't known.
const sig={id:'sig:1',kind:'signature',title:'Approve a change',network:'base',since:0,proposal_id:'p1'} as NeedItem;
const words=async(item:NeedItem)=>{let view:ReturnType<typeof create>;await act(async()=>{view=create(<NeedsYouList server={[item]} page={[]} onPage={()=>{}} onChanged={()=>{}}/>);});return JSON.stringify(view!.toJSON());};
it('sent, received, or nothing',async()=>{
 expect(await words({...sig,sign_return:{state:'sent',at_unix:1}})).toContain('Waiting for your signature on the link your agent sent');
 expect(await words({...sig,sign_return:{state:'received',at_unix:2}})).toContain('Signature received');
 const plain=await words(sig);
 expect(plain).not.toContain('Waiting for your signature');expect(plain).not.toContain('paired browser');expect(plain).not.toContain('Signature received');
});
