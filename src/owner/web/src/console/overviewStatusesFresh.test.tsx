// F3: Overview's protection row follows each summary read, so it never stays stale until a reload.
import {act,create,type ReactTestRenderer} from 'react-test-renderer';
import {afterEach,describe,expect,it,vi} from 'vitest';
import {consoleCall,getHome} from '../api';
import {useOverviewReads,type OverviewReads} from './HomePage';
import {protectionNeeds} from './homeModel';
import type {SafeScope} from './ownerNavigation';

vi.mock('../api',async original=>({...await original<typeof import('../api')>(),getHome:vi.fn(),consoleCall:vi.fn()}));

const BASE:SafeScope={safe:'base-safe',chain:'base',chainId:8453,address:'0x1'} as SafeScope;
const SCOPES=[BASE];
let view:ReactTestRenderer|undefined,reads:OverviewReads|undefined;
afterEach(async()=>{await act(async()=>view?.unmount());view=undefined;vi.useRealTimers();vi.resetAllMocks();});
function Probe(){reads=useOverviewReads(SCOPES,false);return null;}
const status=(s:string)=>({safe:'base-safe',protection:{chain:'base',status:s,ready:s==='watching'}}) as never;
const statusCalls=()=>vi.mocked(consoleCall).mock.calls.filter(c=>c[0]==='get_onboarding_status').length;

describe('Overview setup statuses stay fresh',()=>{
 it('reads them again with each later summary read, so "needs network fees" clears without a reload',async()=>{
  vi.useFakeTimers();
  vi.mocked(getHome).mockResolvedValue({needs_you:[]} as never);
  vi.mocked(consoleCall).mockResolvedValueOnce(status('needs_funding')).mockResolvedValue(status('watching'));
  await act(async()=>{view=create(<Probe/>);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  // The first summary read does not read the statuses a second time: they were just read.
  expect(statusCalls()).toBe(1);
  expect(protectionNeeds(SCOPES,reads!.statuses.value!).map(n=>n.title)).toEqual(['Protection on Base needs network fees']);
  // The 30 s poll reads the summary, and the statuses with it.
  await act(async()=>{await vi.advanceTimersByTimeAsync(30_000);});
  expect(statusCalls()).toBe(2);
  expect(protectionNeeds(SCOPES,reads!.statuses.value!)).toEqual([]);
  // Try again (a summary retry) reads them too.
  await act(async()=>{await vi.advanceTimersByTimeAsync(1_000);reads!.summary.retry();await vi.advanceTimersByTimeAsync(0);});
  expect(statusCalls()).toBe(3);
 });
});
