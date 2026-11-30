import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {useState} from 'react';
import {consoleCall} from '../api';
import {describe,it,expect,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {BridgeRefresh,refreshArgs,refreshBridgeRow} from './BridgeRefresh';
import type {OperationRow} from '../api';
vi.mock('../api',()=>({consoleCall:vi.fn()}));
const row={id:'bridge-1',machine:'demo',kind:'bridge',status:'pending',detail_json:'{}',created_unix:1,updated_unix:1,bridge_refresh:{safe:'demo',operation_id:'bridge-1',expected_safe:'0x'+'1'.repeat(40),expected_chain_id:1,expected_revision:'0x'+'2'.repeat(64)}} as OperationRow;
describe('bridge refresh',()=>{
 it('shows one action only for an exact pending review',()=>{
  expect(renderToStaticMarkup(<BridgeRefresh operation={row}/>)).toContain('Refresh bridge');
  for(const bad of [{...row,status:'executed'},{...row,bridge_refresh:undefined},{...row,machine:'another'},{...row,id:'another'}]){
   expect(refreshArgs(bad)).toBeNull();expect(renderToStaticMarkup(<BridgeRefresh operation={bad}/>)).toBe('');
  }
 });
 it.each(['updated','unchanged','timed_out','superseded'])('returns current evidence for %s using the exact review',async outcome=>{
  const operation={...row,status:outcome==='updated'?'executed':'pending'};
  const call=vi.fn(async()=>({outcome,operation,network_action:'read_only',message:'Checked'}));
  expect((await refreshBridgeRow(row,call)).operation).toEqual(operation);
  expect(call).toHaveBeenCalledOnce();expect(call).toHaveBeenCalledWith(row.bridge_refresh);
 });
 it('refuses mismatched replies and propagates stale-review failures',async()=>{
  await expect(refreshBridgeRow(row,async()=>({outcome:'updated',operation:{...row,id:'other'},network_action:'read_only',message:''}))).rejects.toThrow('did not match');
  await expect(refreshBridgeRow(row,async()=>{throw new Error('Operation changed; reload');})).rejects.toThrow('Operation changed');
 });
});

it('keeps feedback after its own revision update and clears it for another operation',async()=>{
 const updated={...row,bridge_refresh:{...row.bridge_refresh!,expected_revision:'0x'+'3'.repeat(64)}};
 vi.mocked(consoleCall).mockResolvedValueOnce({outcome:'updated',operation:updated,network_action:'read_only',message:'Bridge remains pending.'});
 function Parent(){const [operation,setOperation]=useState(row);return <BridgeRefresh operation={operation} onUpdate={setOperation}/>;}
 let view:ReactTestRenderer;await act(async()=>{view=create(<Parent/>);});
 await act(async()=>{view.root.findByType('button').props.onClick();});
 expect(view!.root.findByProps({role:'status'}).children).toEqual(['Bridge remains pending.']);
 await act(async()=>{view.update(<BridgeRefresh operation={{...row,id:'other',bridge_refresh:{...row.bridge_refresh!,operation_id:'other'}}}/>);});
 expect(view!.root.findAllByProps({role:'status'})).toHaveLength(0);
 await act(async()=>view.unmount());
});
it('drops a late response after the reviewed operation changes',async()=>{
 let finish!:(value:unknown)=>void;
 vi.mocked(consoleCall).mockImplementationOnce(()=>new Promise(resolve=>{finish=resolve;}));
 const onUpdate=vi.fn();let view:ReactTestRenderer;
 await act(async()=>{view=create(<BridgeRefresh operation={row} onUpdate={onUpdate}/>);});
 await act(async()=>{view.root.findByType('button').props.onClick();});
 await act(async()=>{view.update(<BridgeRefresh operation={{...row,bridge_refresh:{...row.bridge_refresh!,expected_revision:'0x'+'4'.repeat(64)}}} onUpdate={onUpdate}/>);});
 await act(async()=>finish({outcome:'updated',operation:row,network_action:'read_only',message:'Old observation'}));
 expect(onUpdate).not.toHaveBeenCalled();expect(view!.root.findAllByProps({role:'status'})).toHaveLength(0);
 await act(async()=>view.unmount());
});
