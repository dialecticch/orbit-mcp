import {ownerWords} from './OwnConnection';
import {signerHint} from '../ownerSign';
import { useAccount, useSignMessage } from "wagmi";
import { useConnectModal } from "@rainbow-me/rainbowkit";
import {QuietChecking,LateLine} from './QuietChecking';
import { MandateLimits, carriedLimitsId, setupLimitsId } from "./MandateLimits";
import { TOKEN, approve, getPending, getProposal, refusalData, type ApproveResult, type Proposal } from "../api";
import {STEP_UNCONFIRMED,lostAnswer,noAnswer} from "../transport";
import { chainName } from "../console/ChainIcon";
import { mandateReviewError } from "../components/MandateView";
import { signAndApproveMandate, mandateActive } from "../components/SignCeremony";
import { PreparationProgress, RUNNING_LEDE, FinishingList } from "./Working";
import { setupPackageName, setupPackageLine, setupPackageOrder } from "./PackageSelection";
import { formatUnits } from "viem";
import { tokenLabel, type AllowlistStatus } from "./Erc20Allowlist";
import { AddressInline } from "./Address";
import {gasEvery} from './gasEvery';
import type { Stage } from "./types";
import { LIMITS_PURPOSE, SWAP_FEE_LINE, swapFeeSaid } from "./Signing";
import {EARLIER_RAN,WalletApproveSetup,type SetupsCompared} from './WalletApproveSetup';
import {useEffect,useRef,useState} from 'react';
import { Trouble } from "./Trouble";
import { PreparationCauseTrouble, UPDATE_WAITING } from "./PreparePackages";
import { PREPARATION_COPY, PREPARATION_NETWORK, simulationNote, PAID_WAIT_RETRY_MS, PAID_WAIT_WORDS, paidTierName, BRIDGE_LANES_UNVERIFIED, type SimulationUnverified } from "./envelope";
import { ProtectionDisclosureLine, acknowledgeProtection, type ProtectionDisclosure } from "./protectionAck";
import {consoleCall,getReviewedBatchStatus,recordOwnerExport,savedAnswer,type ProposalAnswer,type ReviewedBatchIdentity,type ReviewedBatchStatus,type ReviewedSimulation} from '../api';
import {ScopedOperation} from '../console/scopedOperation';
import {proposalKey,readProposalAttempt,recordProposalResult,type ProposalAttempt} from '../console/proposalAttempt';
import {safeAppsBase,safeQueueUrl} from './safeApp';
import {ProposerApprove,registrationFellBack} from './ProposerApprove';
import {Address} from './Address';
import {OMISSION_COPY,SetupEffects,hasDroppedRequirements,onlyUnreadDropped} from './SetupEffects';
import {WaitChoice,asksForWait} from '../components/WaitChoice';
import {SettingsApproval,settingsBlocked} from '../components/SettingsApproval';
import {MARKET_LIST_NEEDED} from '../components/MarketsChoice';
import {exactExecution,reviewedMatchesScope,type LiveSetupContext,type SetupArtifact,type SetupEffectReview,type SetupContext,type ScopedSetupTransport} from './setupIntegration';
import {generateSetupArtifact,validateSetupArtifact} from './setupReads';
import {SetupApprovalOne} from './SetupApprovalOne';
import {Glyph} from '../components/Glyph';
const freshArtifacts=new Map<string,SetupArtifact>();
// Step 2 owed after the limits were signed. Kept outside the component: a recheck can unmount the review (issue 234),
// and the wallet must still be asked for step 2 without another click once it is back.
const stepTwoOwed=new Set<string>();
export const resetStepTwoOwed=()=>stepTwoOwed.clear();
const artifactKey=(id:ReviewedBatchIdentity)=>`${id.safe}:${id.expected_chain_id}:${id.expected_safe.toLowerCase()}:${id.safe_tx_hash.toLowerCase()}`;
/** Said when Sign your limits is pressed with no wallet connected. */
export const LIMITS_CONNECT_FIRST='Connect the wallet that owns your Orbit wallet, then press Sign again. Nothing was signed.';
export function rememberArtifact(artifact:SetupArtifact){freshArtifacts.set(artifactKey(artifact.identity),artifact);}
export function reviewStatusMatches(status:ReviewedBatchStatus,id:ReviewedBatchIdentity):boolean {
 return status.safe===id.safe&&status.safe_address.toLowerCase()===id.expected_safe.toLowerCase()&&status.chain_id===id.expected_chain_id&&status.safe_tx_hash.toLowerCase()===id.safe_tx_hash.toLowerCase();
}
export function simulationMatches(simulation:ReviewedSimulation,id:ReviewedBatchIdentity):boolean {
 return simulation.safe===id.safe&&simulation.safe_address?.toLowerCase()===id.expected_safe.toLowerCase()&&simulation.chain_id===id.expected_chain_id&&simulation.safe_tx_hash?.toLowerCase()===id.safe_tx_hash.toLowerCase();
}
/** On the queue route, the queue link is built from the network, never the primary action frozen when the
 *  file route was in force (that one opens the Transaction Builder); the frozen link is the fallback. */
export function safeLink(artifact:SetupArtifact|null,context:SetupContext):string|null {
 const scope=context.destination;
 const queue=scope?safeQueueUrl(scope.chain,scope.address):null;if(queue)return queue;
 const primary=artifact?.body.primary_action?.url;
 if(primary){try{const url=new URL(primary);if(url.protocol==='https:'||url.protocol==='http:')return url.href;}catch{/* Do not render an invalid destination. */}}
 return null;
}
function builderLink(context:SetupContext):string|null {
 const scope=context.destination;if(!scope)return null;
 const base=safeAppsBase(scope.chain,scope.address);if(!base)return null;
 // Safe's /apps/open route consumes appUrl; the published app manifest is
 // https://apps-portal.safe.global/tx-builder/manifest.json.
 const url=new URL(base);url.pathname='/apps/open';url.searchParams.set('appUrl','https://apps-portal.safe.global/tx-builder');return url.href;
}
export const SETUP_REVIEW_RECHECK_MS=15_000;
/** How long the review waits for the plan's route before saying so. */
export const SETUP_ROUTE_WAIT_MS=20_000;
/** What the owner reads while a prepared update waits for their approval. */
export {UPDATE_WAITING};
/** How often, and how many times, preparation asks again while the packages install. */
export const INSTALL_RETRY_MS=3000,INSTALL_TRIES=40;
/** The run that installs the packages failed and they are still missing: started again by itself after each of these waits,
 *  then only by the owner's press. */
export const INSTALL_AGAIN_MS=[5_000,15_000,45_000,90_000];
export const INSTALL_AGAIN="Your packages aren’t installed yet. Orbit is trying again.";
/** A check before the approval that couldn't be made, with retry:true (a passing connection fault): prepared again by itself
 *  after each of these waits, then only by the owner's press. Preparing signs and sends nothing. Without that hint it waits
 *  for the press. A simulation that didn't start and a read the connection cut are counted apart, so one never uses up the other's tries. */
export const UNCHECKED_AGAIN_MS=[5_000,15_000,45_000,90_000];
type Unchecked={retry:boolean;kind:'simulation'|'read'};
const uncheckedFrom=(error:unknown):Unchecked|null=>{
 const data=refusalData(error) as {code?:string;retry?:boolean;simulation?:unknown;reason?:string}|null;
 if(data?.code!=='module_creation_unverified'&&data?.code!==BRIDGE_LANES_UNVERIFIED)return null;
 return {retry:data.retry===true,kind:data.simulation!=null||data.reason==='simulation_behind_network'?'simulation':'read'};
};
/** A run that stopped and gave no reason of its own. */
export const RUN_STOPPED="Setup stopped before finishing. Check the current status before continuing.";
/** Over a card that says something couldn't be read: nothing is being prepared then. */
export const UNCHECKED_TITLE="Your setup couldn’t be checked.";
export const UNCHECKED_AGAIN="Orbit couldn’t check your setup just now and is trying again. Nothing is lost.";
export const UNCHECKED_OVER="Orbit couldn’t check your setup just now. Nothing is lost.";
/** Whether a setup is already saved couldn't be read: read again with the same waits and limit. Nothing new is prepared
 *  before that is known. */
export const SAVED_AGAIN="This page couldn’t check for a saved setup just now and is trying again. Nothing is lost.";
/** Orbit answered, but not with the setup on record: refused, damaged, or it has none. */
export const SAVED_REFUSED="Orbit couldn’t open your saved setup. It wasn’t prepared again.";
export const SAVED_OVER="This page couldn’t check for a saved setup just now. Nothing is lost.";
/** What the preparing list says it is waiting for once it has stood for a minute. */
export const WAITS_PACKAGES="Orbit is still waiting for your packages to be installed. This page goes on by itself.";
export const WAITS_APPROVAL="Orbit is still preparing your approval; it checks your setup before it asks you. This page goes on by itself.";
/** Preparation that lost its connection (Orbit marked it retry): run again by itself this often, at most this many times. */
export const PREP_RETRY_MS=5000,PREP_TRIES=4;
/** A limits signature Orbit couldn't check just now (retryable): the same signature is sent again this often, at most this many times. */
export const LIMITS_RESEND_MS=5000,LIMITS_RESEND_TRIES=4;
/** Heading when another approval than the one on screen is the one that ran. */
export const EARLIER_RAN_TITLE='An earlier setup is active.';
/** The same place when none is known to be active: that approval failed, or Orbit can't tell which one ran. */
export const NONE_KNOWN_ACTIVE_TITLE='Check your setup.';
/** The review can't go on as it is: the wallet moved past it (rejected in the Safe app, or another
 *  transaction took its place), or settings changed after it was sent. One "Prepare again" is offered. */
export function canPrepareAgain(status:Pick<ReviewedBatchStatus,'execution_status'|'superseded'>|null,keptWords:string|null):boolean{
 return !!keptWords||(!!status&&!status.superseded&&(status.execution_status==='not_observed'||(status.execution_status as string)==='reverted'));
}
/** Orbit's last answer for the Safe-app route, shown unless it is a saved "Orbit isn't approved for your Safe
 *  app" refusal while the owner approves in their own wallet here (a reload, not their choice in this visit). */
export function routeAnswerShown(answer:ProposalAnswer|null|undefined,{walletRoute,thisSession}:{walletRoute:boolean;thisSession:boolean}):boolean{
 if(!answer?.owner_summary)return false;
 return !(walletRoute&&!thisSession&&answer.reason_code==='proposer_missing');
}
/** What the owner reads when Orbit couldn't set the old approval aside. A typed refusal carries Orbit's own
 *  plain words (for example "…can't confirm it wasn't this one. Check your Safe app…"). Otherwise, after the owner
 *  already turned it down in the Safe app, the page never asks them to reject it again. */
export function setAsideFailedWords(e:unknown,turnedDown:boolean):string{
 const words=(e as Error|null)?.message?.trim();
 if(refusalData(e)?.code&&words)return words;
 return turnedDown?'Orbit couldn’t set this approval aside just now. Nothing was changed. Try again in a moment.':'Orbit couldn’t set this approval aside yet. If it’s still waiting in your Safe app, reject it there first, then try again.';
}
/** The reviewed batch's outcome can't be told yet (right after a rejection the blocks are not settled).
 *  That is "not yet", never a failed step: the page waits and reads again by itself. */
export const OUTCOME_CHECKING='Orbit is checking what happened to your setup. This page updates by itself.';
/** Two setups could be the one that ran and Orbit has turned on neither: its words, and whether asking again can help
 *  (`which_setup_ran_unconfirmed`) or not (`which_setup_ran_unknown`). */
export function whichSetupRan(e:unknown):{words:string;again:boolean}|null{
 const code=setupCode(e);
 if(code!=='which_setup_ran_unconfirmed'&&code!=='which_setup_ran_unknown')return null;
 return {words:ownerWords(e)??(e as Error).message,again:code==='which_setup_ran_unconfirmed'};
}
/** A typed refusal's code; the finalize route sends it beside `error`. */
const setupCode=(e:unknown)=>refusalData(e)?.code??(e as {body?:{code?:unknown}|null}|null)?.body?.code;
export function outcomeNotYet(e:unknown):boolean{return refusalData(e)?.code==='review_outcome_unknown';}
/** The proposal key counts as approved only when its stage says done (or the rail has no such stage).
 *  A skipped stage at first setup means "not asked yet": the Safe-app route asks for it there, once. */
export function proposerKeyApproved(rail:{stages:{id:string;status:{kind:string}}[]}|null|undefined):boolean{
 const stage=rail?.stages.find(s=>s.id==='proposer_set');
 return !stage||stage.status.kind==='done';
}
/** The change is in the Safe app's queue by Orbit's own record (the key approval sent it), so the page
 *  waits for the owner there instead of offering Approve again. */
export function queuedInSafeApp(answer:ProposalAnswer|null|undefined):boolean{
 return answer?.outcome==='proposed';
}
/** One wallet prompt per action, however many clicks: a repeat while the first is open joins it. */
export function joinInFlight<T>(slot:{current:Promise<T>|null},run:()=>Promise<T>):Promise<T>{
 return slot.current??(slot.current=run().finally(()=>{slot.current=null;}));
}
export function SetupReview({context,live,identity,onIdentity,onForgetIdentity,transport,onVerified,finishingNext=false,quietUntilKnown=false}:{
 /** Forget the remembered review after Prepare again. */ onForgetIdentity?:()=>void;
 /** Show no heading until the recovery read has landed (a reload mid-setup). */
 quietUntilKnown?:boolean;
 /** The finishing list follows once the setup is active, so it shows here too instead of a passing heading. */
 finishingNext?:boolean;context:SetupContext;live:LiveSetupContext;identity:ReviewedBatchIdentity|null;onIdentity:(id:ReviewedBatchIdentity)=>void;transport?:ScopedSetupTransport;onVerified:()=>void}) {
 const scope=context.destination,key=scope?`${scope.safe}:${scope.chainId}:${scope.address}:${identity?.safe_tx_hash??''}`:context.chain;
 const operation=useRef(new ScopedOperation()).current;operation.select(key);
 const [recovered,setRecovered]=useState<{key:string;ready:boolean}|null>(null);
 const recoveryReady=recovered?.key===key&&recovered.ready;
 const [outcomeWait,setOutcomeWait]=useState(false);
 // Which read of the saved setup got no answer: the one on arrival, or the one before preparing. Null once it is known.
 const [savedUnread,setSavedUnread]=useState<'arrival'|'preparing'|null>(null);
 // The count starts over only once the outcome is known (a saved setup, or any answer to the prepare request) or by the
 // owner's press: "nothing saved" alone doesn't, or a prepare request whose answers keep getting lost would repeat for ever.
 const savedTries=useRef(0);
 // Orbit answered the read of the setup on record, but not with that setup. Stays while it is read again.
 const [savedRefused,setSavedRefused]=useState(false);
 useEffect(()=>{savedTries.current=0;setSavedRefused(false);},[key]);
 const [artifact,setArtifact]=useState<SetupArtifact|null>(null),[status,setStatus]=useState<ReviewedBatchStatus|null>(null),[error,setError]=useState<string|null>(null),[busy,setBusy]=useState(false),[retry,setRetry]=useState(0),[ownerExport,setOwnerExport]=useState(false),[downloaded,setDownloaded]=useState(false),[attempt,setAttempt]=useState<ProposalAttempt|null>(null),[attemptReady,setAttemptReady]=useState(false);
 useEffect(()=>()=>operation.invalidate(),[operation]);
 useEffect(()=>{
  if(!scope)return;let alive=true;setRecovered({key,ready:false});setSavedUnread(null);setArtifact(null);setStatus(null);setError(null);setAttemptReady(false);setDownloaded(false);setOwnerExport(false);setBusy(false);
  try{setAttempt(readProposalAttempt(sessionStorage,proposalKey(scope.chain,scope.address)));setAttemptReady(true);}catch{setAttempt({outcome:'unknown'});setError('Saved proposal status could not be read. Do not submit another transaction.');}
  let asked:ReviewedBatchIdentity|null=null;
  (async()=>{
   const cached=identity?freshArtifacts.get(artifactKey(identity)):undefined;
   if(!cached&&!transport&&!identity)throw new Error('Saved review recovery is unavailable. Reconnect before preparing a batch.');
   let restored:SetupArtifact|null;
   try{restored=cached??(transport?await transport.recoverBatch(context,identity??undefined):null);}
   catch(e){if(!noAnswer(e)){if(alive)setSavedRefused(true);throw e;}if(alive){autoPrepared.current=null;setUnchecked(null);setSavedRefused(false);setSavedUnread('arrival');}return;}
   if(!alive)return;if(restored)savedTries.current=0;setSavedRefused(true);
   if(restored){const checked=validateSetupArtifact(restored,scope,identity??undefined);rememberArtifact(checked);setArtifact(checked);setSavedRefused(false);if(!identity)onIdentity(checked.identity);}
   setRecovered({key,ready:!!cached||!!transport});
   const currentId=identity??restored?.identity;asked=currentId??null;
   if(currentId){let result:ReviewedBatchStatus;try{result=await getReviewedBatchStatus(currentId);}catch(e){if(alive&&outcomeNotYet(e)){setOutcomeWait(true);return;}throw e;}if(!alive)return;setOutcomeWait(false);if(!reviewStatusMatches(result,currentId))throw new Error('The transaction status belongs to another review.');setStatus(result);setWhichRan(null);}
  })().catch(e=>{if(!alive)return;const which=whichSetupRan(e),id=identity??asked;if(which&&id)setWhichRan({hash:id.safe_tx_hash,...which});else setError((e as Error).message);});
  return()=>{alive=false;};
 },[key,identity?.safe_tx_hash,retry,transport]);
 const currentId=identity??artifact?.identity??null;
 const savedMissing=!!currentId&&!artifact&&savedRefused&&!savedUnread;
 const performed=!!scope&&!!currentId&&exactExecution(status,currentId,scope);
 const executed=!!status&&!!currentId&&reviewStatusMatches(status,currentId)&&status.execution_status==='confirmed';
 // The batch can never run (rejected in the Safe app): nothing is offered for it but Prepare again.
 const spent=!!currentId&&canPrepareAgain(status,null);
 const [whichRan,setWhichRan]=useState<{hash:string;words:string;again:boolean}|null>(null);
 const undecided=!!currentId&&whichRan?.hash===currentId.safe_tx_hash?whichRan:null;
 // The owner changed the setup, and the approval signed before the change is the one that ran. The review on screen can't
 // run any more and was never active: Orbit's words say so, and nothing here offers to approve it again.
 const [earlierRan,setEarlierRan]=useState<{hash:string;words:string;compared:SetupsCompared|null}|null>(null);
 // After a reload Orbit's status for the review on screen says the same, until setup is finished.
 const savedEarlier=currentId&&status&&reviewStatusMatches(status,currentId)?status.earlier_setup??null:null;
 const toldEarlier=!!currentId&&earlierRan?.hash===currentId.safe_tx_hash?earlierRan:null;
 const otherRan=toldEarlier?.words??(savedEarlier?EARLIER_RAN:null);
 const dead=spent||!!otherRan;
 // The setup that ran, by Orbit's own comparison; only ever one of this wallet.
 const compared=toldEarlier?.compared??savedEarlier;
 const comparedLine=compared?.owner_words;
 const activeReview=scope&&compared?.active_review&&reviewedMatchesScope(compared.active_review,scope)&&compared.active_review.safe_tx_hash.toLowerCase()!==currentId!.safe_tx_hash.toLowerCase()?compared.active_review:null;
 const pending=!!attempt;
 // Setup stops here until the owner chooses the wait between actions.
 const [waitNeeded,setWaitNeeded]=useState(false);
 // Under signed limits Orbit prepares a new wallet's setup only once the limits name it.
 // The order: sign the limits, then Orbit prepares, then the owner confirms the setup.
 // How many times preparation has waited for the packages to install; 0 when not waiting.
 const [installWait,setInstallWait]=useState(0);
 // Orbit's generate answered paid_access_pending: the words of that wait (retried by itself), else null.
 const [paidRefused,setPaidRefused]=useState<string|null>(null);
 // Generate answered that a check couldn't be made (module or bridge lanes), else null.
 const [unchecked,setUnchecked]=useState<Unchecked|null>(null);
 // One of the two "couldn't check" cards is on screen, with its own Check again.
 const couldNotCheck=(!!unchecked||!!savedUnread)&&!currentId&&!live.stopped;
 // The run's own stop card says the same thing and has its own Try again; this card's earlier answer never
 // comes back under the next try.
 useEffect(()=>{if(live.stopped)setUnchecked(null);},[live.stopped]);
 // Orbit says trying again can help: the page does so by itself a few times; its Check again is there from the start and stays.
 const uncheckedTries=useRef({simulation:0,read:0});
 useEffect(()=>{if(!unchecked?.retry||currentId||live.stopped||uncheckedTries.current[unchecked.kind]>=UNCHECKED_AGAIN_MS.length)return;const kind=unchecked.kind,t=setTimeout(()=>{uncheckedTries.current[kind]++;void prepare();},UNCHECKED_AGAIN_MS[uncheckedTries.current[kind]]);return()=>clearTimeout(t);},[unchecked,currentId,live.stopped]); // eslint-disable-line react-hooks/exhaustive-deps
 // Preparation lost its connection: run again by itself a few times (nothing is sent; preparing only reads and
 // puts the setup together here). After that, the plain sentence and Try again.
 const [prepTries,setPrepTries]=useState(0);
 useEffect(()=>{if(currentId)setPrepTries(0);},[currentId]);
 const prepRetrying=!!live.preparationRetry&&prepTries<PREP_TRIES;
 const prepGaveUp=!!live.preparationRetry&&!live.running&&prepTries>=PREP_TRIES;
 useEffect(()=>{if(!live.preparationRetry||live.running||currentId||live.stopped||prepTries>=PREP_TRIES)return;const t=setTimeout(()=>{setPrepTries(n=>n+1);void (live.runAuto??live.run)();},PREP_RETRY_MS);return()=>clearTimeout(t);},[live.preparationRetry,live.running,currentId,live.stopped,prepTries]); // eslint-disable-line react-hooks/exhaustive-deps
 // Orbit's words when the waiting update can't be replaced (no retry from here).
 const [keptWords,setKeptWords]=useState<string|null>(null);
 useEffect(()=>{if(currentId)setKeptWords(null);},[currentId]);
 // The first automatic preparation run starts once per setup, whichever path asks first: preparing that finds the
 // packages not installed, or Orbit's read that shows them installing. Two guards started it twice, 20 ms apart.
 const autoRunFor=useRef<string|null>(null);
 // That run can fail as a whole (say the connection dropped), and then nothing installs any more. Orbit's own answer that
 // the packages are missing, with no run going in this tab, starts it again: the same run, which only installs and prepares.
 // (Orbit can still answer that in the first seconds of a run someone else started.)
 const liveNow=useRef(live);liveNow.current=live;
 const [notInstalled,setNotInstalled]=useState(false),[runFailed,setRunFailed]=useState(false),[againTries,setAgainTries]=useState(0);
 useEffect(()=>{setNotInstalled(false);setRunFailed(false);setAgainTries(0);},[key]);
 // A run that starts or ends makes what was known before it old.
 useEffect(()=>{setNotInstalled(false);if(live.running)setRunFailed(false);},[live.running]);
 useEffect(()=>{if(live.runError&&autoRunFor.current===key)setRunFailed(true);},[live.runError,key]);
 useEffect(()=>{if(currentId)setAgainTries(0);},[currentId]);
 // One button for both signatures: the limits (step 1) were just signed from "Approve with your wallet", so once the setup
 // is prepared the wallet is asked for step 2 without another click. A reload starts at step 2 by itself (limits active).
 const stepKey=scope?`${scope.safe}:${scope.chainId}:${scope.address}`:context.chain;
 const [secondStep,setSecondStep]=useState(()=>stepTwoOwed.has(stepKey));
 // Limits already signed here: a stale "limits first" read must not send the user back to step 1.
 const [limitsFirst,setLimitsFirst]=useState(()=>!!live.limitsFirst&&!stepTwoOwed.has(stepKey));
 const [stepLine,setStepLine]=useState<string|null>(null);
 useEffect(()=>{if(live.limitsFirst&&!stepTwoOwed.has(stepKey))setLimitsFirst(true);},[live.limitsFirst,stepKey]);
 // Orbit has no default wait, so an unchosen one is asked before anything is prepared,
 // not only when generating refuses. Saved here, it counts as chosen until Orbit's next read says so.
 const [waitSaved,setWaitSaved]=useState(false);
 // The owner has picked a wait and not saved it yet: Orbit filling one in meanwhile doesn't take the question away.
 const [waitPicked,setWaitPicked]=useState(false);
 // The engine's last answer: owner_summary is shown as given, and the file
 // is offered only when export_allowed says nothing can be pending.
 const [sessionResult,setResult]=useState<ProposalAnswer|null>(null);
 // A new review starts with no answer of its own.
 useEffect(()=>{setResult(null);},[currentId?.safe_tx_hash]);
 // After a reload, the server-side answer for this change rules.
 const result=sessionResult??(status&&currentId&&status.safe_tx_hash.toLowerCase()===currentId.safe_tx_hash.toLowerCase()?(status.proposal_answer?savedAnswer(status.proposal_answer):null):null);
 const fileAllowed=!pending&&(!result||result.export_allowed===true);
 const resultSentence=result?.owner_summary;
 // Settings this approval carries but can't show block approving too.
 const missingRequirements=!!artifact&&(hasDroppedRequirements(artifact)||settingsBlocked(artifact.body.settings_review));
 // Orbit's own sentence for the refusal behind `error`; it never speaks for another error.
 const [errorWords,setErrorWords]=useState<{of:string;words:string|null}|null>(null);
 const run=async(action:(valid:()=>boolean)=>Promise<void>)=>{const ticket=operation.begin();if(!ticket)return;setBusy(true);setError(null);setErrorWords(null);try{await action(()=>operation.valid(ticket));}catch(e){const which=whichSetupRan(e);if(operation.valid(ticket)&&which&&currentId)setWhichRan({hash:currentId.safe_tx_hash,...which});
   // Orbit was asked to finish the setup that didn't run: its status now tells of the one that did.
   else if(operation.valid(ticket)&&setupCode(e)==='earlier_setup_ran')setRetry(v=>v+1);
   else if(operation.valid(ticket)){const of=lostAnswer(e)?STEP_UNCONFIRMED:(e as Error).message;setError(of);setErrorWords({of,words:ownerWords(e)});}}finally{if(operation.finish(ticket))setBusy(false);}};
 const check=()=>run(async valid=>{
  if(!scope||!currentId)throw new Error('Recover the exact reviewed transaction before checking execution.');
  let result:ReviewedBatchStatus;
  try{result=await getReviewedBatchStatus(currentId);}catch(e){if(valid()&&outcomeNotYet(e)){setOutcomeWait(true);return;}throw e;}
  if(!valid())return;setOutcomeWait(false);
  if(!reviewStatusMatches(result,currentId))throw new Error('This response does not match the reviewed transaction.');
  setStatus(result);setWhichRan(null);live.recheck();
 });
 const resimulate=()=>run(async valid=>{
  if(!scope||!artifact||!currentId)throw new Error('Recover the exact saved batch before retrying simulation.');
  const evidence=await consoleCall<ReviewedSimulation>('simulate_reviewed_setup',currentId);
  if(!valid())return;
  if(!simulationMatches(evidence,currentId))throw new Error('Simulation response belongs to another reviewed transaction.');
  const fresh=await getReviewedBatchStatus(currentId);if(!valid())return;
  if(!reviewStatusMatches(fresh,currentId))throw new Error('Transaction status belongs to another review.');
  setStatus(fresh);
 });
 const prepare=()=>run(async valid=>{
  setUnchecked(null);setSavedUnread(null);
  if(!scope||pending||currentId||!recoveryReady||!transport)throw new Error('An existing review must be recovered before preparing another batch.');
  // Setup preparation or another session may have saved the original since
  // the initial read. Recover it before considering generation.
  let existing:SetupArtifact|null;
  try{existing=await transport.recoverBatch(context);}
  catch(e){if(!noAnswer(e))throw e;if(valid())setSavedUnread('preparing');return;}
  if(!valid())return;
  if(existing){savedTries.current=0;const checked=validateSetupArtifact(existing,scope);rememberArtifact(checked);setArtifact(checked);onIdentity(checked.identity);return;}
  let generated:SetupArtifact;
  try{generated=await generateSetupArtifact(scope);savedTries.current=0;}
  catch(error){
   if(!noAnswer(error))savedTries.current=0;
   // Not a failure: one question for the owner, then prepare again.
   if(asksForWait(error)){if(valid())setWaitNeeded(true);return;}
   // Limits that must come first (a new wallet to cover, or the setup refused until they're signed) are signed here.
   if(['limits_cover_new_safe_first','mandate_required'].includes(refusalData(error)?.code??'')){const id=(refusalData(error) as {limits_proposal_id?:string|null}|null)?.limits_proposal_id;if(id){namedLimits.current=id;setLimitsTry(v=>v+1);}if(valid())setLimitsFirst(true);return;}
   // The Hyperliquid markets are still to choose: the setup's own step, never an error.
   if(refusalData(error)?.code===MARKET_LIST_NEEDED&&live.askMarkets){if(valid())live.askMarkets();return;}
   // The packages aren't installed yet (Orbit installs them on its next run). A wait, never an error: start
   // that run once, show the preparing list, and ask again shortly.
   // An update already sent, downloaded or signed is never replaced; Orbit's words say what to do.
   if(refusalData(error)?.code==='settings_changed_after_send'){if(valid()){setKeptWords((error as Error).message||'Your earlier update was already sent, so it wasn’t replaced. Approve or reject it in your Safe app first.');}return;}
   // Orbit couldn't check the setup before asking for approval; said plainly, and tried again by itself only when
   // Orbit says retrying can help.
   const cut=uncheckedFrom(error);if(cut){if(valid())setUnchecked(cut);return;}
   // A paid package the access code grants isn't granted yet. A wait, said as one and retried by itself;
   // never "still being installed".
   if(refusalData(error)?.code==='paid_access_pending'){if(valid())setPaidRefused(PAID_WAIT_WORDS(paidTierName((refusalData(error) as {package_id?:string}|null)?.package_id??'')));return;}
   // packages_not_installed means no run is live; the run is started once here, which installs.
   if(['packages_installing','packages_not_installed'].includes(refusalData(error)?.code??'')||live.readiness?.packages_ready===false){
    if(!valid())return;setPaidRefused(null);
    try{const saved=await transport.recoverBatch(context);if(saved&&valid()){const checked=validateSetupArtifact(saved,scope);rememberArtifact(checked);setArtifact(checked);onIdentity(checked.identity);setInstallWait(0);return;}}catch{/* asked again shortly */}
    if(autoRunFor.current!==key&&live.runAuto&&!live.running){autoRunFor.current=key;void live.runAuto();}
    else setNotInstalled(refusalData(error)?.code==='packages_not_installed');
    setInstallWait(n=>n+1);return;
   }
   // Preparation may have saved the original after our first recovery read.
   // Recover once, never generate again or overwrite that artifact.
   if(!valid())return;
   try{
    const saved=await transport.recoverBatch(context);
    if(!valid())return;
    if(!saved)throw error;
    generated=validateSetupArtifact(saved,scope);
   }catch(e){
    // Neither answer arrived, so the setup may have been saved: that is read first, before anything is prepared again.
    if(noAnswer(e)&&noAnswer(error)){if(valid())setSavedUnread('preparing');return;}
    throw error;
   }
  }
  if(!valid())return;setPaidRefused(null);setUnchecked(null);rememberArtifact(generated);setArtifact(generated);onIdentity(generated.identity);
 });
 // Both ways only read until it is known whether a setup is saved.
 const readSaved=()=>{if(savedUnread==='arrival')setRetry(v=>v+1);else if(savedUnread)void prepare();};
 useEffect(()=>{if(!savedUnread||live.stopped||savedTries.current>=UNCHECKED_AGAIN_MS.length)return;const t=setTimeout(()=>{savedTries.current++;readSaved();},UNCHECKED_AGAIN_MS[savedTries.current]);return()=>clearTimeout(t);},[savedUnread,live.stopped]); // eslint-disable-line react-hooks/exhaustive-deps
 // Each answer starts the wait anew: the same refusal twice is the same words, so `busy` is what says it was asked again.
 useEffect(()=>{if(!paidRefused||currentId||busy)return;const t=setTimeout(()=>void prepare(),PAID_WAIT_RETRY_MS);return()=>clearTimeout(t);},[paidRefused,currentId,busy]); // eslint-disable-line react-hooks/exhaustive-deps
 // Once Orbit has prepared the update itself, recover it here (no error, no click).
 useEffect(()=>{if(live.readiness?.owner_batch_ready===true&&!currentId){setError(null);setRetry(v=>v+1);}},[live.readiness?.owner_batch_ready]); // eslint-disable-line react-hooks/exhaustive-deps
 const downloadFailed=!currentId&&!live.running&&live.preparationError===PREPARATION_COPY.download&&live.readiness?.owner_batch_ready!==true;
 // While the packages install, ask again every few seconds (at most INSTALL_TRIES times, then say so).
 useEffect(()=>{
  if(!installWait||currentId||artifact)return;
  // The run already said the download didn't work: nothing is installing, so nothing is waited for.
  if(downloadFailed){setInstallWait(0);return;}
  if(installWait>INSTALL_TRIES){setInstallWait(0);if(notInstalled&&!live.running)return;setError('Your packages are still being installed. Check again in a moment.');return;}
  const t=setTimeout(()=>void prepare(),INSTALL_RETRY_MS);return()=>clearTimeout(t);
 },[installWait,currentId,artifact,downloadFailed]); // eslint-disable-line react-hooks/exhaustive-deps
 const currentArtifact=async(valid:()=>boolean)=>{
  if(!scope||!artifact||!currentId||!reviewedMatchesScope(currentId,scope))throw new Error('The exact owner batch is unavailable. Recover it before continuing.');
  if(hasDroppedRequirements(artifact))throw new Error('Resolve missing setup requirements before approval.');
  const observed=await getReviewedBatchStatus(currentId);
  if(!valid())throw new Error('Review changed while checking.');
  if(!reviewStatusMatches(observed,currentId))throw new Error('The reviewed transaction changed.');
  // A review the module re-plan replaced is never approved.
  if(observed.superseded){setStatus(observed);throw new Error(observed.next);}
  if(observed.execution_status==='confirmed'){setStatus(observed);live.recheck();throw new Error('This transaction has already executed. Check local activation instead of submitting it again.');}
  if(observed.execution_status!=='pending'||observed.nonce_matches!==true)throw new Error('The current wallet nonce is not confirmed for this review. Check the original transaction before importing or submitting a batch.');
  setStatus(observed);
  return artifact;
 };
 // The protection line Orbit saved with this review, and the owner's acknowledgement of exactly it.
 const disclosure=(artifact?.body as {protection_disclosure?:ProtectionDisclosure|null}|undefined)?.protection_disclosure??null;
 const ackProtection=async()=>{if(disclosure&&scope)await acknowledgeProtection(scope.safe,disclosure,TOKEN);};
 const propose=()=>run(async valid=>{
  if(!scope||!attemptReady||pending)throw new Error('A prior proposal is pending or unconfirmed. Check the same transaction.');
  if(!live.readiness||live.readiness.proposal_transport==='owner_export')throw new Error('This setup is approved from a downloaded file, not sent to the Safe service.');
  const exact=await currentArtifact(valid);if(!valid())return;
  await ackProtection();if(!valid())return;
  const proposalStorageKey=proposalKey(scope.chain,scope.address);
  sessionStorage.setItem(proposalStorageKey,JSON.stringify({outcome:'unknown',safe_tx_hash:exact.identity.safe_tx_hash}));setAttempt({outcome:'unknown',safe_tx_hash:exact.identity.safe_tx_hash});
  const response=await consoleCall<{outcome:string;safe_tx_hash?:string;reason_code?:string;owner_summary?:string;export_allowed?:boolean}>('propose_reviewed_batch',{safe:scope.safe,safe_tx_hash:exact.identity.safe_tx_hash});
  if(response.safe_tx_hash&&response.safe_tx_hash.toLowerCase()!==exact.identity.safe_tx_hash.toLowerCase())throw new Error('The service returned a different transaction. Keep the original reference and check the wallet.');
  recordProposalResult(sessionStorage,proposalStorageKey,response);if(!valid())return;setResult(response);setAttempt(readProposalAttempt(sessionStorage,proposalStorageKey));
 });
 // An unknown send is checked again with the SAME reviewed hash.
 // The engine looks it up by hash first and never sends at another nonce.
 const recheckSend=()=>run(async valid=>{
  if(!scope||attempt?.outcome!=='unknown')return;
  // Only the hash the send was made with; never the review on screen.
  const hash=attempt.safe_tx_hash;if(!hash)throw new Error('The original transaction reference is unavailable. Check your Safe app before doing anything else.');
  const proposalStorageKey=proposalKey(scope.chain,scope.address);
  const response=await consoleCall<ProposalAnswer&{safe_tx_hash?:string}>('propose_reviewed_batch',{safe:scope.safe,safe_tx_hash:hash});
  if(response.safe_tx_hash&&response.safe_tx_hash.toLowerCase()!==hash.toLowerCase())throw new Error('The service returned a different transaction. Keep the original reference and check the wallet.');
  recordProposalResult(sessionStorage,proposalStorageKey,response);if(!valid())return;setResult(response);setAttempt(readProposalAttempt(sessionStorage,proposalStorageKey));
 });
 const download=()=>run(async valid=>{const exact=await currentArtifact(valid);if(!valid())return;
  // The review said Orbit also turns on protection; downloading is approving on the file route, so the
  // acknowledgement is recorded here too (never blocks the file).
  await ackProtection().catch(()=>{});if(!valid())return;
  const url=URL.createObjectURL(new Blob([exact.json],{type:'application/json'}));const a=document.createElement('a');a.href=url;a.download=`${exact.identity.safe}-setup.json`;a.click();setTimeout(()=>URL.revokeObjectURL(url),1000);setOwnerExport(true);setDownloaded(true);
  // Remembered server-side, so a reloaded page does not offer
  // the Safe-app route for this change. Best effort: the file is already saved.
  if(scope)void recordOwnerExport({safe:scope.safe,safe_tx_hash:exact.identity.safe_tx_hash}).catch(()=>{});});
 // Orbit sets the old batch aside (it refuses when that isn't safe, e.g. still waiting in the Safe app), the old
 // review is forgotten here, and setup runs again, which prepares a fresh one at the wallet's current number.
 const [againLine,setAgainLine]=useState<string|null>(null);
 const prepareAgain=()=>run(async valid=>{
  if(!transport?.discardBatch||!scope)throw new Error('Preparing again is unavailable here.');
  setAgainLine(null);
  try{await transport.discardBatch(context);}
  catch(e){if(valid())setAgainLine(setAsideFailedWords(e,dead));return;}
  if(!valid())return;
  try{sessionStorage.removeItem(proposalKey(scope.chain,scope.address));}catch{/* nothing remembered */}
  setAttempt(null);setResult(null);setArtifact(null);setStatus(null);setKeptWords(null);setDownloaded(false);setOwnerExport(false);
  onForgetIdentity?.();
  if(live.runAuto&&!live.running)void live.runAuto();else live.recheck();
 });
 const finalize=()=>run(async valid=>{
  if(!scope||!currentId||!transport)throw new Error('Exact local activation is unavailable until the scoped setup adapter is connected.');
  const observed=await getReviewedBatchStatus(currentId);if(!valid())return;if(!exactExecution(observed,currentId,scope))throw new Error('Exact execution and current postconditions must be verified first.');
  await transport.finalize(context,currentId);if(!valid())return;const fresh=await getReviewedBatchStatus(currentId);if(!valid())return;setStatus(fresh);live.recheck();
 });
 // Goes on with the setup that ran instead of the one on screen: Orbit activates it on this computer (it checks the network
 // itself), then the page shows that setup's own review. Nothing is signed or sent. By itself only where Orbit found both
 // the same; otherwise the owner sees the difference first and presses.
 const continueActive=()=>run(async valid=>{
  if(!scope||!activeReview||!transport)throw new Error('The active setup is unavailable here.');
  await transport.finalize(context,activeReview);if(!valid())return;
  const now=await getReviewedBatchStatus(activeReview);if(!valid())return;
  if(!exactExecution(now,activeReview,scope)||!now.local_root_active)throw new Error('The active setup could not be verified.');
  const saved=await transport.recoverBatch(context,activeReview);if(!valid())return;
  if(!saved)throw new Error('The active setup could not be read.');
  const checked=validateSetupArtifact(saved,scope,activeReview);rememberArtifact(checked);setEarlierRan(null);setArtifact(checked);setStatus(now);onIdentity(checked.identity);live.recheck();
 });
 const sameUsed=useRef<string|null>(null);
 useEffect(()=>{if(compared?.same!==true||!activeReview||!transport||busy||sameUsed.current===activeReview.safe_tx_hash)return;sameUsed.current=activeReview.safe_tx_hash;void continueActive();},[compared,activeReview?.safe_tx_hash,transport,busy]); // eslint-disable-line react-hooks/exhaustive-deps
 // The batch is generated on arrival, execution is re-checked by itself while owners sign, and local activation runs as soon as execution is verified. Sending and downloading stay explicit.
 const autoPrepared=useRef<string|null>(null),autoFinalized=useRef<string|null>(null),verifiedFor=useRef<string|null>(null);
 // A stopped run that clears (its own Try again, or Orbit moving on) starts preparing afresh; otherwise "Preparing your setup."
 // would show with nothing running, since the one automatic prepare for this setup was already used.
 const wasStopped=useRef(false);
 useEffect(()=>{if(live.stopped){wasStopped.current=true;return;}if(wasStopped.current){wasStopped.current=false;autoPrepared.current=null;uncheckedTries.current={simulation:0,read:0};}},[live.stopped]);
 // A wait Orbit has now (copied, or set by the agent) also answers the question a refused preparation asked.
 const waitChosen=live.readiness?.module_wait?.chosen_seconds;
 useEffect(()=>{if(typeof waitChosen==='number'&&waitNeeded){autoPrepared.current=null;setWaitNeeded(false);}},[waitChosen]); // eslint-disable-line react-hooks/exhaustive-deps
 const askWait=!currentId&&(waitNeeded||waitPicked||(live.readiness?.module_wait?.chosen_seconds===null&&!waitSaved));
 // Preparing needs nothing from the owner (packages install and the setup is put together on this computer;
 // nothing is sent or paid), so it starts by itself and shows as a running list. Any trouble, or a run that can't start
 // (so nothing would be running), keeps the usual controls.
 const installing=!askWait&&!currentId&&!live.readiness?.can_generate&&!live.preparationCause&&live.readiness?.owner_batch_ready!==true;
 useEffect(()=>{if(installing&&live.canRun&&!live.running&&!live.awaitingConfirmation&&!live.runError&&!live.registrationUnknown&&!live.preparationError&&autoRunFor.current!==key){autoRunFor.current=key;void (live.runAuto??live.run)();}},[installing,live.canRun,live.running,live.awaitingConfirmation,live.runError,live.registrationUnknown,live.preparationError,key]); // eslint-disable-line react-hooks/exhaustive-deps
 // The run ended with one of these and Orbit then says the packages are missing: the same run can put it right.
 const installError=live.preparationError===PREPARATION_COPY.instructions||live.preparationError===PREPARATION_COPY.packages;
 // The packages are missing and nothing installs them: every other wait, stop or question on this page goes first.
 const installMissing=(notInstalled||(runFailed&&live.readiness?.owner_batch_ready!==true&&(live.readiness?.packages_ready===false||(installing&&live.canRun))))&&!live.running&&!currentId&&!artifact&&!askWait&&!limitsFirst&&!error&&!paidRefused&&!unchecked&&!savedUnread&&!keptWords
  &&!live.stopped&&!live.awaitingConfirmation&&!live.registrationUnknown&&!live.preparationRetry&&(!live.preparationError||installError)&&!live.preparationCause&&!live.paidAccessWait&&!live.readiness?.execution_confirmed;
 const installGaveUp=installMissing&&againTries>=INSTALL_AGAIN_MS.length;
 // Never "your packages aren't installed" when Orbit says they are: then it is the rest of the preparation that failed.
 const againWords=live.preparationError??(!notInstalled&&live.readiness?.packages_ready?PREPARATION_COPY.instructions:null);
 useEffect(()=>{
  if(!installMissing||againTries>=INSTALL_AGAIN_MS.length)return;
  const t=setTimeout(()=>{
   if(liveNow.current.running)return;
   setNotInstalled(false);setRunFailed(false);setAgainTries(n=>n+1);setInstallWait(n=>n||live.readiness?.can_generate?1:0);void (liveNow.current.runAuto??liveNow.current.run)();
  },INSTALL_AGAIN_MS[againTries]);
  return()=>clearTimeout(t);
 },[installMissing,againTries]); // eslint-disable-line react-hooks/exhaustive-deps
 /** The owner's press: at once, and with a fresh set of tries after it. */
 const installNow=()=>{if(liveNow.current.running)return;setNotInstalled(false);setRunFailed(false);setAgainTries(0);setInstallWait(n=>n||live.readiness?.can_generate?1:0);void live.run();};
 // Never once the setup has run: an executed setup that is still loading its saved transaction is not being prepared.
 const quietPrepare=!live.stopped&&!prepGaveUp&&!limitsFirst&&!error&&!paidRefused&&!unchecked&&!savedUnread&&!keptWords&&!askWait&&!currentId&&!live.readiness?.execution_confirmed&&((installWait>0&&(!live.preparationError||installError||live.running))||installMissing||(installing&&(live.canRun||live.running)&&!live.runError&&!live.registrationUnknown&&!live.preparationError&&!live.awaitingConfirmation)||(!!live.readiness?.can_generate));
 useEffect(()=>{if(!live.stopped&&!askWait&&!currentId&&!pending&&!busy&&!error&&recoveryReady&&attemptReady&&!!transport&&!!scope&&live.readiness?.can_generate&&autoPrepared.current!==key){autoPrepared.current=key;void prepare();}},[currentId,pending,busy,error,recoveryReady,attemptReady,transport,scope?.address,live.readiness?.can_generate,key,askWait,live.stopped]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{if(!currentId||executed||spent||!scope)return;const timer=setInterval(()=>{if(!busy)void check();},SETUP_REVIEW_RECHECK_MS);return()=>clearInterval(timer);},[currentId?.safe_tx_hash,executed,spent,busy,scope?.address]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{if(performed&&status&&!status.local_root_active&&artifact?.body.nothing_to_root!==true&&artifact?.body.installs_root!==false&&transport&&!busy&&!error&&!savedUnread&&currentId&&autoFinalized.current!==currentId.safe_tx_hash){autoFinalized.current=currentId.safe_tx_hash;void finalize();}},[performed,status?.local_root_active,artifact?.body.nothing_to_root,artifact?.body.installs_root,transport,busy,error,currentId?.safe_tx_hash]); // eslint-disable-line react-hooks/exhaustive-deps
 useEffect(()=>{if(performed&&(status?.local_root_active||artifact?.body.nothing_to_root)&&currentId&&verifiedFor.current!==currentId.safe_tx_hash){verifiedFor.current=currentId.safe_tx_hash;onVerified();}},[performed,status?.local_root_active,artifact?.body.nothing_to_root,currentId?.safe_tx_hash]); // eslint-disable-line react-hooks/exhaustive-deps
 // A proposer stage the rail skipped (owner export chosen, or a network with no Safe service) says why, once, on the review.
 const proposerStage=live.rail?.stages.find(s=>s.id==='proposer_set')?.status;
 // Whether the proposal key is approved (or not needed); until it is, "Send to your Safe app" asks for it first.
 const proposerApproved=proposerKeyApproved(live.rail);
 // Until the readiness read lands, the plan's route is unknown, and an
 // owner-export plan has no proposer: offer no Safe-service send in that window.
 const routeKnown=ownerExport||!!live.readiness;
 const [routeLate,setRouteLate]=useState(false);
 useEffect(()=>{setRouteLate(false);if(routeKnown)return;const timer=setTimeout(()=>setRouteLate(true),SETUP_ROUTE_WAIT_MS);return()=>clearTimeout(timer);},[routeKnown,key]);
 const exportMode=ownerExport||live.readiness?.proposal_transport==='owner_export',link=exportMode?builderLink(context):safeLink(artifact,context),signing=!dead&&(pending||downloaded||queuedInSafeApp(result));
 const simulation=status?.simulation;
 // The plain summary only stands in for the technical list when it has something to say.
 const plainSummary=!!artifact?.body.effect_review?.packages.length;
 // Only with the plain summary, which names every top-up's amount and wallet; without it they stay in plain view.
 const foldsSettings=plainSummary;
 // The network's own native unit for gas (HYPE on HyperEVM), as Orbit names it; never assumed.
 const gasUnit=live.reviewedGas?.draft.values.unit??live.status?.operator_funding?.asset??null;
 // The agent's limits are signed here, first, in the same sitting as the setup; never on a console page.
 // The proposal is read from Orbit (its rows and exact message), never rebuilt from the limits form.
 const limitsPendingFlag=live.readiness?.mandate?.pending_proposal===true;
 const [limits,setLimits]=useState<Proposal|null>(null);
 const [limitsDone,setLimitsDone]=useState(false);
 const [limitsLine,setLimitsLine]=useState<string|null>(null);
 const [limitsAmbiguous,setLimitsAmbiguous]=useState(false);
 const namedLimits=useRef<string|null>(null);
 // A failed read retries by itself (2 s, 5 s, 10 s, then every 30 s, waiting while the tab is hidden) and
 // offers "Try again"; so does a proposal that can't be signed yet, so the owner is never stranded.
 const [limitsTry,setLimitsTry]=useState(0),[limitsFailed,setLimitsFailed]=useState(false);
 const limitsFails=useRef(0);
 useEffect(()=>{setLimits(null);setLimitsFailed(false);limitsFails.current=0;},[key,limitsPendingFlag]);
 useEffect(()=>{let alive=true;let timer:ReturnType<typeof setTimeout>|undefined;if(!limitsPendingFlag)return;
  const again=()=>{const wait=LIMITS_RETRY_MS[limitsFails.current++]??LIMITS_RETRY_MS[LIMITS_RETRY_MS.length-1];
   const fire=()=>{if(!alive)return;if(typeof document!=='undefined'&&document.hidden){timer=setTimeout(fire,wait);return;}setLimitsTry(v=>v+1);};
   timer=setTimeout(fire,wait);};
  // Which proposal: the one this setup drafted (its id, kept by the limits step); otherwise the single pending global
  // proposal the owner console made. More than one candidate is ambiguous, and nothing is signed.
  void getPending().then(p=>{
    const open=p.proposals.filter(x=>x.machine===GLOBAL_PROPOSAL&&x.status==='pending');
    const kept=setupLimitsId(),mine=kept?open.find(x=>x.id===kept):undefined;
    const fromOwner=open.filter(x=>x.origin==='owner_console');
    // The one waiting draft Orbit names (a refusal's or the status's limits_proposal_id) is this setup's.
    const named=namedLimits.current??(live.readiness as {limits_proposal_id?:string|null}|null)?.limits_proposal_id??null;
    const chosen=mine??(named?open.find(x=>x.id===named):undefined)??(fromOwner.length===1?fromOwner[0]:undefined);
    if(!chosen){if(alive)setLimitsAmbiguous(open.length>1);return null;}
    if(alive)setLimitsAmbiguous(false);
    return getProposal(chosen.id);
  }).then(r=>{if(!alive)return;const proposal=r?.proposal??null;setLimits(proposal);setLimitsFailed(false);
    if(!proposal||mandateReviewError(proposal)!==null)again();else limitsFails.current=0;})
   .catch(()=>{if(!alive)return;setLimitsFailed(true);again();});
  return()=>{alive=false;clearTimeout(timer);};},[limitsPendingFlag,key,limitsTry]);
 const retryLimits=()=>{limitsFails.current=0;setLimitsTry(v=>v+1);};
 // The waiting limits name other wallets than this setup has now: they can never be signed, so the owner sets them again
 // here. The new draft takes the old one's place, and only what is then shown is signed.
 const [limitsAgain,setLimitsAgain]=useState(false);
 useEffect(()=>setLimitsAgain(false),[key]);
 const {signMessageAsync:signLimitsMessage}=useSignMessage();
 // A user who pasted their address (or opened a new browser) has no wallet connected; connect first, in the same click.
 const {isConnected:walletConnected,address:walletAddress}=useAccount();
 const {openConnectModal}=useConnectModal();
 const limitsFlight=useRef<Promise<boolean>|null>(null);
 const [limitsSigning,setLimitsSigning]=useState(false);
 const signLimits=():Promise<boolean>=>joinInFlight(limitsFlight,async()=>{setLimitsSigning(true);try{return await signLimitsNow();}finally{setLimitsSigning(false);}});
 // The limits signature, kept while Orbit says it couldn't check it just now: resent as is, never asked of the wallet again.
 const keptLimitsSig=useRef<{id:string;message:string;signature:string}|null>(null);
 const signLimitsNow=async():Promise<boolean>=>{
  if(limitsDone)return true;
  // Only limits that are on screen, as Orbit rendered them, are ever signed.
  if(!limits||!limitsShown){setLimitsLine('Your limits can’t be shown right now, so nothing was signed. Check again in a moment.');return false;}
  if(!walletConnected){setLimitsLine(LIMITS_CONNECT_FIRST);openConnectModal?.();return false;}
  try{const kept=keptLimitsSig.current?.id===limits.id&&keptLimitsSig.current.message===limits.message_to_sign?keptLimitsSig.current:null;
   if(!kept)keptLimitsSig.current=null;
   let r:ApproveResult=kept?await approve(kept.id,kept.signature,signerHint(kept.signature,walletAddress)):await signAndApproveMandate(limits,signLimitsMessage,walletAddress,signature=>{keptLimitsSig.current={id:limits.id,message:limits.message_to_sign??'',signature};});
   // Orbit couldn't check the signature just now (say its owner read dropped): the same signature again, a few times.
   for(let i=0;!mandateActive(r)&&r.retryable===true&&keptLimitsSig.current&&i<LIMITS_RESEND_TRIES;i++){
    await new Promise(res=>setTimeout(res,LIMITS_RESEND_MS));
    r=await approve(keptLimitsSig.current.id,keptLimitsSig.current.signature,signerHint(keptLimitsSig.current.signature,walletAddress));
   }
   if(mandateActive(r)||r.retryable!==true)keptLimitsSig.current=null;
   if(mandateActive(r)){setLimitsDone(true);setLimitsLine(null);live.recheck();return true;}
   setLimitsLine(r.error==='owner_signature_invalid'?'This wallet doesn’t own your Orbit wallet. Switch to the wallet that does, then approve again.':'Your limits couldn’t be activated. Nothing else was signed; try again.');return false;
  }catch(e){setLimitsLine(/rejected|cancel/i.test(String((e as Error).message))?'You cancelled in your wallet. Nothing was signed.':'Your limits couldn’t be signed. Nothing else was signed; try again.');return false;}
 };
 // Step 1 of 2 from the one button: a cancel or a refusal sends nothing, and the next click starts at step 1 again.
 const approveLimitsFirst=async()=>{
  setStepLine(STEP_ONE);
  const ok=await signLimits();
  if(!ok){setStepLine(null);return;}
  setStepLine(null);stepTwoOwed.add(stepKey);setSecondStep(true);setLimitsFirst(false);void prepare();
 };
 const limitsOwed=!!limits&&!limitsDone;
 // The same check the signer applies (scope, rows, rows error), so nothing signable-looking fails on click.
 const limitsShown=limitsOwed&&mandateReviewError(limits!)===null;
 // While limits wait for a signature, nothing is approved until they are shown (they go first; the server needs that order).
 const limitsBlock=limitsPendingFlag&&!limitsDone&&!limitsShown;
 // Approving with the owner's own wallet is the one main action; the Safe app routes sit behind "Other ways to approve".
 // The network left checks unanswered: nothing here can be approved, and preparing again reads them afresh.
 const unreadAgain=!dead&&!signing&&!!artifact&&!!transport?.discardBatch&&onlyUnreadDropped(artifact);
 // The batch's own status read must have answered first: until then the page can't tell whether it already ran or
 // was rejected, and the route read can answer earlier (after a reload), which briefly offered the wallet approval.
 const statusRead=!!currentId&&!!status&&reviewStatusMatches(status,currentId);
 const walletApprove=!dead&&!signing&&!!scope&&routeKnown&&statusRead&&!!artifact&&!missingRequirements&&!pending&&attemptReady;
 const historicalVerified=!!simulation&&!!currentId&&simulationMatches(simulation,currentId)&&simulation.status==='verified'&&simulation.historical===true&&typeof simulation.block_number==='number';
 const simNote=historicalVerified||!artifact?null:simulationNote(artifact.body as {sim?:unknown;simulation_unverified?:SimulationUnverified|null},simulation as never);
 // Approved and executed: activating runs by itself (autoFinalized above), shown as the first row of the finishing list.
 if(performed&&!status?.local_root_active&&artifact?.body.nothing_to_root!==true&&!error&&!savedUnread)return <FinishingList activated={false} protection="pending"/>;
 // Once active, the finishing list stays up while the next screen takes over, so "Your setup is approved." never flashes.
 if(performed&&status?.local_root_active&&finishingNext&&!error&&!savedUnread)return <FinishingList activated protection="active"/>;
 // Handed over after a reload before the transaction is known; no heading until the recovery read lands.
 if(quietUntilKnown&&!recoveryReady&&!currentId&&!error&&!savedUnread)return <QuietChecking chain={context.chain} onCheck={()=>live.recheck()}/>;
 // Orbit couldn't download what the setup needs. Said as that as soon as the run reports it, with one retry.
 if(downloadFailed)return <section className="wz-stop" data-stop="setup-review" data-download-failed="">
  <h2 className="wz-h">Your setup couldn’t be prepared.</h2>
  <Trouble sentence={PREPARATION_COPY.download} primary={{label:'Try again',onClick:()=>{setError(null);setInstallWait(0);autoRunFor.current=key;void live.run();}}}/>
 </section>;
 if(installGaveUp)return <section className="wz-stop" data-stop="setup-review" data-install-failed="">
  <h2 className="wz-h">Your setup couldn’t be prepared.</h2>
  <Trouble sentence={againWords??PREPARATION_COPY.packages} primary={{label:'Try again',onClick:installNow}}/>
 </section>;
 if(quietPrepare)return <section className="wz-stop wz-working" data-stop="setup-review" data-preparing="">
  <h2 className="wz-h">Preparing your setup.</h2>
  {secondStep&&<p className="wz-small" role="status" data-step="2">{STEP_TWO_PREPARING}</p>}
  {installMissing?<p className="wz-lede" role="status" data-install-again="">{againWords??INSTALL_AGAIN} <button type="button" className="wz-text-link" onClick={installNow}>Try again now</button></p>
   :<LateLine normal={RUNNING_LEDE} waitsFor={installing?WAITS_PACKAGES:WAITS_APPROVAL} onCheck={()=>live.recheck()}/>}
  <PreparationProgress stage={installing?PREP_INSTALL(true):PREP_APPROVAL(true)} stages={[PREP_INSTALL(installing,!installing),PREP_APPROVAL(!installing,false)]}/>
 </section>;
 // Only the draft that carries the signed limits over is called "the same"; other limits show as they are.
 const carried=!!limits&&carriedLimitsId()===limits.id;
 const addedName=context.source&&scope?chainName(scope.chain).replace(/ mainnet$/,''):null;
 const form=live.limitsForm,setAgain=form&&!context.source&&limits?.scope_matches===false?()=>setLimitsAgain(true):undefined;
 if(limitsAgain&&form)return <section className="wz-stop" data-stop="setup-limits">
  <h2 className="wz-h">Set your agent’s limits.</h2>
  <p className="wz-lede">{LIMITS_PURPOSE}</p>
  <MandateLimits why={form.why} presets={form.presets} waitChainId={form.chainId} submitLabel="Continue to approve" readPending={NONE_WAITING} onReady={()=>{setLimitsAgain(false);setLimits(null);retryLimits();live.recheck();}}/>
 </section>;
 // Neither setup is turned on and Orbit can't say which one ran: nothing here offers to approve, prepare or continue one.
 if(undecided)return <section className="wz-stop" data-stop="setup-review" data-which-setup={undecided.again?'unconfirmed':'unknown'}>
  <h2 className="wz-h">{NONE_KNOWN_ACTIVE_TITLE}</h2><p className="wz-lede" role="status">{undecided.words}</p>
  {undecided.again&&<button type="button" className="wz-primary" disabled={busy} onClick={()=>void check()}>Try again</button>}
 </section>;
 const restView=limitsFirst&&!currentId?<section className="wz-stop" data-stop="setup-review" data-limits-first="">
  <h2 className="wz-h">Sign your limits first.</h2>
  <p className="wz-lede">{carried?`Your limits stay the same. You sign them again so they also cover ${addedName??'this wallet'}. Your wallet asks you to sign them, then to approve the setup.`:`Your limits need to cover ${addedName??'this wallet'} first. Check them below. Your wallet asks you to sign them, then to approve the setup.`}</p>
  {limitsOwed&&<YourLimits proposal={limits!} onRetry={retryLimits} onSetAgain={setAgain} adding={carried?addedName:null} addingNetwork={!!addedName}/>}
  {!limits&&<p className="wz-small" role="status">{limitsAmbiguous?'More than one set of limits is waiting, so Orbit can’t tell which to sign. Ask your agent which one is for this setup.':!limitsPendingFlag?'Your limits aren’t ready to sign yet. Checking again…':'Reading your limits…'} <button type="button" className="wz-text-link" onClick={()=>{retryLimits();live.recheck();live.retryCarryOver?.();}}>Check again</button></p>}
  {limitsLine&&<p className="wz-small" role="status">{limitsLine}</p>}
  <div className="wz-actions"><button type="button" className="wz-primary wz-wallet" disabled={busy||limitsSigning||!limitsShown} onClick={()=>void approveLimitsFirst()}>{limitsSigning?'Waiting for your wallet…':'Approve with your wallet'}</button></div>
  {stepLine&&<p className="wz-small" role="status" data-step="1">{stepLine}</p>}
 </section>:<section className="wz-stop" data-stop="setup-review"><h2 className="wz-h">{askWait?'One choice before you approve.':performed?(status?.local_root_active?'Your setup is approved.':'Approved. Finishing up.'):executed?'Setup transaction history':otherRan?(compared?EARLIER_RAN_TITLE:NONE_KNOWN_ACTIVE_TITLE):dead?'Your setup didn’t go through.':currentId?(signing?'Waiting for you.':'Approve your setup.'):keptWords&&!currentId?'Your earlier update is still waiting.':error?'Your setup couldn’t be prepared.':couldNotCheck?UNCHECKED_TITLE:live.stopped&&!currentId?'Your setup is waiting.':live.readiness?.can_generate?'Preparing your setup…':'Prepare your packages.'}</h2>{!(couldNotCheck&&!error&&!askWait&&!performed&&!executed&&!otherRan&&!dead)&&<p className="wz-lede">{askWait?'Choose it, and Orbit prepares your setup with it.':performed?(status?.local_root_active?'Your permissions are active.':'You approved it; Orbit is activating the change.'):executed?'This setup transaction has executed. Current setup readiness is checked separately.':otherRan?otherRan:dead?'It was turned down in your Safe app, so nothing changed. Prepare it again to approve a fresh one.':signing?'Sign and execute it in your Safe app. This page updates by itself.':currentId?'Check what your agent will be allowed to do, then approve it once with your wallet.':error?'Nothing was sent.':live.stopped&&!currentId?'Nothing was sent.':live.readiness?.can_generate?'Getting the approval ready for you.':'Orbit installs the packages you chose and gets your setup ready to approve.'}</p>}{scope&&currentId&&signing&&<div className="wz-proposer-safe"><Address label="Wallet" value={scope.address} chain={scope.chain}/></div>}
  {/* The Safe transaction number this review is bound to, as the Safe app shows it. */}
  {currentId&&!executed&&signing&&status&&typeof status.reviewed_nonce==='number'&&<p className="wz-small">In your Safe app this is transaction #{status.reviewed_nonce}.</p>}
  {/* Only the file route Orbit itself records says why; a download chosen here keeps the wallet-route words away. */}
  {!dead&&live.readiness?.proposal_transport==='owner_export'&&proposerStage?.kind==='skipped'&&<p className="wz-small" role="status">{proposerStage.reason}</p>}
  {error&&<Trouble sentence={(errorWords?.of===error?errorWords.words:null)??(error===STEP_UNCONFIRMED?STEP_UNCONFIRMED:"That step did not complete. Nothing was sent twice.")} {...(error===STEP_UNCONFIRMED?{primary:{label:"Check again",disabled:busy,onClick:()=>{if(currentId)void check();else{setError(null);live.recheck();}}}}:{})}/>}
  {savedUnread&&!live.stopped&&<Trouble sentence={savedTries.current<UNCHECKED_AGAIN_MS.length?SAVED_AGAIN:SAVED_OVER} primary={{label:'Check again',onClick:()=>{savedTries.current=0;readSaved();},disabled:busy}}/>}
  {/* Said once: while the setup page shows the run's own stop card, this one stays away. */}
  {unchecked&&!currentId&&!live.stopped&&<Trouble sentence={unchecked.retry&&uncheckedTries.current[unchecked.kind]<UNCHECKED_AGAIN_MS.length?UNCHECKED_AGAIN:UNCHECKED_OVER} primary={{label:'Check again',onClick:()=>{setUnchecked(null);uncheckedTries.current={simulation:0,read:0};setAgainTries(0);live.recheck();void prepare();},disabled:busy}}/>}
  {secondStep&&!currentId&&!error&&<p className="wz-small" role="status" data-step="2">{STEP_TWO_PREPARING}</p>}
  {keptWords&&!currentId&&<p className="wz-small" role="status" data-kept-update="">{keptWords}</p>}
  {keptWords&&!currentId&&transport?.discardBatch&&<div className="wz-actions"><button className="wz-primary" disabled={busy} onClick={()=>void prepareAgain()}>Prepare again</button></div>}
  {keptWords&&!currentId&&againLine&&<p className="wz-small" role="status">{againLine}</p>}
  {askWait&&scope&&<WaitChoice chainId={scope.chainId} busy={busy} canSave={live.readiness?.module_wait?.can_save!==false} chosen={waitChosen} onPicked={setWaitPicked} onSaved={()=>{setWaitNeeded(false);setWaitPicked(false);setWaitSaved(true);if(live.readiness?.can_generate)void prepare();else live.recheck();}}/>}
  {!currentId&&!live.readiness?.can_generate&&live.preparationCause&&<div className="setup-preparation-inline" role="status"><PreparationCauseTrouble cause={live.preparationCause} onBack={live.backToPackages}/></div>}
  {/* A reviewed update already waits for approval, so there is nothing to prepare here. */}
  {!currentId&&!live.readiness?.can_generate&&!live.preparationCause&&live.readiness?.owner_batch_ready===true&&<div className="setup-preparation-inline" role="status" data-setup-waiting=""><p>{UPDATE_WAITING}</p><button className="wz-ghost" onClick={()=>{setError(null);setRetry(v=>v+1);void live.checkRequestStatus();}}>Check again</button></div>}
  {!askWait&&!currentId&&!live.readiness?.can_generate&&!live.preparationCause&&live.readiness?.owner_batch_ready!==true&&<div className="setup-preparation-inline" role="status">{(live.registrationUnknown||live.running||live.preparationError||live.preparationRetry)&&<p>{live.registrationUnknown?'Proposer access is still being checked. You can switch to owner export on the previous screen.':live.running||prepRetrying?'Preparing your packages…':live.preparationRetry?PREPARATION_NETWORK:'Preparation needs attention. Check status or ask your agent for help.'}</p>}{live.runError&&!(couldNotCheck&&(live.runErrorLine??RUN_STOPPED)===RUN_STOPPED)&&<Trouble sentence={live.runErrorLine??RUN_STOPPED} primary={{label:'Check status',onClick:()=>void live.checkRequestStatus()}}/>}{live.awaitingConfirmation&&<p>Checking the previous request. It will not be sent again.</p>}<button className="wz-primary" disabled={!live.canRun||live.running||prepRetrying||live.awaitingConfirmation||!!live.runError} onClick={()=>{setPrepTries(0);void live.run();}}>{live.running||prepRetrying?'Preparing…':live.preparationRetry?'Try again':'Prepare'}</button>{(live.registrationUnknown||live.readiness?.proposal_transport==='owner_export')&&<button className="wz-ghost" disabled={busy||!transport||live.running||live.awaitingConfirmation} onClick={()=>void run(async valid=>{if(!transport)return;await transport.selectTransport(context,'owner_export');if(!valid())return;setOwnerExport(true);live.recheck();})}>{live.readiness?.proposal_transport==='owner_export'?'Refresh owner-export setup':'Use owner export instead'}</button>}</div>}
  {pending&&!executed&&!dead&&<p className="wz-small" role="status">{attempt?.outcome==='proposed'?'Proposal submitted. You still need to sign and execute it.':'The proposal outcome is unknown. It may already be in your wallet’s queue.'} This transaction will not be submitted again automatically.</p>}
  {pending&&!executed&&!dead&&attempt?.outcome==='unknown'&&<button className="wz-ghost" disabled={busy} onClick={()=>void recheckSend()}>Check and finish sending</button>}
  {/* Orbit says why it couldn't test-run, and a re-run is offered only where it can help. */}
  {artifact&&!executed&&simNote&&<div className="setup-simulation-status"><p className="wz-small" role="status">{simNote.words?`${simNote.words} You can still approve it.`:simNote.retry?'Orbit couldn’t test-run this transaction just now. You can still approve it, or check again.':'Orbit couldn’t test-run this transaction. You can still approve it.'}</p>{simNote.retry&&<button type="button" className="wz-text-link" disabled={busy} onClick={()=>void resimulate()}>{busy?'Checking…':'Test-run again'}</button>}</div>}
  {(paidRefused??live.paidAccessWait)&&!currentId&&<p className="wz-small" role="status" data-paid-wait="">{paidRefused??live.paidAccessWait} {live.backToPackages&&<button type="button" className="wz-text-link" onClick={live.backToPackages}>Choose again without it</button>}</p>}
  {/* The plain summary is read from the saved transaction itself (its effect review), never from drafts, so it always
      describes what is signed. Without that review there is no summary and the full technical list stays open. */}
  {artifact&&!executed&&!signing&&plainSummary&&<SetupAllows review={artifact.body.effect_review!} tokens={live.reviewedAllowlist} chain={context.chain} unit={gasUnit} onChange={addedName?undefined:live.backToPackages}/>}
  {/* What this approval also approves, word for word: the chosen markets, Orbit's Hyperliquid signer and anything else
      in plain view. Only the fee top-ups (named in the summary above) and the wait fold into Technical details. */}
  {artifact&&!executed&&<SettingsApproval value={artifact.body.settings_review} chain={artifact.identity.expected_chain_id} part={foldsSettings?'plain':undefined}/>}
  {/* Adding a network: said once before the approval, here unless the spending-plan summary already said it. */}
  {artifact&&!executed&&!signing&&addedName&&!swapFeeSaid(context.chain)&&<p className="wz-small" data-swap-fee="">{SWAP_FEE_LINE}</p>}
  {artifact&&!executed&&!signing&&<ProtectionDisclosureLine disclosure={disclosure}/>}
  {limitsOwed&&!executed&&<YourLimits proposal={limits!} onRetry={retryLimits} onSetAgain={setAgain} adding={carried?addedName:null} addingNetwork={!!addedName}/>}
  {limitsPendingFlag&&!limitsDone&&!limits&&!executed&&<p className="wz-small" role="status">{limitsAmbiguous?'More than one set of limits is waiting, so Orbit can’t tell which to sign. Ask your agent to clear the extra one, then check again.':limitsFailed?'Orbit couldn’t read your limits just now. Checking again…':'Reading your limits…'}{(limitsAmbiguous||limitsFailed)&&<> <button type="button" className="wz-text-link" onClick={retryLimits}>Try again</button></>}</p>}
  {limitsLine&&<p className="wz-small" role="alert">{limitsLine}</p>}
  {artifact&&!executed&&!plainSummary&&!signing&&<section className="setup-readable-review" aria-label="Setup summary"><SetupEffects artifact={artifact} exportMode={exportMode} settings={false}/></section>}
  {compared&&<div data-compared=""><p className="wz-small" role="status">{comparedLine}</p>
   {!!compared.only_in_active?.length&&<><p className="wz-small">Active now, but not in the one you just signed:</p><ul className="wz-small">{compared.only_in_active.map(l=><li key={l}>{l}</li>)}</ul></>}
   {!!compared.only_in_just_signed?.length&&<><p className="wz-small">In the one you just signed, but not active:</p><ul className="wz-small">{compared.only_in_just_signed.map(l=><li key={l}>{l}</li>)}</ul></>}
   {compared.same===false&&(compared.permissions_differ||!compared.only_in_active?.length&&!compared.only_in_just_signed?.length)&&<p className="wz-small">Its packages or permissions are different.</p>}
   {activeReview&&transport&&<button className="wz-primary" disabled={busy} onClick={()=>void continueActive()}>{busy?'Finishing…':'Continue with the active setup'}</button>}</div>}
  {currentId&&<div className="setup-owner-actions">{performed?<>{status?.local_root_active?<p role="status">Your setup is active.</p>:error?<button className="wz-primary" disabled={busy||!transport} onClick={()=>void finalize()}>{busy?'Finishing…':'Finish'}</button>:<p role="status">{busy?'Finishing…':'Activating your setup.'}</p>}</>:executed?<><p>Check the current setup in the console. Do not sign or execute this historical batch again.</p><button className="wz-ghost" disabled={busy} onClick={()=>void check()}>{busy?'Checking current state…':'Check current state'}</button></>:<>
    {/* The same gates as every other approve action — a ready
        artifact, complete requirements, a known route, nothing in flight. */}
    {walletApprove&&!limitsBlock&&<WalletApproveSetup key={currentId.safe_tx_hash} autoStart={secondStep} owners={live.status?.predicted_safe?.owners??null} acknowledge={ackProtection} expectedSafeTxHash={currentId.safe_tx_hash} before={limitsOwed?{run:signLimits}:undefined} safe={scope.safe} chainId={context.chainId} onDone={()=>{stepTwoOwed.delete(stepKey);live.recheck();void check();}} onEarlierRan={(words,compared)=>{stepTwoOwed.delete(stepKey);setEarlierRan({hash:currentId.safe_tx_hash,words,compared});live.recheck();void check();}}/>}
    {unreadAgain&&<>{plainSummary&&<p className="wz-small" role="alert">{OMISSION_COPY.chain_did_not_answer}</p>}<button className="wz-primary" disabled={busy} onClick={()=>void prepareAgain()}>Prepare again</button></>}
    {!signing&&!dead&&!unreadAgain&&(!routeKnown?(routeLate?<><p role="status">We couldn’t confirm how you approve.</p><button className="wz-primary" onClick={()=>live.recheck()}>Check again</button><button className="wz-ghost" disabled={busy} onClick={()=>setOwnerExport(true)}>Download for your Safe app instead</button></>:<p className="wz-small" role="status">Checking how you approve…</p>):exportMode?<><p>Download the transaction, then import it under New transaction <Glyph c="→"/> Transaction Builder in your Safe app.</p>{exportMode&&scope&&!downloaded&&status?.owner_exported!==true&&(context.chainId===1||context.chainId===8453)&&<div className="setup-proposer-offer"><p className="wz-small">Rather not import files? Approve Orbit’s proposal key once with your approval key. After that, changes wait in the queue of your wallet, a Safe smart wallet that you control, for you to approve; the file stays available if the queue can’t be used.</p><ProposerApprove safe={scope.safe} safeAddress={scope.address} chain={context.chain} chainId={context.chainId} label="Approve once with your approval key" className="wz-ghost" onDone={async()=>{try{await consoleCall('use_safe_service_for_setup',{chain:context.chain,safe:scope.safe,expected_safe:scope.address,expected_chain_id:context.chainId});setOwnerExport(false);}catch{/* not confirmed yet: the file route stays */}live.recheck();}}/></div>}<button className="wz-primary" disabled={busy||!artifact||missingRequirements} onClick={()=>void download()}>Download for your Safe app</button></>:(()=>{const safeRoutes=<>{proposerApproved||!scope?<button className={walletApprove?"wz-ghost":"wz-primary"} disabled={busy||pending||!artifact||!attemptReady||live.registrationUnknown||missingRequirements} onClick={()=>void propose()}>Send to your Safe app instead</button>
      // The proposal key isn't approved at first setup; choosing the Safe app asks for it once here, and Orbit then
      // sends the waiting setup to the queue itself (submit_proposer_signature).
      :<ProposerApprove safe={scope.safe} safeAddress={scope.address} chain={context.chain} chainId={context.chainId} owners={live.status?.predicted_safe?.owners??null} label="Send to your Safe app instead" className={walletApprove?"wz-ghost":"wz-primary"} onOutcome={outcome=>{if(registrationFellBack(outcome)&&transport)void run(async valid=>{await transport.selectTransport(context,'owner_export');if(valid())setOwnerExport(true);});}} onDone={async()=>{setResult(null);live.recheck();setRetry(v=>v+1);}}/>}{fileAllowed&&<button className="wz-ghost" disabled={busy} onClick={()=>setOwnerExport(true)}>Download for your Safe app</button>}</>;
     const limitsFirst=limitsOwed?<><p className="wz-small">Sign your agent’s limits first, then approve the setup in your Safe app.</p><button type="button" className="wz-primary" disabled={busy||limitsSigning} onClick={()=>void signLimits()}>Sign your limits</button></>:null;
     const routes=limitsBlock?null:limitsOwed?limitsFirst:safeRoutes;
     return walletApprove?<details className="wz-details setup-other-routes"><summary>Other ways to approve</summary><div className="wz-actions">{routes}</div></details>:routes;})())}
    {signing&&<>{link?<a className="wz-primary" href={link} target="_blank" rel="noreferrer">{exportMode?'Open Transaction Builder':'Open your wallet'}</a>:<p>Open your wallet and import the downloaded transaction to approve it.</p>}{exportMode&&<p>Import the downloaded file, then sign and execute it. This page updates by itself.</p>}{exportMode&&<button className="wz-ghost" disabled={busy||!artifact} onClick={()=>void download()}>Download again</button>}</>}
    {signing&&!exportMode&&fileAllowed&&<button className="wz-ghost" disabled={busy||!artifact} onClick={()=>void download()}>Download for your Safe app instead</button>}
    {/* While Orbit checks what happened in the Safe app, its earlier "waiting" answer is no longer current. */}{resultSentence&&!executed&&!dead&&!outcomeWait&&routeAnswerShown(result,{walletRoute:walletApprove,thisSession:!!sessionResult})&&<p className="wz-small" role="status">{resultSentence}</p>}
    {outcomeWait&&!dead&&!executed&&<p className="wz-small" role="status" data-outcome-checking="">{OUTCOME_CHECKING}</p>}
    {pending&&exportMode&&<p className="wz-small">Export does not mean the earlier send failed. Check your wallet’s queue before importing.</p>}
    {signing&&<button type="button" className="wz-text-link" disabled={busy} onClick={()=>void check()}>{busy?'Checking…':'Check again'}</button>}
    {/* Two outcomes share this status (never ran, or ran and reverted): the sentence keeps what they have in common,
        nothing took effect and the nonce is spent, without attributing a cause. */}
    {status?.superseded&&<p role="status">{status.next}</p>}
    {status&&!status.superseded&&!dead&&status.execution_status!=='pending'&&<p role="status">{status.execution_status==='not_observed'?'Your setup didn’t take effect: your wallet moved past it, so it can’t run now. Prepare it again to approve a fresh one.':'Your wallet ran this transaction. Check again to see your current setup.'}</p>}
    {canPrepareAgain(status,null)&&!activeReview&&transport?.discardBatch&&<button className="wz-primary" disabled={busy} onClick={()=>void prepareAgain()}>Prepare again</button>}
    {againLine&&<p className="wz-small" role="status">{againLine}</p>}

   </>}</div>}
  {/* Nothing is being prepared while a card above says what couldn't be checked. */}
  {!currentId&&!askWait&&!live.stopped&&!unchecked&&!savedUnread&&live.readiness?.can_generate&&(error?<button className="wz-primary" disabled={busy||pending||!scope||!attemptReady||!recoveryReady} onClick={()=>{savedTries.current=0;void prepare();}}>{busy?'Preparing…':'Try again'}</button>:<p className="wz-small" role="status">{busy?'Preparing your setup…':!recoveryReady?'Checking for an existing transaction…':'Preparing your setup…'}</p>)}
  {/* The one collapsed fold. It holds the exact calls whenever the plain summary shows or the owner is
      signing, and Orbit's raw reason when the limits couldn't be shown. */}
  {artifact&&!executed&&(plainSummary||signing)&&<details className="setup-readable-review"><summary>Technical details</summary>{limits?.rows_error&&<p className="wz-small">Limits: {limits.rows_error}</p>}{foldsSettings&&<SettingsApproval value={artifact.body.settings_review} chain={artifact.identity.expected_chain_id} part="folded"/>}<SetupEffects artifact={artifact} exportMode={exportMode} settings={false}/></details>}
  {/* The button stays until the setup is read: the regular status check clears `error`, and its button with it. */}
  {savedMissing&&<Trouble sentence={SAVED_REFUSED} primary={{label:'Check again',onClick:()=>setRetry(v=>v+1),disabled:busy}}/>}
  {currentId&&!artifact&&!savedUnread&&!savedRefused&&!error&&<p className="wz-small" role="status">Reading your saved setup…</p>}
  <div className="wz-actions setup-recovery-actions">{error&&!savedMissing&&<button className="wz-ghost" disabled={busy} onClick={()=>setRetry(v=>v+1)}>Recover reviewed transaction</button>}</div>
 </section>;
 // While limits are owed, Orbit is asked first whether the spending plan and the limits can be
 // approved with one signature. Yes: one screen, then setup continues as after signing the limits. No (two_signatures,
 // or any other refusal): the steps below, unchanged.
 const combinedOwed=!secondStep&&!limitsDone&&!executed&&!performed&&(limitsFirst?!currentId:limitsPendingFlag);
 const combinedDone=()=>{setLimitsDone(true);setLimitsLine(null);live.recheck();if(limitsFirst&&!currentId){setLimitsFirst(false);void prepare();}};
 // Limits active, the plan not: Orbit's sentence stays on the review so the owner knows the plan is next.
 return combinedOwed?<SetupApprovalOne key={scope?`${scope.safe}:${scope.chainId}`:context.chain} onApproved={combinedDone} onPartial={r=>{combinedDone();setLimitsLine(r.owner_sentence);}} fallback={restView}/>:restView;
}

/** The two rows of the preparing list: install the chosen packages, then put the approval together. */
const prepRow=(id:string,label:string,active:boolean,done:boolean)=>({id,label,authority:'auto',receipt:null,status:{kind:done?'done':active?'active':'pending'}}) as unknown as Stage;
const PREP_INSTALL=(active:boolean,done=false)=>prepRow('prep_install','Install your packages',active,done);
const PREP_APPROVAL=(active:boolean,done=false)=>prepRow('prep_approval','Prepare your approval',active,done);


/** What the owner is about to allow, in plain words, read from the saved transaction's own effect review. */
export function SetupAllows({review,tokens,chain,unit,onChange}:{review:SetupEffectReview;tokens:AllowlistStatus|null;chain:string;unit:string|null;/** Opens the package screens; absent where packages can't be changed here. */onChange?:()=>void}){
 if(!review.packages.length)return null;
 const who=(to:string|undefined)=>to==='${config.operator_address}'||(!!to&&to.toLowerCase()===review.operator?.toLowerCase())?'your agent’s wallet'
  :to==='${config.guardian_address}'||(!!to&&to.toLowerCase()===review.guardian?.toLowerCase())?'your protection wallet':null;
 const address=(to:string|undefined)=>to==='${config.operator_address}'?review.operator:to==='${config.guardian_address}'?review.guardian:to??null;
 const perms=review.permissions??[];
 const gas=perms.filter(p=>p.source==='package:dialectic/gas-top-up'&&p.instruction_key==='gas-top-up'&&/^\d+$/.test(p.vars.amount??''));
 const sends=perms.filter(p=>p.source==='package:dialectic/erc20-transfers'&&p.instruction_key==='transfer');
 // A token's symbol is only a label for an address the transaction itself names.
 const symbol=(a:string|undefined)=>a?tokenLabel(tokens,a)??null:null;
 return <section className="setup-allows" aria-label="What this setup allows">
  <h3 className="setup-allows-title">What this setup allows{onChange&&<> <button type="button" className="wz-text-link setup-allows-change" onClick={onChange}>Change</button></>}</h3>
  <ul>{setupPackageOrder(review.packages.map(p=>p.id)).map(id=>{const pkg=review.packages.find(p=>p.id===id)!;return <li key={id}><span className="setup-allows-name">{setupPackageName(id,pkg.name)}</span>
   {setupPackageLine(id)&&<span className="setup-allows-line">{setupPackageLine(id)}</span>}
   {id==='dialectic/gas-top-up'&&gas.map(p=>{const to=address(p.vars.to);return <span className="setup-allows-detail" key={p.position_id}>{formatUnits(BigInt(p.vars.amount),18)}{unit?` ${unit}`:''} each to {who(p.vars.to)??(to?<AddressInline value={to} chain={chain}/>:'a wallet')}{/^[1-9]\d*$/.test(p.vars.min_interval??'')&&`, at most once every ${gasEvery(Number(p.vars.min_interval))}`}</span>;})}
   {id==='dialectic/erc20-transfers'&&sends.map(p=>{const to=address(p.vars.to);return <span className="setup-allows-detail" key={p.position_id}>{symbol(p.vars.asset_address)??(p.vars.asset_address?<AddressInline value={p.vars.asset_address} chain={chain}/>:'A token')}, any amount, to {to?<AddressInline value={to} chain={chain}/>:'a wallet'}</span>;})}
  </li>;})}
  </ul>
 </section>;
}

/** How long to wait before reading the limits again after a miss; the last value repeats. */
export const LIMITS_RETRY_MS = [2000, 5000, 10000, 30000];
/** The limits form asks for new limits although unusable ones wait. */
const NONE_WAITING=async()=>({proposals:[]});
/** The global mandate proposal key, as the server stores it. */
const GLOBAL_PROPOSAL = "*global*";

/** The agent's limits, exactly as Orbit renders them from the proposal being signed (every row, scope
 *  included). With no rows there is nothing safe to show, and the page signs nothing. */
/** The limits rows a person reads first (Orbit's own row labels): per action, per day, position and protocol shares, perp leverage. */
const MAIN_LIMIT=[/^Most per (action|day)$/,/^Most in one holding$/,/^Most with one provider$/,/^Per-(transaction|action) cap$/,/^Daily deployment/,/^Max position concentration$/,/^Max protocol concentration$/,/Max perp leverage$/];
export function YourLimits({proposal,onRetry,onSetAgain,adding=null,addingNetwork=false}:{proposal:Proposal;onRetry:()=>void;
 /** Opens the limits form, where the waiting limits name other wallets and can never be signed. */ onSetAgain?:()=>void;
 /** Adding a network: the same limits, signed again to cover it. */ adding?:string|null;
 /** Adding a network, where other waiting limits that miss the new wallet need the owner, not a retry. */ addingNetwork?:boolean}){
 const scopeChanged=proposal.scope_matches===false;
 const ok=mandateReviewError(proposal)===null;
 return <section className="setup-allows setup-limits" aria-label="Your agent’s limits">
  <h3 className="setup-allows-title">Your agent’s limits</h3>
  {ok?<>{/* The main caps up front; every other row under All settings. */}
   <dl>{proposal.rows!.filter(r=>MAIN_LIMIT.some(m=>m.test(r.label))).map(r=><div key={r.label}><dt>{r.label}</dt><dd>{r.value}</dd></div>)}</dl>
   {proposal.rows!.some(r=>!MAIN_LIMIT.some(m=>m.test(r.label)))&&<details className="wz-details"><summary>All settings</summary><dl>{proposal.rows!.filter(r=>!MAIN_LIMIT.some(m=>m.test(r.label))).map(r=><div key={r.label}><dt>{r.label}</dt><dd>{r.value}</dd></div>)}</dl></details>}</>
   :<p className="setup-allows-line" role="alert">{scopeChanged&&addingNetwork?'Other limits are waiting to be signed and don’t include this wallet yet. Sign or decline them in Settings first, then check again.':scopeChanged&&onSetAgain?'These limits are for a different set of wallets. Set them again for this setup.':scopeChanged?'These limits are for a different set of wallets. Checking again…':'Orbit couldn’t read these limits just now. Checking again…'} {scopeChanged&&onSetAgain?<button type="button" className="wz-text-link" onClick={onSetAgain}>Set your limits again</button>:<button type="button" className="wz-text-link" onClick={onRetry}>{scopeChanged&&addingNetwork?'Check again':'Try again'}</button>}</p>}
  <p className="setup-allows-line">{adding?`Your limits stay the same. You sign them again so they also cover ${adding}. You can change them at any time later.`:'You sign these first, then the setup. You can change these limits at any time later.'}</p>
 </section>;
}

/** The one button's two steps, as the owner reads them. */
export const STEP_ONE='Step 1 of 2: sign your agent’s limits in your wallet.';
export const STEP_TWO_PREPARING='Step 2 of 2: Orbit is preparing your setup. Your wallet asks you to approve it next.';
