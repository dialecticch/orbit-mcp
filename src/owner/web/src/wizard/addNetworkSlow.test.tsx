import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import {consoleCall} from '../api';
import {AddNetworkPlan,COST_SLOW,COST_SLOW_MS,PLAN_READ_RETRY_MS} from './AddNetworkPlan';
vi.mock('../api',async original=>({...await original<typeof import('../api')>(),consoleCall:vi.fn()}));
// "Checking what this costs…" has no limit, since Orbit may be making the plan: after a minute the page says that it takes longer.
let view:ReactTestRenderer,answer:(v:unknown)=>void;
const text=()=>JSON.stringify(view.toJSON()),pass=(ms:number)=>act(async()=>{await vi.advanceTimersByTimeAsync(ms);});
const page=(chain:string)=><AddNetworkPlan chain={chain} sourceAddress={'0x'+'1'.repeat(40)} onContinue={()=>{}}/>;
const open=()=>act(async()=>{view=create(page('hyperevm'));});
beforeEach(()=>{vi.useFakeTimers();vi.mocked(consoleCall).mockReset().mockImplementation(()=>new Promise(ok=>{answer=ok;}));});
afterEach(async()=>{await act(async()=>view.unmount());vi.useRealTimers();});
it('says after a minute that it takes longer, asks nothing again, and drops the line when the answer comes',async()=>{
 await open();await pass(COST_SLOW_MS-1);expect(text()).toContain('Checking what this costs…');expect(text()).not.toContain(COST_SLOW);
 await pass(1);expect(text()).toContain('Checking what this costs…');expect(text()).toContain(COST_SLOW);
 await pass(300_000);expect(consoleCall).toHaveBeenCalledOnce();
 await act(async()=>{answer({digest:'0x'+'a'.repeat(64),status:'awaiting_approval',approved:false,networks:[]});});
 expect(text()).not.toContain('Checking what this costs…');expect(text()).not.toContain(COST_SLOW);
});
it('counts from the first ask while Orbit says to ask again, and afresh for another network',async()=>{
 vi.mocked(consoleCall).mockImplementationOnce(async()=>{throw Object.assign(new Error('busy'),{data:{code:'plan_busy',retry:true}});});
 await open();await pass(PLAN_READ_RETRY_MS);expect(consoleCall).toHaveBeenCalledTimes(2);
 await pass(COST_SLOW_MS-PLAN_READ_RETRY_MS);expect(text()).toContain(COST_SLOW);
 await act(async()=>view.update(page('mainnet')));expect(text()).not.toContain(COST_SLOW);
 await pass(COST_SLOW_MS);expect(text()).toContain(COST_SLOW);
});
