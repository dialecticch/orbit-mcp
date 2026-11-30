import {useEffect,useRef,useState} from 'react';
import {consoleCall,type OperationRow} from '../api';
export interface BridgeRefreshArgs {safe:string;expected_safe:string;expected_chain_id:number;operation_id:string;expected_revision:string}
interface Reply {outcome:string;operation:OperationRow;network_action:string;message:string}
export function refreshArgs(operation:OperationRow):BridgeRefreshArgs|null {
 const r=operation.bridge_refresh;
 return operation.kind==='bridge'&&operation.status==='pending'&&r&&r.safe===operation.machine&&r.operation_id===operation.id&&/^0x[0-9a-f]{40}$/i.test(r.expected_safe)&&/^0x[0-9a-f]{64}$/i.test(r.expected_revision)&&Number.isSafeInteger(r.expected_chain_id)&&r.expected_chain_id>0?r:null;
}
export async function refreshBridgeRow(operation:OperationRow,call:(args:BridgeRefreshArgs)=>Promise<Reply>=args=>consoleCall<Reply>('refresh_bridge_operation',args)):Promise<Reply> {
 const args=refreshArgs(operation);if(!args)throw new Error('Reload the operation before refreshing.');
 const result=await call(args);
 if(result.network_action!=='read_only'||!['updated','unchanged','timed_out','superseded'].includes(result.outcome)||result.operation?.id!==operation.id||result.operation?.machine!==operation.machine||result.operation?.kind!=='bridge'||typeof result.operation.status!=='string')throw new Error('Refresh response did not match this operation. Reload activity.');
 return result;
}
export function BridgeRefresh({operation,onUpdate}:{operation:OperationRow;onUpdate?:(row:OperationRow)=>void}) {
 const epoch=useRef(0),[busy,setBusy]=useState(false),[note,setNote]=useState<string|null>(null);
 const args=refreshArgs(operation);
 useEffect(()=>{setNote(null);},[operation.id,operation.machine,args?.expected_safe,args?.expected_chain_id]);
 useEffect(()=>{epoch.current++;setBusy(false);return()=>{epoch.current++;};},[operation.id,operation.machine,args?.expected_revision]);
 const refresh=async()=>{const current=epoch.current;setBusy(true);setNote(null);try{const result=await refreshBridgeRow(operation);if(current!==epoch.current)return;onUpdate?.(result.operation);setNote(result.message);}catch(e){if(current===epoch.current)setNote(String(e));}finally{if(current===epoch.current)setBusy(false);}};
 if(!args)return null;
 return <div><button disabled={busy} onClick={()=>void refresh()}>{busy?'Checking bridge…':'Refresh bridge'}</button>{note&&<p className="small" role="status">{note}</p>}</div>;
}
