import {act,create} from 'react-test-renderer';
import {describe,it,expect,vi} from 'vitest';
import {LossCheckHold,holdsFrom} from './LossCheckHold';
import type {Pending} from '../api';
const base={confirmations:[],proposals:[]};
const trip:Pending={...base,breaker_trips:[{machine:'demo'}],breaker_holds:[]};
const none:Pending={...base,breaker_trips:[],breaker_holds:[]};
const text=(v:any)=>JSON.stringify(v.toJSON());
describe('loss check hold',()=>{
 it('says what is held in plain words, by kind',()=>{
  expect(holdsFrom(trip)[0].text).toContain('on hold');
  const h=(positions:number,owner_only:number)=>holdsFrom({...none,breaker_holds:[{machine:'demo',positions,owner_only}]})[0].text;
  expect(h(1,0)).toContain('paused until a check succeeds');
  expect(h(1,1)).toContain('waiting for you to lift it');
  expect(h(3,1)).toContain('one is waiting for you');
  expect(holdsFrom(none)).toEqual([]);
 });
 it('held: one button lifts through the existing reset, then hides until the next read',async()=>{
  const lift=vi.fn(async()=>({reset:true}));
  let v:any;await act(async()=>{v=create(<LossCheckHold pending={trip} lift={lift}/>);});
  const buttons=v.root.findAllByType('button');
  expect(buttons).toHaveLength(1);expect(text(v)).toContain('Lift the hold');
  await act(async()=>{buttons[0].props.onClick();});
  expect(lift).toHaveBeenCalledWith('demo');
  expect(v.toJSON()).toBeNull();
  await act(async()=>{v.update(<LossCheckHold pending={{...trip}} lift={lift}/>);});
  expect(text(v)).toContain('Lift the hold');
  await act(async()=>v.unmount());
 });
 it('a failed lift stays quiet and keeps the hold',async()=>{
  const lift=vi.fn(async()=>{throw new Error('HTTP 500');});
  let v:any;await act(async()=>{v=create(<LossCheckHold pending={trip} lift={lift}/>);});
  await act(async()=>{v.root.findByType('button').props.onClick();});
  expect(text(v)).toContain('Nothing was changed');expect(text(v)).not.toContain('HTTP 500');
  await act(async()=>v.unmount());
 });
 it('not held or not read yet: renders nothing',async()=>{
  for(const p of [none,null]){let v:any;await act(async()=>{v=create(<LossCheckHold pending={p} lift={vi.fn()}/>);});expect(v.toJSON()).toBeNull();await act(async()=>v.unmount());}
 });
});
