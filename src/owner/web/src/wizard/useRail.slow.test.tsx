import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {Envelope} from './envelope';
import {useRail} from './useRail';
// The setup progress read takes up to 10 s on a poor connection. Asking again (a press, a step just done) must not cut it.
const c={asked:0,open:0,most:0,cut:0};
const read=vi.fn((signal:AbortSignal)=>new Promise<Envelope>((ok,no)=>{c.asked++;c.open++;c.most=Math.max(c.most,c.open);let done=false;
 const answer={outcome:'could_not_observe'} as unknown as Envelope;
 const t=setTimeout(()=>{done=true;c.open--;ok(answer);},8000);signal.addEventListener('abort',()=>{if(done)return;clearTimeout(t);c.open--;c.cut++;ok(answer);});void no;}));
let rail:ReturnType<typeof useRail>,view:ReactTestRenderer|undefined;
function Probe({chain}:{chain:string}){rail=useRail(chain,'t',true,read,'k');return null;}
const pass=async(ms:number)=>{await act(async()=>{await vi.advanceTimersByTimeAsync(ms);});};
beforeEach(()=>{vi.useFakeTimers();Object.assign(c,{asked:0,open:0,most:0,cut:0});read.mockClear();});
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();});
it('asking again every 4 s leaves the open read alone, and one more follows right after it',async()=>{
 await act(async()=>{view=create(<Probe chain="base"/>);});
 for(let i=0;i<3;i++){await act(async()=>{rail.recheck();});await pass(2000);}
 expect(c).toMatchObject({asked:1,cut:0});expect(rail.env).toBeNull();
 await pass(2100);expect(rail.env).not.toBeNull();expect(c).toMatchObject({asked:2,cut:0,most:1});
 await pass(8000);expect(c.asked).toBe(2);
});
it('asks at once when none is open, and another network starts its own read at once',async()=>{
 await act(async()=>{view=create(<Probe chain="base"/>);});await pass(8100);expect(c.open).toBe(0);
 await act(async()=>{rail.recheck();});expect(c).toMatchObject({asked:2,open:1});
 await act(async()=>{view!.update(<Probe chain="ethereum"/>);});expect(c).toMatchObject({asked:3,cut:1,open:1});
});
