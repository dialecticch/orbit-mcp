// The reads behind Home. Each section reads on its own and fails on its own, so one slow or failed read never blanks
// the page. Home's data is one owner summary read (`/api/owner/home`).
import {useCallback,useEffect,useMemo,useState} from 'react';
import {consoleCall,getBillingRead,getHome,getPlanLayout,getRules,getTimeline,retryWhileBusy,type BillingRead,type BillingStatus,type HomeSummary,type OnboardingStatus,type PlanLayout,type RulesRead,type TimelinePage} from '../api';
import {planLine} from './homeModel';
import type {SafeScope} from './ownerNavigation';
import {orbitFinishingChange} from './setupDone';
import type {HistoryRead} from './overviewModel';

export interface Read<T> {value:T|null;failed:boolean;retry:()=>void;/** When the value shown was read (ms). */at?:number|null}
function useRead<T>(load:(()=>Promise<T>)|null,key:string):Read<T> {
 const [value,setValue]=useState<T|null>(null),[failed,setFailed]=useState(false),[tick,setTick]=useState(0),[at,setAt]=useState<number|null>(null);
 useEffect(()=>{
  if(!load)return;
  let alive=true;setFailed(false);
  Promise.resolve().then(load).then(v=>{if(alive){setValue(v);setAt(Date.now());}}).catch(()=>{if(alive)setFailed(true);});
  return()=>{alive=false;};
  // eslint-disable-next-line react-hooks/exhaustive-deps
 },[key,tick]);
 const retry=useCallback(()=>setTick(t=>t+1),[]);
 return {value,failed,retry,at};
}

/** Home's one summary read: the background portfolio snapshot (no fresh
 * chain read), the agent's state, Needs you and the latest activity. Read
 * again every 30 s and after the owner acts. */
export function useHomeSummary(active=true,pollMs=30_000):Read<HomeSummary> {
 const read=useRead(active?getHome:null,'home');
 useEffect(()=>{if(!active)return;const t=setInterval(read.retry,pollMs);return()=>clearInterval(t);},[active,pollMs,read.retry]);
 return read;
}

/** Overview is read again each time the owner comes back to it, so a change removed or applied
 *  on another page never leaves a stale "change waiting" behind. */
export function useRereadOnReturn(page:string,retry:()=>void,home='home'):void {
 useEffect(()=>{if(page===home)retry();},[page,retry,home]);
}

/** The Activity timeline, one page of `days` ending at `before`. */
export function useTimeline(days=7,before?:number):Read<TimelinePage> {
 return useRead(()=>getTimeline(days,before),`timeline:${days}:${before??'now'}`);
}

/** How often the finishing Safe is read again: 15 s, then 30 s, then 60 s, and it stops
 *  after FINISHING_MAX_READS reads (about ten minutes). Nothing is read for a Safe that is not finishing. */
export const FINISHING_POLL_MS=15_000;
export const FINISHING_BACKOFF_MS=[15_000,30_000,60_000] as const;
export const FINISHING_MAX_READS=12;
export function finishingDelay(read:number):number|null {
 return read>=FINISHING_MAX_READS?null:FINISHING_BACKOFF_MS[Math.min(read,FINISHING_BACKOFF_MS.length-1)];
}
export function finishingPollMs(statuses:readonly (OnboardingStatus|null)[]|null):number|null {
 return statuses?.some(orbitFinishingChange)?finishingDelay(0):null;
}
export interface SetupStatuses extends Read<(OnboardingStatus|null)[]> {
 /** Orbit is finishing an executed change on some Safe. */ finishing:boolean;
 /** It has been read for a bounded time and is still not finished: stop asking, offer Check again. */ stalled:boolean;
 checkAgain:()=>void;
}
/** Setup and protection status for each Safe, in the same order as `scopes`. */
export function useSetupStatuses(scopes:SafeScope[]):SetupStatuses {
 const key=scopes.map(s=>`${s.safe}:${s.chainId}`).join('|');
 const read=useRead(scopes.length?()=>Promise.all(scopes.map(s=>consoleCall<OnboardingStatus>('get_onboarding_status',{safe:s.safe}).catch(()=>null))):null,`setup:${key}`);
 const [patch,setPatch]=useState<Record<number,OnboardingStatus|null>>({}),[reads,setReads]=useState(0);
 useEffect(()=>{setPatch({});},[read.value]);
 const value=useMemo(()=>read.value?read.value.map((s,i)=>i in patch?patch[i]:s):null,[read.value,patch]);
 const idx=(value??[]).flatMap((s,i)=>orbitFinishingChange(s)?[i]:[]);
 const idxKey=idx.join(',');
 const finishing=idx.length>0,delay=finishing?finishingDelay(reads):null;
 useEffect(()=>{if(!finishing)setReads(0);},[finishing]);
 useEffect(()=>{
  if(delay===null)return;
  const t=setTimeout(async()=>{
   const next:Record<number,OnboardingStatus|null>={};
   // Only the Safe that is finishing is read, never the others.
   await Promise.all(idx.map(async i=>{next[i]=await consoleCall<OnboardingStatus>('get_onboarding_status',{safe:scopes[i].safe}).catch(()=>value![i]);}));
   setPatch(o=>({...o,...next}));setReads(n=>n+1);
  },delay);
  return()=>clearTimeout(t);
  // eslint-disable-next-line react-hooks/exhaustive-deps
 },[delay,reads,idxKey]);
 const checkAgain=useCallback(()=>{setReads(0);read.retry();},[read.retry]);
 return {value,failed:read.failed,retry:read.retry,finishing,stalled:finishing&&delay===null,checkAgain};
}

/** The Safe whose plan the sidebar shows: the one on Base, where plans are paid. */
export function planScope(scopes:SafeScope[]):SafeScope|undefined {
 return scopes.find(s=>s.chain==='base')??scopes[0];
}

/** The plan line for the sidebar footer and Home ("Pro until 28 Oct"). Viewing saves nothing. */
export function usePlanLine(scopes:SafeScope[]):string|null {
 return planLine(usePlanStatus(scopes).value);
}
/** The paying Safe's billing read behind the plan line; a due plan is also listed in Needs you from it. */
export function usePlanStatus(scopes:SafeScope[]):Read<BillingStatus> {
 const scope=planScope(scopes);
 return useRead(scope?()=>retryWhileBusy(()=>consoleCall<BillingStatus>('get_billing_status',{safe:scope.safe}),3):null,`plan:${scope?.safe??''}`);
}

/** The Rules page's read for one Safe. */
export function useRules(safe:string|null):Read<RulesRead> {
 return useRead(safe?()=>getRules(safe):null,`rules:${safe??''}`);
}

/** The Billing page's read for the paying Safe. */
export function useBillingRead(safe:string|null):Read<BillingRead> {
 return useRead(safe?()=>getBillingRead(safe):null,`billing:${safe??''}`);
}

/** The Rules page's plan layout for one Safe. */
export function usePlanLayout(safe:string|null):Read<PlanLayout> {
 return useRead(safe?()=>getPlanLayout(safe):null,`plan-layout:${safe??''}`);
}

/** Each Safe's value readings over the last 30 hours (`get_history`),
 * for "since yesterday". A Safe whose read fails is null, which hides the line. */
export function useDayHistories(scopes:SafeScope[]):Read<(HistoryRead|null)[]> {
 const key=scopes.map(s=>s.safe).join('|');
 return useRead(scopes.length?()=>{
  const from=String(Math.floor(Date.now()/1000)-30*3_600);
  return Promise.all(scopes.map(s=>consoleCall<HistoryRead>('get_history',{safe:s.safe,from,resolution:'hourly'}).catch(()=>null)));
 }:null,`history:${key}`);
}
