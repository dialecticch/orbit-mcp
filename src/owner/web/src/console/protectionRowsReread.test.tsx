import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,expect,it,vi} from 'vitest';
import {useProtection,PROTECTION_ROWS_RECHECK_MS} from './SettingsPage';
import {getWatchdogSettings} from '../api';
vi.mock('../api',async(orig)=>({...(await orig() as object),getWatchdogSettings:vi.fn()}));
// A read answered with {state} stands for a watchdog in that state (the full health check is WatchdogPanel's own test).
vi.mock('./WatchdogPanel',async(orig)=>{const m=await orig() as Record<string,unknown>;return {...m,protectionState:(v:{state?:string},id:unknown)=>v?.state??(m.protectionState as (a:unknown,b:unknown)=>string)(v,id)};});
// Turning protection on from Settings re-reads the wallet rows by themselves while any isn't on.
let view:ReactTestRenderer;
afterEach(()=>{act(()=>view?.unmount());vi.useRealTimers();vi.clearAllMocks();});
const scope={safe:'base-safe',chain:'base',chainId:8453,address:'0x'+'1'.repeat(40)};
let seen:Record<string,string>={};
function Probe(){seen=useProtection([scope]) as Record<string,string>;return null;}
it('reads a row that isn’t on again until it is',async()=>{
 vi.useFakeTimers();
 vi.mocked(getWatchdogSettings).mockRejectedValueOnce(new Error('down'));
 await act(async()=>{view=create(<Probe/>);});
 await act(async()=>{await Promise.resolve();});
 expect(seen['base-safe']).toBe('unverified');
 vi.mocked(getWatchdogSettings).mockRejectedValue(new Error('still down'));
 await act(async()=>{vi.advanceTimersByTime(PROTECTION_ROWS_RECHECK_MS);});
 await act(async()=>{await Promise.resolve();});
 expect(vi.mocked(getWatchdogSettings).mock.calls.length).toBe(2);
});
// rc.2 E2E finding 2: a row that is on keeps being read, so "Watching" never sits next to a detail that couldn't verify it.
it('keeps reading a row that is on, and leaves "Watching" when a read fails',async()=>{
 vi.useFakeTimers();
 vi.mocked(getWatchdogSettings).mockResolvedValueOnce({state:'on'} as never);
 await act(async()=>{view=create(<Probe/>);});
 await act(async()=>{await Promise.resolve();});
 const first=seen['base-safe'];
 vi.mocked(getWatchdogSettings).mockRejectedValue(new Error('down'));
 await act(async()=>{vi.advanceTimersByTime(PROTECTION_ROWS_RECHECK_MS);});
 await act(async()=>{await Promise.resolve();});
 expect(vi.mocked(getWatchdogSettings).mock.calls.length).toBe(2);
 expect(first).toBe('on');
 expect(seen['base-safe']).toBe('unverified');
});
