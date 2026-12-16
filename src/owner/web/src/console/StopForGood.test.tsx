import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {describe,it,expect,vi} from 'vitest';
import type {StopForGoodView} from '../api';
import {CHECK_AGAIN,OTHERS_TOO,PREPARE_AGAIN,STOP_UNREAD,StopForGoodTopic,stopButtons,stopMark} from './StopForGood';
import {PAGE_EXPIRED} from './OnchainPause';

const base={safe:'main',network:'base',network_name:'Base'};
const ready:StopForGoodView={...base,state:'ready',heading:'Stop your agent for good on Base',body:'This removes Orbit\'s keys from your wallet on Base.',line:'You approve this once in the Safe app.',button:'Prepare in the Safe app',close_first:'You may want to close your packages first.',other_keys:'Other keys can act here too. Tick the box to remove them too.',raw_action:'Removes 2 keys.'};
const waiting:StopForGoodView={...base,state:'waiting',sentence:'Waiting for your approval in the Safe app.',raw_action:'Removes 2 keys.',batch:{file_name:'stop.json',tx_builder_json:{},safe_app_url:'https://app.safe.global/x'}};
const shown=[{safe:'main',chainId:8453},{safe:'other',chainId:1}];
const rowProps=(id:string)=>({id,open:true,onToggle:()=>{}});
const text=(v:ReactTestRenderer)=>JSON.stringify(v.toJSON());
const button=(v:ReactTestRenderer,label:string)=>v.root.findAll(n=>n.type==='button'&&n.children.includes(label))[0];

async function mount(read:()=>Promise<{networks:StopForGoodView[]}>,send=vi.fn()) {
 let v!:ReactTestRenderer;
 await act(async()=>{v=create(<StopForGoodTopic shown={shown} rowProps={rowProps} read={read} send={send}/>);});
 return v;
}

describe('stop for good',()=>{
 it('shows the server texts and prepares with the other keys when ticked',async()=>{
  const send=vi.fn(async()=>waiting);
  const v=await mount(async()=>({networks:[ready,{...ready,safe:'hidden'}]}),send);
  const t=text(v);
  for(const s of [ready.heading,ready.body,ready.close_first,ready.other_keys,ready.raw_action,ready.line,ready.button,OTHERS_TOO])expect(t).toContain(s);
  expect(v.root.findAll(n=>n.props.id==='stop:hidden')).toHaveLength(0);
  await act(async()=>{v.root.findByType('input').props.onChange({target:{checked:true}});});
  await act(async()=>{button(v,'Prepare in the Safe app').props.onClick();});
  expect(send).toHaveBeenCalledWith('prepare','main',true);
  expect(text(v)).toContain('Waiting for your approval in the Safe app.');
  expect(text(v)).toContain('Download the file');
  expect(text(v)).toContain('Open your Safe app');
  await act(async()=>{button(v,CHECK_AGAIN).props.onClick();});
  expect(send).toHaveBeenLastCalledWith('check','main',false);
 });

 it('offers the check buttons the server lists, none once done',()=>{
  const hl={state:'still_listed',sentence:'Hyperliquid still lists Orbit\'s key.',buttons:[CHECK_AGAIN,PREPARE_AGAIN]};
  expect(stopButtons({...base,state:'checking',module:{state:'done',sentence:'Removed.'},hyperliquid:hl})).toEqual([CHECK_AGAIN,PREPARE_AGAIN]);
  expect(stopButtons({...base,state:'checking',module:{state:'unchecked',sentence:'x'},hyperliquid:null})).toEqual([CHECK_AGAIN]);
  expect(stopButtons({...base,state:'done',module:{state:'done',sentence:'x'}})).toEqual([]);
  expect(stopMark({...base,state:'done'})).toBe('ok');expect(stopMark(waiting)).toBe('todo');expect(stopMark(ready)).toBeUndefined();
 });

 it('prepares again from a Hyperliquid result and keeps the file while checking',async()=>{
  const checking:StopForGoodView={...base,state:'checking',module:{state:'done',sentence:'Orbit\'s keys are removed on Base.',keys_left:null},hyperliquid:{state:'still_listed',sentence:'Hyperliquid still lists Orbit\'s key.',buttons:[CHECK_AGAIN,PREPARE_AGAIN]}};
  const send=vi.fn(async(action:string)=>action==='check'?checking:waiting);
  const v=await mount(async()=>({networks:[ready]}),send);
  await act(async()=>{button(v,'Prepare in the Safe app').props.onClick();});
  await act(async()=>{button(v,CHECK_AGAIN).props.onClick();});
  expect(text(v)).toContain('Hyperliquid still lists');
  expect(text(v)).toContain('Download the file');
  await act(async()=>{button(v,PREPARE_AGAIN).props.onClick();});
  expect(send).toHaveBeenLastCalledWith('prepare','main',false);
 });

 it('shows the server sentence on failure and the page-expired line on 401',async()=>{
  const fail=Object.assign(new Error('Nothing changed. Try again in a moment.'),{status:400});
  const send=vi.fn().mockRejectedValueOnce(fail).mockRejectedValueOnce(Object.assign(new Error('unauthorized'),{status:401}));
  const v=await mount(async()=>({networks:[ready]}),send);
  await act(async()=>{button(v,'Prepare in the Safe app').props.onClick();});
  expect(text(v)).toContain('Nothing changed. Try again in a moment.');
  await act(async()=>{button(v,'Prepare in the Safe app').props.onClick();});
  expect(text(v)).toContain(PAGE_EXPIRED);
 });

 it('reads again after an error view or a failed read',async()=>{
  const read=vi.fn().mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({networks:[{...base,state:'error',sentence:'Orbit couldn\'t read your wallet just now. Try again in a moment.'}]}).mockResolvedValue({networks:[{...base,state:'nothing_to_remove',sentence:'Orbit has no keys here.'}]});
  const v=await mount(read);
  expect(text(v)).toContain(STOP_UNREAD);
  await act(async()=>{button(v,'Try again').props.onClick();});
  expect(text(v)).toContain('Orbit couldn\'t read your wallet just now.');
  await act(async()=>{button(v,'Try again').props.onClick();});
  expect(text(v)).toContain('Orbit has no keys here.');
  expect(button(v,'Try again')).toBeUndefined();
  expect(read).toHaveBeenCalledTimes(3);
 });
});
