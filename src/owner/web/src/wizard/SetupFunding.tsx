import {LowerFeesStop,lowerFeesOn,useNewPlan} from './lowerFees';
import {ownerWords} from './OwnConnection';
import {chainName} from '../console/ChainIcon';
import {UtilityButton} from "./UtilityButton";
import {useEffect,useRef,useState} from 'react';
import {formatUnits} from 'viem';
import {Trouble} from "./Trouble";
import {consoleCall,refusalData,getReviewedBatchStatus,type OnboardingStatus,type ReviewedBatchIdentity,type ReviewedBatchStatus} from '../api';
import {readSetupStatus} from './useSetupStatus';
import {STEP_MAYBE,lostAnswer,noAnswer} from '../transport';
import {FundingDestination,fundingChainName} from './FundingDestination';
import {FundFromWalletWhenAvailable} from './FundFromWallet';
import {OrbitStopsFirst} from './handBack';
import {Address} from './Address';
import {ScopedOperation} from '../console/scopedOperation';
import type {SafeScope} from '../console/ownerNavigation';
import type {Navigate} from '../console/ownerNavigationHost';
import type {GuardianFundingPlan,LiveSetupContext,SafeFundingRead,ScopedSetupTransport,SetupContext,SetupProtectionTransport} from './setupIntegration';
import {exactExecution} from './setupIntegration';
import {safeHomeUrl} from './safeApp';
import {readSafeFunding,readProtection,guardianPlanMatches,setupReady,protectionReady,initialPrompts,bridgePrompt,type ProtectionRead} from './setupReads';
import {SetupReview} from './SetupReview';
import {RecoveryBackup,backupHoldsSetup,backupAskedAfterSetup} from './RecoveryBackup';
import {FinishingList} from './Working';
import {ProtectionRestartCard,holdAutoStart,useRestartCard} from './ProtectionRestartCard';
import {txExplorerUrl} from './timeline';
import {TopUpWaitWords} from './TopUpWaitWords';
import {checksEnded,earlierTopUpWords,isReplacement,openTransfer,requestOpen,topUpWaitWords,transferWords,NOT_ON_YET_TITLE,SEE_TRANSFER,TOP_UP_WAIT_RECHECK_MS} from './openTransfer';

import {atMostLine} from '../console/ProtectionTopUp';
import {QuietChecking} from './QuietChecking';
import {useSetupDone} from './Stepper';
/** How long a guardian plan read may take before it counts as failed. */
export const PLAN_READ_MS=30_000;
/** How often a plan that can go stale on its own (nothing to send, not sendable, or a request still confirming) is read
 *  again while shown, the same pace as Settings › Protection. */
export const GUARDIAN_PLAN_RECHECK_MS=10_000;
/** A plan past its expiry is never offered for Approve: Orbit refuses it. */
export const guardianPlanExpired=(p:GuardianFundingPlan|null,nowMs=Date.now())=>!!p&&typeof p.expires_at==='number'&&p.expires_at*1000<=nowMs;
/** What the owner approves: the route, what is sent, from where, to where. Only the fee estimate may differ. */
export const sameApprovedFigures=(a:GuardianFundingPlan,b:GuardianFundingPlan)=>a.route===b.route&&a.scope.chainId===b.scope.chainId&&a.scope.safe===b.scope.safe
 &&a.amountBaseUnits===b.amountBaseUnits&&(a.plain?.atMost??null)===(b.plain?.atMost??null)&&a.sourceAddress===b.sourceAddress&&a.guardianAddress===b.guardianAddress&&a.operatorReserveBaseUnits===b.operatorReserveBaseUnits
 &&JSON.stringify(a.conversion??null)===JSON.stringify(b.conversion??null)&&JSON.stringify(a.operatorFunding??null)===JSON.stringify(b.operatorFunding??null);
/**
 * Keeps a shown guardian plan current, the way Settings › Protection does: it is read again at its expiry, and every
 * few seconds while it can go stale on its own (already funded, not sendable, a request confirming). `stale` is true from
 * the expiry until the next plan lands; the view says "Checking" then instead of offering an expired plan.
 */
export function useGuardianPlanFresh({plan,active,read}:{plan:GuardianFundingPlan|null;active:boolean;read:()=>Promise<boolean>}){
 const [stale,setStale]=useState(false),[tick,setTick]=useState(0);
 // A plan that is already past its expiry when it arrives means this device's clock runs ahead of Orbit's.
 // Its expiry can't be judged here then: it is never shown as stale (Orbit itself refuses an expired plan),
 // and it is read again at the regular pace instead of about once a second.
 const skewed=useRef<{plan:GuardianFundingPlan|null;skewed:boolean}>({plan:null,skewed:false});
 if(skewed.current.plan!==plan)skewed.current={plan,skewed:!!plan&&guardianPlanExpired(plan)};
 const clockAhead=skewed.current.skewed;
 useEffect(()=>{setStale(false);},[plan]);
 useEffect(()=>{if(!plan||!active)return;let alive=true;
  const left=clockAhead?Infinity:typeof plan.expires_at==='number'?Math.max(0,plan.expires_at*1000-Date.now()):Infinity;
  // While Orbit waits for an earlier top-up, the page's own rounds read again (TOP_UP_WAIT_RECHECK_MS).
  if(topUpWaitWords(plan))return;
  const short=clockAhead||plan.route==='already_funded'||!plan.available||plan.lastEnable==='pending'||plan.lastEnable==='unknown';
  const wait=Math.max(1_000,Math.min(left,short?GUARDIAN_PLAN_RECHECK_MS:Infinity));
  if(!Number.isFinite(wait))return;
  const t=setTimeout(()=>{if(!alive)return;if(!clockAhead&&guardianPlanExpired(plan))setStale(true);
   // A failed read keeps the last plan (stale if expired) and tries again at the regular pace.
   void read().then(ok=>{if(alive&&!ok)setTimeout(()=>{if(alive)setTick(n=>n+1);},GUARDIAN_PLAN_RECHECK_MS);});},Math.min(wait,2147483647));
  return()=>{alive=false;clearTimeout(t);};
 },[plan,active,tick]); // eslint-disable-line react-hooks/exhaustive-deps
 return active&&!clockAhead&&(stale||guardianPlanExpired(plan));
}
/** How long a round's status read may take; the other reads have their own limits (transport.ts, PLAN_READ_MS). */
export const STATUS_READ_MS=45_000;
/**
 * One round of reads at a time. A round that is still open is never cut: with answers slower than the timers, none would ever
 * count. It ends with its answers or at its reads' limits. The owner's press meanwhile is remembered, and one new round
 * follows it; a timer's turn is just left out. Another wallet, network or transaction starts afresh at once.
 */
function useRounds(){
 const open=useRef<object|null>(null),next=useRef<(()=>void)|null>(null);
 return {
  ask(start:()=>void,byItself=false){if(!open.current)start();else if(!byItself)next.current=start;},
  /** `end`: every read answered or gave up. `drop`: the page no longer wants this round. */
  begin(){
   const mine={};open.current=mine;next.current=null;
   return {
    end(){if(open.current!==mine)return;const start=next.current;open.current=next.current=null;start?.();},
    drop(){if(open.current===mine)open.current=next.current=null;},
   };
  },
 };
}
/** How often the finishing list re-checks while the watchdog starts. */
export const PROTECTION_RECHECK_MS=4_000;
/** How often "Fund your Orbit wallet." checks the balance while it waits, when Orbit hasn't said its own pace. */
export const FUNDS_RECHECK_MS=5_000;
/** One balance check reads every known token's price route, so the wait follows the owner's
 *  own RPC usage setting (Orbit's `rpc_usage.checks_every_s`: low, medium or high), never a pace of the page's own.
 *  "Check now" still checks at once; a hidden tab doesn't check. */
/** A balance observation this page already made for the same wallet is used again while it is younger
 *  than Orbit's own check pace, instead of reading every token's price route on every protection re-check.
 *  Only an observation that answered completely is reused; the owner's "Check now" always reads afresh. */
export function reusableFunding<T extends {available:boolean}>(last:{key:string;at:number;value:T}|null,key:string,now:number,paceMs:number):T|null{
 return last&&last.key===key&&last.value.available&&now-last.at<paceMs?last.value:null;
}
export function fundsRecheckMs(status:{rpc_usage?:{checks_every_s?:number}|null}|null|undefined):number{
 const s=status?.rpc_usage?.checks_every_s;
 return typeof s==='number'&&Number.isFinite(s)&&s>0?s*1000:FUNDS_RECHECK_MS;
}
/** A failed read retries by itself on the setup page's short schedule, a few
 * times; the owner's Check again (or a status change) starts a fresh round.
 * A read the page cancels itself is never a failure: its result is dropped. */
export const PLAN_RETRY_MS=5_000,PLAN_RETRIES=6;
/** The retry count belongs to a round (the Safe, the owner's
 * Check again, a status change) and resets inside the read itself, so a new
 * round sends one read, not one for the old count and one for the reset. */
function planRound(state:{round:string;done:number},round:string):void{if(state.round!==round){state.round=round;state.done=0;}}
function retryPlan(state:{done:number},bump:(f:(n:number)=>number)=>void):ReturnType<typeof setTimeout>|undefined{
 if(state.done>=PLAN_RETRIES)return undefined;state.done++;return setTimeout(()=>bump(n=>n+1),PLAN_RETRY_MS);
}
/** A plan read that settles within PLAN_READ_MS, or fails. */
/** When each plan's read began, in order: a slow read that began earlier can still arrive last. */
let planReads=0;
const readBegan=new WeakMap<GuardianFundingPlan,number>();
function boundedPlan(read:Promise<GuardianFundingPlan>):Promise<GuardianFundingPlan>{
 const began=++planReads;read.then(plan=>{if(plan)readBegan.set(plan,began);},()=>{/* the caller hears it */});
 let timer:ReturnType<typeof setTimeout>|undefined;
 return Promise.race([read,new Promise<never>((_,reject)=>{timer=setTimeout(()=>reject(new Error('The funding plan read timed out.')),PLAN_READ_MS);})]).finally(()=>clearTimeout(timer));
}
/** How long the page waits on Orbit's answer to Enable. Orbit can wait on a watchdog that runs but doesn't answer; past this the
 *  saved pending marker holds the request (nothing is sent twice), the page reads again and Check again works again. */
export const ENABLE_WAIT_MS=60_000;
/** An Enable request whose answer the page stops waiting for after ENABLE_WAIT_MS; a late failure is ignored, the reads reconcile it. */
function enableWithin(send:Promise<unknown>):Promise<unknown>{
 let timer:ReturnType<typeof setTimeout>|undefined;
 return Promise.race([send,new Promise<void>(resolve=>{timer=setTimeout(resolve,ENABLE_WAIT_MS);})]).finally(()=>clearTimeout(timer));
}
interface Read {status:OnboardingStatus;review:ReviewedBatchStatus;/** Null: the balance hasn't been read yet, so the setup is never called ready. */funding:SafeFundingRead|null;protection:ProtectionRead|null}
/** Orbit refused the balance read, or it got no answer. An answer that came but doesn't fit this wallet is not this. */
const balanceUnread=(e:unknown):boolean=>typeof (e as {status?:unknown}|null)?.status==='number'||noAnswer(e);
/** Orbit's plain figure (rounded up, with the unit); the exact base units only when it gives none. */
export function planFigure(plan:GuardianFundingPlan,key:'amount'|'estimatedFee'|'operatorReserve'|'shortfall'):string{
 const plain=plan.plain?.[key];if(plain)return plain;
 const raw=key==='amount'?plan.amountBaseUnits:key==='estimatedFee'?plan.estimatedFeeBaseUnits:key==='operatorReserve'?plan.operatorReserveBaseUnits:plan.operatorFunding?.shortfallBaseUnits??'0';
 return `${formatUnits(BigInt(raw),18)} ${plan.nativeSymbol}`;
}
/** What the Orbit-wallet funding screen is doing while it waits, in plain words. The screen moves on
 *  in the same moment a balance check sees the money. */
export function fundsWaitLine(lastSeen:string|null,unreadable=false):string{
 // Orbit couldn't read the balance: that says nothing about the money, so never "waiting for your money" then (#248).
 if(unreadable)return lastSeen?`Orbit can’t check your balance right now. This page moves on by itself once it can (last try ${lastSeen}).`:'Orbit can’t check your balance right now. This page moves on by itself once it can.';
 return lastSeen?`Waiting for your money. This page moves on by itself as soon as Orbit sees it (last check ${lastSeen}).`:'Waiting for your money. This page moves on by itself as soon as Orbit sees it.';
}
/** Which balances Orbit couldn't read this time, or null when it read them all. Unknown is never called zero. */
export function unreadBalances(missing:SafeFundingRead['missing']):string|null{
 if(!missing?.length)return null;
 // A token without a usable name is counted, not named.
 const names=missing.map(t=>t.symbol).filter((n):n is string=>!!n&&n.length<=20).slice(0,3),more=missing.length-names.length;
 const rest=more?`${more} ${names.length?'other ':''}token${more>1?'s':''}`:null,all=rest?[...names,rest]:names;
 return `Orbit couldn’t read your balance of ${all.length>1?`${all.slice(0,-1).join(', ')} and ${all[all.length-1]}`:all[0]} just now. That doesn’t mean it’s zero.`;
}
export function SetupCompletion({scope,source,prompt,navigate,unread=null,backupOpen=false,onSaveBackup,backupSaved=false,protectionOn=false}:{scope:SafeScope;source?:SafeScope;prompt:string|null;navigate:Navigate;
 /** The balances this setup couldn't read, in words. */ unread?:string|null;
 /** Orbit reports protection healthy for this wallet (its status `healthy`); only then does Ready tick it. */ protectionOn?:boolean;
 /** The backup is saved, so Ready ticks it. */ backupSaved?:boolean;
 /** The backup is still unsaved and Orbit asks for it after setup. */ backupOpen?:boolean;onSaveBackup?:()=>void;onAddChain:(scope:SafeScope,returnTo:'onboarding_completion')=>void}) {
 // The setup frame around this screen still names the last step; this screen marks every step passed.
 useSetupDone();
 // An added chain shows the one bridge prompt when there is one, otherwise the standard prompts for the new chain.
 const quotes=source?(prompt?[prompt]:initialPrompts):initialPrompts;
 // The checks it passed, in plain words; funding has its own screen before this one.
 return <section className="wz-stop" data-stop="complete"><h2 className="wz-h">{source?`${fundingChainName(scope.chain).replace(/ mainnet$/,'')} is added.`:'Your Orbit is ready.'}</h2><ul className="setup-ready-ticks" aria-label="What is ready"><li>Permissions active</li>{protectionOn&&<li>Protection on</li>}{backupSaved&&<li>Backup saved</li>}</ul>{unread&&<p className="wz-small" role="status">{unread}</p>}{backupOpen&&onSaveBackup&&<section className="setup-allows setup-backup-open" aria-labelledby="setup-backup-title"><h3 id="setup-backup-title" className="setup-allows-title">Save your backup</h3><p className="setup-allows-line">It’s the only way to recover your agent’s wallet and the gas money on it. Keep it somewhere safe, like a password manager.</p><button type="button" className="wz-ghost" onClick={onSaveBackup}>Save backup</button></section>}<h3>{source&&prompt?'Try this with your agent':'Try these with your agent'}</h3><p className="wz-small wz-muted">Click one to copy it, then paste it into your agent.</p><div className="setup-prompts">{quotes.map(text=><CopyPrompt key={text} text={text}/>)}</div><div className="actions"><button className="wz-primary" onClick={()=>navigate({page:'home',scope})}>Open console</button></div></section>;
}
/** A protection request Orbit refused (a typed 4xx answer: refused before anything was sent) in plain words:
 *  Orbit's own owner_words when it gives them, otherwise one plain line. Null for anything that isn't a refusal. */
export function refusalLine(e:unknown,chain:string):string|null{
 const x=e as {status?:number;data?:{code?:string;owner_words?:string}}|null;
 if(!x||typeof x.status!=='number'||x.status<400||x.status>=500||!x.data?.code)return null;
 return x.data.owner_words?.trim()||`Protection isn’t on yet on ${chainName(chain).replace(/ mainnet$/,'')}. It turns on when its network fees arrive. Nothing was sent twice.`;
}
/** A refusal in plain words, and whether it is only a wait (Orbit retries; e.g. waiting for gas). */
export type ProtectionRefusal={line:string;waiting:boolean;
 /** The plan changed since it was approved: the page reads it again and asks for Approve, with this line above it. */ changed?:boolean};
/** Orbit is already working on protection (another request, or its own wait for the first report): nothing failed and nothing
 *  was sent. Reading the plan answers it as plain text without a code (BUSY in src/tools/protection_tools.rs). */
export function protectionBusy(e:unknown):boolean{
 return (e as {data?:{code?:string}}|null)?.data?.code==='protection_busy'||(e instanceof Error&&e.message.startsWith('Another protection operation is running'));
}
/** How long "busy" counts as a wait; after that it is a failed read, with Check again. */
export const PROTECTION_BUSY_MS=2*60*1000;
/** Whether a failed plan read is only that wait, still within its time. Anything else starts the time over. */
function useBusyWait():{waits:(e:unknown,key:string)=>boolean;over:()=>void}{
 const since=useRef<{key:string;at:number}|null>(null);
 return {over:()=>{since.current=null;},waits:(e,key)=>{
  if(!protectionBusy(e)){since.current=null;return false;}
  if(since.current?.key!==key)since.current={key,at:Date.now()};
  return Date.now()-since.current.at<PROTECTION_BUSY_MS;
 }};
}
const READING_PLAN='Checking what your protection wallet needs…';
export function refusalOf(e:unknown,chain:string):ProtectionRefusal|null{
 if(protectionBusy(e))return {line:READING_PLAN,waiting:true};
 const line=refusalLine(e,chain);if(!line)return null;
 const data=(e as {data?:{code?:string;retry?:boolean}}|null)?.data;
 return {line,waiting:data?.code==='protection_waiting_for_gas'||data?.retry===true,...(data?.code==='protection_plan_changed'?{changed:true}:{})};
}
/** How long a sent transfer may stay unconfirmed under "Finishing your setup." before the page shows it, with Check again. */
export const PENDING_PATIENCE_MS=2*60*1000;
const pendingSeenKey=(hash:string)=>`orbit:protection-pending-seen:${hash}`;
/** Whether the open transfer needs the owner's look: it has waited past PENDING_PATIENCE_MS, or the network doesn't know it. When it was first seen is kept for the
 *  tab (keyed by its hash), so a reload doesn't start the wait over. */
export function usePendingStuck(plan:GuardianFundingPlan|null):boolean{
 const hash=openTransfer(plan)&&!plan!.payment_open?plan!.transactionHash!:null;
 const [,tick]=useState(0);
 let since:number|null=null;
 if(hash){try{const saved=Number(sessionStorage.getItem(pendingSeenKey(hash)));if(Number.isFinite(saved)&&saved>0)since=saved;else{since=Date.now();sessionStorage.setItem(pendingSeenKey(hash),String(since));}}catch{since=since??Date.now();}}
 const left=since===null?null:since+PENDING_PATIENCE_MS-Date.now();
 useEffect(()=>{if(left===null||left<=0)return;const t=setTimeout(()=>tick(n=>n+1),left+50);return()=>clearTimeout(t);},[hash,left!==null&&left>0]); // eslint-disable-line react-hooks/exhaustive-deps
 return left!==null&&(left<=0||plan?.transfer_state==='not_on_network');
}
/** The protection wallet was funded but its watchdog didn’t start: plain words, one Try again. */
export const START_FAILED_TITLE='Setup is done, but protection didn’t start.';
export const START_FAILED_LINE='Try again to start it.';
export const START_FAILED_RETRY='Try again';
/** One Try again for a watchdog that didn’t start: asks Orbit once to start it (same revision, nothing signed or sent),
 *  then reads again. A second click while one is on its way does nothing; a failure leaves the card as it is. */
export function useStartAgain({context,protection,plan,recheck}:{context:SetupContext;protection?:SetupProtectionTransport;plan:GuardianFundingPlan|null;recheck:()=>void}){
 const [starting,setStarting]=useState(false);const inFlight=useRef(false);
 // Orbit's own sentence for a start it refused; gone when the next try starts.
 const [startWords,setStartWords]=useState<string|null>(null);
 const startAgain=async()=>{
  if(inFlight.current||!plan?.watchdog_start_failed)return;inFlight.current=true;setStarting(true);setStartWords(null);
  try{if(protection?.startAgain)await protection.startAgain(context,plan);}catch(e){setStartWords(ownerWords(e));/* the read below shows the card again */}
  finally{inFlight.current=false;setStarting(false);recheck();}
 };
 return {starting,startAgain,startWords};
}
/** How often a protection request waiting for gas is checked again. */
export const WAITING_GAS_RECHECK_MS=15_000;
export function GuardianPlanView({plan,startWords,busy,sending,pending,onEnable,onCheck,onResend,onStartAgain,protectionStatus,protectionReason,onOpenConsole,planState='failed',refusal=null,attemptedHere=false,stale=false,updated=false}:{plan:GuardianFundingPlan|null;/** Why Orbit refused the last Try again of a watchdog that didn’t start, in its words. */ startWords?:string|null;busy:boolean;/** A request is being sent (not only a plan read): the button's label says so only then. */ sending?:boolean;pending:boolean;
 /** Approve found new figures and swapped them in; one plain line asks for a look before approving. */ updated?:boolean;
 /** The shown plan has expired and a fresh one is being read. */ stale?:boolean;
 /** Ask Orbit to send the open transfer again (same plan revision). */ onResend?:()=>void;
 /** Ask Orbit once to start a watchdog that didn’t start (plan `watchdog_start_failed`). */ onStartAgain?:()=>void;
 /** This page itself sent a request that was then refused; only then does it say an attempt failed. */ attemptedHere?:boolean;
 /** Orbit refused the request; its plain words, shown instead of "still being confirmed". A wait (gas on its way)
  *  reads quietly and re-checks. */ refusal?:ProtectionRefusal|string|null;onEnable:()=>void;onCheck:()=>void;protectionStatus?:string;/** Orbit's own sentence for an `unknown` status (network busy, setup unreadable, connection not set up here). */protectionReason?:string|null;onOpenConsole?:()=>void;/** With no plan, whether it is still being read or the read failed. */planState?:'loading'|'failed'}) {
 pending=isReplacement(plan)?false:pending||requestOpen(plan);
 // Funded, but the watchdog didn't start: nothing is on its way, so the page says so and offers one Try again.
 if(plan?.watchdog_start_failed)return <section className="wz-stop" data-stop="watchdog-plan" data-enable="start-failed"><h2 className="wz-h">{START_FAILED_TITLE}</h2><p className="wz-lede" role="status">{startWords??START_FAILED_LINE}</p><button className="wz-primary" disabled={busy} onClick={onStartAgain??onCheck}>{START_FAILED_RETRY}</button></section>;
 // Orbit waits for an earlier top-up and goes on by itself: its words, and nothing to press.
const topUpWait=topUpWaitWords(plan);
if(topUpWait)return <section className="wz-stop wz-working" data-stop="watchdog-plan" data-enable="top-up-wait"><TopUpWaitWords plan={plan} words={topUpWait}>{(line,old)=>old?<p className="wz-lede" role="status">{line}</p>:<><h2 className="wz-h">Turning on protection.</h2><p className="wz-lede" role="status">{line}</p><p className="wz-small wz-muted">This page checks again by itself.</p></>}</TopUpWaitWords></section>;
// Orbit stopped looking for the payment by itself: its own sentence says so, never "turning on". Check again looks once
 // more, and for a payment the page can name it is the same one request as on the card for an open payment.
 if(plan&&checksEnded(plan)){const open=openTransfer(plan)?transferWords(plan):null,url=open?.link?txExplorerUrl(plan.scope.chain,plan.transactionHash!):null,again=open?onResend:undefined;
  return <section className="wz-stop" data-stop="watchdog-plan" data-enable="checks-ended"><h2 className="wz-h">{NOT_ON_YET_TITLE}</h2><p className="wz-lede" role="status">{plan.reason}</p>{url&&<p className="wz-small"><a className="wz-text-link" href={url} target="_blank" rel="noopener noreferrer">{SEE_TRANSFER}</a></p>}<button className="wz-primary" disabled={busy} onClick={again??onCheck}>{sending?'Checking…':'Check again'}</button>{again&&open&&<p className="wz-small wz-muted">{open.hint}</p>}</section>;}
 // A status the backend cannot act on gets its own headline, sentence and one
 // primary; the daemon's own words are not shown.
 if(protectionStatus==='watchdog_unverified'||protectionStatus==='unknown'||protectionStatus==='unsupported_host'){
  const unverified=protectionStatus==='watchdog_unverified';
  // Orbit's reason for an unknown status names what failed, so it is the card's only line.
  const unknownReason=protectionStatus==='unknown'?protectionReason?.trim()||null:null;
  return <section className="wz-stop" data-stop="watchdog-plan" data-protection-status={protectionStatus}><h2 className="wz-h">{unknownReason??(unverified?'Protection is running but hasn’t reported yet.':protectionStatus==='unknown'?'Your protection wallet’s balance couldn’t be read.':'Protection can’t run on this computer.')}</h2>
   {!unknownReason&&<p className="wz-lede" role="status">{unverified?'Give it a minute, then check again. Nothing is started twice.':protectionStatus==='unknown'?'Check again in a moment.':'Run Orbit on macOS or Linux to enable the watchdog. Everything else is set up.'}</p>}
   {protectionStatus==='unsupported_host'?<button className="wz-primary" onClick={onOpenConsole}>Open console</button>:<button className="wz-primary" disabled={busy&&!unverified} onClick={onCheck}>Check again</button>}

  </section>;
 }
 const said=typeof refusal==='string'?{line:refusal,waiting:false}:refusal;
 if(said?.waiting&&!said.changed)return <section className="wz-stop wz-working" data-stop="watchdog-plan" data-enable="waiting"><h2 className="wz-h">Turning on protection.</h2><p className="wz-lede" role="status">{said.line}</p><p className="wz-small wz-muted">This page checks again by itself. <button type="button" className="wz-text-link" disabled={busy} onClick={onCheck}>Check now</button></p></section>;
 if(said&&!said.changed)return <section className="wz-stop" data-stop="watchdog-plan" data-enable="refused"><h2 className="wz-h">Protection isn’t on yet.</h2><p className="wz-lede" role="status">{said.line}</p><button className="wz-primary" disabled={busy} onClick={onCheck}>Check again</button></section>;
 const sentHash=openTransfer(plan)?plan!.transactionHash!:null;
 // Protection was started and the earlier payment is still open: Orbit's sentence, never "isn’t on yet".
 if(pending&&plan?.payment_open)return <section className="wz-stop" data-stop="watchdog-plan" data-enable="payment-open"><h2 className="wz-h">{plan.reason}</h2>{plan.connections_silent?.words&&<p className="wz-lede" role="status">{plan.connections_silent.words}</p>}<button className="wz-primary" disabled={busy} onClick={onCheck}>Check again</button></section>;
 if(pending&&sentHash){const open=transferWords(plan),url=plan&&open.link?txExplorerUrl(plan.scope.chain,sentHash):null;
  return <section className="wz-stop" data-stop="watchdog-plan" data-enable={open.state}><h2 className="wz-h">{open.title}</h2><p className="wz-lede" role="status">{open.line}</p>{url&&<p className="wz-small"><a className="wz-text-link" href={url} target="_blank" rel="noopener noreferrer">{SEE_TRANSFER}</a></p>}<button className="wz-primary" disabled={busy} onClick={onResend??onCheck}>{sending?'Checking…':'Check again'}</button>{onResend&&<p className="wz-small wz-muted">{open.hint}</p>}</section>;}
 if(pending)return <section className="wz-stop" data-stop="watchdog-plan" data-enable="pending"><h2 className="wz-h">Turning on protection.</h2><p className="wz-lede" role="status">Your last request to turn on protection is still being confirmed. This usually takes under a minute.</p><button className="wz-primary" disabled={busy} onClick={onCheck}>Check again</button></section>;
 // While the approved spending plan pays the guardian, Enable is never offered (Orbit refuses it).
 if(plan?.already_approved_by==='spending_plan')return <section className="wz-stop" data-stop="watchdog-plan" data-plan="spending_plan"><h2 className="wz-h">Turn on protection.</h2><p className="wz-lede" role="status">Your spending plan pays your protection wallet’s network fees. Protection turns on once they have arrived.</p><button className="wz-primary" disabled={busy} onClick={onCheck}>Check again</button></section>;
 // A retry after a refused request is the same reviewed plan below (amount, fee, what for) with an explicit
 // Approve, never a bare "Try again" that sends gas unseen.
 const refusedBefore=plan?.lastEnable==='refused';
 // Reading is not failing. The error shows only after a read failed.
 if(!plan&&planState==='loading')return <section className="wz-stop" data-stop="watchdog-plan" data-plan="loading"><h2 className="wz-h">Turn on protection.</h2><p className="wz-lede" role="status">Reading what your protection wallet needs…</p></section>;
 // An expired plan is never offered; the fresh one is on its way.
 if(plan&&stale&&!busy)return <section className="wz-stop" data-stop="watchdog-plan" data-plan="loading"><h2 className="wz-h">Turn on protection.</h2><p className="wz-lede" role="status">Checking what your protection wallet needs…</p></section>;
 if(!plan)return <section className="wz-stop" data-stop="watchdog-plan"><h2 className="wz-h">Turn on protection.</h2><p className="wz-lede" role="status">What your protection wallet needs couldn’t be read. Check again in a moment.</p><button className="wz-primary" disabled={busy} onClick={onCheck}>Check again</button></section>;
 if(plan.route==='operator_recovery'&&plan.operatorFunding)return <OrbitStopsFirst key={plan.scope.chain} chain={plan.scope.chain} safe={plan.scope.safe} to={plan.operatorFunding.address} onEnough={onCheck}><FundingDestination title="Add to your agent’s wallet" description="Add this to your agent’s wallet so protection can pay its fees." address={plan.operatorFunding.address} chain={plan.scope.chain} label="Your agent’s wallet" amount={`${planFigure(plan,'shortfall')}`} status="Check again after funding, then turn on protection."><UtilityButton icon="refresh" disabled={busy} onClick={onCheck}>Check balance</UtilityButton></FundingDestination></OrbitStopsFirst>;
 const planSentence=plan.route==='already_funded'?'It already has enough.':plan.route==='operator_native'?`${planFigure(plan,'amount')} will be sent from your agent’s wallet.`:`${planFigure(plan,'amount')} will be sent from your wallet using the fee top-ups you approved.`;
 const sends=plan.route!=='already_funded';
 // Turned on before and now short of fees (whether or not the watchdog still runs): the step is adding fees, and the
 // same click starts protection again if it stopped.
 const feesOnly=plan.lastEnable==='confirmed'&&protectionStatus==='needs_funding';
 return <section className="wz-stop" data-stop="watchdog-plan" {...(refusedBefore?{'data-enable':'refused'}:{})}{...(feesOnly?{'data-enable':'fees'}:{})}><h2 className="wz-h">{feesOnly?'Your protection wallet needs fees.':'Turn on protection.'}</h2>{said?.changed&&<p className="wz-small" role="status">{said.line}</p>}{updated&&!said?.changed&&<p className="wz-small" role="status">The amounts changed, so this is an updated plan. Check it before you approve.</p>}{refusedBefore&&attemptedHere&&!said?.changed&&<p className="wz-small" role="status">Protection wasn’t turned on last time.{sends&&!plan.earlier_top_up?' Nothing was sent.':''}</p>}<p className="wz-lede">{feesOnly?'':'Protection isn’t on yet. '}Your protection wallet watches your Orbit wallet and needs a little for network fees. {planSentence}</p>{earlierTopUpWords(plan)&&<p className="wz-small" role="status" data-earlier-top-up="">{earlierTopUpWords(plan)}</p>}{isReplacement(plan)&&<p className="wz-small" data-replaces="">{plan.replaces!.words}</p>}{sends&&plan.closing&&<p className="wz-small wz-muted" data-closing="">{plan.closing}</p>}{plan.route==='already_funded'?null:<><p className="quiet-gas">{planFigure(plan,'amount')}</p>{atMostLine(planFigure(plan,'amount'),plan.plain?.atMost)&&<p className="wz-small">{atMostLine(planFigure(plan,'amount'),plan.plain?.atMost)}</p>}<Address label={plan.route==='operator_native'?'From your agent’s wallet':'From your wallet'} value={plan.sourceAddress}/></>}<Address label="Protection wallet" value={plan.guardianAddress}/>{plan.conversion&&<p className="wz-small">First, {plan.conversion.amount} {plan.conversion.asset} is converted for network fees.</p>}<button className="wz-primary" disabled={busy||!plan.available} onClick={onEnable}>{feesOnly?((sending??busy)?'Adding fees…':'Add fees'):(sending??busy)?'Turning on protection…':sends?'Approve and turn on protection':'Turn on protection'}</button><UtilityButton icon="refresh" disabled={busy} onClick={onCheck}>Check again</UtilityButton><dl className="wz-decision-summary"><div><dt>Network</dt><dd>{fundingChainName(plan.scope.chain)}</dd></div>{sends&&<><div><dt>Kept in your agent’s wallet</dt><dd>{planFigure(plan,'operatorReserve')}</dd></div><div><dt>Estimated network fee</dt><dd>{planFigure(plan,'estimatedFee')}</dd></div></>}</dl></section>;
}
/**
 * The one double-Enable guard for every protection step. A request's
 * durable pending marker is saved BEFORE it is sent (no marker, no send), a
 * saved marker or an unreadable store counts as pending, and the marker is
 * cleared only when the backend has reconciled that exact revision.
 */
/** The automatic protection start this browser already sent for a wallet, from any tab or mount: localStorage
 *  `orbit:protection-auto:<safe>:<chainId>:<address>` = {revision, at}. Written only once Orbit accepted the start, removed
 *  when the start answers an error or protection reads healthy, and it counts for FINISHING_LONG_MS. Another tab or a new
 *  mount waits on it instead of starting again (19 Dec: two reloaded tabs sent 4 starts, one tab 2). The owner's own
 *  buttons never read it. */
const autoStartKey=(key:string)=>`orbit:protection-auto:${key}`;
export function readAutoStart(key:string):{revision:string;at:number}|null{
 try{
  if(!key||typeof localStorage==='undefined')return null;
  const r=JSON.parse(localStorage.getItem(autoStartKey(key))??'null') as {revision?:unknown;at?:unknown}|null;
  if(!r||typeof r.revision!=='string'||typeof r.at!=='number')return null;
  if(Date.now()-r.at>=FINISHING_LONG_MS){localStorage.removeItem(autoStartKey(key));return null;}
  return {revision:r.revision,at:r.at};
 }catch{return null;}
}
function writeAutoStart(key:string,revision:string){try{if(key&&typeof localStorage!=='undefined')localStorage.setItem(autoStartKey(key),JSON.stringify({revision,at:Date.now()}));}catch{/* this mount's own guard still holds */}}
export function clearAutoStart(key:string){try{if(key&&typeof localStorage!=='undefined')localStorage.removeItem(autoStartKey(key));}catch{/* it expires */}}
/** Enable requests this page sent that haven't ended, per wallet: the page may have stopped waiting for one of them. */
const enablesOpen=new Map<string,number>();
export function useGuardianEnable({context,protection,onSent}:{context:SetupContext;protection?:SetupProtectionTransport;onSent:()=>void}) {
 const scope=context.destination,key=scope?`${scope.safe}:${scope.chainId}:${scope.address}`:'';
 const [busy,setBusy]=useState(false),[pending,setPending]=useState(false),[error,setError]=useState<string|null>(null),[refusal,setRefusal]=useState<ProtectionRefusal|null>(null),[attemptedHere,setAttemptedHere]=useState(false),[updated,setUpdated]=useState(false);
 const operation=useRef(new ScopedOperation()).current;operation.select(key);useEffect(()=>()=>operation.invalidate(),[operation]);
 const pendingKey=`orbit:setup-enable:${key}`;
 // The owner's Check again on a refusal, per wallet. The refusal goes only once a plan read that began after that press
 // answers usable (or asks for a top-up of the agent's wallet, which has no Approve) with no request open. From the
 // press on, until the step is opened again, turning protection on needs the owner's own click.
 const askedAgain=useRef<string|null>(null),[heldFor,setHeldFor]=useState<string|null>(null);
 const checkAgain=()=>{if(refusal&&!refusal.waiting&&!refusal.changed){askedAgain.current=key;setHeldFor(key);}};
 /** Taken as a plan read begins, handed to `reconcile` with its answer. */
 const askedNow=()=>!!key&&askedAgain.current===key;
 useEffect(()=>{try{setPending(!!sessionStorage.getItem(pendingKey));}catch{setPending(true);}},[key]);
 // A failed resend's line goes once that transfer is settled; it must not hold back turning protection on after it.
 const resendFailed=useRef(false);
 /** Fold a freshly read plan's reconciled request state into the guard. */
 const reconcile=(current:GuardianFundingPlan,asked=false)=>{
  const usable=current.available&&(current.lastEnable==='none'||current.lastEnable==='refused'||current.lastEnable==='confirmed');
  const agentShort=current.route==='operator_recovery'&&!!current.operatorFunding&&current.lastEnable!=='pending'&&current.lastEnable!=='unknown';
  if(asked&&askedNow()&&(usable||agentShort)){askedAgain.current=null;setRefusal(null);}
  if(resendFailed.current&&!openTransfer(current)&&current.lastEnable!=='unknown'){resendFailed.current=false;setError(null);}
  // An offered replacement was approved by nobody and waits for the owner; what is open is the earlier payment.
  if(isReplacement(current)){try{const saved=sessionStorage.getItem(pendingKey);if(saved&&JSON.parse(saved).revision===current.revision)sessionStorage.removeItem(pendingKey);setPending(false);}catch{/* An unreadable marker stays pending. */}return;}
  setPending(old=>old||current.lastEnable==='pending'||current.lastEnable==='unknown');
  if(current.lastEnable==='confirmed'||current.lastEnable==='watchdog_start_failed'||current.lastEnable==='refused'||current.lastEnable==='none'){
   try{const saved=sessionStorage.getItem(pendingKey);if(!saved||JSON.parse(saved).revision===current.lastEnableRevision){sessionStorage.removeItem(pendingKey);setPending(false);}}
   catch{/* An unreadable marker stays pending. */}
  }
  // The noted request never reached Orbit, and the plan has a new revision since: Orbit refuses the old one from now on,
  // before anything is signed. The owner can go on with the new plan, by their own press.
  if(current.available&&!current.replaces&&!enablesOpen.get(key)&&(current.lastEnable==='none'||current.lastEnable==='refused'||current.lastEnable==='confirmed')){
   try{const saved=sessionStorage.getItem(pendingKey),noted:unknown=saved?JSON.parse(saved).revision:undefined;
    if(typeof noted==='string'&&noted!==current.revision&&noted!==current.lastEnableRevision){sessionStorage.removeItem(pendingKey);setPending(false);setHeldFor(key);}}
   catch{/* An unreadable marker stays pending. */}
  }
 };
 /** `resend`: the owner's Check again on an open transfer. Orbit sends it again for the same revision, never a second
  *  payment. Orbit calls no plan with an open transfer available, so exactly that is let through, and a resend never
  *  becomes a first request: when the read finds the transfer settled or replaced, the page shows that and sends nothing. */
 const enable=async(plan:GuardianFundingPlan|null,setPlan:(plan:GuardianFundingPlan|null)=>void,byOwner=false,resend=false)=>{
  if(!scope||!plan||!protection||(resend?!openTransfer(plan):!plan.available||pending))return;const ticket=operation.begin();if(!ticket)return;let sent=false,resending=false;askedAgain.current=null;resendFailed.current=false;setBusy(true);setError(null);setRefusal(null);setUpdated(false);
  try{
   const fresh=await boundedPlan(protection.plan(context));if(!operation.valid(ticket))return;
   if(!guardianPlanMatches(fresh,scope)){setPlan(null);throw new Error('The current funding plan is invalid or belongs to another wallet.');}
   resending=resend&&openTransfer(fresh)&&fresh.revision===plan.revision;
   if(resend&&!resending){setPlan(fresh);reconcile(fresh);onSent();return;}
   if(!resending&&requestOpen(fresh)){setPending(true);setPlan(fresh);throw new Error('The previous request must be reconciled before enabling again.');}
   // Orbit's word that an earlier top-up can still arrive is read before approving: a press on a plan without it sends nothing.
   // An automatic start goes on: it was approved before, and Orbit checks again right before sending.
   if(byOwner&&!resending&&fresh.earlier_top_up&&!plan.earlier_top_up){setPlan(fresh);return;}
   if(!resending&&(fresh.revision!==plan.revision||!fresh.available)){
    // The plan shown had expired: Orbit's fresh one for the same figures goes ahead in the same click. Other figures are
    // shown for the owner to approve with one plain line and no error, since nothing failed or was sent.
    const heldExpired=guardianPlanExpired(plan);
    if(!(heldExpired&&fresh.available&&isReplacement(plan)===isReplacement(fresh)&&sameApprovedFigures(plan,fresh))){setPlan(fresh);setUpdated(fresh.available);return;}
    setPlan(fresh);
   }
   // No durable marker, no send: a lost response must be reconcilable after a reload.
   sessionStorage.setItem(pendingKey,JSON.stringify({revision:fresh.revision}));setPending(true);
   // Only the owner's own click is an attempt the page reports as failed; the automatic request isn't.
   if(byOwner)setAttemptedHere(true);
   sent=true;enablesOpen.set(key,(enablesOpen.get(key)??0)+1);
   const request=(async()=>resending?protection.resend(context,fresh):protection.enable(context,fresh))(),over=()=>{enablesOpen.set(key,enablesOpen.get(key)!-1);};
   request.then(over,over);await enableWithin(request);
   // Orbit accepted the automatic start: every tab and mount of this browser waits on it.
   if(!byOwner)writeAutoStart(key,fresh.revision);
   if(!operation.valid(ticket))return;onSent();
  }catch(e){
   // A start that answered an error never makes another tab wait.
   if(!byOwner&&sent)clearAutoStart(key);
   if(!operation.valid(ticket))return;
   resendFailed.current=resend;
   // A typed refusal happened before anything was sent: no pending marker, Orbit's words (or a plain line).
   const said=scope?refusalOf(e,scope.chain):null;
   // A refused resend leaves the transfer as it was: its card stays, with the button.
   if(said&&resending&&!said.waiting&&!said.changed){setError(said.line);return;}
   // (A busy answer to the read before it says nothing about an earlier request: that one's marker stays.)
   if(said){if(sent||!protectionBusy(e)){try{sessionStorage.removeItem(pendingKey);}catch{/* the read reconciles it */}setPending(false);}setRefusal(said);
    // A changed plan is read again and offered for Approve.
    if(said.changed)onSent();
    return;}
   setError(sent&&lostAnswer(e)?STEP_MAYBE:(e as Error).message);
  }finally{if(operation.finish(ticket))setBusy(false);}
 };
 return {busy,pending,error,setError,reconcile,enable,refusal,setRefusal,attemptedHere,updated,checkAgain,askedNow,held:!!key&&heldFor===key};
}
/**
 * Protection for a network whose setup installs no root (an added
 * configuration-only network). It is onboarding's own protection step: the
 * same guardian plan and the same one click, which funds the guardian from
 * the agent wallet when needed and then extends the running watchdog to this
 * network. A lost or refused request is reconciled before another is offered.
 */
export function SetupProtection({context,live,protection,navigate}:{context:SetupContext;live:LiveSetupContext;protection?:SetupProtectionTransport;navigate:Navigate}) {
 const scope=context.destination,key=scope?`${scope.safe}:${scope.chainId}:${scope.address}`:'';
 const [plan,setPlan]=useState<GuardianFundingPlan|null>(null),[refresh,setRefresh]=useState(0),[loading,setLoading]=useState(false),[planFailed,setPlanFailed]=useState(false),[planRetry,setPlanRetry]=useState(0);const retries=useRef({round:'',done:0});
 const busyWait=useBusyWait(),rounds=useRounds(),newRound=()=>{setRefresh(v=>v+1);live.recheck();},recheck=()=>rounds.ask(newRound),recheckByItself=()=>rounds.ask(newRound,true);
 const guard=useGuardianEnable({context,protection,onSent:recheck});
 const {busy,pending,error,refusal}=guard;
 // A wait for gas re-checks by itself, then the request is tried again.
 useEffect(()=>{if(!refusal?.waiting)return;const t=setTimeout(()=>{guard.setRefusal(null);recheck();},WAITING_GAS_RECHECK_MS);return()=>clearTimeout(t);},[refusal]); // eslint-disable-line react-hooks/exhaustive-deps
 const status=live.status?.protection?.status;
 // Another wallet starts with no plan. A failed re-read for the same wallet keeps the last plan (as setup does):
 // while Orbit waits on the watchdog it answers "busy", and that is not a new answer.
 // Until the first plan read for this wallet answers (either way), "turned on, not reported yet" is the same wait as
 // setup's, not the card: what the plan says decides after that.
 const [firstRead,setFirstRead]=useState(false);
 useEffect(()=>{setPlan(null);setFirstRead(false);},[key]);
 useEffect(()=>{
  if(!scope||!protection)return;planRound(retries.current,`${key}:${refresh}:${status}`);let alive=true,retry:ReturnType<typeof setTimeout>|undefined;const round=rounds.begin();setLoading(true);setPlanFailed(false);
  const asked=guard.askedNow();boundedPlan(protection.plan(context)).then(current=>{
   if(!alive)return;if(!guardianPlanMatches(current,scope))throw new Error('The funding plan belongs to another wallet.');busyWait.over();setPlan(current);setFirstRead(true);guard.reconcile(current,asked);
  }).catch(e=>{if(alive){setFirstRead(true);if(busyWait.waits(e,key)){retry=setTimeout(()=>setPlanRetry(n=>n+1),PLAN_RETRY_MS);return;}setPlanFailed(true);retry=retryPlan(retries.current,setPlanRetry);}}).finally(()=>{if(alive)setLoading(false);round.end();});
  return()=>{alive=false;round.drop();clearTimeout(retry);};
 },[key,refresh,protection,status,planRetry]);
 const enable=()=>guard.enable(plan,setPlan);
 const enableByOwner=()=>guard.enable(plan,setPlan,true);
 const readPlan=async()=>{if(!scope||!protection)return false;const asked=guard.askedNow();try{const current=await boundedPlan(protection.plan(context));if(!guardianPlanMatches(current,scope))return false;setPlan(current);guard.reconcile(current,asked);return true;}catch{return false;}};
 const stale=useGuardianPlanFresh({plan,active:!!protection&&status!=='healthy'&&!busy&&!loading,read:readPlan});
 // The same automatic protection as the setup page (shared hook); the settings-only page waits on the
 // finishing list while it works, and says plainly when the plan can't pay.
 const direct=useFundDirectly(key,plan);
 const {bySetup,autoActive,sentByUs,planPays,planRunning,planPhase,planStop,holding,checkPlanAgain,lowerFeesWait}=useProtectionAuto({plan,key,held:guard.held,protectionStatus:status,byPressOnly:holdAutoStart(live.status?.protection)||direct.open,pending,busy,loading,error,enable,recheck,recheckByItself,afterSetup:true});
 const restart=useRestartCard(key,live.status?.protection,sentByUs);
 // Once turned on, a watchdog that hasn't reported yet is still finishing.
 const awaitingReport=status==='watchdog_unverified'&&(pending||plan?.lastEnable==='confirmed'||plan?.lastEnable==='pending');
 // The answer "turned on, not reported yet" after this page's request is the same wait as setup's, even when the
 // request itself came back unconfirmed. A watchdog that didn't start is not a wait: the card with Try again shows at once.
 const unverifiedWait=status==='watchdog_unverified'&&(sentByUs||awaitingReport);
 const stuck=usePendingStuck(plan);
 const startFailed=plan?.watchdog_start_failed===true;
 const {starting,startAgain,startWords}=useStartAgain({context,protection,plan,recheck});
 // The same limit as setup: after FINISHING_LONG_MS the protection card (Check again) shows instead. A changed plan
 // revision or another wallet starts over; a failed read (no plan for a moment) does not. Before the first plan read
 // answers, this page holds the same wait (no card, no Enable without a plan), within the same limit.
 const [finishingLong,setFinishingLong]=useState(false);
 const lastRevision=useRef<string|undefined>(undefined);
 useEffect(()=>{setFinishingLong(false);lastRevision.current=undefined;},[key]);
 useEffect(()=>{const r=plan?.revision;if(r&&r!==lastRevision.current){if(lastRevision.current)setFinishingLong(false);lastRevision.current=r;}},[plan?.revision]);
 // Orbit waits for an earlier top-up: its words show instead of the list, and the list's time starts over afterwards.
 const topUpWait=topUpWaitWords(plan)!==null;
 useEffect(()=>{if(topUpWait||lowerFeesWait)setFinishingLong(false);},[topUpWait,!!lowerFeesWait]); // eslint-disable-line react-hooks/exhaustive-deps
 const finishing=!!protection&&!topUpWait&&!lowerFeesWait&&!restart.seen&&!finishingLong&&!stuck&&!startFailed&&!checksEnded(plan)&&!refusal?.changed&&status!=='unsupported_host'
  &&(unverifiedWait||(!error&&((status==='watchdog_unverified'&&!!scope&&!plan&&!firstRead)||openTransfer(plan)||autoActive||planRunning||holding||bySetup)));
 useEffect(()=>{if(!finishing)return;const t=setTimeout(()=>setFinishingLong(true),FINISHING_LONG_MS);return()=>clearTimeout(t);},[finishing,key]);
 // While protection turns on, check again by itself every few seconds, as setup does.
 useEffect(()=>{if(!finishing||(!sentByUs&&!bySetup&&!unverifiedWait))return;const t=setInterval(recheckByItself,PROTECTION_RECHECK_MS);return()=>clearInterval(t);},[finishing,sentByUs,bySetup,unverifiedWait]); // eslint-disable-line react-hooks/exhaustive-deps
 if(!protection)return <section className="wz-stop" data-stop="watchdog-plan" data-adapter="missing"><h2 className="wz-h">Protection can’t be enabled from this page.</h2><p className="wz-lede" role="status">Ask your agent to enable the watchdog, or reload and try again.</p><button className="wz-primary" onClick={()=>window.location.reload()}>Reload</button></section>;
 if(planPays&&planPhase==='failed')return <Trouble sentence={planStop==='ended'?PLAN_ENDED:planStop==='line_failed'?PLAN_LINE_FAILED:PLAN_RUN_STOPPED} primary={{label:'Check again',onClick:checkPlanAgain,disabled:loading}}/>;
 if(scope&&live.status?.protection&&restart.show)return <ProtectionRestartCard scope={scope} status={live.status.protection} onOn={recheck}/>;
 if(lowerFeesWait&&status!=='healthy')return <LowerFeesStop {...lowerFeesWait}/>;
 if(finishing)return <FinishingList activated protection="active"/>;
 if(direct.open&&plan)return <ProtectionDirectFund plan={plan} loading={loading} onCheck={recheck} onTurnOn={direct.stop}/>;
 // Only a reconciled typed refusal may offer another funding route.
 const refusedTransfer=!!error&&!pending&&plan?.lastEnable==='refused'&&plan.route==='operator_native'&&!plan.earlier_top_up;
 return <><div aria-live="polite">{error&&!unverifiedWait&&!topUpWait&&<><p className="wz-lede" role="alert">{refusedTransfer?'The transfer from your agent’s wallet was refused before sending. Nothing was sent.':error===STEP_MAYBE?STEP_MAYBE:'That step did not complete. Nothing was sent twice.'}</p>{refusedTransfer&&<button className="wz-primary" onClick={direct.start}>Fund the protection wallet directly</button>}</>}</div><GuardianPlanView startWords={startWords} attemptedHere={guard.attemptedHere} updated={guard.updated} stale={stale} plan={plan} planState={planFailed||!scope?'failed':'loading'} busy={busy||loading||starting} sending={busy||starting} onStartAgain={()=>void startAgain()} pending={pending} refusal={refusal} onEnable={()=>void enableByOwner()} onCheck={()=>{guard.checkAgain();recheck();}} onResend={()=>void guard.enable(plan,setPlan,true,true)} protectionStatus={status} protectionReason={live.status?.protection?.reason} onOpenConsole={()=>scope&&navigate({page:'home',scope})}/></>;
}
/** How long "Finishing your setup." may stand before the protection card with Check again takes over (a page wait). */
export const FINISHING_LONG_MS=10*60*1000;
/** How long the page waits by itself for protection's own answer once the status says it is on, before the card with Check again. */
export const PROTECTION_CATCH_UP_MS=60_000;
// What the last plan said about the enable, per network. A new transaction clears the plan, not this, and the page
// above may mount this screen again while Orbit is busy: the wait must not turn into the card because of either.
const lastEnableByKey=new Map<string,GuardianFundingPlan['lastEnable']>();
// When "Finishing your setup." first showed, per network, and for which plan revision: a new mount measures the
// FINISHING_LONG_MS wait from there instead of starting it over. Ready or a changed revision clears it. Kept in
// sessionStorage as well, so a reload in the same tab keeps counting from the first Finishing (issue 321).
type FinishingSince={since:number;revision?:string};
const finishingStorageKey=(key:string)=>`orbit:finishing-since:${key}`;
const finishingSinceMemory=new Map<string,FinishingSince>();
const finishingSinceByKey={
 get(key:string):FinishingSince|undefined{
  const m=finishingSinceMemory.get(key);if(m)return m;
  try{const raw=sessionStorage.getItem(finishingStorageKey(key));if(!raw)return undefined;
   const v=JSON.parse(raw) as FinishingSince;if(typeof v?.since!=='number'||!Number.isFinite(v.since))return undefined;
   finishingSinceMemory.set(key,v);return v;}catch{return undefined;}
 },
 has(key:string){return this.get(key)!==undefined;},
 set(key:string,v:FinishingSince){finishingSinceMemory.set(key,v);try{sessionStorage.setItem(finishingStorageKey(key),JSON.stringify(v));}catch{/* this load only */}},
 delete(key:string){finishingSinceMemory.delete(key);try{sessionStorage.removeItem(finishingStorageKey(key));}catch{/* this load only */}},
};
/** Tests only: forget every network's Finishing start held in this module (sessionStorage is the test's own). */
export const resetFinishingWaits=()=>finishingSinceMemory.clear();
const finishedLong=(key:string)=>{const s=finishingSinceByKey.get(key);return !!s&&Date.now()-s.since>=FINISHING_LONG_MS;};
export function SetupFunding({context,identity,live,transport,protection,token,onIdentity,navigate,onAddChain}:{context:SetupContext;identity:ReviewedBatchIdentity|null;live:LiveSetupContext;transport?:ScopedSetupTransport;protection?:SetupProtectionTransport;token:string;onIdentity:(identity:ReviewedBatchIdentity)=>void;navigate:Navigate;onAddChain:(scope:SafeScope,returnTo:'manage_networks'|'onboarding_completion')=>void}) {
 const scope=context.destination,key=scope?`${scope.safe}:${scope.chainId}:${scope.address}`:'';
 const lastReadKey=useRef<string|null>(null);
 // A read that failed stays failed until one lands: the card and Check again hold steady through the retries, and
 // "Finishing your setup." does not come back between them.
 const readFailing=useRef(false);
 const lastFunding=useRef<{key:string;at:number;value:SafeFundingRead}|null>(null);
 const [read,setRead]=useState<Read|null>(null),[plan,setPlan]=useState<GuardianFundingPlan|null>(null),[refresh,setRefresh]=useState(0),[loading,setLoading]=useState(false),[prompt,setPrompt]=useState<string|null>(null),[planFailed,setPlanFailed]=useState(false),[planRetry,setPlanRetry]=useState(0);const retries=useRef({round:'',done:0});
 const busyWait=useBusyWait(),rounds=useRounds(),newRound=()=>{setRefresh(v=>v+1);live.recheck();},recheck=()=>rounds.ask(newRound),recheckByItself=()=>rounds.ask(newRound,true);
 const enableGuard=useGuardianEnable({context,protection,onSent:recheck});
 const {busy,pending,error,setError,refusal}=enableGuard;
 // A wait for gas re-checks by itself, then the request is tried again.
 useEffect(()=>{if(!refusal?.waiting)return;const t=setTimeout(()=>{enableGuard.setRefusal(null);recheck();},WAITING_GAS_RECHECK_MS);return()=>clearTimeout(t);},[refusal]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{
  if(!scope||!identity)return;planRound(retries.current,`${key}:${identity.safe_tx_hash}:${refresh}`);let alive=true,retry:ReturnType<typeof setTimeout>|undefined;const controller=new AbortController();const deadline=setTimeout(()=>controller.abort(),STATUS_READ_MS);const round=rounds.begin();
  // A re-read of the same wallet keeps the last answer on screen until the next one lands. Another wallet or transaction starts clean.
  const readKey=`${key}:${identity.safe_tx_hash}`;if(lastReadKey.current!==readKey){lastReadKey.current=readKey;readFailing.current=false;setRead(null);setPlan(null);}if(!readFailing.current){setPlanFailed(false);setError(null);}setLoading(true);
  (async()=>{
   const kept=reusableFunding(lastFunding.current,key,Date.now(),fundsRecheckMs(read?.status));
   const [status,review,funding,guard]=await Promise.all([readSetupStatus(scope.chain,token,controller.signal,scope),getReviewedBatchStatus(identity),kept?Promise.resolve(kept):readSafeFunding(scope).then(value=>{lastFunding.current={key,at:Date.now(),value};return value;},e=>{if(balanceUnread(e))return null;throw e;}),readProtection(scope).catch(()=>null)]);
   // The balance is the slowest read: when only that one fails, the rest still counts and it is asked again in the next
   // round. A setup already seen ready keeps its last balance, as after any failed read.
   if(!alive)return;setRead(before=>({status,review,funding:funding??(readySeen.current===key?before?.funding??null:null),protection:guard}));
   if(protection){const asked=enableGuard.askedNow();const current=await boundedPlan(protection.plan(context));if(!alive)return;if(!guardianPlanMatches(current,scope))throw new Error('The funding plan belongs to another scope or has incomplete amounts.');busyWait.over();setPlan(current);lastEnableByKey.set(key,current.lastEnable);enableGuard.reconcile(current,asked);}
   // The ref turns last: a render between these updates still sees the read failing, never an enable error.
   if(readFailing.current){setPlanFailed(false);setError(null);readFailing.current=false;}
  })().catch(e=>{if(alive){if(busyWait.waits(e,key)){retry=setTimeout(()=>setPlanRetry(n=>n+1),PLAN_RETRY_MS);return;}readFailing.current=true;setError((e as Error).message);setPlanFailed(true);retry=retryPlan(retries.current,setPlanRetry);}}).finally(()=>{clearTimeout(deadline);if(alive)setLoading(false);round.end();});
  return()=>{alive=false;round.drop();controller.abort();clearTimeout(deadline);clearTimeout(retry);};
 },[key,identity?.safe_tx_hash,refresh,token,protection,planRetry]);
 // The agent's wallet can't pay the protection wallet's fees (route operator_recovery): protection is off until it is
 // topped up, so the setup is not ready and the funding card for the agent's wallet shows instead of Ready.
 const operatorShort=plan?.route==='operator_recovery'&&!!plan.operatorFunding&&plan.lastEnable!=='pending'&&plan.lastEnable!=='unknown';
 const ready=!!scope&&!!identity&&!!read&&!!read.funding&&!operatorShort&&setupReady(scope,read.status,identity,read.review,read.funding,read.protection);
 useEffect(()=>{
  setPrompt(null);if(!ready||!scope||!context.source||!protection?.bridgeEligibility)return;let alive=true;let timer:ReturnType<typeof setTimeout>|undefined;
  protection.bridgeEligibility(context.source,scope).then(result=>{if(!alive)return;setPrompt(bridgePrompt(context.source!,scope,result));const delay=Date.parse(result.expiresAt)-Date.now();if(Number.isFinite(delay)&&delay>0)timer=setTimeout(()=>setPrompt(null),Math.min(delay,2147483647));}).catch(()=>{});
  return()=>{alive=false;if(timer)clearTimeout(timer);};
 },[ready,key,context.source,protection,refresh]);
 const enable=()=>enableGuard.enable(plan,setPlan);
 // F1: the shown plan is read again at its expiry (plan only, not the whole setup read), like Settings › Protection.
 const readPlan=async()=>{if(!scope||!protection)return false;const asked=enableGuard.askedNow();try{const current=await boundedPlan(protection.plan(context));if(!guardianPlanMatches(current,scope))return false;setPlan(current);enableGuard.reconcile(current,asked);return true;}catch{return false;}};
 const planStale=useGuardianPlanFresh({plan,active:!!protection&&!ready&&!busy&&!loading,read:readPlan});
 // A press on a later visit (the fees card or Turn on protection after setup): its wait shows on the protection step,
 // never as "Finishing your setup." (issue 321). Display only; the request and its checks are the same.
 const pressedLater=useRef<string|null>(null);
 const enableByOwner=()=>{if(afterSetup)pressedLater.current=key;return enableGuard.enable(plan,setPlan,true);};
 const [savingBackup,setSavingBackup]=useState(false);
 // Protection turns on by itself after the setup runs, through the same guard as the click.
 // Only when the plan is available, matches this wallet (read path) and the Safe pays through the top-up permission the
 // setup granted, or the guardian already has gas. Never from the operator wallet, never over a pending/unknown/refused
 // request this page didn't send, never on a host that can't run the watchdog. The guard's own re-read refuses a changed
 // revision. Anything else keeps the explicit screen.
 const protectionStatus=read?.status.protection?.status;
 const activeSeen=useRef(false);
 // First setup is over for this wallet when setup was seen ready on this page, or when the first plan this page read
 // already said a confirmed enable: the owner came back later (Overview, Needs you, a reload), so a short protection
 // wallet is a fees card at once. Only an enable confirmed while this page is open (setup's own) keeps Finishing while
 // the status catches up.
 const readySeen=useRef<string|null>(null);
 if(ready)readySeen.current=key;
 const openedConfirmed=useRef<Record<string,boolean>>({});
 if(plan&&scope&&guardianPlanMatches(plan,scope)&&!(key in openedConfirmed.current))openedConfirmed.current[key]=plan.lastEnable==='confirmed';
 const afterSetup=readySeen.current===key||openedConfirmed.current[key]===true;
 const direct=useFundDirectly(key,plan);
 const {bySetup,autoActive,sentByUs,planPays,planRunning,planPhase,planStop,holding,checkPlanAgain,lowerFeesWait}=useProtectionAuto({plan,key,held:enableGuard.held,protectionStatus,byPressOnly:holdAutoStart(read?.status.protection)||direct.open,pending,busy,loading,error,enable,recheck,recheckByItself,afterSetup});
 const restart=useRestartCard(key,read?.status.protection,sentByUs);
 // Waiting for the watchdog's first healthy cycle is the normal running state, not a card of its own.
 // Once protection was turned on, a watchdog that hasn't reported yet is still finishing.
 // Until the next plan lands after a new transaction, the last one on this network still counts.
 const lastEnable=plan?plan.lastEnable:lastEnableByKey.get(key);
 // The status and protection are read side by side. When the first healthy check lands between the two answers, the status
 // says on and protection's answer is a moment older: only that one is read again, until it agrees or the minute is over.
 // Ready still needs both answers.
 const catchingUp=!!scope&&!!read&&!ready&&!operatorShort&&protectionStatus==='healthy'&&!protectionReady(scope,read.status,read.protection);
 const [catchUpLong,setCatchUpLong]=useState(false);
 useEffect(()=>{
  if(!catchingUp||!scope)return;setCatchUpLong(false);let alive=true,asking=false;
  const ask=setInterval(()=>{if(asking)return;asking=true;
   // Taken over only when it settles the wait, so an answer that arrives late never replaces a newer one.
   readProtection(scope).then(p=>{if(alive)setRead(r=>r&&protectionReady(scope,r.status,p)?{...r,protection:p}:r);}).catch(()=>{/* asked again */}).finally(()=>{asking=false;});},PROTECTION_RECHECK_MS);
  const end=setTimeout(()=>{clearInterval(ask);setCatchUpLong(true);},PROTECTION_CATCH_UP_MS);
  return()=>{alive=false;clearInterval(ask);clearTimeout(end);};
 },[catchingUp,key]); // eslint-disable-line react-hooks/exhaustive-deps
 // Everything else is there and only the balance is missing: the list stays, and one round follows the other until it is read.
 const balanceMissing=!!scope&&!!read&&!read.funding&&!operatorShort&&protectionStatus==='healthy'&&protectionReady(scope,read.status,read.protection);
 const [balanceLong,setBalanceLong]=useState(false);
 useEffect(()=>{
  if(!balanceMissing)return;setBalanceLong(false);
  const ask=setInterval(recheckByItself,PROTECTION_RECHECK_MS),end=setTimeout(()=>{clearInterval(ask);setBalanceLong(true);},FINISHING_LONG_MS);
  return()=>{clearInterval(ask);clearTimeout(end);};
 },[balanceMissing,key]); // eslint-disable-line react-hooks/exhaustive-deps
 // The page's own saved request counts too: a new mount reads it before the plan says confirmed. So does a Finishing
 // wait already showing for this network (a setup-funded guardian never says confirmed): a new mount whose first read is
 // busy keeps that wait, still bounded by FINISHING_LONG_MS from when it first showed.
 const awaitingReport=protectionStatus==='watchdog_unverified'&&(pending||lastEnable==='confirmed'||lastEnable==='pending'||finishingSinceByKey.has(key));
 // A failed enable is remembered for its plan revision, since every re-read clears the error; the list never
 // re-claims "finishing" for a revision that failed here. And the list is bounded: after FINISHING_LONG_MS the protection
 // card (Check again) shows instead. A changed plan revision or another wallet starts over.
 const failedRevision=useRef<string|null>(null);
 // A failed read is not a failed enable: only the enable's own error marks the revision.
 if(error&&plan?.revision&&!readFailing.current)failedRevision.current=plan.revision;
 const enableFailedHere=!!plan?.revision&&failedRevision.current===plan.revision;
 const [finishingLong,setFinishingLong]=useState(()=>finishedLong(key));
 useEffect(()=>{setFinishingLong(finishedLong(key));},[key]);
 useEffect(()=>{const r=plan?.revision,s=finishingSinceByKey.get(key);if(!r||!s)return;if(!s.revision){s.revision=r;finishingSinceByKey.set(key,s);return;}if(s.revision!==r){finishingSinceByKey.delete(key);setFinishingLong(false);}},[key,plan?.revision]);
 // A transfer on its way keeps the list only for a while; then the card shows it, with Check again.
 const stuck=usePendingStuck(plan);
 // A watchdog that didn't start is not finishing: no list, no 4 s re-checks, the card with Try again instead.
 const startFailed=plan?.watchdog_start_failed===true;
 const {starting,startAgain,startWords}=useStartAgain({context,protection,plan,recheck});
 // While Orbit waits on the watchdog it answers a plan read with "busy"; a failed re-read keeps that wait (still bounded).
 const reportWait=awaitingReport&&(!error||readFailing.current);
 // Orbit waits for an earlier top-up: its words show instead of the list, and the list's time starts over afterwards.
 const topUpWait=topUpWaitWords(plan)!==null;
 useEffect(()=>{if(topUpWait||lowerFeesWait){finishingSinceByKey.delete(key);setFinishingLong(false);}},[topUpWait,!!lowerFeesWait,key]); // eslint-disable-line react-hooks/exhaustive-deps
 const autoRunning=(!error||reportWait)&&!enableFailedHere&&!finishingLong&&!topUpWait&&!lowerFeesWait&&!operatorShort&&!stuck&&!startFailed&&!checksEnded(plan)&&!refusal?.changed&&protectionStatus!=='unsupported_host'&&plan?.lastEnable!=='refused'
  &&(reportWait||openTransfer(plan)||autoActive||planRunning||holding||bySetup||awaitingReport||(sentByUs&&(busy||pending||protectionStatus==='watchdog_unverified'||plan?.lastEnable==='pending'||plan?.lastEnable==='confirmed'))||(!plan&&!planFailed&&(loading||!read)));
 // After finishing, "Fund your Orbit wallet." waits for money by itself (or "I'll add funds later"), then Done.
 const fundLaterKey=`orbit:setup-fund-later:${key}`;
 const [fundLater,setFundLater]=useState(()=>{try{return sessionStorage.getItem(fundLaterKey)==='yes';}catch{return false;}});
 const [freshFunding,setFreshFunding]=useState<SafeFundingRead|null>(null),[fundsSeenAt,setFundsSeenAt]=useState<string|null>(null),[fundsReadFailed,setFundsReadFailed]=useState(false),[fundsPressed,setFundsPressed]=useState(false);const fundsRounds=useRounds();
 const fundsPoll=useRef<()=>void>(()=>{}),checkFunds=()=>{setFundsPressed(true);fundsRounds.ask(()=>fundsPoll.current());};
 const funding=freshFunding??read?.funding??null;
 const walletFunded=!!funding&&Array.isArray(funding.balances)&&funding.balances.some(b=>/^\d+$/.test(b.raw)&&BigInt(b.raw)>0n);
 const waitingForFunds=ready&&!walletFunded&&!fundLater;
 useEffect(()=>{
  if(!waitingForFunds||!scope)return;let alive=true,open:{drop:()=>void}|undefined;setFundsPressed(false);
  const poll=()=>{if(typeof document!=='undefined'&&document.hidden)return;const round=fundsRounds.begin();open=round;void readSafeFunding(scope).then(f=>{if(alive){setFreshFunding(f);setFundsReadFailed(false);setFundsSeenAt(new Date().toLocaleTimeString());}}).catch(()=>{if(alive){setFundsReadFailed(true);setFundsSeenAt(new Date().toLocaleTimeString());}}).finally(()=>{if(alive)setFundsPressed(false);round.end();});};
  fundsPoll.current=poll;
  // Coming back to this tab (after sending from a wallet app or an exchange) checks at once, so
  // the money is seen without waiting out a whole check interval. One read per return; the pace itself is unchanged.
  const back=()=>{if(typeof document!=='undefined'&&!document.hidden)fundsRounds.ask(poll);};
  if(typeof document!=='undefined')document.addEventListener('visibilitychange',back);
  poll();const t=setInterval(()=>fundsRounds.ask(poll,true),fundsRecheckMs(read?.status));return()=>{alive=false;open?.drop();clearInterval(t);if(typeof document!=='undefined')document.removeEventListener('visibilitychange',back);};
 },[waitingForFunds,key,fundsRecheckMs(read?.status)]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{
  if(ready){finishingSinceByKey.delete(key);return;}if(!autoRunning)return;
  let s=finishingSinceByKey.get(key);if(!s){s={since:Date.now(),revision:plan?.revision};finishingSinceByKey.set(key,s);}
  const t=setTimeout(()=>setFinishingLong(true),Math.max(0,s.since+FINISHING_LONG_MS-Date.now()));return()=>clearTimeout(t);
 },[autoRunning,ready,key]); // eslint-disable-line react-hooks/exhaustive-deps
 // While protection turns on, check again by itself every few seconds until the watchdog reports healthy.
 useEffect(()=>{if(ready||!autoRunning||(!sentByUs&&!bySetup&&!awaitingReport)||(!!error&&!reportWait))return;const t=setInterval(recheckByItself,PROTECTION_RECHECK_MS);return()=>clearInterval(t);},[ready,autoRunning,sentByUs,bySetup,error,awaitingReport,reportWait]); // eslint-disable-line react-hooks/exhaustive-deps
 if(!scope||!identity)return <SetupReview context={context} live={live} identity={identity} onIdentity={onIdentity} transport={transport} onVerified={recheck} finishingNext quietUntilKnown/>;
 if(read&&!exactExecution(read.review,identity,scope)||read&&!read.review.local_root_active)return <SetupReview context={context} live={live} identity={identity} onIdentity={onIdentity} transport={transport} onVerified={recheck} finishingNext/>;
 if(read?.status.recovery_backup&&backupHoldsSetup(read.status.recovery_backup))return <RecoveryBackup onSaved={recheck}/>;
 // Asked after setup. The finished screen offers it; Save backup opens the backup screen and comes back.
 if(savingBackup)return <RecoveryBackup onSaved={()=>{setSavingBackup(false);recheck();}}/>;
 // A re-check clears the last read for a moment; the list stays up through it once the setup was seen active.
 if(read&&exactExecution(read.review,identity,scope)&&read.review.local_root_active)activeSeen.current=true;
 // This view only opens once Orbit reports the setup locally active, so before the first read the list already stands.
 // After a reload, nothing is claimed before the first read lands; the first heading is the real one.
 if(!read&&!activeSeen.current)return <QuietChecking chain={scope.chain} onCheck={byItself=>byItself?recheckByItself():recheck()}/>;
 // Protection that ran here before and needs a restart is a card of its own, never "Finishing your setup." (N6).
 if(!ready&&protection&&read?.status.protection&&restart.show)return <ProtectionRestartCard scope={scope} status={read.status.protection} onOn={recheck}/>;
 if(!ready&&lowerFeesWait)return <LowerFeesStop {...lowerFeesWait}/>;
 if(!ready&&(autoRunning||(catchingUp&&!catchUpLong)||(balanceMissing&&!balanceLong))&&pressedLater.current!==key&&!restart.seen&&(activeSeen.current||!read))return <FinishingList activated protection="active"/>;
 // Some balances weren't read and none that was holds money: whether there is money isn't known, so nobody is asked to send any.
 const unread=unreadBalances(funding?.missing);
 if(ready&&!walletFunded&&!fundLater&&unread)return <section className="wz-stop" data-stop="funds-unread"><h2 className="wz-h">Orbit can’t check your balance right now.</h2>
  <p className="wz-lede" role="status">{unread} This page moves on by itself once Orbit can read it. <button type="button" className="wz-text-link" disabled={fundsPressed} onClick={checkFunds}>{fundsPressed?'Checking…':'Check now'}</button></p>
  <button type="button" className="wz-primary" onClick={()=>{setFundLater(true);try{sessionStorage.setItem(fundLaterKey,'yes');}catch{/* this visit only */}}}>Continue</button></section>;
 // Adding a network funds the new wallet the same way as first setup, before its done screen.
 if(ready&&!walletFunded&&!fundLater)return <FundingDestination title={context.source?`Fund your Orbit wallet on ${fundingChainName(scope.chain).replace(/ mainnet$/,'')}.`:"Fund your Orbit wallet."} description={fundingWords(scope.chain).description} note={fundingWords(scope.chain).note} address={scope.address} chain={scope.chain} label="Orbit wallet"
  status={<>{fundsWaitLine(fundsSeenAt,fundsReadFailed||funding?.available===false)} <button type="button" className="wz-text-link" disabled={fundsPressed} onClick={checkFunds}>{fundsPressed?'Checking…':'Check now'}</button></>}>
  {safeHomeUrl(scope.chain,scope.address)&&<p className="wz-small"><a className="wz-text-link" href={safeHomeUrl(scope.chain,scope.address)!} target="_blank" rel="noopener noreferrer">Check this address in the Safe app</a></p>}
  <p className="wz-small"><button type="button" className="wz-text-link" onClick={()=>{setFundLater(true);try{sessionStorage.setItem(fundLaterKey,'yes');}catch{/* this visit only */}}}>I’ll add funds later</button></p>
 </FundingDestination>;
 if(ready)return <SetupCompletion unread={unread} scope={scope} source={context.source} prompt={prompt} navigate={navigate} onAddChain={onAddChain} backupOpen={backupAskedAfterSetup(read?.status.recovery_backup)} backupSaved={read?.status.recovery_backup?.saved_by_user===true} protectionOn={read?.status.protection?.status==='healthy'} onSaveBackup={()=>setSavingBackup(true)}/>;
 // A failed HTTP response does not prove the backend refused before sending.
 // Only a reconciled typed refusal may offer another funding route.
 const refusedTransfer=!!error&&!pending&&plan?.lastEnable==='refused'&&plan.route==='operator_native'&&!plan.earlier_top_up;
 if(direct.open&&plan)return <ProtectionDirectFund plan={plan} loading={loading} onCheck={recheck} onTurnOn={direct.stop}/>;
 if(planPays&&planPhase==='failed')return <Trouble sentence={planStop==='ended'?PLAN_ENDED:planStop==='line_failed'?PLAN_LINE_FAILED:PLAN_RUN_STOPPED} primary={{label:'Check again',onClick:checkPlanAgain,disabled:loading}}/>;
 // A failed plan read is not a failed step: the step line shows only for the enable's own error (issue 329). While its
 // retry is in flight the step reads quietly instead of "couldn't be read".
 return <><div aria-live="polite">{error&&!readFailing.current&&!topUpWait&&<><p className="wz-lede" role="alert">{refusedTransfer?'The transfer from your agent’s wallet was refused before sending. Nothing was sent.':error===STEP_MAYBE?STEP_MAYBE:'That step did not complete. Nothing was sent twice.'}</p>{refusedTransfer&&<button className="wz-primary" onClick={direct.start}>Fund the protection wallet directly</button>}</>}{loading&&<p role="status">Reading exact execution and protection…</p>}</div>{protection?<GuardianPlanView startWords={startWords} stale={planStale} attemptedHere={enableGuard.attemptedHere} updated={enableGuard.updated} plan={plan} planState={planFailed&&!loading?'failed':'loading'} busy={busy||loading||starting} sending={busy||starting} onStartAgain={()=>void startAgain()} pending={pending} refusal={refusal} onEnable={()=>void enableByOwner()} onCheck={()=>{enableGuard.checkAgain();recheck();}} onResend={()=>void enableGuard.enable(plan,setPlan,true,true)} protectionStatus={read?.status.protection?.status} protectionReason={read?.status.protection?.reason} onOpenConsole={()=>navigate({page:'home',scope})}/>:<section className="wz-stop" data-stop="watchdog-plan" data-adapter="missing"><h2 className="wz-h">Protection can’t be enabled from this page.</h2><p className="wz-lede" role="status">Ask your agent to enable the watchdog, or reload and try again.</p><button className="wz-primary" onClick={()=>window.location.reload()}>Reload</button></section>}</>;
}

/** What to send to the Orbit wallet. The agent can only use tokens, so plain gas sent there would sit
 *  unused (no package can wrap it); the wrapped token is named instead. */
export function fundingWords(chain:string):{description:string;note:string}{
 const [native,wrapped]=chain==='hyperevm'?['HYPE','WHYPE']:['ETH','WETH'];
 return {description:`Send USDC, ${wrapped} or another supported token to your Orbit wallet, from any wallet or exchange. Orbit can only use them within the rules you approved, and you can withdraw them at any time.`,
  note:`Send wrapped ${native} (${wrapped}). Your agent can’t use plain ${native} sent here.`};
}

/** Protection that turns on by itself shared by the setup page and the settings-only
 *  add-network page: the guard enables when the setup already pays the guardian or it has gas; the
 *  approved spending plan is run when it pays the guardian; nothing is ever sent from the operator wallet by itself. */
function useProtectionAuto({plan,key,protectionStatus,byPressOnly,held,pending,busy,loading,error,enable,recheck,recheckByItself,afterSetup}:{plan:GuardianFundingPlan|null;key:string;
 protectionStatus?:string;/** Turned off by the person, stuck, or not read yet: nothing here starts or pays by itself. */byPressOnly:boolean;/** The owner checked again after a refusal: turning on waits for their click. */ held:boolean;pending:boolean;busy:boolean;loading:boolean;error:string|null;enable:()=>Promise<unknown>|void;recheck:()=>void;/** A timer's turn: nothing while a round is still open. */recheckByItself:()=>void;
 /** First setup was seen complete: only then does a confirmed enable hold the automatic step back. */afterSetup:boolean}){
 // The server's own field decides and the route must agree (defence in depth): never from the operator wallet; null, absent or
 // "spending_plan" keep the explicit screen.
 const autoRoute=!!plan&&plan.available&&(plan.already_approved_by==='setup_permission'||plan.already_approved_by==='nothing_to_send')
  &&(plan.route==='safe_permission'||plan.route==='already_funded');
 const autoSent=useRef<string|null>(null);
 // Each try reads the plan again and sends only for the revision it was made for. When every read brings a new revision,
 // nothing is sent and the next try is due at once: from the second one on, tries keep the pace of the page's other re-reads.
 const autoTries=useRef(0),autoDue=useRef(0),[autoTurn,setAutoTurn]=useState(0);
 // One request per wallet and network: a second network added in the same page session starts afresh and turns on by itself.
 const autoKey=useRef(key);
 // Protection on: the next stop starts afresh.
 useEffect(()=>{if(protectionStatus==='healthy')clearAutoStart(key);},[key,protectionStatus]);
 if(autoKey.current!==key){autoKey.current=key;autoSent.current=null;autoTries.current=0;autoDue.current=0;}
 const sentByUs=!!plan&&autoSent.current!==null;
 const priorRequest=!!plan&&(plan.lastEnable==='pending'||plan.lastEnable==='unknown'||plan.lastEnable==='refused');
 // Gas that arrived through the spending plan (already_funded + nothing_to_send) sends nothing and
 // needs no consent, so an earlier refusal (waiting for that gas) never holds it back; a request in flight still does.
 const nothingToSend=!!plan&&plan.route==='already_funded'&&plan.already_approved_by==='nothing_to_send';
 const inFlight=!!plan&&(plan.lastEnable==='pending'||plan.lastEnable==='unknown');
 // The plan's reply while it waits for lower costs, and the owner's way to a new plan. The press ends the approval, so another
 // one may cover the same top-up on the next read: nothing that sends starts by itself until the new plan is approved or let
 // go and a read made after that is in.
 const [waits,setWaits]=useState<unknown>(null);
 const doneAt=useRef<number|null>(null);
 const nextPlan=useNewPlan(key,()=>{doneAt.current=planReads;setWaits(null);checkPlanAgain();});
 useEffect(()=>{
  if(nextPlan.hold==='done'&&!loading&&plan&&(readBegan.get(plan)??0)>(doneAt.current??planReads))nextPlan.release();
 },[nextPlan.hold,plan,loading]); // eslint-disable-line react-hooks/exhaustive-deps
 // After a failed watchdog start only the owner's Try again starts it again: each failed start writes a new revision,
 // and re-sending on every revision would start the watchdog over and over with no click.
 const autoEligible=autoRoute&&(nextPlan.hold==='no'||nothingToSend)&&!isReplacement(plan)&&!byPressOnly&&!held&&protectionStatus!=='unsupported_host'&&!error&&plan.lastEnable!=='watchdog_start_failed'&&plan.watchdog_start_failed!==true&&(nothingToSend?!inFlight:!priorRequest&&!refusedEnable(plan));
 // The owner's setup approval covers protection; Orbit turns it on itself, so the page sends nothing
 // and shows it turning on. Fees that moved past that approval bring the explicit step back.
 // (Only words, so a status not read yet doesn't hold it back; one that says turned off or stuck does.)
 const bySetup=!!plan&&!isReplacement(plan)&&!(byPressOnly&&protectionStatus!==undefined)&&plan.already_approved_by==='setup_approval'&&plan.outside_setup_approval!==true&&protectionStatus!=='unsupported_host';
 useEffect(()=>{
  // A start this browser already sent (another tab, or an earlier mount of this page) counts as this page's own.
  const elsewhere=readAutoStart(key);
  if(!plan||!autoEligible||pending||busy||loading||autoSent.current===plan.revision||elsewhere?.revision===plan.revision)return;
  const sentBefore=autoSent.current!==null||elsewhere!==null;
  // Once protection was turned on, a watchdog that hasn't reported yet is waited for, never turned on again: the plan
  // revision moves on every read while it waits, and each new revision would otherwise send another request.
  // Only a watchdog that stopped after an earlier enable (a reboot, a crash; needs_watchdog) is started again: one
  // request from this page, then the same wait. Any other state after a confirmed enable sends nothing by itself.
  if(protectionStatus==='watchdog_unverified'&&(plan.lastEnable==='confirmed'||sentBefore))return;
  if(plan.lastEnable==='confirmed'&&(sentBefore||protectionStatus!=='needs_watchdog'))return;
  const early=autoDue.current-Date.now();
  if(early>0){const t=setTimeout(()=>setAutoTurn(n=>n+1),early);return()=>clearTimeout(t);}
  autoTries.current+=1;if(autoTries.current>=2)autoDue.current=Date.now()+WAITING_GAS_RECHECK_MS;
  autoSent.current=plan.revision;void enable();
 },[key,plan?.revision,plan?.lastEnable,autoEligible,pending,busy,loading,protectionStatus,autoTurn]); // eslint-disable-line react-hooks/exhaustive-deps
 // The approved spending plan pays the guardian. The page runs the plan, then
 // reads again: a funded guardian reads "nothing_to_send" and the guard above turns protection on. Enable is never sent
 // while the plan still pays. Orbit answers 200 even when nothing was paid, so the guardian line is
 // read: a refusal or a failed line stops with a plain sentence; a line still on its way is run again on a slow schedule
 // (never once per read: the guardian revision can change on every read), at most PLAN_RUN_MAX times.
 const planAttempts=useRef(0);
 const [planPhase,setPlanPhase]=useState<'idle'|'running'|'waiting'|'failed'>('idle');
 // Why the loop stopped decides the sentence: tries spent (can recover), the plan ended, or the line failed.
 const [planStop,setPlanStop]=useState<'tries'|'ended'|'line_failed'>('tries');
 // After the plan reports the guardian paid, a balance read that hasn't caught up is read again (twice) before
 // any operator-paid Enable screen could show, so one click can't pay the guardian twice.
 const sentHold=useRef(0);
 const planMounted=useRef(true),planRunRound=useRef(0),planTimer=useRef<ReturnType<typeof setTimeout>|undefined>(undefined);
 useEffect(()=>{planMounted.current=true;return()=>{planMounted.current=false;clearTimeout(planTimer.current);};},[]);
 useEffect(()=>{planRunRound.current+=1;clearTimeout(planTimer.current);planAttempts.current=0;sentHold.current=0;setWaits(null);setPlanPhase('idle');},[key]);
 // An earlier refused Enable doesn't hold the plan back (a plan run is not an Enable retry); a request still in
 // flight or unknown does.
 const enableInFlight=!!plan&&(plan.lastEnable==='pending'||plan.lastEnable==='unknown');
 const planPays=!!plan&&!byPressOnly&&plan.available&&plan.already_approved_by==='spending_plan'&&protectionStatus!=='unsupported_host'&&!enableInFlight&&!error;
 const planRunning=planPays&&planPhase!=='failed';
 const lowerFeesWait=nextPlan.plan||planRunning&&waits?{waits,next:nextPlan}:null;
 useEffect(()=>{
  if(!plan||!planPays||planPhase!=='idle'||pending||busy||loading||nextPlan.active.current)return;
  if(planAttempts.current>=PLAN_RUN_MAX){setPlanStop('tries');setPlanPhase('failed');return;}
  planAttempts.current+=1;setPlanPhase('running');
  const chain=plan.scope.chain,round=planRunRound.current;
  // The run outlives this effect (it re-runs as the phase changes); only a new wallet or an unmount drops its answer.
  consoleCall<unknown>('run_funding_plan',{}).then(reply=>{
   if(!planMounted.current||round!==planRunRound.current)return;
   // Asked for a new plan meanwhile: this answer is about the plan that ended.
   if(nextPlan.active.current){setPlanPhase('idle');return;}
   const outcome=planRunOutcome(reply,chain);
   // The agent asked for a new plan while this one waited: what Orbit says now counts, not that the old one ended.
   const replaced=!!waits&&(reply as {status?:string}|null)?.status==='awaiting_approval';
   const wait=outcome==='continue'&&lowerFeesOn(reply,chain);
   setWaits(wait?reply:null);
   // A check while costs are too high is not a try.
   if(wait)planAttempts.current-=1;
   if(!replaced&&(outcome==='ended'||outcome==='line_failed')){setPlanStop(outcome);setPlanPhase('failed');return;}
   if(outcome==='sent')sentHold.current=2;
   recheck();setPlanPhase('waiting');
   planTimer.current=setTimeout(()=>{if(planMounted.current&&round===planRunRound.current)setPlanPhase('idle');},PLAN_RUN_EVERY_MS);
  },e=>{
   if(!planMounted.current||round!==planRunRound.current)return;
   // Another run holds the plan (the agent, a reload, another tab): keep waiting on the same schedule.
   if(planBusy(e)){setPlanPhase('waiting');planTimer.current=setTimeout(()=>{if(planMounted.current&&round===planRunRound.current)setPlanPhase('idle');},PLAN_RUN_EVERY_MS);return;}
   setPlanStop('tries');setPlanPhase('failed');
  });
 },[planPays,planPhase,pending,busy,loading,nextPlan.busy]); // eslint-disable-line react-hooks/exhaustive-deps
 const checkPlanAgain=()=>{clearTimeout(planTimer.current);planAttempts.current=0;setPlanPhase('idle');recheck();};
 // While protection isn't on, the step reads the plan again by itself, so gas that arrives (nothing_to_send)
 // turns protection on above with no reload and no click. A status Orbit couldn't read (`unknown`) is asked for again as
 // well: the step would otherwise keep that one answer and wait on it.
 const notOn=protectionStatus==='needs_funding'||protectionStatus==='needs_watchdog'||protectionStatus==='watchdog_unverified'||protectionStatus==='watchdog_stuck'||protectionStatus==='unknown';
 const topUpWait=topUpWaitWords(plan)!==null;
 useEffect(()=>{if(!plan||(!notOn&&!topUpWait)||busy)return;const t=setInterval(recheckByItself,topUpWait?TOP_UP_WAIT_RECHECK_MS:WAITING_GAS_RECHECK_MS);return()=>clearInterval(t);},[!!plan,notOn,topUpWait,busy]); // eslint-disable-line react-hooks/exhaustive-deps
 const holding=!planPays&&sentHold.current>0&&!!plan&&plan.already_approved_by!=='setup_permission'&&plan.already_approved_by!=='nothing_to_send';
 useEffect(()=>{
  if(!holding||loading)return;
  const t=setTimeout(()=>{sentHold.current-=1;recheck();},PROTECTION_RECHECK_MS);
  return()=>clearTimeout(t);
 },[holding,loading,plan?.revision]); // eslint-disable-line react-hooks/exhaustive-deps
 // What the guard above holds back on its own (after a confirmed enable, anything but a stopped watchdog): the page
 // never says it is turning protection on while it sends nothing, so the card shows at once instead.
 // During first setup the enable that setup itself confirmed is not "earlier": a protection status that hasn't caught up with
 // the guardian's funding yet (needs_funding for a few seconds) keeps Finishing, as before the follow-up, not a fees card.
 const autoHeld=afterSetup&&!!plan&&plan.lastEnable==='confirmed'&&protectionStatus!=='needs_watchdog';
 const autoActive=autoEligible&&(sentByUs||!autoHeld);
 return {bySetup,autoEligible,autoActive,sentByUs,planPays,planRunning,planPhase,planStop,holding,checkPlanAgain,lowerFeesWait};
}

/** How often, and how many times, the page runs a spending plan whose guardian line is still on its way. */
export const PLAN_RUN_EVERY_MS=45000;
export const PLAN_RUN_MAX=8;
export const PLAN_RUN_STOPPED='Protection is waiting for your spending plan to pay its network fees. Check again in a few minutes, or ask your agent.';
/** The plan was refused, stopped or expired; only a new plan helps. */
export const PLAN_ENDED='Your spending plan has ended. Ask your agent for a new one.';
export const PLAN_LINE_FAILED='The network fees for protection couldn’t be sent. Ask your agent to check your spending plan.';
/** What a run_funding_plan reply means for this network's guardian line (or, adding a network, its gas line). */
export function planRunOutcome(reply:unknown,chain:string,kind:'guardian'|'gas_route'='guardian'):'ended'|'line_failed'|'sent'|'continue'{
 const r=reply as {refused?:unknown;status?:unknown;networks?:{chain?:string;lines?:{kind?:string;state?:{state?:string}|null}[]}[]}|null;
 if(!r||typeof r!=='object')return 'continue';
 if(r.refused||r.status==='stopped'||r.status==='expired')return 'ended';
 const state=r.networks?.find(n=>n.chain===chain)?.lines?.find(l=>l.kind===kind)?.state?.state;
 // `ended`: Orbit stopped the gas move for good because the owner sends it (maybe from another page).
 return state==='failed'||state==='ended'?'line_failed':state==='sent'||state==='not_needed'?'sent':'continue';
}
/** Where the plan's gas move to `chain` stands, before the owner could be asked to pay it instead. Orbit saves "attempted"
 *  before it sends, so `nothing_out` (no such line, still waiting, or failed) is Orbit's own word that nothing is on its way. */
export function gasMoveState(plan:unknown,chain:string):'nothing_out'|'on_its_way'|'sent'|'unknown'{
 const p=plan as {networks?:{chain?:string;lines?:{kind?:string;state?:{state?:string}|null}[]}[]}|null;
 if(!p||typeof p!=='object'||!Array.isArray(p.networks))return 'unknown';
 const line=p.networks.find(n=>n.chain===chain)?.lines?.find(l=>l.kind==='gas_route');
 if(!line)return 'nothing_out';
 switch(line.state?.state){
  case 'sent':case 'not_needed':return 'sent';
  case 'attempted':return 'on_its_way';
  case 'waiting':case 'failed':case 'ended':case undefined:return 'nothing_out';
  default:return 'unknown';
 }
}
type HandedNetwork={chain?:string;by_hand?:unknown;by_hand_unread?:unknown;may_still_arrive?:unknown;lines?:{kind?:string;state?:{state?:string}|null}[]};
const handedNetwork=(plan:unknown,chain:string)=>(plan as {networks?:HandedNetwork[]}|null)?.networks?.find?.(n=>n.chain===chain);
/** Orbit's word that the owner sends the fees on `chain` and Orbit sends none there. Only this, or a fresh `ended` from
 *  Orbit, opens the address: never a step that merely failed, nor a note about it that Orbit can't read (`by_hand_unread`). */
export const gasByHand=(plan:unknown,chain:string):boolean=>handedNetwork(plan,chain)?.by_hand===true;
/** Orbit can't read its own note about who sends the fees; some may be on their way, so it has to end its transfer first. */
export const gasByHandUnread=(plan:unknown,chain:string):boolean=>handedNetwork(plan,chain)?.by_hand_unread===true;
/** An earlier transfer Orbit no longer waits for can still arrive: a warning, never a block. */
export const gasMayStillArrive=(plan:unknown,chain:string):boolean=>gasByHand(plan,chain)&&handedNetwork(plan,chain)!.may_still_arrive===true;
/** The plan that hands the fees on `chain` back to Orbit, waiting for the owner's approval; only that approval ends the hold. */
export function handBackWaits(plan:unknown,chain:string):boolean{
 return (plan as {status?:string}|null)?.status==='awaiting_approval'&&gasByHand(plan,chain)
  &&handedNetwork(plan,chain)!.lines?.find(l=>l.kind==='gas_route')?.state?.state==='waiting';
}
/** The plan's digest, only when the plan itself moves fees to `chain`: Orbit refuses it otherwise. */
export function gasStepDigest(plan:unknown,chain:string):string|undefined{
 return handedNetwork(plan,chain)?.lines?.some(l=>l.kind==='gas_route')?(plan as {digest?:string}).digest:undefined;
}
/** What handing back stops: the other open steps of a plan that is running now, and whether protection's fees are among them. */
export function openBesides(plan:unknown,chain:string):{any:boolean;protection:boolean}{
 const p=plan as {status?:string;networks?:HandedNetwork[]}|null;
 if(p?.status!=='active')return {any:false,protection:false};
 const open=(p.networks??[]).flatMap(n=>(n.lines??[]).filter(l=>!(n.chain===chain&&l.kind==='gas_route')&&(!l.state?.state||l.state.state==='waiting'||l.state.state==='attempted')));
 return {any:open.length>0,protection:open.some(l=>l.kind==='guardian')};
}
/** Whether the setup status says that the owner sends the fees on `chain`; null when it doesn't say who does, or when enough
 *  has arrived (Orbit then ends the hold by itself, and setup goes on). */
export function statusSaysByHand(status:unknown,chain:string):boolean|null{
 const f=(status as {operator_funding?:{chain?:unknown;shortfall_wei?:unknown;gas_route_offer?:{by_hand?:unknown}|null}|null}|null)?.operator_funding;
 return f?.chain===chain&&f.shortfall_wei!=='0'&&f.gas_route_offer?f.gas_route_offer.by_hand===true:null;
}
/** The plan's Safe-paid top-up on Base is still to finish (waiting for the Safe's wait between swaps, or
 *  sending). Runs while it is open don't use up the page's tries: the gas move waits for it by design. */
export function planTopUpOpen(reply:unknown):boolean{
 const r=reply as {networks?:{chain?:string;lines?:{kind?:string;state?:{state?:string}|null}[]}[]}|null;
 const state=r?.networks?.find(n=>n.chain==='base')?.lines?.find(l=>l.kind==='safe_top_up')?.state?.state;
 return state==='waiting'||state==='attempted';
}
/** Orbit's typed word that the approved plan's gas move to `chain` only waits for its price (none for the
 *  moment, or no access to prices). Not while the plan's Safe-paid
 *  top-up on Base comes first: that takes longer than a price. */
export function planPriceWait(status:unknown,chain:string):boolean{
 const f=(status as {operator_funding?:{chain?:unknown;gas_route_offer?:{reason?:unknown;funding_plan?:unknown;funding_plan_top_up?:unknown}|null}|null}|null)?.operator_funding;
 const offer=f?.chain===chain?f.gas_route_offer:null;
 return (offer?.reason==='route_price_pending'||offer?.reason==='route_no_price')&&offer.funding_plan===true&&offer.funding_plan_top_up!==true;
}
/** Only the open page (or the agent) runs the plan again, every PLAN_RUN_EVERY_MS, so the line asks to keep the page open. */
export const PLAN_PRICE_WAIT='Orbit is waiting for a price and tries again by itself in a minute or two. You don’t need to do or send anything; just keep this page open.';
/** What the owner sends so the plan can move gas to `chain`: the gas move waits because the agent's wallet
 *  on its source network is short. Orbit's own figure and address (`source_funding` on the plan's step), or null. */
export interface SourceFunding {chain:string;address:string;shortfall_wei:string;amount:string}
export function planSourceShort(reply:unknown,chain:string):SourceFunding|null{
 const steps=(reply as {steps?:{id?:unknown;state?:unknown;source_funding?:unknown}[]}|null)?.steps;
 const f=Array.isArray(steps)?steps.find(s=>s?.id===`gas_route:${chain}`&&s.state==='waiting')?.source_funding as Partial<SourceFunding>|undefined:undefined;
 return f&&typeof f.chain==='string'&&typeof f.amount==='string'&&typeof f.address==='string'&&/^0x[0-9a-fA-F]{40}$/.test(f.address)&&/^\d+$/.test(f.shortfall_wei??'')&&BigInt(f.shortfall_wei!)>0n
  ?{chain:f.chain,address:f.address,shortfall_wei:f.shortfall_wei!,amount:f.amount}:null;
}
/** The owner's funding step for the source network, as on first setup: amount, network, address, and the
 *  send-from-wallet button. The plan goes on by itself once it arrives. */
export function SourceShortFund({funding,to}:{funding:SourceFunding;to:string}){
 const from=fundingChainName(funding.chain);
 return <FundingDestination title={`Add network fees on ${from}.`} description={`Your spending plan moves your agent’s network fees from ${from} to ${to}, and its wallet on ${from} needs a little more first. Send it from your own wallet and keep this page open; setup goes on once it arrives.`} address={funding.address} chain={funding.chain} label="Operator wallet" amount={funding.amount} status="Orbit checks again by itself.">
  <FundFromWalletWhenAvailable chain={funding.chain} to={funding.address} amount={funding.amount}/>
 </FundingDestination>;
}
/** How long the top-up may keep the page running the plan without using up its tries. */
export const PLAN_TOP_UP_PATIENCE_MS=30*60*1000;
/** Another run holds the plan (Orbit's typed code). */
export function planBusy(e:unknown):boolean{return refusalData(e)?.code==='plan_busy';}
/** The plan read was refused for good (a typed code, no retry, not busy), for example source_gas_short.
 *  The page shows the funding screen with its address and amount instead of reading again forever. */
export function planRefusedForGood(e:unknown):boolean{
 const d=refusalData(e) as {code?:unknown;retry?:unknown}|undefined|null;
 return typeof d?.code==='string'&&d.code!=='plan_busy'&&d.retry!==true;
}

/** How many times in a row Orbit may answer that the plan can't be worked out right now (a typed, retryable
 *  refusal such as gas_price_unavailable, PLAN_RUN_EVERY_MS apart) before the owner gets the send-it-yourself step. */
export const PLAN_UNREAD_MAX=2;
/** What a failed plan read means after `unworkedBefore` such answers in a row: `refused` for good, `busy`
 *  (another run holds the plan), `unread` (read again), or `unreadable` (stop reading). A read that never
 *  reached Orbit is `unread` and is not counted. */
export function planReadFailure(e:unknown,unworkedBefore:number):'refused'|'busy'|'unread'|'unreadable'{
 if(planRefusedForGood(e))return 'refused';
 if(planBusy(e))return 'busy';
 if(typeof refusalData(e)?.code!=='string')return 'unread';
 return unworkedBefore+1>=PLAN_UNREAD_MAX?'unreadable':'unread';
}
/** Orbit answered, with a typed refusal that may clear by itself. */
export function planUnworked(e:unknown):boolean{return typeof refusalData(e)?.code==='string'&&!planRefusedForGood(e)&&!planBusy(e);}

/** A plan whose last request was refused is never retried by itself. */
function refusedEnable(plan:GuardianFundingPlan|null):boolean{return plan?.lastEnable==='refused';}

/** A prompt the owner copies with one click, and sees that it did. */
function CopyPrompt({text}:{text:string}){
 const [copied,setCopied]=useState(false);
 return <button type="button" className="setup-prompt-box setup-prompt-copy" onClick={()=>{void navigator.clipboard?.writeText(text).then(()=>{setCopied(true);setTimeout(()=>setCopied(false),1600);}).catch(()=>{});}}>
  <span>“{text}”</span><span className="setup-prompt-state" aria-live="polite">{copied?'Copied':'Copy'}</span></button>;
}

export const FEES_CHECKING='Checking whether Orbit is already sending these network fees. You don’t need to send anything yet.';
/** The same line when an earlier transfer can still arrive: a warning before the owner pays, never a block. */
export const PLAN_FUND_MAY_ARRIVE="Orbit’s transfer of the network fees isn’t confirmed as arrived; it may still arrive or come back to your agent’s wallet. Ask your agent to check both networks before you send them yourself below.";

/** Said beside every way for Orbit to pay the protection wallet's fees while its address is shown. */
export const PROTECTION_ALREADY_SENT='If you’ve already sent the network fees, wait until they arrive. Otherwise Orbit may send them too.';
/** The owner chose to pay the protection wallet's fees: kept for this browser tab, so a reload shows the same, until the wallet
 *  has enough or the owner turns protection on instead. While open the page starts no payment there by itself. */
export function useFundDirectly(key:string|null,plan:GuardianFundingPlan|null){
 const at=`orbit:protection-fund-directly:${key}`;
 const read=()=>{try{return sessionStorage.getItem(at)==='yes';}catch{return false;}};
 const [chosen,setChosen]=useState({at,yes:read()});
 const yes=chosen.at===at?chosen.yes:read();
 const set=(v:boolean)=>{setChosen({at,yes:v});try{if(v)sessionStorage.setItem(at,'yes');else sessionStorage.removeItem(at);}catch{/* this visit only */}};
 const arrived=plan?.route==='already_funded';
 useEffect(()=>{if(chosen.at!==at)setChosen({at,yes:read()});},[at]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{if(yes&&arrived)set(false);},[yes,arrived]); // eslint-disable-line react-hooks/exhaustive-deps
 return {open:yes&&!arrived,start:()=>set(true),stop:()=>set(false)};
}
/** The protection wallet's address. Checking again is the main step; turning protection on, where Orbit pays, stays possible. */
export function ProtectionDirectFund({plan,loading,onCheck,onTurnOn}:{plan:GuardianFundingPlan;loading:boolean;onCheck:()=>void;onTurnOn:()=>void}){
 return <FundingDestination title="Fund your protection wallet" description="Send the amount below to your protection wallet from any wallet, then check again. Nothing else is needed." address={plan.guardianAddress} chain={plan.scope.chain} label="Guardian" amount={`${planFigure(plan,'amount')}`} amountNote="Exact shortfall from the current plan" status="Check again after the transfer confirms.">
  <button className="wz-primary" disabled={loading} onClick={onCheck}>Check again</button>
  <p className="wz-small wz-muted">{PROTECTION_ALREADY_SENT} <button type="button" className="wz-text-link" disabled={loading} onClick={onTurnOn}>Turn on protection</button></p>
 </FundingDestination>;
}
