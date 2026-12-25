import {Address} from '../wizard/Address';
import {ProtectionTopUp,type TopUpPlan} from './ProtectionTopUp';
import {chainName} from './ChainIcon';
import {useEffect,useRef,useState,type ReactNode} from 'react';
import {Trouble} from '../wizard/Trouble';
import {applyWatchdogSettings,consoleCall,getWatchdogSettings,type WatchdogIdentity,type WatchdogLocalSettings,type WatchdogSettings} from '../api';
import {ScopedOperation} from './scopedOperation';

export interface WatchdogRestartArgs {identity:WatchdogIdentity;expected_revision:string;expected_rpc_revision:string;expected_instance_id:string}
interface RuntimeScope {chain_id:number;safe:string;module:string;guardian:string}
export type ControlledWatchdogSettings=Omit<WatchdogSettings,'cycle'>&{
 cycle:(NonNullable<WatchdogSettings['cycle']>&{scopes?:RuntimeScope[]})|null;
 rpc_settings?:{status:'matches'|'restart_required'|'unavailable';affected_chains:string[];current_revision:string|null};
 // `call_args` is the same review in the flat form an agent passes; the page keeps the nested
 // `review` (it checks and stores the identity) and sends restartCallArgs(review), which equals it.
 restart?:{available:boolean;reason:string|null;review:WatchdogRestartArgs|null;call_args?:Record<string,unknown>|null;resuming?:boolean;/** How the last restart stands. Orbit finishes it by itself. */ progress?:RestartProgress|null};
 /** A person turned protection off on this computer, and nothing runs. */ turned_off?:boolean;
};
export interface RestartProgress {state:'waiting'|'starting'|'done'|'not_finished'|'turned_off'|/** Orbit can't read its record and starts nothing. */'unknown';/** The process that was to be restarted. */ instance_id?:string;/** Only while `waiting`. Absent there: the old process agreed to stop but is still there after the time was up. */ until?:number;why?:'still_running'|'earlier_settings'|'needs_gas'|'off';ended_at?:number;/** For the agent. */ words?:string}
export interface RestartReview {
 version:1;args:WatchdogRestartArgs;scope:RuntimeScope;coverage:WatchdogSettings['covered_safes'];settings:WatchdogLocalSettings;
 scopes:RuntimeScope[];oldProcess:{pid:number;start:string};oldCycleUnix:number;affectedChains:string[];
 /** Restarted because checks stopped completing, not for new settings. */ stuck?:boolean;
 attempted:boolean;phase:'review'|'unknown'|'stop_pending'|'checking'|'verified'|/** Orbit answered no. */'refused'|/** Orbit answered no: a person was turning protection off. */'turning_off'|/** Orbit only saved the settings; it doesn't run protection itself here. */'saved';
 target?:{pid:number;start?:string;digest?:string};
 /** With `saved`: new settings were saved, and not only that someone has to restart it there. */ settingsSaved?:boolean;
}
type RestartResult={code?:string;config_refreshed?:boolean;owner_words?:string;protection_plan?:TopUpPlan|null;status?:string;completion_confirmed?:boolean;identity?:WatchdogIdentity;pid?:number;scope?:RuntimeScope;cycle?:{pid:number;process_start:string|null;config_digest:string}};
const sameIdentity=(a:WatchdogIdentity,b:WatchdogIdentity)=>a.safe===b.safe&&a.expected_chain_id===b.expected_chain_id&&a.expected_safe.toLowerCase()===b.expected_safe.toLowerCase();
const sameRuntime=(a:RuntimeScope,b:RuntimeScope)=>a.chain_id===b.chain_id&&a.safe.toLowerCase()===b.safe.toLowerCase()&&a.module.toLowerCase()===b.module.toLowerCase()&&a.guardian.toLowerCase()===b.guardian.toLowerCase();
const coveredKey=(rows:WatchdogSettings['covered_safes'])=>JSON.stringify(rows.map(r=>[r.name,r.chain,r.safe.toLowerCase(),r.module.toLowerCase()]).sort());
const runtimeKey=(rows:RuntimeScope[])=>JSON.stringify(rows.map(r=>[r.chain_id,r.safe.toLowerCase(),r.module.toLowerCase(),r.guardian.toLowerCase()]).sort());
const settingsKey=(s:WatchdogLocalSettings|null)=>s?JSON.stringify([s.poll_interval_s,s.bleed_threshold,s.window_cooldown_multiple,s.max_bleeding_actions,s.max_window_loss]):'';
const opaqueDigest=(s:unknown):s is string=>typeof s==='string'&&/^(0x)?[0-9a-f]{64}$/i.test(s);
const safeChain=(s:string)=>/^[a-z][a-z0-9_-]{0,63}$/.test(s);
export const safeWatchdogText=(s:string)=>s.replace(/https?:\/\/[^\s"'<>]+/gi,'[endpoint hidden]');
export function matchesWatchdogScope(value:WatchdogSettings,identity:WatchdogIdentity):boolean {
 return sameIdentity(value.identity,identity)&&value.scope.chain_id===identity.expected_chain_id&&value.scope.safe.toLowerCase()===identity.expected_safe.toLowerCase();
}
export function sameRestartArgs(a:WatchdogRestartArgs,b:WatchdogRestartArgs):boolean {return sameIdentity(a.identity,b.identity)&&a.expected_revision===b.expected_revision&&a.expected_rpc_revision===b.expected_rpc_revision&&a.expected_instance_id===b.expected_instance_id;}
/** restart_watchdog in the one identity shape. The review keeps its
 * nested identity (the page checks and stores it); only the call is flat. */
export function restartCallArgs(args:WatchdogRestartArgs){return {...args.identity,expected_revision:args.expected_revision,expected_rpc_revision:args.expected_rpc_revision,expected_instance_id:args.expected_instance_id};}
export function validRestartArgs(args:WatchdogRestartArgs,identity:WatchdogIdentity):boolean {return sameIdentity(args.identity,identity)&&opaqueDigest(args.expected_revision)&&opaqueDigest(args.expected_rpc_revision)&&/^[0-9a-f]{32}$/i.test(args.expected_instance_id);}
export function watchdogHealthy(value:ControlledWatchdogSettings|null,identity:WatchdogIdentity):boolean {
 if(!value||!matchesWatchdogScope(value,identity)||!value.configured||!value.scope_configured||!value.healthy||value.process!=='live'||value.application!=='applied'||!value.desired_revision||value.desired_revision!==value.applied_revision)return false;
 const c=value.cycle;
 return !!c&&c.healthy&&!c.error&&!!c.process_start&&c.pid>0&&c.config_digest===value.desired_revision&&!!c.scopes?.some(s=>sameRuntime(s,value.scope));
}
export function watchdogStatus(value:ControlledWatchdogSettings|null,identity:WatchdogIdentity):string {
 if(watchdogHealthy(value,identity))return 'Healthy cycle verified';
 if(value&&matchesWatchdogScope(value,identity)&&value.cycle_healthy&&value.process==='live')return 'Healthy cycle observed · Saved settings unverified';
 return value?.process==='stopped'?'Process stopped · Protection unverified':'Protection unverified';
}
export type ProtectionState='on'|'restart'|'stuck'|'off'|'unverified';
/** Plain relative time for the last check. */
export function timeAgo(unix:number,nowMs=Date.now()):string {
 const s=Math.max(0,Math.round(nowMs/1000-unix));
 if(s<60)return 'just now';const m=Math.round(s/60);if(m<60)return `${m} minute${m===1?'':'s'} ago`;const h=Math.round(m/60);if(h<48)return `${h} hour${h===1?'':'s'} ago`;return new Date(unix*1000).toLocaleDateString();
}
/** X3: on / on-but-restart / off / unverified. Health stays the strict watchdogHealthy() verdict; nothing is inferred from a file. */
export function protectionState(value:ControlledWatchdogSettings|null,identity:WatchdogIdentity):ProtectionState {
 if(!value||!matchesWatchdogScope(value,identity))return 'unverified';
 if(value.process==='live'&&value.stuck&&!value.restart?.resuming)return 'stuck';
 if(value.process==='live'&&(value.rpc_settings?.status==='restart_required'||!!value.restart?.resuming||(value.configured&&value.application!=='applied')))return 'restart';
 if(watchdogHealthy(value,identity))return 'on';
 if(value.process==='stopped')return 'off';
 return 'unverified';
}
export function protectionLine(state:ProtectionState,value:ControlledWatchdogSettings|null,nowMs=Date.now()):string {
 switch(state){
  case 'on':return `Protection is on. Last check ${value?.cycle?timeAgo(value.cycle.observed_unix,nowMs):'unavailable'}.`;
  case 'restart':return 'Protection is on, but settings changed; restart to apply.';
  case 'stuck':return value?.stuck??'Protection couldn’t be verified.';
  case 'off':return 'Protection is off.';
  default:return 'Protection couldn’t be verified.';
 }
}
/** The reason shown next to protection actions that wait for a fresh status. */
export const WAITING_FOR_FRESH_STATUS='Waiting for a fresh protection status.';
export function protectionPrimary(state:ProtectionState):string|null {
 return state==='restart'||state==='stuck'?'Restart protection':state==='off'?'Turn on protection':state==='unverified'?'Check again':null;
}
export function makeRestartReview(value:ControlledWatchdogSettings,identity:WatchdogIdentity):RestartReview {
 const args=value.restart?.review,c=value.cycle,rpc=value.rpc_settings;
 if(!matchesWatchdogScope(value,identity)||!value.restart?.available||!args||!validRestartArgs(args,identity)||!rpc||rpc.status==='unavailable'||rpc.current_revision!==args.expected_rpc_revision||!value.settings||!c?.process_start||!c.scopes?.some(s=>sameRuntime(s,value.scope))||!value.covered_safes.some(s=>s.name===identity.safe&&s.safe.toLowerCase()===identity.expected_safe.toLowerCase()&&s.module.toLowerCase()===value.scope.module.toLowerCase()))throw new Error('The exact restart review is unavailable. Refresh current process and scope evidence.');
 if(!value.restart.resuming&&value.desired_revision!==args.expected_revision)throw new Error('Saved settings changed. Refresh before reviewing restart.');
 return structuredClone({version:1,args,scope:value.scope,coverage:value.covered_safes,settings:value.settings,scopes:c.scopes,oldProcess:{pid:c.pid,start:c.process_start},oldCycleUnix:c.observed_unix,affectedChains:rpc.affected_chains.filter(safeChain),...(value.stuck?{stuck:true}:{}),attempted:!!value.restart.resuming,phase:value.restart.resuming?'unknown':'review'});
}
export function restartVerified(value:ControlledWatchdogSettings|null,review:RestartReview):boolean {
 if(!review.attempted||!watchdogHealthy(value,review.args.identity)||!value||!sameRuntime(value.scope,review.scope)||coveredKey(value.covered_safes)!==coveredKey(review.coverage)||settingsKey(value.settings)!==settingsKey(review.settings)||runtimeKey(value.cycle!.scopes!)!==runtimeKey(review.scopes)||value.rpc_settings?.status!=='matches'||value.rpc_settings.current_revision!==review.args.expected_rpc_revision)return false;
 const c=value.cycle!;
 if(c.pid===review.oldProcess.pid&&c.process_start===review.oldProcess.start||c.observed_unix<review.oldCycleUnix)return false;
 return !review.target||(c.pid===review.target.pid&&(!review.target.start||c.process_start===review.target.start)&&(!review.target.digest||c.config_digest===review.target.digest));
}
export const restartStorageKey=(identity:WatchdogIdentity)=>`orbit:watchdog-restart:${encodeURIComponent(identity.safe)}:${identity.expected_chain_id}:${identity.expected_safe.toLowerCase()}`;
export function readRestartReview(storage:Pick<Storage,'getItem'>,identity:WatchdogIdentity):RestartReview|null {
 const raw=storage.getItem(restartStorageKey(identity));if(!raw)return null;
 try{const r=JSON.parse(raw) as RestartReview;if(r.version!==1||!r.attempted||!validRestartArgs(r.args,identity)||r.scope.safe.toLowerCase()!==identity.expected_safe.toLowerCase()||r.scope.chain_id!==identity.expected_chain_id||!Array.isArray(r.coverage)||!r.coverage.length||!Array.isArray(r.scopes)||!r.scopes.some(s=>sameRuntime(s,r.scope))||!r.settings||!r.oldProcess.start||!Number.isInteger(r.oldProcess.pid)||r.oldProcess.pid<=0||!Number.isFinite(r.oldCycleUnix)||!['unknown','stop_pending','checking','refused','turning_off','saved'].includes(r.phase)||!Array.isArray(r.affectedChains))throw new Error('invalid');return r;}catch{throw new Error('The saved restart reference could not be verified. Refresh status before choosing recovery.');}
}
export function persistRestartReview(storage:Pick<Storage,'setItem'>,review:RestartReview):void {
 // Only reviewed identities, hashes, public scopes and local numeric settings; no endpoints or key material.
 storage.setItem(restartStorageKey(review.args.identity),JSON.stringify(review));
}
/** Orbit itself refused. Anything else (no answer, half of one, a server that fell over) leaves open what it did. */
const answeredNo=(e:unknown)=>{const n=(e as {status?:unknown}|null)?.status;return typeof n==='number'&&n>=400&&n<500;};
async function readWatchdog(identity:WatchdogIdentity):Promise<ControlledWatchdogSettings> {const value=await getWatchdogSettings(identity) as ControlledWatchdogSettings;if(!matchesWatchdogScope(value,identity))throw new Error('Watchdog scope changed. Refresh the selected wallet.');return value;}
export function requireRestartPreflight(value:ControlledWatchdogSettings,review:RestartReview):void {
 if(!matchesWatchdogScope(value,review.args.identity)||!sameRuntime(value.scope,review.scope)||coveredKey(value.covered_safes)!==coveredKey(review.coverage)||settingsKey(value.settings)!==settingsKey(review.settings)||value.rpc_settings?.current_revision!==review.args.expected_rpc_revision||value.rpc_settings.status==='unavailable')throw new Error('Scope, monitoring settings or network connection settings changed. Review the current state before continuing.');
 if(!review.attempted&&(!value.restart?.available||!value.restart.review||!sameRestartArgs(value.restart.review,review.args)))throw new Error('The process or saved revision changed since review. Open a new restart review.');
 // After dispatch keep the original args even if the replacement now exposes a new instance.
}
/** Where a restart stands, only by what Orbit reports now: never "restarting" once nothing will come any more. */
export type RestartStand='verified'|'waiting'|'starting'|'first_check'|'saved'|'still_running'|'earlier_settings'|'needs_gas'|'off'|/** Nothing runs, and Orbit doesn't say that the restart is why. */'stopped'|'turned_off'|'turning_off'|'running'|'unanswered'|'unknown';
/** A record Orbit can't read doesn't say whose it is, so it counts for any. */
const ofThisRestart=(p:RestartProgress|null|undefined,review:RestartReview|null):RestartProgress|null=>p&&(!review||p.state==='unknown'||p.instance_id===review.args.expected_instance_id)?p:null;
export function restartStand(review:RestartReview|null,value:ControlledWatchdogSettings|null):RestartStand|null {
 if(review&&!review.attempted)return null;
 if(!value)return review?'unknown':null;
 if(review&&restartVerified(value,review))return 'verified';
 const p=ofThisRestart(value.restart?.progress,review),stopped=value.process==='stopped',live=value.process==='live',healthy=watchdogHealthy(value,value.identity);
 if(value.turned_off===true&&!live)return review?'turned_off':null;
 if((p?.state==='starting'||p?.state==='waiting')&&stopped)return 'starting';
 if(p?.state==='waiting')return live?'waiting':'unknown';
 if(p?.state==='starting'&&!healthy)return live?'first_check':'starting';
 // No restart was asked for here: how an earlier one ended is the status line's matter.
 if(!review)return null;
 if(p?.state==='unknown'&&!healthy)return 'unknown';
 if(stopped)return p?.state!=='not_finished'?'stopped':p.why==='needs_gas'?'needs_gas':'off';
 if(!live)return 'unknown';
 const old=value.cycle?.pid===review.oldProcess.pid&&value.cycle.process_start===review.oldProcess.start;
 if(p?.why==='earlier_settings')return 'earlier_settings';
 if(!old)return !healthy?'first_check':p?.state==='done'?'verified':'running';
 if(p?.why==='still_running')return 'still_running';
 if(review.phase==='saved')return healthy?'running':'saved';
 // An open stop request can still end the old process, so a refusal alone counts only when Orbit knows of no request.
 if(review.phase==='turning_off'&&!p)return 'turning_off';
 if(review.phase==='refused'&&!p)return 'still_running';
 return p?.state!=='unknown'&&review.phase==='stop_pending'?'waiting':'unanswered';
}
/** Nothing else about protection is offered while one of these stands. */
const openStand=(s:RestartStand|null)=>s==='waiting'||s==='starting'||s==='first_check'||s==='unanswered'||s==='unknown';
export const CANT_TELL='Orbit can’t tell right now whether protection is on.';
/** What the card says; `stuck`: the process that runs completes no check. */
export function restartWords(stand:Exclude<RestartStand,'verified'>,stuck:boolean,settingsSaved=true):{title:string;line?:string} {
 switch(stand){
  case 'waiting':return {title:'Restarting protection…',line:stuck?'Protection isn’t checking your wallet yet. The new process starts as soon as the earlier one has stopped.':'The earlier protection process is finishing its current check. The new one starts after that.'};
  case 'starting':return {title:'Starting protection again…',line:'It counts as on once its first check is done.'};
  case 'first_check':return {title:'Restarting protection…',line:'Waiting for the new process to report its first check.'};
  case 'saved':return {title:'Protection still has to be restarted.',line:settingsSaved?'Your new settings are saved. They apply after protection is restarted on the computer where Orbit runs.':'Restart it on the computer where Orbit runs.'};
  case 'still_running':return {title:'Protection wasn’t restarted.',line:stuck?'It still isn’t checking your wallet.':'It’s still running with its earlier settings, so the new ones aren’t in force.'};
  case 'earlier_settings':return {title:'The new settings aren’t in force.',line:stuck?'Protection was started again with its earlier settings, but it isn’t checking your wallet.':'Protection is running again with its earlier settings.'};
  case 'needs_gas':return {title:'Protection is off.',line:'Its wallet needs network fees before it can start.'};
  case 'off':return {title:'Protection is off.',line:'The restart didn’t finish.'};
  case 'stopped':return {title:'Protection is off.'};
  case 'turned_off':return {title:'Protection is turned off.',line:'It was turned off on the computer where Orbit runs.'};
  // In the past: whether it ended is for the next read to say.
  case 'turning_off':return {title:'Protection wasn’t restarted.',line:'Someone was turning it off on the computer where Orbit runs.'};
  case 'running':return {title:'Protection is running.'};
  case 'unanswered':return {title:'Protection may not have restarted.',line:'We couldn’t tell whether the restart went through.'};
  default:return {title:'Restarting protection…',line:CANT_TELL};
 }
}
export async function sendReviewedRestart(review:RestartReview,beforeSend:(attempt:RestartReview)=>void,valid=()=>true):Promise<{review:RestartReview;current?:ControlledWatchdogSettings;needsGas?:{words:string;plan:TopUpPlan|null}}> {
 const fresh=await readWatchdog(review.args.identity);if(!valid())throw new Error('The selected wallet changed.');
 if(restartVerified(fresh,review))return {review:{...review,phase:'verified'},current:fresh};
 requireRestartPreflight(fresh,review);
 const attempted:RestartReview={...review,attempted:true,phase:'unknown'};beforeSend(attempted);if(!valid())throw new Error('The selected wallet changed.');
 let result:RestartResult;
 try{result=await consoleCall<RestartResult>('restart_watchdog',restartCallArgs(review.args));}
 catch(e){if(!answeredNo(e)||!valid())throw e;const code=(e as {body?:{data?:{code?:unknown}}}).body?.data?.code;return {review:{...attempted,phase:code==='turning_off'?'turning_off':'refused'}};}
 if(!valid())throw new Error('The selected wallet changed.');
 if(result.identity&&!sameIdentity(result.identity,review.args.identity)||result.scope&&!sameRuntime(result.scope,review.scope))throw new Error('The restart response belongs to another scope. Keep the original reference and check status.');
 if(result.status==='stop_pending'){
  if(result.completion_confirmed!==false)throw new Error('The pending restart response is inconsistent. Check status before continuing.');
  return {review:{...attempted,phase:'stop_pending'}};
 }
 if(result.code==='supervised')return {review:{...attempted,phase:'saved',settingsSaved:result.config_refreshed===true}};
 if(result.status==='needs_gas'&&typeof result.owner_words==='string')return {review:{...attempted,phase:'checking'},needsGas:{words:result.owner_words,plan:result.protection_plan??null}};
 const c=result.cycle;
 const target=c&&Number.isInteger(c.pid)&&c.pid>0&&c.process_start&&opaqueDigest(c.config_digest)?{pid:c.pid,start:c.process_start,digest:c.config_digest}:Number.isInteger(result.pid)&&result.pid!>0?{pid:result.pid!}:review.target;
 return {review:{...attempted,phase:'checking',...(target?{target}:{})}};
}
export function recoveryStillMatches(fresh:ControlledWatchdogSettings,reviewed:ControlledWatchdogSettings,identity:WatchdogIdentity):boolean {
 return matchesWatchdogScope(fresh,identity)&&fresh.process==='stopped'&&fresh.restart?.available===false&&sameRuntime(fresh.scope,reviewed.scope)&&fresh.desired_revision===reviewed.desired_revision&&fresh.rpc_settings?.current_revision===reviewed.rpc_settings?.current_revision&&coveredKey(fresh.covered_safes)===coveredKey(reviewed.covered_safes)&&settingsKey(fresh.settings)===settingsKey(reviewed.settings);
}
export function RestartReviewView({review,current,busy,pollFailed=false,onRestart,onRefresh,onClose,onAgain,onTurnOn}:{review:RestartReview;current:ControlledWatchdogSettings|null;busy:boolean;/** The last read failed: what was read before no longer counts. */pollFailed?:boolean;onRestart:()=>void;onRefresh:()=>void;onClose:()=>void;/** A new review of a process that wasn't restarted. */onAgain?:()=>void;onTurnOn?:()=>void}) {
 const stand=review.phase==='verified'?'verified':restartStand(review,pollFailed?null:current),verified=stand==='verified',stuck=!!(current?.stuck??review.stuck);
 const words=stand&&!verified?restartWords(stand,stuck,review.settingsSaved!==false):null;
 const again=(stand==='still_running'||stand==='earlier_settings')&&!!current?.restart?.available&&!!onAgain;
 const turnOn=(stand==='off'||stand==='stopped'||stand==='needs_gas'||stand==='turned_off')&&!!onTurnOn;
 return <section className="card" data-restart-review data-restart-stand={stand??'review'}>
  <h4>{verified?'Protection restarted.':words?words.title:'Restart protection?'}</h4>
  {words?words.line&&<p role="status">{words.line}</p>
   :<p>{review.stuck?(verified?'Protection is checking all covered wallets again.':'Restarting starts the checks again for all covered wallets. Your history is kept.'):verified?'The new settings are in force for all covered wallets.':'Restarting applies the new network settings to all covered wallets. Your history is kept.'}</p>}
  <div className="actions">{!stand&&<button className="primary" disabled={busy} onClick={onRestart}>Restart</button>}
   {stand==='unanswered'&&<button className="primary" disabled={busy} onClick={onRestart}>Retry</button>}
   {again&&<button className="primary" disabled={busy} onClick={onAgain}>Restart protection</button>}
   {turnOn&&<button className="primary" disabled={busy} onClick={onTurnOn}>Turn on protection</button>}
   {(!stand||verified||stand==='running'||stand==='turning_off'||stand==='saved'||stand==='still_running'||stand==='earlier_settings')&&<button disabled={busy} onClick={onClose}>{stand?'Close':'Cancel'}</button>}
   {(stand==='unanswered'||stand==='unknown'||stand==='waiting'||stand==='starting'||stand==='first_check')&&<button disabled={busy&&!pollFailed} onClick={onRefresh}>Check again</button>}</div>
  <section aria-label="Affected wallets">
   <ul>{review.coverage.map(s=><li key={`${s.name}:${s.chain}:${s.safe}`}><strong>{s.name}</strong> · {chainName(s.chain)}<Address value={s.safe} label="Wallet" chain={s.chain}/></li>)}</ul>
   {(!stand||verified)&&(!review.stuck||review.affectedChains.length>0)&&<p>Network settings that change: {review.affectedChains.length?review.affectedChains.filter(safeChain).map(chainName).join(', '):'none'}.</p>}
  </section>
 </section>;
}
/** `compact`: only what gets protection running again, for a card that already says what is wrong. */
export function WatchdogPanel({identity,signedPolicy,compact=false,onOn}:{identity:WatchdogIdentity;signedPolicy?:ReactNode;compact?:boolean;onOn?:()=>void}) {
 return <WatchdogSession key={`${identity.safe}:${identity.expected_chain_id}:${identity.expected_safe.toLowerCase()}`} identity={identity} signedPolicy={signedPolicy} compact={compact} onOn={onOn}/>;
}
function WatchdogSession({identity,signedPolicy,compact,onOn}:{identity:WatchdogIdentity;signedPolicy?:ReactNode;compact:boolean;onOn?:()=>void}) {
 // M8 (16 Nov review): a failed background read keeps the last good status (and the form being edited); a good read clears it.
 const [pollFailed,setPollFailed]=useState(false);
 const [status,setStatus]=useState<ControlledWatchdogSettings|null>(null),[draft,setDraft]=useState<WatchdogLocalSettings|null>(null),[error,setError]=useState<string|null>(null),[busy,setBusy]=useState(false),[refresh,setRefresh]=useState(0),[restart,setRestart]=useState<RestartReview|null>(null),[storageBlocked,setStorageBlocked]=useState(false),[recovery,setRecovery]=useState<ControlledWatchdogSettings|null>(null);
 const operation=useRef(new ScopedOperation()).current;operation.select(restartStorageKey(identity));
 const alive=useRef(true),readSequence=useRef(0),restartRef=useRef<RestartReview|null>(null);
 useEffect(()=>{alive.current=true;return()=>{alive.current=false;readSequence.current++;operation.invalidate();};},[operation]);
 const remember=(value:RestartReview|null,persist=false)=>{
  if(persist&&value)persistRestartReview(sessionStorage,value);
  restartRef.current=value;setRestart(value);
 };
 const adopt=(value:ControlledWatchdogSettings)=>{
  setStatus(value);const saved=restartRef.current;
  if(saved&&restartVerified(value,saved)){sessionStorage.removeItem(restartStorageKey(identity));remember({...saved,phase:'verified'});}
 };
 const refreshStatus=async()=>{const sequence=++readSequence.current;const value=await readWatchdog(identity);if(alive.current&&sequence===readSequence.current)adopt(value);return value;};
 useEffect(()=>{try{remember(readRestartReview(sessionStorage,identity));}catch(e){setStorageBlocked(true);setError((e as Error).message);}},[]);
 useEffect(()=>{let stopped=false,timer:ReturnType<typeof setTimeout>;const tick=async()=>{try{await refreshStatus();if(!stopped&&alive.current)setPollFailed(false);}catch{if(!stopped&&alive.current)setPollFailed(true);}if(!stopped)timer=setTimeout(()=>void tick(),5000);};void tick();return()=>{stopped=true;clearTimeout(timer);readSequence.current++;};},[refresh]);
 const [needsGas,setNeedsGas]=useState<{words:string;plan:TopUpPlan|null;note?:string|null}|null>(null);
 const current=status&&matchesWatchdogScope(status,identity)?status:null,stand=restart?.phase==='verified'?'verified':restartStand(restart,pollFailed?null:current),pending=openStand(stand);
 const run=async(task:(valid:()=>boolean)=>Promise<void>)=>{const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);try{await task(()=>alive.current&&operation.valid(ticket));}catch(e){if(operation.valid(ticket))setError(safeWatchdogText((e as Error).message));}finally{if(operation.finish(ticket))setBusy(false);}};
 const act=(kind:'apply'|'prepare',note:string|null=null)=>run(async valid=>{
  if(!current||pollFailed||pending||storageBlocked)return;
  if(kind==='apply'){
   if(!draft||!current.desired_revision)throw new Error('Settings changed. Refresh before applying.');
   const value=await applyWatchdogSettings(identity,current.desired_revision,draft);if(!valid())return;
   if(!matchesWatchdogScope(value,identity))throw new Error('Watchdog scope changed. Refresh before continuing.');setDraft(null);setStatus(null);
  }else{
   const answer=await consoleCall<{status?:string;owner_words?:string;protection_plan?:TopUpPlan|null}>('prepare_watchdog',identity);if(!valid())return;
   // Final server L2: the guardian needs gas. Orbit's words and its plan's top-up, approved here; nothing was started.
   if(answer?.status==='needs_gas'&&typeof answer.owner_words==='string'){setNeedsGas({words:answer.owner_words,plan:answer.protection_plan??null,note});return;}
   setNeedsGas(null);setStatus(null);
  }
  await refreshStatus();
 });
 /** The remembered restart is over, or the person chose something else. */
 const forget=()=>{sessionStorage.removeItem(restartStorageKey(identity));remember(null);};
 const restartAction=()=>run(async valid=>{
  const original=restartRef.current;if(!original||storageBlocked||pollFailed)return;
  const result=await sendReviewedRestart(original,value=>remember(value,true),valid);if(!valid())return;
  if(result.review.phase==='verified'){sessionStorage.removeItem(restartStorageKey(identity));remember(result.review);if(result.current)adopt(result.current);}
  else if(result.needsGas){forget();setNeedsGas(result.needsGas);await refreshStatus();}
  else{remember(result.review,true);await refreshStatus();}
 });
 /** After a restart that ended with nothing running: the normal way on, by this press, once a fresh read still says so. */
 const turnOn=()=>run(async valid=>{
  const fresh=await refreshStatus();if(!valid()||fresh.process!=='stopped'||openStand(restartStand(restartRef.current,fresh)))return;
  forget();const answer=await consoleCall<{status?:string;owner_words?:string;protection_plan?:TopUpPlan|null}>('prepare_watchdog',identity);if(!valid())return;
  if(answer?.status==='needs_gas'&&typeof answer.owner_words==='string'){setNeedsGas({words:answer.owner_words,plan:answer.protection_plan??null});return;}
  setNeedsGas(null);setStatus(null);await refreshStatus();
 });
 const openRestart=()=>{try{if(!current)return;const review=makeRestartReview(current,identity);sessionStorage.removeItem(restartStorageKey(identity));remember(review);setDraft(null);setError(null);}catch(e){setError((e as Error).message);}};
 const recover=()=>run(async valid=>{
  if(!recovery)return;const fresh=await readWatchdog(identity);if(!valid())return;
  if(!recoveryStillMatches(fresh,recovery,identity))throw new Error('Stopped-process recovery changed. Review the current settings again.');
  // Explicit recovery supersedes an obsolete restart only after a positively stopped read.
  sessionStorage.removeItem(restartStorageKey(identity));remember(null);setStorageBlocked(false);setRecovery(null);
  await consoleCall('prepare_watchdog',identity);if(valid()){setStatus(null);await refreshStatus();}
 });
 // While reads fail (including the very first one) the one primary is "Check again", always enabled; the
 // last status's own action (Restart / Turn on) never shows over a status that can't be verified.
 const state=protectionState(current,identity),primary=!restart&&!recovery&&!storageBlocked&&!openStand(stand)&&(current||error||pollFailed)?protectionPrimary(current&&!pollFailed?state:'unverified'):null;
 const onPrimary=()=>{if(!current||pollFailed){setRefresh(n=>n+1);return;}if(state==='restart'||state==='stuck')openRestart();else void act('prepare');};
 const primaryEnabled=!busy&&(pollFailed||((state!=='restart'&&state!=='stuck'||!!current?.restart?.available)&&!pending));
 const on=state==='on'&&!pollFailed;
 // Protection came on some other way: the top-up that was asked for to turn it on goes, with its button. A
 // payment already made and still open is shown by `EarlierPayment`, from its own read.
 useEffect(()=>{if(on)setNeedsGas(null);},[on]);
 useEffect(()=>{if(on)onOn?.();},[on]); // eslint-disable-line react-hooks/exhaustive-deps
 // The card around a compact panel already says that protection stopped or is stuck.
 const said=compact&&!!current&&!pollFailed&&(state==='stuck'||state==='off');
 // Actions that change protection wait for a fresh status, and say so; no silent dead buttons.
 const waitingNote=pollFailed?<p className="small muted" data-waiting-fresh>{WAITING_FOR_FRESH_STATUS}</p>:null;
 return <section className="network-settings">{/* Final run C4: the card above already names the wallet and its network; no second heading or internal name. */}
  {!compact&&<div className="pr-head"><button disabled={busy} onClick={()=>setRefresh(n=>n+1)}>Refresh</button></div>}{/* M8 (security review): a failed refresh never leaves the last status reading as current; the form stays editable. */}
  {!said&&!(stand&&stand!=='verified')&&<p role="status">{current&&!pollFailed?protectionLine(state,current):error||pollFailed?protectionLine('unverified',null):'Reading protection status…'}</p>}
  {!compact&&current&&!pollFailed&&current.process==='live'&&current.after_restart?.note&&<p className="small muted" data-after-restart>{current.after_restart.note}</p>}
  {(error||pollFailed)&&<Trouble sentence="Something didn’t go through. Check again."/>}
  {needsGas?<ProtectionTopUp key={needsGas.plan?.revision??'none'} identity={identity} words={needsGas.words} plan={needsGas.plan} note={needsGas.note} onDone={()=>{setNeedsGas(null);setStatus(null);setRefresh(n=>n+1);}} onCheck={()=>void act('prepare')} onPlanChanged={words=>{setNeedsGas(null);void act('prepare',words);}}/>
   :primary&&<div className="actions"><button className={compact?'wz-primary':'primary'} disabled={!primaryEnabled} onClick={onPrimary}>{busy?'Checking…':primary}</button></div>}
  {current&&<>
   {(state==='restart'||state==='stuck')&&!current.restart?.available&&current.restart?.reason&&<p className="small muted">{safeWatchdogText(current.restart.reason)}</p>}
   {/* A restart begun elsewhere, say by the agent: what Orbit is doing, and nothing to press. */}
   {!restart&&stand&&stand!=='verified'&&<div data-restart-elsewhere="" role="status"><p>{restartWords(stand,!!current.stuck).title}</p><p className="small">{restartWords(stand,!!current.stuck).line}</p></div>}
   {restart&&waitingNote}{restart&&<RestartReviewView review={restart} current={current} pollFailed={pollFailed} busy={busy||storageBlocked||pollFailed} onRestart={()=>void restartAction()} onRefresh={()=>setRefresh(n=>n+1)} onClose={forget} onAgain={openRestart} onTurnOn={()=>void turnOn()}/>}
   {storageBlocked&&current.process==='stopped'&&current.restart?.available===false&&!recovery&&<div className="actions"><button className="primary" disabled={busy} onClick={()=>setRecovery(current)}>Turn on protection</button></div>}
   {recovery&&<section className="card" data-recovery-review><h4>Turn protection back on?</h4><p>The previous process has stopped. Starting again uses the current settings for all covered wallets. Your history is kept.</p><div className="actions"><button className="primary" disabled={busy} onClick={()=>void recover()}>Turn on protection</button><button disabled={busy} onClick={()=>setRecovery(null)}>Cancel</button></div><section aria-label="Affected wallets"><ul>{recovery.covered_safes.map(s=><li key={`${s.name}:${s.chain}`}><strong>{s.name}</strong> · {chainName(s.chain)}<Address value={s.safe} label="Wallet" chain={s.chain}/></li>)}</ul><p>Network settings that change: {recovery.rpc_settings?.affected_chains.filter(safeChain).map(chainName).join(', ')||'none'}. Protection counts as on only after a fresh matching check.</p></section></section>}
   {/* rc.30 (Product): this is the page whose job is telling someone whether
       they are protected, and this card had no control and no consequence —
       only a sentence and the raw text. Both are what the reader needs. */}
   {/* Final run L2: "stays on" only while protection is on; otherwise the status line above says what it is. */}
   {current.cycle?.error&&state==='on'&&!pollFailed&&<Trouble sentence="The last check reported a problem. Protection stays on and keeps checking; this one check didn’t complete." primary={{label:'Check again',onClick:()=>setRefresh(n=>n+1)}}/>}
   {!compact&&<details className="advanced"><summary>Advanced settings</summary><p className="small">Applies to all covered wallets. Signed policy and on-chain controls remain separate.</p>
    {current.settings&&!draft&&<><dl className="readable-details"><div><dt>Polling interval</dt><dd>{current.settings.poll_interval_s} seconds</dd></div><div><dt>Strike threshold</dt><dd>{current.settings.bleed_threshold} of allowed loss</dd></div><div><dt>Detection window</dt><dd>{current.settings.window_cooldown_multiple} × instruction cooldown</dd></div><div><dt>Strikes to trip</dt><dd>{current.settings.max_bleeding_actions}</dd></div><div><dt>Absolute loss limit</dt><dd>{current.settings.max_window_loss??'No limit; the strike trigger stays active'}</dd></div></dl><button disabled={busy||pending||storageBlocked||pollFailed||!current.scope_configured} onClick={()=>{setDraft({...current.settings!});if(!restart?.attempted)remember(null);}}>Edit</button>{waitingNote}</>}
    {draft&&<form onSubmit={e=>{e.preventDefault();void act('apply');}}>
     {([['poll_interval_s','Polling interval (seconds)',1,60,1],['bleed_threshold','Strike threshold',0.0001,1,0.0001],['window_cooldown_multiple','Cooldown multiple',1,4294967295,1],['max_bleeding_actions','Strikes to trip',1,4294967295,1]] as const).map(([field,label,min,max,step])=><label className="field" key={field}><span>{label}</span><input required type="number" min={min} max={max} step={step} disabled={busy} value={draft[field]} onChange={e=>setDraft({...draft,[field]:Number(e.target.value)})}/></label>)}
     <label className="field"><span>Absolute loss limit (optional)</span><input disabled={busy} inputMode="decimal" value={draft.max_window_loss??''} onChange={e=>setDraft({...draft,max_window_loss:e.target.value||null})}/></label><p className="small muted">Uses each wallet’s accounting currency. Your history is kept; protection counts as on only after a fresh matching check.</p>{waitingNote}<div className="actions"><button className="primary" disabled={busy||pending||storageBlocked||pollFailed} type="submit">{busy?'Applying…':'Apply settings'}</button><button disabled={busy} type="button" onClick={()=>setDraft(null)}>Cancel</button></div>
    </form>}{!current.settings&&<p>Turn on protection to prepare its settings.</p>}
   </details>}

  </>}{signedPolicy&&<section><h4>Your loss limits</h4>{signedPolicy}</section>}
 </section>;
}
