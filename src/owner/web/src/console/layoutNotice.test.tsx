import {describe,expect,it,vi} from 'vitest';
import {act,create} from 'react-test-renderer';
import type {NeedItem} from '../api';
import {NeedsYouList} from './NeedsYouList';

vi.mock('../api',async original=>({...await original<typeof import('../api')>()}));

const item:NeedItem={id:'layout:base-main',kind:'notice',title:'Your plan has a new layout',
 detail:'Your agent’s packages are being replaced by new ones for your plan and style. Move before 31 January 2027; after that the old ones allow withdrawals only. It is one approval on Base.',
 network:'base',since:0,open:'layout',open_safe:'base-main',technical:{retired:['dialectic/usd-yield'],date:'2027-01-31'}} as NeedItem;

describe('T6.4: Your plan has a new layout',()=>{
 it('says it plainly and opens that Safe’s packages',async()=>{
  const onPage=vi.fn();
  let view:ReturnType<typeof create>;
  await act(async()=>{view=create(<NeedsYouList server={[item]} page={[]} onPage={onPage} onChanged={()=>{}}/>);});
  const text=JSON.stringify(view!.toJSON());
  expect(text).toContain('Your plan has a new layout');
  expect(text).toContain('Move before 31 January 2027');
  expect(text).not.toContain('dialectic/');
  const button=view!.root.findAllByType('button').find(b=>b.children.join('')==='See the new layout')!;
  await act(async()=>button.props.onClick());
  expect(onPage).toHaveBeenCalledWith({kind:'open',to:'layout',safe:'base-main'});
 });
});
