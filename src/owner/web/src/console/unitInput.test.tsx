import {describe,expect,it,vi} from 'vitest';
import {act,create} from 'react-test-renderer';
import {UnitInput,bestUnit,editorParts,unitsFor,wireFrom} from './UnitInput';

describe('editing in the units the page shows (review I2)',()=>{
 it('percent in, basis points out; at most 2 decimals, 0 to 100',()=>{
  expect(editorParts('bps','150')).toEqual({amount:'1.5',unit:null});
  expect(wireFrom('bps','1.5',null)).toEqual({wire:'150'});
  expect(wireFrom('bps','0.05',null)).toEqual({wire:'5'});
  expect(wireFrom('bps','100',null)).toEqual({wire:'10000'});
  for(const bad of ['1.555','101','-1','','abc','1,5'])expect(wireFrom('bps',bad,null)).toEqual({error:'Enter a percentage from 0 to 100, with up to 2 decimals.'});
 });
 it('a time is a number and an explicit unit; 5 minutes is 300 seconds, never 5',()=>{
  expect(wireFrom('dur','5','minutes')).toEqual({wire:'300'});
  expect(wireFrom('dur','2','hours')).toEqual({wire:'7200'});
  expect(wireFrom('dur','1','days')).toEqual({wire:'86400'});
  expect(wireFrom('dur','1.5','hours')).toEqual({error:'Enter a whole number of hours.'});
  expect(editorParts('dur','3600')).toEqual({amount:'1',unit:'hours'});
  expect(editorParts('dur','300')).toEqual({amount:'5',unit:'minutes'});
  expect(editorParts('dur','30')).toEqual({amount:'30',unit:'seconds'});
  expect(bestUnit(0)).toBe('minutes');
 });
 it('seconds are offered only when the current value needs them',()=>{
  expect(unitsFor('3600')).toEqual(['minutes','hours','days']);
  expect(unitsFor('30')).toEqual(['seconds','minutes','hours','days']);
 });
 it('no message names a type or a raw unit',()=>{
  const msgs=[wireFrom('bps','x',null),wireFrom('dur','x','minutes'),wireFrom('dur','99999999','days')].map(r=>'error' in r?r.error:'');
  for(const m of msgs){expect(m).not.toMatch(/uint|bps|basis|seconds?\b(?! of)/i);expect(m.length).toBeGreaterThan(0);}
 });
 it('typing 5 into a waiting time shown in hours sets 5 hours',async()=>{
  const onChange=vi.fn();let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<UnitInput fmt="dur" wire="3600" label="Between swaps" onChange={onChange}/>);});
  const input=view.root.findByType('input'),pick=view.root.findByType('select');
  expect(pick.props.value).toBe('hours');expect(input.props['aria-label']).toBe('Between swaps, in hours');
  await act(async()=>input.props.onChange({target:{value:'5'}}));
  expect(onChange).toHaveBeenLastCalledWith({wire:'18000'});
  await act(async()=>pick.props.onChange({target:{value:'minutes'}}));
  expect(onChange).toHaveBeenLastCalledWith({wire:'300'});
 });
 it('the input always shows what will be submitted: a remount or a parent change shows the live value',async()=>{
  // The parent's live value (what Review submits) is 2.5 %; a remounted row must not fall back to an older one.
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<UnitInput fmt="bps" wire="250" label="Loss" onChange={vi.fn()}/>);});
  expect(view.root.findByType('input').props.value).toBe('2.5');
  await act(async()=>view.update(<UnitInput fmt="bps" wire="300" label="Loss" onChange={vi.fn()}/>));
  expect(view.root.findByType('input').props.value).toBe('3');
 });
 it('typing is kept as typed while it matches the live value, and an unusable value is never wiped',async()=>{
  let wire='0';const onChange=vi.fn((n:{wire:string}|{error:string})=>{if('wire' in n)wire=n.wire;});
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<UnitInput fmt="bps" wire={wire} label="Loss" onChange={onChange}/>);});
  const type=async(v:string)=>{await act(async()=>view.root.findByType('input').props.onChange({target:{value:v}}));await act(async()=>view.update(<UnitInput fmt="bps" wire={wire} label="Loss" onChange={onChange}/>));};
  await type('0.0');expect(view.root.findByType('input').props.value).toBe('0.0');
  await type('0.05');expect(view.root.findByType('input').props.value).toBe('0.05');expect(wire).toBe('5');
  await type('0.055');expect(view.root.findByType('input').props.value).toBe('0.055');expect(wire).toBe('5');
 });
 it('the unit list follows the live value, and never selects a unit it doesn’t offer (review N7)',async()=>{
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<UnitInput fmt="dur" wire="3600" label="Wait" onChange={vi.fn()}/>);});
  expect(view.root.findAllByType('option').map(o=>o.props.value)).toEqual(['minutes','hours','days']);
  await act(async()=>view.update(<UnitInput fmt="dur" wire="30" label="Wait" onChange={vi.fn()}/>));
  const pick=view.root.findByType('select');
  expect(pick.props.value).toBe('seconds');
  expect(view.root.findAllByType('option').map(o=>o.props.value)).toContain('seconds');
 });
});
