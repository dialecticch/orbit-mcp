import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,beforeEach,expect,it,vi} from 'vitest';
import type {BatchPrerequisites} from '../api';
import {PREPARED_SHOWN_MS,PreparePackages} from './PreparePackages';
// A preparation run that ends without an error and changes nothing: after a while the screen offers the button again.
const readiness=(more:object={})=>({chain:'base',safe_address:'0x'+'1'.repeat(40),credential_saved:true,packages_ready:false,composition_available:false,...more}) as unknown as BatchPrerequisites;
let view:ReactTestRenderer;const onRun=vi.fn();
const show=(running:boolean,ready=readiness(),more:object={})=><PreparePackages readiness={ready} running={running} canRun onRun={onRun} onBack={()=>{}} {...more}/>;
const text=()=>JSON.stringify(view.toJSON()),names=()=>view.root.findAllByType('button').map(b=>b.children.join(''));
const pass=(ms:number)=>act(async()=>{await vi.advanceTimersByTimeAsync(ms);});
beforeEach(()=>{vi.useFakeTimers();onRun.mockReset();});
afterEach(async()=>{await act(async()=>view.unmount());vi.useRealTimers();});
const ranOnce=async(ready=readiness(),more:object={})=>{
 await act(async()=>{view=create(show(false));});expect(onRun).toHaveBeenCalledOnce();
 await act(async()=>view.update(show(true)));await act(async()=>view.update(show(false,ready,more)));
};
it('offers the button once a run is over and nothing changed; only the press runs it again',async()=>{
 await ranOnce();
 await pass(PREPARED_SHOWN_MS-1);expect(text()).toContain('Preparing your packages');expect(names()).toEqual(['Back to packages']);
 await pass(1);
 expect(text()).not.toContain('Preparing your packages');expect(names()).toEqual(['Prepare selected packages','Back to packages']);
 await pass(120_000);expect(onRun).toHaveBeenCalledOnce();
 await act(async()=>view.root.findAllByType('button')[0].props.onClick());expect(onRun).toHaveBeenCalledTimes(2);
 await act(async()=>view.update(show(true)));expect(names()).toEqual([]);
});
it('stays as it was before a run has ended, and beside an error that brings its own button',async()=>{
 await act(async()=>{view=create(show(false));});await pass(PREPARED_SHOWN_MS*2);
 expect(names()).toEqual(['Back to packages']);await act(async()=>view.unmount());onRun.mockReset();
 await ranOnce(readiness(),{preparationError:'x'});await pass(PREPARED_SHOWN_MS*2);
 expect(names().filter(n=>/Prepare|Try again/.test(n))).toEqual(['Try again']);
});
