import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {ALL_CLEAR,CHECK_FAILED,NetworkCheckSection,STILL_PAUSED,networkPauses,recheckOutcome,useNetworkCheck,type RecheckAnswer} from './NetworkCheck';
import {PAGE_EXPIRED} from './OnchainPause';
import {handle} from '../../design/mock';

type Node={children:(Node|string)[];type:unknown;props:Record<string,unknown>};
const text=(node:Node):string=>node.children.map(c=>typeof c==='string'?c:text(c as Node)).join('');
let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const json=()=>JSON.stringify(view!.toJSON());
const buttons=(label:string)=>view!.root.findAllByType('button').filter(b=>text(b as unknown as Node)===label);

const SENTENCE='Actions on this network are paused: your network connection shows a different balance for your Safe.';
const HEALTH={blocking:[
 {what:'watchdog',status:'stopped',consequence:'Protection isn’t running.'},
 {what:'network_check',chain:'hyperevm',status:'blocking',consequence:SENTENCE,remedy:'Run recheck_network_pause to check it again now.'},
]};
function Overview(p:{read:()=>Promise<unknown>;recheck:(c:string)=>Promise<RecheckAnswer>;onLifted?:()=>void;onConnections?:()=>void}) {
 return <NetworkCheckSection {...useNetworkCheck('running',p.onLifted??(()=>{}),p.read,p.recheck)} onConnections={p.onConnections}/>;
}

describe('Overview: a network paused by Orbit’s network check can be checked again',()=>{
 it('only network_check entries count, one per network, with Orbit’s own sentence (never the agent remedy)',()=>{
  expect(networkPauses(HEALTH)).toEqual([{chain:'hyperevm',sentence:SENTENCE}]);
  expect(networkPauses({blocking:[HEALTH.blocking[1],HEALTH.blocking[1]]})).toHaveLength(1);
  expect(networkPauses(null)).toEqual([]);
  expect(networkPauses({blocking:'x'})).toEqual([]);
 });
 it('lifted only when this network’s own rows all lifted',()=>{
  expect(recheckOutcome({rechecked:[{chain:'hyperevm',lifted:true}],still_paused:false},'hyperevm')).toBe('clear');
  expect(recheckOutcome({rechecked:[{chain:'hyperevm',lifted:true},{chain:'hyperevm',lifted:false}],still_paused:true},'hyperevm')).toBe('still');
  // No row for this network proves nothing, whatever still_paused says.
  expect(recheckOutcome({rechecked:[],still_paused:false},'hyperevm')).toBe('no_row');
  expect(recheckOutcome({rechecked:[{chain:'base',lifted:true}],still_paused:false},'hyperevm')).toBe('no_row');
  expect(recheckOutcome({},'hyperevm')).toBe('no_row');
 });
 it('nothing shows when no network is paused, or when the read fails',async()=>{
  await act(async()=>{view=create(<Overview read={async()=>({blocking:[HEALTH.blocking[0]]})} recheck={vi.fn()}/>);});
  expect(view!.toJSON()).toBeNull();
  await act(async()=>view!.unmount());
  await act(async()=>{view=create(<Overview read={async()=>{throw new Error('offline');}} recheck={vi.fn()}/>);});
  expect(view!.toJSON()).toBeNull();
 });
 it('Check again: still paused says so and offers connections; the next check is all clear',async()=>{
  const recheck=vi.fn<(c:string)=>Promise<RecheckAnswer>>()
   .mockResolvedValueOnce({rechecked:[{chain:'hyperevm',lifted:false}],still_paused:true})
   .mockResolvedValueOnce({rechecked:[{chain:'hyperevm',lifted:true}],still_paused:false});
  const onLifted=vi.fn(),onConnections=vi.fn();
  await act(async()=>{view=create(<Overview read={async()=>HEALTH} recheck={recheck} onLifted={onLifted} onConnections={onConnections}/>);});
  expect(json()).toContain('HyperEVM is paused');
  expect(json()).toContain(SENTENCE);
  expect(json()).not.toContain('recheck_network_pause');
  expect(buttons('Open connections')).toHaveLength(0);
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(recheck).toHaveBeenLastCalledWith('hyperevm');
  expect(json()).toContain(STILL_PAUSED);
  expect(onLifted).not.toHaveBeenCalled();
  await act(async()=>buttons('Open connections')[0].props.onClick());
  expect(onConnections).toHaveBeenCalledTimes(1);
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(ALL_CLEAR);
  expect(json()).toContain('HyperEVM can run again');
  expect(json()).not.toContain('needs no signature');
  expect(buttons('Check again')).toHaveLength(0);
  expect(onLifted).toHaveBeenCalledTimes(1);
 });
 it('a failed check says nothing changed (an expired page says so) and Check again stays',async()=>{
  const recheck=vi.fn<(c:string)=>Promise<RecheckAnswer>>()
   .mockRejectedValueOnce(Object.assign(new Error('recheck_network_pause: internal error'),{status:500}))
   .mockRejectedValueOnce(Object.assign(new Error('unauthorized'),{status:401}));
  await act(async()=>{view=create(<Overview read={async()=>HEALTH} recheck={recheck}/>);});
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(CHECK_FAILED);
  expect(json()).not.toContain('internal error');
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(PAGE_EXPIRED);
  expect(buttons('Check again')).toHaveLength(1);
 });
 it('a check that skipped the network is never All clear unless health no longer lists it (review I1)',async()=>{
  const skipped=async()=>({rechecked:[],still_paused:false});
  // Health still lists it: still paused.
  await act(async()=>{view=create(<Overview read={async()=>HEALTH} recheck={skipped}/>);});
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(STILL_PAUSED);
  expect(json()).not.toContain(ALL_CLEAR);
  await act(async()=>view!.unmount());
  // The fresh health read fails: still paused.
  let n=0;
  await act(async()=>{view=create(<Overview read={async()=>{if(n++)throw new Error('offline');return HEALTH;}} recheck={skipped}/>);});
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(STILL_PAUSED);
  await act(async()=>view!.unmount());
  // Health no longer lists it: all clear.
  let m=0;const onLifted=vi.fn();
  await act(async()=>{view=create(<Overview read={async()=>m++?{blocking:[]}:HEALTH} recheck={skipped} onLifted={onLifted}/>);});
  await act(async()=>buttons('Check again')[0].props.onClick());
  expect(json()).toContain(ALL_CLEAR);
  expect(onLifted).toHaveBeenCalledTimes(1);
 });
 it('two paused networks: each line names its network and has its own Check again',async()=>{
  const two={blocking:[HEALTH.blocking[1],{...HEALTH.blocking[1],chain:'base'}]};
  await act(async()=>{view=create(<Overview read={async()=>two} recheck={vi.fn()}/>);});
  expect(json()).toContain('Some networks are paused');
  expect(buttons('Check again')).toHaveLength(2);
 });
});

describe('the design mock: the network-paused scenario',()=>{
 const post=(path:string,body:unknown={})=>handle({method:'POST',path,query:new URLSearchParams(),body,scenario:'network-paused'});
 it('health shows HyperEVM paused; the first check still disagrees, the second lifts it and health clears',async()=>{
  expect(networkPauses((await post('/api/console/health_check')).body)).toEqual([expect.objectContaining({chain:'hyperevm'})]);
  const first=(await post('/api/console/recheck_network_pause',{chain:'hyperevm'})).body as RecheckAnswer;
  expect(recheckOutcome(first,'hyperevm')).toBe('still');
  const second=(await post('/api/console/recheck_network_pause',{chain:'hyperevm'})).body as RecheckAnswer;
  expect(recheckOutcome(second,'hyperevm')).toBe('clear');
  expect(networkPauses((await post('/api/console/health_check')).body)).toEqual([]);
 });
});
