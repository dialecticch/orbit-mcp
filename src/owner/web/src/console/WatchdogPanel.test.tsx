import {afterEach,describe,expect,it,vi} from 'vitest';
import {renderToStaticMarkup} from 'react-dom/server';
import {WatchdogPanel,matchesWatchdogScope} from './WatchdogPanel';
import {getWatchdogSettings,applyWatchdogSettings,type WatchdogIdentity,type WatchdogSettings} from '../api';
const identity:WatchdogIdentity={safe:'source',expected_safe:'0x1111111111111111111111111111111111111111',expected_chain_id:1};
const status={identity,scope:{safe:identity.expected_safe,chain_id:1,module:'0x02',guardian:'0x03'}} as WatchdogSettings;
afterEach(()=>vi.unstubAllGlobals());
it('rejects another named Safe, chain or address in delayed responses',()=>{
 expect(matchesWatchdogScope(status,identity)).toBe(true);
 for(const wrong of [
  {...identity,safe:'renamed'}, {...identity,expected_chain_id:8453}, {...identity,expected_safe:'0x4444444444444444444444444444444444444444'},
 ])expect(matchesWatchdogScope(status,wrong)).toBe(false);
 expect(matchesWatchdogScope({...status,scope:{...status.scope,chain_id:8453}},identity)).toBe(false);
 const html=renderToStaticMarkup(<WatchdogPanel identity={identity}/>);
 expect(html).toContain('Reading protection status…');
 expect(html).not.toContain('Healthy cycle verified');
 expect(html).not.toContain('Apply settings');
});
it('reads exact scope and posts explicit revision without starting a process',async()=>{
 const fetch=vi.fn(async()=>new Response(JSON.stringify(status),{status:200}));
 vi.stubGlobal('fetch',fetch);
 const settings={poll_interval_s:5,bleed_threshold:0.5,window_cooldown_multiple:20,max_bleeding_actions:3,max_window_loss:null};
 await getWatchdogSettings(identity);
 await applyWatchdogSettings(identity,'reviewed-revision',settings);
 const calls=fetch.mock.calls as unknown as [string,RequestInit][];
 expect(calls).toHaveLength(2);
 expect(new URL(calls[0][0],'http://localhost').searchParams.get('expected_safe')).toBe(identity.expected_safe);
 expect(calls[1][0]).toBe('/api/settings/watchdog');
 expect(JSON.parse(calls[1][1].body as string)).toEqual({identity,revision:'reviewed-revision',settings});
 for(const [,options]of calls){expect(options.cache).toBe('no-store');expect(options.headers).toHaveProperty('Authorization');}
});

import {protectionLine,protectionPrimary,protectionState,timeAgo,recoveryStillMatches,makeRestartReview,restartVerified,watchdogHealthy,watchdogStatus,validRestartArgs,sameRestartArgs,readRestartReview,persistRestartReview,restartStorageKey,requireRestartPreflight,restartCallArgs,sendReviewedRestart,RestartReviewView,safeWatchdogText,type ControlledWatchdogSettings,type RestartReview,type WatchdogRestartArgs} from './WatchdogPanel';
const digest=(s:string)=>s.repeat(64),instance=(s:string)=>s.repeat(32),addr=(s:string)=>'0x'+s.repeat(40);
const restartIdentity:WatchdogIdentity={safe:'source',expected_safe:addr('1'),expected_chain_id:1};
const args:WatchdogRestartArgs={identity:restartIdentity,expected_revision:digest('a'),expected_rpc_revision:digest('b'),expected_instance_id:instance('c')};
/** Orbit's `restart.call_args`, written out as `watchdog_restart::flat_review` builds it (not via the page's own helper). */
const flatArgs=(r:WatchdogRestartArgs)=>({safe:r.identity.safe,expected_safe:r.identity.expected_safe,expected_chain_id:r.identity.expected_chain_id,expected_revision:r.expected_revision,expected_rpc_revision:r.expected_rpc_revision,expected_instance_id:r.expected_instance_id});
function restartStatus():ControlledWatchdogSettings {
 const scope={chain_id:1,safe:addr('1'),module:addr('2'),guardian:addr('3')};
 return {identity:restartIdentity,scope,configured:true,scope_configured:true,desired_revision:digest('a'),applied_revision:digest('a'),application:'applied',settings:{poll_interval_s:5,bleed_threshold:0.5,window_cooldown_multiple:20,max_bleeding_actions:3,max_window_loss:null},process:'live',healthy:true,cycle:{pid:123,process_start:'old-start',config_digest:digest('a'),observed_unix:100,healthy:true,error:null,scopes:[scope,{chain_id:8453,safe:addr('4'),module:addr('5'),guardian:addr('3')}]},covered_safes:[{name:'source',chain:'mainnet',safe:addr('1'),module:addr('2')},{name:'destination',chain:'base',safe:addr('4'),module:addr('5')}],restart_on_host_reboot:false,continuity:'Preserve observations',policy_scope:'All covered Safes',next:'Check current health',rpc_settings:{status:'restart_required',affected_chains:['base'],current_revision:digest('b')},restart:{available:true,reason:null,review:structuredClone(args),call_args:flatArgs(args)}};
}
function replacement():ControlledWatchdogSettings {const s=restartStatus();return {...s,desired_revision:digest('d'),applied_revision:digest('d'),rpc_settings:{...s.rpc_settings!,status:'matches'},cycle:{...s.cycle!,pid:456,process_start:'new-start',config_digest:digest('d'),observed_unix:105},restart:{available:true,reason:null,review:{...args,expected_revision:digest('d'),expected_instance_id:instance('e')},call_args:flatArgs({...args,expected_revision:digest('d'),expected_instance_id:instance('e')})}};}
const attempted=():RestartReview=>({...makeRestartReview(restartStatus(),restartIdentity),attempted:true,phase:'stop_pending'});
function memoryStorage(){const values=new Map<string,string>();return {getItem:(key:string)=>values.get(key)??null,setItem:(key:string,value:string)=>{values.set(key,value);}};}
function stubRestartApi(current:ControlledWatchdogSettings,response:unknown,events:string[]=[]){const request=vi.fn(async(path:string,options?:RequestInit)=>{if(path.startsWith('/api/settings/watchdog?')){events.push('read');return new Response(JSON.stringify(current));}if(path==='/api/console/restart_watchdog'){events.push('restart');if(response instanceof Error)throw response;return new Response(JSON.stringify(response));}throw new Error(`Unexpected test path ${path}, ${options?.method}`);});vi.stubGlobal('fetch',request);return request;}

it('projects the exact backend restart args without RPC URLs or extra request fields',()=>{
 const current=restartStatus(),review=makeRestartReview(current,restartIdentity);
 expect(review.args).toEqual(args);expect(review.coverage).toHaveLength(2);expect(review.scopes).toHaveLength(2);expect(review.affectedChains).toEqual(['base']);expect(review.attempted).toBe(false);
 expect(validRestartArgs(args,restartIdentity)).toBe(true);expect(validRestartArgs({...args,expected_instance_id:'not-an-instance'},restartIdentity)).toBe(false);
 expect(sameRestartArgs(args,{...args,expected_rpc_revision:digest('f')})).toBe(false);
 for(const change of [{identity:{...restartIdentity,safe:'other'}},{restart:{available:false,reason:'Update needed',review:null}},{rpc_settings:{status:'unavailable' as const,affected_chains:[],current_revision:null}},{cycle:null}])expect(()=>makeRestartReview({...current,...change},restartIdentity)).toThrow('unavailable');
});
it('restores a durable stopped review without replacing its old revision or dispatching',()=>{
 const current=restartStatus();current.restart!.resuming=true;current.desired_revision=digest('d');current.process='stopped';current.healthy=false;
 const r=makeRestartReview(current,restartIdentity);expect(r.attempted).toBe(true);expect(r.args.expected_revision).toBe(digest('a'));expect(r.phase).toBe('unknown');
 const store=memoryStorage();persistRestartReview(store,r);expect(readRestartReview(store,restartIdentity)).toEqual(r);
 expect(readRestartReview(store,{...restartIdentity,safe:'other'})).toBeNull();store.setItem(restartStorageKey(restartIdentity),'not-json');expect(()=>readRestartReview(store,restartIdentity)).toThrow('could not be verified');
});
it('refuses a saved reference copied into another Safe key',()=>{const store=memoryStorage(),r=attempted();const another={...restartIdentity,expected_safe:addr('6')};store.setItem(restartStorageKey(another),JSON.stringify(r));expect(()=>readRestartReview(store,another)).toThrow('could not be verified');});
it('requires current process/revision/RPC/scope/settings before first dispatch',()=>{
 const r=makeRestartReview(restartStatus(),restartIdentity);expect(()=>requireRestartPreflight(restartStatus(),r)).not.toThrow();
 for(const change of [(s:ControlledWatchdogSettings)=>s.scope.guardian=addr('6'),(s:ControlledWatchdogSettings)=>s.covered_safes.pop(),(s:ControlledWatchdogSettings)=>s.settings!.poll_interval_s=10,(s:ControlledWatchdogSettings)=>s.rpc_settings!.current_revision=digest('f'),(s:ControlledWatchdogSettings)=>s.restart!.review!.expected_instance_id=instance('f')]){const s=restartStatus();change(s);expect(()=>requireRestartPreflight(s,r)).toThrow();}
});
it('keeps original retry args after a replacement exposes a different instance',()=>{
 const r=attempted(),s=replacement();s.healthy=false;s.cycle!.healthy=false;
 expect(()=>requireRestartPreflight(s,r)).not.toThrow();expect(r.args).toEqual(args);expect(restartVerified(s,r)).toBe(false);
});
it('the restart the page sends is exactly Orbit’s own call_args (#297 M7)',()=>{
 const r=restartStatus().restart!;
 expect(restartCallArgs(r.review!)).toEqual(r.call_args);
});
it('writes the pending marker before sending and treats stop_pending as incomplete',async()=>{
 const events:string[]=[],request=stubRestartApi(restartStatus(),{status:'stop_pending',completion_confirmed:false,identity:restartIdentity},events),store=memoryStorage();
 const result=await sendReviewedRestart(makeRestartReview(restartStatus(),restartIdentity),r=>{events.push('persist');persistRestartReview(store,r);});
 expect(events).toEqual(['read','persist','restart']);expect(result.review.phase).toBe('stop_pending');expect(result.review.attempted).toBe(true);expect(restartVerified(restartStatus(),result.review)).toBe(false);
 const post=request.mock.calls.find(([path])=>path==='/api/console/restart_watchdog')!;expect(JSON.parse(post[1]!.body as string)).toEqual(restartCallArgs(args));expect(readRestartReview(store,restartIdentity)?.phase).toBe('unknown');
});
it('retains unknown outcome across transport failure and retries the same reviewed body',async()=>{
 const store=memoryStorage();stubRestartApi(restartStatus(),new Error('Connection lost'));
 await expect(sendReviewedRestart(makeRestartReview(restartStatus(),restartIdentity),r=>persistRestartReview(store,r))).rejects.toThrow('Connection lost');
 const saved=readRestartReview(store,restartIdentity)!;expect(saved.args).toEqual(args);expect(saved.phase).toBe('unknown');
 const request=stubRestartApi(restartStatus(),{status:'stop_pending',completion_confirmed:false,identity:restartIdentity});await sendReviewedRestart(saved,r=>persistRestartReview(store,r));
 expect(JSON.parse(request.mock.calls.find(([path])=>path==='/api/console/restart_watchdog')![1]!.body as string)).toEqual(restartCallArgs(args));
});
it('does not send if pending persistence fails or scope changes during preflight',async()=>{
 let request=stubRestartApi(restartStatus(),{});await expect(sendReviewedRestart(makeRestartReview(restartStatus(),restartIdentity),()=>{throw new Error('Storage refused');})).rejects.toThrow('Storage refused');expect(request.mock.calls.every(([path])=>path.startsWith('/api/settings/watchdog?'))).toBe(true);
 request=stubRestartApi(restartStatus(),{});const before=vi.fn();await expect(sendReviewedRestart(makeRestartReview(restartStatus(),restartIdentity),before,()=>false)).rejects.toThrow('wallet changed');expect(before).not.toHaveBeenCalled();expect(request.mock.calls).toHaveLength(1);
});
it('never treats generic HTTP success or healthy startup response as completion',async()=>{
 for(const response of [{ok:true,completion_confirmed:true},{status:'healthy',scope:restartStatus().scope,cycle:replacement().cycle},{status:'starting_or_blocked',pid:456,completion_confirmed:false}]){
  stubRestartApi(restartStatus(),response);const result=await sendReviewedRestart(makeRestartReview(restartStatus(),restartIdentity),()=>{});expect(result.review.phase).toBe('checking');expect(restartVerified(restartStatus(),result.review)).toBe(false);
 }
});
it('verifies a new process only with matching applied digest, reviewed RPCs, settings and full coverage',()=>{
 const r=attempted();expect(restartVerified(replacement(),r)).toBe(true);
 for(const alter of [(s:ControlledWatchdogSettings)=>s.process='unknown',(s:ControlledWatchdogSettings)=>s.healthy=false,(s:ControlledWatchdogSettings)=>s.application='unverified',(s:ControlledWatchdogSettings)=>s.applied_revision=digest('f'),(s:ControlledWatchdogSettings)=>s.cycle!.config_digest=digest('f'),(s:ControlledWatchdogSettings)=>s.cycle!.process_start=null,(s:ControlledWatchdogSettings)=>{s.cycle!.pid=123;s.cycle!.process_start='old-start';},(s:ControlledWatchdogSettings)=>s.cycle!.observed_unix=99,(s:ControlledWatchdogSettings)=>s.cycle!.scopes!.pop(),(s:ControlledWatchdogSettings)=>s.covered_safes.pop(),(s:ControlledWatchdogSettings)=>s.cycle!.scopes![0].guardian=addr('9'),(s:ControlledWatchdogSettings)=>s.rpc_settings!.status='restart_required',(s:ControlledWatchdogSettings)=>s.rpc_settings!.current_revision=digest('f'),(s:ControlledWatchdogSettings)=>s.settings!.max_bleeding_actions=4]){const s=replacement();alter(s);expect(restartVerified(s,r)).toBe(false);}
});
it('requires the replacement PID/start/digest returned by this action when available',()=>{
 const r={...attempted(),target:{pid:456,start:'new-start',digest:digest('d')}};expect(restartVerified(replacement(),r)).toBe(true);expect(restartVerified(replacement(),{...r,target:{...r.target,pid:789}})).toBe(false);expect(restartVerified(replacement(),{...r,target:{...r.target,digest:digest('f')}})).toBe(false);
});
it('does not re-signal a replacement already verified by a fresh read',async()=>{
 const request=stubRestartApi(replacement(),{}),before=vi.fn();const result=await sendReviewedRestart(attempted(),before);expect(result.review.phase).toBe('verified');expect(before).not.toHaveBeenCalled();expect(request.mock.calls).toHaveLength(1);
});
it('does not claim general health from a file or unscoped cycle',()=>{
 expect(watchdogHealthy(restartStatus(),restartIdentity)).toBe(true);const s=restartStatus();s.cycle!.scopes=[];expect(watchdogHealthy(s,restartIdentity)).toBe(false);s.cycle=restartStatus().cycle;s.configured=false;expect(watchdogHealthy(s,restartIdentity)).toBe(false);
});
it('renders all covered Safes and pending network names in an explicit review without acting',()=>{
 const actions={onRestart:vi.fn(),onRefresh:vi.fn(),onClose:vi.fn()},r=makeRestartReview(restartStatus(),restartIdentity);
 const html=renderToStaticMarkup(<RestartReviewView review={r} current={restartStatus()} busy={false} {...actions}/>);
 for(const text of ['source','destination',addr('1'),addr('4'),'Network settings that change: Base','Restarting applies the new network settings to all covered wallets. Your history is kept.','>Restart<'])expect(html).toContain(text);expect(html).not.toContain('<details');
 expect(actions.onRestart).not.toHaveBeenCalled();expect(html).not.toContain('checkbox');
 const pending=renderToStaticMarkup(<RestartReviewView review={attempted()} current={restartStatus()} busy={false} {...actions}/>);expect(pending).toContain('The old process is finishing what it was doing.');expect(pending).toContain('>Retry<');expect(pending).not.toContain('>Cancel<');
});
it('hides endpoint URLs and credentials from RPC metadata and errors',()=>{
 const privateUrl='https://private-user:private-password@example.test/rpc-secret';expect(safeWatchdogText(`Failed ${privateUrl}`)).toBe('Failed [endpoint hidden]');
 const r=makeRestartReview({...restartStatus(),rpc_settings:{status:'restart_required',affected_chains:['base',privateUrl],current_revision:digest('b')}},restartIdentity);expect(r.affectedChains).toEqual(['base']);expect(JSON.stringify(r)).not.toContain('private-password');
});
it('keeps signed policy separate and performs no restart or prepare on initial render',()=>{
 const request=vi.fn();vi.stubGlobal('fetch',request);const html=renderToStaticMarkup(<WatchdogPanel identity={restartIdentity} signedPolicy={<p>Existing signed mandate component</p>}/>);expect(html).toContain('Your loss limits');expect(html).toContain('Existing signed mandate component');expect(html).toContain('Reading protection status');expect(html).not.toContain('New process and monitoring verified');expect(request).not.toHaveBeenCalled();
});

it('permits reviewed recovery only while the exact process remains positively stopped',()=>{
 const stopped=restartStatus();stopped.process='stopped';stopped.healthy=false;stopped.restart={available:false,reason:'Configuration changed after stop',review:null};
 expect(recoveryStillMatches(stopped,structuredClone(stopped),restartIdentity)).toBe(true);
 for(const change of [(s:ControlledWatchdogSettings)=>s.process='unknown',(s:ControlledWatchdogSettings)=>s.process='live',(s:ControlledWatchdogSettings)=>s.restart!.available=true,(s:ControlledWatchdogSettings)=>s.desired_revision=digest('f'),(s:ControlledWatchdogSettings)=>s.rpc_settings!.current_revision=digest('f'),(s:ControlledWatchdogSettings)=>s.scope.guardian=addr('8'),(s:ControlledWatchdogSettings)=>s.covered_safes.pop()]){const fresh=structuredClone(stopped);change(fresh);expect(recoveryStillMatches(fresh,stopped,restartIdentity)).toBe(false);}
});
it('renders stopped recovery as a separate explicit review action',()=>{
 const stopped=restartStatus();stopped.process='stopped';stopped.healthy=false;stopped.restart={available:false,reason:'Current settings need preparation',review:null};const onRecovery=vi.fn();
 const html=renderToStaticMarkup(<RestartReviewView review={attempted()} current={stopped} busy={false} onRestart={vi.fn()} onRefresh={vi.fn()} onClose={vi.fn()} onRecovery={onRecovery}/>);
 expect(html).toContain('Turn on protection instead');expect(html).not.toContain('New process and monitoring verified');expect(onRecovery).not.toHaveBeenCalled();
});

describe('a watchdog that runs but completes no check (stuck)',()=>{
 const WHY='Protection hasn’t completed a check of source on Ethereum for more than 10 minutes.';
 const stuck=():ControlledWatchdogSettings=>{const s=restartStatus();return {...s,healthy:false,cycle:{...s.cycle!,healthy:false,error:'x'},rpc_settings:{...s.rpc_settings!,status:'matches',affected_chains:[]},stuck:WHY,after_restart:{starts:'at_login',note:'After a restart, log in.',command:'a command',for_agent:'only for the agent'}};};
 it('says why, offers the restart, and never reads as on',()=>{
  expect(protectionState(stuck(),restartIdentity)).toBe('stuck');expect(protectionLine('stuck',stuck())).toBe(WHY);expect(protectionPrimary('stuck')).toBe('Restart protection');
  expect(protectionState({...stuck(),stuck:null},restartIdentity)).toBe('unverified');expect(protectionState({...stuck(),process:'stopped'},restartIdentity)).toBe('off');
 });
 it('one press opens the review, a second sends restart_watchdog with Orbit’s own arguments; prepare_watchdog is never called',async()=>{
  const {act,create}=await import('react-test-renderer');
  const calls:[string,unknown][]=[];
  vi.stubGlobal('fetch',vi.fn(async(path:string,o?:RequestInit)=>{if(path.startsWith('/api/settings/watchdog?'))return new Response(JSON.stringify(stuck()));calls.push([path,JSON.parse(String(o?.body??'{}'))]);return new Response(JSON.stringify({status:'stop_pending',completion_confirmed:false}));}));
  for(const compact of [false,true]){
   vi.stubGlobal('sessionStorage',{...memoryStorage(),removeItem:()=>{}});calls.length=0;let view!:import('react-test-renderer').ReactTestRenderer;
   await act(async()=>{view=create(<WatchdogPanel identity={restartIdentity} compact={compact}/>);});await act(async()=>{await new Promise(r=>setTimeout(r,20));});
   const press=async(label:string)=>{const b=view.root.findAll(n=>n.type==='button'&&JSON.stringify(n.children)===JSON.stringify([label]));expect(b,label).toHaveLength(1);await act(async()=>{b[0].props.onClick();await new Promise(r=>setTimeout(r,20));});};
   const words=()=>JSON.stringify(view.toJSON());
   expect(calls).toEqual([]);expect(words()).not.toContain('only for the agent');expect(words()).not.toContain('a command');
   expect(words().includes('After a restart, log in.')).toBe(!compact);expect(words().includes('Advanced settings')).toBe(!compact);
   await press('Restart protection');expect(calls).toEqual([]);expect(words()).not.toContain('network settings');
   await press('Restart');expect(calls).toEqual([['/api/console/restart_watchdog',flatArgs(args)]]);
   await act(async()=>view.unmount());
  }
 });
});
it('separates an observed cycle from unverified saved settings without enabling healthy restart',()=>{
 const observed={...restartStatus(),configured:false,scope_configured:false,desired_revision:null,application:'not_configured' as const,healthy:false,cycle_healthy:true};
 expect(watchdogStatus(observed,restartIdentity)).toBe('Healthy cycle observed · Saved settings unverified');
 expect(watchdogHealthy(observed,restartIdentity)).toBe(false);
 expect(watchdogStatus({...observed,cycle_healthy:false},restartIdentity)).toBe('Protection unverified');
 expect(watchdogStatus(observed,{...restartIdentity,expected_chain_id:999})).toBe('Protection unverified');
});

it('X3: one status line and one primary per protection state, with health still the strict verdict',()=>{
 const on=restartStatus();on.rpc_settings={status:'matches',affected_chains:[],current_revision:digest('b')};
 expect(protectionState(on,restartIdentity)).toBe('on');expect(protectionLine('on',on,200_000)).toBe('Protection is on. Last check 2 minutes ago.');expect(protectionPrimary('on')).toBeNull();
 expect(protectionState(restartStatus(),restartIdentity)).toBe('restart');expect(protectionLine('restart',restartStatus())).toBe('Protection is on, but settings changed; restart to apply.');expect(protectionPrimary('restart')).toBe('Restart protection');
 const off={...on,process:'stopped' as const,healthy:false};expect(protectionState(off,restartIdentity)).toBe('off');expect(protectionLine('off',off)).toBe('Protection is off.');expect(protectionPrimary('off')).toBe('Turn on protection');
 const unknown={...on,process:'unknown' as const,healthy:false};expect(protectionState(unknown,restartIdentity)).toBe('unverified');expect(protectionLine('unverified',unknown)).toBe('Protection couldn’t be verified.');expect(protectionPrimary('unverified')).toBe('Check again');
 const observed={...on,configured:false,scope_configured:false,desired_revision:null,application:'not_configured' as const,healthy:false,cycle_healthy:true};expect(protectionState(observed,restartIdentity)).toBe('unverified');
 expect(protectionState(on,{...restartIdentity,expected_chain_id:999})).toBe('unverified');expect(protectionState(null,restartIdentity)).toBe('unverified');
 expect(timeAgo(100,130_000)).toBe('just now');expect(timeAgo(100,7_300_000)).toBe('2 hours ago');
 const html=renderToStaticMarkup(<WatchdogPanel identity={restartIdentity}/>);/* No stray heading. */expect(html).not.toContain('Protection.</h3>');expect(html).not.toContain('class="warn"');expect(html.match(/class="primary"/g)??[]).toHaveLength(0);
});

// A failed refresh keeps the form, but never leaves the last status reading as current; the notice shows even with
// last good values, and the primary action waits for a good read.
it('a failed refresh after a good one no longer reads as verified, shows the notice, and keeps the form',async()=>{
 const {act,create}=await import('react-test-renderer');
 vi.useFakeTimers({shouldAdvanceTime:false});
 try{
  let n=0;
  vi.stubGlobal('sessionStorage',memoryStorage());
  vi.stubGlobal('fetch',vi.fn(async()=>{n++;if(n===1)return new Response(JSON.stringify(restartStatus()),{status:200});throw new Error('network blip');}));
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<WatchdogPanel identity={restartIdentity}/>);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  const before=JSON.stringify(view.toJSON());
  expect(before).toContain('Protection is on');
  await act(async()=>{await vi.advanceTimersByTimeAsync(5000);});
  const after=JSON.stringify(view.toJSON());
  expect(after).not.toContain('Protection is on');
  expect(after).toContain('Protection couldn’t be verified.');
  expect(after).toContain('Something didn’t go through. Check again.');
  // The settings (last good values) stay there to read and edit.
  expect(after).toContain('Advanced settings');
  await act(async()=>{view.unmount();});
 }finally{vi.useRealTimers();}
});

// "Check again" stays the one enabled primary while reads fail, including when the very first read fails,
// and the last status's own action (Restart / Turn on) never shows over a status that can't be verified.
it('S1: a failing first read still offers an enabled Check again that reads again',async()=>{
 const {act,create}=await import('react-test-renderer');
 vi.useFakeTimers({shouldAdvanceTime:false});
 try{
  const fetchMock=vi.fn(async()=>{throw new Error('network blip');});
  vi.stubGlobal('sessionStorage',memoryStorage());vi.stubGlobal('fetch',fetchMock);
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<WatchdogPanel identity={restartIdentity}/>);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  const primary=view.root.findAll(n=>n.type==='button'&&n.props.className==='primary');
  expect(primary.map(b=>b.children.join(''))).toEqual(['Check again']);
  expect(primary[0].props.disabled).toBe(false);
  const before=fetchMock.mock.calls.length;
  await act(async()=>{primary[0].props.onClick();});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  expect(fetchMock.mock.calls.length).toBeGreaterThan(before);
  await act(async()=>{view.unmount();});
 }finally{vi.useRealTimers();}
});

it('S1/S2: after a good read then a failed one, Check again is the primary and Edit/Apply wait with a reason',async()=>{
 const {act,create}=await import('react-test-renderer');
 const {WAITING_FOR_FRESH_STATUS}=await import('./WatchdogPanel');
 vi.useFakeTimers({shouldAdvanceTime:false});
 try{
  let fail=false;
  vi.stubGlobal('sessionStorage',memoryStorage());
  vi.stubGlobal('fetch',vi.fn(async()=>{if(fail)throw new Error('network blip');return new Response(JSON.stringify(restartStatus()),{status:200});}));
  let view!:ReturnType<typeof create>;
  await act(async()=>{view=create(<WatchdogPanel identity={restartIdentity}/>);});
  await act(async()=>{await vi.advanceTimersByTimeAsync(0);});
  const edit=view.root.findAll(n=>n.type==='button'&&n.children.join('')==='Edit');
  if(edit.length)await act(async()=>{edit[0].props.onClick();});
  fail=true;
  await act(async()=>{await vi.advanceTimersByTimeAsync(5000);});
  const primary=view.root.findAll(n=>n.type==='button'&&n.props.className==='primary'&&n.props.type!=='submit');
  expect(primary.map(b=>b.children.join(''))).toEqual(['Check again']);
  expect(primary[0].props.disabled).toBe(false);
  const text=JSON.stringify(view.toJSON());
  expect(text).toContain(WAITING_FOR_FRESH_STATUS);
  const waiting=view.root.findAll(n=>n.type==='button'&&['Apply settings','Edit'].includes(n.children.join('')));
  expect(waiting.length).toBeGreaterThan(0);
  for(const b of waiting)expect(b.props.disabled).toBe(true);
  await act(async()=>{view.unmount();});
 }finally{vi.useRealTimers();}
});
