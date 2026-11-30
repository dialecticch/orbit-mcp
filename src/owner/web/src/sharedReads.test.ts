import {afterEach,describe,expect,it,vi} from 'vitest';
import {forgetReads,forgetReadsOnEveryWrite,onlyReads,sharedRead} from './sharedReads';

afterEach(()=>forgetReads());
const later=<T,>(v:T)=>{let done!:(x:T)=>void;const p=new Promise<T>(r=>{done=r;});return {p,done:()=>done(v)};};

describe('one copy of each read at a time (14 Nov UX walk)',()=>{
 it('a read already on its way is shared, and each caller gets its own copy',async()=>{
  const w=later({n:1});const load=vi.fn(()=>w.p);
  const a=sharedRead('k',load),b=sharedRead('k',load);
  w.done();const [x,y]=await Promise.all([a,b]);
  expect(load).toHaveBeenCalledTimes(1);
  expect(x).toEqual({n:1});expect(y).toEqual({n:1});expect(x).not.toBe(y);
 });
 it('without a keep time, the next read after it arrives asks again',async()=>{
  const load=vi.fn(async()=>1);
  await sharedRead('k',load);await sharedRead('k',load);
  expect(load).toHaveBeenCalledTimes(2);
 });
 it('a kept answer is reused only within its keep time',async()=>{
  let t=1000;const now=()=>t;const load=vi.fn(async()=>({v:t}));
  await sharedRead('k',load,15_000,now);t+=14_999;
  expect(await sharedRead('k',load,15_000,now)).toEqual({v:1000});
  t+=2;await sharedRead('k',load,15_000,now);
  expect(load).toHaveBeenCalledTimes(2);
 });
 it('a fresh read (a setup step waiting for progress made elsewhere) skips the kept copy but shares one on its way',async()=>{
  let n=0;const load=vi.fn(async()=>++n);
  await sharedRead('k',load,15_000);
  expect(await sharedRead('k',load,15_000,Date.now,true)).toBe(2);
  expect(await sharedRead('k',load,15_000)).toBe(2);
  const w=later(9);const slow=vi.fn(()=>w.p);
  const a=sharedRead('s',slow,15_000),b=sharedRead('s',slow,15_000,Date.now,true);w.done();
  expect(await Promise.all([a,b])).toEqual([9,9]);expect(slow).toHaveBeenCalledTimes(1);
 });
 it('a failed read is never kept: Try again asks again',async()=>{
  const load=vi.fn().mockRejectedValueOnce(new Error('down')).mockResolvedValueOnce('ok');
  await expect(sharedRead('k',load,60_000)).rejects.toThrow('down');
  expect(await sharedRead('k',load,60_000)).toBe('ok');
  expect(load).toHaveBeenCalledTimes(2);
 });
 it('a write forgets kept answers, and a read on its way when it happened is not kept',async()=>{
  const load=vi.fn(async()=>'a');
  await sharedRead('k',load,60_000);forgetReads();await sharedRead('k',load,60_000);
  expect(load).toHaveBeenCalledTimes(2);
  const w=later('old');const slow=vi.fn(()=>w.p);
  const p=sharedRead('s',slow,60_000);forgetReads();w.done();await p;
  await sharedRead('s',async()=>'new',60_000).then(v=>expect(v).toBe('new'));
 });
});

describe('every write forgets kept reads, wherever it is sent from',()=>{
 it('reads are GETs and the read console tools; everything else is a write',()=>{
  expect(onlyReads('/api/owner/home','GET')).toBe(true);
  expect(onlyReads('/api/console/get_onboarding_status','POST')).toBe(true);
  expect(onlyReads('/api/console/run_quick_setup','POST')).toBe(false);
  expect(onlyReads('/api/proposals/p1/approve','POST')).toBe(false);
  expect(onlyReads('/api/console/get_onboarding_status_x','POST')).toBe(false);
  // The wallet library's POSTs to network nodes change nothing Orbit says.
  expect(onlyReads('https://mainnet.base.org/','POST')).toBe(true);
  expect(onlyReads('https://relay.walletconnect.org/rpc','POST')).toBe(true);
 });
 it('a write through fetch forgets before and after; a read does not; installing twice wraps once',async()=>{
  const target={fetch:vi.fn(async()=>new Response('{}')) as unknown as typeof fetch};
  forgetReadsOnEveryWrite(target);const once=target.fetch;forgetReadsOnEveryWrite(target);expect(target.fetch).toBe(once);
  const load=vi.fn(async()=>1);
  await sharedRead('k',load,60_000);
  await target.fetch('/api/console/get_plans',{method:'POST'});
  await sharedRead('k',load,60_000);expect(load).toHaveBeenCalledTimes(1);
  await target.fetch('/api/console/run_quick_setup',{method:'POST'});
  await sharedRead('k',load,60_000);expect(load).toHaveBeenCalledTimes(2);
 });
});
