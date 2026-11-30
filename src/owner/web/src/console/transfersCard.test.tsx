import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it} from 'vitest';
import {TransfersSection,transfersOf} from './TransfersCard';

let view:ReactTestRenderer|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;});
const shown=()=>JSON.stringify(view!.toJSON());
const row=(extra:Record<string,unknown>={})=>({op_id:'op-1',safe:'base-safe',from:'base',to:'ethereum',state:'ready_to_claim',words:'Ready to claim.',why:'Circle has confirmed it; Orbit claims it on the next check.',...extra});
const health=(rows:unknown)=>({blocking:[],reliability:{bridge_transfers:rows}});

describe('Overview: money moving between networks (0.1.8)',()=>{
 it('reads each transfer still on its way, in Orbit’s words; a finished or malformed row is skipped',()=>{
  expect(transfersOf(health([row({claimed_by_words:'The open owner page claims it automatically.'})]))).toEqual([
   {id:'op-1',from:'base',to:'ethereum',words:'Ready to claim.',why:'Circle has confirmed it; Orbit claims it on the next check.',claimedBy:'The open owner page claims it automatically.',next:null}]);
  expect(transfersOf(health([row({state:'claimed',words:'Arrived.'})]))).toEqual([]);
  expect(transfersOf(health([row({op_id:''}),row({words:null}),'x',null]))).toEqual([]);
  expect(transfersOf(health('x'))).toEqual([]);
  expect(transfersOf(null)).toEqual([]);
  expect(transfersOf({blocking:[]})).toEqual([]);
 });
 it('shows nothing with no transfer on its way',async()=>{
  await act(async()=>{view=create(<TransfersSection transfers={[]}/>);});
  expect(view!.toJSON()).toBeNull();
  await act(async()=>{view!.update(<TransfersSection transfers={null}/>);});
  expect(view!.toJSON()).toBeNull();
 });
 it('one transfer: named by where it goes, with Orbit’s state, reason and who claims it',async()=>{
  await act(async()=>{view=create(<TransfersSection transfers={transfersOf(health([row({claimed_by_words:'The open owner page claims it automatically.'})]))}/>);});
  const s=shown();
  expect(s).toContain('Moving money to Ethereum');
  expect(s).toContain('Ready to claim.');
  expect(s).toContain('Circle has confirmed it; Orbit claims it on the next check.');
  expect(s).toContain('The open owner page claims it automatically.');
  expect(s).not.toMatch(/sign|approve/i);
 });
 it('nobody can claim it: says so and what to do, once',async()=>{
  const next='Nothing to sign. Start a new chat with your assistant, or open the owner page, and Orbit claims it straight away.';
  await act(async()=>{view=create(<TransfersSection transfers={transfersOf(health([row({claimed_by_words:'No Orbit is running right now to claim it.',next}),
   row({op_id:'op-2',from:'ethereum',to:'base',state:'on_its_way',words:'On its way.',why:null})]))}/>);});
  const s=shown();
  expect(s).toContain('Money moving between networks');
  expect(s).toContain(next);
  expect(s.split('No Orbit is running right now to claim it.').length).toBe(2);
  expect(s).toContain('Ethereum to Base');
 });
 it('the same claimer for every transfer is said once, under the title',async()=>{
  const by='The open owner page claims it automatically.';
  await act(async()=>{view=create(<TransfersSection transfers={transfersOf(health([row({claimed_by_words:by}),row({op_id:'op-2',claimed_by_words:by})]))}/>);});
  expect(shown().split(by).length).toBe(2);
 });
});
